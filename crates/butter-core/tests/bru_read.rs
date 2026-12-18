//! Reading values out of parsed documents.

use std::fs;
use std::path::Path;

use butter_core::bru::{Body, Document};

fn fixture(name: &str) -> Document {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    Document::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn reads_dictionary_values() {
    let doc = fixture("request-full.bru");
    let get = doc.block("get").unwrap().as_dict().unwrap();
    assert_eq!(
        get.get("url"),
        Some("{{baseUrl}}/orders?status=open&limit={{pageSize}}")
    );
    let meta = doc.block("meta").unwrap().as_dict().unwrap();
    assert_eq!(meta.get("seq"), Some("3"));
}

#[test]
fn disabled_entries_are_kept_but_not_returned_by_get() {
    let doc = fixture("request-full.bru");
    let query = doc.block("params:query").unwrap().as_dict().unwrap();
    assert_eq!(query.get("cursor"), None);
    let cursor = query.entry("cursor").unwrap();
    assert!(!cursor.is_enabled());
    assert_eq!(cursor.value(), "");
    let keys: Vec<_> = query.entries().map(butter_core::bru::Entry::key).collect();
    assert_eq!(keys, ["status", "limit", "cursor"]);
}

#[test]
fn reads_text_blocks_without_indentation() {
    let doc = fixture("request-json-body.bru");
    let body = doc.block("body:json").unwrap().as_text().unwrap().get();
    assert!(body.starts_with("{\n  \"customer\": \"{{customerId}}\","));
    assert!(body.ends_with("\n}"));

    let doc = fixture("request-full.bru");
    let docs = doc.block("docs").unwrap().as_text().unwrap().get();
    assert_eq!(
        docs,
        "Lists open orders, newest first.\n\nPass the cursor from the previous page to get the next one."
    );
}

#[test]
fn form_bodies_are_dictionaries() {
    let doc = fixture("request-forms.bru");
    let form = doc.block("body:form-urlencoded").unwrap();
    assert!(matches!(form.body(), Body::Dict(_)));
    let multipart = doc.block("body:multipart-form").unwrap().as_dict().unwrap();
    assert_eq!(multipart.get("file"), Some("@file(./avatar.png)"));
}

#[test]
fn reads_list_blocks() {
    let doc = fixture("environment.bru");
    let secrets = doc.block("vars:secret").unwrap().as_list().unwrap();
    assert_eq!(secrets.values().collect::<Vec<_>>(), ["password", "apiKey"]);
    let vars = doc.block("vars").unwrap().as_dict().unwrap();
    assert_eq!(vars.get("debug"), None);
    assert_eq!(
        vars.entry("debug").map(butter_core::bru::Entry::value),
        Some("true")
    );
}

#[test]
fn reads_quoted_keys_and_multiline_values() {
    let doc = fixture("multiline-and-quoted.bru");
    let headers = doc.block("headers").unwrap().as_dict().unwrap();
    assert_eq!(headers.get("X-Odd: Key"), Some("value with: colons"));
    assert_eq!(headers.get("say \"hi\""), Some("quoted"));
    assert_eq!(headers.get("disabled: quoted"), None);
    assert_eq!(headers.get("empty"), Some(""));
    assert_eq!(headers.get("spaced"), Some("lots of space"));

    let vars = doc.block("vars:pre-request").unwrap().as_dict().unwrap();
    assert_eq!(
        vars.get("certificate"),
        Some("-----BEGIN CERTIFICATE-----\nMIIBszCCAVmgAwIBAgIUZ\n\n-----END CERTIFICATE-----")
    );
    assert_eq!(vars.get("after"), Some("still here"));
}

#[test]
fn unknown_blocks_and_stray_lines_are_kept() {
    let doc = fixture("unknown-and-trivia.bru");
    let names: Vec<_> = doc.blocks().map(butter_core::bru::Block::name).collect();
    assert_eq!(names, ["meta", "some:future-block", "docs"]);
    let future = doc.block("some:future-block").unwrap().as_dict().unwrap();
    assert_eq!(future.get("anything"), Some("goes"));
    assert_eq!(doc.block("docs").unwrap().as_text().unwrap().get(), "");
}

#[test]
fn crlf_values_have_no_carriage_returns() {
    let doc = fixture("crlf.bru");
    let meta = doc.block("meta").unwrap().as_dict().unwrap();
    assert_eq!(meta.get("name"), Some("Windows line endings"));
    let docs = doc.block("docs").unwrap().as_text().unwrap().get();
    assert_eq!(docs, "Line one\nLine two");
}

#[test]
fn unclosed_block_is_an_error_with_its_line() {
    let err = Document::parse("meta {\n  name: x\n}\n\nget {\n  url: y\n").unwrap_err();
    assert_eq!(err.line(), 5);
    assert_eq!(
        err.to_string(),
        "line 5: block `get` is never closed: add a line with `}` after it"
    );
}

#[test]
fn unended_multiline_value_is_an_error_with_its_line() {
    let err = Document::parse("vars {\n  a: '''\n    x\n}\n").unwrap_err();
    assert_eq!(err.line(), 2);
    assert!(err.message().contains("`a`"), "{}", err.message());
}
