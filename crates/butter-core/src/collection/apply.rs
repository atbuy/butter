//! Writing an edited request back into its file, changing only what differs.
//!
//! [`RequestFile::set_request`] compares the request with what the file holds
//! and edits just the parts that changed: one entry of a header list, the
//! text of a body, a key of the auth. Everything else, comments and spacing
//! included, stays exactly as it was, so saving gives the smallest diff Git
//! can show.
//!
//! OpenCollection YAML files get the same through
//! [`crate::yaml::Document::update`]: the request as read and as edited are
//! each written out as values, and only where those differ does the file
//! change.
//!
//! What a request file doesn't hold is left alone: its position, changed by
//! moving it in the tree. A `.butter` request's scripts are written to their
//! own files beside it when it is saved.

use toml_edit::{Array, DocumentMut, Item, RawString, Value};

use super::request_file::{Doc, RequestFile};
use crate::bru::{Block, Document};
use crate::butter::{self, TomlFile};
use crate::model::{
    About, ApiKeyPlacement, Auth, Body, FormPart, KeyValue, PartValue, Request, RequestKind,
};

impl RequestFile {
    /// Makes the file hold `request`, rewriting only the parts that differ
    /// from what it holds now. Call [`RequestFile::save`] to write it.
    pub fn set_request(&mut self, request: &Request) {
        let old = self.request();
        match &mut self.doc {
            Doc::Bru(doc) => bru(doc, &old, request),
            Doc::Yaml(_) => {
                let (old, new) = (
                    super::oc_map::request_value(&old),
                    super::oc_map::request_value(request),
                );
                self.edit_yaml(|doc| doc.update(&[] as &[&str], &old, &new));
            }
            Doc::Butter(file) => {
                butter_file(file, &old, request);
                self.scripts = Some(super::request_file::scripts_of(
                    [
                        request.script_pre_request.as_ref(),
                        request.script_post_response.as_ref(),
                        request.tests.as_ref(),
                    ],
                    &request.python,
                ));
            }
        }
    }
}

// ----- .bru -----

/// The order `.bru` files usually have their blocks in, used to place a block a file doesn't
/// have yet. `auth:` blocks share one place.
const BRU_ORDER: &[&str] = &[
    "meta",
    "method",
    "params:query",
    "params:path",
    "headers",
    "auth",
    "auth:",
    "body:json",
    "body:text",
    "body:xml",
    "body:sparql",
    "body:form-urlencoded",
    "body:multipart-form",
    "body:graphql",
    "body:graphql:vars",
    "body:file",
    "vars:pre-request",
    "vars:post-response",
    "assert",
    "script:pre-request",
    "script:post-response",
    "tests",
    "settings",
    "docs",
];

fn bru_rank(name: &str) -> usize {
    if name.is_empty() {
        // The loose lines at the top of an example's request.
        return 0;
    }
    if super::bru_map::METHOD_BLOCKS.contains(&name) {
        return 1;
    }
    BRU_ORDER
        .iter()
        .position(|n| *n == name || (n.ends_with(':') && name.starts_with(n)))
        .unwrap_or(BRU_ORDER.len())
}

/// Adds a block in its usual place: before the first block that
/// comes after it.
pub(super) fn insert_bru_block(doc: &mut Document, block: Block) {
    let rank = bru_rank(block.name());
    let before = doc
        .blocks()
        .find(|b| bru_rank(b.name()) > rank)
        .map(|b| b.name().to_owned());
    match before {
        Some(before) => doc.insert_block_before(&before, block),
        None => doc.push_block(block),
    }
}

/// Sets the `tags` list of the meta block.
fn bru_tags(doc: &mut Document, tags: &[String]) {
    if doc.block("meta").is_none() {
        insert_bru_block(doc, Block::dict("meta"));
    }
    if let Some(dict) = doc.block_mut("meta").and_then(Block::as_dict_mut) {
        dict.set_list("tags", tags);
    }
}

fn bru(doc: &mut Document, old: &Request, new: &Request) {
    let meta = |doc: &mut Document, key: &str, value: &str| {
        if doc.block("meta").is_none() {
            insert_bru_block(doc, Block::dict("meta"));
        }
        if let Some(dict) = doc.block_mut("meta").and_then(Block::as_dict_mut) {
            dict.set(key, value);
        }
    };
    if old.name != new.name {
        meta(doc, "name", &new.name);
    }
    if old.tags != new.tags {
        bru_tags(doc, &new.tags);
    }
    if old.kind != new.kind {
        let kind = match new.kind {
            RequestKind::Http => "http",
            RequestKind::GraphQl => "graphql",
        };
        meta(doc, "type", kind);
    }

    // The method block: its name is the method, and it holds the URL and
    // which body and auth are used.
    let method = new
        .method
        .or(old.method)
        .map_or("get".to_owned(), |m| m.as_str().to_ascii_lowercase());
    let current = super::bru_map::method_block(doc).map(|(_, b)| b.name().to_owned());
    match current {
        Some(name) if name != method => {
            if let Some(block) = doc.block_mut(&name) {
                block.rename(&method);
            }
        }
        Some(_) => {}
        None => insert_bru_block(doc, Block::dict(&method)),
    }
    let mut line = |key: &str, value: &str| {
        if let Some(dict) = doc.block_mut(&method).and_then(Block::as_dict_mut) {
            dict.set(key, value);
        }
    };
    if old.url != new.url {
        line("url", &new.url);
    }
    if body_mode(&old.body) != body_mode(&new.body) {
        line("body", body_mode(&new.body));
    }
    if auth_mode(&old.auth) != auth_mode(&new.auth) {
        line("auth", auth_mode(&new.auth));
    }

    let lists: [(&str, &[KeyValue], &[KeyValue]); 7] = [
        ("params:query", &old.query, &new.query),
        ("params:path", &old.path_params, &new.path_params),
        ("headers", &old.headers, &new.headers),
        (
            "vars:pre-request",
            &old.vars_pre_request,
            &new.vars_pre_request,
        ),
        (
            "vars:post-response",
            &old.vars_post_response,
            &new.vars_post_response,
        ),
        ("assert", &old.assertions, &new.assertions),
        ("settings", &old.settings, &new.settings),
    ];
    for (block, old, new) in lists {
        if old != new {
            sync_pairs(doc, block, new);
        }
    }

    if old.body != new.body {
        bru_body(doc, &new.body);
    }
    if old.auth != new.auth {
        bru_auth(doc, &new.auth);
    }

    let texts = [
        (
            "script:pre-request",
            &old.script_pre_request,
            &new.script_pre_request,
        ),
        (
            "script:post-response",
            &old.script_post_response,
            &new.script_post_response,
        ),
        ("tests", &old.tests, &new.tests),
        ("docs", &old.docs, &new.docs),
    ];
    for (block, old, new) in texts {
        if old != new {
            sync_text(doc, block, new.as_deref().unwrap_or_default());
        }
    }
}

pub(super) fn body_mode(body: &Body) -> &str {
    match body {
        Body::None => "none",
        Body::Json(_) => "json",
        Body::Text(_) => "text",
        Body::Xml(_) => "xml",
        Body::Sparql(_) => "sparql",
        Body::Form(_) => "formUrlEncoded",
        Body::Multipart(_) => "multipartForm",
        Body::GraphQl { .. } => "graphql",
        Body::File(_) => "file",
        Body::Unknown(mode) => mode,
    }
}

pub(super) fn auth_mode(auth: &Auth) -> &str {
    match auth {
        Auth::None => "none",
        Auth::Inherit => "inherit",
        Auth::Basic { .. } => "basic",
        Auth::Bearer { .. } => "bearer",
        Auth::Digest { .. } => "digest",
        Auth::Ntlm { .. } => "ntlm",
        Auth::Wsse { .. } => "wsse",
        Auth::ApiKey { .. } => "apikey",
        Auth::AwsV4 { .. } => "awsv4",
        Auth::OAuth2 { .. } => "oauth2",
        Auth::Unknown { mode, .. } => mode,
    }
}

/// The body's own block. Blocks of other body types stay in the file, as
/// they do when the body type is switched in other tools, so switching back
/// finds them again.
pub(super) fn bru_body(doc: &mut Document, body: &Body) {
    match body {
        Body::None | Body::Unknown(_) => {}
        Body::Json(text) => sync_text(doc, "body:json", text),
        Body::Text(text) => sync_text(doc, "body:text", text),
        Body::Xml(text) => sync_text(doc, "body:xml", text),
        Body::Sparql(text) => sync_text(doc, "body:sparql", text),
        Body::Form(fields) => sync_pairs(doc, "body:form-urlencoded", fields),
        Body::Multipart(parts) => {
            let pairs: Vec<KeyValue> = parts.iter().map(multipart_pair).collect();
            sync_pairs(doc, "body:multipart-form", &pairs);
        }
        Body::GraphQl { query, variables } => {
            sync_text(doc, "body:graphql", query);
            sync_text(doc, "body:graphql:vars", variables);
        }
        Body::File(files) => {
            let pairs: Vec<KeyValue> = files
                .iter()
                .map(|f| {
                    let part = FormPart {
                        name: "file".to_owned(),
                        value: PartValue::Files(vec![f.path.clone()]),
                        content_type: f.content_type.clone(),
                        enabled: f.enabled,
                        about: About::default(),
                    };
                    multipart_pair(&part)
                })
                .collect();
            sync_values(doc, "body:file", &pairs);
        }
    }
}

/// A multipart part as a `.bru` entry: `name: @file(a.png|b.png) @contentType(image/png)`.
fn multipart_pair(part: &FormPart) -> KeyValue {
    let mut value = match &part.value {
        PartValue::Text(text) => text.clone(),
        PartValue::Files(paths) => {
            let paths: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            format!("@file({})", paths.join("|"))
        }
    };
    if let Some(content_type) = &part.content_type {
        value.push_str(" @contentType(");
        value.push_str(content_type);
        value.push(')');
    }
    KeyValue {
        enabled: part.enabled,
        about: part.about.clone(),
        ..KeyValue::new(&part.name, value)
    }
}

/// The auth's own block. As with bodies, blocks of other auth types stay.
pub(super) fn bru_auth(doc: &mut Document, auth: &Auth) {
    let fields: Vec<(&str, &str)> = match auth {
        Auth::None | Auth::Inherit => return,
        Auth::Basic { username, password }
        | Auth::Digest { username, password }
        | Auth::Wsse { username, password } => {
            vec![("username", username), ("password", password)]
        }
        Auth::Bearer { token } => vec![("token", token)],
        Auth::Ntlm {
            username,
            password,
            domain,
        } => vec![
            ("username", username),
            ("password", password),
            ("domain", domain),
        ],
        Auth::ApiKey {
            key,
            value,
            placement,
        } => vec![
            ("key", key),
            ("value", value),
            (
                "placement",
                match placement {
                    ApiKeyPlacement::Header => "header",
                    ApiKeyPlacement::Query => "queryparams",
                },
            ),
        ],
        Auth::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => vec![
            ("accessKeyId", access_key_id),
            ("secretAccessKey", secret_access_key),
            ("sessionToken", session_token),
            ("service", service),
            ("region", region),
            ("profileName", profile_name),
        ],
        Auth::OAuth2 { fields } | Auth::Unknown { fields, .. } => {
            let block = format!("auth:{}", auth_mode(auth));
            return sync_pairs(doc, &block, fields);
        }
    };
    let block = format!("auth:{}", auth_mode(auth));
    if doc.block(&block).is_none() {
        insert_bru_block(doc, Block::dict(&block));
    }
    if let Some(dict) = doc.block_mut(&block).and_then(Block::as_dict_mut) {
        for (key, value) in fields {
            if dict.get(key) != Some(value) {
                dict.set(key, value);
            }
        }
    }
}

/// Makes a dictionary block hold exactly `pairs`, in order, editing entries
/// in place. An empty list removes the block.
pub(super) fn sync_pairs(doc: &mut Document, name: &str, pairs: &[KeyValue]) {
    sync_values(doc, name, pairs);
    if let Some(dict) = doc.block_mut(name).and_then(Block::as_dict_mut) {
        for (entry, pair) in dict.entries_mut().zip(pairs) {
            entry.set_description(&pair.about.as_text());
        }
    }
}

/// As [`sync_pairs`], for lists whose descriptions Butter doesn't show:
/// those in the file stay with their entries.
pub(super) fn sync_values(doc: &mut Document, name: &str, pairs: &[KeyValue]) {
    if pairs.is_empty() {
        doc.remove_block(name);
        return;
    }
    if doc.block(name).is_none() {
        insert_bru_block(doc, Block::dict(name));
    }
    let Some(dict) = doc.block_mut(name).and_then(Block::as_dict_mut) else {
        return;
    };
    dict.annotations_follow(pairs.iter().map(|p| p.name.as_str()));
    let mut count = 0;
    for (entry, pair) in dict.entries_mut().zip(pairs) {
        if entry.key() != pair.name {
            entry.set_key(&pair.name);
        }
        if entry.value() != pair.value {
            entry.set_value(&pair.value);
        }
        entry.set_enabled(pair.enabled);
        count += 1;
    }
    dict.truncate(count);
    for pair in &pairs[count..] {
        dict.push(&pair.name, &pair.value).set_enabled(pair.enabled);
    }
}

/// Makes a text block hold `text`. Empty text removes the block.
pub(super) fn sync_text(doc: &mut Document, name: &str, text: &str) {
    if text.is_empty() {
        doc.remove_block(name);
        return;
    }
    match doc.block_mut(name).and_then(Block::as_text_mut) {
        Some(block) => {
            if block.get() != text {
                block.set(text);
            }
        }
        None => insert_bru_block(doc, Block::text(name, text)),
    }
}

// ----- .butter -----

fn butter_file(file: &mut TomlFile, old: &Request, new: &Request) {
    if old.name != new.name {
        file.set("name", new.name.as_str());
    }
    if old.method != new.method
        && let Some(method) = new.method
    {
        file.set("method", method.as_str());
    }
    if old.url != new.url {
        file.set("url", new.url.as_str());
    }
    if old.tags != new.tags {
        butter_tags(file.document_mut(), &new.tags);
    }

    // Everything else is copied from the request written out in full, so a
    // changed part looks exactly as in a new file.
    let canonical: DocumentMut = butter::write::request(new)
        .parse()
        .expect("Butter writes valid TOML");
    let parts: [(&str, bool); 10] = [
        ("params", old.query != new.query),
        ("path_params", old.path_params != new.path_params),
        ("headers", old.headers != new.headers),
        ("vars", old.vars_pre_request != new.vars_pre_request),
        ("captures", old.vars_post_response != new.vars_post_response),
        ("assertions", old.assertions != new.assertions),
        ("settings", old.settings != new.settings),
        ("docs", old.docs != new.docs),
        ("body", old.body != new.body),
        ("auth", old.auth != new.auth),
    ];
    copy_parts(file.document_mut(), &canonical, &parts);
}

/// Sets `tags` in place, or after `order` (or `name`) when the file has
/// none, so it stays with the request's other labels.
fn butter_tags(doc: &mut DocumentMut, tags: &[String]) {
    if tags.is_empty() {
        doc.remove("tags");
        return;
    }
    let array: toml_edit::Array = tags.iter().map(String::as_str).collect();
    if let Some(item) = doc.get_mut("tags") {
        let decor = item.as_value().map(|v| v.decor().clone());
        let mut value = toml_edit::Value::Array(array);
        if let Some(decor) = decor {
            *value.decor_mut() = decor;
        }
        *item = Item::Value(value);
        return;
    }
    // A new key goes at the end of the top-level keys; move it up after
    // `order`, or `name`, by rebuilding the keys in order.
    let table = doc.as_table_mut();
    let after = ["order", "name"]
        .into_iter()
        .find(|key| table.get(key).is_some_and(Item::is_value));
    let keys: Vec<String> = table
        .iter()
        .filter(|(_, item)| item.is_value())
        .map(|(key, _)| key.to_owned())
        .collect();
    let Some(at) = after.and_then(|after| keys.iter().position(|k| k == after)) else {
        table.insert("tags", Item::Value(toml_edit::Value::Array(array)));
        return;
    };
    let moved: Vec<(toml_edit::Key, Item)> = keys[at + 1..]
        .iter()
        .filter_map(|key| table.remove_entry(key))
        .collect();
    table.insert("tags", Item::Value(toml_edit::Value::Array(array)));
    for (key, item) in moved {
        table.insert_formatted(&key, item);
    }
}

/// Copies the top-level `parts` marked as changed from `canonical`, a file
/// written out in full, into `doc`. A part `canonical` doesn't have is
/// removed. Replaced parts keep their comments and, for tables, their place.
pub(super) fn copy_parts(doc: &mut DocumentMut, canonical: &DocumentMut, parts: &[(&str, bool)]) {
    for &(key, changed) in parts {
        if !changed {
            continue;
        }
        match canonical.as_table().get_key_value(key) {
            Some((canonical_key, item)) => {
                let mut item = item.clone();
                if let Some(existing) = doc.get(key) {
                    keep_place(existing, &mut item);
                    doc[key] = item;
                } else {
                    if let Item::Table(table) = &mut item {
                        let last = doc
                            .iter()
                            .filter_map(|(_, i)| i.as_table().and_then(toml_edit::Table::position))
                            .max()
                            .unwrap_or(0);
                        table.set_position(Some(last + 1));
                    }
                    doc.as_table_mut().insert_formatted(canonical_key, item);
                }
            }
            None => {
                doc.remove(key);
            }
        }
    }
}

/// Keeps what is around a replaced item: the comments and blank lines
/// before it, and where a table sits in the file.
pub(super) fn keep_place(existing: &Item, replacement: &mut Item) {
    match (existing, replacement) {
        (Item::Table(old), Item::Table(new)) => {
            *new.decor_mut() = old.decor().clone();
            new.set_position(old.position());
        }
        (Item::Value(old), Item::Value(new)) => {
            *new.decor_mut() = old.decor().clone();
            if let (Some(old), Some(new)) = (old.as_array(), new.as_array_mut()) {
                keep_comments(old, new);
            }
        }
        _ => {}
    }
}

/// Gives the entries of a rewritten list the comments they had: those on
/// the lines above an entry, and the one at its end. An entry is the same
/// when it is equal, or has the same name.
fn keep_comments(old: &Array, new: &mut Array) {
    struct Entry {
        text: String,
        name: Option<String>,
        above: String,
        end: String,
    }
    fn text(raw: Option<&RawString>) -> &str {
        raw.and_then(RawString::as_str).unwrap_or_default()
    }
    // What follows an entry's comma is read as part of the next one.
    let split = |text: &str| -> (String, String) {
        let (end, above) = text.split_once('\n').unwrap_or(("", text));
        (end.trim_end().to_owned(), above.to_owned())
    };
    let bare = |value: &Value| value.clone().decorated("", "").to_string();
    let name = |value: &Value| {
        let table = value.as_inline_table()?;
        let name = table.get("name").or_else(|| table.get("check"))?;
        name.as_str().map(str::to_owned)
    };
    let after_last = old.iter().last().map_or_default(|last| {
        format!(
            "{}{}",
            text(last.decor().suffix()),
            text(Some(old.trailing()))
        )
    });
    let (last_end, below) = split(&after_last);
    let mut entries: Vec<Entry> = Vec::with_capacity(old.len());
    for value in old {
        let (end, above) = split(text(value.decor().prefix()));
        if let Some(before) = entries.last_mut() {
            before.end = end;
        }
        entries.push(Entry {
            text: bare(value),
            name: name(value),
            above,
            end: String::new(),
        });
    }
    if let Some(last) = entries.last_mut() {
        last.end = last_end;
    }
    let comments = |e: &Entry| e.above.contains('#') || e.end.contains('#');
    if !entries.iter().any(comments) && !below.contains('#') {
        return;
    }
    // Equal ones first, so that one of the same name can't take theirs.
    let mut found: Vec<Option<Entry>> = new
        .iter()
        .map(|value| {
            let text = bare(value);
            let at = entries.iter().position(|e| e.text == text)?;
            Some(entries.remove(at))
        })
        .collect();
    for (value, found) in new.iter().zip(&mut found) {
        if found.is_none()
            && let Some(name) = name(value)
            && let Some(at) = entries.iter().position(|e| e.name.as_ref() == Some(&name))
        {
            *found = Some(entries.remove(at));
        }
    }
    let mut end = String::new();
    for (value, found) in new.iter_mut().zip(found) {
        let above = found.as_ref().map_or("  ", |e| e.above.as_str()).to_owned();
        value.decor_mut().set_prefix(format!("{end}\n{above}"));
        value.decor_mut().set_suffix("");
        end = found.map_or_default(|e| e.end);
    }
    new.set_trailing_comma(true);
    new.set_trailing(format!("{end}\n{below}"));
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::model::Method;

    fn fixture(path: &str) -> (tempfile::TempDir, PathBuf) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/collections")
            .join(path);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(src.file_name().unwrap());
        std::fs::copy(&src, &file).unwrap();
        (dir, file)
    }

    /// Applies `edit` to a fixture request, saves it, and returns the old
    /// and new text. Also checks the file reads back as the edited request.
    fn edit(path: &str, edit: impl FnOnce(&mut Request)) -> (String, String) {
        let (_dir, file) = fixture(path);
        let before = std::fs::read_to_string(&file).unwrap();
        let mut rf = RequestFile::open(&file).unwrap();
        let mut request = rf.request();
        edit(&mut request);
        rf.set_request(&request);
        rf.save().unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        let reread = RequestFile::open(&file).unwrap().request();
        assert_eq!(reread, request, "{path} reads back differently:\n{after}");
        (before, after)
    }

    /// The lines removed and added, in order.
    fn diff(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
        let a: Vec<&str> = before.lines().collect();
        let b: Vec<&str> = after.lines().collect();
        let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let end = a[start..]
            .iter()
            .rev()
            .zip(b[start..].iter().rev())
            .take_while(|(x, y)| x == y)
            .count();
        let removed = a[start..a.len() - end]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let added = b[start..b.len() - end]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        (removed, added)
    }

    const BOTH: [&str; 2] = [
        "shop/orders/list-orders.bru",
        "shop-butter/orders/list-orders.butter",
    ];

    #[test]
    fn nothing_changed_writes_nothing_new() {
        for path in BOTH {
            let (before, after) = edit(path, |_| {});
            assert_eq!(before, after);
        }
    }

    #[test]
    fn one_header_value_is_one_line() {
        for path in BOTH {
            let (before, after) = edit(path, |r| {
                r.headers.push(KeyValue::new("X-Trace", "1"));
            });
            let (_, added) = diff(&before, &after);
            assert!(
                added.iter().any(|l| l.contains("X-Trace")),
                "{path}: {added:?}"
            );
            let (before, after) = (after.clone(), {
                let (_d, file) = fixture(path);
                std::fs::write(&file, &after).unwrap();
                let mut rf = RequestFile::open(&file).unwrap();
                let mut r = rf.request();
                r.headers.last_mut().unwrap().value = "2".to_owned();
                rf.set_request(&r);
                rf.save().unwrap();
                std::fs::read_to_string(&file).unwrap()
            });
            let (removed, added) = diff(&before, &after);
            assert_eq!(
                (removed.len(), added.len()),
                (1, 1),
                "{path}: {removed:?} {added:?}"
            );
            assert!(added[0].contains('2'));
        }
    }

    #[test]
    fn disabling_a_param_changes_its_line_only() {
        for path in BOTH {
            let (before, after) = edit(path, |r| r.query[0].enabled = false);
            let (removed, added) = diff(&before, &after);
            assert_eq!((removed.len(), added.len()), (1, 1), "{path}:\n{after}");
        }
        let (_, after) = edit(BOTH[0], |r| r.query[0].enabled = false);
        assert!(after.contains("  ~status: open"), "{after}");
    }

    #[test]
    fn method_and_url_change_in_place() {
        for path in BOTH {
            let (before, after) = edit(path, |r| {
                r.method = Some(Method::Post);
                r.url = "{{baseUrl}}/orders".to_owned();
            });
            let (removed, added) = diff(&before, &after);
            assert!(
                removed.len() <= 2 && added.len() <= 2,
                "{path}: {removed:?} {added:?}"
            );
        }
    }

    #[test]
    fn bodies_and_auth_can_be_switched() {
        for path in BOTH {
            edit(path, |r| {
                r.body = Body::Json("{\n  \"a\": 1\n}".to_owned());
                r.auth = Auth::Bearer {
                    token: "{{token}}".to_owned(),
                };
            });
            edit(path, |r| {
                r.body = Body::Form(vec![KeyValue::new("a", "1")]);
                r.auth = Auth::ApiKey {
                    key: "X-Key".to_owned(),
                    value: "k".to_owned(),
                    placement: ApiKeyPlacement::Query,
                };
            });
            edit(path, |r| {
                r.body = Body::GraphQl {
                    query: "{ orders { id } }".to_owned(),
                    variables: "{}".to_owned(),
                };
                r.kind = RequestKind::GraphQl;
                r.auth = Auth::Basic {
                    username: "u".to_owned(),
                    password: String::new(),
                };
            });
            edit(path, |r| {
                r.body = Body::Multipart(vec![FormPart {
                    name: "file".to_owned(),
                    value: PartValue::Files(vec!["a.png".into(), "b.png".into()]),
                    content_type: Some("image/png".to_owned()),
                    enabled: true,
                    about: About::default(),
                }]);
                r.auth = Auth::Inherit;
            });
            edit(path, |r| {
                r.body = Body::None;
                r.auth = Auth::None;
            });
        }
    }

    #[test]
    fn entries_that_stay_keep_their_comments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.butter");
        let start = "method = \"GET\"\nurl = \"/\"\nheaders = [\n";
        let list = "  # first\n  { name = \"A\", value = \"1\" }, # one\n  { name = \"B\", value = \"2\" }, # two\n  # third\n  { name = \"C\", value = \"3\" } # three\n  # end\n]\n";
        std::fs::write(&file, format!("{start}{list}")).unwrap();
        let mut rf = RequestFile::open(&file).unwrap();
        let mut request = rf.request();
        request.headers.remove(1);
        request.headers[0].value = "9".to_owned();
        request.headers.insert(1, KeyValue::new("D", "4"));
        rf.set_request(&request);
        rf.save().unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!(
                "{start}  # first\n  {{ name = \"A\", value = \"9\" }}, # one\n  {{ name = \"D\", value = \"4\" }},\n  # third\n  {{ name = \"C\", value = \"3\" }}, # three\n  # end\n]\n"
            )
        );
        assert_eq!(RequestFile::open(&file).unwrap().request(), request);
        // One line stays readable, comment or not.
        std::fs::write(
            &file,
            "method = \"GET\"\nurl = \"/\"\nheaders = [{ name = \"A\", value = \"1\" }] # why\n",
        )
        .unwrap();
        let mut rf = RequestFile::open(&file).unwrap();
        request.headers = vec![KeyValue::new("A", "2")];
        rf.set_request(&request);
        rf.save().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("] # why"), "{text}");
        assert_eq!(RequestFile::open(&file).unwrap().request(), request);
    }

    #[test]
    fn emptied_lists_and_docs_disappear() {
        for path in BOTH {
            let (_, after) = edit(path, |r| {
                r.query.clear();
                r.docs = Some("# Orders\n\nLists open orders.".to_owned());
            });
            assert!(
                !after.contains("params:query") && !after.contains("params = ["),
                "{after}"
            );
            assert!(after.contains("Lists open orders."), "{after}");
            let (_, after) = edit(path, |r| r.docs = None);
            assert!(!after.contains("docs"), "{after}");
        }
    }

    #[test]
    fn new_bru_blocks_go_where_bruno_puts_them() {
        let (_, after) = edit("shop/health.bru", |r| {
            r.headers = vec![KeyValue::new("Accept", "application/json")];
            r.docs = Some("Health".to_owned());
        });
        let order: Vec<&str> = after
            .lines()
            .filter(|l| l.ends_with('{') && !l.starts_with(' '))
            .collect();
        let headers = order.iter().position(|l| *l == "headers {").unwrap();
        let get = order.iter().position(|l| *l == "get {").unwrap();
        let docs = order.iter().position(|l| *l == "docs {").unwrap();
        assert!(get < headers && headers < docs, "{order:?}");
    }

    #[test]
    fn comments_in_butter_files_survive() {
        let (before, after) = edit("shop-butter/orders/list-orders.butter", |r| {
            r.headers.push(KeyValue::new("X-New", "1"));
        });
        assert!(before.starts_with("# Open orders, newest first."));
        assert!(after.starts_with("# Open orders, newest first."));
    }

    #[test]
    fn tags_are_added_changed_and_removed_in_place() {
        let (before, after) = edit(BOTH[0], |r| r.tags = vec!["smoke".into(), "orders".into()]);
        let (removed, added) = diff(&before, &after);
        assert_eq!(removed, Vec::<String>::new());
        assert_eq!(
            added,
            ["  tags: [", "    smoke", "    orders", "  ]"],
            "{after}"
        );

        let (before, after) = edit(BOTH[1], |r| r.tags = vec!["smoke".into(), "orders".into()]);
        let (removed, added) = diff(&before, &after);
        assert_eq!(removed, Vec::<String>::new());
        assert_eq!(added, [r#"tags = ["smoke", "orders"]"#], "{after}");
        assert!(
            after.contains("order = 1\ntags = [\"smoke\", \"orders\"]\nmethod = \"GET\""),
            "{after}"
        );

        // Changed and removed, from a file that has them.
        for path in BOTH {
            let (_dir, file) = fixture(path);
            let mut rf = RequestFile::open(&file).unwrap();
            let mut request = rf.request();
            request.tags = vec!["smoke".into()];
            rf.set_request(&request);
            rf.save().unwrap();
            let tagged = std::fs::read_to_string(&file).unwrap();

            let mut rf = RequestFile::open(&file).unwrap();
            assert_eq!(rf.request().tags, ["smoke"]);
            let mut request = rf.request();
            request.tags = vec!["smoke".into(), "nightly".into()];
            rf.set_request(&request);
            rf.save().unwrap();
            let changed = std::fs::read_to_string(&file).unwrap();
            assert_eq!(
                RequestFile::open(&file).unwrap().request().tags,
                ["smoke", "nightly"]
            );
            let (removed, _) = diff(&tagged, &changed);
            assert!(removed.len() <= 3, "{path}: {removed:?}");

            let mut rf = RequestFile::open(&file).unwrap();
            let mut request = rf.request();
            request.tags.clear();
            rf.set_request(&request);
            rf.save().unwrap();
            let cleared = std::fs::read_to_string(&file).unwrap();
            let (_d, original) = fixture(path);
            assert_eq!(
                cleared,
                std::fs::read_to_string(original).unwrap(),
                "{path}"
            );
        }
    }

    #[test]
    fn tags_are_read_in_either_bru_form() {
        let dir = tempfile::tempdir().unwrap();
        for (text, tags) in [
            (
                "meta {\n  name: A\n  tags: [\n    smoke\n    Smoke\n\n    orders\n  ]\n}\n",
                vec!["smoke", "orders"],
            ),
            (
                "meta {\n  name: A\n  tags: [smoke, nightly]\n}\n",
                vec!["smoke", "nightly"],
            ),
            ("meta {\n  name: A\n  tags: []\n}\n", vec![]),
        ] {
            let file = dir.path().join("a.bru");
            std::fs::write(&file, text).unwrap();
            let rf = RequestFile::open(&file).unwrap();
            assert_eq!(rf.request().tags, tags, "{text}");
            assert_eq!(rf.doc.to_string(), text, "kept as written");
        }
        let file = dir.path().join("b.bru");
        std::fs::write(&file, "meta {\n  name: A\n  tags: [\n    smoke\n}\n").unwrap();
        let err = RequestFile::open(&file).unwrap_err().to_string();
        assert!(err.contains("the list of `tags` is never ended"), "{err}");
    }

    #[test]
    fn butter_tags_are_trimmed_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.butter");
        std::fs::write(
            &file,
            "name = \"A\"\ntags = [\" smoke \", \"\", \"SMOKE\", \"api\"]\n",
        )
        .unwrap();
        assert_eq!(
            RequestFile::open(&file).unwrap().request().tags,
            ["smoke", "api"]
        );
        assert_eq!(
            super::super::parse_tags("smoke, api  nightly,,"),
            ["smoke", "api", "nightly"]
        );
    }
}
