//! The recently opened collections, kept in `recent.json` in Butter's state
//! folder. This file is Butter's own bookkeeping: if it can't be read, the
//! list starts empty and is rewritten on the next open.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;

/// How many collections the list remembers.
const LIMIT: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentCollection {
    pub path: PathBuf,
    /// The collection's name when it was last opened.
    pub name: String,
    /// The environment chosen last time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Recent {
    collections: Vec<RecentCollection>,
    #[serde(skip)]
    file: Option<PathBuf>,
}

impl Recent {
    pub fn load() -> Self {
        match paths::state_dir() {
            Some(dir) => Self::load_from(dir.join("recent.json")),
            None => Self::default(),
        }
    }

    fn load_from(file: PathBuf) -> Self {
        let mut recent = match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Recent>(&text).unwrap_or_else(|err| {
                log::warn!("ignoring {}: {err}", file.display());
                Recent::default()
            }),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    log::warn!("can't read {}: {err}", file.display());
                }
                Recent::default()
            }
        };
        recent.collections.truncate(LIMIT);
        recent.file = Some(file);
        recent
    }

    /// Most recent first.
    pub fn collections(&self) -> &[RecentCollection] {
        &self.collections
    }

    /// The folder of the collection opened last, if it is still there.
    pub fn last(&self) -> Option<&Path> {
        let last = self.collections.first()?.path.as_path();
        last.exists().then_some(last)
    }

    /// Puts the collection at the top of the list.
    pub fn add(&mut self, path: &Path, name: &str) {
        let environment = self.environment(path).map(str::to_owned);
        self.collections.retain(|c| c.path != path);
        self.collections.insert(
            0,
            RecentCollection {
                path: path.to_owned(),
                name: name.to_owned(),
                environment,
            },
        );
        self.collections.truncate(LIMIT);
    }

    /// The environment chosen last time for the collection at `path`.
    pub fn environment(&self, path: &Path) -> Option<&str> {
        self.collections
            .iter()
            .find(|c| c.path == path)
            .and_then(|c| c.environment.as_deref())
    }

    /// Remembers the environment chosen for the collection at `path`.
    pub fn set_environment(&mut self, path: &Path, environment: Option<&str>) {
        if let Some(c) = self.collections.iter_mut().find(|c| c.path == path) {
            c.environment = environment.map(str::to_owned);
        }
    }

    pub fn remove(&mut self, path: &Path) {
        self.collections.retain(|c| c.path != path);
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let mut text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        text.push('\n');
        paths::write_atomic(file, text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(recent: &Recent) -> Vec<&str> {
        recent
            .collections()
            .iter()
            .map(|c| c.name.as_str())
            .collect()
    }

    #[test]
    fn newest_first_without_duplicates() {
        let mut recent = Recent::default();
        recent.add(Path::new("/a"), "A");
        recent.add(Path::new("/b"), "B");
        recent.add(Path::new("/a"), "A renamed");
        assert_eq!(names(&recent), ["A renamed", "B"]);
    }

    #[test]
    fn keeps_at_most_the_limit() {
        let mut recent = Recent::default();
        for i in 0..LIMIT + 5 {
            recent.add(&PathBuf::from(format!("/c{i}")), &format!("C{i}"));
        }
        assert_eq!(recent.collections().len(), LIMIT);
        assert_eq!(recent.collections()[0].name, format!("C{}", LIMIT + 4));
    }

    #[test]
    fn the_chosen_environment_is_kept_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        let mut recent = Recent::load_from(file.clone());
        recent.add(Path::new("/a"), "A");
        recent.add(Path::new("/b"), "B");
        recent.set_environment(Path::new("/a"), Some("Staging"));
        recent.add(Path::new("/a"), "A");
        recent.save().unwrap();
        let loaded = Recent::load_from(file);
        assert_eq!(loaded.environment(Path::new("/a")), Some("Staging"));
        assert_eq!(loaded.environment(Path::new("/b")), None);
    }

    #[test]
    fn remove_drops_only_that_path() {
        let mut recent = Recent::default();
        recent.add(Path::new("/a"), "A");
        recent.add(Path::new("/b"), "B");
        recent.remove(Path::new("/a"));
        assert_eq!(names(&recent), ["B"]);
    }

    #[test]
    fn saves_and_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state/recent.json");
        let mut recent = Recent::load_from(file.clone());
        recent.add(Path::new("/srv/shop"), "Shop");
        recent.save().unwrap();
        let loaded = Recent::load_from(file);
        assert_eq!(names(&loaded), ["Shop"]);
        assert_eq!(loaded.collections()[0].path, Path::new("/srv/shop"));
    }

    #[test]
    fn unreadable_file_starts_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("recent.json");
        fs::write(&file, "not json").unwrap();
        let mut recent = Recent::load_from(file.clone());
        assert_eq!(recent.collections(), []);
        recent.add(Path::new("/x"), "X");
        recent.save().unwrap();
        assert!(fs::read_to_string(file).unwrap().contains("\"X\""));
    }
}
