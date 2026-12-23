//! `butter export`: a collection, or a folder of it, out to `.bru` or
//! OpenCollection files, a workspace export, a collection file or an
//! OpenAPI description.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anstream::{eprint, eprintln, print, println};
use butter_core::collection::Collection;
use butter_core::export::{self, Format as Target, Options};
use butter_core::import::{Level, Report};
use butter_core::secrets::{self, MemoryStore, SecretStore};
use serde_json::json;

use crate::import::{notes_text, plural};
use crate::report::usage_error;
use crate::style::{BOLD, DIM, TITLE, WARN};
use crate::{ExportArgs, ExportFormat, Format, Outcome};

/// A note's label, said of an export.
fn label(level: Level) -> &'static str {
    match level {
        Level::Lost => "not exported",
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

fn target(format: ExportFormat) -> Target {
    match format {
        ExportFormat::Bru => Target::Bru,
        ExportFormat::Opencollection => Target::OpenCollection,
        ExportFormat::Workspace => Target::Workspace,
        ExportFormat::Collection => Target::Collection,
        ExportFormat::Openapi => Target::OpenApi,
    }
}

/// What was written, for the summary.
struct Written {
    collection: String,
    /// The folder exported, relative to the collection; `None` for all.
    folder: Option<PathBuf>,
    format: Target,
    /// The main file or folder; `None` for standard output.
    out: Option<PathBuf>,
    /// Files written beside it.
    beside: Vec<PathBuf>,
    report: Report,
    counts: (usize, usize),
    secrets: usize,
    unstored: Vec<(String, String)>,
}

pub fn export(args: &ExportArgs) -> Outcome {
    let dir = std::path::absolute(&args.dir).unwrap_or_else(|_| args.dir.clone());
    let Some(root) = Collection::find_root(&dir) else {
        usage_error(&format!(
            "{} isn't in a collection: give a collection's folder, or a folder inside one",
            args.dir.display()
        ));
        return Outcome::Usage;
    };
    let collection = match Collection::open(&root) {
        Ok(collection) => collection,
        Err(err) => {
            usage_error(&format!("can't open the collection: {err}"));
            return Outcome::Usage;
        }
    };
    let folder = dir
        .strip_prefix(&root)
        .ok()
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let format = target(args.to);
    let result = if format.collection_format().is_some() {
        to_folder(args, &collection, folder, format)
    } else {
        to_file(args, &collection, folder, format)
    };
    let written = match result {
        Ok(written) => written,
        Err(message) => {
            usage_error(&message);
            return Outcome::Usage;
        }
    };
    match args.output {
        Format::Pretty => print_pretty(&written),
        Format::Json => print_json(&written),
    }
    if written.report.is_complete() && written.unstored.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

/// The store secret values are read from: the collection's when they are
/// asked for, otherwise none.
fn store(args: &ExportArgs, collection: &Collection) -> Box<dyn SecretStore> {
    if args.include_secrets {
        secrets::open(&collection.root)
    } else {
        Box::new(MemoryStore::new())
    }
}

fn to_file(
    args: &ExportArgs,
    collection: &Collection,
    folder: Option<PathBuf>,
    format: Target,
) -> Result<Written, String> {
    let to_stdout = args.out == Path::new("-");
    let json = args
        .out
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let options = Options {
        format,
        include_secrets: args.include_secrets,
        json,
    };
    let store = store(args, collection);
    let exported = export::export(collection, folder.as_deref(), &options, store.as_ref())
        .map_err(|err| format!("can't export {}: {err}", args.dir.display()))?;
    if to_stdout {
        let mut stdout = std::io::stdout().lock();
        stdout
            .write_all(exported.text.as_bytes())
            .map_err(|err| format!("can't write the export: {err}"))?;
        let _ = stdout.flush();
        return Ok(Written {
            collection: collection.name.clone(),
            folder,
            format,
            out: None,
            beside: Vec::new(),
            report: exported.report,
            counts: exported.counts,
            secrets: exported.secrets,
            unstored: Vec::new(),
        });
    }
    let beside: Vec<(PathBuf, &String)> = exported
        .environment_files
        .iter()
        .map(|(name, text)| (export::environment_path(&args.out, name), text))
        .collect();
    if !args.force {
        for path in std::iter::once(&args.out).chain(beside.iter().map(|(p, _)| p)) {
            if path.exists() {
                return Err(format!(
                    "{} is there already: give --force to replace it",
                    path.display()
                ));
            }
        }
    }
    let write = |path: &Path, text: &str| {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|err| format!("can't make {}: {err}", parent.display()))?;
        }
        fs::write(path, text).map_err(|err| format!("can't write {}: {err}", path.display()))
    };
    write(&args.out, &exported.text)?;
    for (path, text) in &beside {
        write(path, text)?;
    }
    Ok(Written {
        collection: collection.name.clone(),
        folder,
        format,
        out: Some(args.out.clone()),
        beside: beside.into_iter().map(|(p, _)| p).collect(),
        report: exported.report,
        counts: exported.counts,
        secrets: exported.secrets,
        unstored: Vec::new(),
    })
}

fn to_folder(
    args: &ExportArgs,
    collection: &Collection,
    folder: Option<PathBuf>,
    format: Target,
) -> Result<Written, String> {
    if args.out == Path::new("-") {
        return Err(format!(
            "{format} are written into a folder: give --out DIR"
        ));
    }
    let out = std::path::absolute(&args.out).unwrap_or_else(|_| args.out.clone());
    let from = store(args, collection);
    // The new collection's store is found by its folder's real path, so
    // the folder must be there first.
    let made = !out.exists();
    fs::create_dir_all(&out).map_err(|err| format!("can't make {}: {err}", out.display()))?;
    let to = secrets::open(&out);
    let exported = export::export_folder(
        collection,
        folder.as_deref(),
        &out,
        format,
        args.include_secrets,
        from.as_ref(),
        to.as_ref(),
    )
    .map_err(|err| {
        if made {
            let _ = fs::remove_dir_all(&out);
        }
        format!("can't export {}: {err}", args.dir.display())
    })?;
    Ok(Written {
        collection: collection.name.clone(),
        folder,
        format,
        out: Some(args.out.clone()),
        beside: Vec::new(),
        report: exported.report,
        counts: exported.counts,
        secrets: exported.secrets,
        unstored: exported.unstored,
    })
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn print_pretty(written: &Written) {
    let what = match &written.folder {
        Some(folder) => format!(
            "{}/ of {TITLE}\u{201c}{}\u{201d}{TITLE:#}",
            shown(folder),
            written.collection
        ),
        None => format!("{TITLE}\u{201c}{}\u{201d}{TITLE:#}", written.collection),
    };
    let (requests, folders) = written.counts;
    let mut counted = plural(requests, "request", "requests");
    if folders > 0 {
        let _ = write!(counted, " in {}", plural(folders, "folder", "folders"));
    }
    let article = if written.format == Target::OpenApi {
        "an"
    } else {
        "a"
    };
    let format = if written.format.collection_format().is_some() {
        written.format.label().to_owned()
    } else {
        format!("{article} {}", written.format.label())
    };
    let line = match &written.out {
        Some(out) => format!(
            "Exported {what} to {BOLD}{format}{BOLD:#} in {}: {counted}",
            shown(out)
        ),
        None => format!("Exported {what} to {BOLD}{format}{BOLD:#}: {counted}"),
    };
    // On standard output the export itself goes there: the summary goes
    // with the notes, to standard error.
    let mut text = format!("{line}\n");
    for path in &written.beside {
        let _ = writeln!(text, "{DIM}  and {}{DIM:#}", shown(path));
    }
    if written.secrets > 0 {
        let message = if written.format.collection_format().is_some() {
            format!(
                "{} copied to the new collection's secret store.",
                plural(written.secrets, "secret value", "secret values")
            )
        } else {
            format!(
                "{} written as plain text: keep the file private.",
                plural(written.secrets, "secret value", "secret values")
            )
        };
        let _ = writeln!(text, "{WARN}{message}{WARN:#}");
    }
    for (environment, variable) in &written.unstored {
        let _ = writeln!(
            text,
            "{WARN}The secret {variable} of {environment} couldn't be stored.{WARN:#}"
        );
    }
    text.push_str(&notes_text(&written.report, label));
    if written.out.is_some() {
        print!("{text}");
    } else {
        eprint!("{text}");
    }
}

fn print_json(written: &Written) {
    let notes: Vec<_> = written
        .report
        .notes()
        .into_iter()
        .map(|n| {
            json!({
                "level": level_key(n.level),
                "message": n.message,
                "places": n.places,
            })
        })
        .collect();
    let value = json!({
        "collection": written.collection,
        "folder": written.folder.as_deref().map(shown),
        "format": written.format.key(),
        "out": written.out.as_deref().map(shown),
        "environment_files": written.beside.iter().map(|p| shown(p)).collect::<Vec<_>>(),
        "requests": written.counts.0,
        "folders": written.counts.1,
        "secrets_written": written.secrets,
        "secrets_not_stored": written.unstored.iter().map(|(environment, variable)| json!({
            "environment": environment,
            "variable": variable,
        })).collect::<Vec<_>>(),
        "complete": written.report.is_complete(),
        "notes": notes,
    });
    if written.out.is_some() {
        println!("{value:#}");
    } else {
        eprintln!("{value:#}");
    }
}
