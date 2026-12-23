//! Generated documents and edits: what the editor writes must read back as
//! the value it was given, both with Butter's parser and with a full YAML
//! reader, and text it parses must be written back unchanged.

use butter_core::yaml::{Document, Value};
use proptest::prelude::*;
use yaml_rust2::{Yaml, YamlLoader};

const SPACED: &[&str] = &["info", "http", "runtime", "settings", "docs"];

fn tricky_string() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            "",
            " lead",
            "trail ",
            "a: b",
            "a #b",
            "{{v}}",
            "{{base}}/x",
            "multi\nline",
            "multi\nline\n",
            "x\n\n",
            "\n\nx",
            "  indented\nnext",
            "next\n  indented",
            "tab\tin",
            "quote\"s",
            "it's",
            "123",
            "-5",
            "1.5",
            "1e3",
            "0x1F",
            ".inf",
            "true",
            "False",
            "null",
            "~",
            "-",
            "- a",
            "? q",
            "[x]",
            "{y}",
            "é ü",
            "a\r\nb",
            "#c",
            "&a",
            "*b",
            "!t",
            "%p",
            "@x",
            "`b`",
            "x:",
            ":x",
            "a,b",
            "inherit",
            "|",
            ">",
            "line\n\nafter blank",
            "ends in space \nnext",
            " \nx",
            "x\n ",
        ])
        .prop_map(str::to_owned),
        "[ -~]{0,12}",
        "[a-z \n]{0,16}",
    ]
}

fn key() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            "info",
            "http",
            "runtime",
            "settings",
            "docs",
            "name",
            "value",
            "type",
            "seq",
            "with space",
            "x:y",
            "1",
            "true",
            "",
            "-k",
            "#k",
            "é",
        ])
        .prop_map(str::to_owned),
        "[a-z]{1,6}",
    ]
}

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        4 => tricky_string().prop_map(Value::Str),
        1 => any::<i64>().prop_map(Value::Int),
        1 => any::<bool>().prop_map(Value::Bool),
        1 => Just(Value::Null),
    ]
}

fn value() -> impl Strategy<Value = Value> {
    leaf().prop_recursive(4, 40, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Seq),
            prop::collection::vec((key(), inner), 0..5).prop_map(|entries| {
                let mut seen = Vec::new();
                Value::Map(
                    entries
                        .into_iter()
                        .filter(|(k, _)| {
                            let new = !seen.contains(k);
                            seen.push(k.clone());
                            new
                        })
                        .collect(),
                )
            }),
        ]
    })
}

fn top() -> impl Strategy<Value = Value> {
    prop::collection::vec((key(), value()), 1..6).prop_map(|entries| {
        let mut seen = Vec::new();
        Value::Map(
            entries
                .into_iter()
                .filter(|(k, _)| {
                    let new = !seen.contains(k);
                    seen.push(k.clone());
                    new
                })
                .collect(),
        )
    })
}

/// A full reader's view of the text as a [`Value`], with empty collections
/// and null kept apart the way the editor writes them.
fn reference(text: &str) -> Value {
    fn convert(y: &Yaml) -> Value {
        match y {
            Yaml::String(s) | Yaml::Real(s) => Value::Str(s.clone()),
            Yaml::Integer(n) => Value::Int(*n),
            Yaml::Boolean(b) => Value::Bool(*b),
            Yaml::Null | Yaml::Alias(_) | Yaml::BadValue => Value::Null,
            Yaml::Array(items) => Value::Seq(items.iter().map(convert).collect()),
            Yaml::Hash(hash) => Value::Map(
                hash.iter()
                    .map(|(k, v)| {
                        let key = match convert(k) {
                            Value::Str(s) => s,
                            Value::Int(n) => n.to_string(),
                            Value::Bool(b) => b.to_string(),
                            _ => String::new(),
                        };
                        (key, convert(v))
                    })
                    .collect(),
            ),
        }
    }
    let docs = YamlLoader::load_from_str(text).unwrap_or_else(|e| panic!("{e}\n---\n{text}"));
    docs.first().map_or(Value::Null, convert)
}

/// How `value` reads back: keys as text, everything else as given.
fn normalize(value: &Value) -> Value {
    match value {
        Value::Map(entries) => Value::Map(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), normalize(v)))
                .collect(),
        ),
        Value::Seq(items) => Value::Seq(items.iter().map(normalize).collect()),
        other => other.clone(),
    }
}

fn written(value: &Value) -> Document {
    let mut doc = Document::parse("").unwrap().with_spaced_keys(SPACED);
    doc.set(&[] as &[&str], value.clone()).unwrap();
    doc
}

/// Lines for text that is close to valid YAML, and sometimes isn't.
fn line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("info:".to_owned()),
        Just("  name: x # note".to_owned()),
        Just("  - a".to_owned()),
        Just("- b: 1".to_owned()),
        Just("    c: 2".to_owned()),
        Just("  data: |-".to_owned()),
        Just("  text: >".to_owned()),
        Just("      body line".to_owned()),
        Just(String::new()),
        Just("# comment".to_owned()),
        Just("  tags: [a, \"b\", {c: d}]".to_owned()),
        Just("  q: 'it''s'".to_owned()),
        Just("  e: \"esc\\n\\u00e9\"".to_owned()),
        Just("  broken: \"open".to_owned()),
        Just("  &anchor x: 1".to_owned()),
        Just("---".to_owned()),
        "[ a-z:#\\-'\"\\[\\]{},|>]{0,14}",
        "(  ){0,3}[a-z]{1,5}: [ -~]{0,10}",
    ]
}

fn noisy_text() -> impl Strategy<Value = String> {
    (
        prop::collection::vec((line(), prop_oneof![Just("\n"), Just("\r\n")]), 0..20),
        any::<bool>(),
    )
        .prop_map(|(lines, final_break)| {
            let mut text: String = lines.iter().flat_map(|(l, nl)| [l.as_str(), nl]).collect();
            if !final_break {
                while text.ends_with(['\n', '\r']) {
                    text.pop();
                }
            }
            text
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(3000))]

    #[test]
    fn written_values_read_back_exactly(v in top()) {
        let doc = written(&v);
        let text = doc.to_string();
        let reparsed = Document::parse(&text).unwrap();
        prop_assert!(reparsed.read_only().is_none(), "{:?}\n{}", reparsed.read_only(), text);
        prop_assert_eq!(reparsed.root().to_value(), normalize(&v), "{}", text);
        prop_assert_eq!(reference(&text), normalize(&v), "{}", text);
    }

    #[test]
    fn edits_reach_the_new_value(a in top(), b in top(), c in top()) {
        let mut doc = written(&a);
        let mut old = normalize(&a);
        for next in [&b, &c, &a] {
            let next = normalize(next);
            doc.update(&[] as &[&str], &old, &next).unwrap_or_else(|e| panic!("{e}\n{doc}"));
            let text = doc.to_string();
            // Edits keep the file's key order, so compare without it.
            // A string is kept as a file wrote it when its text is the same:
            // `true` stays plain when Butter sets the text "true".
            let ours = sorted(&Document::parse(&text).unwrap().root().to_value());
            prop_assert!(held(&ours, &sorted(&next)), "{:?}\n{:?}\n{}", ours, next, text);
            prop_assert!(held(&sorted(&reference(&text)), &sorted(&next)), "{}", text);
            old = next;
        }
    }

    #[test]
    fn parsed_text_round_trips_and_agrees(text in noisy_text()) {
        if let Ok(doc) = Document::parse(&text) {
            prop_assert_eq!(doc.to_string(), text.clone());
            if doc.read_only().is_none() {
                let theirs = YamlLoader::load_from_str(&text);
                prop_assert!(theirs.is_ok(), "we accept what a full reader rejects:\n{}", text);
                prop_assert!(same(&doc.root().to_value(), &reference(&text)), "{:?}\n{:?}\n{}", doc.root().to_value(), reference(&text), text);
            }
        }
    }

    #[test]
    fn errors_point_at_a_real_line(text in noisy_text()) {
        if let Err(err) = Document::parse(&text) {
            let lines = text.split_inclusive('\n').count().max(1);
            prop_assert!(err.line() >= 1 && err.line() <= lines, "line {} of {}", err.line(), lines);
        }
    }
}

/// Whether `file` holds `wanted`, letting a string match a number or
/// boolean with the same text.
fn held(file: &Value, wanted: &Value) -> bool {
    match (file, wanted) {
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, va), (kb, vb))| ka == kb && held(va, vb))
        }
        (Value::Seq(a), Value::Seq(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| held(x, y))
        }
        (f, Value::Str(s)) if !matches!(f, Value::Null) => scalar(f).as_deref() == Some(s.as_str()),
        (f, w) => f == w,
    }
}

/// `value` with every mapping's keys sorted.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Map(entries) => {
            let mut entries: Vec<_> = entries
                .iter()
                .map(|(k, v)| (k.clone(), sorted(v)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Map(entries)
        }
        Value::Seq(items) => Value::Seq(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// Values equal, reading plain scalars as text: a full reader turns `0x1F`
/// into a number and the editor keeps it as written.
fn same(ours: &Value, theirs: &Value) -> bool {
    match (ours, theirs) {
        (Value::Map(a), Value::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((ka, va), (kb, vb))| key_same(ka, kb) && same(va, vb))
        }
        (Value::Seq(a), Value::Seq(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (Value::Null, Value::Null) => true,
        // An empty `>` or `|` block is empty text (YAML 1.2, example 8.6);
        // the reference reader gives a line break.
        (Value::Str(a), Value::Str(b)) if a.is_empty() && b == "\n" => true,
        (a, b) => scalar(a).is_some() && scalar(a) == scalar(b) || numeric_same(a, b),
    }
}

fn key_same(a: &str, b: &str) -> bool {
    a == b || numeric_same(&Value::str(a), &Value::str(b))
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s.clone()),
        Value::Int(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn numeric_same(a: &Value, b: &Value) -> bool {
    // Whole numbers compare exactly; anything else as the text of a float.
    let int = |v: &Value| -> Option<i64> {
        let s = scalar(v)?;
        if let Some(h) = s.strip_prefix("0x") {
            return i64::from_str_radix(h, 16).ok();
        }
        if let Some(o) = s.strip_prefix("0o") {
            return i64::from_str_radix(o, 8).ok();
        }
        s.parse().ok()
    };
    let float = |v: &Value| scalar(v)?.parse::<f64>().ok().map(f64::to_bits);
    matches!((int(a), int(b)), (Some(x), Some(y)) if x == y)
        || matches!((float(a), float(b)), (Some(x), Some(y)) if x == y)
}
