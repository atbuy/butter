//! `butter spec`: a collection beside the API description it was made from.

use std::fs;
use std::path::{Path, PathBuf};

use anstream::{print, println};
use butter_core::collection::{Collection, RequestEntry};
use butter_core::specification::{Missing, Operation, Specification, Specifications};
use serde_json::json;

use crate::fetch;
use crate::import::plural;
use crate::report::usage_error;
use crate::run::Plan;
use crate::style::{self, BOLD, DIM, FAIL, PASS, WARN};
use crate::{Format, Outcome, SendArgs, ShowArgs, UntestedArgs};

pub const NONE: &str = "the collection doesn't say which specification it comes from: import it again, add a `specification` line to its settings file, or give the file with --spec";

/// What `--check-spec` and `--spec` ask for.
/// Each environment's responses are compared with its own.
pub fn wanted(
    args: &SendArgs,
    collection: &Collection,
    environment: Option<&str>,
) -> Result<Option<Specifications>, String> {
    if !args.check_spec && args.spec.is_none() {
        return Ok(None);
    }
    specifications(collection, args.spec.as_deref(), environment).map(Some)
}

/// Which copies those are, for specifications that come from an address.
pub fn compared_with(args: &SendArgs, plan: &Plan) -> Vec<String> {
    if !args.check_spec || args.spec.is_some() {
        return Vec::new();
    }
    let environment = plan.environment().map(|e| e.name.as_str());
    fetch::compared_with(&plan.collection, environment)
}

/// The specification given, or those the collection names.
fn specifications(
    collection: &Collection,
    given: Option<&Path>,
    environment: Option<&str>,
) -> Result<Specifications, String> {
    let specifications = match given {
        Some(file) => Specifications::one(Specification::read(file)?),
        None => Specifications::of_environment(collection, environment),
    };
    if let Some(problem) = specifications.problems().next() {
        return Err(problem.to_owned());
    }
    if specifications.is_empty() {
        return Err(NONE.to_owned());
    }
    Ok(specifications)
}

/// The collection `path` is in, and what of it.
fn open(path: &Path, spec: Option<&Path>) -> Result<(Collection, PathBuf, Specifications), String> {
    let target =
        fs::canonicalize(path).map_err(|_| format!("`{}` does not exist", path.display()))?;
    let root = Collection::find_root(&target)
        .ok_or_else(|| format!("`{}` is not inside a collection", path.display()))?;
    let collection = Collection::open(&root).map_err(|err| err.to_string())?;
    let start = target
        .strip_prefix(&root)
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let specifications = specifications(&collection, spec, None)?;
    Ok((collection, start, specifications))
}

pub fn untested(args: &UntestedArgs) -> Outcome {
    let (collection, start, specifications) = match open(&args.path, args.spec.as_deref()) {
        Ok(opened) => opened,
        Err(why) => {
            usage_error(&why);
            return Outcome::Usage;
        }
    };
    let coverage = specifications.untested(&collection, &start);
    let left = coverage.untested.len();
    if args.output == Format::Json {
        let untested: Vec<_> = coverage
            .untested
            .iter()
            .map(|u| {
                json!({
                    "operation": u.operation,
                    "summary": u.summary,
                    "requests": u.requests.iter().map(|p| slashes(p)).collect::<Vec<_>>(),
                    "missing": match &u.missing {
                        Missing::Request => "request",
                        Missing::Tests => "tests",
                        Missing::Statuses(_) => "statuses",
                    },
                    "statuses": match &u.missing {
                        Missing::Statuses(codes) => codes.as_slice(),
                        _ => &[],
                    },
                })
            })
            .collect();
        let document = json!({ "operations": coverage.operations, "untested": untested });
        println!("{document:#}");
    } else if left == 0 {
        println!(
            "{PASS}✓{PASS:#} Tests cover {} and the statuses documented for each.",
            plural(coverage.operations, "operation", "operations")
        );
    } else {
        let width = widest(coverage.untested.iter().map(|u| u.operation.as_str()));
        for untested in &coverage.untested {
            let color = match untested.missing {
                Missing::Request | Missing::Tests => FAIL,
                Missing::Statuses(_) => WARN,
            };
            println!(
                "{}  {color}{}{color:#}",
                operation(&untested.operation, width),
                untested.missing
            );
        }
        println!(
            "\n{BOLD}{left} of {}{BOLD:#} not fully tested",
            plural(coverage.operations, "operation", "operations")
        );
    }
    if left == 0 {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}

pub fn show(args: &ShowArgs) -> Outcome {
    match shown(args) {
        Ok(()) => Outcome::Passed,
        Err(why) => {
            usage_error(&why);
            Outcome::Usage
        }
    }
}

fn shown(args: &ShowArgs) -> Result<(), String> {
    let (collection, start, specifications) = open(&args.path, args.spec.as_deref())?;
    if let Some(name) = &args.operation {
        let found = specifications
            .all()
            .find_map(|(_, s)| Some(s.excerpt(&s.operation(name)?)));
        let excerpt =
            found.ok_or_else(|| format!("the specification has no operation `{name}`"))?;
        print!("{excerpt}");
        return Ok(());
    }
    let requests = collection.requests();
    if let Some((_, entry)) = requests.iter().find(|(_, e)| e.path == start) {
        let (specification, operation) =
            specifications.operation_of(entry, None).ok_or_else(|| {
                format!(
                    "the specification has no operation for `{}`",
                    args.path.display()
                )
            })?;
        print!("{}", specification.excerpt(&operation));
        return Ok(());
    }
    let here: Vec<&RequestEntry> = requests.iter().map(|(_, entry)| *entry).collect();
    for (dir, specification) in specifications.all() {
        let file = specification.file();
        let name = match &args.spec {
            Some(_) => file.display().to_string(),
            None => fetch::named(&collection, dir, file),
        };
        println!(
            "{BOLD}{name}{BOLD:#}  {DIM}{}{DIM:#}",
            specification.source()
        );
        let operations = specification.operations();
        let names: Vec<String> = operations.iter().map(Operation::name).collect();
        let width = widest(names.iter().map(String::as_str));
        for name in &names {
            let request = here.iter().find(|entry| {
                specifications
                    .operation_of(entry, None)
                    .is_some_and(|(s, o)| std::ptr::eq(s, specification) && o.name() == *name)
            });
            let request = match request {
                Some(entry) => format!("{DIM}{}{DIM:#}", slashes(&entry.path)),
                None => format!("{WARN}no request{WARN:#}"),
            };
            println!("  {}  {request}", operation(name, width));
        }
    }
    Ok(())
}

/// `POST /orders` with its method in its color, padded to `width`.
pub fn operation(name: &str, width: usize) -> String {
    let (method, path) = name.split_once(' ').unwrap_or(("", name));
    let color = style::method(method);
    let pad = " ".repeat(width.saturating_sub(shown_width(name)));
    format!("{color}{method:<7}{color:#} {path}{pad}")
}

/// How wide `operation` shows a name.
fn shown_width(name: &str) -> usize {
    let (method, path) = name.split_once(' ').unwrap_or(("", name));
    method.len().max(7) + 1 + path.chars().count()
}

pub fn widest<'a>(names: impl Iterator<Item = &'a str>) -> usize {
    names.map(shown_width).max().unwrap_or(0)
}

pub fn slashes(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
