//! Pretty-printing JSON bodies as they are written in requests.
//!
//! Request bodies often aren't valid JSON until variables are filled in:
//! `{"id": {{userId}}}`. A JSON parser would refuse them, so this formatter
//! works on tokens instead: strings, punctuation, and everything else (numbers,
//! `true`, `{{userId}}`) as written. It reindents and spaces the text without
//! changing a single value.

use std::fmt;

/// Why a body couldn't be formatted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// A string is never closed.
    UnclosedString { line: usize },
    /// A `}` or `]` doesn't match what is open, or nothing is open.
    Unbalanced { line: usize },
    /// Something is still open at the end.
    Unclosed,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::UnclosedString { line } => {
                write!(f, "a string on line {line} is never closed")
            }
            FormatError::Unbalanced { line } => {
                write!(f, "line {line} closes a bracket that isn't open")
            }
            FormatError::Unclosed => f.write_str("a bracket is never closed"),
        }
    }
}

impl std::error::Error for FormatError {}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    Open(char),
    Close(char),
    Comma,
    Colon,
    /// A string with its quotes, or any other run of text.
    Atom(&'a str),
}

pub(crate) fn tokens(text: &str) -> Result<Vec<Token<'_>>, FormatError> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let line_at = |i: usize| text[..i].matches('\n').count() + 1;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                // A `{{variable}}` is a value, not an object.
                let end = text[i..].find("}}").map_or(text.len(), |e| i + e + 2);
                out.push(Token::Atom(&text[i..end]));
                i = end;
            }
            b'{' | b'[' => {
                out.push(Token::Open(char::from(bytes[i])));
                i += 1;
            }
            b'}' | b']' => {
                out.push(Token::Close(char::from(bytes[i])));
                i += 1;
            }
            b',' => {
                out.push(Token::Comma);
                i += 1;
            }
            b':' => {
                out.push(Token::Colon);
                i += 1;
            }
            b'"' => {
                let start = i;
                i += 1;
                loop {
                    match bytes.get(i) {
                        None | Some(b'\n') => {
                            return Err(FormatError::UnclosedString {
                                line: line_at(start),
                            });
                        }
                        Some(b'\\') => i += 2,
                        Some(b'"') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                out.push(Token::Atom(&text[start..i]));
            }
            _ => {
                let start = i;
                while i < bytes.len()
                    && !matches!(
                        bytes[i],
                        b' ' | b'\t'
                            | b'\r'
                            | b'\n'
                            | b'{'
                            | b'['
                            | b']'
                            | b'}'
                            | b','
                            | b':'
                            | b'"'
                    )
                {
                    i += 1;
                }
                out.push(Token::Atom(&text[start..i]));
            }
        }
    }
    Ok(out)
}

/// Checks that brackets pair up, reporting the line of the first that doesn't.
fn check_brackets(text: &str) -> Result<(), FormatError> {
    let mut open = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut line = 1;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\n' {
            line += 1;
        }
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' if chars.peek() == Some(&'{') => {
                // Skip a `{{variable}}`.
                let mut last = ' ';
                for v in chars.by_ref() {
                    if v == '}' && last == '}' {
                        break;
                    }
                    last = v;
                }
            }
            '{' | '[' => open.push(c),
            '}' | ']' => {
                let want = if c == '}' { '{' } else { '[' };
                if open.pop() != Some(want) {
                    return Err(FormatError::Unbalanced { line });
                }
            }
            _ => {}
        }
    }
    if open.is_empty() {
        Ok(())
    } else {
        Err(FormatError::Unclosed)
    }
}

/// `text` reindented with two spaces, one member per line, and a space after
/// each colon. Empty objects and arrays stay on one line.
///
/// # Errors
///
/// Returns an error when a string or bracket is never closed, or a bracket
/// closes something that isn't open. The text is not changed then.
pub fn format(text: &str) -> Result<String, FormatError> {
    let tokens = tokens(text)?;
    check_brackets(text)?;
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    let mut iter = tokens.iter().peekable();
    while let Some(token) = iter.next() {
        match token {
            Token::Open(c) => {
                out.push(*c);
                if matches!(iter.peek(), Some(Token::Close(_))) {
                    if let Some(Token::Close(close)) = iter.next() {
                        out.push(*close);
                    }
                } else {
                    depth += 1;
                    newline(&mut out, depth);
                }
            }
            Token::Close(c) => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(*c);
            }
            Token::Comma => {
                out.push(',');
                newline(&mut out, depth);
            }
            Token::Colon => out.push_str(": "),
            Token::Atom(a) => out.push_str(a),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reindents_without_touching_values() {
        let text = r#"{"name":"Ada, \"the\" first","tags":["a","b"],"n":1.5e3,"ok":true,"none":null,"empty":{},"list":[]}"#;
        assert_eq!(
            format(text).unwrap(),
            r#"{
  "name": "Ada, \"the\" first",
  "tags": [
    "a",
    "b"
  ],
  "n": 1.5e3,
  "ok": true,
  "none": null,
  "empty": {},
  "list": []
}"#
        );
    }

    #[test]
    fn variables_are_values() {
        assert_eq!(
            format(r#"{"id":{{userId}},"name":"{{name}}","items":[{{first}},{{ second }}]}"#)
                .unwrap(),
            "{\n  \"id\": {{userId}},\n  \"name\": \"{{name}}\",\n  \"items\": [\n    {{first}},\n    {{ second }}\n  ]\n}"
        );
    }

    #[test]
    fn formatting_twice_changes_nothing() {
        let once = format("[ {\"a\" : [1,2,{ }]} ,\n\n 3 ]").unwrap();
        assert_eq!(format(&once).unwrap(), once);
    }

    #[test]
    fn broken_text_is_reported_by_line() {
        assert_eq!(
            format("{\n  \"a\": \"open\n}"),
            Err(FormatError::UnclosedString { line: 2 })
        );
        assert_eq!(
            format("{\n  \"a\": 1\n]"),
            Err(FormatError::Unbalanced { line: 3 })
        );
        assert_eq!(format("{\"a\": [1"), Err(FormatError::Unclosed));
        assert_eq!(format("").unwrap(), "");
    }
}
