//! The collections Butter knows by name, so that `@name` can stand for a
//! collection's folder. They are kept in `collections.json` in Butter's state
//! folder; the app's `recent.json` is read too. The file is Butter's own
//! bookkeeping: a list that doesn't make sense starts empty and is rewritten
//! the next time a collection is remembered. One that can't be read is left
//! as it is.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::collection::{Collection, Format, file_stem, request_file::write_atomically};

/// The file Butter keeps the list in.
const FILE: &str = "collections.json";
/// The app's list of recently opened collections.
const RECENT_FILE: &str = "recent.json";
/// How many collections the list remembers.
const LIMIT: usize = 200;

/// A collection Butter knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownCollection {
    pub path: PathBuf,
    /// Its name now, or the last one known when it can't be read.
    pub name: String,
    /// Whether its folder no longer holds a collection.
    pub missing: bool,
}

/// The known collections, newest first.
#[derive(Debug, Clone, Default)]
pub struct Known {
    collections: Vec<KnownCollection>,
}

/// `collections.json`, and as much of `recent.json` as is used.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    collections: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    name: String,
}

impl Known {
    /// The known collections, as kept in the state folder `state`. A file
    /// that can't be read counts as empty.
    pub fn load(state: &Path) -> Self {
        let entries = read(&state.join(FILE))
            .unwrap_or_default()
            .into_iter()
            .chain(read(&state.join(RECENT_FILE)).unwrap_or_default());
        let mut seen = HashSet::new();
        let collections = entries
            .filter(|entry| seen.insert(canonical(&entry.path)))
            .map(|entry| KnownCollection {
                name: Collection::name_of(&entry.path).unwrap_or(entry.name),
                missing: Format::of(&entry.path).is_none(),
                path: entry.path,
            })
            .collect();
        Self { collections }
    }

    /// Newest first.
    pub fn collections(&self) -> &[KnownCollection] {
        &self.collections
    }

    /// The path `reference` stands for: `@name` for a collection's folder, or
    /// `@name/rest` for something inside it. Case and punctuation in the name
    /// don't matter. A collection that is there is matched ahead of one that
    /// is missing.
    ///
    /// # Errors
    ///
    /// Returns an error when the name is no collection's or more than one's,
    /// when its folder is gone, or when it has nothing at `rest`.
    pub fn resolve(&self, reference: &str) -> Result<PathBuf, LookupError> {
        let reference = reference.strip_prefix('@').unwrap_or(reference);
        let (name, rest) = reference.split_once('/').unwrap_or((reference, ""));
        if !name.chars().any(char::is_alphanumeric) {
            return Err(LookupError::NoName);
        }
        let stem = Some(file_stem(name));
        let (missing, there): (Vec<_>, Vec<_>) = self
            .collections
            .iter()
            .filter(|c| stem_of(&c.name) == stem)
            .partition(|c| c.missing);
        let collection = match (there.as_slice(), missing.first()) {
            ([one], _) => one,
            ([], Some(gone)) => {
                return Err(LookupError::Missing {
                    name: gone.name.clone(),
                    path: gone.path.clone(),
                });
            }
            ([], None) => {
                return Err(LookupError::Unknown {
                    name: name.to_owned(),
                    known: self.names_there(),
                });
            }
            _ => {
                return Err(LookupError::Shared {
                    name: name.to_owned(),
                    paths: there.iter().map(|c| c.path.clone()).collect(),
                });
            }
        };
        if rest.is_empty() {
            return Ok(collection.path.clone());
        }
        // Only names going down: no `..`, and no path of its own.
        let inside = Path::new(rest)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        let path = collection.path.join(rest);
        if inside && path.exists() {
            Ok(path)
        } else {
            Err(LookupError::NotInside {
                name: collection.name.clone(),
                rest: rest.to_owned(),
            })
        }
    }

    /// The names of the collections that are there, each once, in list order.
    fn names_there(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.collections
            .iter()
            .filter(|c| !c.missing)
            .filter(|c| seen.insert(stem_of(&c.name).unwrap_or_else(|| c.name.clone())))
            .map(|c| c.name.clone())
            .collect()
    }
}

/// Puts the collection in `root` first in the list kept in `state`.
///
/// # Errors
///
/// Returns why the list couldn't be read or written.
pub fn remember(state: &Path, root: &Path, name: &str) -> io::Result<()> {
    let mut path = std::path::absolute(root)?;
    if path.components().any(|c| c == Component::ParentDir) {
        path = fs::canonicalize(&path)?;
    }
    let same = canonical(&path);
    let mut collections = read(&state.join(FILE))?;
    collections.retain(|c| canonical(&c.path) != same);
    collections.insert(
        0,
        Entry {
            path,
            name: name.to_owned(),
        },
    );
    collections.truncate(LIMIT);
    write(state, collections)
}

/// Takes the collection in `root` off the list kept in `state`.
///
/// # Errors
///
/// Returns why the list couldn't be read or written.
pub fn forget(state: &Path, root: &Path) -> io::Result<()> {
    let same = canonical(&std::path::absolute(root)?);
    let mut collections = read(&state.join(FILE))?;
    let before = collections.len();
    collections.retain(|c| canonical(&c.path) != same);
    if collections.len() == before {
        return Ok(());
    }
    write(state, collections)
}

/// Why `@name` doesn't stand for a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupError {
    /// No name follows the `@`.
    NoName,
    /// No known collection has the name.
    Unknown { name: String, known: Vec<String> },
    /// More than one collection has the name.
    Shared { name: String, paths: Vec<PathBuf> },
    /// The collection's folder is gone.
    Missing { name: String, path: PathBuf },
    /// The collection has nothing at what follows its name.
    NotInside { name: String, rest: String },
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LookupError::NoName => {
                write!(f, "give a collection's name after @, such as @shop-api")
            }
            LookupError::Unknown { name, known } if known.is_empty() => write!(
                f,
                "no known collection is called “{name}”: open it in the app once, or give its path"
            ),
            LookupError::Unknown { name, known } => write!(
                f,
                "no known collection is called “{name}”. Known: {}. For another one, give its path",
                known.join(", ")
            ),
            LookupError::Shared { name, paths } => {
                write!(
                    f,
                    "more than one collection is called “{name}”: give the path of the one you mean:"
                )?;
                paths
                    .iter()
                    .try_for_each(|path| write!(f, "\n  {}", path.display()))
            }
            LookupError::Missing { name, path } => write!(
                f,
                "the collection “{name}” was in {}, which is no longer there",
                path.display()
            ),
            LookupError::NotInside { name, rest } => write!(f, "“{name}” has no {rest}"),
        }
    }
}

impl std::error::Error for LookupError {}

/// The entries of a list file; none when there is no file, or when what it
/// holds isn't a list.
fn read(file: &Path) -> io::Result<Vec<Entry>> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    Ok(serde_json::from_slice::<Stored>(&bytes)
        .unwrap_or_default()
        .collections)
}

fn write(state: &Path, collections: Vec<Entry>) -> io::Result<()> {
    let mut text =
        serde_json::to_string_pretty(&Stored { collections }).map_err(io::Error::other)?;
    text.push('\n');
    fs::create_dir_all(state)?;
    write_atomically(&state.join(FILE), &text)
}

/// What a collection is matched by; none when its name has no letter or digit.
fn stem_of(name: &str) -> Option<String> {
    name.chars()
        .any(char::is_alphanumeric)
        .then(|| file_stem(name))
}

/// One spelling for a folder, however it is reached; the path itself when it
/// isn't there.
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A temporary folder with a state folder that doesn't exist yet.
    fn setup() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        (dir, state)
    }

    /// Makes a collection called `name` in `folder` of the temporary folder.
    fn create(dir: &tempfile::TempDir, folder: &str, name: &str) -> PathBuf {
        let root = dir.path().join(folder);
        Collection::create(&root, name, Format::Butter).unwrap();
        root
    }

    /// Makes a collection and remembers it.
    fn known(dir: &tempfile::TempDir, state: &Path, folder: &str, name: &str) -> PathBuf {
        let root = create(dir, folder, name);
        remember(state, &root, name).unwrap();
        root
    }

    fn resolve(state: &Path, reference: &str) -> Result<PathBuf, LookupError> {
        Known::load(state).resolve(reference)
    }

    fn names(state: &Path) -> Vec<String> {
        Known::load(state)
            .collections()
            .iter()
            .map(|c| c.name.clone())
            .collect()
    }

    fn write_list(state: &Path, file: &str, entries: &[(&Path, &str)]) {
        let entries: Vec<_> = entries
            .iter()
            .map(|(path, name)| serde_json::json!({ "path": path, "name": name }))
            .collect();
        fs::create_dir_all(state).unwrap();
        let text = serde_json::json!({ "collections": entries }).to_string();
        fs::write(state.join(file), text).unwrap();
    }

    #[test]
    fn finds_a_name_however_it_is_written() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        for reference in ["@shop-api", "@Shop-API", "@Shop API"] {
            assert_eq!(resolve(&state, reference), Ok(root.clone()), "{reference}");
        }
    }

    #[test]
    fn finds_what_is_inside() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        fs::create_dir(root.join("orders")).unwrap();
        fs::create_dir(dir.path().join("x")).unwrap();
        assert_eq!(resolve(&state, "@shop-api/orders"), Ok(root.join("orders")));
        assert_eq!(
            resolve(&state, "@shop-api/").map(PathBuf::into_os_string),
            Ok(root.clone().into_os_string())
        );
        let outside = dir.path().join("x").display().to_string();
        for rest in ["nope", "../x", "orders/nope", outside.as_str()] {
            assert_eq!(
                resolve(&state, &format!("@shop-api/{rest}")),
                Err(LookupError::NotInside {
                    name: "Shop API".to_owned(),
                    rest: rest.to_owned(),
                })
            );
        }
    }

    #[test]
    fn an_unknown_name_lists_the_known_ones() {
        let (dir, state) = setup();
        known(&dir, &state, "shop", "Shop API");
        assert_eq!(
            resolve(&state, "@typo"),
            Err(LookupError::Unknown {
                name: "typo".to_owned(),
                known: vec!["Shop API".to_owned()],
            })
        );
    }

    #[test]
    fn lists_only_those_there_and_each_name_once() {
        let (dir, state) = setup();
        known(&dir, &state, "bank", "Bank API");
        let gone = known(&dir, &state, "gone", "Old API");
        known(&dir, &state, "one", "Shop API");
        known(&dir, &state, "two", "shop api");
        fs::remove_dir_all(gone).unwrap();
        assert_eq!(
            resolve(&state, "@typo"),
            Err(LookupError::Unknown {
                name: "typo".to_owned(),
                known: vec!["shop api".to_owned(), "Bank API".to_owned()],
            })
        );
    }

    #[test]
    fn a_name_without_letters_is_not_called_untitled() {
        let (dir, state) = setup();
        known(&dir, &state, "odd", "***");
        assert!(matches!(
            resolve(&state, "@untitled"),
            Err(LookupError::Unknown { .. })
        ));
        let root = known(&dir, &state, "new", "Untitled");
        assert_eq!(resolve(&state, "@untitled"), Ok(root));
    }

    #[test]
    fn a_shared_name_lists_both_paths() {
        let (dir, state) = setup();
        let one = known(&dir, &state, "one", "Shop API");
        let two = known(&dir, &state, "two", "shop api");
        assert_eq!(
            resolve(&state, "@shop-api"),
            Err(LookupError::Shared {
                name: "shop-api".to_owned(),
                paths: vec![two, one],
            })
        );
    }

    #[test]
    fn a_folder_that_is_gone_is_missing() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        fs::remove_dir_all(&root).unwrap();
        let loaded = Known::load(&state);
        assert_eq!(loaded.collections()[0].name, "Shop API");
        assert!(loaded.collections()[0].missing);
        assert_eq!(
            loaded.resolve("@shop-api"),
            Err(LookupError::Missing {
                name: "Shop API".to_owned(),
                path: root,
            })
        );
    }

    #[test]
    fn an_existing_one_wins_over_a_missing_one() {
        let (dir, state) = setup();
        let there = known(&dir, &state, "there", "Shop API");
        let gone = known(&dir, &state, "gone", "Shop API");
        fs::remove_dir_all(gone).unwrap();
        assert_eq!(resolve(&state, "@shop-api"), Ok(there));
    }

    #[test]
    fn a_bare_marker_has_no_name() {
        let (dir, state) = setup();
        known(&dir, &state, "odd", "***");
        for reference in ["@", "@!!", "@/orders"] {
            assert_eq!(resolve(&state, reference), Err(LookupError::NoName));
        }
    }

    #[test]
    fn errors_say_what_to_do() {
        let shown = |error: LookupError| error.to_string();
        assert_eq!(
            shown(LookupError::NoName),
            "give a collection's name after @, such as @shop-api"
        );
        let unknown = |known: &[&str]| LookupError::Unknown {
            name: "typo".to_owned(),
            known: known.iter().map(|&n| n.to_owned()).collect(),
        };
        assert_eq!(
            shown(unknown(&["Shop API", "Bank API"])),
            "no known collection is called “typo”. Known: Shop API, Bank API. For another one, give its path"
        );
        assert_eq!(
            shown(unknown(&[])),
            "no known collection is called “typo”: open it in the app once, or give its path"
        );
        assert_eq!(
            shown(LookupError::Shared {
                name: "shop-api".to_owned(),
                paths: vec!["/a".into(), "/b".into()],
            }),
            "more than one collection is called “shop-api”: give the path of the one you mean:\n  /a\n  /b"
        );
        assert_eq!(
            shown(LookupError::Missing {
                name: "Shop API".to_owned(),
                path: "/abs".into(),
            }),
            "the collection “Shop API” was in /abs, which is no longer there"
        );
        assert_eq!(
            shown(LookupError::NotInside {
                name: "Shop API".to_owned(),
                rest: "orders/nope".to_owned(),
            }),
            "“Shop API” has no orders/nope"
        );
    }

    #[test]
    fn reads_the_apps_recent_list() {
        let (dir, state) = setup();
        let root = create(&dir, "shop", "Shop API");
        fs::create_dir_all(&state).unwrap();
        let recent = serde_json::json!({ "collections": [
            { "path": &root, "name": "Shop API", "environment": "Staging" }
        ] });
        fs::write(state.join("recent.json"), recent.to_string()).unwrap();
        assert_eq!(resolve(&state, "@shop-api"), Ok(root));
    }

    #[cfg(unix)]
    #[test]
    fn one_folder_spelled_twice_is_one_entry() {
        let (dir, state) = setup();
        let root = create(&dir, "shop", "Shop API");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        write_list(&state, "collections.json", &[(&link, "Shop API")]);
        write_list(&state, "recent.json", &[(&root, "Shop API")]);
        assert_eq!(names(&state), ["Shop API"]);
        assert_eq!(resolve(&state, "@shop-api"), Ok(link));
        remember(&state, &root, "Shop API").unwrap();
        assert_eq!(names(&state), ["Shop API"]);
        assert_eq!(resolve(&state, "@shop-api"), Ok(root));
    }

    #[test]
    fn a_renamed_collection_is_found_by_its_new_name() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        let file = root.join(Format::Butter.collection_file());
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("Shop API", "Store API")).unwrap();
        assert_eq!(names(&state), ["Store API"]);
        assert_eq!(resolve(&state, "@store-api"), Ok(root));
    }

    #[test]
    fn an_unreadable_collection_keeps_its_stored_name() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        fs::write(root.join(Format::Butter.collection_file()), "not = [toml").unwrap();
        assert_eq!(names(&state), ["Shop API"]);
        assert!(!Known::load(&state).collections()[0].missing);
    }

    #[test]
    fn stores_an_absolute_path() {
        let (_dir, state) = setup();
        remember(&state, Path::new("shop"), "Shop").unwrap();
        let path = Known::load(&state).collections()[0].path.clone();
        assert_eq!(path, std::env::current_dir().unwrap().join("shop"));
    }

    #[test]
    fn remembering_again_moves_it_first() {
        let (dir, state) = setup();
        let a = known(&dir, &state, "a", "A");
        known(&dir, &state, "b", "B");
        assert_eq!(names(&state), ["B", "A"]);
        remember(&state, &a, "A").unwrap();
        assert_eq!(names(&state), ["A", "B"]);
    }

    #[test]
    fn keeps_200() {
        let (dir, state) = setup();
        for i in 0..205 {
            let root = dir.path().join(format!("c{i}"));
            remember(&state, &root, &format!("C{i}")).unwrap();
        }
        let names = names(&state);
        assert_eq!(names.len(), 200);
        assert_eq!(names[0], "C204");
    }

    #[test]
    fn forgets_only_that_one() {
        let (dir, state) = setup();
        let a = known(&dir, &state, "a", "A");
        known(&dir, &state, "b", "B");
        forget(&state, &a).unwrap();
        assert_eq!(names(&state), ["B"]);
    }

    #[test]
    fn an_unreadable_file_starts_empty() {
        let (dir, state) = setup();
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("collections.json"), "not json").unwrap();
        fs::write(state.join("recent.json"), "not json").unwrap();
        assert_eq!(Known::load(&state).collections(), []);
        known(&dir, &state, "a", "A");
        assert_eq!(names(&state), ["A"]);
    }

    #[test]
    fn a_list_that_cant_be_read_is_not_replaced() {
        let (dir, state) = setup();
        let root = create(&dir, "shop", "Shop API");
        let file = state.join("collections.json");
        fs::create_dir_all(&file).unwrap();
        assert!(remember(&state, &root, "Shop API").is_err());
        assert!(forget(&state, &root).is_err());
        assert!(file.is_dir());
    }

    #[test]
    fn a_list_that_isnt_text_starts_afresh() {
        let (dir, state) = setup();
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("collections.json"), [0xff, 0xfe]).unwrap();
        known(&dir, &state, "a", "A");
        assert_eq!(names(&state), ["A"]);
    }

    #[test]
    fn remembers_the_real_path_of_one_with_dots() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        fs::create_dir(dir.path().join("x")).unwrap();
        remember(&state, &dir.path().join("x/../shop"), "Shop API").unwrap();
        let loaded = Known::load(&state);
        assert_eq!(loaded.collections().len(), 1);
        assert_eq!(
            loaded.collections()[0].path,
            fs::canonicalize(root).unwrap()
        );
    }

    #[test]
    fn forgets_one_whose_folder_is_gone() {
        let (dir, state) = setup();
        let root = known(&dir, &state, "shop", "Shop API");
        fs::remove_dir_all(&root).unwrap();
        forget(&state, &root).unwrap();
        assert_eq!(Known::load(&state).collections(), []);
    }

    #[test]
    fn name_of_matches_open() {
        let (dir, _state) = setup();
        for (folder, format) in [
            ("butter", Format::Butter),
            ("bru", Format::Bru),
            ("yml", Format::OpenCollection),
        ] {
            let root = dir.path().join(folder);
            Collection::create(&root, "Shop API", format).unwrap();
            let opened = Collection::open(&root).unwrap();
            assert_eq!(Collection::name_of(&root), Some(opened.name), "{folder}");
        }
        // Without a name of its own, a collection has its folder's.
        let unnamed = dir.path().join("unnamed");
        fs::create_dir(&unnamed).unwrap();
        fs::write(unnamed.join("bruno.json"), "{}").unwrap();
        assert_eq!(Collection::name_of(&unnamed), Some("unnamed".to_owned()));
        assert_eq!(Collection::name_of(dir.path()), None);
    }
}
