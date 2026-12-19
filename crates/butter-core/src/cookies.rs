//! Reading the cookies a response sets, from its `Set-Cookie` headers.
//!
//! Attributes are kept as the server wrote them: this is for showing what
//! was set, not for deciding where cookies are sent.

use crate::http::Exchange;

/// One cookie set by a response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetCookie {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub path: Option<String>,
    /// The date as written, such as `Wed, 21 Oct 2026 07:28:00 GMT`.
    pub expires: Option<String>,
    /// Seconds, as written.
    pub max_age: Option<String>,
    pub secure: bool,
    pub http_only: bool,
    /// `Strict`, `Lax` or `None`, as written.
    pub same_site: Option<String>,
}

/// Parses one `Set-Cookie` header value. `None` when it has no name.
///
/// ```
/// use butter_core::cookies::parse_set_cookie;
/// let c = parse_set_cookie("sid=abc; Path=/; HttpOnly; SameSite=Lax").unwrap();
/// assert_eq!((c.name.as_str(), c.value.as_str()), ("sid", "abc"));
/// assert!(c.http_only && !c.secure);
/// ```
pub fn parse_set_cookie(header: &str) -> Option<SetCookie> {
    let mut parts = header.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut cookie = SetCookie {
        name: name.to_owned(),
        value: unquote(value.trim()).to_owned(),
        ..SetCookie::default()
    };
    for part in parts {
        let (key, value) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim().to_owned())),
            None => (part.trim(), None),
        };
        match key.to_ascii_lowercase().as_str() {
            "domain" => cookie.domain = value,
            "path" => cookie.path = value,
            "expires" => cookie.expires = value,
            "max-age" => cookie.max_age = value,
            "samesite" => cookie.same_site = value,
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            _ => {}
        }
    }
    Some(cookie)
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// Every cookie set along the way, redirects included, in order.
pub fn set_by(exchange: &Exchange) -> Vec<SetCookie> {
    exchange
        .hops
        .iter()
        .flat_map(|hop| &hop.response.headers)
        .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|(_, value)| parse_set_cookie(value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_attribute() {
        let c = parse_set_cookie(
            r#"theme="dark mode"; Domain=.example.com; path=/app; Expires=Wed, 21 Oct 2026 07:28:00 GMT; Max-Age=3600; Secure; HTTPONLY; SameSite=Strict; Partitioned"#,
        )
        .unwrap();
        assert_eq!(
            c,
            SetCookie {
                name: "theme".into(),
                value: "dark mode".into(),
                domain: Some(".example.com".into()),
                path: Some("/app".into()),
                expires: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
                max_age: Some("3600".into()),
                secure: true,
                http_only: true,
                same_site: Some("Strict".into()),
            }
        );
    }

    #[test]
    fn values_may_hold_equals_signs_and_be_empty() {
        let c = parse_set_cookie("token=a=b==").unwrap();
        assert_eq!(c.value, "a=b==");
        assert_eq!(parse_set_cookie("gone=; Max-Age=0").unwrap().value, "");
        assert!(parse_set_cookie("=x").is_none());
        assert!(parse_set_cookie("no-equals-sign").is_none());
    }
}
