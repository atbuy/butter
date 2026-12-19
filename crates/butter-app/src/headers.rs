//! Request header names and common values, for suggestions in the headers
//! table. Built in, so they work offline.

/// Request header names, in the spelling used when suggesting them.
pub const NAMES: &[&str] = &[
    "Accept",
    "Accept-Charset",
    "Accept-Encoding",
    "Accept-Language",
    "Access-Control-Request-Headers",
    "Access-Control-Request-Method",
    "Authorization",
    "Cache-Control",
    "Connection",
    "Content-Disposition",
    "Content-Encoding",
    "Content-Language",
    "Content-Length",
    "Content-MD5",
    "Content-Type",
    "Cookie",
    "DNT",
    "Date",
    "Expect",
    "Forwarded",
    "From",
    "Host",
    "If-Match",
    "If-Modified-Since",
    "If-None-Match",
    "If-Range",
    "If-Unmodified-Since",
    "Keep-Alive",
    "Max-Forwards",
    "Origin",
    "Pragma",
    "Prefer",
    "Priority",
    "Proxy-Authorization",
    "Range",
    "Referer",
    "Sec-Fetch-Dest",
    "Sec-Fetch-Mode",
    "Sec-Fetch-Site",
    "TE",
    "Trailer",
    "Transfer-Encoding",
    "Upgrade",
    "User-Agent",
    "Via",
    "X-Api-Key",
    "X-Correlation-ID",
    "X-CSRF-Token",
    "X-Forwarded-For",
    "X-Forwarded-Host",
    "X-Forwarded-Proto",
    "X-HTTP-Method-Override",
    "X-Request-ID",
    "X-Requested-With",
];

const MEDIA_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/x-www-form-urlencoded",
    "multipart/form-data",
    "text/plain",
    "text/html",
    "text/csv",
    "text/xml",
    "application/octet-stream",
    "application/pdf",
    "application/graphql",
    "application/ld+json",
    "application/merge-patch+json",
    "application/json-patch+json",
    "application/problem+json",
    "application/x-ndjson",
    "application/vnd.api+json",
    "image/png",
    "image/jpeg",
    "image/svg+xml",
];

/// Common values for the header `name`, case ignored. Empty for headers
/// whose values are particular to each request.
pub fn values(name: &str) -> &'static [&'static str] {
    match name.trim().to_ascii_lowercase().as_str() {
        "accept" => &[
            "application/json",
            "*/*",
            "application/xml",
            "text/html",
            "text/plain",
            "text/event-stream",
            "application/problem+json",
            "application/vnd.api+json",
        ],
        "content-type" => MEDIA_TYPES,
        "accept-encoding" => &[
            "gzip, deflate, br",
            "gzip",
            "deflate",
            "br",
            "zstd",
            "identity",
        ],
        "content-encoding" => &["gzip", "deflate", "br", "zstd"],
        "accept-charset" => &["utf-8"],
        "accept-language" => &["en-US,en;q=0.9", "en", "*"],
        "authorization" | "proxy-authorization" => &["Bearer {{token}}", "Basic "],
        "cache-control" => &[
            "no-cache",
            "no-store",
            "max-age=0",
            "no-cache, no-store, must-revalidate",
            "only-if-cached",
        ],
        "pragma" => &["no-cache"],
        "connection" => &["keep-alive", "close", "upgrade"],
        "upgrade" => &["websocket", "h2c"],
        "expect" => &["100-continue"],
        "dnt" => &["1", "0"],
        "te" => &["trailers", "gzip", "deflate"],
        "transfer-encoding" => &["chunked", "gzip", "deflate"],
        "x-requested-with" => &["XMLHttpRequest"],
        "prefer" => &["return=representation", "return=minimal", "respond-async"],
        "priority" => &["u=0", "u=1", "u=3, i"],
        "sec-fetch-dest" => &["empty", "document", "image", "script"],
        "sec-fetch-mode" => &["cors", "navigate", "no-cors", "same-origin"],
        "sec-fetch-site" => &["same-origin", "same-site", "cross-site", "none"],
        "x-forwarded-proto" => &["https", "http"],
        "x-http-method-override" => &["PUT", "PATCH", "DELETE"],
        "access-control-request-method" => &["GET", "POST", "PUT", "PATCH", "DELETE"],
        "content-disposition" => &["attachment", "inline", "form-data; name=\"file\""],
        _ => &[],
    }
}

/// The entries of `list` that `typed` could become: those starting with it
/// first, then those containing it, case ignored. Nothing when `typed` is
/// already one of them.
pub fn matching<'a>(list: &[&'a str], typed: &str) -> Vec<&'a str> {
    let typed = typed.trim().to_ascii_lowercase();
    if list.iter().any(|entry| entry.to_ascii_lowercase() == typed) {
        return Vec::new();
    }
    let starts = list
        .iter()
        .filter(|e| e.to_ascii_lowercase().starts_with(&typed));
    let contains = list.iter().filter(|e| {
        let lower = e.to_ascii_lowercase();
        !lower.starts_with(&typed) && lower.contains(&typed)
    });
    starts.chain(contains).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_by_start_then_anywhere() {
        let found = matching(NAMES, "con");
        assert_eq!(found[0], "Connection");
        assert!(found.contains(&"Content-Type"));
        // Names containing the text come after those starting with it.
        let pos = |n| found.iter().position(|f| *f == n).unwrap();
        assert!(pos("Content-Type") < pos("Access-Control-Request-Headers"));
    }

    #[test]
    fn a_complete_entry_suggests_nothing() {
        assert_eq!(matching(NAMES, "content-type"), Vec::<&str>::new());
        assert_eq!(
            matching(values("Content-Type"), "json")[0],
            "application/json"
        );
    }

    #[test]
    fn names_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for name in NAMES {
            assert!(seen.insert(name.to_ascii_lowercase()), "{name}");
        }
    }
}
