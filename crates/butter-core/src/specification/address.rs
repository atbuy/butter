//! API descriptions that come from an address, such as the one a web
//! framework serves for the API it runs.
//!
//! The collection keeps the address, which may use variables
//! (`{{baseUrl}}/openapi.json`), and a copy of what was there when it was
//! last fetched, so requests can be compared without a connection. With
//! variables in the address each environment has a copy of its own. The
//! requests follow the description of one environment; the others only say
//! what responses from theirs look like.
//!
//! Nothing is fetched on its own: only [`fetch`] uses the network. What an
//! address needs is only its URL: the collection's headers and auth aren't
//! sent, as the address may be anyone's.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{KEY_ENVIRONMENT, MAX_FILE, Remembered, Specification, sync, write_keys};
use crate::collection::request_file::write_atomically;
use crate::collection::{Collection, Format};
use crate::http::{Client, HttpRequest, Options, status_reason};
use crate::json_format;
use crate::local::LocalSettings;
use crate::model::Request;
use crate::secrets::{MemoryStore, SecretStore};
use crate::vars::{Resolved, Variables, placeholders};

/// What the copies' names start with: `spec-copy.Local.json`.
const COPY: &str = "spec-copy";
/// What a copy can be, the one written for JSON first.
const KINDS: [&str; 2] = ["json", "yaml"];
const TIMEOUT: Duration = Duration::from_secs(30);
/// What a secret in an address is shown as.
const MASK: &str = "••••••";

/// Whether what names a description is an address rather than a file.
pub fn is_address(text: &str) -> bool {
    let text = text.trim();
    text.contains("://") || text.starts_with("{{")
}

/// Where a description comes from, when that is an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    root: PathBuf,
    /// The folder whose requests it is for, empty for all of them.
    pub dir: PathBuf,
    /// As it is written, with its variables.
    pub text: String,
    /// The environment whose description the requests follow, by choice or
    /// as it is the only one there is a copy for.
    pub follows: Option<String>,
}

impl Address {
    pub(super) fn new(collection: &Collection, dir: &Path, text: &str) -> Self {
        let mut address = Self {
            root: collection.root.clone(),
            dir: dir.to_path_buf(),
            text: text.trim().to_owned(),
            follows: None,
        };
        if address.per_environment() {
            address.follows = written(collection, dir)
                .or_else(|| {
                    let mut names = collection.environments.iter().map(|e| &e.name);
                    names.find(|n| address.copy(Some(n)).is_some()).cloned()
                })
                .or_else(|| match collection.environments.as_slice() {
                    [only] => Some(only.name.clone()),
                    _ => None,
                });
        }
        address
    }

    /// Whether it uses variables, so that each environment has its own.
    pub fn per_environment(&self) -> bool {
        !placeholders(&self.text).is_empty()
    }

    /// The copy fetched with `environment`, if there is one. An address
    /// without variables has the same for all.
    pub fn copy(&self, environment: Option<&str>) -> Option<PathBuf> {
        KINDS
            .iter()
            .map(|kind| self.copy_path(environment, kind))
            .find(|path| path.is_file())
    }

    fn copy_path(&self, environment: Option<&str>, kind: &str) -> PathBuf {
        let name = match environment.filter(|_| self.per_environment()) {
            Some(name) => format!("{COPY}.{}.{kind}", file_safe(name)),
            None => format!("{COPY}.{kind}"),
        };
        self.root.join(&self.dir).join(name)
    }

    /// The environment whose description counts for `environment`: its own,
    /// or the one the requests follow when it has none.
    pub fn used<'a>(&'a self, environment: Option<&'a str>) -> Option<&'a str> {
        environment
            .filter(|name| self.per_environment() && self.copy(Some(name)).is_some())
            .or(self.follows.as_deref())
    }

    /// The copy that counts for `environment`, which may not be there yet.
    pub fn file(&self, environment: Option<&str>) -> PathBuf {
        let used = self.used(environment);
        self.copy(used)
            .unwrap_or_else(|| self.copy_path(used, KINDS[0]))
    }

    /// The copy fetched with `environment`, read. Never another one in its
    /// place: `None` when that environment has none.
    ///
    /// # Errors
    ///
    /// Returns why it can't be used, as a sentence without its period.
    pub fn read_copy(&self, environment: &str) -> Result<Option<Specification>, String> {
        self.copy(Some(environment))
            .map(|file| Specification::read(&file))
            .transpose()
    }

    /// The address to fetch with an environment, and the secrets in it.
    ///
    /// # Errors
    ///
    /// Names the variables without a value, as a sentence without its
    /// period.
    pub fn resolve(
        &self,
        collection: &Collection,
        environment: Option<&str>,
        secrets: &dyn SecretStore,
    ) -> Result<Resolved, String> {
        let folders = collection.folders_of(&self.dir);
        let environment = environment.and_then(|name| collection.environment(name));
        let vars = Variables::for_request(
            collection,
            &folders,
            &Request::default(),
            environment,
            secrets,
        );
        let mut resolved = vars.resolve(&self.text);
        if let Some(issue) = resolved.issues.first() {
            let place = environment.map_or_else(String::new, |e| format!(" in {}", e.name));
            return Err(format!("{} can't be fetched{place}: {issue}", self.text));
        }
        let text = resolved.text.trim();
        if text.starts_with('/') {
            let place = environment.map_or("the collection", |e| e.name.as_str());
            return Err(format!(
                "{} can't be fetched: {place} has no host for it",
                self.text
            ));
        }
        resolved.text = if text.contains("://") {
            text.to_owned()
        } else {
            format!("http://{text}")
        };
        Ok(resolved)
    }

    /// Keeps `text`, fetched with `environment`, as its copy. The first one
    /// kept is the one the requests follow.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be written, as a sentence without its period.
    pub fn save(
        &mut self,
        collection: &Collection,
        environment: Option<&str>,
        text: &str,
    ) -> Result<Saved, String> {
        let environment = environment
            .filter(|_| self.per_environment())
            .map(|name| known(collection, name));
        let environment = environment.as_deref();
        let is_json = text.trim_start().starts_with('{');
        // One value a line, so that Git shows what changed.
        let text = match json_format::format(text) {
            Ok(formatted) if is_json => formatted,
            _ => text.to_owned(),
        };
        let text = format!("{}\n", text.trim_end());
        let kind = KINDS[usize::from(!is_json)];
        let file = self.copy_path(environment, kind);
        let before = self.copy(environment);
        let changed = before.as_deref() != Some(&file)
            || fs::read_to_string(&file).ok().as_deref() != Some(&text);
        if changed {
            write_atomically(&file, &text)
                .map_err(|err| format!("can't write {}: {err}", file.display()))?;
            if let Some(before) = before.filter(|before| *before != file) {
                let _ = fs::remove_file(before);
            }
        }
        if let Some(name) = environment
            && written(collection, &self.dir).is_none()
        {
            // Written down, so that it doesn't change with who fetches what.
            let kept = |name: &String| self.copy(Some(name)).is_some();
            let follows = self.follows.clone().filter(kept);
            let follows = follows.unwrap_or_else(|| name.to_owned());
            follow(collection, &self.dir, &follows)?;
            self.follows = Some(follows);
        }
        // Only this computer knows when it asked: a date in the collection
        // would change with every fetch.
        if let Ok(mut local) = LocalSettings::load(&self.root) {
            local.set_fetched(
                &self.dir,
                environment.unwrap_or_default(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs()),
            );
            let _ = local.save(&self.root);
        }
        if self.used(environment) == self.follows.as_deref() {
            // Without it the first sync only asks about more than it has to.
            let _ = sync::seed(&self.root, &self.dir, &file);
        }
        Ok(Saved { file, changed })
    }

    /// When the copy for `environment` was fetched on this computer.
    pub fn fetched(&self, local: &LocalSettings, environment: Option<&str>) -> Option<SystemTime> {
        let name = environment.filter(|_| self.per_environment());
        let at = local.fetched(&self.dir, name.unwrap_or_default())?;
        self.copy(name)?;
        UNIX_EPOCH.checked_add(Duration::from_secs(at))
    }
}

/// What [`Address::save`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub file: PathBuf,
    /// Whether it isn't what was kept before.
    pub changed: bool,
}

/// An environment's name as its file spells it.
fn known(collection: &Collection, name: &str) -> String {
    collection
        .environment(name)
        .map_or_else(|| name.to_owned(), |e| e.name.clone())
}

/// `name` without what a file's name can't hold.
fn file_safe(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect()
}

/// The environment the collection says to follow, if it still has it.
fn written(collection: &Collection, dir: &Path) -> Option<String> {
    let name = super::chosen(collection, dir)?;
    collection.environment(&name).map(|e| e.name.clone())
}

/// Has the requests in `dir` follow the description of `environment`.
///
/// # Errors
///
/// Returns why it couldn't be written down.
pub fn follow(collection: &Collection, dir: &Path, environment: &str) -> Result<(), String> {
    let name = known(collection, environment);
    if collection.format == Format::Butter {
        write_keys(collection, dir, &[(KEY_ENVIRONMENT, Some(&name))])
    } else {
        sync::set_environment(&collection.root, dir, &name)
    }
}

/// Remembers that the requests in `dir`, relative to the collection and
/// empty for all of it, come from the description at `text`, an address.
/// Copies of what another address had are deleted.
///
/// # Errors
///
/// Returns why it couldn't be written down.
pub fn remember_address(
    collection: &Collection,
    dir: &Path,
    text: &str,
    follows: Option<&str>,
) -> Result<Remembered, String> {
    let text = text.trim();
    if !is_address(text) {
        return Err(format!(
            "`{text}` isn't an address: it starts with http://, https:// or a variable"
        ));
    }
    // Others read the collection.
    if let Some((_, rest)) = text.split_once("://")
        && let Some((user, _)) = rest
            .split(['/', '?', '#'])
            .next()
            .and_then(|a| a.split_once('@'))
        && placeholders(user).is_empty()
    {
        return Err(
            "the address isn't remembered, as it has a user name or password in it: put a secret variable in its place"
                .to_owned(),
        );
    }
    if address(collection, dir).is_some_and(|before| before.text != text) {
        remove_copies(collection, dir);
    }
    let follows = follows
        .filter(|_| !placeholders(text).is_empty())
        .map(|name| known(collection, name));
    let mut local = LocalSettings::load(&collection.root)?;
    if local.specification(dir).is_some() {
        local.set_specification(dir, None);
        local
            .save(&collection.root)
            .map_err(|err| format!("can't remember the specification: {err}"))?;
    }
    super::write_link(collection, dir, text, follows.as_deref())?;
    Ok(Remembered::InCollection(text.to_owned()))
}

/// The address the description of `dir` itself comes from, if it is one.
pub fn address(collection: &Collection, dir: &Path) -> Option<Address> {
    match super::link(collection, dir)? {
        super::Link::Address(address) => Some(address),
        super::Link::File(_) => None,
    }
}

/// Deletes what was fetched for `dir`.
pub(super) fn remove_copies(collection: &Collection, dir: &Path) {
    let folder = collection.root.join(dir);
    let Ok(entries) = fs::read_dir(&folder) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_copy = name
            .strip_prefix(COPY)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|rest| {
                let kind = rest.rsplit('.').next().unwrap_or_default();
                KINDS.contains(&kind)
            });
        if is_copy {
            let _ = fs::remove_file(entry.path());
        }
    }
    if let Ok(mut local) = LocalSettings::load(&collection.root)
        && local.forget_fetched(dir)
    {
        let _ = local.save(&collection.root);
    }
}

/// After an environment was renamed, or deleted when there is no `new` name:
/// its copies follow it, and so does which one the requests follow.
pub(crate) fn environment_changed(collection: &Collection, old: &str, new: Option<&str>) {
    for (dir, link) in super::links(collection) {
        let super::Link::Address(address) = link else {
            continue;
        };
        for kind in KINDS.iter().filter(|_| address.per_environment()) {
            let from = address.copy_path(Some(old), kind);
            if !from.is_file() {
                continue;
            }
            let _ = match new {
                Some(new) => fs::rename(&from, address.copy_path(Some(new), kind)),
                None => fs::remove_file(&from),
            };
        }
        if let Some(new) = new
            && super::chosen(collection, &dir).is_some_and(|c| c.eq_ignore_ascii_case(old))
        {
            // The collection still has the old name, so not through `follow`.
            let _ = if collection.format == Format::Butter {
                write_keys(collection, &dir, &[(KEY_ENVIRONMENT, Some(new))])
            } else {
                sync::set_environment(&collection.root, &dir, new)
            };
        }
        if let Ok(mut local) = LocalSettings::load(&collection.root)
            && local.fetched_renamed(&dir, old, new)
        {
            let _ = local.save(&collection.root);
        }
    }
}

/// How `url` is best written down in `collection`: with a variable of an
/// environment for its start, so that every environment has its own, and
/// that environment. `preferred` is looked at first.
pub fn with_variables(
    collection: &Collection,
    dir: &Path,
    url: &str,
    preferred: Option<&str>,
) -> (String, Option<String>) {
    let folders = collection.folders_of(dir);
    let first = preferred.and_then(|name| collection.environment(name));
    let rest = collection
        .environments
        .iter()
        .filter(|e| first.is_none_or(|first| first.name != e.name));
    for environment in first.into_iter().chain(rest) {
        let vars = Variables::for_request(
            collection,
            &folders,
            &Request::default(),
            Some(environment),
            &MemoryStore::new(),
        );
        let mut best: Option<(usize, &str)> = None;
        // Secrets aren't looked up, let alone guessed from an address.
        for variable in environment
            .variables
            .iter()
            .filter(|v| v.enabled && !v.secret)
        {
            let value = vars.resolve(&format!("{{{{{}}}}}", variable.name));
            let start = value.text.trim().trim_end_matches('/');
            let fits = value.issues.is_empty()
                && value.secrets.is_empty()
                && start.contains("://")
                && url
                    .strip_prefix(start)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?']));
            if fits && best.is_none_or(|(length, _)| start.len() > length) {
                best = Some((start.len(), &variable.name));
            }
        }
        if let Some((length, name)) = best {
            return (
                format!("{{{{{name}}}}}{}", &url[length..]),
                Some(environment.name.clone()),
            );
        }
    }
    (url.to_owned(), None)
}

/// Remembers `url` as where the requests in `dir` come from, written with
/// the variables of an environment where that fits, and keeps `text`, which
/// was fetched from it.
///
/// # Errors
///
/// Returns why it couldn't be written down.
pub fn keep(
    collection: &Collection,
    dir: &Path,
    url: &str,
    text: &str,
) -> Result<Remembered, String> {
    let before = address(collection, dir);
    let follows = before.as_ref().and_then(|b| b.follows.as_deref());
    let (written, environment) = with_variables(collection, dir, url, follows);
    // Another environment's: the requests keep following theirs.
    let follows = match &before {
        Some(before) if before.text == written => before.follows.clone(),
        _ => environment.clone(),
    };
    let remembered = remember_address(collection, dir, &written, follows.as_deref())?;
    if let Some(mut address) = address(collection, dir) {
        address.save(collection, environment.as_deref(), text)?;
    }
    Ok(remembered)
}

/// Gets the description at `url`, checked to be one Butter reads.
///
/// # Errors
///
/// Returns why there is none, as a sentence without its period, with the
/// secrets of the address hidden.
pub async fn fetch(client: &Client, url: &Resolved) -> Result<String, String> {
    let shown = url.masked(MASK);
    let hidden = |text: &str| crate::vars::mask_secrets(text, &url.secrets, MASK);
    let request = HttpRequest::new("GET", &url.text)
        .header(
            "Accept",
            "application/json, application/yaml;q=0.9, */*;q=0.8",
        )
        .header("User-Agent", &crate::http::user_agent());
    let options = Options {
        timeout: Some(TIMEOUT),
        // The text is wanted, not how it came.
        raw_limit: 0,
        ..Options::default()
    };
    let exchange = client
        .send(&request, &options)
        .await
        .map_err(|err| format!("{shown} can't be fetched: {}", hidden(&err.message)))?;
    let response = exchange.response();
    if !(200..300).contains(&response.status) {
        let reason = status_reason(response.status);
        return Err(format!("{shown} answered {} {reason}", response.status)
            .trim_end()
            .to_owned());
    }
    if u64::try_from(response.body.len()).unwrap_or(u64::MAX) > MAX_FILE {
        return Err(format!("what is at {shown} is too large"));
    }
    let text = std::str::from_utf8(&response.body)
        .map_err(|_| format!("what is at {shown} isn't text"))?
        .trim_start_matches('\u{feff}');
    if text.trim_start().starts_with('<') {
        return Err(format!(
            "{shown} is a web page, not an API description: give the address of the OpenAPI or Swagger file it shows"
        ));
    }
    Specification::parse(Path::new(&shown), text)?;
    Ok(text.to_owned())
}
