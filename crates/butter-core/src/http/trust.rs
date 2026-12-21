//! Which server certificates are trusted, and why one isn't, in words.
//!
//! A certificate is trusted when a trusted authority signed it, as rustls
//! checks, or when it is itself one of the trusted certificates. The second
//! is how self-signed certificates are used: most are made as their own
//! authority (`CA:TRUE`, OpenSSL's default), which rustls never accepts as
//! a server's certificate, so a trusted one is checked here instead, for
//! its host names and dates.

use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{WebPkiServerVerifier, verify_server_name};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{CertificateError, DigitallySignedStruct, OtherError, RootCertStore, SignatureScheme};

/// The authorities and certificates a client trusts.
#[derive(Debug, Clone)]
pub(crate) struct Trust {
    roots: RootCertStore,
    /// Every trusted certificate as it is, to recognise one presented
    /// directly.
    certificates: Vec<CertificateDer<'static>>,
    /// Certificates trusted for one `host:port` only, as they are, whatever
    /// they say: exceptions the user made for a server they know.
    exceptions: Vec<(String, Vec<u8>)>,
    /// `host:port`s whose certificates aren't checked at all.
    unchecked: Vec<String>,
    /// Client certificates, by the hosts they are for (see
    /// [`super::identity::host_match`]).
    identities: Vec<(String, super::ClientIdentity)>,
}

impl Default for Trust {
    fn default() -> Self {
        Self {
            roots: RootCertStore::empty(),
            certificates: Vec::new(),
            exceptions: Vec::new(),
            unchecked: Vec::new(),
            identities: Vec::new(),
        }
    }
}

impl Trust {
    /// Trusts `certificates`. Returns how many could be used.
    pub fn add(&mut self, certificates: Vec<CertificateDer<'static>>) -> usize {
        let (added, _) = self
            .roots
            .add_parsable_certificates(certificates.iter().cloned());
        self.certificates.extend(certificates);
        added
    }

    /// Trusts `certificate` as it is, for `authority` (`host:port`) only.
    pub fn except(&mut self, authority: &str, certificate: Vec<u8>) {
        self.exceptions
            .retain(|(a, _)| !a.eq_ignore_ascii_case(authority));
        self.exceptions
            .push((authority.to_ascii_lowercase(), certificate));
    }

    /// Stops checking certificates for `authority` (`host:port`).
    pub fn skip(&mut self, authority: &str) {
        if !self.skips(authority) {
            self.unchecked.push(authority.to_ascii_lowercase());
        }
    }

    pub fn skips(&self, authority: &str) -> bool {
        self.unchecked
            .iter()
            .any(|a| a.eq_ignore_ascii_case(authority))
    }

    /// Shows `identity` to the servers `hosts` stands for, in place of one
    /// given for the same hosts before.
    pub fn identify(&mut self, hosts: &str, identity: super::ClientIdentity) {
        self.identities
            .retain(|(h, _)| !h.eq_ignore_ascii_case(hosts));
        self.identities.push((hosts.to_ascii_lowercase(), identity));
    }

    /// The client certificate for `authority` (`host:port`): the one given
    /// for the closest match.
    pub fn identity_for(&self, authority: &str) -> Option<&super::ClientIdentity> {
        self.identities
            .iter()
            .filter_map(|(hosts, identity)| {
                super::identity::host_match(hosts, authority).map(|rank| (rank, identity))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, identity)| identity)
    }

    fn excepted(&self, authority: &str, certificate: &CertificateDer<'_>) -> bool {
        self.exceptions
            .iter()
            .any(|(a, c)| a.eq_ignore_ascii_case(authority) && c == certificate.as_ref())
    }

    fn holds(&self, certificate: &CertificateDer<'_>) -> bool {
        self.certificates
            .iter()
            .any(|c| c.as_ref() == certificate.as_ref())
    }
}

/// Checks server certificates against a [`Trust`].
#[derive(Debug)]
pub(crate) struct Verifier {
    /// rustls's own checks; `None` when nothing is trusted.
    webpki: Option<Arc<WebPkiServerVerifier>>,
    trust: Arc<Trust>,
    provider: Arc<CryptoProvider>,
    /// The `host:port` being connected to.
    authority: String,
}

impl Verifier {
    pub fn new(trust: Arc<Trust>, provider: Arc<CryptoProvider>, authority: String) -> Self {
        let webpki = (!trust.roots.is_empty())
            .then(|| {
                WebPkiServerVerifier::builder_with_provider(
                    Arc::new(trust.roots.clone()),
                    provider.clone(),
                )
                .build()
                .ok()
            })
            .flatten();
        Self {
            webpki,
            trust,
            provider,
            authority,
        }
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if self.trust.excepted(&self.authority, end_entity) {
            return Ok(ServerCertVerified::assertion());
        }
        let checked = match &self.webpki {
            Some(webpki) => webpki.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ),
            None => Err(CertificateError::UnknownIssuer.into()),
        };
        let error = match checked {
            Ok(verified) => return Ok(verified),
            Err(rustls::Error::InvalidCertificate(error)) => error,
            Err(other) => return Err(other),
        };
        let details = CertificateInfo::read(end_entity.as_ref());
        let error = if self.trust.holds(end_entity) {
            match check_directly(end_entity, details.as_ref(), server_name, now) {
                Ok(()) => return Ok(ServerCertVerified::assertion()),
                Err(error) => error,
            }
        } else {
            untrusted(error, details.as_ref())
        };
        Err(describe(&error, end_entity, details.as_ref(), server_name))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// What rustls found wrong with a certificate nobody trusts as it is,
/// put the way it matters. A self-signed certificate made as its own
/// authority is refused for that before its issuer is looked for, and one
/// sharing its name with a trusted certificate fails on the signature;
/// either way the point is that it isn't trusted.
fn untrusted(error: CertificateError, details: Option<&CertificateInfo>) -> CertificateError {
    let Some(details) = details else {
        return error;
    };
    match error {
        CertificateError::Other(_) if details.authority && details.self_signed => {
            CertificateError::UnknownIssuer
        }
        CertificateError::BadSignature if details.self_signed => CertificateError::UnknownIssuer,
        CertificateError::Other(_) if details.authority => {
            CertificateError::Other(OtherError(Arc::new(Refused {
                text: "the certificate is a certificate authority's, not a server's".to_owned(),
                certificate: Vec::new(),
            })))
        }
        error => error,
    }
}

/// The checks that still apply to a certificate trusted as it is: its
/// dates and its host names.
fn check_directly(
    certificate: &CertificateDer<'_>,
    details: Option<&CertificateInfo>,
    server_name: &ServerName<'_>,
    now: UnixTime,
) -> Result<(), CertificateError> {
    let details = details.ok_or(CertificateError::BadEncoding)?;
    let now_secs = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    if now_secs < details.not_before {
        return Err(CertificateError::NotValidYet);
    }
    if now_secs > details.not_after {
        return Err(CertificateError::Expired);
    }
    let parsed =
        ParsedCertificate::try_from(certificate).map_err(|_| CertificateError::BadEncoding)?;
    verify_server_name(&parsed, server_name).map_err(|error| match error {
        rustls::Error::InvalidCertificate(error) => error,
        _ => CertificateError::NotValidForName,
    })
}

/// What a certificate says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateInfo {
    /// Who it was issued to, such as `CN=localhost, O=Shop`.
    pub subject: String,
    /// Who issued it.
    pub issuer: String,
    /// The subject's common name, when it has one.
    pub common_name: Option<String>,
    /// The issuer's common name, when it has one.
    pub issuer_common_name: Option<String>,
    /// Its subject alternative names: host names and IP addresses.
    pub names: Vec<String>,
    /// Seconds since 1970.
    pub not_before: i64,
    pub not_after: i64,
    pub self_signed: bool,
    /// Whether it says it is a certificate authority (`CA:TRUE`).
    pub authority: bool,
    /// Its SHA-256 fingerprint, such as `AB:CD:…`.
    pub sha256: String,
}

impl CertificateInfo {
    /// Reads a certificate in DER form.
    pub fn read(certificate: &[u8]) -> Option<Self> {
        use sha2::{Digest as _, Sha256};
        use x509_parser::extensions::GeneralName;

        let (_, parsed) = x509_parser::parse_x509_certificate(certificate).ok()?;
        let names = parsed
            .subject_alternative_name()
            .ok()
            .flatten()
            .map(|san| {
                san.value
                    .general_names
                    .iter()
                    .filter_map(|name| match name {
                        GeneralName::DNSName(dns) => Some((*dns).to_owned()),
                        GeneralName::IPAddress(bytes) => ip_address(bytes),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let common_name = |name: &x509_parser::x509::X509Name<'_>| {
            name.iter_common_name()
                .next()
                .and_then(|cn| cn.as_str().ok())
                .map(str::to_owned)
        };
        let validity = parsed.validity();
        let sha256 = Sha256::digest(certificate)
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(":");
        Some(Self {
            subject: parsed.subject().to_string(),
            issuer: parsed.issuer().to_string(),
            common_name: common_name(parsed.subject()),
            issuer_common_name: common_name(parsed.issuer()),
            names,
            not_before: validity.not_before.timestamp(),
            not_after: validity.not_after.timestamp(),
            self_signed: self_signed(&parsed),
            authority: parsed.is_ca(),
            sha256,
        })
    }
}

/// Whether the certificate names itself as its issuer, with the same key
/// when both key identifiers are given.
fn self_signed(parsed: &x509_parser::certificate::X509Certificate<'_>) -> bool {
    use x509_parser::extensions::ParsedExtension;

    if parsed.subject().as_raw() != parsed.issuer().as_raw() {
        return false;
    }
    let mut subject_key = None;
    let mut authority_key = None;
    for extension in parsed.extensions() {
        match extension.parsed_extension() {
            ParsedExtension::SubjectKeyIdentifier(id) => subject_key = Some(id.0),
            ParsedExtension::AuthorityKeyIdentifier(aki) => {
                authority_key = aki.key_identifier.as_ref().map(|id| id.0);
            }
            _ => {}
        }
    }
    match (subject_key, authority_key) {
        (Some(subject), Some(authority)) => subject == authority,
        _ => true,
    }
}

fn ip_address(bytes: &[u8]) -> Option<String> {
    let ip = match bytes.len() {
        4 => IpAddr::from(<[u8; 4]>::try_from(bytes).ok()?),
        16 => IpAddr::from(<[u8; 16]>::try_from(bytes).ok()?),
        _ => return None,
    };
    Some(ip.to_string())
}

/// Why a certificate isn't trusted, said plainly, and the certificate.
/// Carried inside the rustls error so the handshake fails as usual.
#[derive(Debug)]
pub(crate) struct Refused {
    pub text: String,
    /// The server's certificate, in DER form.
    pub certificate: Vec<u8>,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Refused {}

/// The error rustls gets: why, in a sentence, with the certificate.
fn describe(
    error: &CertificateError,
    certificate: &CertificateDer<'_>,
    details: Option<&CertificateInfo>,
    server_name: &ServerName<'_>,
) -> rustls::Error {
    let text = reason(error, details, server_name)
        .unwrap_or_else(|| format!("the certificate is not valid: {error}"));
    CertificateError::Other(OtherError(Arc::new(Refused {
        text,
        certificate: certificate.as_ref().to_vec(),
    })))
    .into()
}

fn reason(
    error: &CertificateError,
    details: Option<&CertificateInfo>,
    server_name: &ServerName<'_>,
) -> Option<String> {
    use CertificateError as C;
    let text = match error {
        C::Other(other) => return other.0.downcast_ref::<Refused>().map(|r| r.text.clone()),
        C::UnknownIssuer => {
            if details.is_some_and(|d| d.self_signed) {
                "the certificate is self-signed, and this computer doesn't trust it".to_owned()
            } else {
                "the certificate is not signed by an authority this computer trusts".to_owned()
            }
        }
        C::Expired | C::ExpiredContext { .. } => match details {
            Some(d) => format!("the certificate expired on {}", date(d.not_after)),
            None => "the certificate has expired".to_owned(),
        },
        C::NotValidYet | C::NotValidYetContext { .. } => match details {
            Some(d) => format!(
                "the certificate is only valid from {}; is this computer's clock right?",
                date(d.not_before)
            ),
            None => "the certificate is not valid yet; is this computer's clock right?".to_owned(),
        },
        C::NotValidForName | C::NotValidForNameContext { .. } => {
            let host = server_name.to_str();
            match details {
                Some(d) if d.names.is_empty() => match &d.common_name {
                    Some(cn) => format!(
                        "the certificate names no host: it has no subject alternative names, \
                         and its common name (`{cn}`) isn't used for this"
                    ),
                    None => "the certificate names no host".to_owned(),
                },
                Some(d) => format!("the certificate is for {}, not `{host}`", listed(&d.names)),
                None => format!("the certificate is not for `{host}`"),
            }
        }
        C::Revoked => "the certificate has been revoked".to_owned(),
        C::BadSignature => "the certificate's signature doesn't match".to_owned(),
        C::BadEncoding => "the certificate can't be read".to_owned(),
        _ => return None,
    };
    Some(text)
}

/// `a`, `b` and `c`; past four, how many more.
fn listed(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().take(4).map(|n| format!("`{n}`")).collect();
    let more = names.len().saturating_sub(4);
    match (quoted.as_slice(), more) {
        ([one], 0) => one.clone(),
        (all, 0) => {
            let (last, rest) = all.split_last().expect("at least two");
            format!("{} and {last}", rest.join(", "))
        }
        (all, more) => format!("{} and {more} more", all.join(", ")),
    }
}

/// Such as `3 Dec 2026`, in UTC.
fn date(secs: i64) -> String {
    let time = u64::try_from(secs).map_or(std::time::UNIX_EPOCH, |s| {
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(s)
    });
    crate::auth::Utc::of(time).day_month_year()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_listed_in_a_sentence() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(listed(&names(&["a"])), "`a`");
        assert_eq!(listed(&names(&["a", "b"])), "`a` and `b`");
        assert_eq!(listed(&names(&["a", "b", "c"])), "`a`, `b` and `c`");
        assert_eq!(
            listed(&names(&["a", "b", "c", "d", "e", "f"])),
            "`a`, `b`, `c`, `d` and 2 more"
        );
    }

    #[test]
    fn dates_are_written_out() {
        assert_eq!(date(1_796_256_000), "3 Dec 2026");
        assert_eq!(date(0), "1 Jan 1970");
    }
}
