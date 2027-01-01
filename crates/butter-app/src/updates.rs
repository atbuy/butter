//! Whether there is a newer version of Butter, and installing it, as every
//! view shows it. Butter looks only when it is asked to, or when it starts
//! and the user turned that on. It installs what it finds by itself only
//! when that is turned on too, and never restarts by itself.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use butter_core::update::{Error, Release, Updater, Version};
use gpui::{App, Global};
use serde::{Deserialize, Serialize};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::{engine, paths};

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
    /// Whether a newer version is installed without being asked for.
    automatic: bool,
    /// Why this copy can't do that, once it was looked at.
    unsuited: Option<String>,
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
            automatic: false,
            unsuited: None,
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

/// Gets ready, and when `check` is on looks for a newer version, without a
/// word if that fails.
pub fn init(check: bool, install: bool, cx: &mut App) {
    if !cx.has_global::<State>() {
        cx.set_global(State::default());
    }
    let state = cx.global_mut::<State>();
    state.automatic = check && install;
    #[cfg(test)]
    if state.source.is_none() {
        return;
    }
    // Without a version there is nothing to compare.
    if !check || Version::parse(&state.current).is_none() || state.status != Status::Unknown {
        return;
    }
    look(false, cx);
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
    look(true, cx);
    set(Status::Checking, cx);
}

/// Compares this version with the latest release. A failure is told when
/// the user `asked`.
fn look(asked: bool, cx: &mut App) {
    let state = cx.global_mut::<State>();
    state.generation += 1;
    let generation = state.generation;
    let updater = state.updater();
    let work = engine::spawn(async move {
        let updater = blocking(updater).await??;
        let latest = updater.latest().await?;
        blocking(move || compare(&updater, latest)).await
    });
    cx.spawn(async move |cx| {
        let result = work.await.map_err(stopped).flatten();
        cx.update(|cx| {
            if cx.global::<State>().generation != generation {
                return;
            }
            match result {
                Ok(status) => {
                    set(status, cx);
                    install_found(cx);
                }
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

/// Whether newer versions are installed without being asked for. One that
/// was found already is installed right away.
pub fn set_automatic(on: bool, cx: &mut App) {
    cx.default_global::<State>().automatic = on;
    install_found(cx);
}

/// Installs the version that was found, when that is done by itself and it
/// didn't fail before.
fn install_found(cx: &mut App) {
    let state = cx.global::<State>();
    let Status::Available(Available {
        release,
        refusal: None,
        failure: None,
    }) = &state.status
    else {
        return;
    };
    if !state.automatic || own_build(&state.current).is_some() {
        return;
    }
    if let Some(failed) = Failed::load().filter(|failed| failed.version == release.name) {
        let status = Status::Available(Available {
            release: release.clone(),
            refusal: None,
            failure: Some(failed.why),
        });
        set(status, cx);
        return;
    }
    update(cx);
}

/// Why a build of the user's own isn't replaced without asking.
fn own_build(current: &str) -> Option<String> {
    Version::parse(current)
        .is_none_or(|version| version.is_own_build())
        .then(|| "This is your own build".to_owned())
}

/// Finds out whether this copy can be updated by itself.
pub fn look_at_installation(cx: &mut App) {
    let state = cx.default_global::<State>();
    state.unsuited = own_build(&state.current);
    #[cfg(test)]
    if state.source.is_none() {
        return;
    }
    if state.unsuited.is_some() {
        return;
    }
    let updater = state.updater();
    let work =
        engine::spawn(
            async move { blocking(move || updater()?.installation().map(|_| ())).await? },
        );
    cx.spawn(async move |cx| {
        if let Ok(Err(err)) = work.await {
            cx.update(|cx| cx.global_mut::<State>().unsuited = Some(err.to_string()));
        }
    })
    .detach();
}

/// Why this copy can't be updated by itself, as far as is known.
pub fn unsuited(cx: &App) -> Option<&str> {
    cx.try_global::<State>()?.unsuited.as_deref()
}

/// A version that couldn't be installed, in `updates.json` in Butter's state
/// folder. It isn't downloaded again at every start only to fail again.
#[derive(Serialize, Deserialize)]
struct Failed {
    version: String,
    why: String,
}

impl Failed {
    fn file() -> Option<PathBuf> {
        paths::state_dir().map(|dir| dir.join("updates.json"))
    }

    fn load() -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::file()?).ok()?).ok()
    }

    fn save(&self) {
        let Some(file) = Self::file() else { return };
        let saved = serde_json::to_vec(self)
            .map_err(std::io::Error::other)
            .and_then(|text| paths::write_atomic(&file, &text));
        if let Err(err) = saved {
            log::warn!("can't save {}: {err}", file.display());
        }
    }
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
            // A download that failed may work the next time.
            if let (Status::Installing(_), Err(err)) = (status(cx), &result) {
                let failed = Failed {
                    version: release.name.clone(),
                    why: err.to_string(),
                };
                failed.save();
            }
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
