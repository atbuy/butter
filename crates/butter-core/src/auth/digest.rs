//! HTTP Digest auth (RFC 7616, and RFC 2617 and 2069 servers): the request
//! goes without credentials, and a `401` with a Digest challenge is answered
//! by sending it again with an `Authorization` header.

use std::fmt::Write as _;

use md5::Md5;
use sha2::{Digest as _, Sha256, Sha512_256};

use super::{hex, random_hex};

/// The hash a challenge asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Algorithm {
    Md5,
    Sha256,
    Sha512_256,
}

impl Algorithm {
    fn hash(self, text: &str) -> String {
        match self {
            Algorithm::Md5 => hex(&Md5::digest(text)),
            Algorithm::Sha256 => hex(&Sha256::digest(text)),
            Algorithm::Sha512_256 => hex(&Sha512_256::digest(text)),
        }
    }

    fn hash_bytes(self, bytes: &[u8]) -> String {
        match self {
            Algorithm::Md5 => hex(&Md5::digest(bytes)),
            Algorithm::Sha256 => hex(&Sha256::digest(bytes)),
            Algorithm::Sha512_256 => hex(&Sha512_256::digest(bytes)),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Algorithm::Md5 => "MD5",
            Algorithm::Sha256 => "SHA-256",
            Algorithm::Sha512_256 => "SHA-512-256",
        }
    }
}

/// A Digest challenge from a `WWW-Authenticate` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    pub algorithm: Algorithm,
    /// The `-sess` variant of the algorithm.
    pub session: bool,
    /// The protection asked for: `auth`, `auth-int`, or none (old servers).
    pub qop: Option<Qop>,
    pub userhash: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Qop {
    Auth,
    AuthInt,
}

impl Challenge {
    /// The strongest Digest challenge Butter can answer among the headers'
    /// values, which may hold several challenges each.
    pub fn pick<'a>(headers: impl IntoIterator<Item = &'a str>) -> Option<Challenge> {
        headers
            .into_iter()
            .flat_map(challenges)
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("digest"))
            .filter_map(|(_, params)| Challenge::from_params(&params))
            .max_by_key(|c| c.algorithm)
    }

    fn from_params(params: &[(String, String)]) -> Option<Challenge> {
        let get = |name: &str| {
            params
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let algorithm = get("algorithm").unwrap_or_else(|| "MD5".to_owned());
        let upper = algorithm.to_ascii_uppercase();
        let (base, session) = match upper.strip_suffix("-SESS") {
            Some(base) => (base, true),
            None => (upper.as_str(), false),
        };
        let algorithm = match base {
            "MD5" => Algorithm::Md5,
            "SHA-256" => Algorithm::Sha256,
            "SHA-512-256" => Algorithm::Sha512_256,
            _ => return None,
        };
        let offered = get("qop").unwrap_or_default();
        let offered: Vec<&str> = offered.split(',').map(str::trim).collect();
        let qop = if offered.iter().any(|q| q.eq_ignore_ascii_case("auth")) {
            Some(Qop::Auth)
        } else if offered.iter().any(|q| q.eq_ignore_ascii_case("auth-int")) {
            Some(Qop::AuthInt)
        } else if offered.iter().all(|q| q.is_empty()) {
            None
        } else {
            // Only protections Butter doesn't know.
            return None;
        };
        Some(Challenge {
            realm: get("realm").unwrap_or_default(),
            nonce: get("nonce")?,
            opaque: get("opaque"),
            algorithm,
            session,
            qop,
            userhash: get("userhash").is_some_and(|v| v.eq_ignore_ascii_case("true")),
        })
    }

    /// The `Authorization` header value answering this challenge.
    ///
    /// `uri` is the request target as sent: the path and the query.
    pub fn answer(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        body: &[u8],
    ) -> String {
        self.answer_with(username, password, method, uri, body, &random_hex(16))
    }

    pub fn answer_with(
        &self,
        username: &str,
        password: &str,
        method: &str,
        uri: &str,
        body: &[u8],
        cnonce: &str,
    ) -> String {
        const NC: &str = "00000001";
        let h = |text: &str| self.algorithm.hash(text);
        let mut ha1 = h(&format!("{username}:{}:{password}", self.realm));
        if self.session {
            ha1 = h(&format!("{ha1}:{}:{cnonce}", self.nonce));
        }
        let ha2 = match self.qop {
            Some(Qop::AuthInt) => h(&format!(
                "{method}:{uri}:{}",
                self.algorithm.hash_bytes(body)
            )),
            _ => h(&format!("{method}:{uri}")),
        };
        let qop = self.qop.map(|q| match q {
            Qop::Auth => "auth",
            Qop::AuthInt => "auth-int",
        });
        let response = match qop {
            Some(qop) => h(&format!("{ha1}:{}:{NC}:{cnonce}:{qop}:{ha2}", self.nonce)),
            None => h(&format!("{ha1}:{}:{ha2}", self.nonce)),
        };
        let username = if self.userhash {
            h(&format!("{username}:{}", self.realm))
        } else {
            username.to_owned()
        };
        let algorithm = format!(
            "{}{}",
            self.algorithm.name(),
            if self.session { "-sess" } else { "" }
        );
        let mut header = format!(
            "Digest username={}, realm={}, nonce={}, uri={}, algorithm={algorithm}, response=\"{response}\"",
            quoted(&username),
            quoted(&self.realm),
            quoted(&self.nonce),
            quoted(uri),
        );
        if let Some(qop) = qop {
            let _ = write!(header, ", qop={qop}, nc={NC}, cnonce=\"{cnonce}\"");
        }
        if let Some(opaque) = &self.opaque {
            let _ = write!(header, ", opaque={}", quoted(opaque));
        }
        if self.userhash {
            header.push_str(", userhash=true");
        }
        header
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The challenges in one `WWW-Authenticate` value: each scheme with its
/// parameters, such as `Basic realm="a", Digest realm="b", nonce="c"`.
fn challenges(value: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let mut rest = value.trim_start();
    while !rest.is_empty() {
        let token_end = rest
            .find(|c: char| c == '=' || c == ',' || c.is_whitespace())
            .unwrap_or(rest.len());
        let token = &rest[..token_end];
        let after = rest[token_end..].trim_start();
        if let Some(value_part) = after.strip_prefix('=') {
            // A parameter of the current challenge.
            let value_part = value_part.trim_start();
            let (param, remaining) = if let Some(quoted) = value_part.strip_prefix('"') {
                let mut text = String::new();
                let mut chars = quoted.char_indices();
                let mut end = quoted.len();
                while let Some((i, c)) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some((_, escaped)) = chars.next() {
                                text.push(escaped);
                            }
                        }
                        '"' => {
                            end = i + 1;
                            break;
                        }
                        _ => text.push(c),
                    }
                }
                (text, &quoted[end..])
            } else {
                let end = value_part.find(',').unwrap_or(value_part.len());
                (value_part[..end].trim().to_owned(), &value_part[end..])
            };
            if let Some((_, params)) = out.last_mut() {
                params.push((token.to_owned(), param));
            }
            rest = remaining.trim_start().trim_start_matches(',').trim_start();
        } else {
            // A new scheme (a token followed by space, a comma or the end).
            if !token.is_empty() {
                out.push((token.to_owned(), Vec::new()));
            }
            rest = after.trim_start_matches(',').trim_start();
            if token.is_empty() && rest.len() == after.len() {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // The examples of RFC 7616, section 3.9.1.
    const RFC7616: &str = r#"Digest
       realm="http-auth@example.org",
       qop="auth, auth-int",
       algorithm=SHA-256,
       nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v",
       opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#;
    const CNONCE_7616: &str = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";

    fn answer(challenge: &Challenge, cnonce: &str, password: &str) -> String {
        challenge.answer_with("Mufasa", password, "GET", "/dir/index.html", b"", cnonce)
    }

    fn response_of(header: &str) -> &str {
        let at = header.find("response=\"").unwrap() + 10;
        &header[at..at + header[at..].find('"').unwrap()]
    }

    #[test]
    fn rfc_7616_sha_256() {
        let c = Challenge::pick([RFC7616]).unwrap();
        assert_eq!(c.algorithm, Algorithm::Sha256);
        assert_eq!(c.qop, Some(Qop::Auth));
        let header = answer(&c, CNONCE_7616, "Circle of Life");
        assert_eq!(
            response_of(&header),
            "753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1"
        );
        assert_eq!(
            header,
            "Digest username=\"Mufasa\", realm=\"http-auth@example.org\", \
             nonce=\"7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v\", uri=\"/dir/index.html\", \
             algorithm=SHA-256, \
             response=\"753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1\", \
             qop=auth, nc=00000001, cnonce=\"f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ\", \
             opaque=\"FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS\""
        );
    }

    #[test]
    fn rfc_7616_md5() {
        let md5 = RFC7616.replace("algorithm=SHA-256", "algorithm=MD5");
        let c = Challenge::pick([md5.as_str()]).unwrap();
        let header = answer(&c, CNONCE_7616, "Circle of Life");
        assert_eq!(response_of(&header), "8ca523f5e9506fed4657c9700eebdbec");
    }

    #[test]
    fn rfc_2617_example() {
        let c = Challenge::pick([r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#]).unwrap();
        let header = answer(&c, "0a4f113b", "Circle Of Life");
        assert_eq!(response_of(&header), "6629fae49393a05397450978507c4ef1");
    }

    #[test]
    fn the_strongest_challenge_is_answered() {
        let headers = [
            r#"Basic realm="x", Digest realm="r", nonce="n", algorithm=MD5"#,
            r#"Digest realm="r", nonce="n", algorithm=SHA-256, qop="auth""#,
        ];
        assert_eq!(
            Challenge::pick(headers).unwrap().algorithm,
            Algorithm::Sha256
        );
        assert_eq!(Challenge::pick([r#"Basic realm="x""#]), None);
        // Unknown algorithms and protections aren't answered.
        assert_eq!(
            Challenge::pick([r#"Digest realm="r", nonce="n", algorithm=SHA-1"#]),
            None
        );
        assert_eq!(
            Challenge::pick([r#"Digest realm="r", nonce="n", qop="x-new""#]),
            None
        );
    }

    #[test]
    fn old_servers_without_qop() {
        let c = Challenge::pick([r#"Digest realm="r", nonce="n""#]).unwrap();
        assert_eq!(c.qop, None);
        let header = c.answer_with("u", "p", "GET", "/", b"", "c");
        let ha1 = Algorithm::Md5.hash("u:r:p");
        let ha2 = Algorithm::Md5.hash("GET:/");
        assert_eq!(
            response_of(&header),
            Algorithm::Md5.hash(&format!("{ha1}:n:{ha2}"))
        );
        assert!(!header.contains("qop="));
    }

    #[test]
    fn sessions_body_protection_and_hashed_user_names() {
        let c = Challenge::pick([
            r#"Digest realm="r", nonce="n", algorithm=SHA-256-sess, qop="auth-int", userhash=true"#,
        ])
        .unwrap();
        let header = c.answer_with("u", "p", "POST", "/a?b=1", b"body", "c");
        let h = |t: &str| Algorithm::Sha256.hash(t);
        let ha1 = h(&format!("{}:n:c", h("u:r:p")));
        let ha2 = h(&format!("POST:/a?b=1:{}", h("body")));
        assert_eq!(
            response_of(&header),
            h(&format!("{ha1}:n:00000001:c:auth-int:{ha2}"))
        );
        assert!(header.starts_with(&format!("Digest username=\"{}\"", h("u:r"))));
        assert!(header.contains("algorithm=SHA-256-sess"));
        assert!(header.ends_with(", userhash=true"));
    }

    #[test]
    fn quoted_values_keep_commas_and_escapes() {
        let c = Challenge::pick([r#"Digest realm="a, \"b\"", nonce=abc"#]).unwrap();
        assert_eq!(c.realm, "a, \"b\"");
        assert_eq!(c.nonce, "abc");
        let header = c.answer_with("u", "p", "GET", "/", b"", "c");
        assert!(header.contains(r#"realm="a, \"b\"""#), "{header}");
    }
}
