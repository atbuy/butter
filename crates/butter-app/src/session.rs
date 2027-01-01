//! What sending depends on beyond the request itself, shared by every open
//! request of a collection: the chosen environment, the values responses
//! and scripts set so far, which environments ask before sending, and the
//! requests sent so far.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::history::{Record, RunSummary, Store, Summary};
use butter_core::http::ServerCertificate;
use butter_core::local::LocalSettings;
use butter_core::mock::Detour;
use butter_core::model::{Method, Request};
use butter_core::protect::Protection;
use butter_core::python;
use butter_core::secrets::SecretStore;
use butter_core::sending::{Memory, Report};
use butter_core::specification::sync::Changes;
use butter_core::specification::{self, Link};
use gpui::{AppContext as _, Context, EventEmitter, Task};

use crate::engine::{Job, Outcome, PythonRun, RunJob, Sent};
use crate::response_text::Format;

pub enum SessionEvent {
    /// Another environment was chosen, or none.
    EnvironmentChosen,
    /// An environment was protected, unlocked, locked or stopped being
    /// protected.
    ProtectionChanged,
    /// The API specs were looked for again, as they may have changed.
    SpecsRead,
}

/// An API spec the collection names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecPlace {
    /// The folder whose requests it is for, empty for all of them.
    pub dir: PathBuf,
    pub file: PathBuf,
    /// Whether the file is there.
    pub exists: bool,
    /// The address it comes from, when `file` is a copy.
    pub address: Option<String>,
    /// How many operations differ from their requests.
    pub changes: usize,
}

/// The API specs the collection names, with the changes counted `before`.
fn places(collection: &Collection, before: &[SpecPlace]) -> Vec<SpecPlace> {
    specification::links(collection)
        .into_iter()
        .map(|(dir, link)| {
            let file = link.file(None);
            let known = before.iter().find(|place| place.dir == dir);
            SpecPlace {
                exists: file.is_file(),
                changes: known.map_or(0, |place| place.changes),
                dir,
                file,
                address: match link {
                    Link::Address(address) => Some(address.text),
                    Link::File(_) => None,
                },
            }
        })
        .collect()
}

/// How many operations of the spec for `dir` differ from their requests.
fn changes(collection: &Collection, dir: &Path) -> usize {
    let specs = crate::api_spec::of(collection, None);
    let specification = specs.at(dir).and_then(Result::ok);
    specification
        .and_then(|specification| Changes::of(collection, dir, specification).ok())
        .map_or(0, |changes| changes.list.len())
}

/// How long an environment stays unlocked.
pub const UNLOCKED_FOR: Duration = Duration::from_mins(15);

/// How often the time left is looked at while an environment is unlocked.
const LOOK_EVERY: Duration = Duration::from_secs(10);

/// A finished send, to be written to the history.
struct ToKeep {
    path: PathBuf,
    request: Request,
    environment: Option<String>,
    sent: Arc<Sent>,
}

impl ToKeep {
    fn record(&self) -> Option<Record<'_>> {
        let outcome = match &self.sent.outcome {
            Outcome::Response(exchange) => Ok(exchange),
            Outcome::NotSent(err) => Err(err),
            Outcome::NotPrepared(_) => return None,
        };
        Some(Record {
            path: &self.path,
            request: &self.request,
            environment: self.environment.as_deref(),
            outcome,
            secrets: &self.sent.secrets,
            warnings: &self.sent.warnings,
            scripts: Some(&self.sent.report),
            run: None,
            agent: None,
        })
    }
}

pub struct Session {
    collection: Arc<Collection>,
    /// The chosen environment's name as the collection writes it.
    environment: Option<String>,
    /// What responses and scripts set. It lasts until Butter closes or the
    /// collection is closed.
    memory: Memory,
    /// The runtime values in `memory` as text, for completion and hover.
    captured: BTreeMap<String, String>,
    /// Takes the collection's own requests to its mock server.
    detour: Option<Detour>,
    /// What `memory` was before that, and what other servers set since:
    /// nothing a made-up response gave.
    real_memory: Option<Memory>,
    /// The collection's settings for this machine.
    local: LocalSettings,
    /// Why the settings for this machine couldn't be read, if they couldn't.
    /// They aren't written then, so the file is never lost.
    local_error: Option<String>,
    /// Where sent requests are kept.
    history: Option<Store>,
    /// Whether new sends are kept; those kept already stay either way.
    recording: bool,
    /// Finished sends not in the history yet, and whether they are being
    /// written.
    to_keep: Vec<ToKeep>,
    keeping: bool,
    /// The reading of the history under way.
    reading: Task<()>,
    /// The requests sent, newest first.
    sent: Vec<Summary>,
    /// The collection runs kept, newest first.
    runs: Vec<RunSummary>,
    /// The secret store, when tests give their own; otherwise the
    /// collection's is opened where needed.
    secrets: Option<Arc<dyn SecretStore>>,
    /// The protected environments, and those unlocked.
    protection: Protection,
    /// The names of the protected environments; `None` when they can't be
    /// read, and then all count as protected.
    protected: Option<Vec<String>>,
    /// Locks the unlocked environments when their time is up.
    locking: Task<()>,
    /// Whether the collection's Python scripts run on this machine: `None`
    /// until the user answers.
    python_answer: Option<bool>,
    /// The formats chosen for the responses of requests, by their paths.
    /// They last until Butter or the collection is closed.
    response_formats: BTreeMap<PathBuf, Format>,
    /// The API specs the collection names; `None` until looked for.
    specs: Option<Vec<SpecPlace>>,
    looking: Task<()>,
}

/// Opens a collection's secret store, off the UI thread: the keyring may
/// take a moment to answer.
pub type OpenSecrets = Box<dyn FnOnce() -> Arc<dyn SecretStore> + Send>;

/// The secret store of the collection in `root`, for one that isn't open.
#[cfg(not(test))]
pub fn store_of(root: &Path) -> Arc<dyn SecretStore> {
    Arc::from(butter_core::secrets::open(root))
}

/// Tests never reach this computer's keyring.
#[cfg(test)]
pub fn store_of(_: &Path) -> Arc<dyn SecretStore> {
    Arc::new(butter_core::secrets::MemoryStore::new())
}

/// Opens every place the collection's secrets may be in, the one in use
/// first, without what protects them. Only for protecting an environment and
/// for undoing it.
pub type OpenPlaces = Box<dyn FnOnce() -> Vec<Box<dyn SecretStore>> + Send>;

impl EventEmitter<SessionEvent> for Session {}

impl Session {
    /// A session for `collection` with `environment` chosen, when the
    /// collection has it.
    pub fn new(collection: Arc<Collection>, environment: Option<&str>) -> Self {
        let environment = known(&collection, environment);
        let (local, local_error) = match LocalSettings::load(&collection.root) {
            Ok(local) => (local, None),
            Err(err) => {
                log::warn!("{err}");
                (LocalSettings::default(), Some(err))
            }
        };
        let protection = protection_of(&collection.root);
        Self {
            protected: names(&protection),
            protection,
            locking: Task::ready(()),
            environment,
            memory: Memory::new(),
            captured: BTreeMap::new(),
            detour: None,
            real_memory: None,
            response_formats: BTreeMap::new(),
            specs: None,
            looking: Task::ready(()),
            local,
            local_error,
            history: None,
            recording: true,
            to_keep: Vec::new(),
            keeping: false,
            reading: Task::ready(()),
            sent: Vec::new(),
            runs: Vec::new(),
            // Tests never reach this computer's keyring.
            #[cfg(test)]
            secrets: Some(Arc::new(butter_core::secrets::MemoryStore::new())),
            #[cfg(not(test))]
            secrets: None,
            python_answer: python_answer(&collection.root),
            collection,
        }
    }

    /// Keeps secrets in `store` instead of the collection's.
    pub fn use_secret_store(&mut self, store: Arc<dyn SecretStore>) {
        self.secrets = Some(store);
    }

    /// What opens the collection's secret store.
    pub fn open_secrets(&self) -> OpenSecrets {
        let fixed = self.secrets.clone();
        let root = self.collection.root.clone();
        let protection = self.protection.clone();
        Box::new(move || {
            Arc::from(match fixed {
                Some(store) => protection.guard(Box::new(store)),
                None => butter_core::secrets::open_with(&root, &protection),
            })
        })
    }

    /// What opens the places the collection's secrets are kept in.
    pub fn open_places(&self) -> OpenPlaces {
        let fixed = self.secrets.clone();
        let root = self.collection.root.clone();
        Box::new(move || match fixed {
            Some(store) => vec![Box::new(store) as Box<dyn SecretStore>],
            None => butter_core::secrets::places(&root),
        })
    }

    // ----- Protected environments -----

    pub fn protection(&self) -> &Protection {
        &self.protection
    }

    /// Whether the secrets of `environment` need a password.
    pub fn is_protected(&self, environment: &str) -> bool {
        self.protected.as_ref().is_none_or(|names| {
            names
                .iter()
                .any(|n| n.to_lowercase() == environment.to_lowercase())
        })
    }

    /// Whether the password of `environment` is needed before it is used.
    pub fn is_locked(&self, environment: &str) -> bool {
        self.is_protected(environment) && self.protection.unlocked_for(environment).is_none()
    }

    /// The whole minutes until `environment` locks again, from 1; `None`
    /// when it isn't unlocked.
    pub fn minutes_left(&self, environment: &str) -> Option<u64> {
        if !self.is_protected(environment) {
            return None;
        }
        let left = self.protection.unlocked_for(environment)?;
        Some(left.as_secs().div_ceil(60).max(1))
    }

    /// Whether sending requests with these methods and `environment` asks
    /// first: a protected one asks unless all of them only read.
    pub fn asks_to_send(
        &self,
        environment: &str,
        methods: impl IntoIterator<Item = Option<Method>>,
    ) -> bool {
        if self.is_protected(environment) {
            return !methods.into_iter().all(|m| m.is_none_or(Method::is_safe));
        }
        self.confirms(environment)
    }

    pub fn lock(&mut self, environment: &str, cx: &mut Context<Self>) {
        self.protection.lock(environment);
        self.protection_changed(cx);
    }

    /// Reads which environments are protected again, and keeps watch over
    /// the unlocked ones.
    pub fn protection_changed(&mut self, cx: &mut Context<Self>) {
        self.protected = names(&self.protection);
        cx.emit(SessionEvent::ProtectionChanged);
        cx.notify();
        let mut unlocked = self.count_unlocked();
        if unlocked == 0 {
            self.locking = Task::ready(());
            return;
        }
        self.locking = cx.spawn(async move |this, cx| {
            while unlocked > 0 {
                cx.background_executor().timer(LOOK_EVERY).await;
                let now = this.update(cx, |this, cx| {
                    let now = this.count_unlocked();
                    if now != unlocked {
                        cx.emit(SessionEvent::ProtectionChanged);
                    }
                    // The time left is shown.
                    cx.notify();
                    now
                });
                let Ok(now) = now else {
                    return;
                };
                unlocked = now;
            }
        });
    }

    fn count_unlocked(&self) -> usize {
        self.protected
            .iter()
            .flatten()
            .filter(|name| self.protection.unlocked_for(name).is_some())
            .count()
    }

    /// Keeps sent requests in `store`, and reads the ones kept before.
    pub fn keep_history(&mut self, store: Store, cx: &mut Context<Self>) {
        self.history = Some(store.clone());
        self.reload_history(store, cx);
    }

    /// Reads the history off the UI thread. A newer reading takes the place
    /// of one under way, so an older list never replaces a newer one.
    fn reload_history(&mut self, store: Store, cx: &mut Context<Self>) {
        self.reading = cx.spawn(async move |this, cx| {
            let (list, runs) = cx
                .background_spawn(async move { (store.list(), store.runs()) })
                .await;
            this.update(cx, |this, cx| {
                this.sent = list;
                this.runs = runs;
                cx.notify();
            })
            .ok();
        });
    }

    /// The sends as read again just now.
    pub fn set_history(&mut self, sent: Vec<Summary>, cx: &mut Context<Self>) {
        self.sent = sent;
        cx.notify();
    }

    /// Reads the history again, as after a run kept its sends.
    pub fn refresh_history(&mut self, cx: &mut Context<Self>) {
        if let Some(store) = self.history.clone() {
            self.reload_history(store, cx);
        }
    }

    /// The collection runs kept, newest first.
    pub fn runs(&self) -> &[RunSummary] {
        &self.runs
    }

    /// Forgets a run and the requests it sent.
    pub fn forget_run(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.history.clone() else {
            return;
        };
        self.runs.retain(|r| r.id != id);
        self.sent.retain(|s| s.run.as_deref() != Some(id));
        cx.notify();
        let id = id.to_owned();
        cx.background_spawn(async move {
            if let Err(err) = store.remove_run(&id) {
                log::warn!("can't remove the run from the history: {err}");
            }
        })
        .detach();
    }

    /// Keeps the requests sent from now on, or stops keeping them.
    pub fn set_recording(&mut self, on: bool) {
        self.recording = on;
    }

    /// The requests sent, newest first.
    pub fn history(&self) -> &[Summary] {
        &self.sent
    }

    pub fn history_store(&self) -> Option<&Store> {
        self.history.as_ref()
    }

    /// Keeps a finished send, off the UI thread. Requests that couldn't be
    /// prepared weren't sent, so aren't kept.
    pub fn record(
        &mut self,
        path: PathBuf,
        request: Request,
        environment: Option<String>,
        sent: Arc<Sent>,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.history.clone().filter(|_| self.recording) else {
            return;
        };
        if matches!(sent.outcome, Outcome::NotPrepared(_)) {
            return;
        }
        self.to_keep.push(ToKeep {
            path,
            request,
            environment,
            sent,
        });
        if self.keeping {
            return;
        }
        self.keeping = true;
        let root = self.collection.root.clone();
        // One at a time, so no two change the files at once; what finishes
        // meanwhile is kept in one go after. The session stays until all is
        // kept, even when its collection is closed.
        let this = cx.entity();
        cx.spawn(async move |_, cx| {
            loop {
                let batch = this.update(cx, |this, cx| {
                    let batch = std::mem::take(&mut this.to_keep);
                    if batch.is_empty() {
                        this.keeping = false;
                        this.reload_history(store.clone(), cx);
                    }
                    batch
                });
                if batch.is_empty() {
                    break;
                }
                let (store, root) = (store.clone(), root.clone());
                cx.background_spawn(async move {
                    let records = batch.iter().filter_map(ToKeep::record);
                    if let Err(err) = store.add_all(records, &root) {
                        log::warn!("can't keep the request in the history: {err}");
                    }
                })
                .await;
            }
        })
        .detach();
    }

    /// Forgets one sent request.
    pub fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(store) = self.history.clone() else {
            return;
        };
        self.sent.retain(|s| s.id != id);
        cx.notify();
        let id = id.to_owned();
        cx.background_spawn(async move {
            if let Err(err) = store.remove(&id) {
                log::warn!("can't remove the request from the history: {err}");
            }
        })
        .detach();
    }

    /// Forgets every sent request.
    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.history.clone() else {
            return;
        };
        self.sent.clear();
        self.runs.clear();
        self.to_keep.clear();
        // What is being read is from before.
        self.reading = Task::ready(());
        cx.notify();
        cx.background_spawn(async move {
            if let Err(err) = store.clear() {
                log::warn!("can't clear the history: {err}");
            }
        })
        .detach();
    }

    /// Whether sending with `environment` asks first.
    pub fn confirms(&self, environment: &str) -> bool {
        self.local.confirms(environment)
    }

    /// The colour of the chosen environment, when it has one.
    pub fn environment_color(&self) -> Option<gpui::Hsla> {
        self.collection
            .environment(self.environment()?)
            .and_then(crate::env_color::of)
    }

    /// Sets whether sending with `environment` asks first, and remembers it
    /// on this machine.
    ///
    /// # Errors
    ///
    /// Returns a message when it can't be remembered.
    pub fn set_confirms(
        &mut self,
        environment: &str,
        confirm: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(err) = &self.local_error {
            return Err(err.clone());
        }
        self.local.set_confirms(environment, confirm);
        cx.notify();
        self.local
            .save(&self.collection.root)
            .map_err(|err| format!("Couldn't save the setting: {err}"))
    }

    /// What to show a request's responses as.
    pub fn response_format(&self, path: &Path) -> Format {
        self.response_formats.get(path).copied().unwrap_or_default()
    }

    pub fn set_response_format(&mut self, path: PathBuf, format: Format) {
        self.response_formats.insert(path, format);
    }

    /// An environment was renamed: it stays chosen, and keeps asking before
    /// sending if it did.
    pub fn environment_renamed(&mut self, old: &str, new: &str, cx: &mut Context<Self>) {
        if self
            .environment
            .as_deref()
            .is_some_and(|e| e.eq_ignore_ascii_case(old))
        {
            self.environment = Some(new.to_owned());
            cx.emit(SessionEvent::EnvironmentChosen);
        }
        self.read_local_again();
        if self.local_error.is_none() {
            let confirms = self.local.confirms(old);
            self.local.rename_environment(old, new);
            if self.local.also_checks_renamed(old, Some(new)) || confirms {
                self.save_local();
            }
        }
        crate::agents::environment_moved(&self.collection.root, old, Some(new), cx);
        self.protection_changed(cx);
    }

    /// An environment was deleted: it no longer asks before sending, so one
    /// made later with the same name starts fresh.
    pub fn environment_deleted(&mut self, name: &str, cx: &mut Context<Self>) {
        self.read_local_again();
        if self.local_error.is_none() {
            let confirms = self.local.confirms(name);
            self.local.set_confirms(name, false);
            if self.local.also_checks_renamed(name, None) || confirms {
                self.save_local();
            }
        }
        crate::agents::environment_moved(&self.collection.root, name, None, cx);
        self.protection_changed(cx);
    }

    /// A request or folder was renamed, moved, or deleted when there is no
    /// `new`: what is kept for it on this machine follows.
    pub fn request_moved(&mut self, old: &Path, new: Option<&Path>, cx: &mut Context<Self>) {
        let formats = std::mem::take(&mut self.response_formats);
        self.response_formats = formats
            .into_iter()
            .filter_map(|(path, format)| match (path.strip_prefix(old), new) {
                (Err(_), _) => Some((path, format)),
                (Ok(_), None) => None,
                (Ok(rest), Some(new)) if rest.as_os_str().is_empty() => {
                    Some((new.to_owned(), format))
                }
                (Ok(rest), Some(new)) => Some((new.join(rest), format)),
            })
            .collect();
        if self.local_error.is_none() && self.local.request_moved(old, new) {
            self.save_local();
            cx.notify();
        }
    }

    fn save_local(&self) {
        if let Err(err) = self.local.save(&self.collection.root) {
            log::warn!("can't save the collection's local settings: {err}");
        }
    }

    /// Takes the settings for this machine from their file, which what else
    /// changes the collection writes to.
    fn read_local_again(&mut self) {
        if self.local_error.is_none()
            && let Ok(local) = LocalSettings::load(&self.collection.root)
        {
            self.local = local;
        }
    }

    pub fn collection(&self) -> &Arc<Collection> {
        &self.collection
    }

    pub fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    pub fn set_environment(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let name = known(&self.collection, name);
        if name != self.environment {
            self.environment = name;
            cx.emit(SessionEvent::EnvironmentChosen);
            cx.notify();
        }
    }

    /// After the collection was read again. The environment stays chosen
    /// while it exists.
    pub fn set_collection(&mut self, collection: Arc<Collection>, cx: &mut Context<Self>) {
        let environment = known(&collection, self.environment.as_deref());
        let changed = environment != self.environment;
        self.collection = collection;
        self.environment = environment;
        // Importing or choosing an API spec may have written to them.
        self.read_local_again();
        self.look_for_specs(cx);
        if changed {
            cx.emit(SessionEvent::EnvironmentChosen);
        }
        cx.notify();
    }

    // ----- API specs -----

    /// The API specs the collection names, its own first; `None` until they
    /// were looked for.
    pub fn specs(&self) -> Option<&[SpecPlace]> {
        self.specs.as_deref()
    }

    /// The one for the request or folder at `path`.
    pub fn spec_for(&self, path: &Path) -> Option<&SpecPlace> {
        self.specs
            .iter()
            .flatten()
            .filter(|place| path.starts_with(&place.dir))
            .max_by_key(|place| place.dir.components().count())
    }

    /// The folder `old` is at `new` now, and its API spec with it.
    pub fn specs_moved(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        for place in self.specs.iter_mut().flatten() {
            if let Some(dir) = crate::paths::moved(&place.dir, old, new) {
                place.dir = dir;
                cx.notify();
            }
        }
    }

    /// Finds out which API specs there are, then how many changes each has,
    /// off the UI thread.
    pub fn look_for_specs(&mut self, cx: &mut Context<Self>) {
        let collection = Arc::clone(&self.collection);
        let before = self.specs.clone().unwrap_or_default();
        self.looking = cx.spawn(async move |this, cx| {
            let mut found = cx
                .background_spawn({
                    let collection = Arc::clone(&collection);
                    async move { places(&collection, &before) }
                })
                .await;
            this.update(cx, |this, cx| this.found_specs(&found, cx))
                .ok();
            // A long spec takes a while to compare; its row doesn't wait.
            let counted = cx
                .background_spawn(async move {
                    for place in &mut found {
                        place.changes = changes(&collection, &place.dir);
                    }
                    found
                })
                .await;
            this.update(cx, |this, cx| {
                this.found_specs(&counted, cx);
                cx.emit(SessionEvent::SpecsRead);
            })
            .ok();
        });
    }

    fn found_specs(&mut self, found: &[SpecPlace], cx: &mut Context<Self>) {
        if self.specs.as_deref() != Some(found) {
            self.specs = Some(found.to_vec());
            cx.notify();
        }
    }

    pub fn captured(&self) -> &BTreeMap<String, String> {
        &self.captured
    }

    /// Keeps what the responses and scripts of a send with `environment`
    /// set, for the sends after.
    pub fn remember(&mut self, report: &Report, environment: Option<&str>, cx: &mut Context<Self>) {
        match (&report.mocked, &mut self.real_memory) {
            // It was on its way when that was turned off.
            (Some(_), None) => return,
            (None, Some(real)) => real.record(report, environment),
            _ => {}
        }
        let before = self.memory.clone();
        self.memory.record(report, environment);
        if self.memory != before {
            self.captured = self.memory.runtime_text();
            cx.notify();
        }
    }

    /// Forgets the values scripts set in `environment` without saving
    /// them, so its saved values count again.
    pub fn forget_environment_values(&mut self, environment: &str) {
        self.memory.forget_environment(environment);
        if let Some(real) = &mut self.real_memory {
            real.forget_environment(environment);
        }
    }

    /// Whether the collection's own requests go to its mock server.
    pub fn is_mocked(&self) -> bool {
        self.detour.is_some()
    }

    /// Sends the collection's own requests to its mock server, or to the real
    /// one again. The values its responses set are forgotten then.
    pub fn set_detour(&mut self, detour: Option<Detour>, cx: &mut Context<Self>) {
        if detour.is_some() {
            self.real_memory.get_or_insert_with(|| self.memory.clone());
        } else if let Some(real) = self.real_memory.take() {
            self.memory = real;
            self.captured = self.memory.runtime_text();
        }
        self.detour = detour;
        cx.notify();
    }

    /// What sending `request`, at `path` in the collection, needs.
    pub fn job(&self, path: &Path, request: Request) -> Job {
        self.job_with(path, request, self.environment.clone())
    }

    /// As [`Self::job`], with this environment or none, whichever is chosen.
    pub fn job_with(&self, path: &Path, request: Request, environment: Option<String>) -> Job {
        Job {
            collection: Arc::clone(&self.collection),
            path: path.to_owned(),
            request,
            environment,
            memory: self.memory.clone(),
            local: self.local.clone(),
            secrets: self.secrets.clone(),
            protection: self.protection.for_a_run(),
            cancel: Arc::default(),
            python: self.python_run(),
            several: false,
            detour: self.detour.clone(),
        }
    }

    /// What running the folder at `start` (empty for the collection)
    /// needs. Its sends are kept when sends are being kept.
    pub fn run_job(
        &self,
        start: &Path,
        name: &str,
        settings: butter_core::runner::Settings,
        data_file: Option<String>,
    ) -> RunJob {
        RunJob {
            collection: Arc::clone(&self.collection),
            start: start.to_owned(),
            name: name.to_owned(),
            environment: self.environment.clone(),
            memory: self.memory.clone(),
            local: self.local.clone(),
            secrets: self.secrets.clone(),
            protection: self.protection.for_a_run(),
            settings,
            data_file,
            history: self.history.clone().filter(|_| self.recording),
            run_id: Store::new_run_id(),
            python: self.python_run(),
            detour: self.detour.clone(),
        }
    }

    /// Trusts the certificate a server presented, as it is, for that server.
    ///
    /// # Errors
    ///
    /// Returns a message when it can't be remembered.
    pub fn trust_certificate(
        &mut self,
        certificate: &ServerCertificate,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.change_local(|local| local.trust_certificate(certificate), cx)
    }

    /// Stops checking certificates for `server` (`host:port`).
    ///
    /// # Errors
    ///
    /// Returns a message when it can't be remembered.
    pub fn skip_certificate_checks(
        &mut self,
        server: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.change_local(|local| local.set_skip_certificate_checks(server, true), cx)
    }

    /// The collection's settings for this machine.
    pub fn local(&self) -> &LocalSettings {
        &self.local
    }

    /// Why the collection's settings for this machine can't be read, when
    /// they can't; they aren't changed then.
    pub fn local_error(&self) -> Option<&str> {
        self.local_error.as_deref()
    }

    /// Changes the collection's settings for this machine and saves them.
    ///
    /// # Errors
    ///
    /// Returns a message when they can't be read or saved.
    /// Whether the collection's Python scripts run on this machine: `None`
    /// until the user answers.
    pub fn python_answer(&self) -> Option<bool> {
        self.python_answer
    }

    /// Keeps the answer, or forgets it with `None` so Butter asks again.
    ///
    /// # Errors
    ///
    /// Returns a message when it can't be kept; it holds for this session
    /// all the same.
    pub fn set_python_answer(
        &mut self,
        allow: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.python_answer = allow;
        cx.notify();
        let Some(file) = crate::paths::python_trust_file() else {
            return Ok(());
        };
        let mut trust = python::Trust::load(&file);
        trust.decide(&self.collection.root, allow);
        trust
            .save(&file)
            .map_err(|err| format!("Couldn't keep the answer: {err}"))
    }

    /// The Python chosen for this collection on this machine; `None` for
    /// the one for all collections.
    pub fn python_choice(&self) -> Option<python::Choice> {
        self.local.python()
    }

    /// # Errors
    ///
    /// Returns a message when the choice can't be saved.
    pub fn set_python_choice(
        &mut self,
        choice: Option<python::Choice>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = self.change_local(|local| local.set_python(choice), cx);
        python::forget_found();
        butter_core::script::stop_idle_workers();
        crate::language_server::stop_all();
        result
    }

    /// The setup the collection's Python scripts run with.
    pub fn python_setup(&self) -> python::Setup {
        let choice = self.local.python().unwrap_or_else(default_python);
        let data = crate::paths::data_dir().unwrap_or_else(|| self.collection.root.join(".butter"));
        python::Setup {
            choice,
            venv: python::butter_venv(&data),
        }
    }

    fn python_run(&self) -> PythonRun {
        match self.python_answer {
            None => PythonRun::Undecided,
            Some(false) => PythonRun::Refused,
            Some(true) => PythonRun::Allowed(self.python_setup()),
        }
    }

    /// Whether sending `request`, at `path`, would run Python scripts the
    /// user hasn't been asked about.
    pub fn asks_about_python(&self, path: &Path, request: &Request) -> bool {
        self.python_answer.is_none()
            && (!request.python.is_empty()
                || self.settings_have_python(&self.collection.folders_of(path)))
    }

    /// Whether running `start` (empty for the collection) would run Python
    /// scripts the user hasn't been asked about.
    pub fn run_asks_about_python(&self, start: &Path) -> bool {
        self.python_answer.is_none()
            && butter_core::runner::requests(&self.collection, start, None)
                .iter()
                .any(|(folders, entry)| {
                    !entry.request.python.is_empty() || self.settings_have_python(folders)
                })
    }

    fn settings_have_python(&self, folders: &[&butter_core::collection::Folder]) -> bool {
        !self.collection.defaults.python.is_empty()
            || folders.iter().any(|f| !f.defaults.python.is_empty())
    }

    pub fn change_local(
        &mut self,
        change: impl FnOnce(&mut LocalSettings),
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(err) = &self.local_error {
            return Err(err.clone());
        }
        change(&mut self.local);
        cx.notify();
        self.local
            .save(&self.collection.root)
            .map_err(|err| format!("Couldn't save the setting: {err}"))
    }
}

fn protection_of(root: &Path) -> Protection {
    // Tests never reach the user's own data.
    if cfg!(test) {
        Protection::in_folder(root, &root.join(".butter/protected"))
    } else {
        Protection::new(root)
    }
}

/// The protected environments, or `None` when they can't be read.
fn names(protection: &Protection) -> Option<Vec<String>> {
    protection
        .names()
        .inspect_err(|err| log::warn!("can't tell which environments are protected: {err}"))
        .ok()
}

/// The answer kept on this machine about running the Python scripts of the
/// collection at `root`.
fn python_answer(root: &Path) -> Option<bool> {
    let file = crate::paths::python_trust_file()?;
    python::Trust::load(&file).decision(root)
}

/// The Python chosen for all collections.
pub fn default_python() -> python::Choice {
    crate::paths::python_defaults_file()
        .and_then(|file| python::Defaults::load(&file).ok())
        .map_or_default(|d| d.interpreter)
}

/// The collection's own spelling of `name`, when it has that environment.
fn known(collection: &Collection, name: Option<&str>) -> Option<String> {
    name.and_then(|n| collection.environment(n))
        .map(|e| e.name.clone())
}
