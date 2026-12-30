//! What an operation takes and answers with, to be read: its parameters,
//! and the fields and an example of its body and of each response.

use super::{MAX_DEPTH, Source, Spec, Value, body_text, is_binary, one_line, rank};
use crate::model::ContentKind;

/// The most fields listed of one body: schemas that lead to each other can
/// have more than anyone reads.
const MOST_FIELDS: usize = 1000;
/// The most allowed values listed.
const MOST_VALUES: usize = 12;

/// An operation, to be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    pub description: String,
    pub deprecated: bool,
    /// Each with where it goes: `path`, `query`, `header`, `cookie` or
    /// `form`.
    pub parameters: Vec<(String, Field)>,
    pub body: Option<Content>,
    pub responses: Vec<Answer>,
}

/// A value with a name, and those inside it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Field {
    /// `*` stands for any name.
    pub name: String,
    /// In words, such as `array of string`; empty when it isn't said.
    pub kind: String,
    /// `None` when it isn't a matter of being there: one of several shapes,
    /// or any name.
    pub required: Option<bool>,
    /// What it is for and which values it takes.
    pub description: String,
    pub fields: Vec<Field>,
}

/// A body, by its preferred media type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    pub media: String,
    /// The whole: its kind and description, and the fields in it.
    pub whole: Field,
    /// Empty when there is none.
    pub example: String,
}

/// One of the documented responses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    /// Such as `200`, `4XX` or `default`.
    pub code: String,
    pub description: String,
    pub headers: Vec<Field>,
    pub content: Option<Content>,
}

/// The operation whose `value` is in the path's `item`.
pub(crate) fn outline(root: &Value, source: Source, item: &Value, value: &Value) -> Outline {
    let mut spec = Spec::new(root, source);
    let mut out = Outline {
        description: value.text("description").trim().to_owned(),
        deprecated: value.is_true("deprecated"),
        ..Outline::default()
    };
    let parameters = spec.parameters(item.array("parameters"), value.array("parameters"), "");
    for param in parameters {
        let place = param.text("in");
        if spec.swagger && place == "body" {
            let consumes = media_types(root, value, "consumes");
            let example = Some(param.get("x-example")).filter(|e| !e.is_null());
            out.body = Some(spec.content(consumes, param.get("schema"), example));
            continue;
        }
        let place = if place == "formData" {
            "form".to_owned()
        } else {
            place
        };
        let mut field = spec.described_field(param);
        field.name = param.text("name");
        out.parameters.push((place, field));
    }
    if !spec.swagger {
        let body = spec.resolve(value.get("requestBody"), "");
        out.body = spec.preferred(body);
    }
    spec.answering = true;
    for (code, response) in value.get("responses").entries() {
        let response = spec.resolve(response, "");
        let content = if spec.swagger {
            let schema = response.get("schema");
            let example = response.get("examples").entries().iter();
            let example = example.min_by_key(|(m, _)| rank(m)).map(|(_, e)| e);
            let produces = media_types(root, value, "produces");
            (!schema.is_null() || example.is_some())
                .then(|| spec.content(produces, schema, example))
        } else {
            spec.preferred(response)
        };
        let mut headers = Vec::new();
        for (name, header) in response.get("headers").entries() {
            let header = spec.resolve(header, "");
            let mut field = spec.described_field(header);
            field.name.clone_from(name);
            headers.push(field);
        }
        out.responses.push(Answer {
            code: code.clone(),
            description: one_line(&response.text("description")),
            headers,
            content,
        });
    }
    out
}

/// The media type Swagger 2.0 gives for the whole of an operation.
fn media_types(root: &Value, operation: &Value, key: &str) -> String {
    let own = operation.get(key).as_array();
    own.or_else(|| root.get(key).as_array())
        .unwrap_or_default()
        .iter()
        .map(Value::as_text)
        .min_by_key(|m| rank(m))
        .unwrap_or_else(|| "application/json".to_owned())
}

impl<'a> Spec<'a> {
    /// The preferred media type of an OpenAPI 3 body or response.
    fn preferred(&mut self, holder: &'a Value) -> Option<Content> {
        let content = holder.get("content").entries().iter();
        let (media, spec) = content.min_by_key(|(m, _)| rank(m))?;
        let spec = self.resolve(spec, "");
        let mut example = Some(spec.get("example")).filter(|e| !e.is_null());
        if example.is_none()
            && let Some((_, first)) = spec.get("examples").entries().first()
        {
            let value = self.resolve(first, "").get("value");
            example = Some(value).filter(|e| !e.is_null());
        }
        Some(self.content(media.clone(), spec.get("schema"), example))
    }

    fn content(&mut self, media: String, schema: &'a Value, example: Option<&Value>) -> Content {
        let mut left = MOST_FIELDS;
        let whole = self.field(schema, None, 0, &mut Vec::new(), &mut left);
        // Forms are lists of fields already.
        let is_form = matches!(rank(&media), 2 | 3);
        let is_json = ContentKind::of_media(&media) == ContentKind::Json;
        let example = match example {
            _ if is_form => String::new(),
            Some(given) => body_text(given),
            None if is_binary(self.resolve(schema, "")) => String::new(),
            None => match self.sample(schema, 0, "") {
                Value::String(text) if !is_json => text,
                sample if is_json && !sample.is_null() => sample.to_pretty_json(),
                _ => String::new(),
            },
        };
        Content {
            media,
            whole,
            example,
        }
    }

    /// A parameter or header, without its name.
    fn described_field(&mut self, param: &'a Value) -> Field {
        // A Swagger parameter is its own schema.
        let schema = if self.swagger {
            param
        } else {
            match param.get("content").entries().first() {
                Some((_, media)) => media.get("schema"),
                None => param.get("schema"),
            }
        };
        let required = param.is_true("required");
        let mut left = MOST_FIELDS;
        let mut field = self.field(schema, Some(required), 0, &mut Vec::new(), &mut left);
        let own = one_line(&param.text("description"));
        if !self.swagger && !own.is_empty() {
            field.description = self.about_values(&own, schema);
        }
        field
    }

    /// What a schema describes, with the `$ref`s being followed in `stack`:
    /// a schema that holds itself stops at its first repeat.
    fn field(
        &mut self,
        schema: &'a Value,
        required: Option<bool>,
        depth: usize,
        stack: &mut Vec<&'a str>,
        left: &mut usize,
    ) -> Field {
        let mut text = one_line(&schema.text("description"));
        if text.is_empty() {
            text = one_line(&self.resolve(schema, "").text("description"));
        }
        Field {
            name: String::new(),
            kind: self.kind(schema, 0, ""),
            required,
            description: self.about_values(&text, schema),
            fields: self.fields_of(schema, depth, stack, left),
        }
    }

    fn fields_of(
        &mut self,
        schema: &'a Value,
        depth: usize,
        stack: &mut Vec<&'a str>,
        left: &mut usize,
    ) -> Vec<Field> {
        if let Some(target) = schema.str("$ref") {
            if stack.contains(&target) {
                return Vec::new();
            }
            stack.push(target);
            let resolved = self.resolve(schema, "");
            let fields = self.fields_of(resolved, depth, stack, left);
            stack.pop();
            return fields;
        }
        if depth > MAX_DEPTH || schema.is_null() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let names = self.required(schema, 0, "");
        for (name, property) in self.properties_in(schema, stack, "") {
            // Set by the server, or only ever sent to it.
            let hidden = if self.answering {
                "writeOnly"
            } else {
                "readOnly"
            };
            if *left == 0 || self.resolve(property, "").is_true(hidden) {
                continue;
            }
            *left -= 1;
            let required = Some(names.contains(&name));
            let mut field = self.field(property, required, depth + 1, stack, left);
            field.name = name;
            out.push(field);
        }
        let any = schema.get("additionalProperties");
        if any.is_object() && !any.entries().is_empty() && *left > 0 {
            *left -= 1;
            let mut field = self.field(any, None, depth + 1, stack, left);
            "*".clone_into(&mut field.name);
            out.push(field);
        }
        for choice in ["oneOf", "anyOf"] {
            let real: Vec<&'a Value> = schema
                .array(choice)
                .iter()
                .filter(|s| s.str("type") != Some("null"))
                .collect();
            if let [only] = real.as_slice() {
                out.extend(self.fields_of(only, depth + 1, stack, left));
                continue;
            }
            let mut shapes = Vec::new();
            for (ix, one) in real.into_iter().enumerate() {
                if *left == 0 {
                    break;
                }
                *left -= 1;
                let mut field = self.field(one, None, depth + 1, stack, left);
                field.name = self.shape_name(one, ix);
                shapes.push(field);
            }
            // Kinds without fields are in the words for the whole.
            if shapes.iter().any(|shape| !shape.fields.is_empty()) {
                out.extend(shapes);
            }
        }
        let items = schema.get("items");
        if !items.is_null() {
            out.extend(self.fields_of(items, depth + 1, stack, left));
        }
        out
    }

    /// What one of several shapes is called.
    fn shape_name(&mut self, schema: &'a Value, ix: usize) -> String {
        let title = one_line(&self.resolve(schema, "").text("title"));
        if !title.is_empty() {
            return title;
        }
        schema
            .str("$ref")
            .and_then(|target| target.rsplit('/').next())
            .map_or_else(|| format!("Option {}", ix + 1), str::to_owned)
    }

    /// `text`, then which values `schema` takes.
    fn about_values(&mut self, text: &str, schema: &'a Value) -> String {
        let mut values = Vec::new();
        let allowed = self.allowed(schema, 0, "");
        let schema = self.resolve(schema, "");
        match allowed.as_slice() {
            [] => values.extend(limits(schema)),
            [only] => values.push(format!("always {only}")),
            [most @ .., last] if allowed.len() <= MOST_VALUES => {
                values.push(format!("{} or {last}", most.join(", ")));
            }
            _ => values.push(format!(
                "{} and {} more",
                allowed[..MOST_VALUES].join(", "),
                allowed.len() - MOST_VALUES
            )),
        }
        let default = schema.get("default");
        if !self.answering && !default.is_null() {
            let default = match default {
                Value::Array(_) | Value::Object(_) => default.to_json(),
                Value::String(text) if text.is_empty() => "empty".to_owned(),
                other => other.as_text(),
            };
            values.push(format!("{default} if left out"));
        }
        let values = values.join(", ");
        match (text.is_empty(), values.is_empty()) {
            (true, _) => values,
            (_, true) => text.to_owned(),
            // The values stay as they are written, never with a capital.
            _ if text.ends_with(['!', '?', ':']) => format!("{text} {values}"),
            _ => format!("{}: {values}", text.trim_end_matches('.')),
        }
    }
}

/// How large, long or many a value may be, in words.
fn limits(schema: &Value) -> Vec<String> {
    let number = |key: &str| match schema.get(key) {
        Value::Number(number) => Some(number.as_str()),
        _ => None,
    };
    // Before 3.1 `exclusiveMinimum` says how `minimum` is meant.
    let side = |plain: &str, exclusive: &str| match number(exclusive) {
        Some(limit) => Some((limit, true)),
        None => number(plain).map(|limit| (limit, schema.is_true(exclusive))),
    };
    let mut out = Vec::new();
    let least = side("minimum", "exclusiveMinimum");
    let most = side("maximum", "exclusiveMaximum");
    match (least, most) {
        (Some((a, false)), Some((b, false))) => out.push(format!("{a} to {b}")),
        (least, most) => {
            out.extend(least.map(|(limit, over)| {
                if over {
                    format!("more than {limit}")
                } else {
                    format!("{limit} or more")
                }
            }));
            out.extend(most.map(|(limit, under)| {
                if under {
                    format!("less than {limit}")
                } else {
                    format!("at most {limit}")
                }
            }));
        }
    }
    for (least, most, one, several) in [
        ("minLength", "maxLength", "character", "characters"),
        ("minItems", "maxItems", "item", "items"),
    ] {
        let unit = |n: &str| if n == "1" { one } else { several };
        let least = number(least).filter(|n| *n != "0");
        out.extend(match (least, number(most)) {
            (Some(a), Some(b)) if a == b => Some(format!("{a} {}", unit(a))),
            (Some(a), Some(b)) => Some(format!("{a} to {b} {several}")),
            (Some(a), None) => Some(format!("at least {a} {}", unit(a))),
            (None, Some(b)) => Some(format!("at most {b} {}", unit(b))),
            (None, None) => None,
        });
    }
    if let Some(pattern) = schema.str("pattern") {
        out.push(format!("matches {pattern}"));
    }
    out
}
