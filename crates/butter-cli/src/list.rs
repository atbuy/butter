//! `butter list`, and remembering the collections it lists.

use std::path::Path;

use anstream::println;
use butter_core::known::{Known, remember};
use butter_core::python::state_dir;
use serde_json::json;

use crate::report::warning;
use crate::style::{BOLD, DIM, WARN};
use crate::{Format, ListArgs, Outcome};

/// Puts the collection in `root` on the list of known ones, so that `@name`
/// finds it. Not being able to is only a warning.
pub(crate) fn remember_collection(root: &Path, name: &str) {
    let result = match state_dir() {
        Some(state) => remember(&state, root, name).map_err(|err| err.to_string()),
        None => Err("there is no folder to keep the list in".to_owned()),
    };
    if let Err(err) = result {
        warning(&format!(
            "can't add the collection to the known ones: {err}"
        ));
    }
}

pub fn list(args: &ListArgs) -> Outcome {
    let known = state_dir().map_or_default(|state| Known::load(&state));
    match args.output {
        Format::Pretty => print_pretty(&known),
        Format::Json => print_json(&known),
    }
    Outcome::Passed
}

fn print_pretty(known: &Known) {
    let collections = known.collections();
    if collections.is_empty() {
        println!(
            "No known collections yet: open one in the app, or make one with {BOLD}butter new{BOLD:#}."
        );
        return;
    }
    let width = collections
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or_default();
    for collection in collections {
        let name = &collection.name;
        let path = collection.path.display();
        let missing = if collection.missing {
            format!(" {WARN}(missing){WARN:#}")
        } else {
            String::new()
        };
        println!("{BOLD}{name:<width$}{BOLD:#}  {DIM}{path}{DIM:#}{missing}");
    }
}

fn print_json(known: &Known) {
    let value: Vec<_> = known
        .collections()
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "path": c.path.display().to_string(),
                "missing": c.missing,
            })
        })
        .collect();
    println!("{:#}", json!(value));
}
