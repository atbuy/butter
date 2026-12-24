//! JSON schemas from what Butter knows of a value: its type in words.

use super::build::{arr, obj, push, s};
use crate::body_fields::Field;
use crate::import::structured::Value;
use crate::model::About;

/// The schema of a value sent as text, a string unless it says otherwise.
pub(super) fn of_value(kind: &str) -> Value {
    of_kind(kind, None)
        .filter(|_| !kind.is_empty())
        .unwrap_or_else(|| obj(vec![("type", s("string"))]))
}

/// The schema of a type in words, with `object` as the schema of its
/// objects. `None` for a type that isn't one of JSON's.
fn of_kind(kind: &str, object: Option<&Value>) -> Option<Value> {
    if kind.is_empty() {
        return Some(obj(Vec::new()));
    }
    if kind.contains(" or ") {
        let kinds = kind.split(" or ").map(|k| of_kind(k, object));
        return Some(obj(vec![("anyOf", arr(kinds.collect::<Option<_>>()?))]));
    }
    if let Some(item) = kind.strip_prefix("array of ") {
        let items = of_kind(item, object)?;
        return Some(obj(vec![("type", s("array")), ("items", items)]));
    }
    let (kind, format) = match kind.split_once(" (") {
        Some((kind, format)) => (kind, Some(format.strip_suffix(')')?)),
        None => (kind, None),
    };
    Some(match kind {
        "object" if object.is_some() => object?.clone(),
        "file" => obj(vec![
            ("type", s("string")),
            ("contentMediaType", s("application/octet-stream")),
        ]),
        "string" | "integer" | "number" | "boolean" | "object" | "array" => {
            let mut schema = obj(vec![("type", s(kind))]);
            if let Some(format) = format {
                push(&mut schema, "format", s(format));
            }
            schema
        }
        _ => return None,
    })
}

/// A value given as text, as the type it stands for: the number `20` for an
/// integer. One that isn't of the type, such as `{{limit}}`, stays text.
pub(super) fn example(value: &str, kind: &str) -> Value {
    if let Some(item) = kind.strip_prefix("array of ") {
        return arr(value.split(',').map(|v| example(v, item)).collect());
    }
    let parsed = || serde_json::from_str::<Value>(value).ok();
    match kind {
        "integer" | "number" => parsed().filter(|v| matches!(v, Value::Number(_))),
        "boolean" => parsed().filter(|v| matches!(v, Value::Bool(_))),
        _ => None,
    }
    .unwrap_or_else(|| s(value))
}

/// An object's schema.
pub(super) fn object<'a>(
    properties: Vec<(String, Value)>,
    required: impl Iterator<Item = &'a String>,
) -> Value {
    let mut names: Vec<&String> = Vec::new();
    for name in required {
        if !names.contains(&name) && properties.iter().any(|(n, _)| n == name) {
            names.push(name);
        }
    }
    let mut schema = obj(vec![("type", s("object"))]);
    if !names.is_empty() {
        push(
            &mut schema,
            "required",
            arr(names.into_iter().map(s).collect()),
        );
    }
    push(&mut schema, "properties", Value::Object(properties));
    schema
}

/// `schema` with a description, which goes first.
pub(super) fn described(schema: Value, about: &About) -> Value {
    match schema {
        Value::Object(mut entries) if !about.description.is_empty() => {
            entries.insert(0, ("description".to_owned(), s(&about.description)));
            Value::Object(entries)
        }
        schema => schema,
    }
}

/// A field with the ones inside it.
#[derive(Default)]
struct Node {
    name: String,
    about: About,
    inner: Vec<Node>,
}

/// The schema of a body with these fields. `None` when they don't fit
/// together, such as one inside a field that isn't there.
pub(super) fn of_fields(fields: &[Field]) -> Option<Value> {
    // A body that is a list has all its fields in the list's items.
    let lists = |path: &str| (path.len() - path.trim_start_matches("[]").len()) / 2;
    let depth = lists(&fields.first()?.path);
    let mut root = Node::default();
    for field in fields {
        if lists(&field.path) != depth {
            return None;
        }
        let path = &field.path[depth * 2..];
        let path = if depth > 0 {
            path.strip_prefix('.')?
        } else {
            path
        };
        let mut at = &mut root;
        let mut names = path.split('.');
        let last = names.next_back()?;
        for name in names {
            let name = name.trim_end_matches("[]");
            at = at.inner.iter_mut().find(|n| n.name == name)?;
        }
        if last.is_empty() || last.ends_with("[]") || at.inner.iter().any(|n| n.name == last) {
            return None;
        }
        at.inner.push(Node {
            name: last.to_owned(),
            about: field.about.clone(),
            inner: Vec::new(),
        });
    }
    let kind = format!("{}object", "array of ".repeat(depth));
    of_kind(&kind, Some(&object_of(&root)?))
}

fn object_of(node: &Node) -> Option<Value> {
    let properties = node.inner.iter().map(|field| {
        let schema = if field.inner.is_empty() {
            of_kind(&field.about.kind, None)?
        } else if field.about.kind.contains("object") {
            of_kind(&field.about.kind, Some(&object_of(field)?))?
        } else {
            return None;
        };
        Some((field.name.clone(), described(schema, &field.about)))
    });
    let required = node.inner.iter().filter(|f| f.about.required);
    Some(object(
        properties.collect::<Option<_>>()?,
        required.map(|f| &f.name),
    ))
}
