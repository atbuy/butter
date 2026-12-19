//! Motions and text objects, following Vim's own algorithms (`fwd_word`,
//! `end_word`, `current_word`, `current_block`, `current_quote`,
//! `current_par`, `findpar`) so the edge cases come out the same.

use crate::text::{
    char_at, class, column, dec, first_non_blank, inc, indent, is_blank, is_empty_line,
    is_last_line, line_count, line_end, line_of, line_start, next, prev, start_of_line,
};

/// How a motion's end counts for an operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Exclusive,
    Inclusive,
    Linewise,
}

/// `w` and `W`: the start of the `count`th next word. With `eol` (under an
/// operator) the last word stops at the end of its line. `false` when
/// already at the end of the text.
pub fn word_fwd(s: &str, mut at: usize, count: usize, big: bool, eol: bool) -> (usize, bool) {
    for left in (0..count).rev() {
        let last = left == 0;
        let sclass = class(s, at, big);
        let last_line = is_last_line(s, at);
        let i = inc(s, &mut at);
        if i == -1 || (i >= 1 && last_line) {
            return (at, false);
        }
        if i >= 1 && eol && last {
            return (at, true);
        }
        if sclass != 0 {
            while class(s, at, big) == sclass {
                let i = inc(s, &mut at);
                if i == -1 || (i >= 1 && eol && last) {
                    return (at, true);
                }
            }
        }
        while class(s, at, big) == 0 {
            if at == line_start(s, at) && is_empty_line(s, at) {
                break;
            }
            let i = inc(s, &mut at);
            if i == -1 || (i >= 1 && eol && last) {
                return (at, true);
            }
        }
    }
    (at, true)
}

/// `b` and `B`.
pub fn word_back(s: &str, mut at: usize, count: usize, big: bool) -> (usize, bool) {
    for _ in 0..count {
        if dec(s, &mut at) == -1 {
            return (at, false);
        }
        let mut finished = false;
        while class(s, at, big) == 0 {
            if at == line_start(s, at) && is_empty_line(s, at) {
                finished = true;
                break;
            }
            if dec(s, &mut at) == -1 {
                return (at, true);
            }
        }
        if finished {
            continue;
        }
        let c = class(s, at, big);
        while class(s, at, big) == c {
            if dec(s, &mut at) == -1 {
                return (at, true);
            }
        }
        inc(s, &mut at);
    }
    (at, true)
}

/// `e` and `E`. With `stop`, a cursor already at the end of a word stays
/// there (for `cw`); with `empty`, an empty line ends the search.
pub fn word_end(
    s: &str,
    mut at: usize,
    count: usize,
    big: bool,
    mut stop: bool,
    empty: bool,
) -> (usize, bool) {
    for _ in 0..count {
        let sclass = class(s, at, big);
        if inc(s, &mut at) == -1 {
            return (at, false);
        }
        let mut finished = false;
        if class(s, at, big) == sclass && sclass != 0 {
            if skip_forward(s, &mut at, sclass, big) {
                return (at, false);
            }
        } else if !stop || sclass == 0 {
            while class(s, at, big) == 0 {
                if at == line_start(s, at) && is_empty_line(s, at) && empty {
                    finished = true;
                    break;
                }
                if inc(s, &mut at) == -1 {
                    return (at, false);
                }
            }
            let here = class(s, at, big);
            if !finished && skip_forward(s, &mut at, here, big) {
                return (at, false);
            }
        }
        if !finished {
            dec(s, &mut at);
        }
        stop = false;
    }
    (at, true)
}

/// `ge` and `gE`.
pub fn word_end_back(s: &str, mut at: usize, count: usize, big: bool) -> (usize, bool) {
    for _ in 0..count {
        let sclass = class(s, at, big);
        if dec(s, &mut at) == -1 {
            return (at, false);
        }
        if sclass != 0 {
            while class(s, at, big) == sclass {
                if dec(s, &mut at) == -1 {
                    return (at, true);
                }
            }
        }
        while class(s, at, big) == 0 {
            if at == line_start(s, at) && is_empty_line(s, at) {
                break;
            }
            if dec(s, &mut at) == -1 {
                return (at, true);
            }
        }
    }
    (at, true)
}

/// Moves forward over characters of class `c`; true at the end of the text.
fn skip_forward(s: &str, at: &mut usize, c: u8, big: bool) -> bool {
    while class(s, *at, big) == c {
        if inc(s, at) == -1 {
            return true;
        }
    }
    false
}

/// `f`, `F`, `t` and `T` on the current line. `repeat` is for `;` and `,`,
/// which move past a character right in front of the cursor.
pub fn find_char(
    s: &str,
    at: usize,
    kind: char,
    ch: char,
    count: usize,
    repeat: bool,
) -> Option<usize> {
    let forward = kind == 'f' || kind == 't';
    let till = kind == 't' || kind == 'T';
    let start = line_start(s, at);
    let end = line_end(s, at);
    let mut pos = at;
    let mut stop = !(repeat && till && count == 1);
    for _ in 0..count {
        loop {
            if forward {
                pos = next(s, pos);
                if pos >= end {
                    return None;
                }
            } else {
                if pos <= start {
                    return None;
                }
                pos = prev(s, pos);
            }
            if char_at(s, pos) == Some(ch) && stop {
                break;
            }
            stop = true;
        }
    }
    if till {
        pos = if forward { prev(s, pos) } else { next(s, pos) };
    }
    Some(pos)
}

/// `%`: the bracket matching the first one at or after the cursor on its line.
pub fn match_bracket(s: &str, at: usize) -> Option<usize> {
    let end = line_end(s, at);
    let (from, c) = s[at..end]
        .char_indices()
        .find(|(_, c)| "()[]{}".contains(*c))
        .map(|(i, c)| (at + i, c))?;
    let (open, close, forward) = match c {
        '(' => ('(', ')', true),
        ')' => ('(', ')', false),
        '[' => ('[', ']', true),
        ']' => ('[', ']', false),
        '{' => ('{', '}', true),
        _ => ('{', '}', false),
    };
    if forward {
        find_unmatched(s, from, close, open, true)
    } else {
        find_unmatched(s, from, open, close, false)
    }
}

/// The first `target` that isn't matched by a `nested` on the way, moving
/// away from `from` (which is not looked at).
fn find_unmatched(
    s: &str,
    from: usize,
    target: char,
    nested: char,
    forward: bool,
) -> Option<usize> {
    let mut depth = 0usize;
    if forward {
        for (i, c) in s[from..].char_indices().skip(1) {
            if c == nested {
                depth += 1;
            } else if c == target {
                if depth == 0 {
                    return Some(from + i);
                }
                depth -= 1;
            }
        }
    } else {
        for (i, c) in s[..from].char_indices().rev() {
            if c == nested {
                depth += 1;
            } else if c == target {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
        }
    }
    None
}

/// `}` and `{`: the next empty line. Past the last paragraph, the end of
/// the text (inclusive) or its start. `None` when there aren't `count`.
pub fn paragraph(s: &str, at: usize, count: usize, forward: bool) -> Option<(usize, bool)> {
    let lines = line_count(s);
    let mut curr = line_of(s, at);
    for left in (0..count).rev() {
        let mut did_skip = false;
        let mut first = true;
        loop {
            let start = start_of_line(s, curr);
            if !is_empty_line(s, start) {
                did_skip = true;
            }
            if !first && did_skip && is_empty_line(s, start) {
                break;
            }
            let next_line = if forward {
                curr.checked_add(1)
            } else {
                curr.checked_sub(1)
            };
            if let Some(l) = next_line.filter(|&l| l < lines) {
                curr = l;
            } else {
                if left > 0 {
                    return None;
                }
                break;
            }
            first = false;
        }
    }
    let start = start_of_line(s, curr);
    if forward && curr == lines - 1 && line_end(s, start) > start {
        return Some((prev(s, line_end(s, start)), true));
    }
    Some((start, false))
}

/// Vim's `incl()`: forward one character, over the end of a line.
pub fn incl(s: &str, at: &mut usize) -> i8 {
    let mut r = inc(s, at);
    if r >= 1 && *at != line_start(s, *at) {
        r = inc(s, at);
    }
    r
}

/// Vim's `decl()`: back one character, over the end of a line.
pub fn decl(s: &str, at: &mut usize) -> i8 {
    let mut r = dec(s, at);
    if r == 1 && *at != line_start(s, *at) {
        r = dec(s, at);
    }
    r
}

/// One character left on the same line.
fn one_left(s: &str, at: &mut usize) -> bool {
    if *at == line_start(s, *at) {
        return false;
    }
    *at = prev(s, *at);
    true
}

/// Whether `at` (and `extra` characters after it) is in the indent.
pub fn in_indent(s: &str, at: usize, extra: usize) -> bool {
    indent(s, at).chars().count() >= column(s, at) + extra
}

/// Back to the start of the run of characters of the same class.
fn back_in_line(s: &str, at: &mut usize, big: bool) {
    let sclass = class(s, *at, big);
    loop {
        if *at == line_start(s, *at) {
            break;
        }
        dec(s, at);
        if class(s, *at, big) != sclass {
            inc(s, at);
            break;
        }
    }
}

/// A text object: from `start` to `end`, which is included when
/// `inclusive`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

/// `iw`, `aw`, `iW`, `aW`.
pub fn word_object(s: &str, at: usize, count: usize, around: bool, big: bool) -> Option<Object> {
    let mut cur = at;
    back_in_line(s, &mut cur, big);
    let start_pos = cur;
    let mut include_white = false;
    let mut inclusive = true;
    if (class(s, cur, big) == 0) == around {
        let (p, ok) = word_end(s, cur, 1, big, true, true);
        if !ok {
            return None;
        }
        cur = p;
    } else {
        cur = word_fwd(s, cur, 1, big, true).0;
        if cur == line_start(s, cur) {
            decl(s, &mut cur);
        } else {
            one_left(s, &mut cur);
        }
        include_white = around;
    }
    for left in (1..count).rev() {
        inclusive = true;
        if incl(s, &mut cur) == -1 {
            return None;
        }
        if around == (class(s, cur, big) != 0) {
            let (p, ok) = word_fwd(s, cur, 1, big, true);
            cur = p;
            if !ok && left > 1 {
                return None;
            }
            if !one_left(s, &mut cur) {
                inclusive = false;
            }
        } else {
            let (p, ok) = word_end(s, cur, 1, big, true, true);
            if !ok {
                return None;
            }
            cur = p;
        }
    }
    let mut start = start_pos;
    if include_white && (class(s, cur, big) != 0 || (cur == line_start(s, cur) && !inclusive)) {
        let mut p = start_pos;
        if one_left(s, &mut p) {
            back_in_line(s, &mut p, big);
            if class(s, p, big) == 0 && p != line_start(s, p) {
                start = p;
            }
        }
    }
    Some(Object {
        start,
        end: cur,
        kind: if inclusive {
            Kind::Inclusive
        } else {
            Kind::Exclusive
        },
    })
}

/// `i(`, `a(`, `i{`, `a[` and the like. Inside a pair, or failing that the
/// next pair after the cursor.
pub fn pair_object(
    s: &str,
    at: usize,
    open: char,
    close: char,
    around: bool,
    count: usize,
) -> Option<Object> {
    let mut cur = at;
    if open == '{' {
        while in_indent(s, cur, 1) {
            if inc(s, &mut cur) != 0 {
                break;
            }
        }
    }
    if char_at(s, cur) == Some(open) {
        cur = next(s, cur);
    }
    let mut start = None;
    if find_unmatched(s, cur, open, close, false).is_some() {
        for _ in 0..count {
            match find_unmatched(s, cur, open, close, false) {
                Some(p) => {
                    cur = p;
                    start = Some(p);
                }
                None => break,
            }
        }
    } else {
        for _ in 0..count {
            match s[cur..]
                .find(open)
                .map(|i| cur + i)
                .filter(|&p| p > cur || char_at(s, p) == Some(open))
            {
                Some(p) => {
                    start = Some(p);
                    cur = next(s, p);
                }
                None => break,
            }
        }
    }
    let start = start?;
    let end = find_unmatched(s, start, close, open, true)?;
    if around {
        return Some(Object {
            start,
            end,
            kind: Kind::Inclusive,
        });
    }
    let mut first = start;
    incl(s, &mut first);
    let mut last = end;
    let mut sol = last == line_start(s, last);
    decl(s, &mut last);
    while in_indent(s, last, 1) {
        sol = true;
        if decl(s, &mut last) != 0 {
            break;
        }
    }
    if sol {
        incl(s, &mut last);
        Some(Object {
            start: first,
            end: last,
            kind: Kind::Exclusive,
        })
    } else if first <= last {
        Some(Object {
            start: first,
            end: last,
            kind: Kind::Inclusive,
        })
    } else {
        Some(Object {
            start: first,
            end: first,
            kind: Kind::Exclusive,
        })
    }
}

/// `i"`, `a'`, `` i` `` and the like, on the cursor's line.
pub fn quote_object(s: &str, at: usize, quote: char, around: bool) -> Option<Object> {
    let ls = line_start(s, at);
    let line = &s[ls..line_end(s, at)];
    let col = at - ls;
    let (open, close) = if line[col..].starts_with(quote) {
        // On a quote: count from the start of the line to know which.
        let mut from = 0;
        loop {
            let open = next_quote(line, from, quote, false)?;
            if open > col {
                return None;
            }
            let close = next_quote(line, open + quote.len_utf8(), quote, true)?;
            if open <= col && col <= close {
                break (open, close);
            }
            from = close + quote.len_utf8();
        }
    } else {
        let open = match prev_quote(line, col, quote) {
            Some(open) => open,
            None => next_quote(line, col, quote, false)?,
        };
        let close = next_quote(line, open + quote.len_utf8(), quote, true)?;
        (open, close)
    };
    if !around {
        return Some(Object {
            start: ls + open + quote.len_utf8(),
            end: ls + close,
            kind: Kind::Exclusive,
        });
    }
    let bytes = line.as_bytes();
    let mut start = open;
    let mut end = close + quote.len_utf8();
    if bytes.get(end).is_some_and(|&b| b == b' ' || b == b'\t') {
        while bytes.get(end).is_some_and(|&b| b == b' ' || b == b'\t') {
            end += 1;
        }
    } else {
        while start > 0 && (bytes[start - 1] == b' ' || bytes[start - 1] == b'\t') {
            start -= 1;
        }
    }
    Some(Object {
        start: ls + start,
        end: ls + end,
        kind: Kind::Exclusive,
    })
}

/// The next `quote` from byte `from` of `line`; with `escapes`, one after a
/// backslash doesn't count.
fn next_quote(line: &str, from: usize, quote: char, escapes: bool) -> Option<usize> {
    let mut chars = line.get(from..)?.char_indices();
    while let Some((i, c)) = chars.next() {
        if escapes && c == '\\' {
            chars.next();
            continue;
        }
        if c == quote {
            return Some(from + i);
        }
    }
    None
}

/// The last `quote` before byte `col`, not counting escaped ones.
fn prev_quote(line: &str, col: usize, quote: char) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = col;
    while i > 0 {
        i = line[..i].char_indices().next_back().map_or(0, |(p, _)| p);
        let mut slashes = 0;
        while i > slashes && bytes[i - slashes - 1] == b'\\' {
            slashes += 1;
        }
        if slashes % 2 == 1 {
            i -= slashes;
        } else if line[i..].starts_with(quote) {
            return Some(i);
        }
    }
    None
}

/// Whether a line is empty or only blanks, for `ip` and `ap`.
fn white_line(s: &str, line: usize) -> bool {
    let start = start_of_line(s, line);
    s[start..line_end(s, start)].chars().all(is_blank)
}

/// `ip` and `ap`: the first and last line.
pub fn paragraph_object(s: &str, at: usize, count: usize, around: bool) -> Option<(usize, usize)> {
    let lines = line_count(s);
    let mut start = line_of(s, at);
    let white_in_front = white_line(s, start);
    while start > 0 {
        if white_in_front {
            if !white_line(s, start - 1) {
                break;
            }
        } else if white_line(s, start - 1) {
            break;
        }
        start -= 1;
    }
    // Past any blank lines; before `start` when it isn't blank.
    let mut end = start;
    while end < lines && white_line(s, end) {
        end += 1;
    }
    let signed = |n: usize| isize::try_from(n).unwrap_or(isize::MAX);
    let mut end = signed(end) - 1;
    let last = signed(lines) - 1;
    let white = |line: isize| white_line(s, usize::try_from(line).unwrap_or(0));
    let mut left = count;
    if !around && white_in_front {
        left -= 1;
    }
    while left > 0 {
        left -= 1;
        if end == last {
            return None;
        }
        let do_white = !around && white(end + 1);
        if around || !do_white {
            end += 1;
            while end < last && !white(end + 1) {
                end += 1;
            }
        }
        if left == 0 && white_in_front && around {
            break;
        }
        if around || do_white {
            while end < last && white(end + 1) {
                end += 1;
            }
        }
    }
    let end = usize::try_from(end).unwrap_or(0).max(start);
    if !white_in_front && !white_line(s, end) && around {
        while start > 0 && white_line(s, start - 1) {
            start -= 1;
        }
    }
    Some((start, end))
}

/// `it` and `at`: the innermost tag pair around the cursor, `count` levels
/// out.
pub fn tag_object(s: &str, at: usize, around: bool, count: usize) -> Option<Object> {
    // (start of open tag, end of open tag, start of close tag, end of close tag)
    let mut pairs: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut stack: Vec<(String, usize, usize)> = Vec::new();
    let mut i = 0;
    while let Some(lt) = s[i..].find('<').map(|p| i + p) {
        let Some(gt) = s[lt..].find('>').map(|p| lt + p) else {
            break;
        };
        let inner = &s[lt + 1..gt];
        i = gt + 1;
        if inner.starts_with(['!', '?']) || inner.ends_with('/') {
            continue;
        }
        if let Some(name) = inner.strip_prefix('/') {
            let name = name.trim();
            if let Some(pos) = stack.iter().rposition(|(n, _, _)| n == name) {
                let (_, open_start, open_end) = stack[pos].clone();
                stack.truncate(pos);
                pairs.push((open_start, open_end, lt, gt + 1));
            }
        } else {
            let name: String = inner.chars().take_while(|c| !c.is_whitespace()).collect();
            if !name.is_empty() {
                stack.push((name, lt, gt + 1));
            }
        }
    }
    let mut around_cursor: Vec<_> = pairs
        .into_iter()
        .filter(|p| p.0 <= at && at < p.3)
        .collect();
    around_cursor.sort_by_key(|p| std::cmp::Reverse(p.0));
    let (open_start, open_end, close_start, close_end) =
        *around_cursor.get(count.saturating_sub(1))?;
    Some(if around {
        Object {
            start: open_start,
            end: close_end,
            kind: Kind::Exclusive,
        }
    } else {
        Object {
            start: open_end,
            end: close_start,
            kind: Kind::Exclusive,
        }
    })
}

/// The first non-blank of the line `delta` lines away, for `+`, `-` and
/// `_`; `None` past the first or last line.
pub fn line_first_non_blank(s: &str, at: usize, delta: isize) -> Option<usize> {
    let line = line_of(s, at).checked_add_signed(delta)?;
    if line >= line_count(s) {
        return None;
    }
    Some(first_non_blank(s, start_of_line(s, line)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_stop_where_vim_stops() {
        let s = "foo.bar  baz\n\n  qux";
        assert_eq!(word_fwd(s, 0, 1, false, false).0, 3);
        assert_eq!(word_fwd(s, 0, 1, true, false).0, 9);
        assert_eq!(word_fwd(s, 9, 1, false, false).0, 13);
        assert_eq!(word_fwd(s, 9, 1, false, true).0, 12);
        assert_eq!(word_end(s, 0, 1, false, false, false).0, 2);
        assert_eq!(word_back(s, 16, 1, false).0, 13);
        assert_eq!(word_end_back(s, 9, 1, false).0, 6);
    }

    #[test]
    fn objects() {
        let s = "call(a, (b), c)";
        let o = pair_object(s, 9, '(', ')', false, 1).unwrap();
        assert_eq!((o.start, o.end, o.kind), (9, 9, Kind::Inclusive));
        let o = pair_object(s, 9, '(', ')', false, 2).unwrap();
        assert_eq!(&s[o.start..=o.end], "a, (b), c");
        let s = r#"x = "a \" b" + 'c'"#;
        let o = quote_object(s, 6, '"', false).unwrap();
        assert_eq!(&s[o.start..o.end], r#"a \" b"#);
        let o = word_object("one two three", 5, 1, true, false).unwrap();
        assert_eq!(&"one two three"[o.start..=o.end], "two ");
    }
}
