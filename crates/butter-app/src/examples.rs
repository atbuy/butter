//! Saved examples among the collection's files: where each one is, and
//! changing them on disk.
//!
//! An example has no file of its own, so the tree and the tabs give it a
//! path inside its request's: `orders/create-order.butter/example:2`. What
//! follows a request when it is moved or deleted so follows its examples.

use std::path::{Path, PathBuf};

use butter_core::collection::{Collection, ExampleSummary, FileError, Node, RequestFile};
use butter_core::model::ContentKind;

const PREFIX: &str = "example:";

/// The path the example at `index` of the request at `request` goes by.
pub fn path_of(request: &Path, index: usize) -> PathBuf {
    request.join(format!("{PREFIX}{index}"))
}

/// The request and the place of the example that goes by `path`, if it is
/// one's.
pub fn parse(path: &Path) -> Option<(&Path, usize)> {
    let index = path.file_name()?.to_str()?.strip_prefix(PREFIX)?;
    Some((path.parent()?, index.parse().ok()?))
}

/// What the collection knows of the example that goes by `path`.
pub fn find<'a>(collection: &'a Collection, path: &Path) -> Option<&'a ExampleSummary> {
    let (request, index) = parse(path)?;
    match collection.find(request)? {
        Node::Request(entry) => entry.examples.get(index),
        Node::Folder(_) => None,
    }
}

/// The file that holds the examples of the request at `request`: its own, or
/// the one beside a `.butter` file.
pub fn file_of(request: &Path) -> PathBuf {
    if request.extension().is_some_and(|e| e == "butter") {
        request.with_extension("examples.toml")
    } else {
        request.to_owned()
    }
}

/// A change to a request's list of examples, for what is shown of the
/// others to follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added(usize),
    Removed(usize),
    Moved { from: usize, to: usize },
}

impl Change {
    /// Where the example that was at `index` is now; `None` when it's gone.
    pub fn place(self, index: usize) -> Option<usize> {
        match self {
            Change::Added(at) => Some(if index >= at { index + 1 } else { index }),
            Change::Removed(at) if index == at => None,
            Change::Removed(at) => Some(if index > at { index - 1 } else { index }),
            Change::Moved { from, to } if index == from => Some(to),
            Change::Moved { from, to } => {
                let without = if index > from { index - 1 } else { index };
                Some(if without >= to { without + 1 } else { without })
            }
        }
    }
}

/// Makes `change` to the request file at `request` in `root`, and saves it.
pub fn edit<T>(
    root: &Path,
    request: &Path,
    change: impl FnOnce(&mut RequestFile) -> Result<T, FileError>,
) -> Result<T, FileError> {
    let mut file = RequestFile::open(root.join(request))?;
    let done = change(&mut file)?;
    file.save()?;
    Ok(done)
}

/// Whether two examples would be taken for the same one by their names.
pub fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// `name`, or with a number after it when an example already has it.
pub fn free_name(name: &str, taken: &[String]) -> String {
    let is_taken = |name: &str| taken.iter().any(|t| same_name(t, name));
    if !is_taken(name) {
        return name.to_owned();
    }
    // One more than there are always has a free one.
    (2..=taken.len() + 2)
        .map(|n| format!("{name} {n}"))
        .find(|name| !is_taken(name))
        .unwrap_or_else(|| name.to_owned())
}

/// The kinds of body an example can be given, in menu order. Bytes can't be
/// typed, so they only come from a response.
pub const CONTENT: [ContentKind; 4] = [
    ContentKind::Json,
    ContentKind::Text,
    ContentKind::Xml,
    ContentKind::Html,
];

pub fn content_label(kind: &ContentKind) -> String {
    match kind {
        ContentKind::Json => "JSON".to_owned(),
        ContentKind::Text => "Text".to_owned(),
        ContentKind::Xml => "XML".to_owned(),
        ContentKind::Html => "HTML".to_owned(),
        ContentKind::Binary => "Binary".to_owned(),
        ContentKind::Other(kind) => kind.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_name_an_example_of_a_request() {
        let request = Path::new("orders/create-order.butter");
        let path = path_of(request, 2);
        assert_eq!(parse(&path), Some((request, 2)));
        assert_eq!(parse(request), None);
        assert_eq!(parse(Path::new("a.butter/example:x")), None);
    }

    #[test]
    fn places_follow_changes_to_the_list() {
        let after =
            |change: Change| -> Vec<Option<usize>> { (0..4).map(|ix| change.place(ix)).collect() };
        let some = |places: [usize; 4]| places.map(Some).to_vec();
        assert_eq!(after(Change::Added(1)), some([0, 2, 3, 4]));
        assert_eq!(after(Change::Removed(1)), [Some(0), None, Some(1), Some(2)]);
        // As taking one out and putting it back in does.
        for from in 0..4 {
            for to in 0..4 {
                let mut list: Vec<usize> = (0..4).collect();
                let moved = list.remove(from);
                list.insert(to, moved);
                for ix in 0..4 {
                    let now = list.iter().position(|was| *was == ix);
                    assert_eq!(Change::Moved { from, to }.place(ix), now, "{from} to {to}");
                }
            }
        }
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let taken = ["Created".to_owned(), "created 2".to_owned()];
        assert_eq!(free_name("Created", &taken), "Created 3");
        assert_eq!(free_name("Conflict", &taken), "Conflict");
    }
}
