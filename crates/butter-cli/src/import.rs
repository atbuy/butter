//! `butter import`: cURL commands, HAR files, and other clients' collection,
//! environment and workspace exports into a collection.

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anstream::{print, println};
use butter_core::collection::{Added, Collection, Format as FileKind, ImportSettings};
use butter_core::import::{self, Import, Item, Level, Note, Options, Report, Source};
use butter_core::secrets;
use butter_core::specification::{self, Remembered, address};
use serde_json::{Value, json};

use crate::fetch;
use crate::list::remember_collection;
use crate::report::{usage_error, warning};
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
    let (imported, downloaded) = match read_all(args) {
        Ok(read) => read,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };
    let destination = match destination(args, &imported) {
        Ok(destination) => destination,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };

    let written = if args.dry_run {
        preview(&destination, &imported)
    } else {
        write(&destination, args, &imported)
    };
    let written = match written {
        Ok(added) => added,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };

    if !args.dry_run {
        match &destination {
            Destination::Existing { collection, .. } => {
                remember_collection(&collection.root, &collection.name);
            }
            Destination::New { root, name } => remember_collection(root, name.trim()),
        }
    }

    let remembered = remember(
        &destination,
        args,
        &imported,
        &written,
        downloaded.as_deref(),
    );

    let report = report_of(&imported, &written);
    if let Some(path) = &args.report
        && let Err(err) = std::fs::write(path, report.to_text())
    {
        usage_error(&format!(
            "can't write the report to {}: {err}",
            path.display()
        ));
        return Outcome::Usage;
    }

    match args.output {
        Format::Pretty => {
            print_pretty(args, &destination, &imported, &written);
            print_remembered(remembered.as_ref());
        }
        Format::Json => print_json(args, &destination, &imported, &written, remembered.as_ref()),
    }
    if report.is_complete() {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

/// Reads every source and makes one import of them, in order. With it the
/// text of the only one, when it was fetched.
fn read_all(args: &ImportArgs) -> Result<(Import, Option<String>), String> {
    let mut downloaded = None;
    let stdin = Path::new("-");
    if args.sources.len() > 1 && args.sources.iter().any(|s| s == stdin) {
        return Err("- (standard input) can only be imported on its own".to_owned());
    }
    let options = Options {
        hosts: args.hosts.clone(),
        kinds: args.kinds.clone(),
        address: None,
    };
    let mut imports = Vec::new();
    for source in &args.sources {
        let (text, options) = match fetch::is_url(source) {
            Some(url) => {
                let root = args.into.as_deref().and_then(Collection::find_root);
                let text = fetch::description(root.as_deref(), &fetch::plain(url))?;
                if args.sources.len() == 1 {
                    downloaded = Some(text.clone());
                }
                let address = Some(url.to_owned());
                let options = Options {
                    address,
                    ..options.clone()
                };
                (text, options)
            }
            None => (read_source(source)?, options.clone()),
        };
        let imported = import::read(&text, &options)
            .map_err(|err| format!("{}: {err}", source_label(source)))?;
        imports.push(imported);
    }
    let import = Import::merge(imports).expect("clap asks for at least one file");
    Ok((import, downloaded))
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

fn destination(args: &ImportArgs, imported: &Import) -> Result<Destination, String> {
    let first = &args.sources[0];
    let stdin = first == Path::new("-");
    let file_name = || {
        first
            .file_stem()
            .map_or_default(|s| s.to_string_lossy().into_owned())
    };
    let into = match &args.into {
        Some(into) => into.clone(),
        None if stdin => {
            return Err(
                "say where the requests go with --into when reading standard input".to_owned(),
            );
        }
        None => {
            let name = imported.name.clone().unwrap_or_else(file_name);
            PathBuf::from(butter_core::collection::file_stem(&name))
        }
    };
    let absolute = std::path::absolute(&into).unwrap_or_else(|_| into.clone());

    let has_files = std::fs::read_dir(&absolute).is_ok_and(|mut d| d.next().is_some());
    if absolute.is_dir() {
        if let Some(root) = Collection::find_root(&absolute) {
            let collection = Collection::open(&root)
                .map_err(|e| format!("can't open the collection in {}: {e}", root.display()))?;
            if let Some(format) = args.format
                && format.kind() != collection.format
            {
                return Err(format!(
                    "{} is a collection of {} files; --format only chooses for new collections",
                    root.display(),
                    extension(collection.format)
                ));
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
    let name = args
        .name
        .clone()
        .or_else(|| imported.name.clone())
        .unwrap_or_else(|| {
            if stdin {
                absolute
                    .file_name()
                    .map_or_default(|s| s.to_string_lossy().into_owned())
            } else {
                file_name()
            }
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
        FileKind::OpenCollection => ".yml",
    }
}

/// What an import into a collection that has the description's requests
/// would do. For a first import that is nothing beyond the import itself.
fn preview(destination: &Destination, imported: &Import) -> Result<Added, String> {
    let Destination::Existing { collection, dir } = destination else {
        return Ok(Added::default());
    };
    collection
        .preview_update(dir, imported)
        .map(Option::unwrap_or_default)
        .map_err(|e| format!("can't tell what the import would do: {e}"))
}

fn write(destination: &Destination, args: &ImportArgs, imported: &Import) -> Result<Added, String> {
    let (collection, dir, settings) = match destination {
        Destination::Existing { collection, dir } => (
            (**collection).clone(),
            dir.as_path(),
            ImportSettings::Folder,
        ),
        Destination::New { root, name } => {
            let format = args.format.unwrap_or(FileFormat::Butter).kind();
            Collection::create(root, name, format)
                .map_err(|e| format!("can't make a collection in {}: {e}", root.display()))?;
            let collection = Collection::open(root)
                .map_err(|e| format!("can't open the new collection in {}: {e}", root.display()))?;
            (collection, Path::new(""), ImportSettings::Collection)
        }
    };
    let store = secrets::open(&collection.root);
    collection
        .add_import(dir, imported, settings, store.as_ref())
        .map_err(|e| format!("can't add what was imported: {e}"))
}

pub(crate) fn plural(n: usize, one: &str, many: &str) -> String {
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
            let format = args.format.unwrap_or(FileFormat::Butter).kind();
            format!(
                "the new collection {}/ ({} files)",
                shown.display().to_string().trim_end_matches('/'),
                extension(format)
            )
        }
    }
}

/// `12 requests in 3 folders and 2 environments`.
fn summary(imported: &Import) -> String {
    let (requests, folders) = imported.counts();
    let mut parts = Vec::new();
    if requests > 0 {
        let mut what = plural(requests, "request", "requests");
        if folders > 0 {
            what = format!("{what} in {}", plural(folders, "folder", "folders"));
        }
        parts.push(what);
    }
    let environments = imported.environments.len();
    if environments > 0 {
        parts.push(plural(environments, "environment", "environments"));
    }
    parts.join(" and ")
}

/// The notes that matter for what was done: an update's own, or the
/// import's.
fn report_of<'a>(imported: &'a Import, added: &'a Added) -> &'a Report {
    added.sync.as_ref().map_or(&imported.report, |s| &s.report)
}

fn print_pretty(args: &ImportArgs, destination: &Destination, imported: &Import, added: &Added) {
    if let Some(synced) = &added.sync {
        let new = synced.news();
        let mut there = format!(
            "{} already there",
            plural(synced.unchanged + synced.review, "request", "requests")
        );
        if synced.review > 0 {
            let _ = write!(there, ", {} to review", synced.review);
        }
        println!(
            "{} {TITLE}{}{TITLE:#} from {} {}: {BOLD}{new}{BOLD:#}; {there}",
            if args.dry_run {
                "Would update"
            } else {
                "Updated"
            },
            where_to(args, destination),
            imported.source.article(),
            imported.source,
        );
        print_path(destination);
        if args.dry_run {
            print_contents(&synced.new, &synced.environments);
        }
        print_left_out(added);
        print_notes(report_of(imported, added));
        return;
    }
    let what = summary(imported);
    let verb = if args.dry_run {
        "Would import"
    } else {
        "Imported"
    };
    println!(
        "{verb} {BOLD}{what}{BOLD:#} from {} {} into {TITLE}{}{TITLE:#}",
        imported.source.article(),
        imported.source,
        where_to(args, destination)
    );
    print_path(destination);
    if args.dry_run {
        let environments: Vec<String> = imported
            .environments
            .iter()
            .map(|e| e.name.clone())
            .collect();
        print_contents(&imported.items, &environments);
    }
    for (environment, name) in added
        .environments
        .iter()
        .zip(&imported.environments)
        .filter(|(written, wanted)| **written != wanted.name)
        .map(|(written, wanted)| (written, &wanted.name))
    {
        println!(
            "{WARN}The environment {name} was already there; this one is {environment}.{WARN:#}"
        );
    }
    for (environment, variable, err) in &added.unstored {
        println!("{FAIL}The secret {variable} of {environment} couldn't be stored: {err}{FAIL:#}");
    }
    print_left_out(added);
    print_notes(&imported.report);
}

/// Where a collection that was there is: its name alone doesn't say.
fn print_path(destination: &Destination) {
    if let Destination::Existing { collection, .. } = destination {
        let root = &collection.root;
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        println!("{DIM}Collection: {}{DIM:#}", root.display());
    }
}

/// What a dry run would add.
fn print_contents(items: &[Item], environments: &[String]) {
    print_tree(items, 1);
    for name in environments {
        println!("  {BOLD}{name}{BOLD:#} {DIM}environment{DIM:#}");
    }
}

fn print_left_out(added: &Added) {
    for (example, why) in &added.examples_left_out {
        println!("{FAIL}The example {example} is left out: {why}.{FAIL:#}");
    }
}

fn print_notes(report: &Report) {
    print_notes_labelled(report, Level::as_str);
}

/// The report's notes, each under its level's label.
pub(crate) fn print_notes_labelled(report: &Report, label: fn(Level) -> &'static str) {
    print!("{}", notes_text(report, label));
}

/// The notes as printed, with a blank line before them; empty when there
/// are none.
pub(crate) fn notes_text(report: &Report, label: fn(Level) -> &'static str) -> String {
    let notes = report.notes();
    let mut out = String::new();
    if notes.is_empty() {
        return out;
    }
    out.push('\n');
    let width = notes
        .iter()
        .map(|n| label(n.level).len())
        .max()
        .unwrap_or_default();
    for note in notes {
        write_note(&mut out, note, label(note.level), width);
    }
    out
}

fn print_tree(items: &[Item], depth: usize) {
    let pad = "  ".repeat(depth);
    for item in items {
        match item {
            Item::Folder { name, items, .. } => {
                println!("{pad}{BOLD}{name}/{BOLD:#}");
                print_tree(items, depth + 1);
            }
            Item::Request(request, _) => {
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

/// The requests of `items` as the report's notes name them:
/// `folder / name`.
fn places(items: &[Item], parent: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let name = item.name();
        let at = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent} / {name}")
        };
        match item {
            Item::Folder { items, .. } => out.extend(places(items, &at)),
            Item::Request(..) => out.push(at),
        }
    }
    out
}

fn write_note(out: &mut String, note: &Note, label: &str, width: usize) {
    let color = match note.level {
        Level::Lost => FAIL,
        Level::Changed => WARN,
        Level::Skipped | Level::Inactive => DIM,
    };
    let indent = width + 2;
    let _ = writeln!(out, "{color}{label:<width$}{color:#}  {}", note.message);
    for place in note.places.iter().take(MAX_PLACES) {
        let _ = writeln!(out, "{:indent$}{DIM}{place}{DIM:#}", "");
    }
    if note.places.len() > MAX_PLACES {
        let _ = writeln!(
            out,
            "{:indent$}{DIM}and {} more{DIM:#}",
            "",
            note.places.len() - MAX_PLACES
        );
    }
}

/// Remembers the API description the requests come from. `None` when there
/// is none to remember.
fn remember(
    destination: &Destination,
    args: &ImportArgs,
    imported: &Import,
    added: &Added,
    downloaded: Option<&str>,
) -> Option<Result<Remembered, String>> {
    let [source] = args.sources.as_slice() else {
        return None;
    };
    let home = added.home.as_ref()?;
    if args.dry_run
        || !matches!(imported.source, Source::OpenApi { .. })
        || source == Path::new("-")
    {
        return None;
    }
    let root = match destination {
        Destination::Existing { collection, .. } => &collection.root,
        Destination::New { root, .. } => root,
    };
    // Read again: the import made its folders.
    let collection = match Collection::open(root) {
        Ok(collection) => collection,
        Err(err) => return Some(Err(err.to_string())),
    };
    Some(match (fetch::is_url(source), downloaded) {
        (Some(url), Some(text)) => address::keep(&collection, home, url, text),
        _ => specification::remember(&collection, home, source),
    })
}

fn print_remembered(remembered: Option<&Result<Remembered, String>>) {
    match remembered {
        Some(Ok(Remembered::InCollection(path))) => {
            println!("{DIM}Specification: {path}{DIM:#}");
        }
        Some(Ok(Remembered::OnThisComputer)) => {
            println!("{DIM}The specification is remembered on this computer only.{DIM:#}");
        }
        Some(Err(why)) => warning(why),
        None => {}
    }
}

fn print_json(
    args: &ImportArgs,
    destination: &Destination,
    imported: &Import,
    added: &Added,
    remembered: Option<&Result<Remembered, String>>,
) {
    let (requests, folders) = imported.counts();
    let (into, collection, new) = match destination {
        Destination::Existing { collection, dir } => {
            (collection.root.join(dir), collection.name.clone(), false)
        }
        Destination::New { root, name } => (root.clone(), name.trim().to_owned(), true),
    };
    let report = report_of(imported, added);
    let notes: Vec<Value> = report
        .notes()
        .into_iter()
        .map(|n| {
            json!({
                "level": match n.level {
                    Level::Lost => "lost",
                    Level::Changed => "changed",
                    Level::Skipped => "skipped",
                    Level::Inactive => "inactive",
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
        "environments": imported.environments.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        "written": added.paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "environments_written": added.environments,
        "secrets_not_stored": added
            .unstored
            .iter()
            .map(|(environment, variable, err)| json!({
                "environment": environment,
                "variable": variable,
                "error": err.to_string(),
            }))
            .collect::<Vec<_>>(),
        "examples_left_out": added
            .examples_left_out
            .iter()
            .map(|(example, why)| json!({ "example": example, "error": why }))
            .collect::<Vec<_>>(),
        "update": added.sync.as_ref().map(|s| json!({
            "added": s.added,
            "new_requests": places(&s.new, ""),
            "new_environments": s.environments,
            "unchanged": s.unchanged,
            "review": s.review,
            "examples": s.examples,
            "described": s.described,
        })),
        "specification": remembered.and_then(|r| r.as_ref().ok()).map(|r| match r {
            Remembered::InCollection(path) => path.clone(),
            Remembered::OnThisComputer => args.sources[0].display().to_string(),
        }),
        "complete": report.is_complete(),
        "notes": notes,
    });
    println!("{value:#}");
}
