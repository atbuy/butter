//! The fields of a request's body, as a Markdown table in its docs.
//!
//! API descriptions say what each field of a JSON body is for, which no
//! collection file has a place for. Importing one writes them as a table;
//! exporting reads the table back.

use std::fmt::Write as _;

use crate::model::About;

const HEAD: &str = "| Field | Type | Description |";
const RULE: &str = "| --- | --- | --- |";

/// One field, by its place in the body: `items[].sku`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Field {
    pub path: String,
    pub about: About,
}

/// `docs` with the table of `fields` after it.
pub(crate) fn add(docs: &str, fields: &[Field]) -> String {
    if fields.is_empty() {
        return docs.to_owned();
    }
    let mut out = docs.trim_end().to_owned();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.extend([HEAD, "\n", RULE]);
    for field in fields {
        let (path, facts) = (cell(&field.path), field.about.facts());
        let description = cell(&field.about.description);
        let _ = write!(out, "\n| `{path}` | {facts} | {description} |");
    }
    out
}

/// Whether `docs` is `before` with only a table added.
pub(crate) fn only_adds(before: &str, docs: &str) -> bool {
    docs.trim()
        .strip_prefix(before.trim())
        .is_some_and(|rest| rest.starts_with("\n\n") && rest.trim_start().starts_with(HEAD))
}

/// Takes the table out of `docs`: what is left, and its fields. `None`
/// when there is none, or one that was changed into something else.
pub(crate) fn take(docs: &str) -> Option<(String, Vec<Field>)> {
    let lines: Vec<&str> = docs.lines().collect();
    let start = lines.iter().position(|l| l.trim() == HEAD)?;
    let end = lines[start..]
        .iter()
        .position(|l| !l.trim_start().starts_with('|'))
        .map_or(lines.len(), |n| start + n);
    let rows = lines.get(start + 2..end)?;
    let fields = rows
        .iter()
        .map(|row| {
            let [path, facts, description] = <[String; 3]>::try_from(cells(row)?).ok()?;
            let path = path.strip_prefix('`')?.strip_suffix('`')?.to_owned();
            let mut about = About::from_facts(&facts)?;
            about.description = description;
            Some(Field { path, about })
        })
        .collect::<Option<Vec<_>>>()?;
    let before = lines[..start].join("\n");
    let after = lines[end..].join("\n");
    let left = format!("{}\n\n{}", before.trim_end(), after.trim_start());
    (!fields.is_empty()).then(|| (left.trim().to_owned(), fields))
}

/// Text as it can stand in a table: on one line, `|` escaped.
fn cell(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.replace('|', "\\|")
}

fn cells(row: &str) -> Option<Vec<String>> {
    let row = row.trim().strip_prefix('|')?.strip_suffix('|')?;
    let mut out = vec![String::new()];
    let mut chars = row.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                out.last_mut()?.push('|');
            }
            '|' => out.push(String::new()),
            c => out.last_mut()?.push(c),
        }
    }
    Some(out.iter().map(|c| c.trim().to_owned()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_reads_back_and_leaves_the_rest() {
        let fields = [
            Field {
                path: "items[].sku".into(),
                about: About {
                    description: "One of `a|b`.".into(),
                    kind: "string".into(),
                    required: true,
                },
            },
            Field {
                path: "note".into(),
                about: About::default(),
            },
        ];
        let docs = add("Takes stock.\n", &fields);
        assert!(only_adds("Takes stock.\n", &docs));
        assert!(!only_adds("Takes", &docs));
        assert!(
            docs.contains("| `items[].sku` | string, required | One of `a\\|b`. |"),
            "{docs}"
        );
        let (left, back) = take(&format!("{docs}\n\nMore.\n")).unwrap();
        assert_eq!(left, "Takes stock.\n\nMore.");
        assert_eq!(back, fields);
        assert_eq!(take("No table"), None);
        let edited = docs.replace("string, required", "a word");
        assert_eq!(take(&edited), None);
    }
}
