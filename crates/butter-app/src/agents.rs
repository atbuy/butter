//! What AI agents may do, as every view shows it: the permissions kept in
//! Butter's state folder, read once and shared.

use std::path::{Path, PathBuf};

use butter_core::agent::connect::Homes;
use butter_core::agent::live::Live;
use butter_core::agent::{Agents, Permissions};
use gpui::{App, Global};

/// The permissions as last read or written.
#[derive(Default)]
pub struct State {
    agents: Agents,
    /// Why they can't be read. Nothing is allowed then, or changed.
    error: Option<String>,
}

impl Global for State {}

fn file() -> Option<PathBuf> {
    crate::paths::state_dir().map(|dir| dir.join("agents.json"))
}

/// Reads the permissions, again when they were read before.
pub fn load(cx: &mut App) {
    let state = match file().map(|file| Agents::load(&file)) {
        None => State::default(),
        Some(Ok(agents)) => State {
            agents,
            error: None,
        },
        Some(Err(err)) => {
            log::warn!("{err}");
            State {
                agents: Agents::default(),
                error: Some(err),
            }
        }
    };
    cx.set_global(state);
}

/// Whether AI agents may use Butter at all.
pub fn enabled(cx: &App) -> bool {
    cx.try_global::<State>()
        .is_some_and(|state| state.agents.enabled)
}

/// Why the permissions can't be read, when they can't.
pub fn error(cx: &App) -> Option<&str> {
    cx.try_global::<State>()?.error.as_deref()
}

/// What agents may do in the collection at `root`.
pub fn permissions(root: &Path, cx: &App) -> Permissions {
    cx.try_global::<State>()
        .map_or_else(Permissions::default, |state| state.agents.permissions(root))
}

fn change(cx: &mut App, change: impl FnOnce(&mut Agents)) -> Result<(), String> {
    let file = file().ok_or("There is no home folder to keep the permissions in")?;
    let agents = Agents::change(&file, change)?;
    cx.set_global(State {
        agents,
        error: None,
    });
    Ok(())
}

/// Turns AI agents on or off, and keeps it.
///
/// # Errors
///
/// Returns why it can't be kept.
pub fn enable(on: bool, cx: &mut App) -> Result<(), String> {
    change(cx, |agents| agents.enabled = on)
}

/// Whether the user stopped agents for now.
pub fn stopped(cx: &App) -> bool {
    cx.try_global::<State>()
        .is_some_and(|state| state.agents.stopped)
}

/// Stops agents in every collection, or lets them go on.
///
/// # Errors
///
/// Returns why it can't be kept.
pub fn stop(stop: bool, cx: &mut App) -> Result<(), String> {
    change(cx, |agents| agents.stopped = stop)
}

/// Where agents and the app meet for the collection at `root`.
pub fn live(root: &Path) -> Option<Live> {
    Some(Live::new(&file()?, root))
}

/// Changes what agents may do in the collection at `root`, and keeps it.
///
/// # Errors
///
/// Returns why it can't be kept; nothing is changed then.
pub fn change_permissions(
    root: &Path,
    cx: &mut App,
    edit: impl FnOnce(&mut Permissions),
) -> Result<(), String> {
    change(cx, |agents| {
        let mut permissions = agents.permissions(root);
        edit(&mut permissions);
        agents.set_permissions(root, permissions);
    })
}

/// After an environment was renamed, or deleted when there is no `new`.
pub fn environment_moved(root: &Path, old: &str, new: Option<&str>, cx: &mut App) {
    let mut after = permissions(root, cx);
    let before = after.clone();
    after.environment_moved(old, new);
    if after != before
        && let Err(err) = change_permissions(root, cx, |p| p.environment_moved(old, new))
    {
        log::warn!("can't save the permissions of AI agents: {err}");
    }
}

/// Where the agents on this computer keep their settings.
pub fn homes() -> Option<Homes> {
    // Tests never reach the user's own.
    #[cfg(test)]
    let homes = crate::paths::test_home().map(|home| Homes::under(&home));
    #[cfg(not(test))]
    let homes = Homes::of_user();
    homes
}
