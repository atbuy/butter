//! Edits to YAML documents rewrite only what they must.

use butter_core::yaml::{Document, EditError, Seg, Value};

const REQUEST: &str = "\
info:
  name: Create user # shown in the tree
  type: http
  seq: 1

http:
  method: POST
  url: \"{{baseUrl}}/users\"
  headers:
    - name: Content-Type
      value: application/json
    - name: X-Debug
      value: '1'
      disabled: true
  body:
    type: json
    data: |-
      {
        \"name\": \"Ada\"
      }
  auth: inherit

settings:
  encodeUrl: true
  timeout: 0
";

const SPACED: &[&str] = &["info", "http", "runtime", "settings", "docs"];

fn doc(text: &str) -> Document {
    Document::parse(text).unwrap().with_spaced_keys(SPACED)
}

/// The lines removed and added between two texts, in order.
fn diff(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let removed = a[prefix..a.len() - suffix]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let added = b[prefix..b.len() - suffix]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    (removed, added)
}

/// What a full YAML reader makes of the text, to check edits keep it valid.
fn reference(text: &str) -> yaml_rust2::Yaml {
    yaml_rust2::YamlLoader::load_from_str(text)
        .unwrap()
        .remove(0)
}

#[test]
fn reads_what_the_file_says() {
    let doc = doc(REQUEST);
    assert_eq!(doc.to_string(), REQUEST);
    assert_eq!(
        doc.get(&["info", "name"]).unwrap().as_str(),
        Some("Create user")
    );
    assert_eq!(doc.get(&["info", "seq"]).unwrap().as_i64(), Some(1));
    assert_eq!(
        doc.get(&["http", "url"]).unwrap().as_str(),
        Some("{{baseUrl}}/users")
    );
    let headers: Vec<_> = doc.get(&["http", "headers"]).unwrap().items().collect();
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[1].get("value").unwrap().as_str(), Some("1"));
    assert_eq!(headers[1].get("disabled").unwrap().as_bool(), Some(true));
    assert_eq!(
        doc.get(&["http", "body", "data"]).unwrap().as_str(),
        Some("{\n  \"name\": \"Ada\"\n}")
    );
    assert_eq!(
        doc.get(&["settings", "encodeUrl"]).unwrap().as_bool(),
        Some(true)
    );
    assert_eq!(
        doc.get(&["http", "auth"]).unwrap().as_str(),
        Some("inherit")
    );
}

#[test]
fn a_changed_value_is_one_line_and_keeps_its_comment() {
    let mut d = doc(REQUEST);
    d.set(&["info", "name"], "Create a user").unwrap();
    let after = d.to_string();
    assert_eq!(
        diff(REQUEST, &after),
        (
            vec!["  name: Create user # shown in the tree".to_owned()],
            vec!["  name: Create a user # shown in the tree".to_owned()]
        )
    );
}

#[test]
fn an_unchanged_value_keeps_its_quoting() {
    let mut d = doc(REQUEST);
    d.set(
        &[
            Seg::Key("http"),
            Seg::Key("headers"),
            Seg::Index(1),
            Seg::Key("value"),
        ],
        "1",
    )
    .unwrap();
    d.set(&["info", "seq"], Value::str("1")).unwrap();
    assert_eq!(d.to_string(), REQUEST);
}

#[test]
fn values_are_quoted_only_when_needed() {
    let mut d = doc("a: x\nb: x\nc: x\nd: x\ne: x\n");
    d.set(&["a"], "{{token}}").unwrap();
    d.set(&["b"], "200").unwrap();
    d.set(&["c"], "true").unwrap();
    d.set(&["d"], "https://example.com/a?b=c#d").unwrap();
    d.set(&["e"], "say \"hi\": now").unwrap();
    assert_eq!(
        d.to_string(),
        "a: \"{{token}}\"\nb: \"200\"\nc: \"true\"\nd: https://example.com/a?b=c#d\ne: \"say \\\"hi\\\": now\"\n"
    );
}

#[test]
fn a_new_key_goes_after_the_last_one() {
    let mut d = doc(REQUEST);
    d.set(&["settings", "followRedirects"], true).unwrap();
    assert!(
        d.to_string()
            .ends_with("  timeout: 0\n  followRedirects: true\n")
    );
}

#[test]
fn a_new_section_goes_in_order_with_a_blank_line() {
    let mut d = doc(REQUEST);
    let old = d.root().to_value();
    let mut new = old.clone();
    if let Value::Map(entries) = &mut new {
        let runtime = Value::map([(
            "scripts",
            Value::Seq(vec![Value::map([
                ("type", Value::str("tests")),
                ("code", Value::str("test(\"ok\", () => {});")),
            ])]),
        )]);
        entries.insert(2, ("runtime".to_owned(), runtime));
    }
    d.update(&[] as &[&str], &old, &new).unwrap();
    let after = d.to_string();
    assert!(
        after.contains(
            "  auth: inherit\n\nruntime:\n  scripts:\n    - type: tests\n      code: test(\"ok\", () => {});\n\nsettings:\n"
        ),
        "{after}"
    );
    assert_eq!(d.root().to_value(), new);
}

#[test]
fn a_removed_section_takes_its_blank_line() {
    let mut d = doc(REQUEST);
    d.remove(&["settings"]).unwrap();
    assert!(d.to_string().ends_with("  auth: inherit\n"), "{}", d);
}

#[test]
fn a_removed_entry_in_the_middle_is_its_lines_only() {
    let mut d = doc(REQUEST);
    d.remove(&["http", "body"]).unwrap();
    let (removed, added) = diff(REQUEST, &d.to_string());
    assert_eq!(removed.len(), 6);
    assert_eq!(added, Vec::<String>::new());
    assert!(removed[0].trim_start().starts_with("body:"));
}

#[test]
fn list_items_are_changed_added_and_removed_one_at_a_time() {
    let path = &["http", "headers"];
    let mut d = doc(REQUEST);
    let old = d.get(path).unwrap().to_value();

    // Change one value.
    let mut new = old.clone();
    if let Value::Seq(items) = &mut new
        && let Value::Map(entries) = &mut items[0]
    {
        entries[1].1 = Value::str("text/plain");
    }
    d.update(path, &old, &new).unwrap();
    assert_eq!(
        diff(REQUEST, &d.to_string()),
        (
            vec!["      value: application/json".to_owned()],
            vec!["      value: text/plain".to_owned()]
        )
    );

    // Add one at the end.
    let before = d.to_string();
    let mut newer = new.clone();
    if let Value::Seq(items) = &mut newer {
        items.push(Value::map([
            ("name", Value::str("Accept")),
            ("value", Value::str("*/*")),
        ]));
    }
    d.update(path, &new, &newer).unwrap();
    assert_eq!(
        diff(&before, &d.to_string()).1,
        vec![
            "    - name: Accept".to_owned(),
            "      value: \"*/*\"".to_owned()
        ]
    );

    // Remove the first.
    let before = d.to_string();
    let mut fewer = newer.clone();
    if let Value::Seq(items) = &mut fewer {
        items.remove(0);
    }
    d.update(path, &newer, &fewer).unwrap();
    assert_eq!(diff(&before, &d.to_string()).0.len(), 2);
    assert_eq!(d.get(path).unwrap().to_value(), fewer);
}

#[test]
fn switching_a_flag_off_removes_its_line() {
    let path = [Seg::Key("http"), Seg::Key("headers"), Seg::Index(1)];
    let mut d = doc(REQUEST);
    let old = d.get(&path).unwrap().to_value();
    let new = Value::map([("name", Value::str("X-Debug")), ("value", Value::str("1"))]);
    d.update(&path, &old, &new).unwrap();
    assert_eq!(
        diff(REQUEST, &d.to_string()),
        (vec!["      disabled: true".to_owned()], vec![])
    );
}

#[test]
fn removing_the_first_key_of_an_item_rewrites_that_item() {
    let mut d = doc("list:\n  - a: 1\n    b: 2\n  - a: 3\n");
    d.remove(&[Seg::Key("list"), Seg::Index(0), Seg::Key("a")])
        .unwrap();
    assert_eq!(d.to_string(), "list:\n  - b: 2\n  - a: 3\n");
}

#[test]
fn the_last_item_takes_its_list_with_it() {
    let mut d = doc("a: 1\nlist:\n  - x\nb: 2\n");
    d.remove(&[Seg::Key("list"), Seg::Index(0)]).unwrap();
    assert_eq!(d.to_string(), "a: 1\nb: 2\n");
}

#[test]
fn a_body_can_change_between_one_line_and_several() {
    let mut d = doc(REQUEST);
    d.set(&["http", "body", "data"], "{}").unwrap();
    assert!(
        d.to_string()
            .contains("    type: json\n    data: \"{}\"\n  auth: inherit\n"),
        "{d}"
    );
    d.set(&["http", "body", "data"], "line one\nline two\n")
        .unwrap();
    assert!(
        d.to_string()
            .contains("    data: |\n      line one\n      line two\n  auth: inherit\n"),
        "{d}"
    );
    assert_eq!(
        d.get(&["http", "body", "data"]).unwrap().as_str(),
        Some("line one\nline two\n")
    );
}

#[test]
fn a_value_can_change_from_text_to_a_mapping() {
    let mut d = doc(REQUEST);
    d.set(
        &["http", "auth"],
        Value::map([
            ("type", Value::str("bearer")),
            ("token", Value::str("{{token}}")),
        ]),
    )
    .unwrap();
    assert!(
        d.to_string()
            .contains("  auth:\n    type: bearer\n    token: \"{{token}}\"\n\nsettings:"),
        "{d}"
    );
}

#[test]
fn an_empty_value_is_filled_after_its_colon() {
    let mut d = doc("a:\nb: 2\n");
    d.set(&["a"], "one").unwrap();
    assert_eq!(d.to_string(), "a: one\nb: 2\n");
}

#[test]
fn bracketed_lists_stay_on_one_line() {
    let mut d = doc("tags: [smoke, users]\nname: x\n");
    d.insert(&["tags"], 2, "slow").unwrap();
    assert_eq!(d.to_string(), "tags: [smoke, users, slow]\nname: x\n");
    d.remove(&[Seg::Key("tags"), Seg::Index(0)]).unwrap();
    assert_eq!(d.to_string(), "tags: [users, slow]\nname: x\n");
}

#[test]
fn line_endings_and_a_missing_last_break_are_kept() {
    let text = "a: 1\r\nb:\r\n  c: 2";
    let mut d = doc(text);
    assert_eq!(d.to_string(), text);
    d.set(&["b", "d"], Value::Int(3)).unwrap();
    assert_eq!(d.to_string(), "a: 1\r\nb:\r\n  c: 2\r\n  d: 3");
    d.remove(&["b", "d"]).unwrap();
    assert_eq!(d.to_string(), text);
}

#[test]
fn lists_at_the_same_indentation_as_their_key_are_read_and_extended() {
    let mut d = doc("headers:\n- name: a\n  value: b\nnext: 1\n");
    assert_eq!(d.get(&["headers"]).unwrap().items().count(), 1);
    d.insert(&["headers"], 1, Value::map([("name", Value::str("c"))]))
        .unwrap();
    assert_eq!(
        d.to_string(),
        "headers:\n- name: a\n  value: b\n- name: c\nnext: 1\n"
    );
}

#[test]
fn creating_nested_keys_builds_the_mappings() {
    let mut d = doc("info:\n  name: x\n");
    d.set(&["http", "auth", "type"], "basic").unwrap();
    assert_eq!(
        d.to_string(),
        "info:\n  name: x\n\nhttp:\n  auth:\n    type: basic\n"
    );
}

#[test]
fn an_empty_document_gets_its_first_keys() {
    let mut d = doc("");
    d.set(&["name"], "dev").unwrap();
    assert_eq!(d.to_string(), "name: dev\n");
    let mut d = doc("# environments\n");
    d.set(&["name"], "dev").unwrap();
    assert_eq!(d.to_string(), "# environments\nname: dev\n");
}

#[test]
fn yaml_beyond_the_editor_is_read_only() {
    let text = "base: &base\n  url: x\nother: *base\n";
    let mut d = Document::parse(text).unwrap();
    assert!(d.read_only().unwrap().contains("anchors"));
    assert_eq!(d.get(&["other", "url"]).unwrap().as_str(), Some("x"));
    assert!(matches!(
        d.set(&["base", "url"], "y"),
        Err(EditError::ReadOnly(_))
    ));
    assert_eq!(d.to_string(), text);

    let text = "a: \"one\n  two\"\n";
    let d = Document::parse(text).unwrap();
    assert!(d.read_only().is_some());
    assert_eq!(d.get(&["a"]).unwrap().as_str(), Some("one two"));
}

#[test]
fn broken_yaml_says_where() {
    let err = Document::parse("a: 1\n  b: 2\n").unwrap_err();
    assert_eq!(err.line(), 2);
    let err = Document::parse("a: 1\na: 2\n").unwrap_err();
    assert!(err.message().contains("twice"));
    assert_eq!(err.line(), 2);
}

#[test]
fn block_values_of_every_kind_read_like_a_full_reader() {
    let text = "\
a: |
  one
    two

b: >-
  folded
  text

  new paragraph
c: |+
  kept

d: 'it''s'
e: \"tab\\tthere \\u00e9\"
f: [1, \"two\", {k: v}]
g: {}
h: ~
i: -12
";
    let d = doc(text);
    assert_eq!(d.to_string(), text);
    let ours = d.root().to_value();
    let theirs = reference(text);
    for (key, node) in d.root().entries() {
        let reference = &theirs[key];
        match node.to_value() {
            Value::Str(s) => assert_eq!(reference.as_str(), Some(s.as_str()), "{key}"),
            Value::Int(n) => assert_eq!(reference.as_i64(), Some(n), "{key}"),
            Value::Null => assert!(reference.is_null(), "{key}"),
            Value::Seq(items) => assert_eq!(reference.as_vec().unwrap().len(), items.len()),
            Value::Map(entries) => assert_eq!(reference.as_hash().unwrap().len(), entries.len()),
            Value::Bool(b) => assert_eq!(reference.as_bool(), Some(b)),
        }
    }
    assert!(matches!(ours, Value::Map(_)));
}

#[test]
fn items_are_matched_by_what_they_hold_not_only_their_place() {
    // Butter reads query parameters before path ones; the file has them the
    // other way round. Changing the query one must not touch the path one.
    let text = "params:\n  - name: id\n    value: \"1\"\n    type: path\n  - name: q\n    value: x\n    type: query\n";
    let mut d = doc(text);
    let item = |name: &str, value: &str, kind: &str| {
        Value::map([
            ("name", Value::str(name)),
            ("value", Value::str(value)),
            ("type", Value::str(kind)),
        ])
    };
    let old = Value::Seq(vec![item("q", "x", "query"), item("id", "1", "path")]);
    let new = Value::Seq(vec![item("q", "y", "query"), item("id", "1", "path")]);
    d.update(&["params"], &old, &new).unwrap();
    let after = d.to_string();
    assert!(
        after.contains("  - name: id\n    value: \"1\"\n    type: path\n"),
        "{after}"
    );
    assert!(
        after.contains("  - name: q\n    value: y\n    type: query\n"),
        "{after}"
    );
}

#[test]
fn defaults_the_file_never_had_stay_out() {
    let mut d = doc("settings:\n  timeout: 0\n");
    let old = Value::map([("encodeUrl", Value::Bool(true)), ("timeout", Value::Int(0))]);
    let new = Value::map([("encodeUrl", Value::Bool(true)), ("timeout", Value::Int(5))]);
    d.update(&["settings"], &old, &new).unwrap();
    assert_eq!(d.to_string(), "settings:\n  timeout: 5\n");
}
