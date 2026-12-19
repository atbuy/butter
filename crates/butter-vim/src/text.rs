//! Positions in the text: byte offsets, always on character boundaries.
//!
//! Each line ends at its `\n` or at the end of the text. That end is the
//! place Vim calls the NUL: insert mode can be there, normal mode can't
//! unless the line is empty.

/// Where the line holding `at` starts.
pub fn line_start(s: &str, at: usize) -> usize {
    s[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// Where the line holding `at` ends: its `\n`, or the end of the text.
pub fn line_end(s: &str, at: usize) -> usize {
    s[at..].find('\n').map_or(s.len(), |i| at + i)
}

/// The number of the line holding `at`, from 0.
#[allow(clippy::naive_bytecount, reason = "fast enough without a dependency")]
pub fn line_of(s: &str, at: usize) -> usize {
    s.as_bytes()[..at].iter().filter(|&&b| b == b'\n').count()
}

#[allow(clippy::naive_bytecount, reason = "fast enough without a dependency")]
pub fn line_count(s: &str) -> usize {
    s.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1
}

/// Where line `line` starts; past the last line, where the last one does.
pub fn start_of_line(s: &str, line: usize) -> usize {
    if line == 0 {
        return 0;
    }
    let mut seen = 0;
    let mut last = 0;
    for (i, b) in s.bytes().enumerate() {
        if b == b'\n' {
            seen += 1;
            last = i + 1;
            if seen == line {
                return last;
            }
        }
    }
    last
}

pub fn is_last_line(s: &str, at: usize) -> bool {
    line_end(s, at) == s.len()
}

/// The character at `at`; `None` at the end of a line or of the text.
pub fn char_at(s: &str, at: usize) -> Option<char> {
    s[at..].chars().next().filter(|&c| c != '\n')
}

/// The next character boundary.
pub fn next(s: &str, at: usize) -> usize {
    s[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

/// The previous character boundary.
pub fn prev(s: &str, at: usize) -> usize {
    s[..at]
        .chars()
        .next_back()
        .map_or(at, |c| at - c.len_utf8())
}

/// The column of `at` in characters.
pub fn column(s: &str, at: usize) -> usize {
    s[line_start(s, at)..at].chars().count()
}

/// The offset of column `col` on the line starting at `start`, at most its
/// end.
pub fn at_column(s: &str, start: usize, col: usize) -> usize {
    let end = line_end(s, start);
    s[start..end]
        .char_indices()
        .nth(col)
        .map_or(end, |(i, _)| start + i)
}

/// The last character of the line holding `at`, or its start when it is
/// empty: where normal mode puts the cursor at the end of a line.
pub fn last_char(s: &str, at: usize) -> usize {
    let start = line_start(s, at);
    let end = line_end(s, at);
    if end > start { prev(s, end) } else { start }
}

/// Keeps a normal-mode cursor off the end of its line.
pub fn clamp_normal(s: &str, at: usize) -> usize {
    let at = at.min(s.len());
    if at == line_end(s, at) {
        last_char(s, at)
    } else {
        at
    }
}

pub fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The first character of the line that isn't a space or a tab; on a blank
/// line, its last character.
pub fn first_non_blank(s: &str, at: usize) -> usize {
    let start = line_start(s, at);
    let end = line_end(s, at);
    match s[start..end].find(|c| !is_blank(c)) {
        Some(i) => start + i,
        None => last_char(s, start),
    }
}

/// The leading spaces and tabs of the line holding `at`.
pub fn indent(s: &str, at: usize) -> &str {
    let start = line_start(s, at);
    let end = line_end(s, at);
    let len = s[start..end].find(|c| !is_blank(c)).unwrap_or(end - start);
    &s[start..start + len]
}

/// Whether the line holding `at` has no characters.
pub fn is_empty_line(s: &str, at: usize) -> bool {
    line_start(s, at) == line_end(s, at)
}

/// Vim's character classes for word motions: blanks (and the end of a line)
/// are 0, punctuation 1, word characters 2. In a WORD every non-blank is 1.
pub fn class(s: &str, at: usize, big: bool) -> u8 {
    match char_at(s, at) {
        None => 0,
        Some(c) if c.is_whitespace() => 0,
        Some(_) if big => 1,
        Some(c) if is_word_char(c) => 2,
        Some(_) => 1,
    }
}

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Vim's `inc()`: one character forward. 0 within the line, 2 when landing
/// on the end of the line, 1 when moving onto the next line, -1 at the end
/// of the text.
pub fn inc(s: &str, at: &mut usize) -> i8 {
    if char_at(s, *at).is_some() {
        *at = next(s, *at);
        return if char_at(s, *at).is_some() { 0 } else { 2 };
    }
    if *at < s.len() {
        *at += 1;
        return 1;
    }
    -1
}

/// Vim's `dec()`: one character back. 0 within the line, 1 when moving onto
/// the end of the previous line, -1 at the start of the text.
pub fn dec(s: &str, at: &mut usize) -> i8 {
    if *at > line_start(s, *at) {
        *at = prev(s, *at);
        return 0;
    }
    if *at > 0 {
        *at -= 1;
        return 1;
    }
    -1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_columns() {
        let s = "ab\n\n  cé d";
        assert_eq!(line_count(s), 3);
        assert_eq!(start_of_line(s, 2), 4);
        assert_eq!(line_end(s, 4), s.len());
        assert_eq!(first_non_blank(s, 5), 6);
        assert_eq!(column(s, 9), 4);
        assert_eq!(at_column(s, 4, 3), 7);
        assert_eq!(clamp_normal(s, 2), 1);
        assert_eq!(clamp_normal(s, 3), 3);
        let mut at = 1;
        assert_eq!(inc(s, &mut at), 2);
        assert_eq!(inc(s, &mut at), 1);
        assert_eq!(dec(s, &mut at), 1);
        assert_eq!(at, 2);
    }
}
