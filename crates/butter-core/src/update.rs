//! Replacing Butter with its latest release.
//!
//! A release is a few files on GitHub: the archives, `SHA256SUMS` with their
//! hashes, and `SHA256SUMS.sig`, its signature by a key that isn't kept
//! there. Nothing is unpacked before both fit, and nothing is replaced
//! before the new version has been seen to run.

mod install;
mod signature;
mod version;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use crate::http::{Client, HttpRequest, Options, Response, Transfer};
pub use install::{Installation, Kind};
pub use signature::ReleaseKey;
pub use version::Version;

/// The keys of Butter's own releases.
const KEYS: &str = include_str!("../../../dist/allowed_signers");
const RELEASES: &str = "https://github.com/atbuy/butter/releases";

/// More than any file of a release takes.
const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;
const MAX_TEXT: u64 = 1024 * 1024;
/// How long nothing may arrive before a download is given up.
const STALLED: Duration = Duration::from_secs(30);

/// Why Butter wasn't updated. The installed version is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The releases can't be reached.
    NoResponse(String),
    /// This copy of Butter can't be updated by itself.
    NotHere(String),
    /// The new version can't be trusted, or can't be installed.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::NoResponse(why) | Self::NotHere(why) | Self::Failed(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for Error {}

/// A release, by its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Such as `0.3.0`.
    pub name: String,
    pub version: Version,
}

impl Release {
    /// `None` when `name` isn't a version.
    pub fn named(name: &str) -> Option<Self> {
        Version::parse(name).map(|version| Self {
            name: name.to_owned(),
            version,
        })
    }
}

/// An archive that was checked, ready to install.
#[derive(Debug, Clone)]
pub struct Package {
    release: Release,
    kind: Kind,
    archive: Vec<u8>,
}

/// Where releases come from, and whose signature they need.
#[derive(Debug, Clone)]
pub struct Updater {
    client: Client,
    releases: String,
    keys: Vec<ReleaseKey>,
    current: String,
    /// The program that runs, when it isn't this one.
    program: Option<PathBuf>,
}

impl Updater {
    /// Releases of another place, signed with one of `keys`, for a copy of
    /// Butter at `program` that is version `current`. For tests.
    pub fn from_source(releases: &str, keys: &str, current: &str, program: PathBuf) -> Self {
        Self {
            client: Client::without_system_roots(),
            releases: releases.to_owned(),
            keys: ReleaseKey::read_all(keys),
            current: current.to_owned(),
            program: Some(program),
        }
    }

    /// Butter's own releases, reached through the system's proxies.
    ///
    /// # Errors
    ///
    /// Says which proxy setting isn't usable.
    pub fn new() -> Result<Self, Error> {
        let mut client = Client::new();
        let proxies = crate::local::system_proxies()
            .map_err(|why| Error::NotHere(format!("the system's proxy setting {why}")))?;
        client.use_proxies(proxies);
        Ok(Self {
            client,
            releases: for_tests("BUTTER_TEST_RELEASES").unwrap_or_else(|| RELEASES.to_owned()),
            keys: ReleaseKey::read_all(for_tests("BUTTER_TEST_KEYS").as_deref().unwrap_or(KEYS)),
            current: for_tests("BUTTER_TEST_VERSION").unwrap_or_else(|| crate::VERSION.to_owned()),
            program: None,
        })
    }

    /// The version that runs, as it was built.
    pub fn current(&self) -> &str {
        &self.current
    }

    /// The version that runs, unless it was built without one.
    pub fn current_version(&self) -> Option<Version> {
        Version::parse(&self.current)
    }

    /// The page that says what is new in a release.
    pub fn page(&self, release: &Release) -> String {
        format!("{}/tag/v{}", self.releases, release.name)
    }

    /// The latest release, pre-releases left out.
    ///
    /// # Errors
    ///
    /// When there is no answer, or none that names a release.
    pub async fn latest(&self) -> Result<Release, Error> {
        let options = Options {
            follow_redirects: false,
            timeout: Some(STALLED),
            raw_limit: 0,
            ..Options::default()
        };
        // The address of the latest release leads to its page. A project that
        // moved has one more step before it.
        let mut url = format!("{}/latest", self.releases);
        for _ in 0..5 {
            let exchange = self
                .client
                .send(&HttpRequest::new("GET", &url), &options)
                .await
                .map_err(|err| Error::NoResponse(err.message))?;
            let response = exchange.response();
            let Some(to) = response
                .header("location")
                .filter(|_| response.is_redirect())
                .and_then(|to| url::Url::parse(&url).ok()?.join(to).ok())
            else {
                return Err(unexpected(&url, response));
            };
            if let Some((_, tag)) = to.path().rsplit_once("/releases/tag/") {
                return tag
                    .strip_prefix('v')
                    .and_then(Release::named)
                    .ok_or_else(|| {
                        Error::NoResponse(format!("the latest release, `{tag}`, isn't a version"))
                    });
            }
            if !to.path().ends_with("/releases/latest") {
                break;
            }
            url = to.into();
        }
        Err(Error::NoResponse("there is no release yet".to_owned()))
    }

    /// The copy of Butter that runs, when it can be updated.
    ///
    /// # Errors
    ///
    /// Says why it can't be, and what to do in its place.
    pub fn installation(&self) -> Result<Installation, Error> {
        if self.keys.is_empty() {
            return Err(Error::NotHere(
                "this build of Butter has no key to check releases with".to_owned(),
            ));
        }
        match &self.program {
            Some(program) => Installation::of(program),
            None => Installation::current(),
        }
    }

    /// Downloads and checks what `kind` of installation needs. `progress` is
    /// called now and then with the bytes received and, when known, how many
    /// there are.
    ///
    /// # Errors
    ///
    /// When a file can't be had, or its hash or signature doesn't fit.
    pub async fn download(
        &self,
        release: &Release,
        kind: Kind,
        progress: impl Fn(u64, Option<u64>),
    ) -> Result<Package, Error> {
        let name = &release.name;
        let refused =
            |why: &str| Error::Failed(format!("Butter {name} wasn't installed, because {why}"));

        let sums = self
            .file(release, "SHA256SUMS", MAX_TEXT, &|_, _| {})
            .await?
            .ok_or_else(|| refused("it has no SHA256SUMS file"))?;
        let signature = self
            .file(release, "SHA256SUMS.sig", MAX_TEXT, &|_, _| {})
            .await?
            .ok_or_else(|| refused("it isn't signed"))?;
        let signature = String::from_utf8_lossy(&signature);
        // The signature is for one version, so that an old release can't be
        // served as a new one.
        signature::verify(&self.keys, &format!("butter-v{name}"), &sums, &signature)
            .map_err(refused)?;

        let file = kind.archive();
        let expected = hash_of(&String::from_utf8_lossy(&sums), file)
            .ok_or_else(|| refused(&format!("SHA256SUMS doesn't list {file}")))?;
        let archive = self
            .file(release, file, MAX_ARCHIVE, &progress)
            .await?
            .ok_or_else(|| refused(&format!("it has no {file}")))?;
        if Sha256::digest(&archive).as_slice() != expected {
            return Err(refused(&format!("{file} doesn't have the signed hash")));
        }
        Ok(Package {
            release: release.clone(),
            kind,
            archive,
        })
    }

    /// A file of a release, or `None` when it has no such file.
    async fn file(
        &self,
        release: &Release,
        name: &str,
        limit: u64,
        progress: &impl Fn(u64, Option<u64>),
    ) -> Result<Option<Vec<u8>>, Error> {
        let url = format!("{}/download/v{}/{name}", self.releases, release.name);
        let transfer = Transfer::default();
        let options = Options {
            decompress: false,
            raw_limit: 0,
            transfer: Some(transfer.clone()),
            ..Options::default()
        };
        let request = HttpRequest::new("GET", &url);
        let mut sending = Box::pin(self.client.send(&request, &options));
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let mut last = (0, Instant::now());
        let exchange = loop {
            tokio::select! {
                result = &mut sending => {
                    break result.map_err(|err| Error::NoResponse(err.message))?;
                }
                _ = tick.tick() => {
                    let received = transfer.received();
                    if received != last.0 {
                        last = (received, Instant::now());
                        progress(received, transfer.total());
                    } else if last.1.elapsed() > STALLED {
                        return Err(Error::NoResponse(format!("the download of {name} stopped")));
                    }
                    if received.max(transfer.total().unwrap_or(0)) > limit {
                        return Err(Error::Failed(format!("{name} is larger than it can be")));
                    }
                }
            }
        };
        drop(sending);
        let response = exchange.response();
        match response.status {
            200 => {
                let size = response.body.len() as u64;
                if size > limit {
                    return Err(Error::Failed(format!("{name} is larger than it can be")));
                }
                progress(size, Some(size));
                Ok(exchange
                    .hops
                    .into_iter()
                    .next_back()
                    .map(|hop| hop.response.body))
            }
            404 => Ok(None),
            _ => Err(unexpected(&url, response)),
        }
    }
}

/// A setting for Butter's own tests, which builds for users don't have.
#[cfg(debug_assertions)]
fn for_tests(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(not(debug_assertions))]
fn for_tests(_: &str) -> Option<String> {
    None
}

fn unexpected(url: &str, response: &Response) -> Error {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    Error::NoResponse(
        format!("{host} answered {} {}", response.status, response.reason)
            .trim_end()
            .to_owned(),
    )
}

/// The hash `sha256sum` wrote for `file`.
fn hash_of(sums: &str, file: &str) -> Option<Vec<u8>> {
    let hash = sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(' ')?;
        // A space or, for a binary file, an asterisk comes before the name.
        (name.strip_prefix([' ', '*'])? == file).then_some(hash)
    })?;
    if hash.len() != 64 || !hash.is_ascii() {
        return None;
    }
    (0..64)
        .step_by(2)
        .map(|at| u8::from_str_radix(&hash[at..at + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_found_by_the_whole_name() {
        let hash = "ab".repeat(32);
        let other = "cd".repeat(32);
        let sums = format!("{other}  not-butter.tar.gz\n{hash}  butter.tar.gz\n{other} *b\n");
        assert_eq!(hash_of(&sums, "butter.tar.gz"), Some(vec![0xab; 32]));
        assert_eq!(hash_of(&sums, "b"), Some(vec![0xcd; 32]));
        assert_eq!(hash_of(&sums, "butter"), None);
        assert_eq!(hash_of("abcd  butter\n", "butter"), None);
    }
}
