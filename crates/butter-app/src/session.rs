//! What sending depends on beyond the request itself, shared by every open
//! request of a collection: the chosen environment, and the values captured
//! from responses so far.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use butter_core::collection::Collection;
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
}

impl EventEmitter<SessionEvent> for Session {}

impl Session {
    /// A session for `collection` with `environment` chosen, when the
    /// collection has it.
    pub fn new(collection: Arc<Collection>, environment: Option<&str>) -> Self {
        let environment = known(&collection, environment);
        Self {
            collection,
            environment,
            captured: BTreeMap::new(),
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
