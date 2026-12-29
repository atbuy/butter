//! `write_request`: creating a request, and changing one.
//!
//! What an agent writes may later be sent by the user, whom no permission
//! holds back. So it can't name files outside the collection or variables of
//! the shell, and never touches scripts or settings.

use std::collections::BTreeSet;

use butter_core::butter;
use butter_core::capture::{self, CaptureError};
use butter_core::model::{ApiKeyPlacement, BodyFile, FormPart, Method, RequestKind};
use butter_core::secret_check;
use butter_core::url_params;

use super::*;

const VARIABLE: &str = "Write it as a variable, such as `{{token}}`, and ask the user to set that \
                        variable in the environment as a secret.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WriteRequest {
    collection: Option<String>,
    request: Option<String>,
    version: Option<String>,
    folder: Option<String>,
    name: Option<String>,
    method: Option<String>,
    url: Option<String>,
    query: Option<Vec<Pair>>,
    path_params: Option<Vec<Pair>>,
    headers: Option<Vec<Pair>>,
    body: Option<NewBody>,
    auth: Option<NewAuth>,
    captures: Option<Vec<Capture>>,
    docs: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    name: String,
    #[serde(default)]
    value: String,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    name: String,
    from: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    value: Option<String>,
    file: Option<String>,
    content_type: Option<String>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum NewBody {
    None {},
    /// Agents give JSON as text, or as it is.
    Json {
        content: Value,
    },
    Text {
        content: String,
    },
    Xml {
        content: String,
    },
    Graphql {
        content: String,
        variables: Option<Value>,
    },
    Form {
        fields: Vec<Pair>,
    },
    Multipart {
        fields: Vec<Field>,
    },
    File {
        file: String,
        content_type: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum NewAuth {
    None {},
    Inherit {},
    Basic {
        username: String,
        password: String,
    },
    Digest {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
    ApiKey {
        key: String,
        value: String,
        #[serde(default, rename = "in")]
        placement: Placement,
    },
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Placement {
    #[default]
    Header,
    Query,
}

/// What was done, to which request, and its files before.
type Written = (Changed, PathBuf, Before);

impl Butter {
    pub(super) fn write_request(
        &self,
        agents: &Agents,
        asked: &WriteRequest,
        call: &Call,
    ) -> Answer {
        let collection = self.collection(asked.collection.as_deref())?;
        let permissions = agents.permissions(&collection.root);
        match permissions.files {
            FileChanges::None => {
                return Err(format!("Not saved: {}", refused(&Refusal::Files)));
            }
            FileChanges::Tests => {
                return Err(format!("Not saved: {}", refused(&Refusal::Requests)));
            }
            FileChanges::Everything => {}
        }
        let hide = self.hide(&permissions.hidden);
        let _one = lock(&self.writing);
        let writer = Writer {
            root: &collection.root,
            hide: &hide,
            dotenv: permissions.dotenv,
        };
        let done = match (&asked.request, &asked.name) {
            (Some(request), None) => edit(&collection, request, asked, &writer),
            (None, Some(name)) => create(&collection, name, asked, &writer),
            _ => Err(
                "give `request` and `version` to change a request, or `name` to create one. A \
                 request can't be renamed here."
                    .to_owned(),
            ),
        };
        let (what, path, before) = done.map_err(|why| hide.text(&format!("Not saved: {why}")))?;
        let collection =
            Collection::open(&collection.root).map_err(|err| format!("Saved, but {err}"))?;
        let (_, entry) = find(&collection, &slashes(&path))?;
        self.changed(&collection.root, entry, what, before, call);
        let request = &entry.request;
        let what = match what {
            Changed::Created => "Created",
            _ => "Saved",
        };
        let mut out = format!(
            "{what} {}: {} {}\n",
            slashes(&path),
            request.method.map_or("GET", |m| m.as_str()),
            request.url
        );
        for note in notes(&collection, entry) {
            let _ = writeln!(out, "note: {note}");
        }
        let _ = write!(
            out,
            "version: {}",
            version(&collection.root.join(&entry.path))?
        );
        Ok(hide.text(&out))
    }
}

fn edit(
    collection: &Collection,
    request: &str,
    asked: &WriteRequest,
    writer: &Writer<'_>,
) -> Result<Written, String> {
    let (_, entry) = find(collection, request)?;
    if asked.folder.is_some() {
        return Err("a request can't be moved here: leave out `folder`.".to_owned());
    }
    let Some(read) = &asked.version else {
        return Err("give the `version` that get_request gave.".to_owned());
    };
    if let Some(why) = &entry.read_only {
        return Err(format!("this file can't be edited, because {why}"));
    }
    let mut file = open_as_read(&collection.root.join(&entry.path), read)
        .map_err(|why| why.trim_start_matches("Not saved: ").to_owned())?;
    let current = file.request();
    let wanted = writer.request(&current, asked)?;
    if wanted == current {
        return Err("nothing would change.".to_owned());
    }
    let before = Before::of(&collection.root, &entry.path);
    file.save_request(&wanted).map_err(|err| err.to_string())?;
    Ok((Changed::Request, entry.path.clone(), before))
}

fn create(
    collection: &Collection,
    name: &str,
    asked: &WriteRequest,
    writer: &Writer<'_>,
) -> Result<Written, String> {
    if asked.version.is_some() {
        return Err("a new request has no `version`: leave it out.".to_owned());
    }
    if asked.url.is_none() {
        return Err("a new request needs a `url`.".to_owned());
    }
    let created = |path: PathBuf| {
        let before = Before::of(&collection.root, &path).none();
        (Changed::Created, path, before)
    };
    let new = Request {
        name: name.trim().to_owned(),
        method: Some(Method::Get),
        auth: Auth::Inherit,
        ..Request::default()
    };
    // Before any folder is made.
    let wanted = writer.request(&new, asked)?;
    if wanted.name.is_empty() || wanted.name.contains(['\n', '\r']) {
        return Err("`name` has to be one line of text.".to_owned());
    }
    let (dir, missing) = split_folder(collection, asked.folder.as_deref().unwrap_or_default())?;
    if missing.is_empty() {
        let there = collection.requests().into_iter().find(|(_, entry)| {
            entry.path.parent() == Some(&dir)
                && entry.request.name.to_lowercase() == wanted.name.to_lowercase()
        });
        if let Some((_, entry)) = there {
            return Err(format!(
                "there is already a request with this name: {}. Read it with get_request, then \
                 change it with its version.",
                slashes(&entry.path)
            ));
        }
        let path = collection
            .add_request(&dir, &wanted)
            .map_err(|err| err.to_string())?;
        return Ok(created(path));
    }

    let mut made: Option<PathBuf> = None;
    let mut at = dir;
    let mut add = || -> Result<PathBuf, String> {
        // Read again for each: a folder is added to what is there.
        let open = || Collection::open(&collection.root).map_err(|err| err.to_string());
        for name in &missing {
            at = open()?
                .create_folder(&at, name)
                .map_err(|err| err.to_string())?;
            made.get_or_insert_with(|| at.clone());
        }
        open()?
            .add_request(&at, &wanted)
            .map_err(|err| err.to_string())
    };
    let added = add();
    if added.is_err()
        && let Some(made) = made
    {
        // Made just now, and only for this request.
        let _ = fs::remove_dir_all(collection.root.join(made));
    }
    Ok(created(added?))
}

/// The folder that is there, and the names of those to make inside it.
fn split_folder(collection: &Collection, asked: &str) -> Result<(PathBuf, Vec<String>), String> {
    let mut dir = PathBuf::new();
    let mut missing = Vec::new();
    for part in Path::new(asked.trim()).components() {
        let name = match part {
            Component::CurDir => continue,
            Component::Normal(name) => name.to_string_lossy().into_owned(),
            _ => {
                return Err(format!(
                    "`{asked}` isn't a folder inside the collection, such as `orders/admin`."
                ));
            }
        };
        if name.starts_with('.') {
            return Err(format!("the folder `{name}` can't start with a dot."));
        }
        let there = collection
            .items_in(&dir)
            .filter(|_| missing.is_empty())
            .into_iter()
            .flatten()
            .filter(|node| matches!(node, Node::Folder(_)))
            .map(Node::path)
            .find(|path| {
                path.file_name()
                    .is_some_and(|n| n.to_string_lossy().to_lowercase() == name.to_lowercase())
            });
        match there {
            Some(path) => dir = path.to_path_buf(),
            None => missing.push(name),
        }
    }
    Ok((dir, missing))
}

/// Turns what an agent gave into a request, refusing what must not be in one.
struct Writer<'a> {
    root: &'a Path,
    hide: &'a Hide,
    dotenv: bool,
}

impl Writer<'_> {
    fn request(&self, current: &Request, asked: &WriteRequest) -> Result<Request, String> {
        let mut new = current.clone();
        if let Some(method) = &asked.method {
            new.method = Some(
                method
                    .trim()
                    .parse::<Method>()
                    .map_err(|e| format!("{e}."))?,
            );
        }
        if let Some(url) = &asked.url {
            self.url(&mut new, url)?;
        }
        if let Some(query) = &asked.query {
            new.query = self.pairs(&current.query, query, "query parameter", true)?;
            new.url = url_params::url_with_query(&new.url, &new.query);
        }
        if let Some(params) = &asked.path_params {
            for param in self.pairs(&current.path_params, params, "path parameter", true)? {
                let Some(place) = new.path_params.iter_mut().find(|p| p.name == param.name) else {
                    return Err(format!("the URL has no path parameter `:{}`.", param.name));
                };
                *place = param;
            }
        }
        if let Some(headers) = &asked.headers {
            new.headers = self.pairs(&current.headers, headers, "header", true)?;
        }
        if let Some(body) = &asked.body {
            new.body = self.body(&current.body, body)?;
            new.kind = if matches!(new.body, Body::GraphQl { .. }) {
                RequestKind::GraphQl
            } else {
                RequestKind::Http
            };
        }
        if let Some(auth) = &asked.auth {
            new.auth = auth_of(auth)?;
        }
        if let Some(captures) = &asked.captures {
            new.vars_post_response = self.captures(&current.vars_post_response, captures)?;
        }
        if let Some(docs) = &asked.docs {
            let docs = docs.trim();
            new.docs = (!docs.is_empty()).then(|| docs.to_owned());
        }
        self.check(current, &new)?;
        Ok(new)
    }

    fn url(&self, new: &mut Request, url: &str) -> Result<(), String> {
        let url = url.trim();
        if url.is_empty() || url.contains(['\n', '\r']) {
            return Err("`url` has to be one line, such as `{{baseUrl}}/orders/:id`.".to_owned());
        }
        // Given back as it was shown.
        if !(url.contains(HIDDEN) && url == self.hide.text(&new.url)) {
            url.clone_into(&mut new.url);
        }
        let before = std::mem::take(&mut new.query);
        new.query = url_params::query_from_url(&before, &new.url);
        for pair in new.query.iter().filter(|p| p.enabled) {
            if !before
                .iter()
                .any(|b| b.name == pair.name && b.value == pair.value)
            {
                self.literal(&pair.name, &pair.value, "query parameter")?;
            }
        }
        new.path_params = url_params::path_params_from_url(&new.path_params, &new.url);
        Ok(())
    }

    /// `wanted` in place of `current`: what the file says about each is kept,
    /// and so are those the user switched off.
    fn pairs(
        &self,
        current: &[KeyValue],
        wanted: &[Pair],
        what: &str,
        plain: bool,
    ) -> Result<Vec<KeyValue>, String> {
        let mut left: Vec<&KeyValue> = current.iter().collect();
        let mut out = Vec::with_capacity(wanted.len());
        for pair in wanted {
            let name = pair.name.trim();
            if name.is_empty() || name.contains(['\n', '\r']) {
                return Err(format!("every {what} needs a name on one line."));
            }
            if plain && pair.value.contains(['\n', '\r']) {
                return Err(format!("the {what} `{name}` has a line break."));
            }
            let same = left
                .iter()
                .position(|p| p.name.eq_ignore_ascii_case(name))
                .map(|at| left.remove(at));
            let value = match same {
                Some(same) if pair.value == same.value || self.shown(same) == pair.value => {
                    same.value.clone()
                }
                _ => {
                    if plain {
                        self.literal(name, &pair.value, what)?;
                    }
                    pair.value.clone()
                }
            };
            out.push(KeyValue {
                name: name.to_owned(),
                value,
                enabled: pair.enabled.unwrap_or(true),
                about: same.map_or_default(|p| p.about.clone()),
            });
        }
        out.extend(left.into_iter().filter(|p| !p.enabled).cloned());
        Ok(out)
    }

    /// The value as `get_request` gives it.
    fn shown(&self, pair: &KeyValue) -> String {
        self.hide.value_of(&pair.name, &pair.value)
    }

    /// Refuses a value written out where a secret belongs.
    fn literal(&self, name: &str, value: &str, what: &str) -> Result<(), String> {
        if value.contains("{{") || self.hide.value_of(name, value) != HIDDEN {
            return Ok(());
        }
        Err(format!("the {what} `{name}` holds a secret. {VARIABLE}"))
    }

    fn body(&self, current: &Body, wanted: &NewBody) -> Result<Body, String> {
        let json = |value: &Value| match value {
            Value::String(text) => text.trim().to_owned(),
            other => serde_json::to_string_pretty(other).unwrap_or_default(),
        };
        let ends = |text: &str| text.trim_end().to_owned();
        Ok(match wanted {
            NewBody::None {} => Body::None,
            NewBody::Json { content } => Body::Json(json(content)),
            NewBody::Text { content } => Body::Text(ends(content)),
            NewBody::Xml { content } => Body::Xml(ends(content)),
            NewBody::Graphql { content, variables } => Body::GraphQl {
                query: ends(content),
                variables: variables.as_ref().map_or_default(json),
            },
            NewBody::Form { fields } => {
                let before = match current {
                    Body::Form(fields) => fields.as_slice(),
                    _ => &[],
                };
                Body::Form(self.pairs(before, fields, "form field", false)?)
            }
            NewBody::Multipart { fields } => Body::Multipart(self.parts(current, fields)?),
            NewBody::File { file, content_type } => Body::File(vec![BodyFile {
                path: self.file(file)?,
                content_type: one_line(content_type.as_deref())?,
                enabled: true,
            }]),
        })
    }

    fn parts(&self, current: &Body, wanted: &[Field]) -> Result<Vec<FormPart>, String> {
        let mut left: Vec<&FormPart> = match current {
            Body::Multipart(parts) => parts.iter().collect(),
            _ => Vec::new(),
        };
        let mut out = Vec::with_capacity(wanted.len());
        for field in wanted {
            let name = field.name.trim();
            if name.is_empty() || name.contains(['\n', '\r']) {
                return Err("every form field needs a name on one line.".to_owned());
            }
            let same = left
                .iter()
                .position(|p| p.name == name)
                .map(|at| left.remove(at));
            let value = match (&field.value, &field.file) {
                (Some(text), None) => PartValue::Text(match same.map(|p| &p.value) {
                    Some(PartValue::Text(old)) if self.hide.value_of(name, old) == *text => {
                        old.clone()
                    }
                    _ => text.clone(),
                }),
                (None, Some(file)) => PartValue::Files(vec![self.file(file)?]),
                _ => {
                    return Err(format!(
                        "the form field `{name}` needs a `value` or a `file`."
                    ));
                }
            };
            out.push(FormPart {
                name: name.to_owned(),
                value,
                content_type: match &field.content_type {
                    Some(kind) => one_line(Some(kind))?,
                    None => same.and_then(|p| p.content_type.clone()),
                },
                enabled: field.enabled.unwrap_or(true),
                about: same.map_or_default(|p| p.about.clone()),
            });
        }
        out.extend(left.into_iter().filter(|p| !p.enabled).cloned());
        Ok(out)
    }

    /// A file to send: one of the collection's own, and none that is hidden.
    fn file(&self, asked: &str) -> Result<PathBuf, String> {
        let path = Path::new(asked.trim());
        let inside = |path: &Path| {
            path.components().next().is_some()
                && path.components().all(|part| match part {
                    Component::Normal(name) => !name.to_string_lossy().starts_with('.'),
                    _ => false,
                })
        };
        let refuse = || {
            format!(
                "`{asked}` isn't a file of the collection. A request you write can only send \
                 files inside the collection's folder, by their path from there."
            )
        };
        if !inside(path) || asked.contains("{{") {
            return Err(refuse());
        }
        // Where it really is, links followed.
        let real = self
            .root
            .canonicalize()
            .and_then(|root| Ok((self.root.join(path).canonicalize()?, root)));
        match real {
            Ok((file, root)) if file.is_file() && file.strip_prefix(&root).is_ok_and(inside) => {
                Ok(path.to_path_buf())
            }
            _ => Err(refuse()),
        }
    }

    fn captures(&self, current: &[KeyValue], wanted: &[Capture]) -> Result<Vec<KeyValue>, String> {
        let empty = Response {
            version: String::new(),
            status: 0,
            reason: String::new(),
            headers: Vec::new(),
            body: Vec::new(),
            encoded_size: 0,
            decode_error: None,
        };
        let mut pairs = Vec::with_capacity(wanted.len());
        for capture in wanted {
            if let Err(why @ CaptureError::Unsupported(_)) =
                capture::evaluate(&capture.from, &empty)
            {
                return Err(format!("{why}."));
            }
            pairs.push(Pair {
                name: capture.name.clone(),
                value: capture.from.trim().to_owned(),
                enabled: None,
            });
        }
        self.pairs(current, &pairs, "capture", true)
    }

    /// Looks at the whole request once more, so that nothing slips through a
    /// field of its own. What was there before isn't the agent's.
    fn check(&self, current: &Request, new: &Request) -> Result<(), String> {
        let (before, after) = (butter::write::request(current), butter::write::request(new));
        let marks = |text: &str| self.hide.known(text).matches(HIDDEN).count();
        if after.matches(HIDDEN).count() > before.matches(HIDDEN).count() {
            return Err(format!(
                "it holds \"{HIDDEN}\", which stands for a value you can't see. Leave that part \
                 out to keep it, or use a variable."
            ));
        }
        if marks(&after) > marks(&before) {
            return Err(format!("it holds the value of a secret. {VARIABLE}"));
        }
        let shapes = |text: &str| -> BTreeSet<String> {
            secret_check::check_text("", text, &[])
                .into_iter()
                .map(|finding| finding.value)
                .collect()
        };
        let old = shapes(&before);
        if let Some(found) = secret_check::check_text("", &after, &[])
            .into_iter()
            .find(|finding| !old.contains(&finding.value))
        {
            return Err(format!("{} is a secret. {VARIABLE}", found.masked()));
        }
        let had = names(&before);
        let allowed: BTreeSet<String> = if self.dotenv {
            vars::dotenv(self.root)
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        } else {
            BTreeSet::new()
        };
        for name in names(&after).difference(&had) {
            if let Some(shell) = name.strip_prefix("process.env.")
                && !allowed.contains(shell)
            {
                return Err(format!(
                    "`{{{{{name}}}}}` isn't open to agents. Use a variable of the environment."
                ));
            }
        }
        Ok(())
    }
}

fn auth_of(wanted: &NewAuth) -> Result<Auth, String> {
    let secret = |value: &str, what: &str| {
        if value.is_empty() || value.contains("{{") && !value.contains(['\n', '\r']) {
            Ok(value.to_owned())
        } else {
            Err(format!("the {what} is written out. {VARIABLE}"))
        }
    };
    Ok(match wanted {
        NewAuth::None {} => Auth::None,
        NewAuth::Inherit {} => Auth::Inherit,
        NewAuth::Basic { username, password } => Auth::Basic {
            username: username.clone(),
            password: secret(password, "password")?,
        },
        NewAuth::Digest { username, password } => Auth::Digest {
            username: username.clone(),
            password: secret(password, "password")?,
        },
        NewAuth::Bearer { token } => Auth::Bearer {
            token: secret(token, "token")?,
        },
        NewAuth::ApiKey {
            key,
            value,
            placement,
        } => Auth::ApiKey {
            key: key.clone(),
            value: secret(value, "API key")?,
            placement: match placement {
                Placement::Header => ApiKeyPlacement::Header,
                Placement::Query => ApiKeyPlacement::Query,
            },
        },
    })
}

fn one_line(text: Option<&str>) -> Result<Option<String>, String> {
    match text.map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) if text.contains(['\n', '\r']) => {
            Err("`content_type` has to be one line.".to_owned())
        }
        text => Ok(text.map(str::to_owned)),
    }
}

/// The variables a text uses.
fn names(text: &str) -> BTreeSet<String> {
    vars::placeholders(text)
        .into_iter()
        .map(|p| p.name)
        .collect()
}

/// What to look at after a request was written.
fn notes(collection: &Collection, entry: &RequestEntry) -> Vec<String> {
    let request = &entry.request;
    let mut notes = Vec::new();
    let specifications = Specifications::of(collection);
    if specifications.at(&entry.path).is_some_and(|s| s.is_ok()) {
        notes.push(match specifications.operation_of(entry, None) {
            Some((_, operation)) => format!(
                "it is for {} of the specification: compare them with get_specification.",
                operation.name()
            ),
            None => "the specification has no operation with this method and path.".to_owned(),
        });
    }
    if let Body::Json(text) = &request.body {
        // Variables can stand for a number or a whole value.
        let mut filled = String::new();
        let mut from = 0;
        for place in vars::placeholders(text) {
            filled.push_str(&text[from..place.range.start]);
            filled.push('0');
            from = place.range.end;
        }
        filled.push_str(&text[from..]);
        if let Err(err) = serde_json::from_str::<serde::de::IgnoredAny>(&filled) {
            notes.push(format!("the body isn't valid JSON: {err}."));
        }
    }
    let set = defined(collection);
    let bare = Request {
        docs: None,
        ..request.clone()
    };
    for name in names(&butter::write::request(&bare)) {
        if !name.starts_with('$') && !name.starts_with("process.env.") && !set.contains(&name) {
            notes.push(format!(
                "no environment, folder or request sets {{{{{name}}}}}. Unless a script does, ask \
                 the user to add it to the environments."
            ));
        }
    }
    notes
}

/// The variables that something in the collection sets.
fn defined(collection: &Collection) -> BTreeSet<String> {
    let requests = collection.requests();
    let defaults = std::iter::once(&collection.defaults)
        .chain(requests.iter().flat_map(|(f, _)| f).map(|f| &f.defaults));
    let mut names: BTreeSet<String> = collection
        .environments
        .iter()
        .flat_map(|e| &e.variables)
        .map(|v| v.name.clone())
        .collect();
    let mut add = |pairs: &[KeyValue]| names.extend(pairs.iter().map(|p| p.name.clone()));
    for defaults in defaults {
        add(&defaults.vars_pre_request);
        add(&defaults.vars_post_response);
    }
    for (_, entry) in &requests {
        add(&entry.request.vars_pre_request);
        add(&entry.request.vars_post_response);
    }
    names
}
