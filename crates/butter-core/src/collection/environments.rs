//! Making, renaming, copying and deleting environments.
//!
//! An environment is one file in the collection's `environments` folder, and
//! its name is the file name without the extension, so `Staging` is
//! `environments/Staging.butter`. Names keep their spelling and spaces; only
//! characters a file name can't hold on common systems are refused.
//!
//! Secret values live outside the collection and are keyed by environment
//! name, so a rename or copy has to take them along: see
//! [`crate::secrets::copy_environment`].

use std::fs;
use std::io;
use std::path::PathBuf;

use super::edit::EditError;
use super::{Collection, ENVIRONMENTS_DIR, EnvironmentFile, Format};
use crate::bru::{Block, Document};
use crate::model::Environment;

/// Characters an environment name can't have, as they can't be in a file
/// name on some system the collection may be checked out on.
const FORBIDDEN: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

impl Collection {
    /// The file of an environment, relative to the collection root.
    pub fn environment_file(&self, name: &str) -> PathBuf {
        PathBuf::from(ENVIRONMENTS_DIR).join(format!("{name}.{}", self.format.extension()))
    }

    /// Makes an empty environment. Returns its name as written.
    ///
    /// # Errors
    ///
    /// Returns an error when the name can't be used or is taken, or the file
    /// can't be written.
    pub fn create_environment(&self, name: &str) -> Result<String, EditError> {
        let name = self.free_environment_name(name, None)?;
        let text = match self.format {
            Format::Butter => String::new(),
            Format::Bru => {
                let mut doc = Document::new();
                doc.push_block(Block::dict("vars"));
                doc.to_string()
            }
            Format::OpenCollection => {
                super::oc_map::text(&super::oc_map::environment_value(&Environment {
                    name: name.clone(),
                    color: None,
                    variables: Vec::new(),
                }))
            }
        };
        let path = self.root.join(self.environment_file(&name));
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|source| EditError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        write_new(&path, &text)?;
        Ok(name)
    }

    /// Renames an environment's file. Returns the new name as written.
    ///
    /// # Errors
    ///
    /// Returns an error when the environment doesn't exist, the name can't
    /// be used or is taken, or the file can't be renamed.
    pub fn rename_environment(&self, old: &str, new: &str) -> Result<String, EditError> {
        let old = self.known_environment(old)?;
        let new = self.free_environment_name(new, Some(&old))?;
        if new != old {
            let from = self.root.join(self.environment_file(&old));
            let to = self.root.join(self.environment_file(&new));
            fs::rename(&from, &to).map_err(|source| EditError::Io { path: from, source })?;
            crate::specification::address::environment_changed(self, &old, Some(&new));
        }
        Ok(new)
    }

    /// Sets the colour an environment is told apart by, or takes it off.
    ///
    /// # Errors
    ///
    /// Returns an error when the environment doesn't exist, or its file can't
    /// be read or written.
    pub fn set_environment_color(&self, name: &str, color: Option<&str>) -> Result<(), EditError> {
        let name = self.known_environment(name)?;
        let mut file = EnvironmentFile::open(self.root.join(self.environment_file(&name)))?;
        let mut environment = file.environment();
        environment.color = color.and_then(Environment::color_from);
        file.set_environment(&environment);
        Ok(file.save()?)
    }

    /// Copies an environment as "<name> copy". Returns the copy's name.
    ///
    /// # Errors
    ///
    /// Returns an error when the environment doesn't exist or the file can't
    /// be copied.
    pub fn duplicate_environment(&self, name: &str) -> Result<String, EditError> {
        let name = self.known_environment(name)?;
        let base = format!("{name} copy");
        let mut copy = base.clone();
        let mut n = 1;
        let taken = self.environment_names();
        while taken.iter().any(|t| t.eq_ignore_ascii_case(&copy)) {
            n += 1;
            copy = format!("{base} {n}");
        }
        let from = self.root.join(self.environment_file(&name));
        let text = fs::read_to_string(&from).map_err(|source| EditError::Io {
            path: from.clone(),
            source,
        })?;
        write_new(&self.root.join(self.environment_file(&copy)), &text)?;
        Ok(copy)
    }

    /// Deletes an environment's file.
    ///
    /// # Errors
    ///
    /// Returns an error when the environment doesn't exist or the file can't
    /// be removed.
    pub fn delete_environment(&self, name: &str) -> Result<(), EditError> {
        let name = self.known_environment(name)?;
        let path = self.root.join(self.environment_file(&name));
        fs::remove_file(&path).map_err(|source| EditError::Io { path, source })?;
        crate::specification::address::environment_changed(self, &name, None);
        Ok(())
    }

    /// The name of an existing environment as its file spells it.
    fn known_environment(&self, name: &str) -> Result<String, EditError> {
        self.environment_names()
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(name))
            .ok_or_else(|| EditError::NotFound(self.environment_file(name)))
    }

    /// The names of the environments on disk now. These are read from the
    /// folder rather than taken from the loaded collection, so one made or
    /// renamed a moment ago counts before the collection is read again.
    fn environment_names(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.root.join(ENVIRONMENTS_DIR)) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == self.format.extension()))
            .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .collect()
    }

    /// `name`, trimmed, when it can name an environment: not empty, a single
    /// line, no characters a file name can't hold, not starting with a dot,
    /// and not taken (ignoring letter case) by another environment than
    /// `current`.
    fn free_environment_name(
        &self,
        name: &str,
        current: Option<&str>,
    ) -> Result<String, EditError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(EditError::EmptyName);
        }
        if name.contains(['\n', '\r']) {
            return Err(EditError::MultilineName);
        }
        if name.contains(FORBIDDEN) || name.chars().any(char::is_control) {
            return Err(EditError::BadCharacter);
        }
        if name.starts_with('.') {
            return Err(EditError::LeadingDot);
        }
        let taken = self.environment_names().iter().any(|n| {
            n.eq_ignore_ascii_case(name) && current.is_none_or(|c| !c.eq_ignore_ascii_case(n))
        });
        if taken {
            return Err(EditError::NameTaken(name.to_owned()));
        }
        Ok(name.to_owned())
    }
}

/// Writes a file that must not exist yet.
fn write_new(path: &std::path::Path, text: &str) -> Result<(), EditError> {
    let io_error = |source| EditError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io_error)?;
    io::Write::write_all(&mut file, text.as_bytes()).map_err(io_error)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn collection(format: Format) -> (tempfile::TempDir, Collection) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("api");
        Collection::create(&root, "API", format).unwrap();
        let collection = Collection::open(&root).unwrap();
        (dir, collection)
    }

    #[test]
    fn create_rename_duplicate_delete() {
        for format in [Format::Butter, Format::Bru] {
            let (_dir, c) = collection(format);
            assert_eq!(c.create_environment("  Staging EU ").unwrap(), "Staging EU");
            let c = Collection::open(&c.root).unwrap();
            assert_eq!(c.environments.len(), 1, "{format:?}");
            assert_eq!(c.environments[0].variables, []);
            assert!(c.root.join(c.environment_file("Staging EU")).is_file());

            assert_eq!(
                c.duplicate_environment("staging eu").unwrap(),
                "Staging EU copy"
            );
            let c = Collection::open(&c.root).unwrap();
            assert_eq!(
                c.duplicate_environment("Staging EU").unwrap(),
                "Staging EU copy 2"
            );
            let c = Collection::open(&c.root).unwrap();

            assert_eq!(
                c.rename_environment("Staging EU copy", "Production")
                    .unwrap(),
                "Production"
            );
            // Only the letter case changes: allowed, it is the same environment.
            assert_eq!(
                c.rename_environment("Staging EU", "staging eu").unwrap(),
                "staging eu"
            );
            let c = Collection::open(&c.root).unwrap();
            let names: Vec<&str> = c.environments.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["Production", "staging eu", "Staging EU copy 2"]);

            c.delete_environment("production").unwrap();
            let c = Collection::open(&c.root).unwrap();
            assert_eq!(c.environments.len(), 2);
        }
    }

    #[test]
    fn unusable_names_are_explained() {
        let (_dir, c) = collection(Format::Butter);
        c.create_environment("Local").unwrap();
        let c = Collection::open(&c.root).unwrap();
        let err = |name: &str| c.create_environment(name).unwrap_err().to_string();
        assert_eq!(err(" "), "the name is empty");
        assert_eq!(err("a\nb"), "the name has a line break");
        assert_eq!(err("a/b"), "the name can't have any of / \\ : * ? \" < > |");
        assert_eq!(err(".hidden"), "the name can't start with a dot");
        assert_eq!(err("LOCAL"), "there is already one named “LOCAL”");
        assert!(matches!(
            c.rename_environment("Nope", "X"),
            Err(EditError::NotFound(p)) if p == Path::new("environments/Nope.butter")
        ));
    }
}
