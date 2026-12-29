//! What AI agents may do with a collection, as the user decided.
//!
//! [`Agents`] is what the user chose: whether agents may use Butter at all,
//! and for each collection which environments they may send with, to which
//! hosts, and what they may change. It is kept in one file in Butter's state
//! folder, never in the collection, where an agent could edit it. A file
//! that can't be read allows nothing.
//!
//! A [`Grant`] is the permission to send with one environment. Its
//! [`client`](Grant::client) looks at every request as it leaves, redirects
//! and answers to login challenges included, so it doesn't matter whether an
//! edited file, a script or a server chose the address. It reads the file
//! again each time: what the user turns off stops at once.
//!
//! These rules guard against accidents. They hold for what goes through
//! Butter; a program that runs as the user can do without it.

pub mod connect;
mod hide;
pub mod live;

pub use hide::{DISTINCT, HIDDEN, Hide};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::collection::Collection;
use crate::http::{Client, Leaving, host_matches, host_pattern};
use crate::local::LocalSettings;
use crate::model::Environment;
use crate::prepare::Reach;
use crate::protect::Protection;
use crate::secrets::{self, SecretStore};
use crate::vars::Variables;

const VERSION: u32 = 1;

/// Changes read the file and write it back: one at a time.
static CHANGING: Mutex<()> = Mutex::new(());

/// Headers that ask a server to treat a request as another method.
const METHOD_OVERRIDES: [&str; 3] = [
    "x-http-method-override",
    "x-http-method",
    "x-method-override",
];

/// Where the permissions are kept: `agents.json` in Butter's state folder.
pub fn file() -> Option<PathBuf> {
    crate::python::state_dir().map(|dir| dir.join("agents.json"))
}

/// What the user allows AI agents, in all collections.
///
/// A key this version doesn't know may be a limit it wouldn't keep, so a
/// file with one can't be read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Agents {
    version: u32,
    /// Whether agents may use Butter at all.
    #[serde(default)]
    pub enabled: bool,
    /// Whether the user stopped them for now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// By the collection's folder.
    #[serde(default)]
    collections: BTreeMap<PathBuf, Permissions>,
}

impl Default for Agents {
    fn default() -> Self {
        Self {
            version: VERSION,
            enabled: false,
            stopped: false,
            collections: BTreeMap::new(),
        }
    }
}

impl Agents {
    /// Reads the file; a missing one allows nothing.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be read. Nothing is allowed then.
    pub fn load(file: &Path) -> Result<Self, String> {
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("{} can't be read: {err}", file.display())),
        };
        let agents: Self = serde_json::from_str(&text)
            .map_err(|err| format!("{} isn't valid: {err}", file.display()))?;
        if agents.version != VERSION {
            return Err(format!(
                "{} is from another version of Butter",
                file.display()
            ));
        }
        Ok(agents)
    }

    /// Changes what is kept in `file`, and returns it as it is now.
    ///
    /// # Errors
    ///
    /// Returns why the file can't be read, and it is left as it is, or
    /// can't be written.
    pub fn change(file: &Path, change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let mut agents = Self::load(file)?;
        change(&mut agents);
        let mut text = serde_json::to_string_pretty(&agents).map_err(|err| err.to_string())?;
        text.push('\n');
        secrets::create_private_dir(file.parent().unwrap_or(Path::new(".")))
            .and_then(|()| secrets::write_private(file, text.as_bytes()))
            .map_err(|err| format!("{} can't be written: {err}", file.display()))?;
        Ok(agents)
    }

    /// Reads the file for an agent that is about to do something.
    ///
    /// # Errors
    ///
    /// Returns why agents may do nothing at all.
    pub fn for_agent(file: &Path) -> Result<Self, Refusal> {
        let agents = Self::load(file).map_err(Refusal::Unreadable)?;
        if !agents.enabled {
            Err(Refusal::TurnedOff)
        } else if agents.stopped {
            Err(Refusal::Stopped)
        } else {
            Ok(agents)
        }
    }

    /// What agents may do in the collection at `root`.
    pub fn permissions(&self, root: &Path) -> Permissions {
        self.collections
            .get(&real_path(root))
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_permissions(&mut self, root: &Path, permissions: Permissions) {
        self.collections.insert(real_path(root), permissions);
    }
}

/// A link to a collection is the same collection.
fn real_path(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// What agents may do in one collection.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Permissions {
    /// By the environment's name.
    environments: BTreeMap<String, Rule>,
    /// Sending without an environment.
    no_environment: Rule,
    pub files: FileChanges,
    /// Whether requests can use the collection's `.env` file. Its values
    /// are hidden like secrets.
    pub dotenv: bool,
    /// Names of headers and fields whose values are hidden from agents, on
    /// top of secrets.
    pub hidden: Vec<String>,
    /// The proxy and certificates the user approved.
    pub connection: Connection,
}

/// What agents may send with one environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Rule {
    pub access: Access,
    /// The hosts requests may go to, as [`host`] gives them.
    pub hosts: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Access {
    #[default]
    Off,
    /// `GET`, `HEAD` and `OPTIONS`.
    Read,
    /// The user is asked about each request.
    Ask,
    Allow,
}

/// Which of the collection's files agents may change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FileChanges {
    None,
    /// Assertions and JavaScript tests.
    #[default]
    Tests,
    Everything,
}

impl Permissions {
    /// The rule for `environment`, or for sending without one.
    pub fn rule(&self, environment: Option<&str>) -> Rule {
        let Some(name) = environment else {
            return self.no_environment.clone();
        };
        self.environments
            .iter()
            .find(|(known, _)| same_name(known, name))
            .map_or_default(|(_, rule)| rule.clone())
    }

    pub fn set_rule(&mut self, environment: Option<&str>, rule: Rule) {
        let Some(name) = environment else {
            self.no_environment = rule;
            return;
        };
        self.environments.retain(|known, _| !same_name(known, name));
        self.environments.insert(name.to_owned(), rule);
    }

    /// Whether agents may send anything at all.
    pub fn sends(&self) -> bool {
        self.environments
            .values()
            .chain([&self.no_environment])
            .any(|rule| rule.access != Access::Off)
    }

    /// After an environment was renamed, or deleted when there is no `new`.
    pub fn environment_moved(&mut self, old: &str, new: Option<&str>) {
        let rule = self.rule(Some(old));
        self.environments.retain(|known, _| !same_name(known, old));
        if let Some(new) = new
            && rule != Rule::default()
        {
            self.set_rule(Some(new), rule);
        }
    }
}

/// Environment names differ by more than letter case.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `text` as an entry of [`Rule::hosts`]: a host on the usual ports, 80 and
/// 443 (`api.example.com`), a host on one port (`localhost:8080`), or either
/// for every subdomain (`*.example.com`).
///
/// # Errors
///
/// Returns why it can't be one.
pub fn host(text: &str) -> Result<String, String> {
    let host = host_pattern(text)?;
    if host.starts_with('*') && !host.starts_with("*.") {
        return Err("name the hosts: `*` would allow every server".to_owned());
    }
    Ok(host)
}

/// Whether `hosts` has `authority` (`host:port`).
fn lists(hosts: &[String], authority: &str) -> bool {
    let usual = authority.ends_with(":80") || authority.ends_with(":443");
    hosts.iter().any(|pattern| {
        // Also in a file edited by hand.
        host(pattern).is_ok_and(|pattern| {
            host_matches(&pattern, authority) && (usual || names_port(&pattern))
        })
    })
}

fn names_port(pattern: &str) -> bool {
    pattern
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.ends_with(']'))
}

/// The hosts the collection's requests go to with `environment`, to start a
/// [`Rule`] with. Addresses with a variable without a value, such as one a
/// script sets, aren't among them.
pub fn hosts_used(
    collection: &Collection,
    environment: Option<&Environment>,
    secrets: &dyn SecretStore,
    dotenv: bool,
) -> Vec<String> {
    let mut hosts = BTreeSet::new();
    for (folders, entry) in collection.requests() {
        let mut vars =
            Variables::for_request(collection, &folders, &entry.request, environment, secrets);
        Reach::Collection { dotenv }.confine(&mut vars, &collection.root);
        let address = vars.resolve(&entry.request.url).text;
        let Ok(url) = Url::parse(address.trim()) else {
            continue;
        };
        let (Some(name), "http" | "https") = (url.host_str(), url.scheme()) else {
            continue;
        };
        let entry = match url.port() {
            Some(port) => format!("{name}:{port}"),
            None => name.to_owned(),
        };
        if let Ok(entry) = host(&entry) {
            hosts.insert(entry);
        }
    }
    hosts.into_iter().collect()
}

/// The proxy and certificates agents' requests use: those of the collection
/// when the user approved them. The collection's own are in a file in its
/// folder, which an agent can change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Connection {
    settings: LocalSettings,
    /// The certificate authorities trusted, in PEM form, since their files
    /// can change too.
    authorities: Vec<String>,
    /// The proxies (`host:port`) requests may go through.
    proxies: Vec<String>,
}

impl Connection {
    /// The settings `local` has now for the collection at `root`. Differs
    /// from the approved ones when something was changed since.
    ///
    /// # Errors
    ///
    /// Returns why a file or the proxy can't be used.
    pub fn of(local: &LocalSettings, root: &Path) -> Result<Self, String> {
        let mut proxies: Vec<String> = local
            .proxies_used()?
            .into_iter()
            .map(|proxy| proxy.authority())
            .collect();
        proxies.dedup();
        Ok(Self {
            settings: local.connection_only(),
            authorities: local.authorities(root)?,
            proxies,
        })
    }

    pub fn settings(&self) -> &LocalSettings {
        &self.settings
    }

    /// The certificate authorities trusted, in PEM form.
    pub fn authorities(&self) -> &[String] {
        &self.authorities
    }

    /// These settings with the proxy of `other`.
    #[must_use]
    pub fn with_proxy_of(&self, other: &Self) -> Self {
        let mut mixed = self.clone();
        mixed.settings.set_proxy(other.settings.proxy().clone());
        mixed.proxies.clone_from(&other.proxies);
        mixed
    }

    /// These settings with the certificates of `other`.
    #[must_use]
    pub fn with_certificates_of(&self, other: &Self) -> Self {
        other.with_proxy_of(self)
    }

    /// Whether requests go through the same proxy with `other`, or through
    /// none with both.
    pub fn same_proxy(&self, other: &Self) -> bool {
        self.proxies.is_empty() && other.proxies.is_empty() || self.with_proxy_of(other) == *self
    }

    pub fn same_certificates(&self, other: &Self) -> bool {
        self.with_certificates_of(other) == *self
    }

    /// The proxies (`host:port`) requests may go through.
    pub fn proxies(&self) -> &[String] {
        &self.proxies
    }

    fn client(
        &self,
        root: &Path,
        base: &Client,
        secrets: impl FnOnce() -> Box<dyn SecretStore>,
    ) -> (Client, Vec<String>) {
        let (mut client, mut problems) = self.settings.configure(root, base, secrets);
        for authority in &self.authorities {
            if let Err(err) = client.add_root_certificates_pem(authority.as_bytes()) {
                problems.push(format!("an approved CA certificate isn't used: {err}"));
            }
        }
        (client, problems)
    }
}

const CHANGE: &str = "The user can change this in Butter, in the collection's Agents settings.";

/// A refusal's text without what it says to the agent, to show to the user.
pub fn reason(refusal: &str) -> &str {
    refusal.trim_end().trim_end_matches(CHANGE).trim_end()
}

/// Why an agent may not do something, worded for the agent: what isn't
/// allowed, and that the user is the one to change it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The permissions can't be read.
    Unreadable(String),
    /// Agents are turned off.
    TurnedOff,
    /// The user stopped agents for now.
    Stopped,
    /// The environment, or sending without one, isn't allowed.
    Environment(Option<String>),
    /// The environment is protected with a password.
    Protected(String),
    /// The user wants to be asked first, and wasn't.
    Asks(Option<String>),
    /// The user was asked, or couldn't be, and it wasn't a yes.
    NotAllowed(Option<String>, live::Answer),
    Method {
        method: String,
        environment: Option<String>,
    },
    Host {
        host: String,
        environment: Option<String>,
    },
    Proxy(String),
    UncheckedCertificate,
    /// Agents may not change the collection's files.
    Files,
    /// Agents may change tests, but not requests.
    Requests,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let with = |environment: &Option<String>| match environment {
            Some(name) => format!("with the environment `{name}`"),
            None => "without an environment".to_owned(),
        };
        match self {
            Refusal::Unreadable(why) => write!(
                f,
                "agents may do nothing, because their permissions can't be read: {why}"
            ),
            Refusal::TurnedOff => f.write_str(
                "AI agents are turned off in Butter. The user can turn them on in Butter's settings.",
            ),
            Refusal::Stopped => f.write_str(
                "the user stopped agents in Butter. They can let them continue there.",
            ),
            Refusal::Environment(environment) => {
                write!(f, "agents may not send {}. {CHANGE}", with(environment))
            }
            Refusal::Protected(name) => write!(
                f,
                "agents can't use the environment `{name}`, because it is protected with a password"
            ),
            Refusal::Asks(environment) => write!(
                f,
                "the user wants to be asked before agents send {}, and wasn't. {CHANGE}",
                with(environment)
            ),
            Refusal::NotAllowed(environment, answer) => match answer {
                live::Answer::Late => write!(
                    f,
                    "the user was asked in Butter and didn't answer in time. Ask them to look \
                     there before you try again."
                ),
                live::Answer::NotOpen => write!(
                    f,
                    "the user wants to be asked before agents send {}, and Butter isn't open with \
                     this collection. Ask them to open it before you try again.",
                    with(environment)
                ),
                live::Answer::Stopped => f.write_str("it was cancelled before the user answered."),
                live::Answer::No | live::Answer::Yes => {
                    f.write_str("the user was asked, and didn't allow this request.")
                }
            },
            Refusal::Method {
                method,
                environment,
            } => write!(
                f,
                "agents may only read {} (GET, HEAD and OPTIONS), and this is {method}. {CHANGE}",
                with(environment)
            ),
            Refusal::Host { host, environment } => write!(
                f,
                "agents may not send to `{host}` {}. {CHANGE}",
                with(environment)
            ),
            Refusal::Proxy(proxy) => write!(
                f,
                "agents may not send through the proxy `{proxy}`, which the user hasn't approved. {CHANGE}"
            ),
            Refusal::UncheckedCertificate => {
                f.write_str("agents can't turn off the check of a server's certificate")
            }
            Refusal::Files => write!(f, "agents may not change this collection's files. {CHANGE}"),
            Refusal::Requests => write!(
                f,
                "agents may not create or edit this collection's requests. {CHANGE}"
            ),
        }
    }
}

impl std::error::Error for Refusal {}

/// The permission to send with one environment, or without one.
#[derive(Debug, Clone)]
pub struct Grant {
    file: PathBuf,
    root: PathBuf,
    environment: Option<String>,
    protection: Protection,
    /// Whether the user said yes to the request about to go.
    allowed: Arc<AtomicBool>,
}

impl Grant {
    /// Asks the permissions in `file` whether agents may send with
    /// `environment` in the collection at `root`. `protection` is the
    /// collection's: a protected environment is refused, unlocked or not.
    ///
    /// When the user wants to be asked, nothing goes until [`Self::allow`].
    ///
    /// # Errors
    ///
    /// Returns why they may not.
    pub fn new(
        file: &Path,
        root: &Path,
        protection: &Protection,
        environment: Option<&str>,
    ) -> Result<Self, Refusal> {
        let grant = Self {
            file: file.to_path_buf(),
            root: root.to_path_buf(),
            environment: environment.map(str::to_owned),
            protection: protection.clone(),
            allowed: Arc::default(),
        };
        grant.permissions()?;
        Ok(grant)
    }

    /// The permissions as they are now, when sending is allowed at all, and
    /// the rule for this environment.
    fn permissions(&self) -> Result<(Permissions, Rule), Refusal> {
        let agents = Agents::for_agent(&self.file)?;
        if let Some(name) = &self.environment
            && self
                .protection
                .is_protected(name)
                .map_err(|err| Refusal::Unreadable(err.to_string()))?
        {
            return Err(Refusal::Protected(name.clone()));
        }
        let permissions = agents.permissions(&self.root);
        let rule = permissions.rule(self.environment.as_deref());
        match rule.access {
            Access::Off => Err(Refusal::Environment(self.environment.clone())),
            Access::Read | Access::Ask | Access::Allow => Ok((permissions, rule)),
        }
    }

    /// What requests may use besides the collection and the environment.
    /// Give it to the [`crate::sending::Send`] or [`crate::runner::Runner`]
    /// the grant is for.
    ///
    /// # Errors
    ///
    /// Returns why sending isn't allowed any more.
    pub fn reach(&self) -> Result<Reach, Refusal> {
        let (permissions, _) = self.permissions()?;
        Ok(Reach::Collection {
            dotenv: permissions.dotenv,
        })
    }

    /// Whether the user wants to be asked about the request to `address`
    /// before it goes. What was allowed before counts no more.
    ///
    /// # Errors
    ///
    /// Returns why it wouldn't go even then, as far as that is known.
    pub fn asks(&self, address: &str) -> Result<bool, Refusal> {
        self.allowed.store(false, Ordering::SeqCst);
        let (_, rule) = self.permissions()?;
        if rule.access != Access::Ask {
            return Ok(false);
        }
        // One that isn't an address fails by itself.
        if let Ok(url) = Url::parse(address)
            && let (Some(name), Some(port)) = (url.host_str(), url.port_or_known_default())
        {
            self.check_host(&rule, format!("{name}:{port}"))?;
        }
        Ok(true)
    }

    /// The user said yes to the next request. That holds for where its
    /// answers lead too, among the hosts of the environment.
    pub fn allow(&self) {
        self.allowed.store(true, Ordering::SeqCst);
    }

    /// `base` with the approved proxy and certificates, sending only what is
    /// allowed; and why any of those isn't used. `base` must be without a
    /// collection's settings. `secrets` opens the store with the passwords
    /// of the proxy and the certificates.
    ///
    /// # Errors
    ///
    /// Returns why sending isn't allowed any more.
    pub fn client(
        &self,
        base: &Client,
        secrets: impl FnOnce() -> Box<dyn SecretStore>,
    ) -> Result<(Client, Vec<String>), Refusal> {
        let (permissions, _) = self.permissions()?;
        let (mut client, problems) = permissions.connection.client(&self.root, base, secrets);
        let grant = self.clone();
        client.ask_before_each(move |leaving| {
            grant.check(leaving).map_err(|refusal| refusal.to_string())
        });
        Ok((client, problems))
    }

    /// Whether `leaving` may go.
    fn check(&self, leaving: &Leaving<'_>) -> Result<(), Refusal> {
        let (permissions, rule) = self.permissions()?;
        if rule.access == Access::Read {
            self.check_reads(leaving)?;
        }
        if rule.access == Access::Ask && !self.allowed.load(Ordering::SeqCst) {
            return Err(Refusal::Asks(self.environment.clone()));
        }
        let url = leaving.url;
        let port = url.port_or_known_default().unwrap_or_default();
        let name = url.host_str().unwrap_or_default();
        self.check_host(&rule, format!("{name}:{port}"))?;
        // Servers with several sites pick one by this header.
        for value in leaving.headers("host") {
            let value = value.trim().to_ascii_lowercase();
            let named = if names_port(&value) {
                value
            } else {
                format!("{value}:{port}")
            };
            self.check_host(&rule, named)?;
        }
        if let Some(proxy) = leaving.proxy {
            let proxy = proxy.authority();
            if !permissions.connection.proxies.contains(&proxy) {
                return Err(Refusal::Proxy(proxy));
            }
        }
        if leaving.insecure {
            return Err(Refusal::UncheckedCertificate);
        }
        Ok(())
    }

    fn check_reads(&self, leaving: &Leaving<'_>) -> Result<(), Refusal> {
        let overrides = METHOD_OVERRIDES
            .iter()
            .flat_map(|name| leaving.headers(name));
        for method in std::iter::once(leaving.request.method.as_str()).chain(overrides) {
            if !["GET", "HEAD", "OPTIONS"].contains(&method.trim()) {
                return Err(Refusal::Method {
                    method: method.trim().to_owned(),
                    environment: self.environment.clone(),
                });
            }
        }
        Ok(())
    }

    fn check_host(&self, rule: &Rule, authority: String) -> Result<(), Refusal> {
        if lists(&rule.hosts, &authority) {
            return Ok(());
        }
        Err(Refusal::Host {
            host: authority,
            environment: self.environment.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_match_by_name_and_port() {
        let hosts = |list: &[&str]| -> Vec<String> { list.iter().map(|h| (*h).into()).collect() };
        for (list, authority, allowed) in [
            ("api.example.com", "api.example.com:443", true),
            ("api.example.com", "api.example.com:80", true),
            // Another port is another server.
            ("api.example.com", "api.example.com:8443", false),
            ("localhost:8080", "localhost:8080", true),
            ("localhost:8080", "localhost:5432", false),
            ("example.com", "api.example.com:443", false),
            ("example.com", "example.com.evil.test:443", false),
            ("example.com", "example.com.:443", false),
            ("*.example.com", "api.example.com:443", true),
            ("*.example.com", "example.com:443", false),
            ("*.example.com", "badexample.com:443", false),
            ("*.example.com:8443", "api.example.com:8443", true),
            ("[::1]:8080", "[::1]:8080", true),
            ("[::1]", "[::1]:8080", false),
            ("[::1]", "[::1]:80", true),
            // Not even in a file edited by hand.
            ("*", "api.example.com:443", false),
        ] {
            assert_eq!(
                lists(&hosts(&[list]), authority),
                allowed,
                "{list} for {authority}"
            );
        }
        assert!(!lists(&[], "localhost:80"));
    }

    #[test]
    fn a_host_is_named() {
        assert_eq!(
            host(" https://API.example.com/v1 ").unwrap(),
            "api.example.com"
        );
        assert_eq!(host("localhost:8080").unwrap(), "localhost:8080");
        assert!(host("*").is_err());
        assert!(host("*:443").is_err());
        assert!(host("").is_err());
    }

    #[test]
    fn nothing_is_allowed_until_the_user_says_so() {
        let agents = Agents::load(Path::new("/nonexistent/agents.json")).unwrap();
        assert!(!agents.enabled);
        let permissions = agents.permissions(Path::new("/shop"));
        assert_eq!(permissions.rule(Some("local")).access, Access::Off);
        assert_eq!(permissions.rule(None).access, Access::Off);
        assert_eq!(permissions.files, FileChanges::Tests);
        assert!(!permissions.dotenv);
    }

    #[test]
    fn choices_are_kept_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state/agents.json");
        let rule = Rule {
            access: Access::Read,
            hosts: vec!["localhost:8080".into()],
        };
        let changed = Agents::change(&file, |agents| {
            agents.enabled = true;
            let mut permissions = Permissions {
                hidden: vec!["sessionId".into()],
                ..Permissions::default()
            };
            permissions.set_rule(Some("Local"), rule.clone());
            agents.set_permissions(dir.path(), permissions);
        })
        .unwrap();
        let loaded = Agents::load(&file).unwrap();
        assert_eq!(loaded, changed);
        assert_eq!(loaded.permissions(dir.path()).rule(Some("local")), rule);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_file_not_understood_allows_nothing_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agents.json");
        for text in [
            "{ not json",
            "{}",
            r#"{"version": 2, "enabled": true}"#,
            r#"{"version": 1, "enabled": true, "onlyOnWeekdays": true}"#,
        ] {
            fs::write(&file, text).unwrap();
            assert!(Agents::load(&file).is_err(), "{text}");
            assert!(Agents::change(&file, |a| a.enabled = true).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[test]
    fn a_rule_follows_its_environment() {
        let mut permissions = Permissions::default();
        let rule = Rule {
            access: Access::Allow,
            hosts: vec!["localhost:8080".into()],
        };
        permissions.set_rule(Some("local"), rule.clone());
        permissions.environment_moved("Local", Some("Dev"));
        assert_eq!(permissions.rule(Some("dev")), rule);
        assert_eq!(permissions.rule(Some("local")), Rule::default());
        permissions.environment_moved("Dev", None);
        assert_eq!(permissions, Permissions::default());
    }
}
