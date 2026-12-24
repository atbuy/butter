//! Reads the model out of parsed `.bru` documents.

use std::path::PathBuf;

use crate::bru::Document;
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, BodyFile, Defaults, Environment, FormPart, KeyValue,
    Method, PartValue, PythonScripts, Request, RequestKind, Variable,
};

/// The names of the blocks that hold a request's method and URL.
pub(super) const METHOD_BLOCKS: [&str; 9] = [
    "get", "post", "put", "patch", "delete", "head", "options", "connect", "trace",
];

/// The `key: value` pairs of a block, or none when it is missing.
pub(super) fn pairs(doc: &Document, block: &str) -> Vec<KeyValue> {
    doc.block(block)
        .and_then(|b| b.as_dict())
        .map_or_default(|dict| {
            dict.entries()
                .map(|e| KeyValue {
                    name: e.key().to_owned(),
                    value: e.value().to_owned(),
                    enabled: e.is_enabled(),
                    about: About {
                        description: e.description().to_owned(),
                        ..About::default()
                    },
                })
                .collect()
        })
}

/// The text of a text block, or `None` when it is missing or empty.
fn text(doc: &Document, block: &str) -> Option<String> {
    doc.block(block)
        .and_then(|b| b.as_text())
        .map(crate::bru::Text::get)
        .filter(|t| !t.is_empty())
}

/// A value from a dictionary block.
pub(super) fn value(doc: &Document, block: &str, key: &str) -> Option<String> {
    doc.block(block)
        .and_then(|b| b.as_dict())
        .and_then(|d| d.get(key))
        .map(str::to_owned)
}

/// Finds the block that names the request's method.
pub(super) fn method_block(doc: &Document) -> Option<(Method, &crate::bru::Block)> {
    doc.blocks().find_map(|block| {
        METHOD_BLOCKS
            .contains(&block.name())
            .then(|| (block.name().parse().ok(), block))
            .and_then(|(method, block)| method.map(|m| (m, block)))
    })
}

pub(super) fn request(doc: &Document, fallback_name: &str) -> Request {
    let name = value(doc, "meta", "name").unwrap_or_else(|| fallback_name.to_owned());
    let kind = match value(doc, "meta", "type").as_deref() {
        Some("graphql") => RequestKind::GraphQl,
        _ => RequestKind::Http,
    };
    let seq = value(doc, "meta", "seq").and_then(|s| s.trim().parse().ok());
    let mut tags = Vec::new();
    if let Some(entry) = doc
        .block("meta")
        .and_then(|b| b.as_dict())
        .and_then(|d| d.entry("tags"))
    {
        for tag in entry.list() {
            super::push_tag(&mut tags, &tag);
        }
    }

    let (method, url, body_mode, auth_mode) = match method_block(doc) {
        Some((method, block)) => {
            let dict = block.as_dict();
            let get = |key| dict.and_then(|d| d.get(key)).map(str::to_owned);
            (
                Some(method),
                get("url").unwrap_or_default(),
                get("body").unwrap_or_else(|| "none".to_owned()),
                get("auth").unwrap_or_else(|| "none".to_owned()),
            )
        }
        None => (None, String::new(), "none".to_owned(), "none".to_owned()),
    };

    Request {
        name,
        kind,
        seq,
        tags,
        method,
        url,
        query: pairs(doc, "params:query"),
        path_params: pairs(doc, "params:path"),
        headers: pairs(doc, "headers"),
        body: body(doc, &body_mode),
        auth: auth(doc, &auth_mode),
        vars_pre_request: pairs(doc, "vars:pre-request"),
        vars_post_response: pairs(doc, "vars:post-response"),
        assertions: pairs(doc, "assert"),
        script_pre_request: text(doc, "script:pre-request"),
        script_post_response: text(doc, "script:post-response"),
        tests: text(doc, "tests"),
        python: PythonScripts::default(),
        docs: text(doc, "docs"),
        settings: pairs(doc, "settings"),
    }
}

pub(super) fn body(doc: &Document, mode: &str) -> Body {
    let text_of = |block| text(doc, block).unwrap_or_default();
    match mode {
        "none" | "" => Body::None,
        "json" => Body::Json(text_of("body:json")),
        "text" => Body::Text(text_of("body:text")),
        "xml" => Body::Xml(text_of("body:xml")),
        "sparql" => Body::Sparql(text_of("body:sparql")),
        "formUrlEncoded" => Body::Form(pairs(doc, "body:form-urlencoded")),
        "multipartForm" => Body::Multipart(
            pairs(doc, "body:multipart-form")
                .into_iter()
                .map(form_part)
                .collect(),
        ),
        "graphql" => Body::GraphQl {
            query: text_of("body:graphql"),
            variables: text_of("body:graphql:vars"),
        },
        "file" => Body::File(
            pairs(doc, "body:file")
                .into_iter()
                .filter_map(|pair| {
                    let part = form_part(pair);
                    let PartValue::Files(paths) = part.value else {
                        return None;
                    };
                    Some(BodyFile {
                        path: paths.into_iter().next()?,
                        content_type: part.content_type,
                        enabled: part.enabled,
                    })
                })
                .collect(),
        ),
        other => Body::Unknown(other.to_owned()),
    }
}

/// Reads a multipart value such as `@file(a.png|b.png) @contentType(image/png)`.
fn form_part(pair: KeyValue) -> FormPart {
    let mut rest = pair.value.trim();
    let mut content_type = None;
    if let Some(at) = rest.rfind("@contentType(")
        && let Some(inner) = rest[at..]
            .strip_prefix("@contentType(")
            .and_then(|s| s.strip_suffix(')'))
    {
        content_type = Some(inner.to_owned());
        rest = rest[..at].trim_end();
    }
    let value = match rest
        .strip_prefix("@file(")
        .and_then(|s| s.strip_suffix(')'))
    {
        // `@file()` is a file part with no file chosen yet.
        Some(paths) => PartValue::Files(
            paths
                .split('|')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect(),
        ),
        None => PartValue::Text(rest.to_owned()),
    };
    FormPart {
        name: pair.name,
        value,
        content_type,
        enabled: pair.enabled,
    }
}

fn auth(doc: &Document, mode: &str) -> Auth {
    let block = format!("auth:{mode}");
    let field = |key: &str| value(doc, &block, key).unwrap_or_default();
    match mode {
        "none" | "" => Auth::None,
        "inherit" => Auth::Inherit,
        "basic" => Auth::Basic {
            username: field("username"),
            password: field("password"),
        },
        "bearer" => Auth::Bearer {
            token: field("token"),
        },
        "digest" => Auth::Digest {
            username: field("username"),
            password: field("password"),
        },
        "ntlm" => Auth::Ntlm {
            username: field("username"),
            password: field("password"),
            domain: field("domain"),
        },
        "wsse" => Auth::Wsse {
            username: field("username"),
            password: field("password"),
        },
        "apikey" => Auth::ApiKey {
            key: field("key"),
            value: field("value"),
            placement: if field("placement").eq_ignore_ascii_case("queryparams") {
                ApiKeyPlacement::Query
            } else {
                ApiKeyPlacement::Header
            },
        },
        "awsv4" => Auth::AwsV4 {
            access_key_id: field("accessKeyId"),
            secret_access_key: field("secretAccessKey"),
            session_token: field("sessionToken"),
            service: field("service"),
            region: field("region"),
            profile_name: field("profileName"),
        },
        "oauth2" => Auth::OAuth2 {
            fields: pairs(doc, &block),
        },
        other => Auth::Unknown {
            mode: other.to_owned(),
            fields: pairs(doc, &block),
        },
    }
}

/// Reads the settings of `collection.bru` or a `folder.bru`. Their auth mode is
/// in an `auth { mode: … }` block; `default_auth` applies when there is none.
pub(super) fn defaults(doc: &Document, default_auth: &str) -> Defaults {
    let auth_mode = value(doc, "auth", "mode").unwrap_or_else(|| default_auth.to_owned());
    Defaults {
        headers: pairs(doc, "headers"),
        auth: auth(doc, &auth_mode),
        vars_pre_request: pairs(doc, "vars:pre-request"),
        vars_post_response: pairs(doc, "vars:post-response"),
        script_pre_request: text(doc, "script:pre-request"),
        script_post_response: text(doc, "script:post-response"),
        tests: text(doc, "tests"),
        python: PythonScripts::default(),
        docs: text(doc, "docs"),
    }
}

/// The `name` and `seq` from a `folder.bru` meta block.
pub(super) fn folder_meta(doc: &Document) -> (Option<String>, Option<u32>) {
    (
        value(doc, "meta", "name"),
        value(doc, "meta", "seq").and_then(|s| s.trim().parse().ok()),
    )
}

pub(super) fn environment(doc: &Document, name: &str) -> Environment {
    let mut variables: Vec<Variable> = pairs(doc, "vars")
        .into_iter()
        .map(|kv| Variable {
            name: kv.name,
            value: kv.value,
            enabled: kv.enabled,
            secret: false,
        })
        .collect();
    if let Some(list) = doc.block("vars:secret").and_then(|b| b.as_list()) {
        for item in list.items() {
            if let Some(existing) = variables.iter_mut().find(|v| v.name == item.value()) {
                existing.secret = true;
            } else {
                variables.push(Variable {
                    name: item.value().to_owned(),
                    value: String::new(),
                    enabled: item.is_enabled(),
                    secret: true,
                });
            }
        }
    }
    Environment {
        name: name.to_owned(),
        color: doc.line("color").and_then(Environment::color_from),
        variables,
    }
}
