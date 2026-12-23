//! Editing a folder's or the collection's settings file and saving only what
//! changed: the headers, variables, auth and docs that the requests inside
//! inherit.
//!
//! Scripts are saved too: in `.butter` collections to their files beside the
//! settings file (`collection.pre.js`, `folder.test.js`, …), in `.bru` files
//! as blocks, and in OpenCollection files under `request.scripts`.

use std::path::{Path, PathBuf};

use toml_edit::DocumentMut;

use super::apply::{auth_mode, bru_auth, copy_parts, insert_bru_block, sync_pairs, sync_text};
use super::request_file::{Doc, RequestFile};
use super::{Collection, FileError, Format, bru_map, butter_map, oc_map};
use crate::bru::{Block, Document};
use crate::butter;
use crate::model::{Auth, Defaults};

/// The settings of a folder, or of the whole collection, opened for editing.
#[derive(Debug, Clone)]
pub struct SettingsFile {
    file: RequestFile,
    /// The folder, relative to the collection root; empty for the collection.
    dir: PathBuf,
}

impl SettingsFile {
    /// Opens the settings of the folder `dir` (relative to the collection
    /// root), or of the collection itself when `dir` is empty. A folder
    /// without a settings file gets one when its settings are first saved.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid.
    pub fn open(collection: &Collection, dir: &Path) -> Result<Self, FileError> {
        let format = collection.format;
        let at_root = dir.as_os_str().is_empty();
        let name = if at_root {
            format.collection_file()
        } else {
            format.folder_file()
        };
        let path = collection.root.join(dir).join(name);
        let file = if path.exists() {
            RequestFile::open(path)?
        } else {
            let text = if at_root {
                String::new()
            } else {
                let folder_name = dir
                    .file_name()
                    .map_or_default(|n| n.to_string_lossy().into_owned());
                let seq = match collection.find(dir) {
                    Some(super::Node::Folder(folder)) => folder.seq,
                    _ => None,
                };
                new_folder_file(format, &folder_name, seq)
            };
            RequestFile::unsaved(path, &text)?
        };
        Ok(Self {
            file,
            dir: dir.to_path_buf(),
        })
    }

    /// The settings file of a folder that was just written with `text`, for
    /// setting its defaults.
    pub(super) fn written(path: PathBuf, dir: &Path, text: &str) -> Result<Self, FileError> {
        Ok(Self {
            file: RequestFile::unsaved(path, text)?,
            dir: dir.to_path_buf(),
        })
    }

    /// Where the file is, or will be once saved.
    pub fn path(&self) -> &Path {
        self.file.path()
    }

    /// Whether these are the collection's settings rather than a folder's.
    pub fn is_collection(&self) -> bool {
        self.dir.as_os_str().is_empty()
    }

    /// The auth requests get when the file names none: a folder passes on
    /// its parent's, the collection uses none.
    fn default_auth(&self) -> Auth {
        if self.is_collection() {
            Auth::None
        } else {
            Auth::Inherit
        }
    }

    /// The settings as they currently stand, including unsaved edits.
    pub fn defaults(&self) -> Defaults {
        let default_auth = self.default_auth();
        match &self.file.doc {
            Doc::Bru(doc) => bru_map::defaults(doc, auth_mode(&default_auth)),
            Doc::Yaml(doc) => oc_map::defaults(doc, &mut oc_map::Reader::new(), default_auth),
            Doc::Butter(_) => {
                let mut defaults = match self.file.butter_parsed() {
                    Some(parsed) => {
                        let mut reader = butter_map::Reader::new(parsed.raw());
                        butter_map::defaults(&parsed, &mut reader, default_auth)
                    }
                    None => Defaults {
                        auth: default_auth,
                        ..Defaults::default()
                    },
                };
                (
                    [
                        defaults.script_pre_request,
                        defaults.script_post_response,
                        defaults.tests,
                    ],
                    defaults.python,
                ) = super::request_file::split_scripts(self.file.butter_scripts());
                defaults
            }
        }
    }

    /// Makes the file hold `defaults`' headers, variables, auth, docs and
    /// scripts, rewriting only the parts that differ. Call [`SettingsFile::save`] to
    /// write it.
    ///
    /// # Panics
    ///
    /// Never: the file written out in full, which parts are copied from, is
    /// always valid TOML.
    pub fn set_defaults(&mut self, defaults: &Defaults) {
        let old = self.defaults();
        let is_collection = self.is_collection();
        match &mut self.file.doc {
            Doc::Bru(doc) => bru(doc, &old, defaults),
            Doc::Yaml(_) => {
                // Only the settings differ between the two; the name and
                // position written here are the same placeholder in both.
                let value = |d: &Defaults| {
                    if is_collection {
                        oc_map::collection_value("", d)
                    } else {
                        oc_map::folder_value("", None, d)
                    }
                };
                let (old, new) = (value(&old), value(defaults));
                self.file
                    .edit_yaml(|doc| doc.update(&[] as &[&str], &old, &new));
            }
            Doc::Butter(file) => {
                let doc = file.document_mut();
                let text = if is_collection {
                    butter::write::collection("", defaults)
                } else {
                    butter::write::folder("", None, defaults)
                };
                let canonical: DocumentMut = text.parse().expect("Butter writes valid TOML");
                copy_parts(
                    doc,
                    &canonical,
                    &[
                        ("headers", old.headers != defaults.headers),
                        ("vars", old.vars_pre_request != defaults.vars_pre_request),
                        (
                            "captures",
                            old.vars_post_response != defaults.vars_post_response,
                        ),
                        ("docs", old.docs != defaults.docs),
                        ("auth", old.auth != defaults.auth),
                    ],
                );
                self.file.scripts = Some(super::request_file::scripts_of(
                    [
                        defaults.script_pre_request.as_ref(),
                        defaults.script_post_response.as_ref(),
                        defaults.tests.as_ref(),
                    ],
                    &defaults.python,
                ));
            }
        }
    }

    /// The file's text, with unsaved edits.
    pub(super) fn text(&self) -> String {
        self.file.doc.to_string()
    }

    /// Whether there are edits that haven't been saved.
    pub fn is_modified(&self) -> bool {
        self.file.is_modified()
    }

    /// Writes the file if it has unsaved edits, creating it if needed and
    /// never leaving it half-written.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&mut self) -> Result<(), FileError> {
        self.file.save()
    }
}

/// A new folder settings file naming the folder.
pub(super) fn new_folder_file(format: Format, name: &str, seq: Option<u32>) -> String {
    match format {
        Format::Butter => butter::write::folder(
            name,
            seq,
            &Defaults {
                auth: Auth::Inherit,
                ..Defaults::default()
            },
        ),
        Format::Bru => {
            let mut doc = Document::new();
            let mut meta = Block::dict("meta");
            if let Some(dict) = meta.as_dict_mut() {
                dict.set("name", name);
                if let Some(seq) = seq {
                    dict.set("seq", &seq.to_string());
                }
            }
            doc.push_block(meta);
            doc.to_string()
        }
        Format::OpenCollection => oc_map::text(&oc_map::folder_value(
            name,
            seq,
            &Defaults {
                auth: Auth::Inherit,
                ..Defaults::default()
            },
        )),
    }
}

fn bru(doc: &mut Document, old: &Defaults, new: &Defaults) {
    let lists = [
        ("headers", &old.headers, &new.headers),
        (
            "vars:pre-request",
            &old.vars_pre_request,
            &new.vars_pre_request,
        ),
        (
            "vars:post-response",
            &old.vars_post_response,
            &new.vars_post_response,
        ),
    ];
    for (block, old, new) in lists {
        if old != new {
            sync_pairs(doc, block, new);
        }
    }
    if old.auth != new.auth {
        // Settings files name their auth in an `auth { mode: … }` block.
        if auth_mode(&old.auth) != auth_mode(&new.auth) {
            if doc.block("auth").is_none() {
                insert_bru_block(doc, Block::dict("auth"));
            }
            if let Some(dict) = doc.block_mut("auth").and_then(Block::as_dict_mut) {
                dict.set("mode", auth_mode(&new.auth));
            }
        }
        bru_auth(doc, &new.auth);
    }
    let texts = [
        (
            "script:pre-request",
            &old.script_pre_request,
            &new.script_pre_request,
        ),
        (
            "script:post-response",
            &old.script_post_response,
            &new.script_post_response,
        ),
        ("tests", &old.tests, &new.tests),
        ("docs", &old.docs, &new.docs),
    ];
    for (block, old, new) in texts {
        if old != new {
            sync_text(doc, block, new.as_deref().unwrap_or_default());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::model::KeyValue;

    fn fixture(name: &str) -> (tempfile::TempDir, PathBuf) {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/collections")
            .join(name);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(name);
        copy(&src, &root);
        (dir, root)
    }

    fn copy(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// Edits the settings of `dir` in a copy of the fixture collection and
    /// returns the file before and after.
    fn edit(
        collection: &str,
        dir: &str,
        change: impl FnOnce(&mut Defaults),
    ) -> (Option<String>, String) {
        let (_tmp, root) = fixture(collection);
        let collection = Collection::open(&root).unwrap();
        let mut file = SettingsFile::open(&collection, Path::new(dir)).unwrap();
        let before = fs::read_to_string(file.path()).ok();
        let mut defaults = file.defaults();
        change(&mut defaults);
        file.set_defaults(&defaults);
        file.save().unwrap();
        let after = fs::read_to_string(file.path()).unwrap_or_default();
        (before, after)
    }

    fn changed_lines(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
        let b: Vec<&str> = before.lines().collect();
        let a: Vec<&str> = after.lines().collect();
        let removed = b
            .iter()
            .filter(|l| !a.contains(l))
            .map(ToString::to_string)
            .collect();
        let added = a
            .iter()
            .filter(|l| !b.contains(l))
            .map(ToString::to_string)
            .collect();
        (removed, added)
    }

    #[test]
    fn nothing_changed_writes_nothing() {
        for (collection, dir) in [
            ("shop", ""),
            ("shop", "orders"),
            ("shop-butter", ""),
            ("shop-butter", "orders"),
        ] {
            let (before, after) = edit(collection, dir, |_| {});
            assert_eq!(
                before.as_deref(),
                Some(after.as_str()),
                "{collection}/{dir}"
            );
        }
    }

    #[test]
    fn a_header_value_is_one_line() {
        for collection in ["shop", "shop-butter"] {
            let (before, after) = edit(collection, "", |d| {
                d.headers[0].value = "application/xml".into();
            });
            let (removed, added) = changed_lines(&before.unwrap(), &after);
            assert_eq!(removed.len(), 1, "{collection}: {removed:?}");
            assert_eq!(added.len(), 1, "{collection}: {added:?}");
            assert!(added[0].contains("application/xml"));
        }
    }

    #[test]
    fn auth_changes_and_back_to_inherit() {
        for collection in ["shop", "shop-butter"] {
            let (_, after) = edit(collection, "orders", |d| {
                d.auth = Auth::ApiKey {
                    key: "X-Key".into(),
                    value: "{{key}}".into(),
                    placement: crate::model::ApiKeyPlacement::Header,
                };
            });
            assert!(after.contains("X-Key"), "{collection}:\n{after}");
            let (_, after) = edit(collection, "orders", |d| d.auth = Auth::Inherit);
            if collection == "shop" {
                assert!(after.contains("mode: inherit"), "{after}");
            } else {
                assert!(!after.contains("[auth]"), "{after}");
            }
        }
    }

    #[test]
    fn a_folder_without_settings_gets_a_file_when_saved() {
        for (collection, file) in [("shop", "folder.bru"), ("shop-butter", "folder.butter")] {
            let (tmp, root) = fixture(collection);
            let dir = root.join("auth");
            let settings = dir.join(file);
            let _ = fs::remove_file(&settings);
            let loaded = Collection::open(&root).unwrap();
            let mut opened = SettingsFile::open(&loaded, Path::new("auth")).unwrap();
            // Opening and saving without edits makes no file.
            opened.save().unwrap();
            assert!(!settings.exists());
            let mut defaults = opened.defaults();
            assert_eq!(defaults.auth, Auth::Inherit);
            defaults.headers.push(KeyValue::new("X-Area", "auth"));
            opened.set_defaults(&defaults);
            opened.save().unwrap();
            let text = fs::read_to_string(&settings).unwrap();
            assert!(text.contains("X-Area"), "{text}");
            // Still read as the same folder, with the header.
            let again = Collection::open(&root).unwrap();
            let Some(super::super::Node::Folder(folder)) = again.find(Path::new("auth")) else {
                panic!("the folder is gone");
            };
            assert_eq!(folder.name, "auth");
            assert_eq!(folder.defaults.headers, [KeyValue::new("X-Area", "auth")]);
            drop(tmp);
        }
    }

    #[test]
    fn docs_and_vars_of_the_collection() {
        for collection in ["shop", "shop-butter"] {
            let (_, after) = edit(collection, "", |d| {
                d.docs = Some("New docs.".into());
                d.vars_pre_request.push(KeyValue::new("region", "eu"));
            });
            assert!(after.contains("New docs."), "{after}");
            assert!(after.contains("region"), "{after}");
            let (_, after) = edit(collection, "", |d| d.docs = None);
            assert!(!after.contains("docs"), "{after}");
        }
    }
}
