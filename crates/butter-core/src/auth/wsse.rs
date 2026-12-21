//! WSSE `UsernameToken` auth, sent as an `X-WSSE` header.
//!
//! The digest is in the form existing `.bru` collections are used with: a
//! hex nonce, and the SHA-1 of nonce, time and password written as hex and
//! then base64 encoded.

use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use sha1::{Digest as _, Sha1};

use super::{Utc, hex, random_hex};

/// The `X-WSSE` header value for `username` and `password`, made now.
pub fn header(username: &str, password: &str) -> String {
    header_with(
        username,
        password,
        &random_hex(16),
        &Utc::of(SystemTime::now()).iso_millis(),
    )
}

/// The header value for a given nonce and creation time.
pub fn header_with(username: &str, password: &str, nonce: &str, created: &str) -> String {
    let digest = hex(&Sha1::digest(format!("{nonce}{created}{password}")));
    let digest = BASE64.encode(digest);
    format!(
        "UsernameToken Username=\"{}\", PasswordDigest=\"{digest}\", Nonce=\"{nonce}\", Created=\"{created}\"",
        username.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_digest_is_base64_of_the_hex_sha1() {
        let header = header_with(
            "ada",
            "secret",
            "0123456789abcdef0123456789abcdef",
            "2026-12-21T10:00:00.000Z",
        );
        // sha1("0123…cdef2026-12-21T10:00:00.000Zsecret") is
        // f7b7e85fe119c4bc7badf76a2054fc833c2b5d4e, then base64 of that text.
        assert_eq!(
            header,
            "UsernameToken Username=\"ada\", \
             PasswordDigest=\"ZjdiN2U4NWZlMTE5YzRiYzdiYWRmNzZhMjA1NGZjODMzYzJiNWQ0ZQ==\", \
             Nonce=\"0123456789abcdef0123456789abcdef\", Created=\"2026-12-21T10:00:00.000Z\""
        );
    }

    #[test]
    fn each_header_is_new() {
        let a = header("ada", "secret");
        let b = header("ada", "secret");
        assert_ne!(a, b);
        assert!(a.starts_with("UsernameToken Username=\"ada\", PasswordDigest=\""));
    }
}
