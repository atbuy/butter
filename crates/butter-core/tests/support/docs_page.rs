//! Keeps the parts of the documentation that are written from Butter's code
//! the same as the code. Each crate's tests include this file.

use std::fmt::Write as _;
use std::path::Path;

/// What goes before and after the generated part of a page.
const START: &str =
    "<!-- Written from Butter's code. To update it: UPDATE_DOCS=1 cargo test docs -->";
const END: &str = "<!-- End of the part written from Butter's code -->";

/// Checks that the generated part of `docs/<page>` is `text`. With
/// `UPDATE_DOCS=1`, puts it there instead.
pub fn check(page: &str, text: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs")
        .join(page);
    // A checkout on Windows can have its line endings changed.
    let old = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()))
        .replace("\r\n", "\n");
    let (before, rest) = old
        .split_once(START)
        .unwrap_or_else(|| panic!("{page} has no line {START}"));
    let (_, after) = rest
        .split_once(END)
        .unwrap_or_else(|| panic!("{page} has no line {END}"));
    let new = format!("{before}{START}\n\n{}\n\n{END}{after}", text.trim());
    if new == old {
        return;
    }
    if std::env::var_os("UPDATE_DOCS").is_some_and(|v| v == "1") {
        std::fs::write(&path, new).unwrap();
        return;
    }
    let line = new
        .lines()
        .zip(old.lines())
        .take_while(|(new, old)| new == old)
        .count();
    panic!(
        "docs/{page} is out of date from line {}. Update it with: UPDATE_DOCS=1 cargo test docs",
        line + 1
    );
}

/// A Markdown table, its columns lined up as in the rest of the docs.
#[allow(dead_code, reason = "not every page has a table")]
pub fn table(head: &[&str], rows: &[Vec<String>]) -> String {
    let cells = |row: &[String]| -> Vec<String> {
        row.iter().map(|cell| cell.replace('|', "\\|")).collect()
    };
    let head = cells(&head.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>());
    let rows: Vec<Vec<String>> = rows.iter().map(|row| cells(row)).collect();
    let widths: Vec<usize> = (0..head.len())
        .map(|i| {
            rows.iter()
                .chain([&head])
                .map(|row| row[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    let line = |out: &mut String, row: &[String]| {
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(out, "| {cell:<width$} ");
        }
        out.push_str("|\n");
    };
    line(&mut out, &head);
    for width in &widths {
        let _ = write!(out, "|{}", "-".repeat(width + 2));
    }
    out.push_str("|\n");
    for row in &rows {
        line(&mut out, row);
    }
    out
}
