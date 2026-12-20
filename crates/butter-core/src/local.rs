//! A collection's settings for this machine only, kept in
//! `.butter/local.json` inside the collection, a folder Git is told to
//! ignore. They go with the folder but never into the repository.
//!
//! Keys this version of Butter doesn't know are kept as they are.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::secrets::{LOCAL_DIR, ensure_ignored};

const FILE: &str = "local.json";

/// A collection's per-machine settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSettings {
    /// Environments that ask before a request is sent with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    confirm_before_sending: Vec<String>,
    /// Keys of later versions, kept on save.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

impl LocalSettings {
    /// The file the settings of the collection in `root` are kept in.
    pub fn path(root: &Path) -> PathBuf {
        root.join(LOCAL_DIR).join(FILE)
    }

    /// Reads the settings of the collection in `root`. A missing file gives
    /// the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid, so it is
    /// never overwritten by mistake.
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = Self::path(root);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| format!("{} is not valid: {err}", path.display())),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("{}: {err}", path.display())),
        }
    }

    /// Writes the settings, creating `.butter` (and its `.gitignore`) when
    /// needed.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let dir = root.join(LOCAL_DIR);
        fs::create_dir_all(&dir)?;
        ensure_ignored(&dir)?;
        let mut text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        text.push('\n');
        crate::collection::request_file::write_atomically(&Self::path(root), &text)
    }

    /// Whether sending with this environment asks first.
    pub fn confirms(&self, environment: &str) -> bool {
        self.confirm_before_sending
            .iter()
            .any(|e| e.eq_ignore_ascii_case(environment))
    }

    pub fn set_confirms(&mut self, environment: &str, confirm: bool) {
        self.confirm_before_sending
            .retain(|e| !e.eq_ignore_ascii_case(environment));
        if confirm {
            self.confirm_before_sending.push(environment.to_owned());
            self.confirm_before_sending
                .sort_by_key(|e| e.to_lowercase());
        }
    }

    /// After an environment was renamed: its settings follow it.
    pub fn rename_environment(&mut self, old: &str, new: &str) {
        if self.confirms(old) {
            self.set_confirms(old, false);
            self.set_confirms(new, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(LocalSettings::load(root).unwrap(), LocalSettings::default());
        fs::create_dir_all(root.join(LOCAL_DIR)).unwrap();
        fs::write(
            LocalSettings::path(root),
            r#"{ "python": { "interpreter": "/usr/bin/python3" } }"#,
        )
        .unwrap();
        let mut settings = LocalSettings::load(root).unwrap();
        settings.set_confirms("Production", true);
        assert!(settings.confirms("production"));
        settings.rename_environment("production", "Live");
        assert!(!settings.confirms("Production") && settings.confirms("Live"));
        settings.save(root).unwrap();
        let text = fs::read_to_string(LocalSettings::path(root)).unwrap();
        assert!(
            text.contains("\"confirmBeforeSending\": [\n    \"Live\"\n  ]"),
            "{text}"
        );
        assert!(text.contains("/usr/bin/python3"), "{text}");
        assert!(root.join(LOCAL_DIR).join(".gitignore").is_file());
        assert_eq!(LocalSettings::load(root).unwrap(), settings);
    }

    #[test]
    fn a_broken_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        fs::write(LocalSettings::path(dir.path()), "{").unwrap();
        let err = LocalSettings::load(dir.path()).unwrap_err();
        assert!(err.contains("local.json is not valid"), "{err}");
    }
}
