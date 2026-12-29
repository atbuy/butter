//! Which Python runs a collection's Python scripts, and whether it may.
//!
//! Python scripts aren't sandboxed: they can read files, use the network
//! and start programs, as the user can. So Butter asks before running the
//! Python scripts of a collection for the first time, and keeps the answer
//! on this machine in a [`Trust`] file outside every collection, where a
//! collection can't answer for itself.
//!
//! The interpreter is a [`Choice`]: Butter's own virtual environment (the
//! default, made the first time it is needed, for packages scripts use
//! without touching the system's Python), the collection's `.venv`, the
//! system's Python, a pyenv version, a conda environment, or a path. One
//! choice can be set for all collections and another for one collection,
//! in its `.butter/local.json`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// The Python a collection's scripts run with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Choice {
    /// Butter's own virtual environment, made the first time it is needed.
    #[default]
    Butter,
    /// The `.venv` (or `venv`) folder of the collection, or of a folder
    /// above it.
    Project,
    /// `python3` (or `python`) on the `PATH`.
    System,
    /// A pyenv version; `None` for the one pyenv picks for the collection's
    /// folder, as `.python-version` says.
    Pyenv {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// A conda environment, by name; `base` for conda's own.
    Conda { env: String },
    /// An interpreter, by path; relative to the collection when relative.
    Path { path: PathBuf },
}

impl Choice {
    /// A short name, such as "Butter's environment" or "pyenv 3.12.4".
    pub fn label(&self) -> String {
        match self {
            Choice::Butter => "Butter's environment".to_owned(),
            Choice::Project => "The project's .venv".to_owned(),
            Choice::System => "The system's Python".to_owned(),
            Choice::Pyenv { version: None } => "pyenv".to_owned(),
            Choice::Pyenv {
                version: Some(version),
            } => format!("pyenv {version}"),
            Choice::Conda { env } => format!("conda {env}"),
            Choice::Path { path } => path.display().to_string(),
        }
    }
}

impl std::str::FromStr for Choice {
    type Err = String;

    /// Reads a choice as the command line gives it: `butter`, `project`,
    /// `system`, `pyenv` or `pyenv:VERSION`, `conda:ENV`, or a path.
    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        Ok(match text {
            "" => {
                return Err(
                    "name a Python: butter, project, system, pyenv[:VERSION], conda:ENV or a path"
                        .into(),
                );
            }
            "butter" => Choice::Butter,
            "project" => Choice::Project,
            "system" => Choice::System,
            "pyenv" => Choice::Pyenv { version: None },
            "conda" => return Err("name the conda environment, such as conda:base".into()),
            _ => {
                if let Some(version) = text.strip_prefix("pyenv:") {
                    Choice::Pyenv {
                        version: Some(version.trim().to_owned()).filter(|v| !v.is_empty()),
                    }
                } else if let Some(env) = text.strip_prefix("conda:") {
                    let env = env.trim();
                    if env.is_empty() {
                        return Err("name the conda environment, such as conda:base".into());
                    }
                    Choice::Conda {
                        env: env.to_owned(),
                    }
                } else {
                    Choice::Path { path: text.into() }
                }
            }
        })
    }
}

/// Butter's folder under an XDG base folder: from its variable, else under
/// the home folder.
fn xdg(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(fallback)))
        .map(|dir| dir.join("butter"))
}

/// Where the Python settings for all collections are kept:
/// `python.json` in Butter's settings folder.
pub fn defaults_file() -> Option<PathBuf> {
    xdg("XDG_CONFIG_HOME", ".config").map(|d| d.join("python.json"))
}

/// Butter's state folder.
pub(crate) fn state_dir() -> Option<PathBuf> {
    xdg("XDG_STATE_HOME", ".local/state")
}

/// Where the answers about running collections' Python scripts are kept:
/// `python-trust.json` in Butter's state folder.
pub fn trust_file() -> Option<PathBuf> {
    state_dir().map(|d| d.join("python-trust.json"))
}

/// Butter's data folder, for its own Python environment.
pub fn data_dir() -> Option<PathBuf> {
    xdg("XDG_DATA_HOME", ".local/share")
}

/// The setup for the collection at `root`: `choice` when one is given (as
/// on the command line), else the collection's own, else the one for all
/// collections.
pub fn setup_for(root: &Path, choice: Option<Choice>) -> Setup {
    let choice = choice
        .or_else(|| {
            crate::local::LocalSettings::load(root)
                .ok()
                .and_then(|local| local.python())
        })
        .or_else(|| {
            defaults_file()
                .and_then(|file| Defaults::load(&file).ok())
                .map(|d| d.interpreter)
        })
        .unwrap_or_default();
    Setup {
        choice,
        venv: butter_venv(&data_dir().unwrap_or_else(|| root.join(".butter"))),
    }
}

/// What a send needs to find its Python: the choice, and where Butter's own
/// environment lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Setup {
    pub choice: Choice,
    /// Butter's own virtual environment, for [`Choice::Butter`].
    pub venv: PathBuf,
}

/// Where Butter keeps its own virtual environment, under its data folder.
pub fn butter_venv(data_dir: &Path) -> PathBuf {
    data_dir.join("python").join("venv")
}

/// The interpreter inside a virtual environment.
pub fn venv_python(venv: &Path) -> PathBuf {
    if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    }
}

/// The settings for all collections, kept in Butter's settings folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Defaults {
    #[serde(default)]
    pub interpreter: Choice,
}

impl Defaults {
    /// Reads the file; a missing file gives the defaults.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be read or isn't valid.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("{} isn't valid: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{} can't be read: {e}", path.display())),
        }
    }

    /// # Errors
    ///
    /// Returns the error writing the file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_json(path, self)
    }
}

/// Whether each collection may run Python scripts, on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trust {
    /// By the collection's folder: `true` to run them, `false` not to.
    #[serde(default)]
    collections: BTreeMap<PathBuf, bool>,
}

impl Trust {
    /// Reads the file; a missing or broken file trusts nothing.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// # Errors
    ///
    /// Returns the error writing the file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_json(path, self)
    }

    /// The answer kept for the collection at `root`: `None` when Butter
    /// hasn't asked yet.
    pub fn decision(&self, root: &Path) -> Option<bool> {
        self.collections.get(&key(root)).copied()
    }

    /// Keeps an answer, or forgets it with `None`.
    pub fn decide(&mut self, root: &Path, allow: Option<bool>) {
        match allow {
            Some(allow) => {
                self.collections.insert(key(root), allow);
            }
            None => {
                self.collections.remove(&key(root));
            }
        }
    }
}

/// A collection's folder as the trust file names it: its real path, so a
/// link to it is the same collection.
fn key(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, format!("{text}\n"))?;
    fs::rename(&tmp, path)
}

/// Interpreters found before, by setup and collection, so each send
/// doesn't look again.
static FOUND: Mutex<Vec<((Setup, PathBuf), PathBuf)>> = Mutex::new(Vec::new());
/// Held while Butter's environment is made, so two sends don't both make it.
static MAKING_VENV: Mutex<()> = Mutex::new(());

/// The interpreter `setup` gives for the collection at `root`, making
/// Butter's environment first when it is chosen and missing. `cancel` is
/// polled while that runs.
///
/// # Errors
///
/// Says what couldn't be found or made, and what to choose instead.
pub fn interpreter(
    setup: &Setup,
    root: &Path,
    cancel: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let key = (setup.clone(), root.to_path_buf());
    {
        let found = FOUND
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, path)) = found.iter().find(|(k, _)| *k == key)
            && path.is_file()
        {
            return Ok(path.clone());
        }
    }
    let path = find(setup, root, cancel)?;
    let mut found = FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    found.retain(|(k, _)| *k != key);
    found.push((key, path.clone()));
    Ok(path)
}

/// Forgets the interpreters found, after the settings change.
pub fn forget_found() {
    FOUND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

const CHOOSE_ANOTHER: &str = "choose another in the collection's Python settings";

fn find(setup: &Setup, root: &Path, cancel: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    match &setup.choice {
        Choice::Butter => {
            let python = venv_python(&setup.venv);
            if python.is_file() {
                return Ok(python);
            }
            make_venv(&setup.venv, cancel)?;
            Ok(python)
        }
        Choice::Project => project_venv(root).ok_or_else(|| {
            format!(
                "the collection has no .venv folder, nor any folder above it: make one with `python3 -m venv .venv`, or {CHOOSE_ANOTHER}"
            )
        }),
        Choice::System => system_python().ok_or_else(|| {
            format!("no Python was found on the PATH: install Python 3, or {CHOOSE_ANOTHER}")
        }),
        Choice::Pyenv { version } => pyenv_python(version.as_deref(), root),
        Choice::Conda { env } => conda_python(env),
        Choice::Path { path } => {
            let path = if path.is_relative() {
                root.join(path)
            } else {
                path.clone()
            };
            if path.is_file() {
                Ok(path)
            } else {
                Err(format!(
                    "there is no Python at {}: {CHOOSE_ANOTHER}",
                    path.display()
                ))
            }
        }
    }
}

/// Makes Butter's virtual environment with the system's Python.
fn make_venv(venv: &Path, cancel: &dyn Fn() -> bool) -> Result<(), String> {
    let _making = MAKING_VENV
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if venv_python(venv).is_file() {
        return Ok(());
    }
    let base = system_python().ok_or_else(|| {
        format!(
            "Butter needs Python 3 to make its environment for scripts, and none was found on the PATH: install Python 3, or {CHOOSE_ANOTHER}"
        )
    })?;
    if let Some(parent) = venv.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("can't make the folder {}: {e}", parent.display()))?;
    }
    let mut child = Command::new(&base)
        .arg("-m")
        .arg("venv")
        .arg(venv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't run {}: {e}", base.display()))?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if status.success() && venv_python(venv).is_file() {
                return Ok(());
            }
            let mut why = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = io::Read::read_to_string(&mut stderr, &mut why);
            }
            let _ = fs::remove_dir_all(venv);
            let why = why
                .trim()
                .lines()
                .last()
                .unwrap_or("it stopped with an error")
                .to_owned();
            return Err(format!(
                "Butter couldn't make its Python environment in {} with {}: {why}",
                venv.display(),
                base.display()
            ));
        }
        if cancel() || started.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(venv);
            return Err("making Butter's Python environment was stopped".to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The `.venv` or `venv` of `root` or a folder above it.
pub fn project_venv(root: &Path) -> Option<PathBuf> {
    root.ancestors().find_map(|dir| {
        [".venv", "venv"]
            .into_iter()
            .map(|name| venv_python(&dir.join(name)))
            .find(|python| python.is_file())
    })
}

/// `python3` or `python` on the `PATH`.
pub fn system_python() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python", "python3"]
    } else {
        &["python3", "python"]
    };
    names.iter().find_map(|name| on_path(name))
}

/// A program on the `PATH`.
fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let extensions: Vec<OsString> = if cfg!(windows) {
        std::env::var_os("PATHEXT").map_or_else(
            || vec![".EXE".into()],
            |e| e.to_string_lossy().split(';').map(OsString::from).collect(),
        )
    } else {
        vec![OsString::new()]
    };
    std::env::split_paths(&path).find_map(|dir| {
        extensions.iter().find_map(|ext| {
            let mut file = dir.join(name).into_os_string();
            file.push(ext);
            let file = PathBuf::from(file);
            // The Windows Store's stand-in opens the Store instead.
            let stub = cfg!(windows) && file.to_string_lossy().contains("WindowsApps");
            (file.is_file() && !stub).then_some(file)
        })
    })
}

/// pyenv's folder: `PYENV_ROOT`, or `~/.pyenv`.
fn pyenv_root() -> Option<PathBuf> {
    std::env::var_os("PYENV_ROOT")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".pyenv")))
        .filter(|dir| dir.is_dir())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// The versions pyenv has, newest name last.
pub fn pyenv_versions() -> Vec<String> {
    let Some(root) = pyenv_root() else {
        return Vec::new();
    };
    let mut versions: Vec<String> = fs::read_dir(root.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| venv_python(&e.path()).is_file() || e.path().join("bin/python").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    versions.sort();
    versions
}

fn pyenv_python(version: Option<&str>, root: &Path) -> Result<PathBuf, String> {
    let Some(pyenv) = pyenv_root() else {
        return Err(format!(
            "pyenv isn't installed: no PYENV_ROOT or ~/.pyenv; {CHOOSE_ANOTHER}"
        ));
    };
    if let Some(version) = version {
        let dir = pyenv.join("versions").join(version);
        let python = [dir.join("bin/python"), dir.join("python.exe")]
            .into_iter()
            .find(|p| p.is_file());
        return python.ok_or_else(|| {
            format!("pyenv has no version {version}: install it with `pyenv install {version}`, or {CHOOSE_ANOTHER}")
        });
    }
    let program = on_path("pyenv")
        .or_else(|| Some(pyenv.join("bin/pyenv")).filter(|p| p.is_file()))
        .ok_or_else(|| format!("the pyenv program wasn't found; {CHOOSE_ANOTHER}"))?;
    let output = Command::new(program)
        .args(["which", "python"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("can't run pyenv: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && Path::new(&text).is_file() {
        Ok(PathBuf::from(text))
    } else {
        let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(format!(
            "pyenv didn't name a Python for the collection's folder{}; {CHOOSE_ANOTHER}",
            if why.is_empty() {
                String::new()
            } else {
                format!(": {why}")
            }
        ))
    }
}

/// conda's own folder: from `CONDA_EXE`, or a usual place.
fn conda_base() -> Option<PathBuf> {
    if let Some(exe) = std::env::var_os("CONDA_EXE").map(PathBuf::from)
        && let Some(base) = exe.parent().and_then(Path::parent)
    {
        return Some(base.to_path_buf());
    }
    let home = home()?;
    ["miniconda3", "anaconda3", "miniforge3", "mambaforge"]
        .into_iter()
        .map(|name| home.join(name))
        .chain([PathBuf::from("/opt/conda")])
        .find(|dir| dir.join("conda-meta").is_dir())
}

fn conda_env_python(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("python.exe")
    } else {
        dir.join("bin").join("python")
    }
}

/// conda's environments by name, `base` first.
pub fn conda_envs() -> Vec<String> {
    let Some(base) = conda_base() else {
        return Vec::new();
    };
    let mut envs = vec!["base".to_owned()];
    let mut named: Vec<String> = fs::read_dir(base.join("envs"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| conda_env_python(&e.path()).is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    named.sort();
    envs.extend(named);
    envs
}

fn conda_python(env: &str) -> Result<PathBuf, String> {
    let base = conda_base().ok_or_else(|| {
        format!("conda wasn't found: no CONDA_EXE or usual folder; {CHOOSE_ANOTHER}")
    })?;
    let dir = if env == "base" {
        base
    } else {
        base.join("envs").join(env)
    };
    let python = conda_env_python(&dir);
    if python.is_file() {
        Ok(python)
    } else {
        Err(format!(
            "conda has no environment `{env}`: make it with `conda create -n {env} python`, or {CHOOSE_ANOTHER}"
        ))
    }
}

/// The version an interpreter reports, such as `3.12.4`.
///
/// # Errors
///
/// Says why it couldn't be run.
pub fn version(python: &Path) -> Result<String, String> {
    let output = Command::new(python)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("can't run {}: {e}", python.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = text.trim().strip_prefix("Python ").unwrap_or(text.trim());
    if output.status.success() && !version.is_empty() {
        Ok(version.to_owned())
    } else {
        Err(format!("{} didn't say its version", python.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_is_kept_by_the_collection_s_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state/python-trust.json");
        let root = dir.path().join("shop");
        fs::create_dir_all(&root).unwrap();
        let mut trust = Trust::load(&file);
        assert_eq!(trust.decision(&root), None);
        trust.decide(&root, Some(true));
        trust.save(&file).unwrap();
        let trust = Trust::load(&file);
        assert_eq!(trust.decision(&root), Some(true));
        assert_eq!(trust.decision(&root.join("..").join("shop")), Some(true));
        let mut trust = trust;
        trust.decide(&root, None);
        assert_eq!(trust.decision(&root), None);
    }

    #[test]
    fn choices_read_and_write_as_tagged_json() {
        let choices = [
            Choice::Butter,
            Choice::Project,
            Choice::Pyenv { version: None },
            Choice::Pyenv {
                version: Some("3.12.4".into()),
            },
            Choice::Conda { env: "api".into() },
            Choice::Path {
                path: "tools/python".into(),
            },
        ];
        for choice in choices {
            let text = serde_json::to_string(&choice).unwrap();
            assert_eq!(
                serde_json::from_str::<Choice>(&text).unwrap(),
                choice,
                "{text}"
            );
        }
        assert_eq!(
            serde_json::to_string(&Choice::Conda { env: "api".into() }).unwrap(),
            r#"{"kind":"conda","env":"api"}"#
        );
    }

    #[test]
    fn choices_read_from_the_command_line() {
        let read = |text: &str| text.parse::<Choice>();
        assert_eq!(read("butter"), Ok(Choice::Butter));
        assert_eq!(read("project"), Ok(Choice::Project));
        assert_eq!(read(" system "), Ok(Choice::System));
        assert_eq!(read("pyenv"), Ok(Choice::Pyenv { version: None }));
        assert_eq!(
            read("pyenv:3.12.4"),
            Ok(Choice::Pyenv {
                version: Some("3.12.4".into())
            })
        );
        assert_eq!(read("conda:api"), Ok(Choice::Conda { env: "api".into() }));
        assert_eq!(
            read("/usr/bin/python3"),
            Ok(Choice::Path {
                path: "/usr/bin/python3".into()
            })
        );
        assert!(read("conda:").is_err());
        assert!(read("").is_err());
    }

    #[test]
    fn a_project_venv_is_found_above_the_collection() {
        let dir = tempfile::tempdir().unwrap();
        let python = venv_python(&dir.path().join(".venv"));
        fs::create_dir_all(python.parent().unwrap()).unwrap();
        fs::write(&python, "").unwrap();
        let root = dir.path().join("apis/shop");
        fs::create_dir_all(&root).unwrap();
        assert_eq!(project_venv(&root), Some(python));
        let setup = Setup {
            choice: Choice::Path {
                path: "missing/python".into(),
            },
            venv: PathBuf::new(),
        };
        let err = interpreter(&setup, &root, &|| false).unwrap_err();
        assert!(err.starts_with("there is no Python at "), "{err}");
    }
}
