//! Where Butter keeps its own files, following the XDG base directories.
//!
//! Settings go under `$XDG_CONFIG_HOME/butter` (default `~/.config/butter`),
//! state such as the recent collections under `$XDG_STATE_HOME/butter`
//! (default `~/.local/state/butter`), and Butter's own Python environment
//! under `$XDG_DATA_HOME/butter` (default `~/.local/share/butter`). The
//! command line uses the same places.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// Where `path` is after what was at `old`, itself or a folder around it,
/// moved to `new`; `None` when it wasn't in there.
pub fn moved(path: &Path, old: &Path, new: &Path) -> Option<PathBuf> {
    let rest = path.strip_prefix(old).ok()?;
    // Joining nothing would leave a `/` at the end, which no file opens with.
    Some(if rest.as_os_str().is_empty() {
        new.to_owned()
    } else {
        new.join(rest)
    })
}

/// Butter's settings folder.
pub fn config_dir() -> Option<PathBuf> {
    base_dir("XDG_CONFIG_HOME", ".config")
}

/// Butter's state folder.
pub fn state_dir() -> Option<PathBuf> {
    base_dir("XDG_STATE_HOME", ".local/state")
}

/// Butter's data folder, for its own Python environment.
pub fn data_dir() -> Option<PathBuf> {
    base_dir("XDG_DATA_HOME", ".local/share")
}

/// Where the answers about running collections' Python scripts are kept.
pub fn python_trust_file() -> Option<PathBuf> {
    state_dir().map(|d| d.join("python-trust.json"))
}

/// The Python settings for all collections.
pub fn python_defaults_file() -> Option<PathBuf> {
    config_dir().map(|d| d.join("python.json"))
}

#[cfg(not(test))]
fn base_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    resolve_base(std::env::var_os(var), std::env::var_os("HOME"), fallback)
        .map(|dir| dir.join("butter"))
}

/// In tests, never the user's own folders: none, or the folders under the
/// home given to [`use_test_home`] on the test's thread.
#[cfg(test)]
fn base_dir(_var: &str, fallback: &str) -> Option<PathBuf> {
    TEST_HOME.with_borrow(|home| home.as_ref().map(|h| h.join(fallback).join("butter")))
}

#[cfg(test)]
thread_local! {
    static TEST_HOME: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Makes the settings and state folders of this thread's test live under
/// `home`.
#[cfg(test)]
pub fn use_test_home(home: &Path) {
    TEST_HOME.set(Some(home.to_owned()));
}

/// The home given to [`use_test_home`] on this thread.
#[cfg(test)]
pub fn test_home() -> Option<PathBuf> {
    TEST_HOME.with_borrow(Clone::clone)
}

/// The XDG folder from its variable, or from `$HOME` when the variable is
/// unset, empty or relative (the spec says to ignore relative paths).
fn resolve_base(var: Option<OsString>, home: Option<OsString>, fallback: &str) -> Option<PathBuf> {
    var.map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|h| h.join(fallback))
        })
}

/// Writes `contents` to `path` through a temporary file and a rename, so a
/// crash never leaves a half-written file. Creates the folder if needed.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no folder"))?;
    fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.tmp{}", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// `path` with the home folder written as `~`, for display.
pub fn display_path(path: &Path) -> String {
    #[cfg(not(test))]
    let home = std::env::var_os("HOME").map(PathBuf::from);
    #[cfg(test)]
    let home = TEST_HOME.with_borrow(Clone::clone);
    tilde(path, home.as_deref())
}

fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_variable_wins_when_absolute() {
        let dir = resolve_base(
            Some("/xdg/config".into()),
            Some("/home/u".into()),
            ".config",
        );
        assert_eq!(dir, Some(PathBuf::from("/xdg/config")));
    }

    #[test]
    fn relative_or_missing_variable_falls_back_to_home() {
        for var in [None, Some(OsString::new()), Some("relative/dir".into())] {
            let dir = resolve_base(var, Some("/home/u".into()), ".local/state");
            assert_eq!(dir, Some(PathBuf::from("/home/u/.local/state")));
        }
    }

    #[test]
    fn no_home_and_no_variable_gives_nothing() {
        assert_eq!(resolve_base(None, None, ".config"), None);
        assert_eq!(
            resolve_base(None, Some("not/absolute".into()), ".config"),
            None
        );
    }

    #[test]
    fn home_is_shown_as_tilde() {
        let home = Path::new("/home/u");
        assert_eq!(
            tilde(Path::new("/home/u/api/shop"), Some(home)),
            "~/api/shop"
        );
        assert_eq!(tilde(Path::new("/home/u"), Some(home)), "~");
        assert_eq!(tilde(Path::new("/srv/api"), Some(home)), "/srv/api");
        assert_eq!(
            tilde(Path::new("/home/user2/x"), Some(home)),
            "/home/user2/x"
        );
    }

    #[test]
    fn atomic_write_creates_folders_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/settings.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["settings.json"]);
    }
}
