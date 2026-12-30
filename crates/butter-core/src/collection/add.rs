//! Adding imported requests, folders, settings and environments to a
//! collection.

use std::fs;
use std::path::{Path, PathBuf};

use super::edit::{Kind, check_name, next_seq};
use super::{Collection, EditError, EnvironmentFile, Format, RequestFile, SettingsFile};
use crate::import::{Import, Item, Report, Source, place};
use crate::model::{Auth, Defaults, Environment, Example};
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
    /// Examples a `.bru` file can't hold, by place, each with the reason.
    pub examples_left_out: Vec<(String, &'static str)>,
    /// Set when the import updated what an earlier import of the same API
    /// description made: only new operations were added.
    pub sync: Option<Synced>,
    /// The folder that holds what came from it, relative to the root and
    /// empty for the whole collection; `None` when that is no folder of its
    /// own.
    pub home: Option<PathBuf>,
}

/// How an update from a newer API description went.
#[derive(Debug, Default)]
pub struct Synced {
    /// Requests added for new operations.
    pub added: usize,
    /// Those requests, in the folders they went to.
    pub new: Vec<Item>,
    /// The environments added, by the names the description gives them.
    pub environments: Vec<String>,
    /// Requests already there that match their operation.
    pub unchanged: usize,
    /// Examples added to requests already there, for responses they had no
    /// example of.
    pub examples: usize,
    /// Requests already there that were given descriptions they lacked.
    pub described: usize,
    /// Requests already there whose operation changed: listed in the
    /// report to review.
    pub review: usize,
    /// Requests to review, operations no longer described, and the
    /// import's own notes about what was added.
    pub report: Report,
}

impl Synced {
    /// What the update brought: `2 requests and 1 example added`.
    pub fn news(&self) -> String {
        let count = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        let added = [
            count(self.added, "request"),
            count(self.examples, "example"),
            count(self.environments.len(), "environment"),
        ];
        let added: Vec<String> = added.into_iter().flatten().collect();
        let list = match added.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => added.concat(),
        };
        let described = count(self.described, "request");
        match (added.is_empty(), described) {
            (true, None) => "nothing new".to_owned(),
            (true, Some(to)) => format!("descriptions added to {to}"),
            (false, None) => format!("{list} added"),
            (false, Some(to)) => format!("{list} added, and descriptions to {to}"),
        }
    }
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
        if settings == ImportSettings::Folder
            && matches!(import.source, Source::OpenApi { .. })
            && let Some(added) = self.sync_import(dir, import, Some(store))?
        {
            return Ok(added);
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
        if settings == ImportSettings::Collection
            && defaults != Defaults::default()
            && let Err(err) = self.set_own_settings(&defaults)
        {
            undo(self, &[]);
            return Err(err);
        }
        let mut added = Added {
            paths: paths.clone(),
            examples_left_out: self.misfits(&items),
            home: match settings {
                ImportSettings::Collection => Some(PathBuf::new()),
                ImportSettings::Folder if wrap => paths.first().cloned(),
                ImportSettings::Folder => None,
            },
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

    /// What [`Collection::add_import`] would do in `dir` as an update,
    /// without writing anything: [`Added::sync`] says it, and nothing is
    /// listed as made. `None` when it wouldn't be an update.
    ///
    /// # Errors
    ///
    /// Returns an error when the update can't be worked out.
    pub fn preview_update(&self, dir: &Path, import: &Import) -> Result<Option<Added>, EditError> {
        if !matches!(import.source, Source::OpenApi { .. }) {
            return Ok(None);
        }
        self.sync_import(dir, import, None)
    }

    /// The examples of `items` that the collection's files can't hold.
    pub(super) fn misfits(&self, items: &[Item]) -> Vec<(String, &'static str)> {
        fn walk(items: &[Item], parent: &str, out: &mut Vec<(String, &'static str)>) {
            for item in items {
                let at = place(parent, item.name());
                match item {
                    Item::Folder { items, .. } => walk(items, &at, out),
                    Item::Request(_, examples) => out.extend(examples.iter().filter_map(|e| {
                        super::examples::misfit(e).map(|why| (place(&at, &e.name), why))
                    })),
                }
            }
        }
        let mut out = Vec::new();
        if self.format == Format::Bru {
            walk(items, "", &mut out);
        }
        out
    }

    /// Makes the collection's own settings `defaults`, scripts included.
    fn set_own_settings(&self, defaults: &Defaults) -> Result<(), EditError> {
        let mut file = SettingsFile::open(self, Path::new(""))?;
        file.set_defaults(defaults);
        file.save()?;
        if self.format == Format::Butter {
            self.write_scripts(
                Path::new(""),
                "collection",
                defaults_scripts(defaults),
                &defaults.python,
            )?;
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
            color: environment.color.clone(),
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
                color: None,
                variables: vec![var.clone()],
            };
            let empty = Environment {
                name: name.clone(),
                color: None,
                variables: Vec::new(),
            };
            if let Err(err) = secrets::save_values(store, &empty, &one) {
                unstored.push((name.clone(), var.name.clone(), err));
            }
        }
        Ok((name, unstored))
    }

    /// Writes the non-empty scripts as `<stem>.pre.js`, `<stem>.post.py`
    /// and so on in `dir`, as `.butter` collections keep them.
    fn write_scripts(
        &self,
        dir: &Path,
        stem: &str,
        scripts: [Option<&String>; 3],
        python: &crate::model::PythonScripts,
    ) -> Result<(), EditError> {
        let all = scripts
            .into_iter()
            .map(|t| ("js", t))
            .zip(["pre", "post", "test"]);
        let py = python
            .as_array()
            .into_iter()
            .map(|t| ("py", t))
            .zip(["pre", "post", "test"]);
        for ((ext, text), suffix) in all.chain(py) {
            if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                let path = self.root.join(dir).join(format!("{stem}.{suffix}.{ext}"));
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
                Item::Request(..) => "Untitled request",
                Item::Folder { .. } => "Untitled folder",
            });
            match item {
                Item::Request(request, examples) => {
                    let path = self.free_path(dir, name, Kind::Request, None);
                    let mut request = (**request).clone();
                    name.clone_into(&mut request.name);
                    request.seq = request_seq;
                    let text = super::convert::request_text(
                        self.format,
                        &self.root.join(&path),
                        &request,
                    )?;
                    self.write_new(&path, &text)?;
                    made.push(path.clone());
                    if self.format == Format::Butter {
                        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                        let texts = [
                            request.script_pre_request.as_ref(),
                            request.script_post_response.as_ref(),
                            request.tests.as_ref(),
                        ];
                        let all = texts
                            .into_iter()
                            .map(|t| ("js", t))
                            .chain(request.python.as_array().into_iter().map(|t| ("py", t)));
                        for ((ext, text), suffix) in all.zip(["pre", "post", "test"].iter().cycle())
                        {
                            if text.is_some_and(|t| !t.trim().is_empty()) {
                                scripts.push(dir.join(format!("{stem}.{suffix}.{ext}")));
                            }
                        }
                        self.write_scripts(dir, &stem, texts, &request.python)?;
                    }
                    if !examples.is_empty() {
                        let mut file = RequestFile::open(self.root.join(&path))?.without_examples();
                        scripts.push(path.with_extension(super::examples::SUFFIX));
                        let fits = |e: &&Example| {
                            self.format != Format::Bru || super::examples::misfit(e).is_none()
                        };
                        for (i, example) in examples.iter().filter(fits).enumerate() {
                            file.insert_example(i, example)?;
                        }
                        file.save()?;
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
                        self.write_scripts(
                            &path,
                            "folder",
                            defaults_scripts(defaults),
                            &defaults.python,
                        )?;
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
}

fn defaults_scripts(defaults: &Defaults) -> [Option<&String>; 3] {
    [
        defaults.script_pre_request.as_ref(),
        defaults.script_post_response.as_ref(),
        defaults.tests.as_ref(),
    ]
}
