//! Whether there is a newer version of Butter, and installing it, as every
//! view shows it. Butter looks only when it is asked to, or once a day when
//! it starts and the user turned that on.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use butter_core::update::{Error, Release, Updater, Version};
use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::{engine, paths};

/// How long a check at the start is good for.
const DAY: u64 = 24 * 60 * 60;

/// What is known about newer versions.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    /// Nobody has looked.
    #[default]
    Unknown,
    Checking,
    /// This is the latest version.
    Latest,
    /// This is a build of the user's own, after the latest release.
    Newer(Release),
    /// This is a build without a version.
    NoVersion(Release),
    Available(Available),
    Downloading {
        release: Release,
        received: u64,
        total: Option<u64>,
    },
    Installing(Release),
    /// It is there, and runs from the next start on.
    Installed(Release),
    /// The releases can't be reached.
    NoResponse(String),
}

/// A newer version.
#[derive(Debug, Clone, PartialEq)]
pub struct Available {
    pub release: Release,
    /// Why this copy can't be updated, and what to do in its place.
    pub refusal: Option<String>,
    /// Why the last try failed.
    pub failure: Option<String>,
}

pub struct State {
    status: Status,
    /// The version that runs, as it was built.
    current: String,
    /// This program's file, before an update replaces it.
    program: Option<PathBuf>,
    /// Counts the work begun, so that what was replaced or cancelled is
    /// ignored.
    generation: u64,
    download: Option<JoinHandle<Result<(), Error>>>,
    /// Set by whichever comes first: the download being cancelled, or its
    /// installation, which isn't stopped halfway.
    decided: Arc<AtomicBool>,
    /// Other releases than Butter's own, in tests.
    #[cfg(test)]
    source: Option<Updater>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            status: Status::default(),
            current: butter_core::VERSION.to_owned(),
            program: std::env::current_exe().ok(),
            generation: 0,
            download: None,
            decided: Arc::default(),
            #[cfg(test)]
            source: None,
        }
    }
}

impl Global for State {}

impl State {
    #[cfg_attr(
        not(test),
        allow(clippy::unused_self, reason = "tests keep theirs here")
    )]
    fn updater(&self) -> impl FnOnce() -> Result<Updater, Error> + Send + 'static {
        #[cfg(test)]
        let source = self.source.clone();
        #[cfg(not(test))]
        let source = None::<Updater>;
        // Reading the system's certificates takes a moment.
        move || source.map_or_else(Updater::new, Ok)
    }
}

/// The last check at a start.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    /// In seconds since 1970.
    checked_at: u64,
    latest: String,
}

impl Kept {
    fn file() -> Option<PathBuf> {
        paths::state_dir().map(|dir| dir.join("updates.json"))
    }

    /// The last check, unless it was more than a day ago.
    fn load() -> Option<Self> {
        let text = std::fs::read_to_string(Self::file()?).ok()?;
        let kept: Self = serde_json::from_str(&text).ok()?;
        now()
            .checked_sub(kept.checked_at)
            .is_some_and(|age| age < DAY)
            .then_some(kept)
    }

    fn save(file: &Path, latest: &Release) {
        let kept = Self {
            checked_at: now(),
            latest: latest.name.clone(),
        };
        let saved = serde_json::to_vec(&kept)
            .map_err(std::io::Error::other)
            .and_then(|text| paths::write_atomic(file, &text));
        if let Err(err) = saved {
            log::warn!("can't keep when Butter looked for updates: {err}");
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

/// Gets ready, and when `check` is on looks for a newer version, without a
/// word if that fails.
pub fn init(check: bool, cx: &mut App) {
    if !cx.has_global::<State>() {
        cx.set_global(State::default());
    }
    let state = cx.global::<State>();
    #[cfg(test)]
    if state.source.is_none() {
        return;
    }
    // Without a version there is nothing to compare.
    if !check || Version::parse(&state.current).is_none() || state.status != Status::Unknown {
        return;
    }
    let kept = Kept::load().and_then(|kept| Release::named(&kept.latest));
    look(kept, false, cx);
}

/// Looks for a newer version, now.
pub fn check(cx: &mut App) {
    if matches!(
        status(cx),
        Status::Checking
            | Status::Downloading { .. }
            | Status::Installing(_)
            | Status::Installed(_)
    ) {
        return;
    }
    look(None, true, cx);
    set(Status::Checking, cx);
}

/// Compares this version with the latest release: `known`, or the one
/// GitHub names.
fn look(known: Option<Release>, asked: bool, cx: &mut App) {
    let state = cx.global_mut::<State>();
    state.generation += 1;
    let generation = state.generation;
    let updater = state.updater();
    let remembered = known.is_some();
    let file = Kept::file();
    let work = engine::spawn(async move {
        let updater = blocking(updater).await??;
        let latest = if let Some(known) = known {
            known
        } else {
            let latest = updater.latest().await?;
            if let Some(file) = file {
                Kept::save(&file, &latest);
            }
            latest
        };
        blocking(move || compare(&updater, latest)).await
    });
    cx.spawn(async move |cx| {
        let result = work.await.map_err(stopped).flatten();
        cx.update(|cx| {
            if cx.global::<State>().generation != generation {
                return;
            }
            match result {
                // There may be a newer one since.
                Ok(Status::Latest | Status::Newer(_)) if remembered => {}
                Ok(status) => set(status, cx),
                Err(err) if asked => set(Status::NoResponse(err.to_string()), cx),
                Err(err) => log::info!("can't look for updates: {err}"),
            }
        });
    })
    .detach();
}

fn compare(updater: &Updater, latest: Release) -> Status {
    let Some(current) = updater.current_version() else {
        return Status::NoVersion(latest);
    };
    if current > latest.version {
        return Status::Newer(latest);
    }
    if current == latest.version {
        return Status::Latest;
    }
    let refusal = match updater.installation() {
        // Updated from a terminal while this version runs.
        Ok(place) if place.version().is_some_and(|v| v >= latest.version) => {
            return Status::Installed(latest);
        }
        Ok(_) => None,
        Err(err) => Some(err.to_string()),
    };
    Status::Available(Available {
        release: latest,
        refusal,
        failure: None,
    })
}

enum Step {
    Received(u64, Option<u64>),
    Installing,
}

/// Downloads and installs the newer version.
pub fn update(cx: &mut App) {
    let Status::Available(Available {
        release,
        refusal: None,
        ..
    }) = status(cx).clone()
    else {
        return;
    };
    let (tx, rx) = async_channel::unbounded();
    let state = cx.global_mut::<State>();
    state.generation += 1;
    let generation = state.generation;
    let updater = state.updater();
    let decided = Arc::new(AtomicBool::new(false));
    state.decided = Arc::clone(&decided);
    let wanted = release.clone();
    let work = engine::spawn(async move {
        let updater = blocking(updater).await??;
        let from = updater.clone();
        let place = blocking(move || from.installation()).await??;
        let package = updater
            .download(&wanted, place.kind, |received, total| {
                let _ = tx.try_send(Step::Received(received, total));
            })
            .await?;
        if decided.swap(true, Ordering::Relaxed) {
            return Err(Error::Failed("the update was cancelled".to_owned()));
        }
        let _ = tx.try_send(Step::Installing);
        blocking(move || place.install(&package)).await?
    });
    state.download = Some(work);
    state.status = Status::Downloading {
        release: release.clone(),
        received: 0,
        total: None,
    };
    cx.spawn(async move |cx| {
        while let Ok(step) = rx.recv().await {
            let release = release.clone();
            cx.update(|cx| {
                if cx.global::<State>().generation == generation {
                    let status = match step {
                        Step::Received(received, total) => Status::Downloading {
                            release,
                            received,
                            total,
                        },
                        Step::Installing => Status::Installing(release),
                    };
                    set(status, cx);
                }
            });
        }
        let work = cx.update(|cx| {
            let state = cx.global_mut::<State>();
            if state.generation == generation {
                state.download.take()
            } else {
                None
            }
        });
        let Some(work) = work else { return };
        let result = work.await.map_err(stopped).flatten();
        cx.update(|cx| {
            let status = match result {
                Ok(()) => Status::Installed(release),
                Err(err) => Status::Available(Available {
                    release,
                    refusal: None,
                    failure: Some(err.to_string()),
                }),
            };
            set(status, cx);
        });
    })
    .detach();
}

/// Stops the download. Nothing was installed yet.
pub fn cancel(cx: &mut App) {
    let Status::Downloading { release, .. } = status(cx).clone() else {
        return;
    };
    let state = cx.global_mut::<State>();
    if state.decided.swap(true, Ordering::Relaxed) {
        return;
    }
    state.generation += 1;
    if let Some(download) = state.download.take() {
        download.abort();
    }
    state.status = Status::Available(Available {
        release,
        refusal: None,
        failure: None,
    });
}

/// Starts the version now installed, with the collection at `open`, and
/// ends this one.
pub fn restart(open: Option<&Path>, cx: &mut App) {
    // The file that runs now is gone, so where it was is remembered.
    if let Some(program) = cx.global::<State>().program.clone() {
        cx.set_restart_path(program);
    }
    cx.set_restart_arguments(
        open.map(|path| path.as_os_str().to_owned())
            .into_iter()
            .collect(),
    );
    cx.restart();
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Error> {
    spawn_blocking(work).await.map_err(stopped)
}

#[allow(clippy::needless_pass_by_value, reason = "for `map_err`")]
fn stopped(err: tokio::task::JoinError) -> Error {
    Error::Failed(format!("updating stopped: {err}"))
}

fn set(status: Status, cx: &mut App) {
    cx.global_mut::<State>().status = status;
}

pub fn status(cx: &App) -> &Status {
    static UNKNOWN: Status = Status::Unknown;
    cx.try_global::<State>().map_or(&UNKNOWN, |s| &s.status)
}

/// The version that runs, as it was built.
pub fn current(cx: &App) -> &str {
    cx.try_global::<State>()
        .map_or(butter_core::VERSION, |s| s.current.as_str())
}

/// The newer version, and whether it is installed already.
pub fn news(cx: &App) -> Option<(&Release, bool)> {
    match status(cx) {
        Status::Available(Available { release, .. })
        | Status::Downloading { release, .. }
        | Status::Installing(release) => Some((release, false)),
        Status::Installed(release) => Some((release, true)),
        _ => None,
    }
}

/// Shows `status` as if it had come about, for a copy that is `current`.
#[cfg(test)]
pub fn pretend(current: &str, status: Status, cx: &mut App) {
    let state = cx.default_global::<State>();
    current.clone_into(&mut state.current);
    state.status = status;
}

/// Gets releases from `source` instead of Butter's own.
#[cfg(test)]
pub fn use_source(source: Updater, cx: &mut App) {
    let state = cx.default_global::<State>();
    source.current().clone_into(&mut state.current);
    state.source = Some(source);
}
