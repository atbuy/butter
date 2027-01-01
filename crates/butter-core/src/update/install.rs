//! Where Butter is installed, and putting a new version there.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

use super::{Error, Package, Version};

/// What an installation has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The app and the command, with what belongs to them.
    App,
    /// Only the `butter` command.
    Command,
}

impl Kind {
    /// The download for it.
    pub fn archive(self) -> &'static str {
        match self {
            Self::App => "butter-app-x86_64-linux.tar.gz",
            Self::Command => "butter-x86_64-linux.tar.gz",
        }
    }
}

/// The copy of Butter that runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    /// The folder with `butter`, and with `butter-app` when it has the app.
    pub folder: PathBuf,
    pub kind: Kind,
}

impl Installation {
    /// The one this program belongs to.
    pub(super) fn current() -> Result<Self, Error> {
        if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return Err(Error::NotHere(
                "releases are made for Linux on x86-64 only: build the new version from source"
                    .to_owned(),
            ));
        }
        let program = std::env::current_exe()
            .and_then(|program| fs::canonicalize(replaced(program)))
            .map_err(|err| {
                Error::NotHere(format!("Butter can't tell where it is installed: {err}"))
            })?;
        Self::of(&program)
    }

    pub(super) fn of(program: &Path) -> Result<Self, Error> {
        let not_here = |why: String| Err(Error::NotHere(why));
        let folder = program.parent().unwrap_or(Path::new("/"));
        if let Some(owner) = owner(program) {
            return not_here(format!(
                "{} belongs to {owner}: update it there",
                program.display()
            ));
        }
        if program
            .ancestors()
            .any(|dir| dir.join("CACHEDIR.TAG").exists())
        {
            return not_here(format!(
                "{} is in a build folder: build the new version there",
                program.display()
            ));
        }
        let kind = if folder.join("butter-app").exists() {
            Kind::App
        } else {
            Kind::Command
        };
        if kind == Kind::App {
            if folder.file_name().is_none_or(|name| name != "bin") {
                return not_here(format!(
                    "{} has the app outside a `bin` folder: install the new version by hand",
                    folder.display()
                ));
            }
            if prefix(folder).join("install.sh").exists() {
                return not_here(format!(
                    "{} is an unpacked download: run its install.sh first",
                    prefix(folder).display()
                ));
            }
        }
        if let Err(err) = stage(folder) {
            return not_here(match err.kind() {
                io::ErrorKind::PermissionDenied => format!(
                    "you can't write to {}: run `sudo {} update`",
                    folder.display(),
                    folder.join("butter").display()
                ),
                _ => format!("Butter can't write to {}: {err}", folder.display()),
            });
        }
        Ok(Self {
            folder: folder.to_owned(),
            kind,
        })
    }

    /// Puts `package` in place of what is installed.
    ///
    /// # Errors
    ///
    /// When the new version doesn't run on this system or can't be written.
    /// The old one is then still there.
    pub fn install(&self, package: &Package) -> Result<(), Error> {
        let name = &package.release.name;
        let failed = |why: String| Error::Failed(format!("Butter {name} wasn't installed: {why}"));
        let broken = |err: io::Error| failed(err.to_string());
        if package.kind != self.kind {
            return Err(failed(
                "the download is for another installation".to_owned(),
            ));
        }

        // One at a time: another Butter may be updating the same copy.
        let (_lock, waited) = lock(&self.folder).map_err(broken)?;
        if waited && self.version().as_ref() == Some(&package.release.version) {
            return Ok(());
        }
        remove_leftovers(&self.folder);

        // Beside the old version, so that it can be renamed into place.
        let stage = stage(&self.folder).map_err(broken)?;
        let archive = flate2::read::GzDecoder::new(package.archive.as_slice());
        let mut archive = tar::Archive::new(archive);
        archive.set_preserve_mtime(false);
        archive.unpack(stage.path()).map_err(broken)?;
        let unpacked = stage
            .path()
            .join(self.kind.archive().trim_end_matches(".tar.gz"));
        let command = match self.kind {
            Kind::App => unpacked.join("bin/butter"),
            Kind::Command => unpacked.join("butter"),
        };

        let output = run(Command::new(&command).arg("--version"))
            .map_err(|err| failed(format!("it doesn't run here: {err}")))?;
        let says = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            return Err(failed(format!("it doesn't run here: {}", problem(&output))));
        }
        if says.trim() != format!("butter {name}") {
            return Err(failed(format!("it says it is `{}`", says.trim())));
        }

        match self.kind {
            Kind::Command => fs::rename(&command, self.folder.join("butter")).map_err(broken),
            Kind::App => {
                let output = run(Command::new("sh")
                    .arg(unpacked.join("install.sh"))
                    .env("PREFIX", prefix(&self.folder)))
                .map_err(broken)?;
                if output.status.success() {
                    Ok(())
                } else {
                    Err(failed(problem(&output)))
                }
            }
        }
    }

    /// The version installed, which is newer than the one that runs once it
    /// was updated.
    pub fn version(&self) -> Option<Version> {
        let output = run(Command::new(self.folder.join("butter")).arg("--version")).ok()?;
        let says = String::from_utf8(output.stdout).ok()?;
        Version::parse(says.trim().strip_prefix("butter ")?)
    }

    /// The folder it was installed into, such as `~/.local`.
    pub fn place(&self) -> &Path {
        match self.kind {
            Kind::App => prefix(&self.folder),
            Kind::Command => &self.folder,
        }
    }
}

/// Linux marks a program whose file was replaced while it ran. The new file
/// is where the old one was.
fn replaced(program: PathBuf) -> PathBuf {
    let path = program.to_string_lossy();
    match path.strip_suffix(" (deleted)") {
        Some(path) if !program.exists() => PathBuf::from(path),
        _ => program,
    }
}

fn prefix(folder: &Path) -> &Path {
    folder.parent().unwrap_or(folder)
}

/// Keeps others from installing into `folder` until the file is dropped, and
/// tells whether another one was at it. Nothing is written for it.
fn lock(folder: &Path) -> io::Result<(fs::File, bool)> {
    let file = fs::File::open(folder)?;
    match file.try_lock() {
        Ok(()) => Ok((file, false)),
        Err(fs::TryLockError::WouldBlock) => {
            file.lock()?;
            Ok((file, true))
        }
        Err(fs::TryLockError::Error(err)) => Err(err),
    }
}

/// How old a stage is when nobody can be using it any more.
const LEFT_OVER: Duration = Duration::from_hours(1);

/// Removes the stages of updates that were cut short, as by a shutdown.
fn remove_leftovers(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .ok()
            .filter(fs::Metadata::is_dir)
            .and_then(|data| data.modified().ok())
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_some_and(|age| age > LEFT_OVER);
        if old && entry.file_name().to_string_lossy().starts_with(STAGE) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

const STAGE: &str = ".butter-update-";

/// A hidden folder for the new version, gone when dropped.
fn stage(folder: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new().prefix(STAGE).tempdir_in(folder)
}

/// Who else looks after the programs in this place.
fn owner(program: &Path) -> Option<&'static str> {
    const SYSTEM: &str = "your system's package manager";
    if program.starts_with("/usr/local") {
        return None;
    }
    for (place, owner) in [
        ("/usr", SYSTEM),
        ("/bin", SYSTEM),
        ("/sbin", SYSTEM),
        ("/nix", "Nix"),
        ("/gnu", "Guix"),
        ("/snap", "Snap"),
        ("/app", "Flatpak"),
    ] {
        if program.starts_with(place) {
            return Some(owner);
        }
    }
    program
        .components()
        .any(|part| part == Component::Normal("Cellar".as_ref()))
        .then_some("Homebrew")
}

/// Runs a program that was just written. For a moment, another thread that
/// starts a program may still have it open.
fn run(command: &mut Command) -> io::Result<Output> {
    command.stdin(Stdio::null());
    for _ in 0..50 {
        match command.output() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
    command.output()
}

/// What a program that failed had to say.
fn problem(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    if text.trim().is_empty() {
        output.status.to_string()
    } else {
        text.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(program: &Path) -> String {
        match Installation::of(program) {
            Err(Error::NotHere(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn places_of_package_managers_are_left_alone() {
        for (program, owner) in [
            ("/usr/bin/butter", "your system's package manager"),
            ("/nix/store/abc-butter/bin/butter", "Nix"),
            ("/app/bin/butter-app", "Flatpak"),
            (
                "/home/linuxbrew/.linuxbrew/Cellar/butter/1/bin/butter",
                "Homebrew",
            ),
        ] {
            assert_eq!(
                refusal(Path::new(program)),
                format!("{program} belongs to {owner}: update it there")
            );
        }
        assert_eq!(owner(Path::new("/usr/local/bin/butter")), None);
        assert_eq!(owner(Path::new("/opt/butter/bin/butter")), None);
    }

    #[test]
    fn a_program_that_was_replaced_is_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let named = |name: &str| dir.path().join(name);
        assert_eq!(replaced(named("butter (deleted)")), named("butter"));
        assert_eq!(replaced(named("butter")), named("butter"));
        fs::write(named("butter (deleted)"), "").unwrap();
        assert_eq!(
            replaced(named("butter (deleted)")),
            named("butter (deleted)")
        );
    }

    #[test]
    fn one_waits_for_another_to_finish() {
        let dir = tempfile::tempdir().unwrap();
        let (first, waited) = lock(dir.path()).unwrap();
        assert!(!waited);
        let folder = dir.path().to_owned();
        let second = std::thread::spawn(move || lock(&folder).unwrap().1);
        std::thread::sleep(Duration::from_millis(50));
        assert!(!second.is_finished());
        drop(first);
        assert!(second.join().unwrap());
    }

    #[test]
    fn only_old_stages_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let yesterday = SystemTime::now() - Duration::from_hours(24);
        for (name, old) in [
            (".butter-update-old", true),
            (".butter-update-new", false),
            ("other", true),
        ] {
            let path = dir.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("file"), "").unwrap();
            if old {
                let folder = fs::File::open(&path).unwrap();
                folder.set_modified(yesterday).unwrap();
            }
        }
        remove_leftovers(dir.path());
        let left = |name: &str| dir.path().join(name).exists();
        assert!(!left(".butter-update-old"));
        assert!(left(".butter-update-new") && left("other"));
    }

    #[test]
    fn an_installation_is_known_by_what_is_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let program = bin.join("butter");
        fs::write(&program, "").unwrap();
        let found = Installation::of(&program).unwrap();
        assert_eq!((found.kind, found.place()), (Kind::Command, bin.as_path()));

        fs::write(bin.join("butter-app"), "").unwrap();
        let found = Installation::of(&program).unwrap();
        assert_eq!((found.kind, found.place()), (Kind::App, dir.path()));

        fs::write(dir.path().join("install.sh"), "").unwrap();
        assert!(refusal(&program).ends_with("is an unpacked download: run its install.sh first"));
        fs::write(dir.path().join("CACHEDIR.TAG"), "").unwrap();
        assert!(refusal(&program).contains("is in a build folder"));
        // Looking leaves nothing behind.
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 2);
    }
}
