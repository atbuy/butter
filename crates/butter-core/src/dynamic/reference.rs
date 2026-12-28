//! The table of dynamic values in `docs/variables.md`.

use super::ALL;
use crate::docs_page;

#[test]
fn docs_list_every_dynamic_value() {
    let rows: Vec<Vec<String>> = ALL
        .iter()
        .map(|d| vec![format!("`{{{{{}}}}}`", d.name), d.description.to_owned()])
        .collect();
    docs_page::check(
        "variables.md",
        &docs_page::table(&["Placeholder", "What it gives"], &rows),
    );
}
