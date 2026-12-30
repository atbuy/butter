//! `butter spec changes` and `butter spec sync`: keeping requests in step
//! with the API description they come from.

use std::fs;
use std::path::{Path, PathBuf};

use anstream::println;
use butter_core::collection::Collection;
use butter_core::specification::sync::{Change, Changes, Difference, Entry, Kind, Place, homes};
use butter_core::specification::{Specification, Specifications};
use serde_json::{Value, json};

use crate::fetch;
use crate::report::usage_error;
use crate::spec::{NONE, operation, slashes, widest};
use crate::style::{BOLD, DIM, PASS, TITLE, WARN};
use crate::{ChangesArgs, Format, Outcome, SyncArgs};

/// The longest value shown, in characters.
const MAX_VALUE: usize = 48;

/// A specification and how its requests differ from it.
struct Compared {
    file: PathBuf,
    /// The address it comes from, or the file.
    name: String,
    changes: Changes,
}

/// The collection `path` is in, and which folder of it that is.
pub fn folder(path: &Path) -> Result<(Collection, PathBuf), String> {
    let target =
        fs::canonicalize(path).map_err(|_| format!("`{}` does not exist", path.display()))?;
    let root = Collection::find_root(&target)
        .ok_or_else(|| format!("`{}` is not inside a collection", path.display()))?;
    let collection = Collection::open(&root).map_err(|err| err.to_string())?;
    let start = target.strip_prefix(&root).unwrap_or(Path::new(""));
    let start = start.to_path_buf();
    if !target.is_dir() {
        return Err(format!(
            "`{}` is a request: give the collection or a folder",
            path.display()
        ));
    }
    Ok((collection, start))
}

fn compare(path: &Path, spec: Option<&Path>) -> Result<(Collection, Vec<Compared>), String> {
    let (collection, start) = folder(path)?;
    let root = &collection.root;
    let all = homes(&collection);
    let homes: Vec<(PathBuf, PathBuf)> = match spec {
        Some(file) => vec![(start.clone(), file.to_path_buf())],
        None => all
            .iter()
            .filter(|(dir, _)| dir.starts_with(&start))
            .cloned()
            .collect(),
    };
    if homes.is_empty() {
        if let Some(problem) = Specifications::of(&collection).problems().next() {
            return Err(problem.to_owned());
        }
        let above = all.iter().rfind(|(dir, _)| start.starts_with(dir));
        return Err(match above {
            Some((dir, _)) => format!(
                "the specification is for all of `{}`: give that folder",
                root.join(dir).display()
            ),
            None => NONE.to_owned(),
        });
    }
    let compared = homes
        .into_iter()
        .map(|(dir, file)| {
            let specification = Specification::read(&file)?;
            let changes = Changes::of(&collection, &dir, &specification)?;
            let name = match spec {
                Some(_) => file.display().to_string(),
                None => fetch::named(&collection, &dir, &file),
            };
            Ok(Compared {
                file,
                name,
                changes,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((collection, compared))
}

pub fn changes(args: &ChangesArgs) -> Outcome {
    let (collection, compared) = match compare(&args.path, args.spec.as_deref()) {
        Ok(compared) => compared,
        Err(why) => {
            usage_error(&why);
            return Outcome::Usage;
        }
    };
    let any = compared.iter().any(|c| !c.changes.list.is_empty());
    if args.output == Format::Json {
        let list: Vec<Value> = compared
            .iter()
            .flat_map(|c| c.changes.list.iter().map(|change| as_json(change, &c.file)))
            .collect();
        println!("{:#}", json!({ "changes": list }));
    } else {
        for (i, one) in compared.iter().enumerate() {
            if i > 0 {
                println!();
            }
            title(&collection, &one.name);
            print_changes(&one.changes);
        }
    }
    if any {
        Outcome::Failed
    } else {
        Outcome::Passed
    }
}

pub fn title(collection: &Collection, specification: &str) {
    println!(
        "{TITLE}{}{TITLE:#} {DIM}· {specification}{DIM:#}",
        collection.name
    );
}

fn print_changes(changes: &Changes) {
    if changes.list.is_empty() {
        println!("{PASS}✓{PASS:#} The requests match the specification.");
        return;
    }
    let width = widest(changes.list.iter().map(|c| c.operation.as_str()));
    let head_of = |change: &Change| match change.kind {
        Kind::New => "New",
        Kind::Changed { .. } => "Changed",
        Kind::Removed { .. } => "Removed",
    };
    let mut counts = Vec::new();
    for head in ["New", "Changed", "Removed"] {
        let list: Vec<&Change> = changes.list.iter().filter(|c| head_of(c) == head).collect();
        if list.is_empty() {
            continue;
        }
        counts.push(format!("{} {}", list.len(), head.to_lowercase()));
        println!("\n  {BOLD}{head}{BOLD:#}");
        for change in list {
            println!(
                "    {}  {DIM}{}{DIM:#}",
                operation(&change.operation, width),
                change.name
            );
            if let Kind::Changed {
                moved_from,
                differences,
                ..
            } = &change.kind
            {
                print_differences(moved_from.as_deref(), differences);
            }
        }
    }
    println!("\n{BOLD}{}{BOLD:#}", counts.join(", "));
    if changes.first {
        println!(
            "{DIM}Never synced before, so whose change it is can't be told: sync keeps yours.{DIM:#}"
        );
    }
}

fn print_differences(moved_from: Option<&str>, differences: &[Difference]) {
    let label = |d: &Difference| match (d.place, d.name.as_str()) {
        (place, "") => place.as_str().to_owned(),
        (_, name) => name.to_owned(),
    };
    let width = differences
        .iter()
        .map(|d| label(d).chars().count())
        .max()
        .unwrap_or(0);
    for difference in differences {
        let what = match (&difference.was, &difference.spec) {
            _ if difference.place == Place::Address && moved_from.is_some() => {
                format!("moved from {}", moved_from.unwrap_or_default())
            }
            (Some(was), Some(now)) if was.value == now.value => if now.enabled {
                "now required"
            } else {
                "now optional"
            }
            .to_owned(),
            (Some(was), Some(now)) => format!("{} → {}", shown(was), shown(now)),
            (None, Some(now)) if difference.yours.is_some() => format!("is {}", shown(now)),
            (None, Some(now)) if now.enabled => "added".to_owned(),
            (None, Some(_)) => "added, optional".to_owned(),
            (_, None) => "removed".to_owned(),
        };
        let yours = match &difference.yours {
            _ if difference.take => String::new(),
            None if difference.edited => format!("  {WARN}edited, you removed it{WARN:#}"),
            None => String::new(),
            Some(yours) if difference.edited => {
                format!("  {WARN}edited, yours is {}{WARN:#}", shown(yours))
            }
            Some(yours) => format!("  {WARN}yours is {}{WARN:#}", shown(yours)),
        };
        let name = label(difference);
        let pad = " ".repeat(width.saturating_sub(name.chars().count()));
        println!("        {name}{pad}  {what}{yours}");
    }
}

/// A value on one line, cut when it is long.
fn shown(entry: &Entry) -> String {
    let line = entry.value.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return "empty".to_owned();
    }
    if line.chars().count() <= MAX_VALUE {
        return line;
    }
    let cut: String = line.chars().take(MAX_VALUE - 1).collect();
    format!("{cut}…")
}

fn as_json(change: &Change, file: &Path) -> Value {
    let value = |entry: &Option<Entry>| entry.as_ref().map(|e| e.value.clone());
    let (kind, request, moved_from, differences) = match &change.kind {
        Kind::New => ("new", None, None, &[][..]),
        Kind::Changed {
            request,
            moved_from,
            differences,
        } => (
            "changed",
            Some(request),
            moved_from.as_ref(),
            differences.as_slice(),
        ),
        Kind::Removed { request } => ("removed", Some(request), None, &[][..]),
    };
    json!({
        "specification": file.display().to_string(),
        "operation": change.operation,
        "name": change.name,
        "change": kind,
        "request": request.map(|r| slashes(r)),
        "movedFrom": moved_from,
        "differences": differences.iter().map(|d| json!({
            "in": d.place.as_str(),
            "name": d.name,
            "yours": value(&d.yours),
            "specification": value(&d.spec),
            "before": value(&d.was),
            "edited": d.edited,
            "sync": if d.take { "specification" } else { "yours" },
        })).collect::<Vec<_>>(),
    })
}

pub fn sync(args: &SyncArgs) -> Outcome {
    match synced(args) {
        Ok(()) => Outcome::Passed,
        Err(why) => {
            usage_error(&why);
            Outcome::Usage
        }
    }
}

/// Fetches the descriptions, and tells whether the requests follow what was
/// fetched.
fn fetched(args: &SyncArgs) -> Result<bool, String> {
    let (collection, start) = folder(&args.path)?;
    let all = fetch::all(&collection, &start, args.env.as_deref(), args.yes)?;
    for one in &all {
        let whose = match &one.environment {
            Some(name) => format!("{name}'s specification"),
            None => "the specification".to_owned(),
        };
        let news = if one.changed {
            ""
        } else {
            ": nothing changed in it"
        };
        println!(
            "{PASS}✓{PASS:#} Fetched {whose}{news}  {DIM}{}{DIM:#}",
            one.url
        );
    }
    Ok(all.iter().any(|one| one.followed))
}

fn synced(args: &SyncArgs) -> Result<(), String> {
    if args.fetch {
        if !fetched(args)? {
            return Ok(());
        }
        println!();
    }
    let (collection, compared) = compare(&args.path, args.spec.as_deref())?;
    for (i, one) in compared.iter().enumerate() {
        if i > 0 {
            println!();
        }
        title(&collection, &one.name);
        let list = &one.changes.list;
        let choices: Vec<_> = list.iter().map(Change::default_choice).collect();
        let done = one.changes.apply(&collection, &choices)?;
        if list.is_empty() {
            println!("{PASS}✓{PASS:#} The requests match the specification.");
            continue;
        }
        println!();
        let width = done
            .added
            .iter()
            .chain(&done.updated)
            .chain(&done.kept)
            .map(|p| slashes(p).chars().count())
            .max()
            .unwrap_or(0);
        for path in &done.added {
            println!("  {PASS}Added  {PASS:#}  {}", slashes(path));
        }
        for change in list {
            let (request, note) = match &change.kind {
                Kind::New => continue,
                Kind::Changed {
                    request,
                    differences,
                    ..
                } => (request, kept_note(differences)),
                Kind::Removed { request } => (request, "no longer in the specification".to_owned()),
            };
            let path = slashes(request);
            let pad = " ".repeat(width - path.chars().count());
            let (color, word) = if done.updated.contains(request) {
                (PASS, "Updated")
            } else {
                (WARN, "Kept   ")
            };
            if note.is_empty() {
                println!("  {color}{word}{color:#}  {path}");
            } else {
                println!("  {color}{word}{color:#}  {path}{pad}  {DIM}{note}{DIM:#}");
            }
        }
        let counts: Vec<String> = [
            (done.added.len(), "added"),
            (done.updated.len(), "updated"),
            (done.kept.len(), "kept"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, word)| format!("{count} {word}"))
        .collect();
        println!("\n{BOLD}{}{BOLD:#}", counts.join(", "));
    }
    Ok(())
}

/// Which values stayed the user's: `limit and note kept`.
fn kept_note(differences: &[Difference]) -> String {
    let kept: Vec<&str> = differences
        .iter()
        .filter(|d| !d.take)
        .map(|d| match d.name.as_str() {
            "" => d.place.as_str(),
            name => name,
        })
        .collect();
    match kept.as_slice() {
        [] => String::new(),
        [one] => format!("your {one} kept"),
        [first @ .., last] => format!("your {} and {last} kept", first.join(", ")),
    }
}
