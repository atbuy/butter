//! A file's changes, read from `git diff`: hunks of lines, the words that
//! changed within a changed line, and single hunks as patches, to stage,
//! unstage or discard one hunk at a time.

use std::fmt::Write as _;
use std::ops::Range;

use crate::compare::{Step, hash_of, steps};

/// What a line of a diff is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// The same on both sides, shown around the changes.
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub text: String,
    /// Its number in the old file and in the new one.
    pub old: Option<u32>,
    pub new: Option<u32>,
    /// The parts that changed, as byte ranges of `text`, when the line is a
    /// changed version of a line on the other side; empty otherwise.
    pub changed: Vec<Range<usize>>,
}

/// A run of changes with the lines around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// The `@@ -1,4 +1,5 @@` line.
    pub header: String,
    pub lines: Vec<DiffLine>,
    /// The hunk as `git diff` wrote it, for a patch of this hunk alone.
    raw: Vec<String>,
}

/// The changes to one file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileDiff {
    /// The lines before the first hunk: `diff --git`, `index`, `---`, `+++`.
    header: Vec<String>,
    pub hunks: Vec<Hunk>,
    /// Git found the file binary and showed no lines.
    pub binary: bool,
}

impl FileDiff {
    /// Reads the output of `git diff` for one file.
    pub fn parse(text: &str) -> Self {
        let mut diff = FileDiff::default();
        let (mut old, mut new) = (0u32, 0u32);
        for line in text.lines() {
            if line.starts_with("@@") {
                (old, new) = hunk_starts(line);
                diff.hunks.push(Hunk {
                    header: line.to_owned(),
                    lines: Vec::new(),
                    raw: Vec::new(),
                });
                continue;
            }
            let Some(hunk) = diff.hunks.last_mut() else {
                if line.starts_with("Binary files ") || line == "GIT binary patch" {
                    diff.binary = true;
                }
                diff.header.push(line.to_owned());
                continue;
            };
            hunk.raw.push(line.to_owned());
            let (kind, text) = match line.as_bytes().first() {
                Some(b'+') => (LineKind::Added, &line[1..]),
                Some(b'-') => (LineKind::Removed, &line[1..]),
                Some(b' ') => (LineKind::Context, &line[1..]),
                // An empty context line some tools write without its space.
                None => (LineKind::Context, ""),
                // "\ No newline at end of file", which isn't a line.
                Some(_) => continue,
            };
            let (o, n) = match kind {
                LineKind::Context => {
                    old += 1;
                    new += 1;
                    (Some(old - 1), Some(new - 1))
                }
                LineKind::Removed => {
                    old += 1;
                    (Some(old - 1), None)
                }
                LineKind::Added => {
                    new += 1;
                    (None, Some(new - 1))
                }
            };
            hunk.lines.push(DiffLine {
                kind,
                text: text.to_owned(),
                old: o,
                new: n,
                changed: Vec::new(),
            });
        }
        for hunk in &mut diff.hunks {
            mark_changed_words(&mut hunk.lines);
        }
        diff
    }

    /// What makes `after` out of `before`, with three lines around it.
    pub fn between(before: &str, after: &str) -> Self {
        const AROUND: usize = 3;
        let (old, new): (Vec<&str>, Vec<&str>) =
            (before.lines().collect(), after.lines().collect());
        let hashes = |lines: &[&str]| lines.iter().map(hash_of).collect::<Vec<_>>();
        // Each line with how many came before it on both sides.
        let mut lines: Vec<(char, &str, usize, usize)> = Vec::new();
        for step in steps(&hashes(&old), &hashes(&new)) {
            match step {
                Step::Same(l, r) => lines.push((' ', old[l], l, r)),
                Step::Changed(l, r) => {
                    lines.extend(l.clone().map(|n| ('-', old[n], n, r.start)));
                    lines.extend(r.map(|n| ('+', new[n], l.end, n)));
                }
            }
        }
        let near = |at: usize| {
            let end = (at + AROUND + 1).min(lines.len());
            lines[at.saturating_sub(AROUND)..end]
                .iter()
                .any(|line| line.0 != ' ')
        };
        let mut text = String::new();
        let mut inside = false;
        for (at, (sign, line, l, r)) in lines.iter().enumerate() {
            let shown = near(at);
            if shown && !inside {
                let _ = writeln!(text, "@@ -{} +{} @@", l + 1, r + 1);
            }
            inside = shown;
            if shown {
                let _ = writeln!(text, "{sign}{line}");
            }
        }
        Self::parse(&text)
    }

    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty() && !self.binary
    }

    /// A patch holding only hunk `ix`, for `git apply`.
    pub fn patch(&self, ix: usize) -> Option<String> {
        let hunk = self.hunks.get(ix)?;
        let mut patch = String::new();
        for line in self
            .header
            .iter()
            .chain(std::iter::once(&hunk.header))
            .chain(&hunk.raw)
        {
            patch.push_str(line);
            patch.push('\n');
        }
        Some(patch)
    }
}

/// The first old and new line numbers of `@@ -a,b +c,d @@`.
fn hunk_starts(header: &str) -> (u32, u32) {
    let mut parts = header.split(' ').skip(1);
    let start = |part: Option<&str>| {
        part.and_then(|p| p.get(1..))
            .and_then(|p| p.split(',').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    (start(parts.next()), start(parts.next()))
}

/// Pairs each run of removed lines with the added lines right after it, and
/// marks the words that differ between the lines of each pair.
fn mark_changed_words(lines: &mut [DiffLine]) {
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != LineKind::Removed {
            i += 1;
            continue;
        }
        let removed = i;
        while i < lines.len() && lines[i].kind == LineKind::Removed {
            i += 1;
        }
        let added = i;
        while i < lines.len() && lines[i].kind == LineKind::Added {
            i += 1;
        }
        let pairs = (added - removed).min(i - added);
        for k in 0..pairs {
            let (old, new) = word_changes(&lines[removed + k].text, &lines[added + k].text);
            lines[removed + k].changed = old;
            lines[added + k].changed = new;
        }
    }
}

/// Tokens longer than this many per line aren't compared word by word.
const MOST_TOKENS: usize = 400;

/// The parts of `old` and `new` that differ, as byte ranges, found by
/// comparing their words. Lines with little in common are left unmarked:
/// marking nearly everything says less than marking nothing.
pub fn word_changes(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let a = tokens(old);
    let b = tokens(new);
    if a.len() > MOST_TOKENS || b.len() > MOST_TOKENS {
        return (Vec::new(), Vec::new());
    }
    let words = |t: &[Range<usize>], s: &str| -> Vec<String> {
        t.iter().map(|r| s[r.clone()].to_owned()).collect()
    };
    let (wa, wb) = (words(&a, old), words(&b, new));
    // Longest common subsequence of tokens.
    let mut table = vec![vec![0u16; wb.len() + 1]; wa.len() + 1];
    for i in (0..wa.len()).rev() {
        for j in (0..wb.len()).rev() {
            table[i][j] = if wa[i] == wb[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let (mut keep_a, mut keep_b) = (vec![false; wa.len()], vec![false; wb.len()]);
    let (mut i, mut j) = (0, 0);
    while i < wa.len() && j < wb.len() {
        if wa[i] == wb[j] {
            keep_a[i] = true;
            keep_b[j] = true;
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    let common: usize = a
        .iter()
        .zip(&keep_a)
        .filter(|(_, k)| **k)
        .map(|(r, _)| r.len())
        .sum();
    let longer = old.len().max(new.len()).max(1);
    if common * 3 < longer {
        return (Vec::new(), Vec::new());
    }
    (ranges(&a, &keep_a, old), ranges(&b, &keep_b, new))
}

/// The ranges of the tokens not kept, joined where only spaces part them.
fn ranges(tokens: &[Range<usize>], kept: &[bool], text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (range, kept) in tokens.iter().zip(kept) {
        if *kept {
            continue;
        }
        match out.last_mut() {
            Some(last) if text[last.end..range.start].trim().is_empty() => last.end = range.end,
            _ => out.push(range.clone()),
        }
    }
    // Spaces at either end of a change aren't worth marking.
    out.into_iter()
        .filter_map(|r| {
            let piece = &text[r.clone()];
            let start = r.start + (piece.len() - piece.trim_start().len());
            let end = r.end - (piece.len() - piece.trim_end().len());
            (end > start).then_some(start..end)
        })
        .collect()
}

/// Words, runs of spaces, and single other characters.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let class = |c: char| {
            if c.is_alphanumeric() || c == '_' {
                1
            } else if c.is_whitespace() {
                2
            } else {
                0
            }
        };
        let kind = class(c);
        let mut end = start + c.len_utf8();
        if kind != 0 {
            while let Some(&(i, next)) = chars.peek() {
                if class(next) != kind {
                    break;
                }
                end = i + next.len_utf8();
                chars.next();
            }
        }
        out.push(start..end);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "\
diff --git a/shop/list.butter b/shop/list.butter
index 1111111..2222222 100644
--- a/shop/list.butter
+++ b/shop/list.butter
@@ -1,4 +1,4 @@
 name = \"List\"
 method = \"GET\"
-url = \"{{baseUrl}}/orders?status=open\"
+url = \"{{baseUrl}}/orders?status=closed\"

@@ -9,2 +9,3 @@ vars = [
 ]
+docs = \"New\"
\\ No newline at end of file
";

    #[test]
    fn two_texts_are_compared_without_git() {
        let before: Vec<String> = (1..=20).map(|n| format!("line {n}")).collect();
        let mut after = before.clone();
        after[1] = "line two".to_owned();
        after.push("more".to_owned());
        let diff = FileDiff::between(&before.join("\n"), &after.join("\n"));
        assert_eq!(diff.hunks.len(), 2);
        let changed = |hunk: &Hunk| -> Vec<(LineKind, Option<u32>, Option<u32>)> {
            hunk.lines
                .iter()
                .filter(|l| l.kind != LineKind::Context)
                .map(|l| (l.kind, l.old, l.new))
                .collect()
        };
        assert_eq!(
            changed(&diff.hunks[0]),
            [
                (LineKind::Removed, Some(2), None),
                (LineKind::Added, None, Some(2))
            ]
        );
        assert_eq!(changed(&diff.hunks[1]), [(LineKind::Added, None, Some(21))]);
        assert_eq!(diff.hunks[1].lines.len(), 4);
        assert!(FileDiff::between("a\n", "a\n").is_empty());
        assert_eq!(FileDiff::between("", "a\nb\n").hunks[0].lines.len(), 2);
    }

    #[test]
    fn hunks_and_line_numbers_are_read() {
        let diff = FileDiff::parse(DIFF);
        assert_eq!(diff.hunks.len(), 2);
        let first = &diff.hunks[0];
        assert_eq!(first.header, "@@ -1,4 +1,4 @@");
        let kinds: Vec<_> = first.lines.iter().map(|l| (l.kind, l.old, l.new)).collect();
        assert_eq!(
            kinds,
            [
                (LineKind::Context, Some(1), Some(1)),
                (LineKind::Context, Some(2), Some(2)),
                (LineKind::Removed, Some(3), None),
                (LineKind::Added, None, Some(3)),
                (LineKind::Context, Some(4), Some(4)),
            ]
        );
        let second = &diff.hunks[1];
        assert_eq!(second.lines[1].new, Some(10));
        assert_eq!(second.lines.len(), 2, "the no-newline note isn't a line");
    }

    #[test]
    fn the_changed_words_of_a_changed_line_are_marked() {
        let diff = FileDiff::parse(DIFF);
        let removed = &diff.hunks[0].lines[2];
        let added = &diff.hunks[0].lines[3];
        let words = |l: &DiffLine| -> Vec<String> {
            l.changed
                .iter()
                .map(|r| l.text[r.clone()].to_owned())
                .collect()
        };
        assert_eq!(words(removed), ["open"]);
        assert_eq!(words(added), ["closed"]);
        // A line added on its own has nothing to compare with.
        assert_eq!(
            diff.hunks[1].lines[1].changed,
            [] as [std::ops::Range<usize>; 0]
        );
    }

    #[test]
    fn lines_with_little_in_common_are_not_marked() {
        let (a, b) = word_changes("completely different words", "nothing alike here at all");
        assert_eq!((a.len(), b.len()), (0, 0));
        let (a, b) = word_changes("a = 1", "a = 1 # one");
        assert_eq!(a, Vec::<Range<usize>>::new());
        assert_eq!(b.len(), 1);
        assert_eq!(b[0], 6..11);
    }

    #[test]
    fn a_hunk_becomes_a_patch_of_its_own() {
        let diff = FileDiff::parse(DIFF);
        let patch = diff.patch(1).unwrap();
        assert!(patch.starts_with("diff --git a/shop/list.butter b/shop/list.butter\n"));
        assert!(patch.contains("+++ b/shop/list.butter\n@@ -9,2 +9,3 @@ vars = [\n ]\n"));
        assert!(patch.ends_with("\\ No newline at end of file\n"));
        assert!(!patch.contains("status=closed"));
        assert_eq!(diff.patch(2), None);
    }
}
