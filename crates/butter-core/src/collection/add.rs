//! Adding imported requests, folders, settings and environments to a
//! collection.

use std::fs;
use std::path::{Path, PathBuf};

use super::edit::{Kind, check_name, next_seq};
use super::request_file::RequestFile;
use super::{Collection, EditError, EnvironmentFile, Format, SettingsFile};
use crate::bru::{Block, Document};
use crate::butter;
use crate::import::{Import, Item, Report, Source};
use crate::model::{Auth, Defaults, Environment, Request};
use crate::secrets::{self, SecretError, SecretStore};

/// Secret values that couldn't be stored: (environment, variable, why).
type Unstored = Vec<(String, String, SecretError)>;

/// What [`Collection::add_import`] wrote.
#[derive(Debug, Default)]
pub struct Added {
    /// The top-level requests and folders made, relative to the root.
    pub paths: Vec<PathBuf>,
    /// The environments made, by name as written. A name that was taken
    /// gets ` 2`, ` 3`…
    pub environments: Vec<String>,
    /// Secret values that couldn't be stored: (environment, variable, why).
    /// Their names are in the environment's file all the same.
    pub unstored: Unstored,
    /// Set when the import updated what an earlier import of the same API
    /// description made: only new operations were added.
    pub sync: Option<Synced>,
}

/// How an update from a newer API description went.
#[derive(Debug, Default)]
pub struct Synced {
    /// Requests added for new operations.
    pub added: usize,
    /// Requests already there that match their operation.
    pub unchanged: usize,
    /// Requests already there whose operation changed: listed in the
    /// report to review.
    pub review: usize,
    /// Requests to review, operations no longer described, and the
    /// import's own notes about what was added.
    pub report: Report,
}

/// Where an import's own settings go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportSettings {
    /// Into the collection's settings: the collection was made for it.
    Collection,
    /// Into a folder named after the import, made to hold everything it
    /// brings, when it has a name or settings of its own.
    Folder,
}

impl Collection {
    /// Writes an import into the folder `dir` (relative to the root; empty
    /// for the top level): its requests and folders, its own settings, as
    /// `settings` says, and its environments. Secret values go to `store`,
    /// never into files.
    ///
    /// An API description imported where an earlier import of it put its
    /// requests updates them instead: see [`Synced`].
    ///
    /// If a file can't be written, what was already made is removed again.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` isn't a folder of the collection or a
    /// file can't be written.
    pub fn add_import(
        &self,
        dir: &Path,
        import: &Import,
        settings: ImportSettings,
        store: &dyn SecretStore,
    ) -> Result<Added, EditError> {
        if settings == ImportSettings::Folder && matches!(import.source, Source::OpenApi { .. }) {
            if let Some(added) = self.sync_import(dir, import, store)? {
                return Ok(added);
            }
        }
        let defaults = import.defaults.clone().unwrap_or_default();
        let wrap = settings == ImportSettings::Folder
            && !import.items.is_empty()
            && (import.name.is_some() || defaults != Defaults::default());
        let items = if wrap {
            vec![Item::Folder {
                name: import.name.clone().unwrap_or_else(|| "Imported".to_owned()),
                defaults: Box::new(defaults.clone()),
                items: import.items.clone(),
            }]
        } else {
            import.items.clone()
        };
        let paths = self.add_items(dir, &items)?;
        let undo = |this: &Self, environments: &[String]| {
            for path in &paths {
                let _ = fs::remove_dir_all(this.root.join(path))
                    .or_else(|_| fs::remove_file(this.root.join(path)));
            }
            for name in environments {
                let _ = fs::remove_file(this.root.join(this.environment_file(name)));
            }
        };
        if settings == ImportSettings::Collection && defaults != Defaults::default() {
            if let Err(err) = self.set_own_settings(&defaults) {
                undo(self, &[]);
                return Err(err);
            }
        }
        let mut added = Added {
            paths: paths.clone(),
            ..Added::default()
        };
        for environment in &import.environments {
            match self.add_environment(environment, store) {
                Ok((name, unstored)) => {
                    added.environments.push(name);
                    added.unstored.extend(unstored);
                }
                Err(err) => {
                    undo(self, &added.environments);
                    return Err(err);
                }
            }
        }
        Ok(added)
    }

    /// Makes the collection's own settings `defaults`, scripts included.
    fn set_own_settings(&self, defaults: &Defaults) -> Result<(), EditError> {
        let mut file = SettingsFile::open(self, Path::new(""))?;
        file.set_defaults(defaults);
        file.save()?;
        if self.format == Format::Butter {
            self.write_scripts(Path::new(""), "collection", defaults_scripts(defaults))?;
        }
        Ok(())
    }

    /// Writes an environment under a free name, its secret values in
    /// `store`.
    pub(super) fn add_environment(
        &self,
        environment: &Environment,
        store: &dyn SecretStore,
    ) -> Result<(String, Unstored), EditError> {
        let mut n = 1;
        let name = loop {
            let candidate = if n == 1 {
                environment.name.clone()
            } else {
                format!("{} {n}", environment.name)
            };
            match self.create_environment(&candidate) {
                Ok(name) => break name,
                Err(EditError::NameTaken(_)) if n < 100 => n += 1,
                Err(err) => return Err(err),
            }
        };
        let environment = Environment {
            name: name.clone(),
            variables: environment.variables.clone(),
        };
        let path = self.root.join(self.environment_file(&name));
        let written = EnvironmentFile::open(&path).and_then(|mut file| {
            file.set_environment(&environment);
            file.save()
        });
        if let Err(err) = written {
            let _ = fs::remove_file(&path);
            return Err(err.into());
        }
        let mut unstored = Vec::new();
        for var in environment
            .variables
            .iter()
            .filter(|v| v.secret && !v.value.is_empty())
        {
            let one = Environment {
                name: name.clone(),
                variables: vec![var.clone()],
            };
            let empty = Environment {
                name: name.clone(),
                variables: Vec::new(),
            };
            if let Err(err) = secrets::save_values(store, &empty, &one) {
                unstored.push((name.clone(), var.name.clone(), err));
            }
        }
        Ok((name, unstored))
    }

    /// Writes the non-empty scripts as `<stem>.pre.js`, `<stem>.post.js`
    /// and `<stem>.test.js` in `dir`, as `.butter` collections keep them.
    fn write_scripts(
        &self,
        dir: &Path,
        stem: &str,
        scripts: [Option<&String>; 3],
    ) -> Result<(), EditError> {
        for (suffix, text) in ["pre", "post", "test"].into_iter().zip(scripts) {
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                let path = self.root.join(dir).join(format!("{stem}.{suffix}.js"));
                fs::write(&path, text).map_err(|source| EditError::Io { path, source })?;
            }
        }
        Ok(())
    }

    /// Writes `items` at the end of the folder `dir` (relative to the
    /// collection root; empty for the top level), in the collection's
    /// format, and returns the paths of the top-level items made.
    ///
    /// Names that are taken get `-2`, `-3`… in their file names, as new
    /// items always do. If a file can't be written, what was already made
    /// is removed again, so a failed import leaves nothing behind.
    ///
    /// # Errors
    ///
    /// Returns an error when `dir` isn't a folder of the collection or a
    /// file can't be written.
    pub fn add_items(&self, dir: &Path, items: &[Item]) -> Result<Vec<PathBuf>, EditError> {
        let requests = self.siblings(dir, Kind::Request)?;
        let folders = self.siblings(dir, Kind::Folder)?;
        let mut made = Vec::new();
        let mut scripts = Vec::new();
        let result = self.add_into(
            dir,
            items,
            (next_seq(&requests), next_seq(&folders)),
            &mut made,
            &mut scripts,
        );
        if let Err(err) = result {
            for path in made.iter().chain(&scripts).rev() {
                let full = self.root.join(path);
                if full.is_dir() {
                    let _ = fs::remove_dir_all(&full);
                } else {
                    let _ = fs::remove_file(&full);
                }
            }
            return Err(err);
        }
        Ok(made)
    }

    /// Writes `items` into `dir`, numbering requests and folders from
    /// `seqs`. The items made are pushed to `made`, script files beside
    /// them to `scripts`, so a failure can take them away again.
    fn add_into(
        &self,
        dir: &Path,
        items: &[Item],
        seqs: (Option<u32>, Option<u32>),
        made: &mut Vec<PathBuf>,
        scripts: &mut Vec<PathBuf>,
    ) -> Result<(), EditError> {
        let (mut request_seq, mut folder_seq) = seqs;
        for item in items {
            let name = check_name(item.name()).unwrap_or(match item {
                Item::Request(_) => "Untitled request",
                Item::Folder { .. } => "Untitled folder",
            });
            match item {
                Item::Request(request) => {
                    let path = self.free_path(dir, name, Kind::Request, None);
                    let mut request = (**request).clone();
                    name.clone_into(&mut request.name);
                    request.seq = request_seq;
                    let text = self.request_text(&path, &request)?;
                    self.write_new(&path, &text)?;
                    made.push(path.clone());
                    if self.format == Format::Butter {
                        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                        let texts = [
                            request.script_pre_request.as_ref(),
                            request.script_post_response.as_ref(),
                            request.tests.as_ref(),
                        ];
                        for (suffix, text) in ["pre", "post", "test"].iter().zip(texts) {
                            if text.is_some_and(|t| !t.trim().is_empty()) {
                                scripts.push(dir.join(format!("{stem}.{suffix}.js")));
                            }
                        }
                        self.write_scripts(dir, &stem, texts)?;
                    }
                    request_seq = request_seq.map(|s| s.saturating_add(1));
                }
                Item::Folder {
                    defaults, items, ..
                } => {
                    let path = self.free_path(dir, name, Kind::Folder, None);
                    let full = self.root.join(&path);
                    fs::create_dir(&full).map_err(|source| EditError::Io {
                        path: full.clone(),
                        source,
                    })?;
                    made.push(path.clone());
                    let settings = path.join(self.format.folder_file());
                    let text = self.new_folder_file(name, folder_seq);
                    self.write_new(&settings, &text)?;
                    let inherit = Defaults {
                        auth: Auth::Inherit,
                        ..Defaults::default()
                    };
                    if **defaults != inherit {
                        let mut file =
                            SettingsFile::written(self.root.join(&settings), &path, &text)?;
                        file.set_defaults(defaults);
                        file.save()?;
                    }
                    if self.format == Format::Butter {
                        self.write_scripts(&path, "folder", defaults_scripts(defaults))?;
                    }
                    folder_seq = folder_seq.map(|s| s.saturating_add(1));
                    // What is made inside goes if the folder is removed.
                    self.add_into(
                        &path,
                        items,
                        (Some(1), Some(1)),
                        &mut Vec::new(),
                        &mut Vec::new(),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// A new request file's text, in the collection's format.
    fn request_text(&self, path: &Path, request: &Request) -> Result<String, EditError> {
        Ok(match self.format {
            Format::Butter => butter::write::request(request),
            Format::Bru => {
                // Starts from the file a new request gets, then makes it
                // hold the request, so it is laid out as any other.
                let mut doc = Document::new();
                let mut meta = Block::dict("meta");
                if let Some(dict) = meta.as_dict_mut() {
                    dict.set("name", &request.name);
                    dict.set("type", "http");
                    if let Some(seq) = request.seq {
                        dict.set("seq", &seq.to_string());
                    }
                }
                doc.push_block(meta);
                let mut get = Block::dict("get");
                if let Some(dict) = get.as_dict_mut() {
                    dict.set("url", "");
                    dict.set("body", "none");
                    dict.set("auth", "inherit");
                }
                doc.push_block(get);
                let mut file = RequestFile::unsaved(self.root.join(path), &doc.to_string())?;
                file.set_request(request);
                file.doc.to_string()
            }
        })
    }
}

fn defaults_scripts(defaults: &Defaults) -> [Option<&String>; 3] {
    [
        defaults.script_pre_request.as_ref(),
        defaults.script_post_response.as_ref(),
        defaults.tests.as_ref(),
    ]
}
