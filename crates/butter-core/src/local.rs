//! A collection's settings for this machine only, kept in
//! `.butter/local.json` inside the collection, a folder Git is told to
//! ignore. They go with the folder but never into the repository.
//!
//! Keys this version of Butter doesn't know are kept as they are.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use rustls::pki_types::pem::PemObject as _;

use crate::http::{
    CertificateInfo, Client, ClientIdentity, IdentityError, Proxy, ProxyRules, ServerCertificate,
};
use crate::mock::Choice;
use crate::secrets::{LOCAL_DIR, SecretStore, ensure_ignored};

/// Where the passwords of client certificates are kept in the collection's
/// secret store, in place of an environment: by the hosts they are for.
pub const CLIENT_CERTIFICATE_SECRETS: &str = ".client-certificates";

/// Where the proxy's password is kept in the collection's secret store, in
/// place of an environment, under the name [`PROXY_PASSWORD`].
pub const PROXY_SECRETS: &str = ".proxy";
pub const PROXY_PASSWORD: &str = "password";

const FILE: &str = "local.json";

/// A collection's per-machine settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSettings {
    /// Environments that ask before a request is sent with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    confirm_before_sending: Vec<String>,
    /// Client certificates, for the servers that ask.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    client_certificates: Vec<ClientCertificate>,
    /// Files of certificate authorities trusted besides the system's:
    /// relative to the collection when inside it, else absolute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ca_certificates: Vec<String>,
    /// Servers' certificates trusted as they are on this machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    trusted_certificates: Vec<TrustedCertificate>,
    /// Servers (`host:port`) whose certificates aren't checked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    skip_certificate_checks: Vec<String>,
    /// The proxy requests go through.
    #[serde(default, skip_serializing_if = "ProxySetting::is_default")]
    proxy: ProxySetting,
    /// Findings of the secret check to pass over (see
    /// [`crate::secret_check`]), kept as salted hashes so the values aren't
    /// written down here.
    #[serde(default, skip_serializing_if = "IgnoredSecrets::is_empty")]
    ignored_secrets: IgnoredSecrets,
    /// What comparing responses passes over, by the request's path with `/`
    /// between folders.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ignored_differences: BTreeMap<String, IgnoredFields>,
    /// The API descriptions requests come from, by folder, empty for the
    /// whole collection: those its files can't name (see
    /// [`crate::specification`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    specifications: BTreeMap<String, String>,
    /// When descriptions that come from an address were fetched, in seconds
    /// since 1970: by folder, then environment, empty for all of them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    specifications_fetched: BTreeMap<String, BTreeMap<String, u64>>,
    /// Whether the app leaves responses uncompared with the API description.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    skip_response_checks: bool,
    /// The environments whose API descriptions requests are compared with
    /// besides that of the one they are sent to, by the request's path with
    /// `/` between folders.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    also_check: BTreeMap<String, Vec<String>>,
    /// Those every request is compared with when several are sent at once,
    /// besides its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    also_check_several: Vec<String>,
    /// How the app runs the mock server.
    #[serde(default, skip_serializing_if = "MockSettings::is_default")]
    mock_server: MockSettings,
    /// Keys of later versions, kept on save.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// How the app runs the mock server of a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MockSettings {
    pub port: u16,
    /// Milliseconds to wait before each answer.
    pub delay: u32,
    /// Whether other devices in the network can use it.
    pub lan: bool,
    /// The answers always given, by the file of the request or the method
    /// and path.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, Choice>,
}

impl Default for MockSettings {
    fn default() -> Self {
        Self {
            port: crate::mock::server::PORT,
            delay: 0,
            lan: false,
            answers: BTreeMap::new(),
        }
    }
}

impl MockSettings {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The address to take.
    pub fn address(&self) -> SocketAddr {
        let ip = if self.lan {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        SocketAddr::from((ip, self.port))
    }
}

/// Puts `name` last in `names`, or takes it out.
fn set_named(names: &mut Vec<String>, name: &str, add: bool) {
    names.retain(|one| !one.eq_ignore_ascii_case(name));
    if add {
        names.push(name.to_owned());
    }
}

/// The fields comparing a request's responses passes over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredFields {
    /// Fields of JSON bodies, such as `orders[].updatedAt`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<String>,
    /// Header names, in lower case.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
}

impl IgnoredFields {
    /// Ignores `field`, or counts it again.
    pub fn set(&mut self, part: ResponsePart, field: &str, ignore: bool) {
        let fields = match part {
            ResponsePart::Body => &mut self.body,
            ResponsePart::Headers => &mut self.headers,
        };
        fields.retain(|f| f != field);
        if ignore {
            fields.push(field.to_owned());
            fields.sort();
        }
    }

    pub fn of(&self, part: ResponsePart) -> &[String] {
        match part {
            ResponsePart::Body => &self.body,
            ResponsePart::Headers => &self.headers,
        }
    }
}

/// A part of a response that is compared on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsePart {
    Body,
    Headers,
}

/// What the secret check passes over: SHA-256 hashes of a salt and each
/// finding's key, in hex.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IgnoredSecrets {
    #[serde(default)]
    salt: String,
    #[serde(default)]
    hashes: Vec<String>,
}

impl IgnoredSecrets {
    fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    fn hash(&self, key: &str) -> String {
        use sha2::Digest as _;
        let mut hasher = sha2::Sha256::new();
        hasher.update(self.salt.as_bytes());
        hasher.update([0]);
        hasher.update(key.as_bytes());
        hasher.finalize().iter().fold(String::new(), |mut hex, b| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
            hex
        })
    }
}

/// Which proxy requests go through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProxyMode {
    /// The one the environment sets (`HTTPS_PROXY`, `NO_PROXY` and the
    /// rest), if any.
    #[default]
    System,
    /// None: every server is reached directly.
    Off,
    /// The one set here.
    Custom,
}

/// The proxy requests go through. Its password, if it has one, is kept in
/// the secret store (see [`PROXY_SECRETS`]). The custom proxy is kept
/// while another mode is chosen, to come back to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxySetting {
    #[serde(default)]
    pub mode: ProxyMode,
    /// The proxy's address, such as `http://proxy.example.com:3128`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// Hosts reached directly, as `NO_PROXY` lists them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub no_proxy: String,
    /// The username it wants, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
}

impl ProxySetting {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The rules for the custom proxy, signed in with `password`.
    ///
    /// # Errors
    ///
    /// Returns why the address can't be used.
    pub fn custom_rules(&self, password: Option<&str>) -> Result<ProxyRules, String> {
        let mut proxy = Proxy::parse(&self.url)?;
        if !self.username.is_empty() {
            proxy = proxy.with_credentials(&self.username, password);
        }
        let mut rules = ProxyRules::all(proxy);
        rules.set_bypass(&self.no_proxy);
        Ok(rules)
    }
}

/// The proxies the environment sets, as [`ProxyRules::from_env`] reads them.
///
/// # Errors
///
/// Returns the variable and why its value isn't usable.
pub fn system_proxies() -> Result<ProxyRules, String> {
    ProxyRules::from_env(|name| std::env::var(name).ok())
}

/// A server's certificate, trusted as it is for that server only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedCertificate {
    /// The server, as `host:port`.
    pub server: String,
    /// The certificate, in PEM form.
    pub certificate: String,
}

/// A client certificate and the servers it is shown to. Its password, if
/// it has one, is kept in the secret store (see
/// [`CLIENT_CERTIFICATE_SECRETS`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCertificate {
    /// The servers: `host:port`, `host`, `*.domain` or `*`.
    pub host: String,
    /// The certificate's file, PEM or PKCS#12: relative to the collection
    /// when inside it.
    pub certificate: String,
    /// The key's file, when it isn't in the certificate's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl ClientCertificate {
    /// Reads the certificate and its key, for the collection in `root`.
    ///
    /// # Errors
    ///
    /// Returns why it can't be used, such as a missing password.
    pub fn load(
        &self,
        root: &Path,
        password: Option<&str>,
    ) -> Result<ClientIdentity, IdentityError> {
        let key = self.key.as_deref().map(|key| root.join(key));
        ClientIdentity::read(&root.join(&self.certificate), key.as_deref(), password)
    }
}

impl TrustedCertificate {
    /// What the certificate says about itself, when it can be read.
    pub fn info(&self) -> Option<CertificateInfo> {
        let der =
            rustls::pki_types::CertificateDer::from_pem_slice(self.certificate.as_bytes()).ok()?;
        CertificateInfo::read(der.as_ref())
    }
}

/// The key of the collection's Python, read by [`LocalSettings::python`].
const PYTHON: &str = "python";

/// Moves what is kept for `old`, and for what is inside it, to `new`.
fn moved<T>(kept: &mut BTreeMap<String, T>, old: &Path, new: Option<&Path>) -> bool {
    let keys: Vec<String> = kept
        .keys()
        .filter(|key| Path::new(key).starts_with(old))
        .cloned()
        .collect();
    for key in &keys {
        let value = kept.remove(key);
        let rest = Path::new(key).strip_prefix(old).ok();
        if let (Some(value), Some(rest), Some(new)) = (value, rest, new) {
            let to = if rest.as_os_str().is_empty() {
                slashes(new)
            } else {
                slashes(&new.join(rest))
            };
            kept.insert(to, value);
        }
    }
    !keys.is_empty()
}

impl LocalSettings {
    /// The file the settings of the collection in `root` are kept in.
    pub fn path(root: &Path) -> PathBuf {
        root.join(LOCAL_DIR).join(FILE)
    }

    /// Reads the settings of the collection in `root`. A missing file gives
    /// the defaults.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be read or isn't valid, so it is
    /// never overwritten by mistake.
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = Self::path(root);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| format!("{} is not valid: {err}", path.display())),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(format!("{}: {err}", path.display())),
        }
    }

    /// Writes the settings, creating `.butter` (and its `.gitignore`) when
    /// needed.
    ///
    /// # Errors
    ///
    /// Returns an error when the file can't be written.
    pub fn save(&self, root: &Path) -> io::Result<()> {
        let dir = root.join(LOCAL_DIR);
        fs::create_dir_all(&dir)?;
        ensure_ignored(&dir)?;
        let mut text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        text.push('\n');
        crate::collection::request_file::write_atomically(&Self::path(root), &text)
    }

    /// Whether the secret check passes over findings of `key` (see
    /// [`crate::secret_check::Finding::key`]).
    pub fn ignores_secret(&self, key: &str) -> bool {
        let ignored = &self.ignored_secrets;
        !ignored.salt.is_empty() && ignored.hashes.contains(&ignored.hash(key))
    }

    /// Has the secret check pass over findings of `key` from now on.
    pub fn ignore_secret(&mut self, key: &str) {
        let ignored = &mut self.ignored_secrets;
        if ignored.salt.is_empty() {
            use chacha20poly1305::aead::Generate as _;
            let salt = chacha20poly1305::XNonce::generate();
            ignored.salt = salt.iter().fold(String::new(), |mut hex, b| {
                use std::fmt::Write as _;
                let _ = write!(hex, "{b:02x}");
                hex
            });
        }
        let hash = ignored.hash(key);
        if !ignored.hashes.contains(&hash) {
            ignored.hashes.push(hash);
        }
    }

    /// What comparing the responses of the request at `path`, relative to
    /// the collection, passes over.
    pub fn ignored_differences(&self, path: &Path) -> IgnoredFields {
        self.ignored_differences
            .get(&slashes(path))
            .cloned()
            .unwrap_or_default()
    }

    /// Has comparing the responses of the request at `path` pass over
    /// `field`, or count it again.
    pub fn ignore_difference(
        &mut self,
        path: &Path,
        part: ResponsePart,
        field: &str,
        ignore: bool,
    ) {
        let key = slashes(path);
        let mut fields = self.ignored_differences.remove(&key).unwrap_or_default();
        fields.set(part, field, ignore);
        if fields != IgnoredFields::default() {
            self.ignored_differences.insert(key, fields);
        }
    }

    /// The API description of the requests in `dir`, kept for this computer.
    pub fn specification(&self, dir: &Path) -> Option<&str> {
        self.specifications.get(&slashes(dir)).map(String::as_str)
    }

    pub fn set_specification(&mut self, dir: &Path, file: Option<&str>) {
        let key = slashes(dir);
        match file {
            Some(file) => self.specifications.insert(key, file.to_owned()),
            None => self.specifications.remove(&key),
        };
    }

    /// When the API description of `dir` was fetched with `environment`.
    pub fn fetched(&self, dir: &Path, environment: &str) -> Option<u64> {
        let of_dir = self.specifications_fetched.get(&slashes(dir))?;
        of_dir.get(environment).copied()
    }

    pub fn set_fetched(&mut self, dir: &Path, environment: &str, at: u64) {
        self.specifications_fetched
            .entry(slashes(dir))
            .or_default()
            .insert(environment.to_owned(), at);
    }

    /// Tells whether there was anything to forget.
    pub fn forget_fetched(&mut self, dir: &Path) -> bool {
        self.specifications_fetched.remove(&slashes(dir)).is_some()
    }

    /// After an environment was renamed, or deleted when it has no `new`
    /// name. Tells whether anything changed.
    pub fn fetched_renamed(&mut self, dir: &Path, old: &str, new: Option<&str>) -> bool {
        let Some(of_dir) = self.specifications_fetched.get_mut(&slashes(dir)) else {
            return false;
        };
        let Some(at) = of_dir.remove(old) else {
            return false;
        };
        if let Some(new) = new {
            of_dir.insert(new.to_owned(), at);
        }
        true
    }

    /// Whether the app compares responses with the API description.
    pub fn checks_responses(&self) -> bool {
        !self.skip_response_checks
    }

    pub fn set_checks_responses(&mut self, check: bool) {
        self.skip_response_checks = !check;
    }

    /// The environments the request at `path` is compared with as well.
    pub fn also_checks(&self, path: &Path) -> &[String] {
        self.also_check
            .get(&slashes(path))
            .map_or(&[], Vec::as_slice)
    }

    pub fn set_also_checks(&mut self, path: &Path, environment: &str, check: bool) {
        let key = slashes(path);
        let mut names = self.also_check.remove(&key).unwrap_or_default();
        set_named(&mut names, environment, check);
        if !names.is_empty() {
            self.also_check.insert(key, names);
        }
    }

    /// The environments every request is compared with as well when several
    /// are sent at once.
    pub fn several_also_check(&self) -> &[String] {
        &self.also_check_several
    }

    pub fn set_several_also_check(&mut self, environment: &str, check: bool) {
        set_named(&mut self.also_check_several, environment, check);
    }

    /// Whether the request at `path` is compared with `environment`, sent
    /// alone or as one of `several`.
    pub fn is_also_checked(&self, path: &Path, environment: &str, several: bool) -> bool {
        let own = self.also_checks(path).iter();
        let shared = self.also_check_several.iter().filter(|_| several);
        own.chain(shared)
            .any(|name| name.eq_ignore_ascii_case(environment))
    }

    /// Whether what requests are also compared with is the same in `other`.
    pub fn also_checks_as(&self, other: &Self) -> bool {
        self.also_check == other.also_check && self.also_check_several == other.also_check_several
    }

    /// Whether any request is compared with other environments, when several
    /// are sent.
    pub fn also_checks_any(&self) -> bool {
        !self.also_check.is_empty() || !self.also_check_several.is_empty()
    }

    /// After an environment was renamed, or deleted when it has no `new`
    /// name. Tells whether anything changed.
    pub fn also_checks_renamed(&mut self, old: &str, new: Option<&str>) -> bool {
        let rename = |names: &mut Vec<String>| {
            let found = names.iter().position(|n| n.eq_ignore_ascii_case(old));
            if let Some(ix) = found {
                match new {
                    Some(new) => new.clone_into(&mut names[ix]),
                    None => drop(names.remove(ix)),
                }
            }
            found.is_some()
        };
        let mut changed = rename(&mut self.also_check_several);
        self.also_check.retain(|_, names| {
            changed |= rename(names);
            !names.is_empty()
        });
        changed
    }

    /// After the request or folder at `old` was moved to `new`: what is kept
    /// for it follows. With no `new` it was deleted, and what was kept goes
    /// too. Tells whether anything changed.
    pub fn request_moved(&mut self, old: &Path, new: Option<&Path>) -> bool {
        let differences = moved(&mut self.ignored_differences, old, new);
        let fetched = moved(&mut self.specifications_fetched, old, new);
        let also = moved(&mut self.also_check, old, new);
        let answers = moved(&mut self.mock_server.answers, old, new);
        moved(&mut self.specifications, old, new) || differences || fetched || also || answers
    }

    pub fn mock_server(&self) -> &MockSettings {
        &self.mock_server
    }

    pub fn set_mock_server(&mut self, settings: MockSettings) {
        self.mock_server = settings;
    }

    /// Whether sending with this environment asks first.
    pub fn confirms(&self, environment: &str) -> bool {
        self.confirm_before_sending
            .iter()
            .any(|e| e.eq_ignore_ascii_case(environment))
    }

    pub fn set_confirms(&mut self, environment: &str, confirm: bool) {
        self.confirm_before_sending
            .retain(|e| !e.eq_ignore_ascii_case(environment));
        if confirm {
            self.confirm_before_sending.push(environment.to_owned());
            self.confirm_before_sending
                .sort_by_key(|e| e.to_lowercase());
        }
    }

    /// Trusts the certificate `server` presented, as it is, for that server
    /// only. It replaces one trusted earlier for the same server.
    pub fn trust_certificate(&mut self, server: &ServerCertificate) {
        self.forget_certificate(&server.authority);
        self.trusted_certificates.push(TrustedCertificate {
            server: server.authority.to_ascii_lowercase(),
            certificate: pem(&server.der),
        });
    }

    /// No longer trusts the certificate trusted for `server`.
    pub fn forget_certificate(&mut self, server: &str) {
        self.trusted_certificates
            .retain(|t| !t.server.eq_ignore_ascii_case(server));
    }

    pub fn trusted_certificates(&self) -> &[TrustedCertificate] {
        &self.trusted_certificates
    }

    /// Stops checking certificates for `server` (`host:port`), or checks
    /// them again.
    pub fn set_skip_certificate_checks(&mut self, server: &str, skip: bool) {
        self.skip_certificate_checks
            .retain(|s| !s.eq_ignore_ascii_case(server));
        if skip {
            self.skip_certificate_checks
                .push(server.to_ascii_lowercase());
        }
    }

    /// Servers whose certificates aren't checked.
    pub fn skip_certificate_checks(&self) -> &[String] {
        &self.skip_certificate_checks
    }

    /// Shows the certificate at `certificate` (with its key at `key`, when
    /// apart) to the servers `host` stands for, in place of one set for the
    /// same `host` before. Files are kept relative to the collection in
    /// `root` when inside it.
    pub fn set_client_certificate(
        &mut self,
        root: &Path,
        host: &str,
        certificate: &Path,
        key: Option<&Path>,
    ) {
        self.remove_client_certificate(host);
        self.client_certificates.push(ClientCertificate {
            host: host.to_ascii_lowercase(),
            certificate: entry(root, certificate),
            key: key.map(|key| entry(root, key)),
        });
    }

    pub fn remove_client_certificate(&mut self, host: &str) {
        self.client_certificates
            .retain(|c| !c.host.eq_ignore_ascii_case(host));
    }

    pub fn client_certificates(&self) -> &[ClientCertificate] {
        &self.client_certificates
    }

    /// Trusts the certificate authorities in the file at `path`, kept
    /// relative to the collection in `root` when it is inside it. Returns
    /// the entry, as [`Self::ca_files`] lists it.
    pub fn add_ca_file(&mut self, root: &Path, path: &Path) -> String {
        let entry = entry(root, path);
        if !self.ca_certificates.contains(&entry) {
            self.ca_certificates.push(entry.clone());
        }
        entry
    }

    pub fn remove_ca_file(&mut self, entry: &str) {
        self.ca_certificates.retain(|e| e != entry);
    }

    /// The files of certificate authorities trusted for the collection.
    /// The Python the collection's Python scripts run with here; `None`
    /// for the one chosen for all collections. Kept under `python` with the
    /// keys this version doesn't know, so a value it can't read, as from a
    /// later version, counts as none and is kept as it is.
    pub fn python(&self) -> Option<crate::python::Choice> {
        serde_json::from_value(self.other.get(PYTHON)?.clone()).ok()
    }

    pub fn set_python(&mut self, choice: Option<crate::python::Choice>) {
        match choice.and_then(|c| serde_json::to_value(c).ok()) {
            Some(value) => {
                self.other.insert(PYTHON.to_owned(), value);
            }
            None => {
                self.other.remove(PYTHON);
            }
        }
    }

    pub fn proxy(&self) -> &ProxySetting {
        &self.proxy
    }

    pub fn set_proxy(&mut self, proxy: ProxySetting) {
        self.proxy = proxy;
    }

    pub fn ca_files(&self) -> &[String] {
        &self.ca_certificates
    }

    /// Where the CA file `entry` is, for the collection in `root`.
    pub fn ca_file_path(root: &Path, entry: &str) -> PathBuf {
        root.join(entry)
    }

    /// `client` with the certificates trusted, the client certificates and
    /// the checks skipped for the collection in `root`. Certificates that
    /// can't be used are left out, with why. `secrets` opens the store the
    /// passwords are kept in, only when one is needed.
    pub fn configure(
        &self,
        root: &Path,
        client: &Client,
        secrets: impl FnOnce() -> Box<dyn SecretStore>,
    ) -> (Client, Vec<String>) {
        let mut client = client.clone();
        let mut problems = Vec::new();
        let mut secrets = Some(secrets);
        let mut store: Option<Box<dyn SecretStore>> = None;
        for certificate in &self.client_certificates {
            let host = &certificate.host;
            let loaded = match certificate.load(root, None) {
                Err(IdentityError::NeedsPassword) => {
                    if store.is_none() {
                        store = secrets.take().map(|open| open());
                    }
                    let password = store
                        .as_ref()
                        .and_then(|s| s.get(CLIENT_CERTIFICATE_SECRETS, host).ok().flatten());
                    match password {
                        Some(password) => certificate.load(root, Some(&password)),
                        None => Err(IdentityError::Invalid(
                            "it needs its password, and none is kept on this machine".to_owned(),
                        )),
                    }
                }
                other => other,
            };
            match loaded {
                Ok(identity) => client.use_client_certificate(host, identity),
                Err(err) => problems.push(format!(
                    "the client certificate for `{host}` isn't used: {err}"
                )),
            }
        }
        for entry in &self.ca_certificates {
            let added = read_certificates(&Self::ca_file_path(root, entry)).and_then(|ders| {
                let pem: String = ders.iter().map(|der| pem(der)).collect();
                client
                    .add_root_certificates_pem(pem.as_bytes())
                    .map_err(|err| err.to_string())
            });
            if let Err(err) = added {
                problems.push(format!("the CA file `{entry}` isn't used: {err}"));
            }
        }
        for trusted in &self.trusted_certificates {
            match rustls::pki_types::CertificateDer::from_pem_slice(trusted.certificate.as_bytes())
            {
                Ok(der) => client.trust_certificate_for(&trusted.server, der.as_ref().to_vec()),
                Err(err) => problems.push(format!(
                    "the certificate trusted for `{}` can't be read: {err}",
                    trusted.server
                )),
            }
        }
        for server in &self.skip_certificate_checks {
            client.skip_checks_for(server);
        }
        let rules = match self.proxy.mode {
            ProxyMode::System => {
                system_proxies().map_err(|why| format!("the system's proxy setting {why}"))
            }
            ProxyMode::Off => Ok(ProxyRules::none()),
            ProxyMode::Custom => {
                let password = if self.proxy.username.is_empty() {
                    None
                } else {
                    if store.is_none() {
                        store = secrets.take().map(|open| open());
                    }
                    store
                        .as_ref()
                        .and_then(|s| s.get(PROXY_SECRETS, PROXY_PASSWORD).ok().flatten())
                };
                self.proxy
                    .custom_rules(password.as_deref())
                    .map_err(|why| format!("the proxy isn't used: {why}"))
            }
        };
        match rules {
            Ok(rules) => client.use_proxies(rules),
            Err(problem) => problems.push(problem),
        }
        (client, problems)
    }

    /// These settings with only what says how requests are sent: the proxy
    /// and the certificates, except for the authorities, which
    /// [`Self::authorities`] reads.
    pub(crate) fn connection_only(&self) -> Self {
        Self {
            client_certificates: self.client_certificates.clone(),
            trusted_certificates: self.trusted_certificates.clone(),
            skip_certificate_checks: self.skip_certificate_checks.clone(),
            proxy: self.proxy.clone(),
            ..Self::default()
        }
    }

    /// The certificates of the authorities trusted for the collection in
    /// `root`, in PEM form.
    ///
    /// # Errors
    ///
    /// Returns which file can't be used, and why.
    pub(crate) fn authorities(&self, root: &Path) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        for entry in &self.ca_certificates {
            let ders = read_certificates(&Self::ca_file_path(root, entry))
                .map_err(|err| format!("the CA file `{entry}` can't be used: {err}"))?;
            all.extend(ders.iter().map(|der| pem(der)));
        }
        Ok(all)
    }

    /// The proxies requests can go through now, without a password.
    ///
    /// # Errors
    ///
    /// Returns why the proxy can't be used.
    pub(crate) fn proxies_used(&self) -> Result<Vec<Proxy>, String> {
        let rules = match self.proxy.mode {
            ProxyMode::System => system_proxies()?,
            ProxyMode::Off => ProxyRules::none(),
            ProxyMode::Custom => self.proxy.custom_rules(None)?,
        };
        let (http, https) = rules.proxies();
        Ok(http.into_iter().chain(https).cloned().collect())
    }

    /// After an environment was renamed: its settings follow it.
    pub fn rename_environment(&mut self, old: &str, new: &str) {
        if self.confirms(old) {
            self.set_confirms(old, false);
            self.set_confirms(new, true);
        }
    }
}

/// `path` with `/` between folders.
fn slashes(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// `path` as kept in the settings: relative to the collection in `root`,
/// with `/`, when inside it.
fn entry(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(inside) => slashes(inside),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// The certificates in the file at `path`, in PEM or DER form, with what
/// each says about itself.
///
/// # Errors
///
/// Returns why, in words, when the file can't be read or holds no
/// certificate.
pub fn read_certificate_file(path: &Path) -> Result<Vec<CertificateInfo>, String> {
    read_certificates(path)?
        .iter()
        .map(|der| {
            CertificateInfo::read(der).ok_or_else(|| "it holds a damaged certificate".to_owned())
        })
        .collect()
}

/// The certificates in the file at `path`, PEM or DER, as DER.
fn read_certificates(path: &Path) -> Result<Vec<Vec<u8>>, String> {
    let bytes = fs::read(path).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => "the file is gone".to_owned(),
        _ => format!("it can't be read: {err}"),
    })?;
    let pem = bytes.windows(11).any(|w| w == b"-----BEGIN ");
    if !pem {
        return match CertificateInfo::read(&bytes) {
            Some(_) => Ok(vec![bytes]),
            None => Err("it isn't a certificate file".to_owned()),
        };
    }
    let ders = rustls::pki_types::CertificateDer::pem_slice_iter(&bytes)
        .map(|der| der.map(|der| der.as_ref().to_vec()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("it isn't a valid PEM file: {err}"))?;
    if ders.is_empty() {
        return Err("it holds no certificates".to_owned());
    }
    Ok(ders)
}

/// `der` as a PEM certificate.
fn pem(der: &[u8]) -> String {
    use base64::Engine as _;
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    let mut out = String::from("-----BEGIN CERTIFICATE-----\n");
    for line in text.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push('\n');
    }
    out.push_str("-----END CERTIFICATE-----\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn several_requests_share_what_is_also_checked() {
        let mut settings = LocalSettings::default();
        let (one, two) = (Path::new("orders/one.butter"), Path::new("two.butter"));
        settings.set_also_checks(one, "Production", true);
        settings.set_several_also_check("Staging", true);
        settings.set_several_also_check("staging", true);
        assert_eq!(settings.several_also_check(), ["staging"]);
        // Added to its own, and only when it is one of several.
        let checked = |path, several| {
            ["Staging", "Production"].map(|name| settings.is_also_checked(path, name, several))
        };
        assert_eq!(checked(one, true), [true, true]);
        assert_eq!(checked(one, false), [false, true]);
        assert_eq!(checked(two, true), [true, false]);
        assert_eq!(checked(two, false), [false, false]);

        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains("alsoCheckSeveral"), "{text}");
        assert!(settings.also_checks_renamed("Staging", Some("Test")));
        assert_eq!(settings.several_also_check(), ["Test"]);
        assert!(settings.also_checks_renamed("test", None));
        assert_eq!(settings.several_also_check(), [""; 0]);
    }

    #[test]
    fn what_is_also_checked_follows_the_request_and_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut settings = LocalSettings::default();
        let old = Path::new("orders/list.butter");
        settings.set_also_checks(old, "Staging", true);
        settings.set_also_checks(old, "staging", true);
        settings.set_also_checks(old, "Production", true);
        assert_eq!(settings.also_checks(old), ["staging", "Production"]);
        settings.save(root).unwrap();
        assert_eq!(LocalSettings::load(root).unwrap(), settings);

        // Its folder is renamed, then an environment.
        assert!(settings.request_moved(Path::new("orders"), Some(Path::new("sales"))));
        let new = Path::new("sales/list.butter");
        assert_eq!(settings.also_checks(old), [""; 0]);
        assert!(settings.also_checks_renamed("Staging", Some("Test")));
        assert!(!settings.also_checks_renamed("Staging", Some("Test")));
        assert_eq!(settings.also_checks(new), ["Test", "Production"]);

        // One that is gone is forgotten, and nothing is left behind.
        assert!(settings.also_checks_renamed("production", None));
        settings.set_also_checks(new, "Test", false);
        assert_eq!(settings, LocalSettings::default());
    }

    #[test]
    fn round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(LocalSettings::load(root).unwrap(), LocalSettings::default());
        fs::create_dir_all(root.join(LOCAL_DIR)).unwrap();
        fs::write(
            LocalSettings::path(root),
            r#"{ "laterSetting": { "interpreter": "/usr/bin/python3" } }"#,
        )
        .unwrap();
        let mut settings = LocalSettings::load(root).unwrap();
        settings.set_confirms("Production", true);
        assert!(settings.confirms("production"));
        settings.rename_environment("production", "Live");
        assert!(!settings.confirms("Production") && settings.confirms("Live"));
        settings.save(root).unwrap();
        let text = fs::read_to_string(LocalSettings::path(root)).unwrap();
        assert!(
            text.contains("\"confirmBeforeSending\": [\n    \"Live\"\n  ]"),
            "{text}"
        );
        assert!(text.contains("/usr/bin/python3"), "{text}");
        assert!(root.join(LOCAL_DIR).join(".gitignore").is_file());
        assert_eq!(LocalSettings::load(root).unwrap(), settings);

        // A Python this version can't read counts as none, and is kept.
        fs::write(
            LocalSettings::path(root),
            r#"{ "python": { "kind": "later" } }"#,
        )
        .unwrap();
        let mut settings = LocalSettings::load(root).unwrap();
        assert_eq!(settings.python(), None);
        settings.save(root).unwrap();
        let text = fs::read_to_string(LocalSettings::path(root)).unwrap();
        assert!(text.contains("\"later\""), "{text}");
        settings.set_python(Some(crate::python::Choice::System));
        assert_eq!(settings.python(), Some(crate::python::Choice::System));
    }

    #[test]
    fn a_broken_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        fs::write(LocalSettings::path(dir.path()), "{").unwrap();
        let err = LocalSettings::load(dir.path()).unwrap_err();
        assert!(err.contains("local.json is not valid"), "{err}");
    }

    #[test]
    fn ignored_differences_are_kept_for_their_request_and_follow_it() {
        let dir = tempfile::tempdir().unwrap();
        let list = Path::new("orders/list.butter");
        let mut settings = LocalSettings::default();
        settings.ignore_difference(list, ResponsePart::Body, "generatedAt", true);
        settings.ignore_difference(list, ResponsePart::Body, "generatedAt", true);
        settings.ignore_difference(list, ResponsePart::Headers, "date", true);
        settings.save(dir.path()).unwrap();
        let mut settings = LocalSettings::load(dir.path()).unwrap();
        let kept = IgnoredFields {
            body: vec!["generatedAt".to_owned()],
            headers: vec!["date".to_owned()],
        };
        assert_eq!(settings.ignored_differences(list), kept);
        let other = Path::new("orders/get.butter");
        assert_eq!(
            settings.ignored_differences(other),
            IgnoredFields::default()
        );

        // Its folder is renamed, then it is itself.
        assert!(settings.request_moved(Path::new("orders"), Some(Path::new("shop/sales"))));
        let moved = Path::new("shop/sales/list.butter");
        assert_eq!(settings.ignored_differences(moved), kept);
        let renamed = Path::new("shop/sales/all.butter");
        assert!(settings.request_moved(moved, Some(renamed)));
        assert_eq!(settings.ignored_differences(renamed), kept);
        assert!(!settings.request_moved(moved, None));

        settings.ignore_difference(renamed, ResponsePart::Body, "generatedAt", false);
        assert_eq!(settings.ignored_differences(renamed).body, [""; 0]);
        assert!(settings.request_moved(Path::new("shop"), None));
        assert_eq!(settings, LocalSettings::default());
    }
}
