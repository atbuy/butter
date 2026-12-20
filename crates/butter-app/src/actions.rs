//! The app's commands and their default keys. Every command is an action, so
//! the same thing can be bound to a key, a button or (later) the command
//! palette, and keys can be remapped in one place.

use gpui::{App, KeyBinding, actions};

actions!(
    butter,
    [
        /// Pick a collection folder to open.
        OpenCollection,
        /// Make a new collection and open it.
        NewCollection,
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
        /// Open the settings of the selected folder in a tab.
        FolderSettings,
        /// Open the collection's settings in a tab.
        CollectionSettings,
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
        /// Open or close the selected folder, or open the selected request.
        ToggleFolder,
        /// Save the request in the active tab.
        SaveRequest,
        /// Close the active tab.
        CloseTab,
        /// Show the tab to the right.
        NextTab,
        /// Show the tab to the left.
        PreviousTab,
        /// Open the tab closed last.
        ReopenClosedTab,
        /// Show the request seen before this one.
        GoBack,
        /// Undo a Go Back.
        GoForward,
        /// Reformat the JSON body.
        FormatBody,
        /// Put the caret in the shown request's URL, with the URL selected.
        FocusUrl,
        /// Send the shown request.
        SendRequest,
        /// Choose the environment requests are sent with.
        ChooseEnvironment,
        /// Edit the collection's environments and their variables.
        EditEnvironments,
        /// Close the dialog, asking first about unsaved edits.
        CloseDialog,
        /// Search the response text being shown.
        FindInText,
        /// Go to the next match.
        FindNext,
        /// Go to the previous match.
        FindPrevious,
        /// Close the search, or clear the selection.
        CloseFind,
        /// Copy the selected response text.
        CopySelection,
        /// Select all of the response text being shown.
        SelectAllText,
        /// Leave the field being edited for the request view, where the
        /// app's shortcuts work again.
        LeaveEditor,
        /// Put back the saved text of the field being edited, and leave it.
        RevertEditor,
    ]
);

/// The key context of the main window's contents.
pub const WORKSPACE: &str = "Workspace";
/// The key context of the collection tree, inside the workspace.
pub const SIDEBAR: &str = "Sidebar";
/// The key context of the Environments dialog.
pub const ENVIRONMENTS: &str = "Environments";
/// The key context of a response's text.
pub const RESPONSE_TEXT: &str = "ResponseText";

/// The default key bindings.
fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("ctrl-o", OpenCollection, Some(WORKSPACE)),
        KeyBinding::new("ctrl-alt-n", NewCollection, Some(WORKSPACE)),
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(WORKSPACE)),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-s", SaveRequest, Some(WORKSPACE)),
        KeyBinding::new("ctrl-l", FocusUrl, Some(WORKSPACE)),
        KeyBinding::new("ctrl-enter", SendRequest, Some(WORKSPACE)),
        KeyBinding::new("ctrl-e", ChooseEnvironment, Some(WORKSPACE)),
        KeyBinding::new("ctrl-shift-e", EditEnvironments, Some(WORKSPACE)),
        KeyBinding::new("ctrl-s", SaveRequest, Some(ENVIRONMENTS)),
        KeyBinding::new("escape", CloseDialog, Some(ENVIRONMENTS)),
        KeyBinding::new("ctrl-f", FindInText, Some(RESPONSE_TEXT)),
        KeyBinding::new("f3", FindNext, Some(RESPONSE_TEXT)),
        KeyBinding::new("shift-f3", FindPrevious, Some(RESPONSE_TEXT)),
        KeyBinding::new("escape", CloseFind, Some(RESPONSE_TEXT)),
        KeyBinding::new("ctrl-c", CopySelection, Some(RESPONSE_TEXT)),
        KeyBinding::new("ctrl-a", SelectAllText, Some(RESPONSE_TEXT)),
        KeyBinding::new(
            "ctrl-shift-f",
            FormatBody,
            Some(crate::body_editor::CONTEXT),
        ),
        KeyBinding::new("ctrl-w", CloseTab, Some(WORKSPACE)),
        KeyBinding::new("ctrl-tab", NextTab, Some(WORKSPACE)),
        KeyBinding::new("ctrl-pagedown", NextTab, Some(WORKSPACE)),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, Some(WORKSPACE)),
        KeyBinding::new("ctrl-pageup", PreviousTab, Some(WORKSPACE)),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, Some(WORKSPACE)),
        KeyBinding::new("alt-left", GoBack, Some(WORKSPACE)),
        KeyBinding::new("alt-right", GoForward, Some(WORKSPACE)),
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
