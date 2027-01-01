//! Sending a collection's own requests to its mock server.

use std::sync::Arc;

use url::Url;

use super::server::Settings;
use super::{Answered, Mock, Received, path};
use crate::http::Exchange;
use crate::prepare::Prepared;
use crate::vars::{Issue, placeholders};

/// Takes the requests to a collection's own API to its mock server instead.
/// Those to other servers go where they always do.
///
/// A client is given one with [`crate::http::Client::use_detour`].
#[derive(Debug, Clone)]
pub struct Detour {
    /// What the server answers with.
    settings: Arc<Settings>,
    /// Without a slash at its end: `http://127.0.0.1:4010`.
    to: String,
}

impl Detour {
    /// To the server on `port` of this computer, which answers with
    /// `settings`.
    pub fn new(settings: Arc<Settings>, port: u16) -> Self {
        Self {
            settings,
            to: format!("http://127.0.0.1:{port}"),
        }
    }

    /// Where a request goes instead, if it does: `written` is its URL with
    /// its variables, and `url` with their values.
    ///
    /// An address that is a variable counts as the collection's own, whatever
    /// its value: sending it to a real server by mistake is worse.
    pub fn of(&self, written: &str, url: &str) -> Option<String> {
        let is_variable = path::parts(written).is_some_and(|(start, _)| start.contains("{{"));
        if is_variable {
            Some(self.instead_of(url))
        } else {
            self.of_url(url)
        }
    }

    /// As [`Detour::of`], for an address nothing more is known of, such as
    /// one a redirect leads to.
    pub fn of_url(&self, url: &str) -> Option<String> {
        self.settings
            .mock()
            .is_own(url)
            .then(|| self.instead_of(url))
    }

    fn instead_of(&self, url: &str) -> String {
        let target = path::parts(url).map_or("", |(_, target)| target);
        let slash = if target.starts_with('/') { "" } else { "/" };
        format!("{}{slash}{target}", self.to)
    }

    /// Whether `url` is the mock server's.
    pub fn leads_to(&self, url: &Url) -> bool {
        url.origin().ascii_serialization() == self.to
    }

    /// Leaves out what is missing from the address of a request it takes, as
    /// the address isn't used.
    pub fn pardon(&self, written: &str, prepared: &mut Prepared) {
        if self.of(written, &prepared.request.url).is_none() {
            return;
        }
        let Some((start, _)) = path::parts(written) else {
            return;
        };
        let unused = placeholders(start);
        let (issues, places) = std::mem::take(&mut prepared.issues)
            .into_iter()
            .zip(std::mem::take(&mut prepared.issue_places))
            .filter(|(issue, places)| {
                let (Issue::Missing(name)
                | Issue::SecretUnavailable { name, .. }
                | Issue::Cycle(name)) = issue;
                // Used elsewhere too, it still matters.
                places.len() > 1 || !unused.iter().any(|unused| unused.name == *name)
            })
            .unzip();
        prepared.issues = issues;
        prepared.issue_places = places;
    }

    /// What answers now, to ask [`Answering::of`] once there is a response.
    pub fn now(&self) -> Answering {
        Answering {
            mock: self.settings.mock(),
            to: self.to.clone(),
        }
    }
}

/// What answered while a request was on its way.
#[derive(Debug, Clone)]
pub struct Answering {
    mock: Arc<Mock>,
    to: String,
}

impl Answering {
    /// What gave the response of `exchange`, if the mock server did.
    pub fn of(&self, exchange: &Exchange) -> Option<Answered> {
        let request = &exchange.hops.last()?.request;
        let target = request.url.strip_prefix(&self.to)?;
        let prefer = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("prefer"))
            .map(|(_, value)| value.as_str());
        let outcome = self.mock.answer(&Received {
            method: &request.method,
            target,
            prefer,
        });
        Some(Answered::of(&outcome))
    }
}
