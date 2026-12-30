//! What a sync did to the files, to put them back: when it fails half-way,
//! or when the user undoes it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How files were before a sync.
#[derive(Debug, Default)]
pub(super) struct Backup {
    /// `None` for one that wasn't there.
    before: Vec<(PathBuf, Option<Vec<u8>>)>,
    made: Vec<PathBuf>,
}

impl Backup {
    pub(super) fn file(&mut self, path: &Path) -> Result<(), String> {
        let text = match fs::read(path) {
            Ok(text) => Some(text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("can't read {}: {err}", path.display())),
        };
        self.before.push((path.to_path_buf(), text));
        Ok(())
    }

    /// A request's file, and its scripts and examples in files beside it.
    pub(super) fn beside(&mut self, request: &Path) -> Result<(), String> {
        self.file(request)?;
        let (Some(dir), Some(stem)) = (request.parent(), request.file_stem()) else {
            return Ok(());
        };
        let start = format!("{}.", stem.to_string_lossy());
        let read = fs::read_dir(dir).map_err(|e| format!("can't read {}: {e}", dir.display()))?;
        for found in read.filter_map(Result::ok) {
            let path = found.path();
            if path != request
                && path.is_file()
                && found.file_name().to_string_lossy().starts_with(&start)
            {
                self.file(&path)?;
            }
        }
        Ok(())
    }

    pub(super) fn made(&mut self, paths: impl Iterator<Item = PathBuf>) {
        self.made.extend(paths);
    }

    pub(super) fn put_back(&self) -> io::Result<()> {
        let mut result = Ok(());
        for path in &self.made {
            if path.exists() {
                result = result.and(fs::remove_dir_all(path).or_else(|_| fs::remove_file(path)));
            }
        }
        for (path, text) in &self.before {
            let put = match text {
                Some(text) if fs::read(path).ok().as_ref() == Some(text) => Ok(()),
                Some(text) => fs::write(path, text),
                None if path.exists() => fs::remove_file(path),
                None => Ok(()),
            };
            result = result.and(put);
        }
        result
    }

    /// What undoes it, once everything was written.
    pub(super) fn done(self, root: &Path) -> Undo {
        let mut undo = Undo {
            root: root.to_path_buf(),
            files: Vec::new(),
            folders: Vec::new(),
        };
        for path in self.made {
            undo.made(path);
        }
        for (path, before) in self.before {
            if undo.files.iter().all(|file| file.path != path) {
                let after = fs::read(&path).ok();
                undo.files.push(Written {
                    path,
                    before,
                    after,
                });
            }
        }
        undo.files.retain(|file| file.before != file.after);
        undo
    }
}

/// A file a sync wrote or deleted; `None` for when it isn't there.
#[derive(Debug)]
struct Written {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

/// Puts the files back as they were before a sync.
#[derive(Debug)]
pub struct Undo {
    root: PathBuf,
    files: Vec<Written>,
    /// Folders that were made, each before those inside it.
    folders: Vec<PathBuf>,
}

impl Undo {
    fn made(&mut self, path: PathBuf) {
        if path.is_dir() {
            let inside: Vec<PathBuf> = fs::read_dir(&path)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .collect();
            self.folders.push(path);
            for path in inside {
                self.made(path);
            }
        } else {
            let after = fs::read(&path).ok();
            self.files.push(Written {
                path,
                before: None,
                after,
            });
        }
    }

    /// Whether the sync changed no file.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Puts everything back, or nothing: a file edited since the sync isn't
    /// overwritten.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be done, as a sentence without its period.
    pub fn undo(&self) -> Result<(), String> {
        let mut backup = Backup::default();
        for file in &self.files {
            backup.file(&file.path)?;
            if backup
                .before
                .last()
                .is_some_and(|(_, now)| *now != file.after)
            {
                let shown = file.path.strip_prefix(&self.root).unwrap_or(&file.path);
                return Err(format!("{} was changed since", shown.display()));
            }
        }
        let put = |file: &Written| match &file.before {
            Some(text) => {
                // Its folder may have been deleted once it was empty.
                if let Some(dir) = file.path.parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::write(&file.path, text)
            }
            None => fs::remove_file(&file.path),
        };
        if let Err(err) = self.files.iter().try_for_each(put) {
            return Err(match backup.put_back() {
                Ok(()) => err.to_string(),
                Err(other) => format!("{err}. Not everything could be put back: {other}"),
            });
        }
        for folder in self.folders.iter().rev() {
            // One that something was added to stays.
            let _ = fs::remove_dir(folder);
        }
        Ok(())
    }
}
