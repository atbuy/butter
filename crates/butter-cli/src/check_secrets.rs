//! `butter check-secrets`: secrets in what a commit would take, or in a
//! collection's files.

use std::path::{Path, PathBuf};

use anstream::println;
use butter_core::collection::Collection;
use butter_core::git::Repo;
use butter_core::local::LocalSettings;
use butter_core::secret_check::{self, Finding, Known};
use butter_core::secrets;
use serde_json::json;

use crate::import::plural;
use crate::report::{usage_error, warning};
use crate::style::{BOLD, DIM, FAIL, PASS};
use crate::{CheckSecretsArgs, Format, Outcome};

pub fn check(args: &CheckSecretsArgs) -> Outcome {
    let dir = std::path::absolute(&args.dir).unwrap_or_else(|_| args.dir.clone());
    if !dir.is_dir() {
        usage_error(&format!("{} isn't a folder", args.dir.display()));
        return Outcome::Usage;
    }
    let repo = Repo::discover(&dir);
    // The collections whose secrets are looked for, and whose ignored
    // findings are passed over: the one DIR is in, and those in the
    // repository below DIR, so a hook at the top knows them all.
    let mut roots: Vec<PathBuf> = Collection::find_root(&dir).into_iter().collect();
    if let Some(repo) = &repo {
        // Staged files are among those Git knows, so this finds theirs too.
        roots.extend(collections_of(&repo.top, &repo.files().unwrap_or_default()));
    }
    roots.sort();
    roots.dedup();
    let collections: Vec<Collection> = roots
        .iter()
        .filter_map(|r| Collection::open(r).ok())
        .collect();
    let known: Vec<Known> = collections.iter().flat_map(known).collect();
    let locals: Vec<LocalSettings> = roots
        .iter()
        .filter_map(|r| LocalSettings::load(r).ok())
        .collect();

    // Paths found are relative to the repository's top folder, or outside
    // Git to the folder checked.
    let (found, base): (Result<Vec<Finding>, String>, PathBuf) = match (&repo, args.staged) {
        (None, true) => {
            usage_error(&format!(
                "{} isn't in a Git repository: --staged needs one",
                args.dir.display()
            ));
            return Outcome::Usage;
        }
        (Some(repo), true) => (
            secret_check::check_staged(repo, &known).map_err(|e| e.to_string()),
            repo.top.clone(),
        ),
        (Some(repo), false) => (
            secret_check::check_files(repo, &known).map_err(|e| e.to_string()),
            repo.top.clone(),
        ),
        (None, false) => (
            secret_check::check_folder(&dir, &known).map_err(|e| e.to_string()),
            dir.clone(),
        ),
    };
    let mut found = match found {
        Ok(found) => found,
        Err(err) => {
            usage_error(&format!("can't check {}: {err}", args.dir.display()));
            return Outcome::Usage;
        }
    };
    found.retain(|f| !locals.iter().any(|l| l.ignores_secret(&f.key())));

    let here = std::env::current_dir().unwrap_or_default();
    let shown = |f: &Finding| display(&base.join(&f.path), &here);
    match args.output {
        Format::Pretty => print_pretty(&found, args.staged, &shown),
        Format::Json => print_json(&found, &shown),
    }
    if found.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

/// The values of the collection's secrets that this machine keeps. The
/// store is only opened when some environment has secrets.
fn known(collection: &Collection) -> Vec<Known> {
    let has_secrets = collection
        .environments
        .iter()
        .any(|e| e.variables.iter().any(|v| v.secret));
    if !has_secrets {
        return Vec::new();
    }
    let store = secrets::open(&collection.root);
    let (known, problems) = secret_check::known_secrets(&collection.environments, &*store);
    for problem in problems {
        warning(&format!(
            "a secret's value can't be read, so it isn't looked for: {problem}"
        ));
    }
    known
}

/// The collections holding the files at `paths`, relative to `top`.
fn collections_of(top: &Path, paths: &[String]) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = paths
        .iter()
        .filter_map(|p| top.join(p).parent().map(Path::to_path_buf))
        .collect();
    folders.sort();
    folders.dedup();
    let mut roots: Vec<PathBuf> = folders
        .iter()
        .filter_map(|f| Collection::find_root(f))
        .filter(|r| r.starts_with(top))
        .collect();
    roots.sort();
    roots.dedup();
    roots
}

/// `path` relative to `here` when it is inside it, else as it is.
fn display(path: &Path, here: &Path) -> String {
    path.strip_prefix(here)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn print_pretty(found: &[Finding], staged: bool, shown: &dyn Fn(&Finding) -> String) {
    let what = if staged {
        "the staged changes"
    } else {
        "the files"
    };
    if found.is_empty() {
        println!("{PASS}No secrets found in {what}.{PASS:#}");
        return;
    }
    let places: Vec<String> = found
        .iter()
        .map(|f| {
            if f.line == 0 {
                shown(f)
            } else {
                format!("{}:{}:{}", shown(f), f.line, f.column)
            }
        })
        .collect();
    let width = places.iter().map(|p| p.chars().count()).max().unwrap_or(0);
    for (finding, place) in found.iter().zip(&places) {
        let pad = " ".repeat(width - place.chars().count());
        let masked = finding.masked();
        let value = if masked.is_empty() {
            String::new()
        } else {
            format!("  {DIM}{masked}{DIM:#}")
        };
        println!(
            "{BOLD}{place}{BOLD:#}{pad}  {}{value}",
            finding.kind.describe()
        );
    }
    let files = {
        let mut paths: Vec<&str> = found.iter().map(|f| f.path.as_str()).collect();
        paths.sort_unstable();
        paths.dedup();
        paths.len()
    };
    println!(
        "\n{FAIL}Found {} in {}.{FAIL:#}",
        plural(found.len(), "possible secret", "possible secrets"),
        plural(files, "file", "files")
    );
}

fn print_json(found: &[Finding], shown: &dyn Fn(&Finding) -> String) {
    let findings: Vec<_> = found
        .iter()
        .map(|f| {
            let mut item = json!({
                "path": shown(f),
                "kind": f.kind.id(),
                "description": f.kind.describe(),
            });
            if f.line > 0 {
                item["line"] = json!(f.line);
                item["column"] = json!(f.column);
                item["value"] = json!(f.masked());
            }
            if let secret_check::Kind::Variable { environment, name } = &f.kind {
                item["variable"] = json!({ "environment": environment, "name": name });
            }
            item
        })
        .collect();
    let document = json!({ "found": found.len(), "findings": findings });
    println!(
        "{}",
        serde_json::to_string_pretty(&document).expect("JSON values serialize")
    );
}
