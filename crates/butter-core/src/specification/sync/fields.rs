//! The top-level fields of a JSON body, found and changed in its text, so
//! that everything around them stays as the user wrote it. Variables may
//! stand where JSON doesn't allow them: `{"id": {{orderId}}}`.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Field {
    pub name: String,
    /// Where its name starts, at the quote.
    start: usize,
    pub value: Range<usize>,
}

/// The fields of the object `text` is; `None` when it isn't one, or can't be
/// told apart, such as with comments in it.
pub(super) fn read(text: &str) -> Option<Vec<Field>> {
    let bytes = text.as_bytes();
    let space = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    };
    // Past the string that starts at `at`.
    let string = |at: usize| {
        let mut i = at + 1;
        loop {
            match bytes.get(i)? {
                b'\\' => i += 2,
                b'"' => return Some(i + 1),
                _ => i += 1,
            }
        }
    };
    let mut at = space(0);
    if bytes.get(at) != Some(&b'{') || bytes.get(at + 1) == Some(&b'{') {
        return None;
    }
    at = space(at + 1);
    let mut fields = Vec::new();
    if bytes.get(at) == Some(&b'}') {
        return (space(at + 1) == bytes.len()).then_some(fields);
    }
    loop {
        if bytes.get(at) != Some(&b'"') {
            return None;
        }
        let start = at;
        at = string(at)?;
        let name: String = serde_json::from_str(&text[start..at]).ok()?;
        at = space(at);
        if bytes.get(at) != Some(&b':') {
            return None;
        }
        at = space(at + 1);
        let from = at;
        let mut depth = 0_usize;
        loop {
            match bytes.get(at)? {
                b'"' => {
                    at = string(at)?;
                    continue;
                }
                b'/' => return None,
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth > 0 => depth -= 1,
                b',' | b'}' if depth == 0 => break,
                _ => {}
            }
            at += 1;
        }
        let to = from + text[from..at].trim_end().len();
        if from == to {
            return None;
        }
        fields.push(Field {
            name,
            start,
            value: from..to,
        });
        if bytes[at] == b'}' {
            return (space(at + 1) == bytes.len()).then_some(fields);
        }
        at = space(at + 1);
    }
}

/// `value` written one way, so that spacing doesn't count as a difference.
pub(super) fn tidy(value: &str) -> String {
    serde_json::from_str::<serde_json::Value>(value)
        .map_or_else(|_| value.trim().to_owned(), |value| value.to_string())
}

/// The value of a field, as written.
pub(super) fn raw<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let field = read(text)?.into_iter().find(|f| f.name == name)?;
    Some(&text[field.value])
}

/// `text` with the field set, or added after the others.
pub(super) fn set(text: &str, name: &str, value: &str) -> String {
    let Some(fields) = read(text) else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    if let Some(field) = fields.iter().find(|f| f.name == name) {
        out.replace_range(field.value.clone(), value);
        return out;
    }
    let field = format!("{}: {value}", serde_json::Value::from(name));
    match (fields.first(), fields.last()) {
        (Some(first), Some(last)) => {
            // As the first one is: on a line of its own, or not.
            let before = &text[..first.start];
            let space = &before[before.trim_end().len()..];
            let space = if space.is_empty() { " " } else { space };
            let space = if space.contains('\n') { space } else { " " };
            out.insert_str(last.value.end, &format!(",{space}{field}"));
            out
        }
        _ => format!("{{\n  {field}\n}}"),
    }
}

/// `text` without the field.
pub(super) fn remove(text: &str, name: &str) -> String {
    let Some(fields) = read(text) else {
        return text.to_owned();
    };
    let Some(at) = fields.iter().position(|f| f.name == name) else {
        return text.to_owned();
    };
    let mut out = text.to_owned();
    if let Some(next) = fields.get(at + 1) {
        out.replace_range(fields[at].start..next.start, "");
    } else if at > 0 {
        out.replace_range(fields[at - 1].value.end..fields[at].value.end, "");
    } else {
        return "{}".to_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = "{\n  \"id\": {{orderId}},\n  \"note\": \"a, \\\"b\\\" }\",\n  \"items\": [{\"sku\": 1}]\n}\n";

    #[test]
    fn fields_are_found_beside_variables() {
        let found: Vec<_> = read(BODY)
            .unwrap()
            .into_iter()
            .map(|f| (f.name, BODY[f.value].to_owned()))
            .collect();
        assert_eq!(
            found,
            [
                ("id".to_owned(), "{{orderId}}".to_owned()),
                ("note".to_owned(), r#""a, \"b\" }""#.to_owned()),
                ("items".to_owned(), r#"[{"sku": 1}]"#.to_owned()),
            ]
        );
        assert_eq!(read(" {} "), Some(Vec::new()));
        for not in [
            "",
            "[1]",
            "{{body}}",
            "{\"a\": 1, // b\n\"c\": 2}",
            "{\"a\": 1",
            "{\"a\"}",
            "{\"a\":}",
        ] {
            assert_eq!(read(not), None, "{not}");
        }
    }

    #[test]
    fn a_change_leaves_the_rest_as_written() {
        assert_eq!(set(BODY, "id", "7"), BODY.replace("{{orderId}}", "7"));
        assert_eq!(
            set(BODY, "currency", "\"EUR\""),
            BODY.replace("}]\n", "}],\n  \"currency\": \"EUR\"\n")
        );
        assert_eq!(set("{\"a\": 1}", "b", "2"), "{\"a\": 1, \"b\": 2}");
        assert_eq!(set("{}", "b", "2"), "{\n  \"b\": 2\n}");
        assert_eq!(
            remove(BODY, "id"),
            BODY.replace("\"id\": {{orderId}},\n  ", "")
        );
        assert_eq!(
            remove(BODY, "items"),
            BODY.replace(",\n  \"items\": [{\"sku\": 1}]", "")
        );
        assert_eq!(remove("{\"a\": 1}", "a"), "{}");
    }
}
