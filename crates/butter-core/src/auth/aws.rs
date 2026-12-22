//! AWS Signature Version 4: the request is signed with HMAC-SHA256 over its
//! method, path, query, headers and body, and the signature sent in the
//! `Authorization` header.
//!
//! Signed headers are `host`, `content-type` when there is one, and every
//! `x-amz-*` header. S3 also gets `x-amz-content-sha256`, which it requires.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};
use url::Url;

use super::{Utc, hex};
use crate::http::HttpRequest;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    /// For temporary credentials; sent as `x-amz-security-token`.
    pub session_token: String,
}

/// Signs `request` in place, as of `now`. Request headers whose names match
/// what signing sets are replaced.
///
/// # Errors
///
/// Returns an error when the URL can't be parsed.
pub fn sign(
    request: &mut HttpRequest,
    credentials: &Credentials,
    region: &str,
    service: &str,
    now: SystemTime,
) -> Result<(), String> {
    let url = Url::parse(request.url.trim()).map_err(|e| format!("`{}`: {e}", request.url))?;
    let time = Utc::of(now);
    let amz_date = time.basic_date_time();
    let date = time.basic_date();
    let payload = hex(&Sha256::digest(&request.body));
    let s3 = service.eq_ignore_ascii_case("s3");

    let mut set = |name: &str, value: String| {
        request
            .headers
            .retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        request.headers.push((name.to_owned(), value));
    };
    set("X-Amz-Date", amz_date.clone());
    if !credentials.session_token.is_empty() {
        set("X-Amz-Security-Token", credentials.session_token.clone());
    }
    if s3 {
        set("X-Amz-Content-Sha256", payload.clone());
    }

    // The headers to sign, as lowercase names with tidied values.
    let host = request
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("host"))
        .map_or_else(|| authority(&url), |(_, v)| v.clone());
    let mut signed: Vec<(String, String)> = vec![("host".to_owned(), host)];
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if lower == "content-type" || lower.starts_with("x-amz-") {
            signed.push((lower, value.clone()));
        }
    }
    signed.sort_by(|a, b| a.0.cmp(&b.0));
    // Repeated headers are signed as one, values joined with commas.
    let mut merged: Vec<(String, String)> = Vec::new();
    for (name, value) in signed {
        let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
        match merged.last_mut() {
            Some((last, joined)) if *last == name => {
                joined.push(',');
                joined.push_str(&value);
            }
            _ => merged.push((name, value)),
        }
    }
    let canonical_headers = merged.iter().fold(String::new(), |mut s, (n, v)| {
        let _ = writeln!(s, "{n}:{v}");
        s
    });
    let signed_headers = merged
        .iter()
        .map(|(n, _)| n.as_str())
        .collect::<Vec<_>>()
        .join(";");

    let canonical = format!(
        "{}\n{}\n{}\n{canonical_headers}\n{signed_headers}\n{payload}",
        request.method.to_ascii_uppercase(),
        canonical_path(&url, s3),
        canonical_query(&url),
    );
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical))
    );
    let mut key = hmac(
        format!("AWS4{}", credentials.secret_access_key).as_bytes(),
        &date,
    );
    for part in [region, service, "aws4_request"] {
        key = hmac(&key, part);
    }
    let signature = hex(&hmac(&key, &to_sign));
    request
        .headers
        .retain(|(n, _)| !n.eq_ignore_ascii_case("authorization"));
    request.headers.push((
        "Authorization".to_owned(),
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            credentials.access_key_id
        ),
    ));
    Ok(())
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes keys of any length");
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `host` or `host:port` when the port isn't the scheme's default, as sent.
fn authority(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// Percent-encodes everything but `A-Z a-z 0-9 - _ . ~`.
fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// `%XX` escapes turned back into bytes; anything else kept as it is.
fn decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escape = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        if let Some(b) = escape {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// The path with each segment encoded once for S3, twice for the others.
fn canonical_path(url: &Url, s3: bool) -> String {
    let path = url.path();
    if path.is_empty() {
        return "/".to_owned();
    }
    path.split('/')
        .map(|segment| {
            let raw = decode(segment);
            let once = encode(&raw);
            if s3 { once } else { encode(once.as_bytes()) }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The query's pairs encoded and sorted by name, then value.
fn canonical_query(url: &Url) -> String {
    let Some(query) = url.query() else {
        return String::new();
    };
    // In a query `+` is a space.
    let decode = |s: &str| decode(&s.replace('+', "%20"));
    let mut pairs: Vec<(String, String)> = query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (encode(&decode(name)), encode(&decode(value)))
        })
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// Reads the credentials of `profile` from the shared credentials file
/// (`$AWS_SHARED_CREDENTIALS_FILE`, or `~/.aws/credentials`), then from the
/// config file (`$AWS_CONFIG_FILE`, or `~/.aws/config`).
///
/// # Errors
///
/// Returns why the profile can't be used.
pub fn profile(profile: &str) -> Result<Credentials, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let file = |var: &str, name: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".aws").join(name)))
    };
    profile_from(
        profile,
        file("AWS_SHARED_CREDENTIALS_FILE", "credentials"),
        file("AWS_CONFIG_FILE", "config"),
    )
}

fn profile_from(
    profile: &str,
    credentials_file: Option<PathBuf>,
    config_file: Option<PathBuf>,
) -> Result<Credentials, String> {
    let sources = [
        (credentials_file, profile.to_owned()),
        (
            config_file,
            if profile == "default" {
                "default".to_owned()
            } else {
                format!("profile {profile}")
            },
        ),
    ];
    for (path, section) in sources {
        let Some(path) = path else { continue };
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(credentials) = from_ini(&text, &section) {
            return Ok(credentials);
        }
    }
    Err(format!(
        "the AWS profile `{profile}` has no access key in ~/.aws/credentials or ~/.aws/config"
    ))
}

fn from_ini(text: &str, section: &str) -> Option<Credentials> {
    let mut inside = false;
    let mut credentials = Credentials::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            if inside {
                break;
            }
            inside = name.trim() == section;
            continue;
        }
        if !inside {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().to_owned();
            match key.trim() {
                "aws_access_key_id" => credentials.access_key_id = value,
                "aws_secret_access_key" => credentials.secret_access_key = value,
                "aws_session_token" => credentials.session_token = value,
                _ => {}
            }
        }
    }
    (!credentials.access_key_id.is_empty() && !credentials.secret_access_key.is_empty())
        .then_some(credentials)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    // The examples of AWS's Signature Version 4 test suite.
    fn example() -> Credentials {
        Credentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: String::new(),
        }
    }

    #[allow(clippy::duration_suboptimal_units)] // a Unix time reads best in seconds
    fn at_example_time() -> SystemTime {
        // 2015-08-30T12:36:00Z
        UNIX_EPOCH + Duration::from_secs(1_440_938_160)
    }

    fn signed(url: &str) -> HttpRequest {
        let mut request = HttpRequest::new("GET", url);
        sign(
            &mut request,
            &example(),
            "us-east-1",
            "service",
            at_example_time(),
        )
        .unwrap();
        request
    }

    fn header<'a>(request: &'a HttpRequest, name: &str) -> &'a str {
        &request.headers.iter().find(|(n, _)| n == name).unwrap().1
    }

    #[test]
    fn get_vanilla() {
        let request = signed("https://example.amazonaws.com/");
        assert_eq!(header(&request, "X-Amz-Date"), "20150830T123600Z");
        assert_eq!(
            header(&request, "Authorization"),
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, \
             SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn get_vanilla_query_order_key_case() {
        let request = signed("https://example.amazonaws.com/?Param2=value2&Param1=value1");
        assert!(header(&request, "Authorization").ends_with(
            "Signature=b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"
        ));
    }

    #[test]
    fn paths_and_queries_are_encoded_the_aws_way() {
        let url = Url::parse("https://h/a%20b/c+d?b=2&a=x%2By&a=1&e").unwrap();
        assert_eq!(canonical_path(&url, false), "/a%2520b/c%252Bd");
        assert_eq!(canonical_path(&url, true), "/a%20b/c%2Bd");
        assert_eq!(canonical_query(&url), "a=1&a=x%2By&b=2&e=");
    }

    #[test]
    fn tokens_s3_and_content_type_are_signed() {
        let mut request = HttpRequest::new("PUT", "https://bucket.s3.amazonaws.com:8443/k")
            .header("Content-Type", "text/plain")
            .header("User-Agent", "x")
            .body("hi");
        let credentials = Credentials {
            session_token: "tok".into(),
            ..example()
        };
        sign(
            &mut request,
            &credentials,
            "eu-west-1",
            "s3",
            at_example_time(),
        )
        .unwrap();
        assert_eq!(header(&request, "X-Amz-Security-Token"), "tok");
        assert_eq!(
            header(&request, "X-Amz-Content-Sha256"),
            hex(&Sha256::digest(b"hi"))
        );
        assert!(header(&request, "Authorization").contains(
            "SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token,"
        ));
        // Signing again replaces the headers instead of adding more.
        sign(
            &mut request,
            &credentials,
            "eu-west-1",
            "s3",
            at_example_time(),
        )
        .unwrap();
        assert_eq!(
            request
                .headers
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case("authorization"))
                .count(),
            1
        );
    }

    #[test]
    fn profiles_come_from_the_credentials_or_config_file() {
        let ini = "[default]\naws_access_key_id = A\naws_secret_access_key = B\n\n\
                   [profile work]\naws_access_key_id=C\naws_secret_access_key=D\naws_session_token=E\n";
        assert_eq!(from_ini(ini, "default").unwrap().access_key_id, "A");
        let work = from_ini(ini, "profile work").unwrap();
        assert_eq!(
            (work.secret_access_key.as_str(), work.session_token.as_str()),
            ("D", "E")
        );
        assert_eq!(from_ini(ini, "missing"), None);
    }

    #[test]
    fn a_profile_is_looked_for_in_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let credentials = dir.path().join("credentials");
        let config = dir.path().join("config");
        fs::write(
            &credentials,
            "[ci]\naws_access_key_id = A\naws_secret_access_key = B\n",
        )
        .unwrap();
        fs::write(
            &config,
            "[profile dev]\naws_access_key_id = C\naws_secret_access_key = D\n",
        )
        .unwrap();
        let find = |name| profile_from(name, Some(credentials.clone()), Some(config.clone()));
        assert_eq!(find("ci").unwrap().access_key_id, "A");
        assert_eq!(find("dev").unwrap().access_key_id, "C");
        assert_eq!(
            find("prod").unwrap_err(),
            "the AWS profile `prod` has no access key in ~/.aws/credentials or ~/.aws/config"
        );
    }
}
