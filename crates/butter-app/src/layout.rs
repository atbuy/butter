//! The sizes panels were dragged to, kept in `layout.json` in Butter's state
//! folder. Like the recent collections it is Butter's own bookkeeping: if it
//! can't be read, every panel starts at its usual size.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths;

/// The sidebar's width until it is dragged.
pub const SIDEBAR: f32 = 260.0;
/// Narrower than this its buttons no longer fit.
const LEAST_SIDEBAR: f32 = 230.0;
/// What stays for the request and its response beside the sidebar.
const LEAST_MAIN: f32 = 640.0;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Layout {
    /// The width the sidebar was dragged to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar: Option<f32>,
    #[serde(skip)]
    file: Option<PathBuf>,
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
    fn a_broken_file_is_ignored() {
        let home = tempfile::tempdir().unwrap();
        paths::use_test_home(home.path());
        let file = paths::state_dir().unwrap().join("layout.json");
        paths::write_atomic(&file, b"{ \"sidebar\": \"wide\" }").unwrap();
        let mut layout = Layout::load();
        assert_eq!(layout.sidebar(1200.0), SIDEBAR);
        layout.set_sidebar(Some(300.0), 1200.0);
        layout.save().unwrap();
        assert_eq!(Layout::load().sidebar(1200.0), 300.0);
    }
}
