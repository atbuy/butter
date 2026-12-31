//! The app's commands and their default keys. Every command is an action, so
//! the same thing can be bound to a key, a button or the command palette, and
//! keys can be remapped in one place.

use gpui::{App, actions};

actions!(
    butter,
    [
        /// Search the requests and commands.
        OpenPalette,
        /// Pick a collection folder to open.
        OpenCollection,
        /// Show the recent collections to switch to.
        SwitchCollection,
        /// Make a new collection and open it.
        NewCollection,
        /// Import cURL commands or a HAR file, into the open collection or a
        /// new one.
        ImportFile,
        /// Show or hide the sidebar.
        ToggleSidebar,
        /// Show the collection's requests in the sidebar.
        ShowRequests,
        /// Show the requests sent in the sidebar.
        ShowHistory,
        /// Switch the sidebar between the requests and the history.
        ToggleHistory,
        /// Switch between System, Light and Dark.
        CycleAppearance,
        /// Make everything in the window larger.
        ZoomIn,
        /// Make everything in the window smaller.
        ZoomOut,
        /// Give everything in the window its usual size.
        ResetZoom,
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
        /// Take the collection out of Butter's list, after asking. Its files
        /// stay.
        RemoveCollection,
        /// Convert the collection to the other file format, after showing
        /// what changes.
        ConvertCollection,
        /// Export the collection to another format, after showing what the
        /// format can't hold.
        ExportCollection,
        /// Export the selected folder to another format.
        ExportFolder,
        /// Show the commits that changed the request, and each version.
        GitHistory,
        /// Open the Git panel: changes, commits, pull and push.
        ShowGitPanel,
        /// Open the API spec the requests come from.
        ShowApiSpec,
        /// Open the mock server, which answers as the API would.
        ShowMockServer,
        /// Start the mock server, or stop it.
        ToggleMockServer,
        /// Commit what is staged, with the message typed in the Git panel.
        CommitChanges,
        /// Select the row above.
        SelectPrevious,
        /// Select the row below.
        SelectNext,
        /// Select the request above too.
        ExtendPrevious,
        /// Select the request below too.
        ExtendNext,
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
        /// Tick or untick the selected change of an API spec.
        ToggleChange,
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
        /// Move the focus to the collection tree, showing it if hidden.
        FocusSidebar,
        /// Show the shown request's query and path params.
        ShowParams,
        /// Show the shown request's body.
        ShowBody,
        /// Show the shown request's headers, or the folder's.
        ShowHeaders,
        /// Show the shown request's auth, or the folder's.
        ShowAuth,
        /// Show the shown request's variables, or the folder's.
        ShowVars,
        /// Show the shown request's scripts, or the folder's.
        ShowScript,
        /// Show the shown request's tests, or the folder's.
        ShowTests,
        /// Show the shown request's docs, or the folder's.
        ShowDocs,
        /// Show the response formatted.
        ShowPretty,
        /// Show the response as it came.
        ShowRaw,
        /// Show the response's headers.
        ShowResponseHeaders,
        /// Show the response's test results.
        ShowTestResults,
        /// Show the response's timeline.
        ShowTimeline,
        /// Send the shown request.
        SendRequest,
        /// Send one request many times at once, asking how many.
        SendSeveral,
        /// Send one request in two environments and compare the responses,
        /// asking which two.
        CompareEnvironments,
        /// Compare the response shown with the one of the send before.
        CompareWithLast,
        /// Save the response shown as an example of its request.
        SaveAsExample,
        /// Write an example of the selected request by hand.
        NewExample,
        /// Put the request of the selected example in its request's tab.
        OpenExampleAsRequest,
        /// Run the selected folder, or the folder of the selected request,
        /// in the collection runner.
        RunFolder,
        /// Open the collection runner, or start the run shown.
        RunCollection,
        /// Copy the request as a cURL command.
        CopyAsCurl,
        /// Copy the request as an HTTPie command.
        CopyAsHttpie,
        /// Copy the request as JavaScript fetch code.
        CopyAsFetch,
        /// Copy the request as Python requests code.
        CopyAsPython,
        /// Switch between filling in variables and keeping them as
        /// `{{name}}` when copying requests as code.
        ToggleCopyVariables,
        /// Put secret values in the next request copied as code.
        ToggleCopySecrets,
        /// Choose the environment requests are sent with.
        ChooseEnvironment,
        /// Edit the collection's environments and their variables.
        EditEnvironments,
        /// Open Butter's settings.
        OpenSettings,
        /// Show Butter's version.
        ShowAbout,
        /// Look for a newer version of Butter.
        CheckForUpdates,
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
/// The key context of the command palette.
pub const PALETTE: &str = "Palette";
/// The key context of the collection tree, inside the workspace.
pub const SIDEBAR: &str = "Sidebar";
/// The key context of the Environments dialog.
pub const ENVIRONMENTS: &str = "Environments";
/// The key context of the Settings dialog.
pub const SETTINGS: &str = "Settings";
/// The Settings dialog's list of pages.
pub const SETTINGS_NAV: &str = "SettingsNav";
/// The key context of a response's text.
pub const RESPONSE_TEXT: &str = "ResponseText";
/// The key context of the Git panel.
pub const GIT_PANEL: &str = "GitPanel";
/// The key context of an API spec's tab.
pub const API_SPEC: &str = "ApiSpec";
/// The key context of the requests the mock server got.
pub const MOCK: &str = "MockServer";
/// The key context of the collection runner.
pub const RUNNER: &str = "Runner";
/// The key context of the results of requests sent together.
pub const TOGETHER: &str = "Together";
/// The key context of a button, other than a dialog's action and those that
/// open a menu.
pub const BUTTON: &str = "Button";
/// The key context of two responses compared.
pub const COMPARE: &str = "Compare";

/// Binds the shortcuts, the user's own once read (see [`crate::keymap`]),
/// and handles the commands that work without a window.
pub fn init(cx: &mut App) {
    crate::keymap::apply(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    crate::zoom::init(cx);
}
