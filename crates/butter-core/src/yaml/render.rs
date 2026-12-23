//! Writing [`Value`]s as YAML text, in the style collection files use: two
//! spaces of indentation, lists indented under their key, values plain unless
//! they'd read back differently, and text over several lines as a literal
//! block.

use std::fmt::Write as _;

use super::Value;

/// An entry, `key: value`, with its key at column `indent`. Ends with a
/// line break.
pub(super) fn entry(key: &str, value: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    let key = render_key(key);
    match value {
        Value::Map(entries) if entries.is_empty() => format!("{pad}{key}: {{}}\n"),
        Value::Seq(items) if items.is_empty() => format!("{pad}{key}: []\n"),
        Value::Map(entries) => {
            let mut out = format!("{pad}{key}:\n");
            for (k, v) in entries {
                out.push_str(&entry(k, v, indent + 2));
            }
            out
        }
        Value::Seq(items) => {
            let mut out = format!("{pad}{key}:\n");
            for v in items {
                out.push_str(&item(v, indent + 2));
            }
            out
        }
        scalar => format!("{pad}{key}: {}\n", self::scalar(scalar, indent + 2)),
    }
}

/// A sequence item, `- value`, with its `-` at column `indent`. Ends with a
/// line break.
pub(super) fn item(value: &Value, indent: usize) -> String {
    let pad = " ".repeat(indent);
    match value {
        Value::Map(entries) if !entries.is_empty() => {
            let mut out = String::new();
            for (n, (k, v)) in entries.iter().enumerate() {
                let e = entry(k, v, indent + 2);
                if n == 0 {
                    out.push_str(&pad);
                    out.push_str("- ");
                    out.push_str(&e[indent + 2..]);
                } else {
                    out.push_str(&e);
                }
            }
            out
        }
        Value::Seq(items) if !items.is_empty() => {
            let mut out = String::new();
            for (n, v) in items.iter().enumerate() {
                let i = item(v, indent + 2);
                if n == 0 {
                    out.push_str(&pad);
                    out.push_str("- ");
                    out.push_str(&i[indent + 2..]);
                } else {
                    out.push_str(&i);
                }
            }
            out
        }
        Value::Map(_) => format!("{pad}- {{}}\n"),
        Value::Seq(_) => format!("{pad}- []\n"),
        scalar => format!("{pad}- {}\n", self::scalar(scalar, indent + 2)),
    }
}

/// A whole document holding `value`. `spaced` keys of a top-level mapping
/// get a blank line before them, except the first.
pub(super) fn document(value: &Value, spaced: &[&str]) -> String {
    match value {
        Value::Map(entries) if !entries.is_empty() => {
            let mut out = String::new();
            for (n, (k, v)) in entries.iter().enumerate() {
                if n > 0 && spaced.contains(&k.as_str()) {
                    out.push('\n');
                }
                out.push_str(&entry(k, v, 0));
            }
            out
        }
        Value::Seq(items) if !items.is_empty() => items.iter().map(|v| item(v, 0)).collect(),
        Value::Map(_) => "{}\n".to_owned(),
        Value::Seq(_) => "[]\n".to_owned(),
        scalar => format!("{}\n", self::scalar(scalar, 2)),
    }
}

/// A scalar as it goes after `key: ` or `- `. Text over several lines is a
/// literal block whose lines are indented by `content_indent`; there's no
/// line break after its last line.
pub(super) fn scalar(value: &Value, content_indent: usize) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Str(s) => {
            if plain_ok(s, false) {
                s.clone()
            } else if let Some(block) = literal(s, content_indent) {
                block
            } else {
                double(s)
            }
        }
        Value::Seq(_) | Value::Map(_) => flow(value),
    }
}

/// A value in flow style, on one line: `[a, b]` or `{key: value}`.
pub(super) fn flow(value: &Value) -> String {
    match value {
        Value::Seq(items) => {
            let inner: Vec<String> = items.iter().map(flow).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Map(entries) => {
            if entries.is_empty() {
                return "{}".to_owned();
            }
            let inner: Vec<String> = entries
                .iter()
                .map(|(k, v)| {
                    let k = if plain_ok(k, true) {
                        k.clone()
                    } else {
                        double(k)
                    };
                    format!("{k}: {}", flow(v))
                })
                .collect();
            format!("{{ {} }}", inner.join(", "))
        }
        Value::Str(s) if plain_ok(s, true) => s.clone(),
        Value::Str(s) => double(s),
        other => scalar(other, 0),
    }
}

fn render_key(key: &str) -> String {
    if plain_ok(key, false) {
        key.to_owned()
    } else {
        double(key)
    }
}

/// Whether `s` can be written without quotes and still read back as the
/// same string. Inside brackets, `,[]{}` also need quotes.
pub(super) fn plain_ok(s: &str, in_flow: bool) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    if s.starts_with([' ', '\t']) || s.ends_with([' ', '\t']) {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) {
        return false;
    }
    if s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{feff}' | '\u{2028}' | '\u{2029}'))
    {
        return false;
    }
    if s.contains(": ")
        || s.contains(":\t")
        || s.contains(" #")
        || s.contains("\t#")
        || s.ends_with(':')
    {
        return false;
    }
    if in_flow && s.contains([',', '[', ']', '{', '}']) {
        return false;
    }
    !resolves_as_other(s)
}

/// Whether a plain `s` would read as null, a boolean or a number.
fn resolves_as_other(s: &str) -> bool {
    if matches!(
        s,
        "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
    ) {
        return true;
    }
    let digits = |t: &str, radix: u32| !t.is_empty() && t.chars().all(|c| c.is_digit(radix));
    if let Some(hex) = s.strip_prefix("0x") {
        return digits(hex, 16);
    }
    if let Some(oct) = s.strip_prefix("0o") {
        return digits(oct, 8);
    }
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") || matches!(s, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    // [0-9]+(\.[0-9]*)?([eE][-+]?[0-9]+)? or \.[0-9]+(...)?
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(i) => (&unsigned[..i], Some(&unsigned[i + 1..])),
        None => (unsigned, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((int, frac)) => {
            (digits(int, 10) && (frac.is_empty() || digits(frac, 10)))
                || (int.is_empty() && digits(frac, 10))
        }
        None => digits(mantissa, 10),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e), 10));
    mantissa_ok && exponent_ok
}

/// `s` as a literal block, `|-` or `|` by whether it ends with a line break,
/// if a block can hold it exactly. Text ending with more than one break is
/// left to quotes: a block keeping them (`|+`) would also take any blank line
/// written after it.
fn literal(s: &str, content_indent: usize) -> Option<String> {
    if !s.contains('\n') {
        return None;
    }
    if s.chars()
        .any(|c| (c.is_control() && c != '\n' && c != '\t') || c == '\u{feff}')
    {
        return None;
    }
    let trailing = s.len() - s.trim_end_matches('\n').len();
    let core = &s[..s.len() - trailing];
    if core.is_empty() || trailing > 1 {
        return None;
    }
    let lines: Vec<&str> = core.split('\n').collect();
    // The first line with text sets the indentation, so it can't start with
    // a space; a last line of only spaces would be taken for a blank line.
    let first_text = lines.iter().find(|l| !l.is_empty())?;
    if first_text.starts_with([' ', '\t']) {
        return None;
    }
    if lines.last().is_some_and(|l| l.trim_matches(' ').is_empty()) {
        return None;
    }
    let header = if trailing == 0 { "|-" } else { "|" };
    let pad = " ".repeat(content_indent);
    let mut out = header.to_owned();
    for line in &lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(&pad);
            out.push_str(line);
        }
    }
    Some(out)
}

/// `s` in double quotes, with escapes.
pub(super) fn double(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            '\u{85}' => out.push_str("\\N"),
            '\u{a0}' => out.push_str("\\_"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            '\u{feff}' => out.push_str("\\uFEFF"),
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
