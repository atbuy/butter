//! The sizes panels were dragged to, kept in `layout.json` in Butter's state
//! folder. Like the recent collections it is Butter's own bookkeeping: if it
//! can't be read, every panel starts at its usual size.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{App, Global, Task};
use serde::{Deserialize, Serialize};

use crate::paths;

/// The sidebar's width until it is dragged.
pub const SIDEBAR: f32 = 260.0;
/// Narrower than this its buttons no longer fit.
const LEAST_SIDEBAR: f32 = 230.0;
/// What stays for the request and its response beside the sidebar.
const LEAST_MAIN: f32 = 640.0;

/// The share of the sidebar's height the open Agents bar takes until it is
/// dragged.
pub const AGENTS: f32 = 0.55;
/// The bar's header and two rows.
pub const LEAST_AGENTS: f32 = 123.0;
/// What stays above the bar: the sidebar's tabs and three requests.
pub const LEAST_REQUESTS: f32 = 120.0;

/// How long after the last change the sizes are saved, so a drag writes once.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// Where a divider between two panes was dragged to. Each way of laying them
/// out has its own place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Divider {
    /// Side by side: the first pane's width for a list beside what it shows,
    /// its share of the room for two equal halves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<f32>,
    /// One below the other: the first pane's share of the height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above: Option<f32>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Layout {
    /// The width the sidebar was dragged to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar: Option<f32>,
    /// The share of the sidebar's height the Agents bar was dragged to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents: Option<f32>,
    /// The dividers that were dragged, by the name of their split.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dividers: BTreeMap<String, Divider>,
    #[serde(skip)]
    file: Option<PathBuf>,
}

impl Global for Layout {}

/// Saves the sizes once they stop changing.
struct Saving(#[allow(dead_code, reason = "dropping it stops the save")] Task<()>);

impl Global for Saving {}

/// Changes the sizes with `change`, which returns whether it did anything,
/// and saves them soon after. Returns the same.
pub fn change(cx: &mut App, change: impl FnOnce(&mut Layout) -> bool) -> bool {
    if !change(cx.default_global::<Layout>()) {
        return false;
    }
    let save = cx.spawn(async move |cx| {
        cx.background_executor().timer(SAVE_DELAY).await;
        cx.update(|cx| {
            if let Err(err) = cx.global::<Layout>().save() {
                log::warn!("can't save the layout: {err}");
            }
        });
    });
    cx.set_global(Saving(save));
    true
}

/// Where the divider of the split called `name` was dragged to.
pub fn divider(name: &str, cx: &App) -> Divider {
    cx.try_global::<Layout>()
        .and_then(|layout| layout.dividers.get(name).copied())
        .unwrap_or_default()
}

impl Layout {
    pub fn load() -> Self {
        let Some(file) = paths::state_dir().map(|dir| dir.join("layout.json")) else {
            return Self::default();
        };
        let mut layout = match fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Self>(&text).unwrap_or_else(|err| {
                log::warn!("ignoring {}: {err}", file.display());
                Self::default()
            }),
            Err(err) => {
                if err.kind() != io::ErrorKind::NotFound {
                    log::warn!("can't read {}: {err}", file.display());
                }
                Self::default()
            }
        };
        layout.file = Some(file);
        layout
    }

    /// The sidebar's width in a window this wide. A width that is too much
    /// for a small window comes back when the window grows again.
    pub fn sidebar(&self, window: f32) -> f32 {
        fit_sidebar(self.sidebar.unwrap_or(SIDEBAR), window)
    }

    /// Keeps the width the sidebar was dragged to, or its usual one for
    /// `None`. Returns whether that changed anything.
    pub fn set_sidebar(&mut self, width: Option<f32>, window: f32) -> bool {
        let width = width.map(|width| fit_sidebar(width, window).round());
        std::mem::replace(&mut self.sidebar, width) != width
    }

    /// The share of the sidebar's height the open Agents bar takes.
    pub fn agents(&self) -> f32 {
        self.agents.map_or(AGENTS, |share| share.clamp(0.0, 1.0))
    }

    /// Keeps the height the Agents bar was dragged to in a sidebar this
    /// high, or its usual share for `None`. Returns whether that changed
    /// anything.
    pub fn set_agents(&mut self, height: Option<f32>, sidebar: f32) -> bool {
        let most = (sidebar - LEAST_REQUESTS).max(LEAST_AGENTS);
        let share = height.map(|height| height.clamp(LEAST_AGENTS, most) / sidebar.max(1.0));
        std::mem::replace(&mut self.agents, share) != share
    }

    /// Keeps where the divider of the split called `name` is. Returns whether
    /// that changed anything.
    pub fn set_divider(&mut self, name: &str, divider: Divider) -> bool {
        let before = if divider == Divider::default() {
            self.dividers.remove(name)
        } else {
            self.dividers.insert(name.to_owned(), divider)
        };
        before.unwrap_or_default() != divider
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let mut text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        text.push('\n');
        paths::write_atomic(file, text.as_bytes())
    }
}

fn fit_sidebar(width: f32, window: f32) -> f32 {
    width.clamp(LEAST_SIDEBAR, (window - LEAST_MAIN).max(SIDEBAR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebar_keeps_to_what_fits() {
        let mut layout = Layout::default();
        assert_eq!(layout.sidebar(1200.0), SIDEBAR);
        assert!(layout.set_sidebar(Some(20.0), 1200.0));
        assert_eq!(layout.sidebar(1200.0), LEAST_SIDEBAR);
        layout.set_sidebar(Some(5000.0), 1200.0);
        assert_eq!(layout.sidebar(1200.0), 560.0);
        // Less in a small window, and as before once it is large again.
        assert_eq!(layout.sidebar(700.0), SIDEBAR);
        assert_eq!(layout.sidebar(1600.0), 560.0);
        assert!(layout.set_sidebar(None, 1200.0));
        assert_eq!(layout.sidebar(1200.0), SIDEBAR);
    }

    #[test]
    fn the_agents_bar_leaves_room_for_the_requests() {
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.1, "{a} is not {b}");
        let mut layout = Layout::default();
        near(layout.agents(), AGENTS);
        assert!(layout.set_agents(Some(400.0), 800.0));
        near(layout.agents() * 800.0, 400.0);
        // It is a share, so it grows with the window.
        near(layout.agents() * 1000.0, 500.0);
        layout.set_agents(Some(5.0), 800.0);
        near(layout.agents() * 800.0, LEAST_AGENTS);
        layout.set_agents(Some(5000.0), 800.0);
        near(layout.agents() * 800.0, 800.0 - LEAST_REQUESTS);
        // Too little room for both.
        layout.set_agents(Some(50.0), 150.0);
        near(layout.agents() * 150.0, LEAST_AGENTS);
        assert!(layout.set_agents(None, 800.0));
        near(layout.agents(), AGENTS);
        assert!(!layout.set_agents(None, 800.0));
    }

    #[test]
    fn a_broken_file_is_ignored() {
        let home = tempfile::tempdir().unwrap();
        paths::use_test_home(home.path());
        let file = paths::state_dir().unwrap().join("layout.json");
        paths::write_atomic(&file, b"{ \"sidebar\": \"wide\" }").unwrap();
        let mut layout = Layout::load();
        assert_eq!(layout.sidebar(1200.0), SIDEBAR);
        layout.set_sidebar(Some(300.0), 1200.0);
        layout.set_agents(Some(200.0), 800.0);
        let halves = Divider {
            beside: Some(0.25),
            above: None,
        };
        assert!(layout.set_divider("halves", halves));
        assert!(!layout.set_divider("halves", halves));
        layout.set_divider("other", halves);
        assert!(layout.set_divider("other", Divider::default()));
        layout.save().unwrap();
        let dividers = Layout::load().dividers;
        assert_eq!(
            dividers.into_iter().collect::<Vec<_>>(),
            [("halves".to_owned(), halves)]
        );
        assert_eq!(Layout::load().sidebar(1200.0), 300.0);
        assert!((Layout::load().agents() - 0.25).abs() < 0.001);
        // Nonsense keeps the bar inside the sidebar.
        paths::write_atomic(&file, b"{ \"agents\": 7.0 }").unwrap();
        assert!(Layout::load().agents() <= 1.0);
    }
}
