//! Reads the model out of parsed `.butter` files.
//!
//! Values of the wrong type are reported with their line and otherwise
//! skipped, so the rest of the file still loads. Keys Butter doesn't know are
//! ignored, so files from newer versions still open.

use std::path::PathBuf;

use toml_edit::{Document, Item, Table, TableLike, Value};

use crate::butter::line_at;
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, Defaults, Environment, FormPart, KeyValue,
    PartValue, PythonScripts, Request, RequestKind, Variable,
};

pub(super) type Parsed = Document<String>;

/// Reads values, collecting problems as `(line, message)`.
pub(super) struct Reader<'a> {
    text: &'a str,
    pub problems: Vec<(Option<usize>, String)>,
}

impl<'a> Reader<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            problems: Vec::new(),
        }
    }

    pub(super) fn problem(&mut self, item: Option<&Item>, message: String) {
        let line = item
            .and_then(Item::span)
            .map(|span| line_at(self.text, span.start));
        self.problems.push((line, message));
    }

    fn value_problem(&mut self, value: &Value, message: String) {
        let line = value.span().map(|span| line_at(self.text, span.start));
        self.problems.push((line, message));
    }

    /// A text value. Multi-line strings lose the line break before their
    /// closing quotes, which the writer adds.
    pub(super) fn string(&mut self, table: &dyn TableLike, key: &str) -> Option<String> {
        let item = table.get(key)?;
        if let Some(value) = item.as_value() {
            self.value_string(value, key)
        } else {
            self.problem(Some(item), format!("`{key}` must be text"));
            None
        }
    }

    fn value_string(&mut self, value: &Value, key: &str) -> Option<String> {
        let Value::String(s) = value else {
            self.value_problem(value, format!("`{key}` must be text"));
            return None;
        };
        let mut text = s.value().clone();
        let raw = value
            .span()
            .and_then(|span| self.text.get(span))
            .unwrap_or_default();
        if (raw.starts_with("'''") || raw.starts_with("\"\"\"")) && text.ends_with('\n') {
            text.pop();
        }
        Some(text)
    }

    fn order(&mut self, table: &dyn TableLike) -> Option<u32> {
        let item = table.get("order")?;
        let order = item.as_integer().and_then(|n| u32::try_from(n).ok());
        if order.is_none() {
            self.problem(
                Some(item),
                "`order` must be a whole number, 0 or more".into(),
            );
        }
        order
    }

    /// `tags = ["smoke", "orders"]`: trimmed, without empty or repeated tags.
    fn tags(&mut self, table: &dyn TableLike) -> Vec<String> {
        let Some(item) = table.get("tags") else {
            return Vec::new();
        };
        let Some(array) = item.as_array() else {
            self.problem(
                Some(item),
                "`tags` must be a list, such as `tags = [\"smoke\"]`".into(),
            );
            return Vec::new();
        };
        let mut tags = Vec::new();
        for value in array {
            if let Some(tag) = self.value_string(value, "tags") {
                super::push_tag(&mut tags, &tag);
            }
        }
        tags
    }

    fn enabled(&mut self, table: &dyn TableLike) -> bool {
        match table.get("enabled") {
            None => true,
            Some(item) => item.as_bool().unwrap_or_else(|| {
                self.problem(Some(item), "`enabled` must be true or false".into());
                true
            }),
        }
    }

    /// The entries of a list such as `headers = [ { … }, … ]`. `[[headers]]`
    /// tables are accepted too.
    pub(super) fn entries<'d>(
        &mut self,
        table: &'d dyn TableLike,
        key: &str,
    ) -> Vec<&'d dyn TableLike> {
        let Some(item) = table.get(key) else {
            return Vec::new();
        };
        if let Some(tables) = item.as_array_of_tables() {
            return tables.iter().map(|t| t as &dyn TableLike).collect();
        }
        let Some(array) = item.as_array() else {
            self.problem(
                Some(item),
                format!("`{key}` must be a list, such as `{key} = [ … ]`"),
            );
            return Vec::new();
        };
        let mut entries = Vec::new();
        for value in array {
            match value.as_inline_table() {
                Some(t) => entries.push(t as &dyn TableLike),
                None => self.value_problem(
                    value,
                    format!("each entry of `{key}` must be a table, such as `{{ name = \"…\", value = \"…\" }}`"),
                ),
            }
        }
        entries
    }

    /// A table inside another, such as an example's `[example.request]`.
    pub(super) fn part<'d>(
        &mut self,
        table: &'d dyn TableLike,
        key: &str,
    ) -> Option<&'d dyn TableLike> {
        let item = table.get(key)?;
        let part = item.as_table_like();
        if part.is_none() {
            self.problem(Some(item), format!("`{key}` must be a table"));
        }
        part
    }

    /// `[ { name = "…", <value_key> = "…", enabled = false } ]`.
    pub(super) fn pairs(
        &mut self,
        table: &dyn TableLike,
        key: &str,
        value_key: &str,
    ) -> Vec<KeyValue> {
        let mut pairs = Vec::new();
        for entry in self.entries(table, key) {
            let Some(name) = self.string(entry, "name") else {
                self.problem(table.get(key), format!("an entry of `{key}` has no `name`"));
                continue;
            };
            pairs.push(KeyValue {
                name,
                value: self.string(entry, value_key).unwrap_or_default(),
                enabled: self.enabled(entry),
                about: self.about(entry),
            });
        }
        pairs
    }

    fn about(&mut self, entry: &dyn TableLike) -> About {
        let required = entry.get("required");
        if let Some(item) = required.filter(|r| r.as_bool().is_none()) {
            self.problem(Some(item), "`required` must be true or false".into());
        }
        About {
            description: self.string(entry, "description").unwrap_or_default(),
            kind: self.string(entry, "type").unwrap_or_default(),
            required: required.and_then(Item::as_bool).unwrap_or(false),
        }
    }

    fn assertions(&mut self, table: &dyn TableLike) -> Vec<KeyValue> {
        let mut pairs = Vec::new();
        for entry in self.entries(table, "assertions") {
            let Some(check) = self.string(entry, "check") else {
                self.problem(
                    table.get("assertions"),
                    "an assertion has no `check`".into(),
                );
                continue;
            };
            pairs.push(KeyValue {
                name: check,
                value: self.string(entry, "expect").unwrap_or_default(),
                enabled: self.enabled(entry),
                about: self.about(entry),
            });
        }
        pairs
    }

    fn paths(&mut self, table: &dyn TableLike, key: &str) -> Vec<PathBuf> {
        let Some(item) = table.get(key) else {
            return Vec::new();
        };
        let Some(array) = item.as_array() else {
            self.problem(Some(item), format!("`{key}` must be a list of paths"));
            return Vec::new();
        };
        array
            .iter()
            .filter_map(|v| self.value_string(v, key))
            .map(PathBuf::from)
            .collect()
    }

    pub(super) fn body(&mut self, root: &dyn TableLike) -> Body {
        let Some(item) = root.get("body") else {
            return Body::None;
        };
        let Some(body) = item.as_table_like() else {
            self.problem(
                Some(item),
                "`body` must be a table, such as `[body]`".into(),
            );
            return Body::None;
        };
        let kind = self.string(body, "type").unwrap_or_default();
        let content = |r: &mut Self| r.string(body, "content").unwrap_or_default();
        match kind.as_str() {
            "" | "none" => Body::None,
            "json" => Body::Json(content(self)),
            "text" => Body::Text(content(self)),
            "xml" => Body::Xml(content(self)),
            "sparql" => Body::Sparql(content(self)),
            "form" => Body::Form(self.pairs(body, "fields", "value")),
            "multipart" => {
                let mut parts = Vec::new();
                for entry in self.entries(body, "parts") {
                    let Some(name) = self.string(entry, "name") else {
                        self.problem(body.get("parts"), "a part has no `name`".into());
                        continue;
                    };
                    let value = if entry.contains_key("files") {
                        PartValue::Files(self.paths(entry, "files"))
                    } else {
                        PartValue::Text(self.string(entry, "value").unwrap_or_default())
                    };
                    parts.push(FormPart {
                        name,
                        value,
                        content_type: self.string(entry, "content_type"),
                        enabled: self.enabled(entry),
                        about: self.about(entry),
                    });
                }
                Body::Multipart(parts)
            }
            "graphql" => Body::GraphQl {
                query: self.string(body, "query").unwrap_or_default(),
                variables: self.string(body, "variables").unwrap_or_default(),
            },
            "file" => {
                let mut files = Vec::new();
                for entry in self.entries(body, "files") {
                    let Some(path) = self.string(entry, "path") else {
                        self.problem(body.get("files"), "a file has no `path`".into());
                        continue;
                    };
                    files.push(BodyFile {
                        path: PathBuf::from(path),
                        content_type: self.string(entry, "content_type"),
                        enabled: self.enabled(entry),
                    });
                }
                Body::File(files)
            }
            other => Body::Unknown(other.to_owned()),
        }
    }

    fn auth(&mut self, root: &Table, default: Auth) -> Auth {
        let Some(item) = root.get("auth") else {
            return default;
        };
        let Some(auth) = item.as_table_like() else {
            self.problem(
                Some(item),
                "`auth` must be a table, such as `[auth]`".into(),
            );
            return default;
        };
        let mut get = |key: &str| self.string(auth, key).unwrap_or_default();
        let kind = get("type");
        match kind.as_str() {
            "none" => Auth::None,
            "inherit" => Auth::Inherit,
            "basic" => Auth::Basic {
                username: get("username"),
                password: get("password"),
            },
            "bearer" => Auth::Bearer {
                token: get("token"),
            },
            "digest" => Auth::Digest {
                username: get("username"),
                password: get("password"),
            },
            "ntlm" => Auth::Ntlm {
                username: get("username"),
                password: get("password"),
                domain: get("domain"),
            },
            "wsse" => Auth::Wsse {
                username: get("username"),
                password: get("password"),
            },
            "api_key" => Auth::ApiKey {
                key: get("key"),
                value: get("value"),
                placement: if get("placement") == "query" {
                    ApiKeyPlacement::Query
                } else {
                    ApiKeyPlacement::Header
                },
            },
            "aws_v4" => Auth::AwsV4 {
                access_key_id: get("access_key_id"),
                secret_access_key: get("secret_access_key"),
                session_token: get("session_token"),
                service: get("service"),
                region: get("region"),
                profile_name: get("profile_name"),
            },
            "" => {
                self.problem(
                    Some(item),
                    "`auth` has no `type`, such as `type = \"bearer\"`".into(),
                );
                default
            }
            other => {
                let fields = self.other_fields(auth);
                if other == "oauth2" {
                    Auth::OAuth2 { fields }
                } else {
                    Auth::Unknown {
                        mode: other.to_owned(),
                        fields,
                    }
                }
            }
        }
    }

    /// Every text field of a table except `type`, in order.
    fn other_fields(&mut self, table: &dyn TableLike) -> Vec<KeyValue> {
        let keys: Vec<String> = table
            .iter()
            .map(|(k, _)| k.to_owned())
            .filter(|k| k != "type")
            .collect();
        keys.into_iter()
            .filter_map(|key| {
                let value = self.string(table, &key)?;
                Some(KeyValue::new(key, value))
            })
            .collect()
    }
}

pub(super) fn request(doc: &Parsed, reader: &mut Reader<'_>, fallback_name: &str) -> Request {
    let root = doc.as_table();
    let method = reader.string(root, "method").and_then(|m| match m.parse() {
        Ok(method) => Some(method),
        Err(err) => {
            reader.problem(root.get("method"), format!("{err}"));
            None
        }
    });
    let body = reader.body(root);
    Request {
        name: reader
            .string(root, "name")
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| fallback_name.to_owned()),
        kind: if matches!(body, Body::GraphQl { .. }) {
            RequestKind::GraphQl
        } else {
            RequestKind::Http
        },
        seq: reader.order(root),
        tags: reader.tags(root),
        method,
        url: reader.string(root, "url").unwrap_or_default(),
        query: reader.pairs(root, "params", "value"),
        path_params: reader.pairs(root, "path_params", "value"),
        headers: reader.pairs(root, "headers", "value"),
        body,
        auth: reader.auth(root, Auth::Inherit),
        vars_pre_request: reader.pairs(root, "vars", "value"),
        vars_post_response: reader.pairs(root, "captures", "from"),
        assertions: reader.assertions(root),
        script_pre_request: None,
        script_post_response: None,
        tests: None,
        python: PythonScripts::default(),
        docs: reader.string(root, "docs").filter(|d| !d.is_empty()),
        settings: reader.pairs(root, "settings", "value"),
    }
}

pub(super) fn defaults(doc: &Parsed, reader: &mut Reader<'_>, default_auth: Auth) -> Defaults {
    let root = doc.as_table();
    Defaults {
        headers: reader.pairs(root, "headers", "value"),
        auth: reader.auth(root, default_auth),
        vars_pre_request: reader.pairs(root, "vars", "value"),
        vars_post_response: reader.pairs(root, "captures", "from"),
        script_pre_request: None,
        script_post_response: None,
        tests: None,
        python: PythonScripts::default(),
        docs: reader.string(root, "docs").filter(|d| !d.is_empty()),
    }
}

/// A folder's name and position.
pub(super) fn folder_meta(doc: &Parsed, reader: &mut Reader<'_>) -> (Option<String>, Option<u32>) {
    let root = doc.as_table();
    (reader.string(root, "name"), reader.order(root))
}

/// The collection's name, ignore list and format version.
pub(super) fn config(
    doc: &Parsed,
    reader: &mut Reader<'_>,
) -> (Option<String>, Option<Vec<String>>, Option<i64>) {
    let root = doc.as_table();
    let ignore = root.get("ignore").map(|item| {
        if let Some(array) = item.as_array() {
            array
                .iter()
                .filter_map(|v| reader.value_string(v, "ignore"))
                .collect()
        } else {
            reader.problem(Some(item), "`ignore` must be a list of folder names".into());
            Vec::new()
        }
    });
    let format = root.get("format").and_then(Item::as_integer);
    (reader.string(root, "name"), ignore, format)
}

pub(super) fn environment(doc: &Parsed, reader: &mut Reader<'_>, name: &str) -> Environment {
    let root = doc.as_table();
    let mut variables: Vec<Variable> = reader
        .pairs(root, "vars", "value")
        .into_iter()
        .map(|p| Variable {
            name: p.name,
            value: p.value,
            enabled: p.enabled,
            secret: false,
        })
        .collect();
    if let Some(item) = root.get("secrets") {
        match item.as_array() {
            Some(array) => {
                for value in array {
                    // A name, or `{ name = "…", enabled = false }` for one
                    // that is switched off.
                    let (secret, enabled) = match value.as_inline_table() {
                        Some(table) => {
                            let Some(name) = reader.string(table, "name") else {
                                reader.value_problem(
                                    value,
                                    "each entry of `secrets` needs a `name`".into(),
                                );
                                continue;
                            };
                            (name, reader.enabled(table))
                        }
                        None => match reader.value_string(value, "secrets") {
                            Some(name) => (name, true),
                            None => continue,
                        },
                    };
                    match variables.iter_mut().find(|v| v.name == secret) {
                        Some(var) => var.secret = true,
                        None => variables.push(Variable {
                            name: secret,
                            value: String::new(),
                            enabled,
                            secret: true,
                        }),
                    }
                }
            }
            None => reader.problem(Some(item), "`secrets` must be a list of names".into()),
        }
    }
    Environment {
        name: name.to_owned(),
        color: reader
            .string(root, "color")
            .and_then(|c| Environment::color_from(&c)),
        variables,
    }
}
