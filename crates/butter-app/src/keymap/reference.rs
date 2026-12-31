//! The tables of shortcuts in `docs/shortcuts.md`.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::{COMMANDS, Group, Scope, fixed_bindings};
use crate::actions;

#[path = "../../../butter-core/tests/support/docs_page.rs"]
mod docs_page;

/// Where a command's keys work, in words.
fn place(scope: Scope) -> &'static str {
    match scope {
        Scope::App => "Everywhere",
        Scope::Window => "Main window",
        Scope::WindowAndDialogs => "Main window and Environments",
        Scope::WindowAndPalette => "Main window and search",
        Scope::Tree => "Sidebar",
        Scope::Body => "Body editor",
        Scope::CodeEditor => "Code editors",
        Scope::Response => "Response",
        Scope::GitPanel => "Git panel",
    }
}

/// `ctrl-shift-pagedown` as the docs write it: `Ctrl+Shift+Page Down`.
fn shown(key: &str) -> String {
    let mut rest = key;
    let mut parts = Vec::new();
    for (prefix, name) in [("ctrl-", "Ctrl"), ("alt-", "Alt"), ("shift-", "Shift")] {
        if let Some(after) = rest.strip_prefix(prefix) {
            parts.push(name.to_owned());
            rest = after;
        }
    }
    parts.push(match rest {
        "pageup" => "Page Up".to_owned(),
        "pagedown" => "Page Down".to_owned(),
        "escape" => "Esc".to_owned(),
        _ => rest[..1].to_uppercase() + &rest[1..],
    });
    format!("`{}`", parts.join("+"))
}

fn keys(list: &[&str]) -> String {
    list.iter()
        .map(|key| shown(key))
        .collect::<Vec<_>>()
        .join(" or ")
}

/// Keys that can't be changed: where they work, in words and as the
/// bindings have it, then the keys and what they do.
type Fixed = (
    &'static str,
    &'static str,
    &'static [(&'static [&'static str], &'static str)],
);

const FIXED: &[Fixed] = &[
    (
        "Sidebar",
        actions::SIDEBAR,
        &[
            (
                &["up", "down"],
                "Go to the request or folder above or below",
            ),
            (&["shift-up", "shift-down"], "Select several requests"),
            (&["home", "end"], "Go to the first or last one"),
            (&["left"], "Close the folder, or go to the one it is in"),
            (&["right"], "Open the folder, or go into it"),
            (&["enter", "space"], "Open or close the folder"),
        ],
    ),
    (
        "Response",
        actions::RESPONSE_TEXT,
        &[
            (&["f3"], "Go to the next match"),
            (&["shift-f3"], "Go to the previous match"),
            (&["escape"], "Close the find bar"),
            (&["ctrl-c"], "Copy the selected text"),
            (&["ctrl-a"], "Select all the text"),
        ],
    ),
    (
        "Collection run",
        actions::RUNNER,
        &[
            (&["up", "down"], "Go to the result above or below"),
            (&["home", "end"], "Go to the first or last result"),
        ],
    ),
    (
        "API spec",
        actions::API_SPEC,
        &[
            (&["up", "down"], "Go to the operation above or below"),
            (&["home", "end"], "Go to the first or last operation"),
            (&["enter"], "Open the operation's request"),
            (&["space"], "Tick or untick the change"),
        ],
    ),
    (
        "Mock server",
        actions::MOCK,
        &[
            (&["up", "down"], "Go to the request above or below"),
            (&["home", "end"], "Go to the first or last request"),
        ],
    ),
    (
        "Requests sent together",
        actions::TOGETHER,
        &[
            (&["up", "down"], "Go to the result above or below"),
            (&["shift-up", "shift-down"], "Select several results"),
            (&["home", "end"], "Go to the first or last result"),
            (&["enter"], "Open or close the group"),
        ],
    ),
    (
        "Comparing responses",
        actions::COMPARE,
        &[
            (&["up", "down"], "Go to the previous or next difference"),
            (&["home", "end"], "Go to the first or last difference"),
        ],
    ),
    (
        "Settings pages",
        actions::SETTINGS_NAV,
        &[
            (&["up", "down"], "Go to the page above or below"),
            (&["home", "end"], "Go to the first or last page"),
        ],
    ),
    (
        "Menus",
        "PopupMenu",
        &[(
            &["j", "k"],
            "Go to the item below or above, as the arrows do",
        )],
    ),
    (
        "Settings",
        actions::SETTINGS,
        &[(&["escape"], "Close the settings")],
    ),
    (
        "Environments",
        actions::ENVIRONMENTS,
        &[(&["escape"], "Close the environments")],
    ),
    (
        "Dialogs",
        "Dialog > Button",
        &[(&["enter"], "Press the button that has the focus")],
    ),
];

#[test]
fn docs_list_every_shortcut() {
    let mut out = String::from("<!-- demo: shortcuts -->\n\n");
    for group in Group::ALL {
        let rows: Vec<Vec<String>> = COMMANDS
            .iter()
            .filter(|c| c.group == group)
            .map(|c| {
                vec![
                    if c.defaults.is_empty() {
                        "None".to_owned()
                    } else {
                        keys(c.defaults)
                    },
                    c.label.to_owned(),
                    place(c.scope).to_owned(),
                    format!("`{}`", c.id),
                ]
            })
            .collect();
        let table = docs_page::table(
            &["Keys", "What they do", "Where", "Name in the file"],
            &rows,
        );
        let _ = write!(out, "## {}\n\n{table}\n", group.label());
    }
    let rows: Vec<Vec<String>> = FIXED
        .iter()
        .flat_map(|(place, _, list)| {
            list.iter()
                .map(|(list, what)| vec![keys(list), (*what).to_owned(), (*place).to_owned()])
        })
        .collect();
    let _ = write!(
        out,
        "## Keys that stay the same\n\n{}\n<!-- end demo -->",
        docs_page::table(&["Keys", "What they do", "Where"], &rows)
    );
    docs_page::check("shortcuts.md", &out);
}

#[test]
fn docs_have_every_key_that_stays_the_same() {
    let bound: BTreeSet<(String, String)> = fixed_bindings()
        .iter()
        .map(|binding| {
            let keys: Vec<String> = binding
                .keystrokes()
                .iter()
                .map(|key| super::key_of(key.inner()))
                .collect();
            let place = binding.predicate().map(|p| p.to_string());
            let place = place.unwrap_or_default();
            // That a key types in a field goes without saying.
            let place = place.trim_end_matches(" && !Input").to_owned();
            (place, keys.join(" "))
        })
        .collect();
    let described: BTreeSet<(String, String)> = FIXED
        .iter()
        .flat_map(|(_, context, list)| {
            list.iter()
                .flat_map(|(keys, _)| keys.iter())
                .map(|key| ((*context).to_owned(), (*key).to_owned()))
        })
        .collect();
    assert_eq!(described, bound);
}
