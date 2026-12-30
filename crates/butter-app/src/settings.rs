//! User settings, kept in `settings.json` in Butter's settings folder.
//!
//! Only the keys Butter changes are rewritten: anything else in the file,
//! including keys from newer versions, is kept as it is. A file that can't be
//! read is never overwritten, so a typo doesn't cost the user their settings.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::paths;
use crate::zoom::Zoom;

/// Light or dark, or whatever the desktop uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    /// Follow the desktop's light or dark preference, live.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    /// The next one in the order System, Light, Dark.
    pub fn next(self) -> Self {
        match self {
            Appearance::System => Appearance::Light,
            Appearance::Light => Appearance::Dark,
            Appearance::Dark => Appearance::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }
}

/// How open requests are shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabMode {
    /// Every request opened gets a tab.
    #[default]
    Tabs,
    /// A single click shows the request in a preview tab that the next click
    /// replaces; editing it, or a double click, keeps it.
    Preview,
    /// One request at a time, with Back and Forward. Unsaved edits are kept.
    None,
}

/// Whether the interface animates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Motion {
    /// Follow the desktop's preference for reduced motion, live.
    #[default]
    System,
    /// Everything appears and moves at once.
    Reduced,
    Full,
}

impl Motion {
    pub fn label(self) -> &'static str {
        match self {
            Motion::System => "System",
            Motion::Reduced => "Reduced",
            Motion::Full => "Full",
        }
    }
}

/// A settings file that couldn't be used.
#[derive(Debug)]
pub struct SettingsError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", paths::display_path(&self.path), self.message)
    }
}

#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each setting is an independent switch"
)]
pub struct Settings {
    /// The theme's name.
    pub theme: String,
    pub appearance: Appearance,
    pub tab_mode: TabMode,
    pub motion: Motion,
    pub zoom: Zoom,
    /// Whether the chosen environment's colour runs along the header.
    pub environment_line: bool,
    /// Vim keys in the code editors.
    pub vim_mode: bool,
    /// Whether the requests sent are kept on this machine.
    pub keep_history: bool,
    /// Whether requests copied as code have their variables filled in.
    pub copy_fills_variables: bool,
    /// Whether script editors use the language servers installed.
    pub language_servers: bool,
    /// Whether Butter looks for a newer version when it starts.
    pub check_for_updates: bool,
    /// Where the settings live; `None` when there is no home folder.
    path: Option<PathBuf>,
    /// The file as read, to write back with only our keys changed.
    raw: Map<String, Value>,
    /// False when the file exists but couldn't be read: it is left alone.
    writable: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: crate::theme::DEFAULT_THEME.to_owned(),
            appearance: Appearance::default(),
            tab_mode: TabMode::default(),
            motion: Motion::default(),
            zoom: Zoom::default(),
            environment_line: true,
            vim_mode: false,
            keep_history: true,
            copy_fills_variables: true,
            language_servers: true,
            check_for_updates: false,
            path: None,
            raw: Map::new(),
            writable: false,
        }
    }
}

impl Settings {
    /// Reads the user's settings. Problems are returned beside the defaults
    /// so the app can still start.
    pub fn load() -> (Self, Option<SettingsError>) {
        match paths::config_dir() {
            Some(dir) => Self::load_from(&dir.join("settings.json")),
            None => (Self::default(), None),
        }
    }

    fn load_from(path: &Path) -> (Self, Option<SettingsError>) {
        let mut settings = Settings {
            path: Some(path.to_owned()),
            writable: true,
            ..Settings::default()
        };
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return (settings, None),
            Err(err) => return (settings.read_only(), Some(error(path, err.to_string()))),
        };
        let raw = match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            Ok(_) => {
                let err = error(path, "expected a JSON object".to_owned());
                return (settings.read_only(), Some(err));
            }
            Err(err) => return (settings.read_only(), Some(error(path, err.to_string()))),
        };
        let mut problems = Vec::new();
        read_key(
            &raw,
            "theme",
            "a theme's name",
            &mut settings.theme,
            &mut problems,
        );
        read_key(
            &raw,
            "appearance",
            "\"system\", \"light\" or \"dark\"",
            &mut settings.appearance,
            &mut problems,
        );
        read_key(
            &raw,
            "tabMode",
            "\"tabs\", \"preview\" or \"none\"",
            &mut settings.tab_mode,
            &mut problems,
        );
        read_key(
            &raw,
            "motion",
            "\"system\", \"reduced\" or \"full\"",
            &mut settings.motion,
            &mut problems,
        );
        read_key(
            &raw,
            "zoom",
            "a whole number from 50 to 200",
            &mut settings.zoom,
            &mut problems,
        );
        read_key(
            &raw,
            "environmentLine",
            "true or false",
            &mut settings.environment_line,
            &mut problems,
        );
        read_key(
            &raw,
            "vimMode",
            "true or false",
            &mut settings.vim_mode,
            &mut problems,
        );
        read_key(
            &raw,
            "keepHistory",
            "true or false",
            &mut settings.keep_history,
            &mut problems,
        );
        read_key(
            &raw,
            "copyFillsVariables",
            "true or false",
            &mut settings.copy_fills_variables,
            &mut problems,
        );
        read_key(
            &raw,
            "languageServers",
            "true or false",
            &mut settings.language_servers,
            &mut problems,
        );
        read_key(
            &raw,
            "checkForUpdates",
            "true or false",
            &mut settings.check_for_updates,
            &mut problems,
        );
        settings.raw = raw;
        let problem = (!problems.is_empty()).then(|| error(path, problems.join("; ")));
        (settings, problem)
    }

    fn read_only(mut self) -> Self {
        self.writable = false;
        self
    }

    /// Saves the settings Butter manages, keeping every other key.
    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = self.path.as_ref().filter(|_| self.writable) else {
            return Ok(());
        };
        self.raw
            .insert("theme".to_owned(), Value::String(self.theme.clone()));
        self.raw.insert(
            "appearance".to_owned(),
            serde_json::to_value(self.appearance).map_err(io::Error::other)?,
        );
        self.raw.insert(
            "tabMode".to_owned(),
            serde_json::to_value(self.tab_mode).map_err(io::Error::other)?,
        );
        self.raw.insert(
            "motion".to_owned(),
            serde_json::to_value(self.motion).map_err(io::Error::other)?,
        );
        self.raw
            .insert("zoom".to_owned(), Value::from(u16::from(self.zoom)));
        self.raw.insert(
            "environmentLine".to_owned(),
            Value::Bool(self.environment_line),
        );
        self.raw
            .insert("vimMode".to_owned(), Value::Bool(self.vim_mode));
        self.raw
            .insert("keepHistory".to_owned(), Value::Bool(self.keep_history));
        self.raw.insert(
            "copyFillsVariables".to_owned(),
            Value::Bool(self.copy_fills_variables),
        );
        self.raw.insert(
            "languageServers".to_owned(),
            Value::Bool(self.language_servers),
        );
        self.raw.insert(
            "checkForUpdates".to_owned(),
            Value::Bool(self.check_for_updates),
        );
        let mut text = serde_json::to_string_pretty(&self.raw).map_err(io::Error::other)?;
        text.push('\n');
        paths::write_atomic(path, text.as_bytes())
    }
}

/// Reads one setting, keeping the default and noting a problem when the
/// value isn't one of the allowed ones.
fn read_key<T: for<'de> Deserialize<'de>>(
    raw: &Map<String, Value>,
    key: &str,
    allowed: &str,
    into: &mut T,
    problems: &mut Vec<String>,
) {
    if let Some(value) = raw.get(key) {
        match T::deserialize(value) {
            Ok(v) => *into = v,
            Err(_) => problems.push(format!("\"{key}\" must be {allowed}, not {value}")),
        }
    }
}

fn error(path: &Path, message: String) -> SettingsError {
    SettingsError {
        path: path.to_owned(),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn missing_file_gives_defaults_and_is_created_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("butter/settings.json");
        let (mut settings, problem) = Settings::load_from(&path);
        assert!(problem.is_none());
        assert_eq!(settings.appearance, Appearance::System);
        settings.appearance = Appearance::Dark;
        settings.save().unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\n  \"theme\": \"Butter\",\n  \"appearance\": \"dark\",\n  \"tabMode\": \"tabs\",\n  \"motion\": \"system\",\n  \"zoom\": 100,\n  \"environmentLine\": true,\n  \"vimMode\": false,\n  \"keepHistory\": true,\n  \"copyFillsVariables\": true,\n  \"languageServers\": true,\n  \"checkForUpdates\": false\n}\n"
        );
    }

    #[test]
    fn vim_mode_is_off_unless_switched_on() {
        let (_dir, path) = file(r#"{ "vimMode": true }"#);
        assert!(Settings::load_from(&path).0.vim_mode);
        let (_dir, path) = file(r#"{ "vimMode": "yes" }"#);
        let (settings, problem) = Settings::load_from(&path);
        assert!(!settings.vim_mode);
        assert!(problem.unwrap().message.contains("true or false"));
    }

    #[test]
    fn history_is_kept_unless_switched_off() {
        let (_dir, path) = file("{}");
        assert!(Settings::load_from(&path).0.keep_history);
        let (_dir, path) = file(r#"{ "keepHistory": false }"#);
        let (mut settings, problem) = Settings::load_from(&path);
        assert!(!settings.keep_history && problem.is_none());
        settings.save().unwrap();
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""keepHistory": false"#)
        );
    }

    #[test]
    fn unknown_keys_survive_a_save() {
        let (_dir, path) = file(r#"{ "future": { "x": 1 }, "appearance": "light" }"#);
        let (mut settings, problem) = Settings::load_from(&path);
        assert!(problem.is_none());
        assert_eq!(settings.appearance, Appearance::Light);
        settings.appearance = Appearance::System;
        settings.save().unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved["future"]["x"], 1);
        assert_eq!(saved["appearance"], "system");
    }

    #[test]
    fn broken_file_is_reported_and_never_overwritten() {
        let (_dir, path) = file("{ \"appearance\": ");
        let (mut settings, problem) = Settings::load_from(&path);
        assert!(problem.unwrap().message.contains("EOF"));
        settings.appearance = Appearance::Dark;
        settings.save().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ \"appearance\": ");
    }

    #[test]
    fn the_zoom_is_kept_and_checked() {
        let (_dir, path) = file(r#"{ "zoom": 125 }"#);
        let (mut settings, problem) = Settings::load_from(&path);
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(u16::from(settings.zoom), 125);
        settings.zoom = settings.zoom.larger().unwrap();
        settings.save().unwrap();
        assert_eq!(u16::from(Settings::load_from(&path).0.zoom), 150);
        for bad in ["5", "1000", "\"big\"", "1.5"] {
            let (_dir, path) = file(&format!(r#"{{ "zoom": {bad} }}"#));
            let (settings, problem) = Settings::load_from(&path);
            assert!(settings.zoom.is_default());
            let message = problem.unwrap().message;
            assert!(message.contains("from 50 to 200"), "{message}");
        }
    }

    #[test]
    fn bad_appearance_is_reported_and_defaults() {
        let (_dir, path) = file(r#"{ "appearance": "purple" }"#);
        let (settings, problem) = Settings::load_from(&path);
        assert_eq!(settings.appearance, Appearance::System);
        let message = problem.unwrap().message;
        assert!(message.contains("\"purple\""), "{message}");
    }

    #[test]
    fn tab_mode_is_read_and_bad_values_are_reported() {
        let (_dir, path) = file(r#"{ "tabMode": "preview" }"#);
        assert_eq!(Settings::load_from(&path).0.tab_mode, TabMode::Preview);
        let (_dir, path) = file(r#"{ "tabMode": "stacked", "appearance": "pink" }"#);
        let (settings, problem) = Settings::load_from(&path);
        assert_eq!(settings.tab_mode, TabMode::Tabs);
        let message = problem.unwrap().message;
        assert!(
            message.contains("\"stacked\"") && message.contains("\"pink\""),
            "{message}"
        );
    }

    #[test]
    fn motion_is_read_and_bad_values_are_reported() {
        let (_dir, path) = file(r#"{ "motion": "reduced" }"#);
        assert_eq!(Settings::load_from(&path).0.motion, Motion::Reduced);
        let (_dir, path) = file(r#"{ "motion": "none" }"#);
        let (settings, problem) = Settings::load_from(&path);
        assert_eq!(settings.motion, Motion::System);
        let message = problem.unwrap().message;
        assert!(message.contains("\"reduced\""), "{message}");
    }

    #[test]
    fn appearance_cycles_through_all_three() {
        let mut a = Appearance::System;
        let mut seen = Vec::new();
        for _ in 0..3 {
            seen.push(a);
            a = a.next();
        }
        assert_eq!(a, Appearance::System);
        assert_eq!(
            seen,
            [Appearance::System, Appearance::Light, Appearance::Dark]
        );
    }
}
