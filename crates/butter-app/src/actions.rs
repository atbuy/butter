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
        /// Add a request to the selected folder, or next to the selected request.
        NewRequest,
        /// Add a folder to the selected folder, or next to the selected request.
        NewFolder,
        /// Rename the selected request or folder.
        RenameItem,
        /// Copy the selected request or folder, right after it.
        DuplicateItem,
        /// Delete the selected request or folder, after asking.
        DeleteItem,
        /// Show the selected item's file in the file manager.
        RevealItem,
        /// Select the row above.
        SelectPrevious,
        /// Select the row below.
        SelectNext,
        /// Select the first row.
        SelectFirst,
        /// Select the last row.
        SelectLast,
        /// Close the selected folder, or go to the folder holding the selection.
        CollapseOrParent,
        /// Open the selected folder, or go to its first item.
        ExpandOrChild,
        /// Open or close the selected folder.
        ToggleFolder,
    ]
);

/// The key context of the main window's contents.
pub const WORKSPACE: &str = "Workspace";
/// The key context of the collection tree, inside the workspace.
pub const SIDEBAR: &str = "Sidebar";

/// The default key bindings.
fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-o", OpenCollection, Some(WORKSPACE)),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(WORKSPACE)),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-n", NewRequest, Some(WORKSPACE)),
        KeyBinding::new("ctrl-shift-n", NewFolder, Some(WORKSPACE)),
        KeyBinding::new("f2", RenameItem, Some(SIDEBAR)),
        KeyBinding::new("ctrl-d", DuplicateItem, Some(SIDEBAR)),
        KeyBinding::new("delete", DeleteItem, Some(SIDEBAR)),
        KeyBinding::new("up", SelectPrevious, Some(SIDEBAR)),
        KeyBinding::new("down", SelectNext, Some(SIDEBAR)),
        KeyBinding::new("home", SelectFirst, Some(SIDEBAR)),
        KeyBinding::new("end", SelectLast, Some(SIDEBAR)),
        KeyBinding::new("left", CollapseOrParent, Some(SIDEBAR)),
        KeyBinding::new("right", ExpandOrChild, Some(SIDEBAR)),
        KeyBinding::new("enter", ToggleFolder, Some(SIDEBAR)),
        KeyBinding::new("space", ToggleFolder, Some(SIDEBAR)),
    ]
}

pub fn init(cx: &mut App) {
    cx.bind_keys(default_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
}
