//! What sending depends on beyond the request itself, shared by every open
//! request of a collection: the chosen environment, the values captured
//! from responses so far, and which environments ask before sending.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::local::LocalSettings;
use butter_core::model::Request;
use gpui::{Context, EventEmitter};

use crate::engine::Job;

pub enum SessionEvent {
    /// Another environment was chosen, or none.
    EnvironmentChosen,
}

pub struct Session {
    collection: Arc<Collection>,
    /// The chosen environment's name as the collection writes it.
    environment: Option<String>,
    /// Values captured from responses, by name. They last until Butter
    /// closes or the collection is closed.
    captured: BTreeMap<String, String>,
    /// The collection's settings for this machine.
    local: LocalSettings,
    /// Why the settings for this machine couldn't be read, if they couldn't.
    /// They aren't written then, so the file is never lost.
    local_error: Option<String>,
}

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
        Self {
            collection,
            environment,
            captured: BTreeMap::new(),
            local,
            local_error,
        }
    }

    /// Whether sending with `environment` asks first.
    pub fn confirms(&self, environment: &str) -> bool {
        self.local.confirms(environment)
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
        if self.local_error.is_none() && self.local.confirms(old) {
            self.local.rename_environment(old, new);
            if let Err(err) = self.local.save(&self.collection.root) {
                log::warn!("can't save the collection's local settings: {err}");
            }
        }
        cx.notify();
    }

    /// An environment was deleted: it no longer asks before sending, so one
    /// made later with the same name starts fresh.
    pub fn environment_deleted(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.local_error.is_none() && self.local.confirms(name) {
            self.local.set_confirms(name, false);
            if let Err(err) = self.local.save(&self.collection.root) {
                log::warn!("can't save the collection's local settings: {err}");
            }
        }
        cx.notify();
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
        if changed {
            cx.emit(SessionEvent::EnvironmentChosen);
        }
        cx.notify();
    }

    pub fn captured(&self) -> &BTreeMap<String, String> {
        &self.captured
    }

    /// Keeps values captured from a response.
    pub fn capture(&mut self, values: Vec<(String, String)>, cx: &mut Context<Self>) {
        if values.is_empty() {
            return;
        }
        self.captured.extend(values);
        cx.notify();
    }

    /// What sending `request`, at `path` in the collection, needs.
    pub fn job(&self, path: &Path, request: Request) -> Job {
        Job {
            collection: Arc::clone(&self.collection),
            path: path.to_owned(),
            request,
            environment: self.environment.clone(),
            runtime: self.captured.clone(),
        }
    }
}

/// The collection's own spelling of `name`, when it has that environment.
fn known(collection: &Collection, name: Option<&str>) -> Option<String> {
    name.and_then(|n| collection.environment(n))
        .map(|e| e.name.clone())
}
