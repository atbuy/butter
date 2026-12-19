//! Vim's search patterns, translated to Rust's regex syntax.
//!
//! Covers what is used day to day: the magic levels `\v`, `\m`, `\M`, `\V`;
//! groups `\(\)` and `\%(\)`; `\|`; the multis `*`, `\+`, `\?`, `\=`,
//! `\{n,m}` and the lazy `\{-n,m}`; word edges `\<` and `\>`; the classes
//! `\s \d \w \a \l \u \x \h` and their upper-case opposites; `\n` and `\t`;
//! `\zs` and `\ze`; `\c` and `\C`. Back references inside a pattern have no
//! counterpart in Rust's engine and are refused.

use std::fmt::Write as _;
use std::ops::Range;

use regex::{Captures, Regex, RegexBuilder};

/// The name of the group `\zs` and `\ze` turn into.
const MATCH: &str = "vimmatch";

#[derive(Debug, Clone)]
pub struct Pattern {
    regex: Regex,
    /// Whether `\zs` or `\ze` narrowed the match to a group.
    narrowed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Magic {
    Very,
    On,
    Off,
    VeryOff,
}

impl Pattern {
    /// Translates a Vim pattern. `ignore_case` is overridden by `\c` and
    /// `\C` in the pattern.
    ///
    /// # Errors
    ///
    /// A message in Vim's words when the pattern is malformed or uses
    /// something with no translation, such as a backreference.
    pub fn new(vim: &str, ignore_case: bool) -> Result<Pattern, String> {
        let (translated, case, narrowed) = translate(vim)?;
        let regex = RegexBuilder::new(&translated)
            .multi_line(true)
            .case_insensitive(case.unwrap_or(ignore_case))
            .build()
            .map_err(|err| format!("E486: Invalid pattern: {vim} ({})", first_line(&err)))?;
        Ok(Pattern { regex, narrowed })
    }

    /// Every match, in order, without overlaps.
    pub fn matches(&self, text: &str) -> Vec<Range<usize>> {
        self.regex
            .captures_iter(text)
            .map(|caps| self.span(&caps))
            .collect()
    }

    /// Every match with its groups, for substitution: the span replaced,
    /// then group 0 and the user's groups `\1`..`\9`.
    pub fn captures<'t>(&self, text: &'t str) -> Vec<(Range<usize>, Vec<Option<&'t str>>)> {
        let names: Vec<Option<&str>> = self.regex.capture_names().collect();
        self.regex
            .captures_iter(text)
            .map(|caps| {
                let span = self.span(&caps);
                let mut groups = vec![Some(&text[span.clone()])];
                for (ix, name) in names.iter().enumerate().skip(1) {
                    if *name != Some(MATCH) {
                        groups.push(caps.get(ix).map(|m| m.as_str()));
                    }
                }
                (span, groups)
            })
            .collect()
    }

    fn span(&self, caps: &Captures<'_>) -> Range<usize> {
        let whole = caps.get(0).map_or(0..0, |m| m.range());
        if self.narrowed {
            caps.name(MATCH).map_or(whole, |m| m.range())
        } else {
            whole
        }
    }
}

fn first_line(err: &regex::Error) -> String {
    err.to_string()
        .lines()
        .last()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The Rust pattern, the case set in the pattern, and whether `\zs`/`\ze`
/// were used.
#[allow(clippy::too_many_lines, reason = "one arm per pattern item")]
fn translate(vim: &str) -> Result<(String, Option<bool>, bool), String> {
    let chars: Vec<char> = vim.chars().collect();
    let mut out = String::new();
    let mut magic = Magic::On;
    let mut case = None;
    // Where the match group opens and closes, as offsets of `out`.
    let mut zs = None;
    let mut ze = None;
    // Whether a multi here would have nothing to repeat: then it is literal.
    let mut at_start = true;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        let escaped = c == '\\';
        let c = if escaped {
            let Some(&next) = chars.get(i) else {
                out.push_str("\\\\");
                break;
            };
            i += 1;
            next
        } else {
            c
        };
        // Whether the character has its special meaning here. In magic
        // mode `.*[~` are special as they are and the rest with a
        // backslash; in very magic all are special as they are; in
        // nomagic and very nomagic only with a backslash.
        let is_special = match magic {
            Magic::Very => !escaped && "()|+?={}<>.*[~".contains(c),
            Magic::On => {
                if ".*[~".contains(c) {
                    !escaped
                } else {
                    escaped
                }
            }
            Magic::Off | Magic::VeryOff => escaped,
        };
        let was_start = at_start;
        at_start = false;

        if escaped {
            match c {
                'v' => {
                    magic = Magic::Very;
                    at_start = was_start;
                    continue;
                }
                'm' => {
                    magic = Magic::On;
                    at_start = was_start;
                    continue;
                }
                'M' => {
                    magic = Magic::Off;
                    at_start = was_start;
                    continue;
                }
                'V' => {
                    magic = Magic::VeryOff;
                    at_start = was_start;
                    continue;
                }
                'c' => {
                    case = Some(true);
                    at_start = was_start;
                    continue;
                }
                'C' => {
                    case = Some(false);
                    at_start = was_start;
                    continue;
                }
                'z' => {
                    match chars.get(i) {
                        Some('s') => zs = Some(out.len()),
                        Some('e') => ze = Some(out.len()),
                        _ => return Err(format!("E68: Invalid character after \\z: {vim}")),
                    }
                    i += 1;
                    at_start = was_start;
                    continue;
                }
                'n' => {
                    out.push_str("\\n");
                    continue;
                }
                't' => {
                    out.push_str("\\t");
                    continue;
                }
                'e' => {
                    out.push_str("\\x1b");
                    continue;
                }
                's' | 'S' | 'd' | 'D' | 'w' | 'W' => {
                    out.push('\\');
                    out.push(c);
                    continue;
                }
                'a' => {
                    out.push_str("[A-Za-z]");
                    continue;
                }
                'A' => {
                    out.push_str("[^A-Za-z]");
                    continue;
                }
                'l' => {
                    out.push_str("[a-z]");
                    continue;
                }
                'L' => {
                    out.push_str("[^a-z]");
                    continue;
                }
                'u' => {
                    out.push_str("[A-Z]");
                    continue;
                }
                'U' => {
                    out.push_str("[^A-Z]");
                    continue;
                }
                'x' => {
                    out.push_str("[0-9A-Fa-f]");
                    continue;
                }
                'X' => {
                    out.push_str("[^0-9A-Fa-f]");
                    continue;
                }
                'h' => {
                    out.push_str("[A-Za-z_]");
                    continue;
                }
                'H' => {
                    out.push_str("[^A-Za-z_]");
                    continue;
                }
                'o' => {
                    out.push_str("[0-7]");
                    continue;
                }
                '1'..='9' => {
                    return Err(format!(
                        "E486: Back references aren't supported in patterns: {vim}"
                    ));
                }
                '%' if chars.get(i) == Some(&'(') => {
                    i += 1;
                    out.push_str("(?:");
                    at_start = true;
                    continue;
                }
                _ => {}
            }
        }

        if is_special && c == '(' {
            out.push('(');
            at_start = true;
        } else if is_special && c == ')' {
            out.push(')');
        } else if is_special && c == '|' {
            out.push('|');
            at_start = true;
        } else if is_special && "+?=".contains(c) && !was_start {
            out.push(if c == '=' { '?' } else { c });
        } else if is_special && c == '*' && !was_start {
            out.push('*');
        } else if is_special && c == '{' && !was_start {
            let (quantifier, used) = braces(&chars[i..], magic == Magic::Very)
                .ok_or_else(|| format!("E554: Syntax error in \\{{...}}: {vim}"))?;
            out.push_str(&quantifier);
            i += used;
        } else if is_special && (c == '<' || c == '>') {
            out.push_str(if c == '<' { "\\b{start}" } else { "\\b{end}" });
            at_start = true;
        } else if is_special && c == '.' {
            out.push('.');
        } else if is_special && c == '[' {
            match class(&chars[i..]) {
                Some((class, used)) => {
                    out.push_str(&class);
                    i += used;
                }
                None => out.push_str("\\["),
            }
        } else if c == '^' && !escaped && (was_start || magic == Magic::Very) {
            out.push('^');
            at_start = true;
        } else if c == '$'
            && !escaped
            && (magic == Magic::Very || i == chars.len() || next_ends_branch(&chars[i..], magic))
        {
            out.push('$');
        } else {
            out.push_str(&regex::escape(&c.to_string()));
        }
    }

    let narrowed = zs.is_some() || ze.is_some();
    if narrowed {
        let open = zs.unwrap_or(0);
        let close = ze.unwrap_or(out.len()).max(open);
        let mut wrapped = String::with_capacity(out.len() + 16);
        wrapped.push_str(&out[..open]);
        let _ = write!(wrapped, "(?P<{MATCH}>");
        wrapped.push_str(&out[open..close]);
        wrapped.push(')');
        wrapped.push_str(&out[close..]);
        out = wrapped;
    }
    Ok((out, case, narrowed))
}

/// Whether what follows a `$` starts a new branch or closes a group, so the
/// `$` is an end of line rather than a dollar sign.
fn next_ends_branch(rest: &[char], magic: Magic) -> bool {
    match magic {
        Magic::Very => matches!(rest.first(), Some('|' | ')')),
        _ => rest.first() == Some(&'\\') && matches!(rest.get(1), Some('|' | ')')),
    }
}

/// The quantifier after `{`: `n,m}` or `-n,m}`, with the closing `\}` or `}`.
fn braces(rest: &[char], very: bool) -> Option<(String, usize)> {
    let mut used = 0;
    let mut body = String::new();
    loop {
        let c = *rest.get(used)?;
        used += 1;
        if c == '}' {
            break;
        }
        if c == '\\' && rest.get(used) == Some(&'}') && !very {
            used += 1;
            break;
        }
        body.push(c);
    }
    let lazy = body.starts_with('-');
    let body = body.trim_start_matches('-');
    if !body.chars().all(|c| c.is_ascii_digit() || c == ',') {
        return None;
    }
    let quantifier = match body.split_once(',') {
        None if body.is_empty() => "*".to_owned(),
        None => format!("{{{body}}}"),
        Some(("", "")) => "*".to_owned(),
        Some(("", max)) => format!("{{0,{max}}}"),
        Some((min, max)) => format!("{{{min},{max}}}"),
    };
    Some((if lazy { quantifier + "?" } else { quantifier }, used))
}

/// A `[...]` class, made safe for Rust's syntax, which reads `[`, `&&`, `--`
/// and `~~` inside a class specially.
fn class(rest: &[char]) -> Option<(String, usize)> {
    let mut out = String::from("[");
    let mut used = 0;
    if rest.first() == Some(&'^') {
        out.push('^');
        used += 1;
    }
    // A `]` first is a literal.
    if rest.get(used) == Some(&']') {
        out.push_str("\\]");
        used += 1;
    }
    loop {
        let c = *rest.get(used)?;
        used += 1;
        match c {
            ']' => break,
            '\\' => {
                let next = *rest.get(used)?;
                used += 1;
                match next {
                    'n' => out.push_str("\\n"),
                    't' => out.push_str("\\t"),
                    'e' => out.push_str("\\x1b"),
                    '\\' | ']' | '^' | '-' => {
                        out.push('\\');
                        out.push(next);
                    }
                    other => {
                        out.push_str("\\\\");
                        out.push_str(&regex::escape(&other.to_string()));
                    }
                }
            }
            '[' | '&' | '~' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(']');
    Some((out, used))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(pattern: &str, text: &str) -> Vec<String> {
        let p = Pattern::new(pattern, false).unwrap();
        p.matches(text)
            .into_iter()
            .map(|r| text[r].to_owned())
            .collect()
    }

    #[test]
    fn magic_patterns() {
        assert_eq!(spans(r"fo\+", "f fo foo"), ["fo", "foo"]);
        assert_eq!(spans(r"a\(b\|c\)d", "abd acd aed"), ["abd", "acd"]);
        assert_eq!(spans(r"x\{2,3}", "x xx xxxx"), ["xx", "xxx"]);
        assert_eq!(spans(r"\<id\>", "id ids _id id"), ["id", "id"]);
        assert_eq!(spans(r"(a+)?", "(a+)? a"), ["(a+)?"]);
        assert_eq!(spans(r"^\s*\d\+$", "12\n  34\nx5"), ["12", "  34"]);
        assert_eq!(spans(r"a.\{-}b", "aXbYb"), ["aXb"]);
        assert_eq!(spans(r"[]x]", "a]x"), ["]", "x"]);
        assert_eq!(spans(r"*a", "*a"), ["*a"]);
    }

    #[test]
    fn very_magic_and_very_nomagic() {
        assert_eq!(spans(r"\v(ab|cd)+", "abcd ab x"), ["abcd", "ab"]);
        assert_eq!(spans(r"\v<\w+>", "one, two"), ["one", "two"]);
        assert_eq!(spans(r"\Va.b", "axb a.b"), ["a.b"]);
        assert_eq!(spans(r"\vx{2}", "xxx"), ["xx"]);
    }

    #[test]
    fn case_and_narrowing() {
        assert_eq!(spans(r"\cFOO", "foo Foo"), ["foo", "Foo"]);
        assert_eq!(spans(r"foo\zsbar", "foobar bar"), ["bar"]);
        assert_eq!(spans(r"a\zeb", "ab ac"), ["a"]);
        let p = Pattern::new(r"\(\w\+\)=\zs\(\d\+\)", false).unwrap();
        let caps = p.captures("id=42");
        assert_eq!(caps[0].0, 3..5);
        assert_eq!(caps[0].1, [Some("42"), Some("id"), Some("42")]);
    }

    #[test]
    fn errors_name_the_pattern() {
        assert!(
            Pattern::new(r"\(a\)\1", false)
                .unwrap_err()
                .contains("Back references")
        );
        assert!(
            Pattern::new(r"a\{x}", false)
                .unwrap_err()
                .starts_with("E554")
        );
    }
}
