//! The app's commands and their default keys. Every command is an action, so
//! the same thing can be bound to a key, a button or (later) the command
//! palette, and keys can be remapped in one place.

use gpui::{App, KeyBinding, actions};

actions!(
    butter,
    [
        /// Pick a collection folder to open.
        OpenCollection,
        /// Show or hide the sidebar.
        ToggleSidebar,
        /// Switch between System, Light and Dark.
        CycleAppearance,
        /// Quit Butter.
        Quit,
    ]
);

/// The key context of the main window's contents.
pub const WORKSPACE: &str = "Workspace";

/// The default key bindings.
fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-o", OpenCollection, Some(WORKSPACE)),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(WORKSPACE)),
        KeyBinding::new("ctrl-q", Quit, None),
    ]
}

pub fn init(cx: &mut App) {
    cx.bind_keys(default_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
}
