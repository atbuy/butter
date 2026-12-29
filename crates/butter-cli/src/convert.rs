//! `butter convert`: a collection between Butter's format, `.bru` and
//! OpenCollection.

use std::path::{Path, PathBuf};

use anstream::println;
use butter_core::collection::{Collection, Conversion, Converted, Format as FileKind, format_name};
use butter_core::import::Level;
use butter_core::secrets;
use serde_json::json;

use crate::import::{plural, print_notes_labelled};
use crate::list::remember_collection;
use crate::report::usage_error;
use crate::style::{BOLD, DIM, FAIL, TITLE, WARN};
use crate::{ConvertArgs, Format, Outcome};

/// A format as `--to` and the JSON summary spell it.
fn format_key(format: FileKind) -> &'static str {
    match format {
        FileKind::Butter => "butter",
        FileKind::Bru => "bru",
        FileKind::OpenCollection => "opencollection",
    }
}

/// A note's label, said of a conversion.
fn label(level: Level) -> &'static str {
    match level {
        Level::Lost => "not carried over",
        Level::Changed => "changed",
        Level::Skipped => "left out",
        Level::Inactive => "kept, not used",
    }
}

fn level_key(level: Level) -> &'static str {
    match level {
        Level::Lost => "lost",
        Level::Changed => "changed",
        Level::Skipped => "skipped",
        Level::Inactive => "inactive",
    }
}

pub fn convert(args: &ConvertArgs) -> Outcome {
    let collection = match Collection::open(&args.collection) {
        Ok(collection) => collection,
        Err(err) => {
            usage_error(&format!("can't open the collection: {err}"));
            return Outcome::Usage;
        }
    };
    let to = args.to.kind();
    let conversion = match collection.convert(to, args.into.as_deref()) {
        Ok(conversion) => conversion,
        Err(err) => {
            usage_error(&format!(
                "can't convert {}: {err}",
                args.collection.display()
            ));
            return Outcome::Usage;
        }
    };
    let complete = conversion.report.is_complete();
    let write = !args.dry_run && (complete || args.force);
    let done = if write {
        match apply(&conversion) {
            Ok(done) => {
                if !conversion.in_place() {
                    remember_collection(&conversion.target, &collection.name);
                }
                Some(done)
            }
            Err(message) => {
                usage_error(&message);
                return Outcome::Usage;
            }
        }
    } else {
        None
    };
    match args.output {
        Format::Pretty => print_pretty(args, &collection, &conversion, done.as_ref()),
        Format::Json => print_json(args, &collection, &conversion, done.as_ref()),
    }
    if complete {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

fn apply(conversion: &Conversion) -> Result<Converted, String> {
    if !conversion.in_place() {
        // The store is found by the folder's real path, so it must exist.
        std::fs::create_dir_all(&conversion.target)
            .map_err(|e| format!("can't make {}: {e}", conversion.target.display()))?;
    }
    let from = secrets::open(&conversion.source);
    let to = secrets::open(&conversion.target);
    conversion
        .apply(from.as_ref(), to.as_ref())
        .map_err(|e| format!("can't convert the collection: {e}"))
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn print_pretty(
    args: &ConvertArgs,
    collection: &Collection,
    conversion: &Conversion,
    done: Option<&Converted>,
) {
    let name = &collection.name;
    let to = format_name(conversion.to);
    let into = args
        .into
        .as_ref()
        .map_or_default(|p| format!(" in {}", p.display()));
    let written = conversion.written().count();
    if let Some(done) = done {
        let mut parts = vec![plural(done.written, "file written", "files written")];
        if conversion.in_place() {
            parts.push(format!("{} replaced", done.replaced));
        } else {
            parts.push(plural(
                done.copied,
                "other file copied",
                "other files copied",
            ));
            parts.push(plural(done.secrets, "secret copied", "secrets copied"));
        }
        println!(
            "Converted {TITLE}\u{201c}{name}\u{201d}{TITLE:#} to {BOLD}{to}{BOLD:#}{into}: {}",
            parts.join(", ")
        );
        if !conversion.in_place() {
            println!("{DIM}The original collection is left as it is.{DIM:#}");
        }
        for (environment, variable, err) in &done.unstored {
            println!(
                "{FAIL}The secret {variable} of {environment} couldn't be copied: {err}{FAIL:#}"
            );
        }
    } else {
        let verb = if args.dry_run {
            "Would convert"
        } else {
            "Didn't convert"
        };
        println!(
            "{verb} {TITLE}\u{201c}{name}\u{201d}{TITLE:#} to {BOLD}{to}{BOLD:#}{into}: {}",
            if conversion.in_place() {
                format!(
                    "{} to write, {} to replace",
                    plural(written, "file", "files"),
                    conversion.replaced().len()
                )
            } else {
                format!(
                    "{} to write, {} to copy",
                    plural(written, "file", "files"),
                    plural(conversion.copied().len(), "other file", "other files")
                )
            }
        );
        if args.dry_run {
            for path in conversion.written() {
                println!("  {DIM}{}{DIM:#}", shown(path));
            }
        } else {
            println!(
                "{WARN}Something can't be carried over (below): nothing was written. Give --force to convert anyway.{WARN:#}"
            );
        }
    }
    print_notes_labelled(&conversion.report, label);
}

fn print_json(
    args: &ConvertArgs,
    collection: &Collection,
    conversion: &Conversion,
    done: Option<&Converted>,
) {
    let notes: Vec<_> = conversion
        .report
        .notes()
        .into_iter()
        .map(|n| {
            json!({
                "level": level_key(n.level),
                "message": n.message,
                "files": n.places,
            })
        })
        .collect();
    let list = |paths: &mut dyn Iterator<Item = &Path>| paths.map(shown).collect::<Vec<_>>();
    let value = json!({
        "collection": collection.name,
        "from": format_key(conversion.from),
        "to": format_key(conversion.to),
        "source": conversion.source.display().to_string(),
        "target": conversion.target.display().to_string(),
        "in_place": conversion.in_place(),
        "dry_run": args.dry_run,
        "converted": done.is_some(),
        "written": list(&mut conversion.written()),
        "replaced": list(&mut conversion.replaced().iter().map(PathBuf::as_path)),
        "copied": list(&mut conversion.copied().iter().map(PathBuf::as_path)),
        "secrets_copied": done.map_or(0, |d| d.secrets),
        "secrets_not_copied": done.map_or_default(|d| d.unstored.iter().map(|(environment, variable, err)| json!({
            "environment": environment,
            "variable": variable,
            "error": err.to_string(),
        })).collect::<Vec<_>>()),
        "complete": conversion.report.is_complete(),
        "notes": notes,
    });
    println!("{value:#}");
}
