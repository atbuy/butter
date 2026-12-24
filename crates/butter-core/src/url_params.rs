//! Keeping a request's URL and its parameter lists in step, as an editor
//! does while either is typed in.
//!
//! The URL is what is sent. Its query string is the enabled query
//! parameters, written as typed (not decoded, so `{{token}}` and `%20` stay as
//! they are); disabled parameters live only in the list. Path parameters are
//! named by `:name` segments of the URL's path, and the list holds their
//! values.

use crate::model::KeyValue;

/// The query parameters written in `url`, in order, as typed.
pub fn query_pairs(url: &str) -> Vec<(String, String)> {
    let Some((_, rest)) = url.split_once('?') else {
        return Vec::new();
    };
    let query = rest.split_once('#').map_or(rest, |(q, _)| q);
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((name, value)) => (name.to_owned(), value.to_owned()),
            None => (part.to_owned(), String::new()),
        })
        .collect()
}

/// The query list after the URL was edited: the URL's parameters, in its
/// order, take the places of the enabled ones. Disabled parameters keep
/// their places, since the URL doesn't hold them.
pub fn query_from_url(existing: &[KeyValue], url: &str) -> Vec<KeyValue> {
    let mut from_url = query_pairs(url).into_iter();
    let mut out = Vec::with_capacity(existing.len());
    for pair in existing {
        if !pair.enabled {
            out.push(pair.clone());
        } else if let Some((name, value)) = from_url.next() {
            out.push(KeyValue::new(name, value));
        }
    }
    out.extend(from_url.map(|(name, value)| KeyValue::new(name, value)));
    let on = existing.iter().filter(|p| p.enabled);
    KeyValue::keep_about(on, out.iter_mut().filter(|p| p.enabled));
    out
}

/// The query list to show for a request as its file has it. A file may write
/// parameters only in the URL; those are listed too, since the URL is what is
/// sent and is rewritten from the list. Enabled parameters missing from the
/// URL keep their places, so none the file lists is lost.
pub fn query_as_sent(listed: &[KeyValue], url: &str) -> Vec<KeyValue> {
    let mut in_url: Vec<String> = query_pairs(url).into_iter().map(|(name, _)| name).collect();
    // Only what the URL holds takes part in the merge; the rest stays put,
    // passed off as disabled.
    let missing: Vec<bool> = listed
        .iter()
        .map(|pair| {
            if !pair.enabled {
                return false;
            }
            match in_url.iter().position(|name| *name == pair.name) {
                Some(ix) => {
                    in_url.remove(ix);
                    false
                }
                None => true,
            }
        })
        .collect();
    let held: Vec<KeyValue> = listed
        .iter()
        .zip(&missing)
        .map(|(pair, missing)| KeyValue {
            enabled: pair.enabled && !missing,
            ..pair.clone()
        })
        .collect();
    let mut out = query_from_url(&held, url);
    let kept = listed
        .iter()
        .zip(&missing)
        .filter(|(pair, missing)| !pair.enabled || **missing)
        .map(|(pair, _)| pair.enabled);
    for (pair, enabled) in out.iter_mut().filter(|p| !p.enabled).zip(kept) {
        pair.enabled = enabled;
    }
    out
}

/// `url` with its query string rewritten from the enabled parameters. The
/// rest of the URL, the fragment included, is kept. Parameters with neither
/// a name nor a value are left out.
pub fn url_with_query(url: &str, params: &[KeyValue]) -> String {
    let (before, fragment) = match url.find('#') {
        Some(i) => url.split_at(i),
        None => (url, ""),
    };
    let base = before.split_once('?').map_or(before, |(b, _)| b);
    let query: Vec<String> = params
        .iter()
        .filter(|p| p.enabled && !(p.name.is_empty() && p.value.is_empty()))
        .map(|p| {
            if p.value.is_empty() && !url_has_bare(before, &p.name) {
                format!("{}=", p.name)
            } else if p.value.is_empty() {
                p.name.clone()
            } else {
                format!("{}={}", p.name, p.value)
            }
        })
        .collect();
    if query.is_empty() {
        format!("{base}{fragment}")
    } else {
        format!("{base}?{}{fragment}", query.join("&"))
    }
}

/// Whether the URL already writes `name` without an `=`, as in `?debug`,
/// so that spelling is kept.
fn url_has_bare(url: &str, name: &str) -> bool {
    url.split_once('?')
        .is_some_and(|(_, q)| q.split('&').any(|part| part == name))
}

/// The names of the `:name` segments in the URL's path, in order, each once.
pub fn path_param_names(url: &str) -> Vec<String> {
    let before = url.find(['?', '#']).map_or(url, |i| &url[..i]);
    // Skip the scheme and host, which may hold a `:port`.
    let path = match before.find("://") {
        Some(i) => before[i + 3..]
            .find('/')
            .map_or("", |j| &before[i + 3 + j..]),
        None => before,
    };
    let mut names: Vec<String> = Vec::new();
    for name in path.split('/').filter_map(|s| s.strip_prefix(':')) {
        if !name.is_empty() && !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// The path parameter list after the URL was edited: one entry per `:name`
/// segment, keeping the values already given.
pub fn path_params_from_url(existing: &[KeyValue], url: &str) -> Vec<KeyValue> {
    path_param_names(url)
        .into_iter()
        .map(|name| {
            let kept = existing.iter().find(|p| p.name == name);
            KeyValue {
                value: kept.map_or_default(|p| p.value.clone()),
                enabled: kept.is_none_or(|p| p.enabled),
                about: kept.map_or_default(|p| p.about.clone()),
                name,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(name: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            enabled,
            ..KeyValue::new(name, value)
        }
    }

    #[test]
    fn query_pairs_are_kept_as_typed() {
        assert_eq!(
            query_pairs("{{baseUrl}}/x?a=1&b=&c&d=%20{{v}}&e=f=g#top"),
            [
                ("a".into(), "1".into()),
                ("b".into(), String::new()),
                ("c".into(), String::new()),
                ("d".into(), "%20{{v}}".into()),
                ("e".into(), "f=g".into()),
            ]
        );
        assert_eq!(query_pairs("https://x.test/a"), Vec::new());
        assert_eq!(query_pairs("https://x.test/a?"), Vec::new());
    }

    #[test]
    fn editing_the_url_keeps_disabled_params_in_place() {
        let existing = [
            kv("a", "1", true),
            kv("off", "x", false),
            kv("b", "2", true),
        ];
        assert_eq!(
            query_from_url(&existing, "/x?a=9&b=2&c=3"),
            [
                kv("a", "9", true),
                kv("off", "x", false),
                kv("b", "2", true),
                kv("c", "3", true)
            ]
        );
        assert_eq!(
            query_from_url(&existing, "/x?a=1"),
            [kv("a", "1", true), kv("off", "x", false)]
        );
        assert_eq!(query_from_url(&existing, "/x"), [kv("off", "x", false)]);
    }

    #[test]
    fn params_written_only_in_the_url_are_listed() {
        assert_eq!(
            query_as_sent(&[], "/x?a=1&debug"),
            [kv("a", "1", true), kv("debug", "", true)]
        );
        // In the URL's order, with its values; disabled ones stay in place.
        let listed = [kv("off", "x", false), kv("b", "old", true)];
        assert_eq!(
            query_as_sent(&listed, "/x?a=1&b=2"),
            [
                kv("off", "x", false),
                kv("a", "1", true),
                kv("b", "2", true)
            ]
        );
    }

    #[test]
    fn listed_params_missing_from_the_url_are_kept() {
        let listed = [
            kv("only", "listed", true),
            kv("off", "x", false),
            kv("a", "1", true),
            kv("a", "2", true),
        ];
        assert_eq!(query_as_sent(&listed, "/x"), listed);
        assert_eq!(query_as_sent(&listed, "/x?a=1"), listed);
        let shown = query_as_sent(&listed, "/x?a=1&b=2");
        assert_eq!(shown[..4], listed);
        assert_eq!(shown[4], kv("b", "2", true));
        // Reading the result again changes nothing.
        assert_eq!(query_as_sent(&shown, "/x?a=1&b=2"), shown);
    }

    #[test]
    fn editing_the_params_rewrites_only_the_query() {
        let params = [
            kv("a", "1", true),
            kv("off", "x", false),
            kv("q", "{{term}}", true),
        ];
        assert_eq!(
            url_with_query("{{baseUrl}}/s?old=1#results", &params),
            "{{baseUrl}}/s?a=1&q={{term}}#results"
        );
        assert_eq!(url_with_query("/s?a=1", &[]), "/s");
        assert_eq!(
            url_with_query("/s?debug", &[kv("debug", "", true)]),
            "/s?debug"
        );
        assert_eq!(url_with_query("/s", &[kv("debug", "", true)]), "/s?debug=");
        assert_eq!(url_with_query("/s", &[kv("", "", true)]), "/s");
    }

    #[test]
    fn round_trips_through_both_directions() {
        for url in [
            "/a?x=1&y=2",
            "/a?x=&y",
            "https://h.test:8080/a?q={{q}}#f",
            "/a",
        ] {
            let params = query_from_url(&[], url);
            assert_eq!(url_with_query(url, &params), url);
        }
    }

    #[test]
    fn path_params_come_from_the_path_only() {
        assert_eq!(
            path_param_names("{{baseUrl}}/users/:id/posts/:postId?sort=:no#:nope"),
            ["id", "postId"]
        );
        assert_eq!(
            path_param_names("http://localhost:3000/users/:id/:id"),
            ["id"]
        );
        assert_eq!(
            path_param_names("http://localhost:3000"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn path_param_values_survive_url_edits() {
        let existing = [
            kv("id", "42", true),
            kv("gone", "x", true),
            kv("off", "1", false),
        ];
        assert_eq!(
            path_params_from_url(&existing, "/u/:off/:id/:new"),
            [
                kv("off", "1", false),
                kv("id", "42", true),
                kv("new", "", true)
            ]
        );
    }
}
