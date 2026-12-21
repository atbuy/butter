//! JSON and YAML read into one ordered tree, and the exports told apart by
//! their shape.
//!
//! Objects keep their keys in the order written, so variables, headers and
//! fields come out in the order their authors gave them.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use yaml_rust2::{Yaml, YamlLoader};

use super::Source;

/// A JSON or YAML value. Numbers keep their text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Value {
    #[default]
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

static NULL: Value = Value::Null;

impl Value {
    /// The value of `key`, or null when this isn't an object or has no such
    /// key, so lookups can be chained.
    pub(crate) fn get(&self, key: &str) -> &Value {
        match self {
            Value::Object(entries) => entries
                .iter()
                .find(|(k, _)| k == key)
                .map_or(&NULL, |(_, v)| v),
            _ => &NULL,
        }
    }

    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The string at `key`, if it is one.
    pub(crate) fn str(&self, key: &str) -> Option<&str> {
        self.get(key).as_str()
    }

    /// A scalar as text: strings as they are, numbers as written, booleans
    /// as `true` or `false`; null as empty; arrays and objects as JSON.
    pub(crate) fn as_text(&self) -> String {
        match self {
            Value::Null => String::new(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.clone(),
            Value::String(s) => s.clone(),
            Value::Array(_) | Value::Object(_) => self.to_json(),
        }
    }

    /// The value at `key` as text.
    pub(crate) fn text(&self, key: &str) -> String {
        self.get(key).as_text()
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::String(s) if s == "true" => Some(true),
            Value::String(s) if s == "false" => Some(false),
            _ => None,
        }
    }

    /// Whether `key` holds `true`.
    pub(crate) fn is_true(&self, key: &str) -> bool {
        self.get(key).as_bool() == Some(true)
    }

    pub(crate) fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The array at `key`; empty when there is none.
    pub(crate) fn array(&self, key: &str) -> &[Value] {
        self.get(key).as_array().unwrap_or_default()
    }

    /// An object's entries, in order; empty for anything else.
    pub(crate) fn entries(&self) -> &[(String, Value)] {
        match self {
            Value::Object(entries) => entries,
            _ => &[],
        }
    }

    pub(crate) fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }

    /// Compact JSON, keys in order.
    pub(crate) fn to_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out, None, 0);
        out
    }

    /// JSON indented by two spaces, as a body is written.
    pub(crate) fn to_pretty_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out, Some(2), 0);
        out
    }

    /// YAML, keys in order, indented by two spaces, with text of several
    /// lines as literal blocks where that reads back the same. Reads back
    /// as the same value.
    pub(crate) fn to_yaml(&self) -> String {
        let mut out = String::new();
        match self {
            Value::Object(entries) if !entries.is_empty() => {
                write_yaml_entries(entries, &mut out, 0);
            }
            Value::Array(items) if !items.is_empty() => write_yaml_items(items, &mut out, 0),
            scalar => {
                write_yaml_inline(scalar, &mut out, 0);
                out.push('\n');
            }
        }
        out
    }

    fn write_json(&self, out: &mut String, indent: Option<usize>, depth: usize) {
        let newline = |out: &mut String, depth: usize| {
            if let Some(width) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(width * depth));
            }
        };
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(n),
            Value::String(s) => out.push_str(&serde_json::Value::from(s.as_str()).to_string()),
            Value::Array(items) if items.is_empty() => out.push_str("[]"),
            Value::Object(entries) if entries.is_empty() => out.push_str("{}"),
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    newline(out, depth + 1);
                    item.write_json(out, indent, depth + 1);
                }
                newline(out, depth);
                out.push(']');
            }
            Value::Object(entries) => {
                out.push('{');
                for (i, (key, value)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    newline(out, depth + 1);
                    out.push_str(&serde_json::Value::from(key.as_str()).to_string());
                    out.push(':');
                    if indent.is_some() {
                        out.push(' ');
                    }
                    value.write_json(out, indent, depth + 1);
                }
                newline(out, depth);
                out.push('}');
            }
        }
    }
}

fn write_yaml_entries(entries: &[(String, Value)], out: &mut String, depth: usize) {
    for (i, (key, value)) in entries.iter().enumerate() {
        // The first entry of a list item follows its dash.
        if i > 0 || !out.ends_with("- ") {
            out.push_str(&"  ".repeat(depth));
        }
        out.push_str(&yaml_scalar(key));
        out.push(':');
        write_yaml_child(value, out, depth);
    }
}

fn write_yaml_items(items: &[Value], out: &mut String, depth: usize) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 || !out.ends_with("- ") {
            out.push_str(&"  ".repeat(depth));
        }
        out.push_str("- ");
        match item {
            Value::Object(entries) if !entries.is_empty() => {
                write_yaml_entries(entries, out, depth + 1);
            }
            Value::Array(items) if !items.is_empty() => write_yaml_items(items, out, depth + 1),
            scalar => {
                write_yaml_inline(scalar, out, depth + 1);
                out.push('\n');
            }
        }
    }
}

/// A value after `key:`.
fn write_yaml_child(value: &Value, out: &mut String, depth: usize) {
    match value {
        Value::Object(entries) if !entries.is_empty() => {
            out.push('\n');
            write_yaml_entries(entries, out, depth + 1);
        }
        Value::Array(items) if !items.is_empty() => {
            out.push('\n');
            write_yaml_items(items, out, depth + 1);
        }
        scalar => {
            out.push(' ');
            write_yaml_inline(scalar, out, depth + 1);
            out.push('\n');
        }
    }
}

/// A scalar or empty collection, on the current line. Text of several
/// lines becomes a literal block indented to `depth`.
fn write_yaml_inline(value: &Value, out: &mut String, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(n),
        Value::Array(_) => out.push_str("[]"),
        Value::Object(_) => out.push_str("{}"),
        Value::String(s) if is_block_text(s) => {
            let body = s.strip_suffix('\n').unwrap_or(s);
            out.push_str(if s.ends_with('\n') { "|" } else { "|-" });
            for line in body.split('\n') {
                out.push('\n');
                if !line.is_empty() {
                    out.push_str(&"  ".repeat(depth));
                    out.push_str(line);
                }
            }
        }
        Value::String(s) => out.push_str(&yaml_scalar(s)),
    }
}

/// Whether text reads back the same from a literal block: several lines,
/// none starting the block with a space or ending in spaces, no tabs or
/// carriage returns, and at most one newline at the end.
fn is_block_text(text: &str) -> bool {
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.contains('\n')
        && !body.starts_with([' ', '\n'])
        && !body.ends_with('\n')
        && !text.contains(['\r', '\t'])
        && body.split('\n').all(|line| !line.ends_with(' '))
}

/// Text written plain when YAML reads it back as the same text, quoted as
/// in JSON otherwise.
fn yaml_scalar(text: &str) -> String {
    const RESERVED: [&str; 12] = [
        "true", "false", "yes", "no", "on", "off", "null", "y", "n", "~", ".inf", ".nan",
    ];
    let first = text.chars().next();
    let plain = first.is_some_and(|c| c.is_alphanumeric() || matches!(c, '/' | '_' | '.'))
        && !text.ends_with([' ', ':'])
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " _-./():+=?&@,;".contains(c))
        && !text.contains(": ")
        && !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(text))
        && text.parse::<f64>().is_err()
        && !text.starts_with("0x")
        && !text.starts_with("0o")
        && !text.contains(['\n']);
    if plain {
        text.to_owned()
    } else {
        serde_json::Value::from(text).to_string()
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.to_string()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.to_string()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Ok(Value::Number(v.to_string()))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        Value::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut entries: Vec<(String, Value)> = Vec::new();
        while let Some((key, value)) = map.next_entry::<String, Value>()? {
            // A repeated key: the last one wins, as JSON readers do.
            entries.retain(|(k, _)| *k != key);
            entries.push((key, value));
        }
        Ok(Value::Object(entries))
    }
}

/// Reads JSON, or YAML when the text doesn't start like JSON.
pub(crate) fn parse(text: &str) -> Result<Value, String> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return serde_json::from_str(trimmed).map_err(|e| e.to_string());
    }
    let docs = YamlLoader::load_from_str(text).map_err(|e| e.to_string())?;
    match docs.into_iter().next() {
        Some(doc @ Yaml::Hash(_)) => Ok(from_yaml(doc)),
        _ => Err("expected a YAML mapping".to_owned()),
    }
}

fn from_yaml(yaml: Yaml) -> Value {
    match yaml {
        Yaml::Real(s) => Value::Number(s),
        Yaml::Integer(i) => Value::Number(i.to_string()),
        Yaml::String(s) => Value::String(s),
        Yaml::Boolean(b) => Value::Bool(b),
        Yaml::Array(items) => Value::Array(items.into_iter().map(from_yaml).collect()),
        Yaml::Hash(hash) => Value::Object(
            hash.into_iter()
                .map(|(k, v)| (from_yaml(k).as_text(), from_yaml(v)))
                .collect(),
        ),
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => Value::Null,
    }
}

/// Which export `value` is, by its shape alone.
pub(super) fn classify(value: &Value) -> Option<Source> {
    if let Some(source) = super::openapi::classify(value) {
        return Some(source);
    }
    // A workspace export, version 4: `_type: export` and a format number.
    if value.str("_type") == Some("export") {
        let version = value.text("__export_format").parse().unwrap_or(0);
        return Some(Source::Workspace { version });
    }
    // Version 5: `type: collection.<site>/<version>` and a `collection` list.
    if let Some(kind) = value.str("type") {
        if kind.starts_with("collection.") && !value.get("collection").is_null() {
            let version = kind
                .rsplit_once('/')
                .and_then(|(_, v)| v.split('.').next())
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            return Some(Source::Workspace { version });
        }
    }
    // A collection file: `info` with a schema naming the format, and items.
    let info = value.get("info");
    if info.is_object() && value.get("item").as_array().is_some() {
        let schema = info.str("schema").unwrap_or_default();
        let minor = u8::from(!schema.contains("/v2.0"));
        return Some(Source::Collection { minor });
    }
    // An environment: a name and `values`, each with a `key`.
    let values = value.get("values").as_array()?;
    let is_environment = value.str("name").is_some()
        && values.iter().all(|v| v.str("key").is_some())
        && value.get("item").is_null();
    is_environment.then_some(Source::Environment)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_keeps_key_order() {
        let value = parse(r#"{"b": 1, "a": [true, null, "x"], "c": {"z": 1.5, "y": -2}}"#).unwrap();
        let keys: Vec<&str> = value.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["b", "a", "c"]);
        assert_eq!(value.text("b"), "1");
        assert_eq!(value.get("c").text("z"), "1.5");
        assert_eq!(
            value.to_json(),
            r#"{"b":1,"a":[true,null,"x"],"c":{"z":1.5,"y":-2}}"#
        );
        assert!(value.get("missing").get("deeper").is_null());
    }

    #[test]
    fn yaml_written_reads_back_the_same() {
        let value = Value::Object(vec![
            ("name".into(), Value::String("Shop: the API".into())),
            ("yes".into(), Value::String("yes".into())),
            ("number".into(), Value::String("42".into())),
            ("count".into(), Value::Number("3".into())),
            ("ratio".into(), Value::Number("1.5".into())),
            ("empty".into(), Value::String(String::new())),
            ("hash".into(), Value::String("a #b".into())),
            ("lines".into(), Value::String("{\n  \"a\": 1\n}".into())),
            ("ending".into(), Value::String("one\ntwo\n".into())),
            ("indented".into(), Value::String("  lead\nx".into())),
            ("blank".into(), Value::String("a\n\nb\n".into())),
            ("many".into(), Value::String("a\n\n".into())),
            ("url".into(), Value::String("{{ _.baseUrl }}/orders".into())),
            ("plain".into(), Value::String("List orders".into())),
            ("version".into(), Value::String("1.0".into())),
            (
                "items".into(),
                Value::Array(vec![
                    Value::Object(vec![
                        ("a".into(), Value::String("x".into())),
                        ("b".into(), Value::Array(vec![Value::String("z".into())])),
                    ]),
                    Value::Array(vec![Value::Number("1".into())]),
                ]),
            ),
            (
                "list".into(),
                Value::Array(vec![Value::Bool(true), Value::Null, Value::Object(vec![])]),
            ),
            (
                "nested".into(),
                Value::Object(vec![("b".into(), Value::Array(vec![]))]),
            ),
        ]);
        let yaml = value.to_yaml();
        assert!(yaml.starts_with("name: "), "{yaml}");
        assert!(
            yaml.contains("\nlines: |-\n  {\n    \"a\": 1\n  }\n"),
            "{yaml}"
        );
        assert!(yaml.contains("\nplain: List orders\n"), "{yaml}");
        assert!(
            yaml.contains("\nitems:\n  - a: x\n    b:\n      - z\n  - - 1\n"),
            "{yaml}"
        );
        assert_eq!(parse(&yaml).unwrap(), value, "{yaml}");
    }

    #[test]
    fn yaml_reads_into_the_same_tree() {
        let value = parse("name: Shop\nlist:\n  - one\n  - 2\nnested:\n  on: true\n  key: |\n    two\n    lines\n").unwrap();
        assert_eq!(value.str("name"), Some("Shop"));
        assert_eq!(value.array("list")[1].as_text(), "2");
        assert!(value.get("nested").is_true("on"));
        assert_eq!(value.get("nested").str("key"), Some("two\nlines\n"));
        assert!(parse("- just\n- a list\n").is_err());
        assert!(parse("key: [unclosed").is_err());
    }

    #[test]
    fn pretty_json_indents_by_two() {
        let value = parse(r#"{"a":[1,{"b":"c"}],"d":{}}"#).unwrap();
        assert_eq!(
            value.to_pretty_json(),
            "{\n  \"a\": [\n    1,\n    {\n      \"b\": \"c\"\n    }\n  ],\n  \"d\": {}\n}"
        );
    }

    #[test]
    fn exports_are_told_apart_by_shape() {
        let kind = |text: &str| classify(&parse(text).unwrap());
        assert_eq!(
            kind(
                r#"{"info": {"name": "x", "schema": "https://schema.example/json/collection/v2.1.0/collection.json"}, "item": []}"#
            ),
            Some(Source::Collection { minor: 1 })
        );
        assert_eq!(
            kind(
                r#"{"info": {"schema": "https://schema.example/collection/v2.0.0/"}, "item": []}"#
            ),
            Some(Source::Collection { minor: 0 })
        );
        assert_eq!(
            kind(r#"{"name": "Dev", "values": [{"key": "a", "value": "1"}]}"#),
            Some(Source::Environment)
        );
        assert_eq!(
            kind(r#"{"_type": "export", "__export_format": 4, "resources": []}"#),
            Some(Source::Workspace { version: 4 })
        );
        assert_eq!(
            kind("type: collection.example.test/5.0\nname: Shop\ncollection: []\n"),
            Some(Source::Workspace { version: 5 })
        );
        assert_eq!(kind(r#"{"name": "x"}"#), None);
        assert_eq!(kind("openapi: 3.0.0\n"), None);
    }
}
