//! `butter import`: cURL commands and HAR files into a collection.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use anstream::println;
use butter_core::collection::{Collection, Format as FileKind};
use butter_core::import::{self, Import, Item, Level, Note, Options};
use serde_json::{Value, json};

use crate::report::usage_error;
use crate::style::{self, BOLD, DIM, FAIL, TITLE, WARN};
use crate::{FileFormat, Format, ImportArgs, Outcome};

/// The most requests listed under one note before the rest are counted.
const MAX_PLACES: usize = 5;

/// Where the import goes.
enum Destination {
    /// A folder of an existing collection (relative to its root; empty for
    /// the top level).
    Existing {
        collection: Box<Collection>,
        dir: PathBuf,
    },
    /// A collection made for the import.
    New { root: PathBuf, name: String },
}

pub fn import(args: &ImportArgs) -> Outcome {
    let text = match read_source(&args.source) {
        Ok(text) => text,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };
    let options = Options {
        hosts: args.hosts.clone(),
        kinds: args.kinds.clone(),
    };
    let imported = match import::read(&text, &options) {
        Ok(imported) => imported,
        Err(err) => {
            usage_error(&format!("{}: {err}", source_label(&args.source)));
            return Outcome::Usage;
        }
    };
    let destination = match destination(args) {
        Ok(destination) => destination,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };

    let written = if args.dry_run {
        Vec::new()
    } else {
        match write(&destination, args, &imported) {
            Ok(paths) => paths,
            Err(message) => {
                usage_error(&message);
                return Outcome::Usage;
            }
        }
    };

    if let Some(path) = &args.report {
        if let Err(err) = std::fs::write(path, imported.report.to_text()) {
            usage_error(&format!(
                "can't write the report to {}: {err}",
                path.display()
            ));
            return Outcome::Usage;
        }
    }

    match args.output {
        Format::Pretty => print_pretty(args, &destination, &imported),
        Format::Json => print_json(args, &destination, &imported, &written),
    }
    if imported.report.is_complete() {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

fn read_source(source: &Path) -> Result<String, String> {
    if source == Path::new("-") {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| format!("can't read standard input: {e}"))?;
        return Ok(text);
    }
    let bytes =
        std::fs::read(source).map_err(|e| format!("can't read {}: {e}", source.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} isn't UTF-8 text", source.display()))
}

fn source_label(source: &Path) -> String {
    if source == Path::new("-") {
        "standard input".to_owned()
    } else {
        source.display().to_string()
    }
}

fn file_kind(format: FileFormat) -> FileKind {
    match format {
        FileFormat::Butter => FileKind::Butter,
        FileFormat::Bru => FileKind::Bru,
    }
}

fn destination(args: &ImportArgs) -> Result<Destination, String> {
    let stdin = args.source == Path::new("-");
    let into = match &args.into {
        Some(into) => into.clone(),
        None if stdin => {
            return Err(
                "say where the requests go with --into when reading standard input".to_owned(),
            );
        }
        None => {
            let stem = args
                .source
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            PathBuf::from(butter_core::collection::file_stem(&stem))
        }
    };
    let absolute = std::path::absolute(&into).unwrap_or_else(|_| into.clone());

    let has_files = std::fs::read_dir(&absolute).is_ok_and(|mut d| d.next().is_some());
    if absolute.is_dir() {
        if let Some(root) = Collection::find_root(&absolute) {
            let collection = Collection::open(&root)
                .map_err(|e| format!("can't open the collection in {}: {e}", root.display()))?;
            if let Some(format) = args.format {
                if file_kind(format) != collection.format {
                    return Err(format!(
                        "{} is a collection of {} files; --format only chooses for new collections",
                        root.display(),
                        extension(collection.format)
                    ));
                }
            }
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            let here = std::fs::canonicalize(&absolute).unwrap_or(absolute);
            let dir = here
                .strip_prefix(&root)
                .unwrap_or(Path::new(""))
                .to_path_buf();
            if collection.items_in(&dir).is_none() {
                return Err(format!(
                    "{} is not a folder of the collection",
                    into.display()
                ));
            }
            return Ok(Destination::Existing {
                collection: Box::new(collection),
                dir,
            });
        }
        if has_files {
            return Err(format!(
                "{} has files in it but isn't a collection: choose a collection, one of its folders, or a new folder",
                into.display()
            ));
        }
    } else if absolute.exists() {
        return Err(format!("{} is not a folder", into.display()));
    }
    let name = args.name.clone().unwrap_or_else(|| {
        let from = if stdin { &absolute } else { &args.source };
        from.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    Ok(Destination::New {
        root: absolute,
        name,
    })
}

fn extension(format: FileKind) -> &'static str {
    match format {
        FileKind::Butter => ".butter",
        FileKind::Bru => ".bru",
    }
}

fn write(
    destination: &Destination,
    args: &ImportArgs,
    imported: &Import,
) -> Result<Vec<PathBuf>, String> {
    match destination {
        Destination::Existing { collection, dir } => collection
            .add_items(dir, &imported.items)
            .map_err(|e| format!("can't add the requests: {e}")),
        Destination::New { root, name } => {
            let format = file_kind(args.format.unwrap_or(FileFormat::Butter));
            Collection::create(root, name, format)
                .map_err(|e| format!("can't make a collection in {}: {e}", root.display()))?;
            let collection = Collection::open(root)
                .map_err(|e| format!("can't open the new collection in {}: {e}", root.display()))?;
            collection
                .add_items(Path::new(""), &imported.items)
                .map_err(|e| format!("can't add the requests: {e}"))
        }
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `shop/` for a new collection, `shop/users/ in “Shop”` for a folder of
/// one.
fn where_to(args: &ImportArgs, destination: &Destination) -> String {
    match destination {
        Destination::Existing { collection, dir } => {
            let at = if dir.as_os_str().is_empty() {
                String::new()
            } else {
                format!("{}/ in ", dir.display())
            };
            format!("{at}\u{201c}{}\u{201d}", collection.name)
        }
        Destination::New { root, .. } => {
            let shown = args
                .into
                .clone()
                .unwrap_or_else(|| root.file_name().map_or_else(|| root.clone(), PathBuf::from));
            let format = file_kind(args.format.unwrap_or(FileFormat::Butter));
            format!(
                "the new collection {}/ ({} files)",
                shown.display().to_string().trim_end_matches('/'),
                extension(format)
            )
        }
    }
}

fn print_pretty(args: &ImportArgs, destination: &Destination, imported: &Import) {
    let (requests, folders) = imported.counts();
    let what = if folders > 0 {
        format!(
            "{} in {}",
            plural(requests, "request", "requests"),
            plural(folders, "folder", "folders")
        )
    } else {
        plural(requests, "request", "requests")
    };
    let verb = if args.dry_run {
        "Would import"
    } else {
        "Imported"
    };
    println!(
        "{verb} {BOLD}{what}{BOLD:#} from a {} into {TITLE}{}{TITLE:#}",
        imported.source,
        where_to(args, destination)
    );
    if args.dry_run {
        print_tree(&imported.items, 1);
    }
    let notes = imported.report.notes();
    if notes.is_empty() {
        return;
    }
    println!();
    for note in notes {
        print_note(note);
    }
}

fn print_tree(items: &[Item], depth: usize) {
    let pad = "  ".repeat(depth);
    for item in items {
        match item {
            Item::Folder { name, items, .. } => {
                println!("{pad}{BOLD}{name}/{BOLD:#}");
                print_tree(items, depth + 1);
            }
            Item::Request(request) => {
                let method = request.method.map_or("GET", |m| m.as_str());
                let color = style::method(method);
                // Names made from the method and path don't repeat the method.
                let name = request
                    .name
                    .strip_prefix(method)
                    .map_or(request.name.as_str(), str::trim_start);
                println!(
                    "{pad}{color}{method:<7}{color:#} {name}  {DIM}{}{DIM:#}",
                    request.url
                );
            }
        }
    }
}

fn print_note(note: &Note) {
    let (label, color) = match note.level {
        Level::Lost => ("not imported", FAIL),
        Level::Changed => ("changed", WARN),
        Level::Skipped => ("left out", DIM),
    };
    println!("{color}{label:<12}{color:#}  {}", note.message);
    for place in note.places.iter().take(MAX_PLACES) {
        println!("{:14}{DIM}{place}{DIM:#}", "");
    }
    if note.places.len() > MAX_PLACES {
        println!(
            "{:14}{DIM}and {} more{DIM:#}",
            "",
            note.places.len() - MAX_PLACES
        );
    }
}

fn print_json(
    args: &ImportArgs,
    destination: &Destination,
    imported: &Import,
    written: &[PathBuf],
) {
    let (requests, folders) = imported.counts();
    let (into, collection, new) = match destination {
        Destination::Existing { collection, dir } => {
            (collection.root.join(dir), collection.name.clone(), false)
        }
        Destination::New { root, name } => (root.clone(), name.trim().to_owned(), true),
    };
    let notes: Vec<Value> = imported
        .report
        .notes()
        .into_iter()
        .map(|n| {
            json!({
                "level": match n.level {
                    Level::Lost => "lost",
                    Level::Changed => "changed",
                    Level::Skipped => "skipped",
                },
                "message": n.message,
                "requests": n.places,
            })
        })
        .collect();
    let value = json!({
        "source": imported.source.to_string(),
        "into": into.display().to_string(),
        "collection": collection,
        "new_collection": new,
        "dry_run": args.dry_run,
        "requests": requests,
        "folders": folders,
        "written": written.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "complete": imported.report.is_complete(),
        "notes": notes,
    });
    println!("{value:#}");
}
