//! Comparing responses with the API spec their requests come from.
//!
//! A spec can take a while to read, so the last few are kept until one of
//! their files changes: each environment can have its own. Call these off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use butter_core::assertions::AssertionResult;
use butter_core::collection::Collection;
use butter_core::http::Response;
use butter_core::model::Request;
use butter_core::specification::{self, Link, Others, Specifications};

/// The folder each is for, its file, and when that was written and how long
/// it is; `None` when it isn't there.
type Files = Vec<(PathBuf, PathBuf, Option<(SystemTime, u64)>)>;

struct Known {
    root: PathBuf,
    files: Files,
    specs: Arc<Specifications>,
}

/// How many are kept: the spec of as many environments.
const KEPT: usize = 6;

/// The last used first.
static LAST: Mutex<Vec<Known>> = Mutex::new(Vec::new());

fn files(links: &[(PathBuf, Link)], environment: Option<&str>) -> Files {
    let file = |(dir, link): &(PathBuf, Link)| {
        let file = link.file(environment);
        let about = std::fs::metadata(&file)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        (dir.clone(), file, about)
    };
    links.iter().map(file).collect()
}

/// The specs of the environments besides the one sent with.
struct KnownOthers {
    root: PathBuf,
    /// Each environment with its files, the one sent with first.
    files: Vec<(Option<String>, Files)>,
    others: Arc<Others>,
}

/// How many are kept: each has the specs of every environment.
const OTHERS_KEPT: usize = 2;

static LAST_OTHERS: Mutex<Vec<KnownOthers>> = Mutex::new(Vec::new());

/// The specs of the environments besides `environment`, to compare what is
/// sent with it; read again only when their files changed. `None` when the
/// environments have none of their own.
pub fn others(collection: &Collection, environment: Option<&str>) -> Option<Arc<Others>> {
    let links = specification::links(collection);
    let differs = |link: &Link| matches!(link, Link::Address(a) if a.per_environment());
    if !links.iter().any(|(_, link)| differs(link)) {
        return None;
    }
    let names = || collection.environments.iter().map(|e| e.name.as_str());
    let files: Vec<_> = std::iter::once(environment)
        .chain(names().map(Some))
        .map(|name| (name.map(str::to_owned), files(&links, name)))
        .collect();
    let last = || LAST_OTHERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = last()
        .iter()
        .find(|known| known.root == collection.root && known.files == files)
    {
        return Some(Arc::clone(&known.others));
    }
    let own = of(collection, environment);
    let others = Arc::new(Others::beside(own, collection, environment, names()));
    let mut last = last();
    // Those sent with the same one before they changed.
    last.retain(|known| {
        known.root != collection.root
            || known.files.first().map(|f| &f.0) != files.first().map(|f| &f.0)
    });
    last.insert(
        0,
        KnownOthers {
            root: collection.root.clone(),
            files,
            others: Arc::clone(&others),
        },
    );
    last.truncate(OTHERS_KEPT);
    Some(others)
}

/// The specs that say what `environment` answers with, or those the
/// requests follow, read again only when their files changed.
pub fn of(collection: &Collection, environment: Option<&str>) -> Arc<Specifications> {
    let environment = environment
        .and_then(|name| collection.environment(name))
        .map(|e| e.name.as_str());
    let files = files(&specification::links(collection), environment);
    let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let is_same = |known: &Known| known.root == collection.root && known.files == files;
    {
        let mut last = last();
        if !files.is_empty()
            && let Some(ix) = last.iter().position(is_same)
        {
            let known = last.remove(ix);
            let specs = Arc::clone(&known.specs);
            last.insert(0, known);
            return specs;
        }
    }
    let specs = Specifications::of_environment(collection, environment).only_known();
    let specs = Arc::new(specs);
    let mut last = last();
    // Those of the same files before they changed.
    last.retain(|known| {
        known.root != collection.root
            || !known
                .files
                .iter()
                .map(|f| &f.1)
                .eq(files.iter().map(|f| &f.1))
    });
    last.insert(
        0,
        Known {
            root: collection.root.clone(),
            files,
            specs: Arc::clone(&specs),
        },
    );
    last.truncate(KEPT);
    specs
}

/// How the response to `request`, sent to the address `sent`, compares with
/// its spec, as results for the Tests view: none when no spec has it.
pub fn check(
    specs: &Specifications,
    path: &Path,
    request: &Request,
    sent: &str,
    response: &Response,
) -> Vec<AssertionResult> {
    let Some(checked) = specs.check_edited(path, request, Some(sent), response) else {
        return Vec::new();
    };
    let mut results = checked.assertions();
    // What wasn't compared belongs with a result that says all is well.
    if checked.matches()
        && !checked.notes.is_empty()
        && let Some(result) = results.first_mut()
    {
        result.message = Some(checked.notes.join("\n"));
    }
    results
}
