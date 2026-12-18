//! Edits must change only the lines they touch.

use butter_core::bru::{Block, Document};

const REQUEST: &str = "meta {\n  name: Get user\n  seq: 1\n}\n\nget {\n  url: https://example.com/users/1\n  body: none\n}\n\nheaders {\n  Accept: application/json\n  ~X-Debug: 1\n}\n";

/// The lines that differ between two texts with the same number of lines.
fn changed_lines(a: &str, b: &str) -> Vec<(String, String)> {
    assert_eq!(
        a.lines().count(),
        b.lines().count(),
        "line count changed:\n{b}"
    );
    a.lines()
        .zip(b.lines())
        .filter(|(x, y)| x != y)
        .map(|(x, y)| (x.to_owned(), y.to_owned()))
        .collect()
}

#[test]
fn setting_a_value_changes_one_line() {
    let mut doc = Document::parse(REQUEST).unwrap();
    doc.block_mut("get")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("url", "https://example.com/users/2");
    assert_eq!(
        changed_lines(REQUEST, &doc.to_string()),
        [(
            "  url: https://example.com/users/1".to_owned(),
            "  url: https://example.com/users/2".to_owned()
        )]
    );
}

#[test]
fn toggling_an_entry_changes_one_line() {
    let mut doc = Document::parse(REQUEST).unwrap();
    let headers = doc.block_mut("headers").unwrap().as_dict_mut().unwrap();
    headers.entry_mut("X-Debug").unwrap().set_enabled(true);
    headers.entry_mut("Accept").unwrap().set_enabled(false);
    assert_eq!(
        changed_lines(REQUEST, &doc.to_string()),
        [
            (
                "  Accept: application/json".to_owned(),
                "  ~Accept: application/json".to_owned()
            ),
            ("  ~X-Debug: 1".to_owned(), "  X-Debug: 1".to_owned()),
        ]
    );
}

#[test]
fn adding_an_entry_goes_after_the_last_one() {
    let mut doc = Document::parse(REQUEST).unwrap();
    doc.block_mut("headers")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("X-Request-Id", "abc");
    assert!(
        doc.to_string()
            .ends_with("  ~X-Debug: 1\n  X-Request-Id: abc\n}\n")
    );
}

#[test]
fn keys_that_need_quotes_get_them_and_read_back() {
    let mut doc = Document::parse(REQUEST).unwrap();
    let headers = doc.block_mut("headers").unwrap().as_dict_mut().unwrap();
    headers.push("a: b", "1");
    headers.push("~tilde", "2");
    headers.push("say \"hi\"", "3");
    let text = doc.to_string();
    assert!(text.contains("  \"a: b\": 1\n"), "{text}");
    let reread = Document::parse(&text).unwrap();
    let headers = reread.block("headers").unwrap().as_dict().unwrap();
    assert_eq!(headers.get("a: b"), Some("1"));
    assert_eq!(headers.get("~tilde"), Some("2"));
    assert_eq!(headers.get("say \"hi\""), Some("3"));
}

#[test]
fn multiline_values_are_written_and_read_back() {
    let mut doc = Document::parse(REQUEST).unwrap();
    let meta = doc.block_mut("meta").unwrap().as_dict_mut().unwrap();
    meta.set("description", "first line\n\nthird line");
    let text = doc.to_string();
    assert!(
        text.contains("  description: '''\n    first line\n\n    third line\n  '''\n}"),
        "{text}"
    );
    let reread = Document::parse(&text).unwrap();
    assert_eq!(
        reread
            .block("meta")
            .unwrap()
            .as_dict()
            .unwrap()
            .get("description"),
        Some("first line\n\nthird line")
    );
}

#[test]
fn removing_an_entry_removes_only_its_line() {
    let mut doc = Document::parse(REQUEST).unwrap();
    let removed = doc
        .block_mut("get")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .remove("body");
    assert_eq!(removed, 1);
    assert_eq!(doc.to_string(), REQUEST.replace("  body: none\n", ""));
}

#[test]
fn replacing_text_keeps_the_block_indentation() {
    let mut doc = Document::parse("docs {\n  old\n}\n").unwrap();
    doc.block_mut("docs")
        .unwrap()
        .as_text_mut()
        .unwrap()
        .set("# Title\n\nBody");
    assert_eq!(doc.to_string(), "docs {\n  # Title\n\n  Body\n}\n");
}

#[test]
fn list_push_and_remove_manage_commas() {
    let env = "vars:secret [\n  password,\n  apiKey\n]\n";
    let mut doc = Document::parse(env).unwrap();
    let list = doc.block_mut("vars:secret").unwrap().as_list_mut().unwrap();
    list.push("token");
    assert_eq!(
        doc.to_string(),
        "vars:secret [\n  password,\n  apiKey,\n  token\n]\n"
    );

    let list = doc.block_mut("vars:secret").unwrap().as_list_mut().unwrap();
    assert_eq!(list.remove("token"), 1);
    assert_eq!(doc.to_string(), env);
}

#[test]
fn new_blocks_are_separated_by_one_blank_line() {
    let mut doc = Document::parse("meta {\n  name: x\n}").unwrap();
    let mut block = Block::dict("headers");
    block.as_dict_mut().unwrap().set("Accept", "*/*");
    doc.push_block(block);
    doc.push_block(Block::list("vars:secret", ["password"]));
    assert_eq!(
        doc.to_string(),
        "meta {\n  name: x\n}\n\nheaders {\n  Accept: */*\n}\n\nvars:secret [\n  password\n]\n"
    );
}

#[test]
fn new_blocks_use_the_document_line_ending() {
    let mut doc = Document::parse("meta {\r\n  name: x\r\n}\r\n").unwrap();
    doc.push_block(Block::text("docs", "Hello\nWorld"));
    assert_eq!(
        doc.to_string(),
        "meta {\r\n  name: x\r\n}\r\n\r\ndocs {\r\n  Hello\r\n  World\r\n}\r\n"
    );
    doc.block_mut("meta")
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("seq", "1");
    assert!(doc.to_string().contains("  name: x\r\n  seq: 1\r\n}"));
}

#[test]
fn removing_a_block_removes_its_separating_blank_line() {
    let mut doc = Document::parse(REQUEST).unwrap();
    doc.remove_block("get");
    assert_eq!(
        doc.to_string(),
        "meta {\n  name: Get user\n  seq: 1\n}\n\nheaders {\n  Accept: application/json\n  ~X-Debug: 1\n}\n"
    );
    doc.remove_block("headers");
    assert_eq!(doc.to_string(), "meta {\n  name: Get user\n  seq: 1\n}\n");
}
