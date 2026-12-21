//! A collection's settings for this machine only, kept in
//! `.butter/local.json` inside the collection, a folder Git is told to
//! ignore. They go with the folder but never into the repository.
//!
//! Keys this version of Butter doesn't know are kept as they are.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use rustls::pki_types::pem::PemObject as _;

use crate::http::{CertificateInfo, Client, ServerCertificate};
use crate::secrets::{LOCAL_DIR, ensure_ignored};

const FILE: &str = "local.json";

/// A collection's per-machine settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSettings {
    /// Environments that ask before a request is sent with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    confirm_before_sending: Vec<String>,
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
    /// Keys of later versions, kept on save.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
}

/// A server's certificate, trusted as it is for that server only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedCertificate {
    /// The server, as `host:port`.
    pub server: String,
    /// The certificate, in PEM form.
    pub certificate: String,
}

impl TrustedCertificate {
    /// What the certificate says about itself, when it can be read.
    pub fn info(&self) -> Option<CertificateInfo> {
        let der =
            rustls::pki_types::CertificateDer::from_pem_slice(self.certificate.as_bytes()).ok()?;
        CertificateInfo::read(der.as_ref())
    }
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

    /// Trusts the certificate authorities in the file at `path`, kept
    /// relative to the collection in `root` when it is inside it. Returns
    /// the entry, as [`Self::ca_files`] lists it.
    pub fn add_ca_file(&mut self, root: &Path, path: &Path) -> String {
        let entry = match path.strip_prefix(root) {
            Ok(inside) => inside
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.to_string_lossy().into_owned(),
        };
        if !self.ca_certificates.contains(&entry) {
            self.ca_certificates.push(entry.clone());
        }
        entry
    }

    pub fn remove_ca_file(&mut self, entry: &str) {
        self.ca_certificates.retain(|e| e != entry);
    }

    /// The files of certificate authorities trusted for the collection.
    pub fn ca_files(&self) -> &[String] {
        &self.ca_certificates
    }

    /// Where the CA file `entry` is, for the collection in `root`.
    pub fn ca_file_path(root: &Path, entry: &str) -> PathBuf {
        root.join(entry)
    }

    /// `client` with the certificates trusted and the checks skipped for
    /// the collection in `root`. Certificates that can't be read are left
    /// out, with why.
    pub fn configure(&self, root: &Path, client: &Client) -> (Client, Vec<String>) {
        let mut client = client.clone();
        let mut problems = Vec::new();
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
        (client, problems)
    }

    /// After an environment was renamed: its settings follow it.
    pub fn rename_environment(&mut self, old: &str, new: &str) {
        if self.confirms(old) {
            self.set_confirms(old, false);
            self.set_confirms(new, true);
        }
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
    fn round_trips_and_keeps_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(LocalSettings::load(root).unwrap(), LocalSettings::default());
        fs::create_dir_all(root.join(LOCAL_DIR)).unwrap();
        fs::write(
            LocalSettings::path(root),
            r#"{ "python": { "interpreter": "/usr/bin/python3" } }"#,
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
    }

    #[test]
    fn a_broken_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(LOCAL_DIR)).unwrap();
        fs::write(LocalSettings::path(dir.path()), "{").unwrap();
        let err = LocalSettings::load(dir.path()).unwrap_err();
        assert!(err.contains("local.json is not valid"), "{err}");
    }
}
