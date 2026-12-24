//! The examples of a request: named responses kept with it.
//!
//! They go where the collection's format keeps them: in `example { … }`
//! blocks of a `.bru` file, in the `examples` list of an OpenCollection
//! file, and in `<stem>.examples.toml` beside a `.butter` file. An edit
//! rewrites only the parts of an example that changed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike};

use super::apply::{body_mode, bru_body, keep_place, sync_pairs};
use super::request_file::{Doc, FileError, RequestFile, write_atomically};
use super::{bru_map, butter_map, oc_map};
use crate::bru::{Block, Document};
use crate::butter::{self, TomlFile, normalize, syntax_error};
use crate::http::status_reason;
use crate::model::{ContentKind, Example, ExampleRequest, ExampleResponse, KeyValue, RequestKind};
use crate::yaml::{self, Node, Path as YamlPath, Value};

/// What the file beside a `.butter` file is called, after its stem.
pub(super) const SUFFIX: &str = "examples.toml";
const BLOCK: &str = "example";

/// Where and why examples couldn't be read.
pub(super) type Problem = (Option<usize>, String);

/// What a list of examples shows of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleSummary {
    pub name: String,
    pub status: Option<u16>,
}

impl ExampleSummary {
    pub(super) fn of(example: &Example) -> Self {
        Self {
            name: example.name.clone(),
            status: example.response.status,
        }
    }
}

impl RequestFile {
    /// The request's examples as they stand, unsaved edits included.
    ///
    /// # Errors
    ///
    /// Returns where one of them can't be read.
    pub fn examples(&self) -> Result<Vec<Example>, FileError> {
        let (path, read) = match (&self.doc, &self.examples) {
            (Doc::Bru(doc), _) => (self.path().to_path_buf(), from_bru(doc)),
            (Doc::Yaml(doc), _) => (self.path().to_path_buf(), from_yaml(doc)),
            (Doc::Butter(_), Some(file)) => (self.examples_path(), from_toml(&file.to_string())),
            (Doc::Butter(_), None) => {
                let path = self.examples_path();
                let read = read_beside(&path);
                (path, read)
            }
        };
        read.map_err(|(line, message)| FileError::Parse {
            path,
            line: line.unwrap_or(1),
            message,
        })
    }

    /// The file the examples are kept in: the request's own, or the one
    /// beside a `.butter` file.
    pub fn examples_path(&self) -> PathBuf {
        match self.doc {
            Doc::Butter(_) => self.path().with_extension(SUFFIX),
            Doc::Bru(_) | Doc::Yaml(_) => self.path().to_path_buf(),
        }
    }

    /// What `example` alone looks like in this request's format, to show
    /// before it is written.
    ///
    /// # Errors
    ///
    /// Returns why the file can't hold it.
    pub fn example_text(&self, example: &Example) -> Result<String, FileError> {
        let mut alone = Self::unsaved(self.path().to_path_buf(), "")?.without_examples();
        alone.insert_example(0, example)?;
        let text = match alone.doc {
            Doc::Butter(_) => alone.examples_text().unwrap_or_default(),
            Doc::Bru(_) | Doc::Yaml(_) => alone.text()?,
        };
        Ok(text.trim().to_owned() + "\n")
    }

    /// Adds an example before the one at `index`, or as the last one.
    ///
    /// # Errors
    ///
    /// Returns why the file can't hold it, or can't be read.
    pub fn insert_example(&mut self, index: usize, example: &Example) -> Result<(), FileError> {
        let count = self.examples()?.len();
        let index = index.min(count);
        self.check_fits(example)?;
        if matches!(self.doc, Doc::Butter(_)) {
            self.butter_examples()?;
        }
        match (&mut self.doc, &mut self.examples) {
            (Doc::Bru(doc), _) => {
                let mut block = Block::text(BLOCK, "");
                if bru_update(&mut block, &Example::default(), example).is_err() {
                    return Err(self.refuse("the example couldn't be written"));
                }
                doc.insert_nth(index, block);
            }
            (Doc::Yaml(_), _) => {
                self.edit_yaml(|doc| doc.insert(&["examples"], index, value(example)));
            }
            (Doc::Butter(_), Some(file)) => {
                toml_insert(file.document_mut(), index, new_table(example));
            }
            (Doc::Butter(_), None) => unreachable!("read just above"),
        }
        Ok(())
    }

    /// Makes the example at `index` the given one, rewriting only what
    /// differs.
    ///
    /// # Errors
    ///
    /// Returns why the file can't hold it, or can't be read.
    pub fn set_example(&mut self, index: usize, example: &Example) -> Result<(), FileError> {
        let examples = self.examples()?;
        let Some(old) = examples.get(index) else {
            return Err(self.refuse("the example isn't there anymore"));
        };
        if old == example {
            return Ok(());
        }
        self.check_fits(example)?;
        if matches!(self.doc, Doc::Butter(_)) {
            self.butter_examples()?;
        }
        match (&mut self.doc, &mut self.examples) {
            (Doc::Bru(doc), _) => {
                let done = doc
                    .blocks_mut()
                    .filter(|b| b.name() == BLOCK)
                    .nth(index)
                    .is_some_and(|block| bru_update(block, old, example).is_ok());
                if !done {
                    return Err(self.refuse("the example couldn't be written"));
                }
            }
            (Doc::Yaml(_), _) => {
                let (old, new) = (value(old), value(example));
                let path = YamlPath::from(&["examples"]).join(index);
                self.edit_yaml(|doc| doc.update(path, &old, &new));
            }
            (Doc::Butter(_), Some(file)) => {
                if let Some(table) = file
                    .document_mut()
                    .get_mut(BLOCK)
                    .and_then(Item::as_array_of_tables_mut)
                    .and_then(|all| all.get_mut(index))
                {
                    toml_update(table, old, example);
                }
            }
            (Doc::Butter(_), None) => unreachable!("read just above"),
        }
        Ok(())
    }

    /// Takes out the example at `index`.
    ///
    /// # Errors
    ///
    /// Returns why the examples can't be read.
    pub fn remove_example(&mut self, index: usize) -> Result<(), FileError> {
        if index >= self.examples()?.len() {
            return Err(self.refuse("the example isn't there anymore"));
        }
        if matches!(self.doc, Doc::Butter(_)) {
            self.butter_examples()?;
        }
        match (&mut self.doc, &mut self.examples) {
            (Doc::Bru(doc), _) => {
                doc.remove_nth(BLOCK, index);
            }
            (Doc::Yaml(_), _) => {
                let path = YamlPath::from(&["examples"]).join(index);
                self.edit_yaml(|doc| doc.remove(path).map(|_| ()));
            }
            (Doc::Butter(_), Some(file)) => {
                if let Some(all) = toml_list(file.document_mut()) {
                    all.remove(index);
                    tidy(file.document_mut());
                }
            }
            (Doc::Butter(_), None) => unreachable!("read just above"),
        }
        Ok(())
    }

    /// Moves the example at `from` so that it ends up at `to`, exactly as
    /// it is written.
    ///
    /// # Errors
    ///
    /// Returns why the examples can't be read.
    pub fn move_example(&mut self, from: usize, to: usize) -> Result<(), FileError> {
        let count = self.examples()?.len();
        if from >= count {
            return Err(self.refuse("the example isn't there anymore"));
        }
        let to = to.min(count - 1);
        if from == to {
            return Ok(());
        }
        if matches!(self.doc, Doc::Butter(_)) {
            self.butter_examples()?;
        }
        match (&mut self.doc, &mut self.examples) {
            (Doc::Bru(doc), _) => {
                if let Some(block) = doc.remove_nth(BLOCK, from) {
                    doc.insert_nth(to, block);
                }
            }
            (Doc::Yaml(doc), _) => {
                let path = YamlPath::from(&["examples"]).join(from);
                let Some(moved) = doc.get(path.clone()).map(Node::to_value) else {
                    return Ok(());
                };
                self.edit_yaml(|doc| {
                    doc.remove(path)?;
                    doc.insert(&["examples"], to, moved)
                });
            }
            (Doc::Butter(_), Some(file)) => {
                if let Some(all) = toml_list(file.document_mut()) {
                    let table = all.remove(from);
                    toml_insert(file.document_mut(), to, table);
                }
            }
            (Doc::Butter(_), None) => unreachable!("read just above"),
        }
        Ok(())
    }

    /// Writes the examples beside a `.butter` file, if they were edited. A
    /// file left without any goes.
    pub(super) fn save_examples(&mut self) -> Result<(), FileError> {
        let Some(file) = &self.examples else {
            return Ok(());
        };
        let path = self.examples_path();
        let text = file.to_string();
        let written = if text.trim().is_empty() {
            match fs::remove_file(&path) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            }
        } else if fs::read_to_string(&path).is_ok_and(|now| now == text) {
            Ok(())
        } else {
            write_atomically(&path, &text)
        };
        written.map_err(|source| FileError::Io { path, source })?;
        self.examples = None;
        Ok(())
    }

    /// The text of the examples to write beside a `.butter` file.
    pub(super) fn examples_text(&self) -> Option<String> {
        self.examples
            .as_ref()
            .map(TomlFile::to_string)
            .filter(|text| !text.trim().is_empty())
    }

    /// Leaves out what is on disk beside a `.butter` file, for a file that
    /// is only written as text.
    pub(super) fn without_examples(mut self) -> Self {
        if matches!(self.doc, Doc::Butter(_)) {
            self.examples = TomlFile::parse("").ok();
        }
        self
    }

    /// What the examples have that Butter doesn't read, such as
    /// `response.time`.
    pub(super) fn unknown_in_examples(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.doc {
            Doc::Bru(doc) => {
                for block in doc.blocks().filter(|b| b.name() == BLOCK) {
                    let Ok(top) = nested(block) else { continue };
                    bru_unknown(&top.doc, "", &["name", "description"], &mut out);
                    let parts: [(&str, &[&str]); 2] =
                        [("request", &["url", "method", "mode"]), ("response", &[])];
                    for (name, keys) in parts {
                        if let Some(Ok(part)) = top.doc.block(name).map(nested) {
                            bru_unknown(&part.doc, name, keys, &mut out);
                        }
                    }
                }
            }
            Doc::Yaml(doc) => {
                let list = doc.get(&["examples"]);
                for node in list.into_iter().flat_map(Node::items) {
                    for (part, known) in KNOWN {
                        let steps = part.split('.').filter(|p| !p.is_empty());
                        let found = steps.into_iter().try_fold(node, Node::get);
                        let keys = found.into_iter().flat_map(Node::entries);
                        note_unknown(keys.map(|(k, _)| k.to_owned()), part, known, &mut out);
                    }
                }
            }
            Doc::Butter(_) => {
                let text = fs::read_to_string(self.examples_path()).unwrap_or_default();
                let Ok(doc) = normalize(&text).0.parse::<DocumentMut>() else {
                    return out;
                };
                let keys = doc.iter().map(|(k, _)| k.to_owned());
                note_unknown(keys, "", &[BLOCK, "format"], &mut out);
                let mut doc = doc;
                as_tables(&mut doc);
                for table in toml_list(&mut doc).iter().flat_map(|all| all.iter()) {
                    for (part, known) in KNOWN {
                        let node = part.split('.').filter(|p| !p.is_empty());
                        let node = node
                            .into_iter()
                            .try_fold(table as &dyn TableLike, |t, key| {
                                t.get(key)?.as_table_like()
                            });
                        let keys = node
                            .into_iter()
                            .flat_map(TableLike::iter)
                            .map(|(k, _)| k.to_owned());
                        note_unknown(keys, part, known, &mut out);
                    }
                }
            }
        }
        out
    }

    /// Reads the file beside a `.butter` file for editing.
    fn butter_examples(&mut self) -> Result<(), FileError> {
        if self.examples.is_some() {
            return Ok(());
        }
        let path = self.examples_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(FileError::Io { path, source }),
        };
        let mut file = TomlFile::parse(&text).map_err(|err| FileError::Parse {
            path,
            line: err.line(),
            message: err.message().to_owned(),
        })?;
        as_tables(file.document_mut());
        self.examples = Some(file);
        Ok(())
    }

    /// Refuses what the file's format has no way to write.
    fn check_fits(&self, example: &Example) -> Result<(), FileError> {
        let bru = matches!(self.doc, Doc::Bru(_));
        match misfit(example).filter(|_| bru) {
            Some(reason) => Err(self.refuse(reason)),
            None => Ok(()),
        }
    }

    fn refuse(&self, reason: &str) -> FileError {
        FileError::ReadOnly {
            path: self.examples_path(),
            reason: reason.to_owned(),
        }
    }
}

/// Why a `.bru` file can't hold an example, when it can't.
pub(super) fn misfit(example: &Example) -> Option<&'static str> {
    const QUOTES: &str = "a .bru file can't hold ''' in an example";
    let quotes = |text: &str| text.contains("'''");
    // Alone, the quotes would start a value of several lines.
    let alone = |text: &str| text.trim() == "'''";
    let breaks = |text: &str| text.contains(['\n', '\r']);
    let pairs: Vec<&KeyValue> = [
        &example.response.headers,
        &example.request.headers,
        &example.request.query,
        &example.request.path_params,
    ]
    .into_iter()
    .flatten()
    .collect();
    if quotes(&example.response.body)
        || example.description.as_deref().is_some_and(quotes)
        || alone(&example.name)
        || pairs.iter().any(|p| alone(&p.value))
    {
        return Some(QUOTES);
    }
    let lines = [
        &example.name,
        &example.request.url,
        &example.response.reason,
    ];
    if lines.into_iter().any(|l| breaks(l)) || pairs.iter().any(|p| breaks(&p.name)) {
        return Some("a name, address or status can't have a line break");
    }
    None
}

/// The status words as given, or the usual ones when there are none.
fn reason(status: Option<u16>, given: Option<&str>) -> String {
    match given.map(str::trim).filter(|r| !r.is_empty()) {
        Some(given) => given.to_owned(),
        None => status.map_or("", status_reason).to_owned(),
    }
}

/// The parts of an example and the keys each can have, in the formats that
/// keep examples as nested settings.
const KNOWN: [(&str, &[&str]); 4] = [
    ("", &["name", "description", "request", "response"]),
    (
        "request",
        &["method", "url", "params", "path_params", "headers", "body"],
    ),
    (
        "response",
        &["status", "statusText", "reason", "headers", "body"],
    ),
    ("response.body", &["type", "data", "content"]),
];

fn note_unknown(
    keys: impl Iterator<Item = String>,
    part: &str,
    known: &[&str],
    out: &mut Vec<String>,
) {
    for key in keys.filter(|k| !known.contains(&k.as_str())) {
        let name = if part.is_empty() {
            key
        } else {
            format!("{part}.{key}")
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
}

fn bru_unknown(doc: &Document, part: &str, loose: &[&str], out: &mut Vec<String>) {
    for block in doc.blocks() {
        if block.name().is_empty() {
            let keys = block
                .as_dict()
                .into_iter()
                .flat_map(crate::bru::Dict::entries);
            note_unknown(keys.map(|e| e.key().to_owned()), part, loose, out);
            continue;
        }
        let known: &[&str] = match part {
            "" => &["request", "response"],
            "request" => &["params:query", "params:path", "headers"],
            _ => &["headers", "status", "body"],
        };
        let body = part == "request" && block.name().starts_with("body:");
        if !body {
            note_unknown([block.name().to_owned()].into_iter(), part, known, out);
        }
    }
}

// ----- .bru -----

/// The examples of a `.bru` file.
pub(super) fn from_bru(doc: &Document) -> Result<Vec<Example>, Problem> {
    let lines = doc.lines_of(BLOCK);
    doc.blocks()
        .filter(|b| b.name() == BLOCK)
        .zip(lines)
        .map(|(block, line)| {
            bru_example(block)
                .map_err(|why| (Some(line), format!("an example can't be read: {why}")))
        })
        .collect()
}

/// An `example` block, or a part of one, read as a document of its own.
struct Nested {
    doc: Document,
    indent: String,
}

fn nested(block: &Block) -> Result<Nested, String> {
    let (text, indent) = block.inside().ok_or("it isn't text")?;
    let doc = Document::parse_nested(&text).map_err(|err| err.message().to_owned())?;
    Ok(Nested { doc, indent })
}

fn bru_example(block: &Block) -> Result<Example, String> {
    let doc = nested(block)?.doc;
    let request = match doc.block("request") {
        Some(block) => bru_request(&nested(block)?.doc),
        None => ExampleRequest::default(),
    };
    let response = match doc.block("response") {
        Some(block) => bru_response(&nested(block)?.doc),
        None => ExampleResponse::default(),
    };
    Ok(Example {
        name: doc.loose("name").unwrap_or_default().to_owned(),
        description: doc
            .loose("description")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        request,
        response,
    })
}

fn bru_request(doc: &Document) -> ExampleRequest {
    let mode = match doc.loose("mode") {
        Some(mode) if !mode.is_empty() => mode,
        // Without a mode, the body there is says it.
        _ => doc
            .blocks()
            .find_map(|b| b.name().strip_prefix("body:"))
            .map_or("none", |kind| match kind {
                "form-urlencoded" => "formUrlEncoded",
                "multipart-form" => "multipartForm",
                "graphql:vars" => "graphql",
                other => other,
            }),
    };
    ExampleRequest {
        method: doc.loose("method").and_then(|m| m.trim().parse().ok()),
        url: doc.loose("url").unwrap_or_default().to_owned(),
        query: bru_map::pairs(doc, "params:query"),
        path_params: bru_map::pairs(doc, "params:path"),
        headers: bru_map::pairs(doc, "headers"),
        body: bru_map::body(doc, mode),
    }
}

fn bru_response(doc: &Document) -> ExampleResponse {
    let status = bru_map::value(doc, "status", "code").and_then(|s| s.trim().parse().ok());
    let text = bru_map::value(doc, "status", "text");
    ExampleResponse {
        status,
        reason: reason(status, text.as_deref()),
        headers: bru_map::pairs(doc, "headers"),
        content: ContentKind::from_name(&bru_map::value(doc, "body", "type").unwrap_or_default()),
        body: bru_map::value(doc, "body", "content").unwrap_or_default(),
    }
}

/// What changes a part of an example.
type Change<'a> = &'a dyn Fn(&mut Document);

/// Changes an `example` block from `old` to `new`.
fn bru_update(block: &mut Block, old: &Example, new: &Example) -> Result<(), String> {
    let mut top = nested(block)?;
    if old.name != new.name {
        top.doc.set_loose("name", Some(&new.name));
    }
    if old.description != new.description {
        let text = new.description.as_deref().filter(|d| !d.is_empty());
        top.doc.set_loose("description", text);
    }
    let parts: [(&str, bool, Change<'_>); 2] = [
        ("request", old.request != new.request, &|doc| {
            bru_set_request(doc, &old.request, &new.request);
        }),
        ("response", old.response != new.response, &|doc| {
            bru_set_response(doc, &old.response, &new.response);
        }),
    ];
    for (name, changed, change) in parts {
        if !changed {
            continue;
        }
        if top.doc.block(name).is_none() {
            top.doc.push_block(Block::text(name, ""));
        }
        let Some(block) = top.doc.block_mut(name) else {
            continue;
        };
        let mut part = nested(block)?;
        change(&mut part.doc);
        block.set_inside(&part.doc.nested_text(), &part.indent);
    }
    block.set_inside(&top.doc.nested_text(), &top.indent);
    Ok(())
}

fn bru_set_request(doc: &mut Document, old: &ExampleRequest, new: &ExampleRequest) {
    if old.url != new.url {
        doc.set_loose("url", Some(&new.url));
    }
    if old.method != new.method {
        let method = new.method.map(|m| m.as_str().to_ascii_lowercase());
        doc.set_loose("method", method.as_deref());
    }
    if body_mode(&old.body) != body_mode(&new.body) {
        doc.set_loose("mode", Some(body_mode(&new.body)));
    }
    for (block, old, new) in [
        ("params:query", &old.query, &new.query),
        ("params:path", &old.path_params, &new.path_params),
        ("headers", &old.headers, &new.headers),
    ] {
        if old != new {
            sync_pairs(doc, block, new);
        }
    }
    if old.body != new.body {
        bru_body(doc, &new.body);
    }
}

fn bru_set_response(doc: &mut Document, old: &ExampleResponse, new: &ExampleResponse) {
    if old.headers != new.headers {
        sync_pairs(doc, "headers", &new.headers);
    }
    let dict = |doc: &mut Document, name: &str| {
        if doc.block(name).is_none() {
            doc.push_block(Block::dict(name));
        }
    };
    if (old.status, &old.reason) != (new.status, &new.reason) {
        dict(doc, "status");
        if let Some(status) = doc.block_mut("status").and_then(Block::as_dict_mut) {
            match new.status {
                Some(code) => status.set("code", &code.to_string()),
                None => {
                    status.remove("code");
                }
            }
            status.set("text", &new.reason);
        }
    }
    if old.body != new.body || old.content != new.content {
        dict(doc, "body");
        if let Some(body) = doc.block_mut("body").and_then(Block::as_dict_mut) {
            if old.content != new.content || body.entry("type").is_none() {
                body.set("type", new.content.as_str());
            }
            if body.entry("content").is_none() {
                body.push("content", "");
            }
            if let Some(entry) = body.entry_mut("content") {
                entry.set_multiline(&new.body);
            }
        }
    }
}

// ----- OpenCollection -----

/// The examples of an OpenCollection file.
pub(super) fn from_yaml(doc: &yaml::Document) -> Result<Vec<Example>, Problem> {
    let mut reader = oc_map::Reader::new();
    let examples = reader
        .seq(doc.get(&["examples"]), "examples")
        .iter()
        .map(|node| yaml_example(&mut reader, node))
        .collect();
    match reader.problems.into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(examples),
    }
}

fn yaml_example(reader: &mut oc_map::Reader, node: &Node) -> Example {
    let request = node.get("request").map_or_default(|r| {
        let method = reader
            .text(r.get("method"), "method")
            .and_then(|m| m.parse().ok());
        let (query, path_params) = oc_map::params(reader, r.get("params"));
        let body = r.get("body");
        // A GraphQL body has no type here either.
        let kind = match body {
            Some(b) if b.get("type").is_none() && b.get("query").is_some() => RequestKind::GraphQl,
            _ => RequestKind::Http,
        };
        ExampleRequest {
            method,
            url: reader.text(r.get("url"), "url").unwrap_or_default(),
            query,
            path_params,
            headers: reader.pairs(r.get("headers"), "headers"),
            body: oc_map::body(reader, body, kind),
        }
    });
    let response = node.get("response").map_or_default(|r| {
        let status = match r.get("status").filter(|n| !n.is_null()) {
            None => None,
            Some(node) => {
                let status = node.as_str().and_then(|s| s.trim().parse::<u16>().ok());
                if status.is_none() {
                    reader.problem(node, "`status` must be a number, such as 200");
                }
                status
            }
        };
        let text = reader.text(r.get("statusText"), "statusText");
        let body = r.get("body");
        ExampleResponse {
            status,
            reason: reason(status, text.as_deref()),
            headers: reader.pairs(r.get("headers"), "headers"),
            content: ContentKind::from_name(
                &reader
                    .text(body.and_then(|b| b.get("type")), "type")
                    .unwrap_or_default(),
            ),
            body: reader
                .text(body.and_then(|b| b.get("data")), "data")
                .unwrap_or_default(),
        }
    });
    Example {
        name: reader.text(node.get("name"), "name").unwrap_or_default(),
        description: reader.docs(node.get("description")),
        request,
        response,
    }
}

/// An example as an OpenCollection file writes it.
fn value(example: &Example) -> Value {
    let mut out = vec![("name".to_owned(), oc_map::s(&example.name))];
    if let Some(text) = example.description.as_deref().filter(|d| !d.is_empty()) {
        oc_map::push(&mut out, "description", oc_map::s(text));
    }
    let request = &example.request;
    if *request != ExampleRequest::default() {
        let mut e = vec![("url".to_owned(), oc_map::s(&request.url))];
        if let Some(method) = request.method {
            oc_map::push(&mut e, "method", oc_map::s(method.as_str()));
        }
        push_pairs(&mut e, &request.headers);
        if let Some(params) = oc_map::params_value(&request.query, &request.path_params) {
            oc_map::push(&mut e, "params", params);
        }
        if let Some(body) = oc_map::body_value(&request.body) {
            oc_map::push(&mut e, "body", body);
        }
        oc_map::push(&mut out, "request", Value::Map(e));
    }
    let response = &example.response;
    if *response != ExampleResponse::default() {
        let mut e = Vec::new();
        if let Some(status) = response.status {
            oc_map::push(&mut e, "status", Value::Int(i64::from(status)));
        }
        if !response.reason.is_empty() {
            oc_map::push(&mut e, "statusText", oc_map::s(&response.reason));
        }
        push_pairs(&mut e, &response.headers);
        if !response.body.is_empty() || response.content != ContentKind::default() {
            let body = Value::map([
                ("type", oc_map::s(response.content.as_str())),
                ("data", oc_map::s(&response.body)),
            ]);
            oc_map::push(&mut e, "body", body);
        }
        oc_map::push(&mut out, "response", Value::Map(e));
    }
    Value::Map(out)
}

fn push_pairs(entries: &mut Vec<(String, Value)>, headers: &[KeyValue]) {
    if !headers.is_empty() {
        oc_map::push(entries, "headers", oc_map::pairs_value(headers));
    }
}

// ----- .butter -----

/// The examples in the file at `path` beside a `.butter` file: none when
/// there is no such file.
pub(super) fn read_beside(path: &Path) -> Result<Vec<Example>, Problem> {
    match fs::read_to_string(path) {
        Ok(text) => from_toml(&text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err((None, format!("could not be read: {err}"))),
    }
}

fn from_toml(text: &str) -> Result<Vec<Example>, Problem> {
    let (text, _) = normalize(text);
    let doc = toml_edit::Document::parse(text.clone()).map_err(|err| {
        let err = syntax_error(&text, &err);
        (Some(err.line()), err.message().to_owned())
    })?;
    let mut reader = butter_map::Reader::new(doc.raw());
    let examples = reader
        .entries(doc.as_table(), BLOCK)
        .into_iter()
        .map(|table| toml_example(&mut reader, table))
        .collect();
    match reader.problems.into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(examples),
    }
}

fn toml_example(reader: &mut butter_map::Reader<'_>, table: &dyn TableLike) -> Example {
    let request = reader.part(table, "request").map_or_default(|r| {
        let method = reader.string(r, "method").and_then(|m| {
            m.parse()
                .map_err(|err| reader.problem(r.get("method"), format!("{err}")))
                .ok()
        });
        ExampleRequest {
            method,
            url: reader.string(r, "url").unwrap_or_default(),
            query: reader.pairs(r, "params", "value"),
            path_params: reader.pairs(r, "path_params", "value"),
            headers: reader.pairs(r, "headers", "value"),
            body: reader.body(r),
        }
    });
    let response = reader.part(table, "response").map_or_default(|r| {
        let status = r.get("status").and_then(|item| {
            let status = item.as_integer().and_then(|n| u16::try_from(n).ok());
            if status.is_none() {
                reader.problem(Some(item), "`status` must be a number, such as 200".into());
            }
            status
        });
        let words = reader.string(r, "reason");
        let body = reader.part(r, "body");
        ExampleResponse {
            status,
            reason: reason(status, words.as_deref()),
            headers: reader.pairs(r, "headers", "value"),
            content: ContentKind::from_name(
                &body
                    .and_then(|b| reader.string(b, "type"))
                    .unwrap_or_default(),
            ),
            body: body
                .and_then(|b| reader.string(b, "content"))
                .unwrap_or_default(),
        }
    });
    Example {
        name: reader.string(table, "name").unwrap_or_default(),
        description: reader
            .string(table, "description")
            .filter(|d| !d.is_empty()),
        request,
        response,
    }
}

/// An example as a table of a new file, free to go anywhere.
fn new_table(example: &Example) -> Table {
    let doc: DocumentMut = butter::write::example(example)
        .parse()
        .expect("Butter writes valid TOML");
    let mut table = doc
        .get(BLOCK)
        .and_then(Item::as_array_of_tables)
        .and_then(|all| all.get(0))
        .cloned()
        .unwrap_or_default();
    unplace(&mut table);
    table
}

/// Forgets where a table and those inside it were, so they are written
/// after what comes before them.
fn unplace(table: &mut Table) {
    table.set_position(None);
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(inner) => unplace(inner),
            Item::ArrayOfTables(all) => all.iter_mut().for_each(unplace),
            _ => {}
        }
    }
}

/// Turns `example = [ { … } ]` into `[[example]]` tables, to edit them.
fn as_tables(doc: &mut DocumentMut) {
    let Some(array) = doc.get(BLOCK).and_then(Item::as_array) else {
        return;
    };
    let tables: ArrayOfTables = array
        .iter()
        .filter_map(|v| v.as_inline_table())
        .map(|t| t.clone().into_table())
        .collect();
    doc.insert(BLOCK, Item::ArrayOfTables(tables));
}

fn toml_list(doc: &mut DocumentMut) -> Option<&mut ArrayOfTables> {
    doc.get_mut(BLOCK).and_then(Item::as_array_of_tables_mut)
}

fn toml_insert(doc: &mut DocumentMut, index: usize, table: Table) {
    if toml_list(doc).is_none() {
        doc.insert(BLOCK, Item::ArrayOfTables(ArrayOfTables::new()));
    }
    if let Some(all) = toml_list(doc) {
        all.insert(index.min(all.len()), table);
        // Tables are written by the place they were read at; from here on
        // by the order they are in.
        all.iter_mut().for_each(unplace);
    }
    tidy(doc);
}

/// One blank line before each example but none at the top of the file.
fn tidy(doc: &mut DocumentMut) {
    let alone = doc.len() == 1;
    let Some(all) = toml_list(doc) else { return };
    if all.is_empty() {
        doc.remove(BLOCK);
        return;
    }
    for (i, table) in all.iter_mut().enumerate() {
        let decor = table.decor_mut();
        let prefix = decor.prefix().and_then(|p| p.as_str()).unwrap_or_default();
        let blank = prefix.starts_with('\n') || prefix.starts_with("\r\n");
        if i == 0 && alone {
            let trimmed = prefix.trim_start_matches(['\r', '\n']).to_owned();
            decor.set_prefix(trimmed);
        } else if !blank {
            let spaced = format!("\n{prefix}");
            decor.set_prefix(spaced);
        }
    }
}

/// Changes an example's table from `old` to `new`.
fn toml_update(table: &mut Table, old: &Example, new: &Example) {
    let fresh = new_table(new);
    copy(
        table,
        &fresh,
        &[
            ("name", old.name != new.name),
            ("description", old.description != new.description),
        ],
    );
    let (a, b) = (&old.request, &new.request);
    copy_part(
        table,
        &fresh,
        "request",
        &[
            ("method", a.method != b.method),
            ("url", a.url != b.url),
            ("params", a.query != b.query),
            ("path_params", a.path_params != b.path_params),
            ("headers", a.headers != b.headers),
            ("body", a.body != b.body),
        ],
    );
    let (a, b) = (&old.response, &new.response);
    copy_part(
        table,
        &fresh,
        "response",
        &[
            ("status", a.status != b.status),
            ("reason", (a.status, &a.reason) != (b.status, &b.reason)),
            ("headers", a.headers != b.headers),
            ("body", a.body != b.body || a.content != b.content),
        ],
    );
}

/// Copies the changed `keys` of the part `name` of an example.
fn copy_part(table: &mut Table, fresh: &Table, name: &str, keys: &[(&str, bool)]) {
    if keys.iter().all(|(_, changed)| !changed) {
        return;
    }
    let empty = Table::new();
    let from = fresh.get(name).and_then(Item::as_table);
    match (table.get_mut(name), from) {
        (Some(Item::Table(to)), from) => copy(to, from.unwrap_or(&empty), keys),
        (_, Some(from)) => {
            table.insert(name, Item::Table(from.clone()));
        }
        (_, None) => {
            table.remove(name);
        }
    }
}

fn copy(to: &mut Table, from: &Table, keys: &[(&str, bool)]) {
    for &(key, changed) in keys {
        if !changed {
            continue;
        }
        match (from.get(key), to.get(key)) {
            (Some(new), Some(old)) => {
                let mut new = new.clone();
                keep_place(old, &mut new);
                to[key] = new;
            }
            (Some(new), None) => {
                to.insert(key, new.clone());
            }
            (None, _) => {
                to.remove(key);
            }
        }
    }
}

#[cfg(test)]
mod tests;
