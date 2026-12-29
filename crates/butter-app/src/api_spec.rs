//! Comparing responses with the API spec their requests come from.
//!
//! A spec can take a while to read, so the last collection's are kept until
//! one of their files changes. Call these off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use butter_core::assertions::AssertionResult;
use butter_core::collection::Collection;
use butter_core::http::Response;
use butter_core::model::Request;
use butter_core::specification::{self, Specifications};

/// The folder each is for, its file, and when that was written and how long
/// it is; `None` when it isn't there.
type Files = Vec<(PathBuf, PathBuf, Option<(SystemTime, u64)>)>;

struct Known {
    root: PathBuf,
    files: Files,
    specs: Arc<Specifications>,
}

static LAST: Mutex<Option<Known>> = Mutex::new(None);

/// The specs of `collection`, read again only when their files changed.
pub fn of(collection: &Collection) -> Arc<Specifications> {
    let files: Files = specification::files(collection)
        .into_iter()
        .map(|(dir, file)| {
            let about = std::fs::metadata(&file)
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len())));
            (dir, file, about)
        })
        .collect();
    let last = || LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = &*last()
        && known.root == collection.root
        && known.files == files
        && !files.is_empty()
    {
        return Arc::clone(&known.specs);
    }
    let specs = Arc::new(Specifications::of(collection).only_known());
    *last() = Some(Known {
        root: collection.root.clone(),
        files,
        specs: Arc::clone(&specs),
    });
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
