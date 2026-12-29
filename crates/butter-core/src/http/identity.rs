//! Client certificates: a certificate and its private key, shown to servers
//! that ask who the client is (mutual TLS).

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustls::SignatureScheme;
use rustls::client::ResolvesClientCert;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;

use super::CertificateInfo;

/// A client certificate with its private key.
#[derive(Clone)]
pub struct ClientIdentity {
    key: Arc<CertifiedKey>,
}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientIdentity")
            .field("name", &self.name())
            .finish_non_exhaustive()
    }
}

/// Why a client certificate can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    /// The key or the file is protected, and no password was given.
    NeedsPassword,
    /// The password given doesn't open it.
    WrongPassword,
    /// A PEM certificate whose file holds no key, and no key file was
    /// given.
    NeedsKey,
    /// Anything else, in words.
    Invalid(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentityError::NeedsPassword => f.write_str("it needs a password"),
            IdentityError::WrongPassword => f.write_str("the password is wrong"),
            IdentityError::NeedsKey => {
                f.write_str("the file holds no private key; choose the key's file too")
            }
            IdentityError::Invalid(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for IdentityError {}

impl ClientIdentity {
    /// Reads a client certificate from files: a PKCS#12 file, or a PEM
    /// certificate whose key is in `key` or in the same file. `password`
    /// opens a PKCS#12 file or an encrypted key.
    ///
    /// # Errors
    ///
    /// Returns why, in words, when the files can't be read or used.
    pub fn read(
        certificate: &Path,
        key: Option<&Path>,
        password: Option<&str>,
    ) -> Result<Self, IdentityError> {
        let bytes = read_file(certificate)?;
        let key = key.map(read_file).transpose()?;
        if is_pem(&bytes) {
            Self::from_pem(&bytes, key.as_deref(), password)
        } else if let Some(key) = key {
            // A certificate in DER form, with its key apart.
            let chain = vec![CertificateDer::from(bytes)];
            Self::new(chain, parse_key(&key, password)?)
        } else {
            Self::from_pkcs12(&bytes, password)
        }
    }

    /// A PEM certificate (and the certificates that issued it, if there),
    /// with its key in `key` or, without one, in the same text.
    ///
    /// # Errors
    ///
    /// Returns why, in words, when there is no certificate or key, the key
    /// doesn't belong to the certificate, or the password is missing or
    /// wrong.
    pub fn from_pem(
        certificate: &[u8],
        key: Option<&[u8]>,
        password: Option<&str>,
    ) -> Result<Self, IdentityError> {
        let chain = CertificateDer::pem_slice_iter(certificate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| IdentityError::Invalid(format!("it isn't a valid PEM file: {err}")))?;
        if chain.is_empty() {
            return Err(IdentityError::Invalid(
                "the file holds no certificate".to_owned(),
            ));
        }
        let key = match key {
            Some(key) => parse_key(key, password)?,
            None => parse_key(certificate, password).map_err(|err| match err {
                IdentityError::Invalid(_) => IdentityError::NeedsKey,
                other => other,
            })?,
        };
        Self::new(chain, key)
    }

    /// A PKCS#12 (`.p12`, `.pfx`) file. Without a password, one with an
    /// empty password opens too.
    ///
    /// # Errors
    ///
    /// Returns why, in words, when the file isn't PKCS#12, holds no
    /// certificate with a key, or the password is missing or wrong.
    pub fn from_pkcs12(data: &[u8], password: Option<&str>) -> Result<Self, IdentityError> {
        let contents = super::pkcs12::read(data, password)?;
        let Some(key) = contents.keys.into_iter().next() else {
            return Err(IdentityError::Invalid(
                "the file holds no private key".to_owned(),
            ));
        };
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key));
        // The key's own certificate first, then the ones that issued it.
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let own = contents.certificates.iter().position(|cert| {
            CertifiedKey::from_der(
                vec![CertificateDer::from(cert.clone())],
                key.clone_key(),
                &provider,
            )
            .and_then(|k| k.keys_match())
            .is_ok()
        });
        let Some(own) = own else {
            return Err(IdentityError::Invalid(
                "the file holds no certificate for its private key".to_owned(),
            ));
        };
        let mut certificates = contents.certificates;
        let first = certificates.remove(own);
        let chain = std::iter::once(first)
            .chain(certificates)
            .map(CertificateDer::from)
            .collect();
        Self::new(chain, key)
    }

    fn new(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, IdentityError> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let key = CertifiedKey::from_der(chain, key, &provider).map_err(|err| match err {
            rustls::Error::InconsistentKeys(_) => {
                IdentityError::Invalid("the key doesn't belong to the certificate".to_owned())
            }
            other => IdentityError::Invalid(format!("the key can't be used: {other}")),
        })?;
        Ok(Self { key: Arc::new(key) })
    }

    /// What the certificate says about itself.
    pub fn certificate(&self) -> Option<CertificateInfo> {
        CertificateInfo::read(self.key.cert.first()?.as_ref())
    }

    /// Who the certificate is for: its common name, or its subject.
    pub fn name(&self) -> String {
        self.certificate().map_or_else(
            || "unnamed".to_owned(),
            |info| info.common_name.unwrap_or(info.subject),
        )
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, IdentityError> {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    fs::read(path).map_err(|err| {
        IdentityError::Invalid(match err.kind() {
            io::ErrorKind::NotFound => format!("`{name}` is gone"),
            _ => format!("`{name}` can't be read: {err}"),
        })
    })
}

fn is_pem(bytes: &[u8]) -> bool {
    bytes.windows(11).any(|w| w == b"-----BEGIN ")
}

/// The private key in `bytes`: PEM (PKCS#8, PKCS#1 or SEC1, or encrypted
/// PKCS#8) or DER.
fn parse_key(
    bytes: &[u8],
    password: Option<&str>,
) -> Result<PrivateKeyDer<'static>, IdentityError> {
    use pkcs8::der::Decode as _;

    if !is_pem(bytes) {
        return PrivateKeyDer::try_from(bytes.to_vec())
            .map_err(|_| IdentityError::Invalid("the key file holds no private key".to_owned()));
    }
    if let Ok(key) = PrivateKeyDer::from_pem_slice(bytes) {
        return Ok(key);
    }
    if bytes.windows(20).any(|w| w == b"Proc-Type: 4,ENCRYPT") {
        return Err(IdentityError::Invalid(
            "the key is encrypted the old OpenSSL way; convert it with \
             `openssl pkcs8 -topk8`, or use a PKCS#12 file"
                .to_owned(),
        ));
    }
    let Some(encrypted) = pem_section(bytes, "ENCRYPTED PRIVATE KEY") else {
        return Err(IdentityError::Invalid(
            "the key file holds no private key".to_owned(),
        ));
    };
    let Some(password) = password else {
        return Err(IdentityError::NeedsPassword);
    };
    let info = pkcs8::EncryptedPrivateKeyInfoRef::from_der(&encrypted)
        .map_err(|_| IdentityError::Invalid("the encrypted key is damaged".to_owned()))?;
    let document = info
        .decrypt(password)
        .map_err(|_| IdentityError::WrongPassword)?;
    Ok(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        document.as_bytes().to_vec(),
    )))
}

/// The bytes of the first PEM section labelled `label`.
fn pem_section(bytes: &[u8], label: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;

    let text = std::str::from_utf8(bytes).ok()?;
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = text.find(&begin)? + begin.len();
    let stop = start + text[start..].find(&end)?;
    let body: String = text[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    base64::engine::general_purpose::STANDARD.decode(body).ok()
}

/// Gives the server the client certificate when it asks, and notes that it
/// asked.
#[derive(Debug)]
pub(crate) struct ClientAuth {
    identity: Option<ClientIdentity>,
    asked: AtomicBool,
}

impl ClientAuth {
    pub(crate) fn new(identity: Option<ClientIdentity>) -> Self {
        Self {
            identity,
            asked: AtomicBool::new(false),
        }
    }

    /// Whether the server asked for a client certificate.
    pub(crate) fn asked(&self) -> bool {
        self.asked.load(Ordering::Relaxed)
    }

    /// The certificate's name, when there is one to show.
    pub(crate) fn name(&self) -> Option<String> {
        self.identity.as_ref().map(ClientIdentity::name)
    }
}

impl ResolvesClientCert for ClientAuth {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        self.asked.store(true, Ordering::Relaxed);
        self.identity.as_ref().map(|i| Arc::clone(&i.key))
    }

    fn has_certs(&self) -> bool {
        self.identity.is_some()
    }
}

/// Which servers a client certificate is for: `host:port`, `host` (any
/// port), `*.example.com` (its subdomains, any port, or with `:port` that
/// one), or `*` (every server).
///
/// Returns how closely `pattern` matches `authority` (`host:port`), the
/// higher the closer, or `None` when it doesn't.
pub(crate) fn host_match(pattern: &str, authority: &str) -> Option<u8> {
    let (host, port) = split_authority(authority);
    if pattern == "*" {
        return Some(0);
    }
    let (want_host, want_port) = split_pattern(pattern);
    if want_port.is_some_and(|p| p != port) {
        return None;
    }
    let exact = want_port.is_some();
    if let Some(domain) = want_host.strip_prefix("*.") {
        let inside = host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.') && rest.len() > 1);
        return inside.then_some(if exact { 2 } else { 1 });
    }
    want_host
        .eq_ignore_ascii_case(host)
        .then_some(if exact { 4 } else { 3 })
}

/// Whether `pattern`, as [`host_pattern`] gives it, stands for `authority`
/// (`host:port`).
pub(crate) fn host_matches(pattern: &str, authority: &str) -> bool {
    host_match(pattern, authority).is_some()
}

/// `host:port` (or `[::1]:port`) as host and port.
fn split_authority(authority: &str) -> (&str, &str) {
    let (host, port) = split_pattern(authority);
    (host, port.unwrap_or(""))
}

/// A host with an optional `:port`; IPv6 addresses are in brackets.
fn split_pattern(text: &str) -> (&str, Option<&str>) {
    if text.starts_with('[') {
        return match text.find(']') {
            Some(end) => match &text[end + 1..] {
                "" => (text, None),
                rest => match rest.strip_prefix(':') {
                    Some(port) => (&text[..=end], Some(port)),
                    None => (text, None),
                },
            },
            None => (text, None),
        };
    }
    match text.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port)),
        _ => (text, None),
    }
}

/// `text` as a host pattern for client certificates, lowercase, or why it
/// isn't one. A URL pasted in gives its host and port.
///
/// # Errors
///
/// Returns why when it isn't a host, `host:port` or `*.domain`.
pub fn host_pattern(text: &str) -> Result<String, String> {
    let mut text = text.trim().to_ascii_lowercase();
    if let Some(scheme) = text.find("://") {
        text.drain(..scheme + 3);
    }
    if let Some(slash) = text.find('/') {
        text.truncate(slash);
    }
    if text.is_empty() {
        return Err("give a host, such as api.example.com".to_owned());
    }
    if text == "*" {
        return Ok(text);
    }
    let (host, port) = split_pattern(&text);
    if let Some(port) = port
        && port.parse::<u16>().map_or(true, |p| p == 0)
    {
        return Err(format!("`{port}` is not a port"));
    }
    let name = host.strip_prefix("*.").unwrap_or(host);
    let valid = if name.starts_with('[') {
        name.ends_with(']')
            && name[1..name.len() - 1]
                .parse::<std::net::Ipv6Addr>()
                .is_ok()
    } else {
        !name.is_empty()
            && name.split('.').all(|part| {
                !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
    };
    if valid {
        Ok(text)
    } else {
        Err(format!("`{host}` is not a host name"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_match_from_closest() {
        assert_eq!(host_match("api.test:8443", "api.test:8443"), Some(4));
        assert_eq!(host_match("api.test", "api.test:8443"), Some(3));
        assert_eq!(host_match("API.test", "api.test:443"), Some(3));
        assert_eq!(host_match("*.test:8443", "api.test:8443"), Some(2));
        assert_eq!(host_match("*.test", "a.b.test:1"), Some(1));
        assert_eq!(host_match("*", "anything:1"), Some(0));
        assert_eq!(host_match("api.test:443", "api.test:8443"), None);
        assert_eq!(host_match("*.test", "test:443"), None);
        assert_eq!(host_match("*.test", "best:443"), None);
        assert_eq!(host_match("other.test", "api.test:443"), None);
        assert_eq!(host_match("[::1]:8443", "[::1]:8443"), Some(4));
        assert_eq!(host_match("[::1]", "[::1]:8443"), Some(3));
    }

    #[test]
    fn host_patterns_are_checked_and_tidied() {
        assert_eq!(
            host_pattern(" API.example.com ").unwrap(),
            "api.example.com"
        );
        assert_eq!(
            host_pattern("https://api.example.com:8443/v1/x").unwrap(),
            "api.example.com:8443"
        );
        assert_eq!(host_pattern("*.corp.test").unwrap(), "*.corp.test");
        assert_eq!(host_pattern("localhost:8443").unwrap(), "localhost:8443");
        assert_eq!(host_pattern("[::1]:8443").unwrap(), "[::1]:8443");
        assert_eq!(host_pattern("*").unwrap(), "*");
        assert!(host_pattern("").is_err());
        assert!(host_pattern("api.test:0").is_err());
        assert!(host_pattern("api.test:http").is_err());
        assert!(host_pattern("two words").is_err());
        assert!(host_pattern("a..b").is_err());
    }
}
