//! Fetching the API description of a collection from its address.

use std::path::Path;
use std::time::SystemTime;

use butter_core::collection::Collection;
use butter_core::http::Client;
use butter_core::local::LocalSettings;
use butter_core::secrets;
use butter_core::specification::address::{self, Address};
use butter_core::specification::{Link, Specification, link, links};
use butter_core::vars::{Resolved, Variables};

use crate::confirm;
use crate::run::with_local_settings;

/// Whether a source is an address to fetch rather than a file.
pub fn is_url(source: &Path) -> Option<&str> {
    source.to_str().filter(|text| text.contains("://"))
}

/// Gets the API description at `url`, with the certificates and the proxy
/// that the collection in `root` uses.
pub fn description(root: Option<&Path>, url: &Resolved) -> Result<String, String> {
    let client = if let Some(root) = root {
        with_local_settings(root, Client::new(), None)
    } else {
        let mut client = Client::new();
        if let Ok(rules) = butter_core::local::system_proxies() {
            client.use_proxies(rules);
        }
        client
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("can't start fetching: {err}"))?
        .block_on(address::fetch(&client, url))
}

/// An address given as it is, without variables to fill in.
pub fn plain(url: &str) -> Resolved {
    let mut resolved = Variables::new().resolve("");
    url.trim().clone_into(&mut resolved.text);
    resolved
}

/// What was fetched for one address.
pub struct Fetched {
    pub environment: Option<String>,
    /// The address, without secrets.
    pub url: String,
    pub changed: bool,
    /// Whether it is the one the requests follow.
    pub followed: bool,
}

/// Fetches the descriptions of `start`, a folder of the collection, or
/// empty: those of `environment`, or those the requests follow.
pub fn all(
    collection: &Collection,
    start: &Path,
    environment: Option<&str>,
    yes: bool,
) -> Result<Vec<Fetched>, String> {
    let known: Vec<&str> = collection
        .environments
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    let environment = environment
        .map(|name| {
            let found = collection.environment(name);
            found.map(|e| e.name.as_str()).ok_or_else(|| {
                format!(
                    "there is no environment `{name}`; there are: {}",
                    known.join(", ")
                )
            })
        })
        .transpose()?;
    let addresses: Vec<Address> = links(collection)
        .into_iter()
        .filter(|(dir, _)| dir.starts_with(start))
        .filter_map(|(_, link)| match link {
            Link::Address(address) => Some(address),
            Link::File(_) => None,
        })
        .collect();
    if addresses.is_empty() {
        return Err("no specification here comes from an address, so there is nothing to fetch: import it from one, or write one in the `specification` line".to_owned());
    }
    let store = secrets::open(&collection.root);
    // All of them before anything is written.
    let mut texts = Vec::new();
    for address in addresses {
        let used = environment
            .map(str::to_owned)
            .or_else(|| address.follows.clone());
        if address.per_environment() && used.is_none() {
            return Err(format!(
                "{} is different for each environment: say which one with --env ({})",
                address.text,
                known.join(", ")
            ));
        }
        let url = address.resolve(collection, used.as_deref(), store.as_ref())?;
        if let Some(name) = &used {
            confirm::before_fetching(&collection.root, name, &url, yes)?;
        }
        let text = description(Some(&collection.root), &url)?;
        texts.push((address, used, url, text));
    }
    texts
        .into_iter()
        .map(|(mut address, used, url, text)| {
            let saved = address.save(collection, used.as_deref(), &text)?;
            let used = used.filter(|_| address.per_environment());
            Ok(Fetched {
                followed: used == address.follows,
                environment: used,
                url: url.masked(confirm::MASK),
                changed: saved.changed,
            })
        })
        .collect()
}

/// How the description of `dir` is called: the address it comes from, or
/// `file`.
pub fn named(collection: &Collection, dir: &Path, file: &Path) -> String {
    match link(collection, dir) {
        Some(Link::Address(address)) => address.text,
        _ => file.display().to_string(),
    }
}

/// Which copies responses are compared with, when they come from an
/// address, after what was `done`: `Compared with Staging's specification, version 2.4, fetched 3
/// hours ago`.
pub fn compared_with(
    done: &str,
    collection: &Collection,
    environment: Option<&str>,
) -> Vec<String> {
    let local = LocalSettings::load(&collection.root).unwrap_or_default();
    links(collection)
        .into_iter()
        .filter_map(|(dir, link)| {
            let Link::Address(address) = link else {
                return None;
            };
            let specification = Specification::read(&address.file(environment)).ok()?;
            let used = address.used(environment);
            let whose = used.map_or_else(|| "the".to_owned(), |name| format!("{name}'s"));
            let of = if dir.as_os_str().is_empty() {
                String::new()
            } else {
                format!(" of {}/", crate::spec::slashes(&dir))
            };
            let version = specification
                .version()
                .map_or_else(String::new, |v| format!(", version {v}"));
            let fetched = address
                .fetched(&local, used)
                .and_then(|at| SystemTime::now().duration_since(at).ok())
                .map_or_else(String::new, |since| {
                    format!(", fetched {}", ago(since.as_secs()))
                });
            Some(format!(
                "{done} with {whose} specification{of}{version}{fetched}"
            ))
        })
        .collect()
}

fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => return "just now".to_owned(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{s} ago")
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn times_are_rounded_down() {
        for (seconds, shown) in [
            (59, "just now"),
            (60, "1 minute ago"),
            (7199, "1 hour ago"),
            (200_000, "2 days ago"),
        ] {
            assert_eq!(ago(seconds), shown);
        }
    }
}
