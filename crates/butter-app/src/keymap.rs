//! The commands that have keyboard shortcuts, their default keys, and the
//! user's own, kept in `keybindings.json` in Butter's settings folder.
//!
//! The file holds only the commands whose keys were changed, by command id:
//!
//! ```json
//! { "closeTab": "ctrl-f4", "nextTab": ["ctrl-tab", "alt-right"], "quit": null }
//! ```
//!
//! `null` or `[]` leaves a command without a key. Keys use the same spelling
//! as the defaults below. Keys the user hasn't changed follow the defaults,
//! so a newer Butter can improve them. Like `settings.json`, a file that
//! can't be read is reported and never overwritten, and keys Butter doesn't
//! know are kept.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, OperatingSystem,
};
use serde_json::{Map, Value};

use crate::actions::{
    self, CheckForUpdates, ChooseEnvironment, CloseDialog, CloseFind, CloseTab, CollapseOrParent,
    CollectionSettings, CommitChanges, CompareEnvironments, CompareWithLast, ConvertCollection,
    CopyAsCurl, CopyAsFetch, CopyAsHttpie, CopyAsPython, CopySelection, CycleAppearance,
    DeleteItem, DuplicateItem, EditEnvironments, ExpandOrChild, ExportCollection, ExportFolder,
    ExtendNext, ExtendPrevious, FindInText, FindNext, FindPrevious, FocusSidebar, FocusUrl,
    FolderSettings, FormatBody, GitHistory, GoBack, GoForward, ImportFile, NewCollection,
    NewExample, NewFolder, NewRequest, NextTab, OpenCollection, OpenExampleAsRequest, OpenPalette,
    OpenSettings, PreviousTab, Quit, RemoveCollection, RenameItem, ReopenClosedTab, ResetZoom,
    RevealItem, RunCollection, RunFolder, SaveAsExample, SaveRequest, SelectAllText, SelectFirst,
    SelectLast, SelectNext, SelectPrevious, SendRequest, SendSeveral, ShowApiSpec, ShowAuth,
    ShowBody, ShowDocs, ShowGitPanel, ShowHeaders, ShowMockServer, ShowParams, ShowPretty, ShowRaw,
    ShowResponseHeaders, ShowScript, ShowTestResults, ShowTests, ShowTimeline, ShowVars,
    SwitchCollection, ToggleChange, ToggleCopySecrets, ToggleCopyVariables, ToggleFolder,
    ToggleHistory, ToggleMockServer, ToggleSidebar, ZoomIn, ZoomOut,
};
use gpui_component::input::ShowCompletions;

use crate::paths;
use crate::settings::SettingsError;

/// Where a command's keys work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Everywhere, dialogs included.
    App,
    /// In the main window.
    Window,
    /// In the main window and in the Environments dialog.
    WindowAndDialogs,
    /// In the main window and in the command palette.
    WindowAndPalette,
    /// While the collection tree has focus.
    Tree,
    /// While the body editor has focus.
    Body,
    /// While a code editor, such as a script's, has focus.
    CodeEditor,
    /// While a response's text has focus.
    Response,
    /// While the Git panel has focus.
    GitPanel,
}

impl Scope {
    fn contexts(self) -> &'static [Option<&'static str>] {
        match self {
            Scope::App => &[None],
            Scope::Window => &[Some(actions::WORKSPACE)],
            Scope::WindowAndDialogs => &[Some(actions::WORKSPACE), Some(actions::ENVIRONMENTS)],
            Scope::WindowAndPalette => &[Some(actions::WORKSPACE), Some(actions::PALETTE)],
            Scope::Tree => &[Some(actions::SIDEBAR)],
            Scope::Body => &[Some(crate::body_editor::CONTEXT)],
            Scope::CodeEditor => &[Some("Input")],
            Scope::Response => &[Some(actions::RESPONSE_TEXT)],
            Scope::GitPanel => &[Some(actions::GIT_PANEL)],
        }
    }

    /// Whether a plain key, such as F2 or Delete, may be a shortcut here.
    /// Elsewhere it would be taken from the fields being typed in.
    fn takes_plain_keys(self) -> bool {
        self == Scope::Tree
    }
}

/// The headings shortcuts are listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    General,
    Requests,
    Tabs,
    Tree,
    Response,
}

impl Group {
    pub const ALL: [Group; 5] = [
        Group::General,
        Group::Requests,
        Group::Tabs,
        Group::Tree,
        Group::Response,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::General => "General",
            Group::Requests => "Requests",
            Group::Tabs => "Tabs and history",
            Group::Tree => "Collection tree",
            Group::Response => "Response",
        }
    }
}

/// A command that can have keyboard shortcuts.
pub struct Command {
    /// Its name in `keybindings.json`.
    pub id: &'static str,
    pub label: &'static str,
    pub group: Group,
    pub scope: Scope,
    pub defaults: &'static [&'static str],
    action: fn() -> Box<dyn Action>,
}

impl Command {
    pub fn action(&self) -> Box<dyn Action> {
        (self.action)()
    }
}

macro_rules! command {
    ($id:literal, $label:literal, $group:ident, $scope:ident, $action:expr, [$($key:literal),*]) => {
        Command {
            id: $id,
            label: $label,
            group: Group::$group,
            scope: Scope::$scope,
            defaults: &[$($key),*],
            action: || Box::new($action),
        }
    };
}

/// Every command that has shortcuts, in the order they are listed.
pub const COMMANDS: &[Command] = &[
    command!(
        "commandPalette",
        "Search requests and commands",
        General,
        WindowAndPalette,
        OpenPalette,
        ["ctrl-p"]
    ),
    command!(
        "openSettings",
        "Open settings",
        General,
        Window,
        OpenSettings,
        ["ctrl-,"]
    ),
    command!(
        "checkForUpdates",
        "Check for updates",
        General,
        Window,
        CheckForUpdates,
        []
    ),
    command!(
        "openCollection",
        "Open collection",
        General,
        Window,
        OpenCollection,
        ["ctrl-o"]
    ),
    command!(
        "switchCollection",
        "Switch collection",
        General,
        Window,
        SwitchCollection,
        ["ctrl-shift-o"]
    ),
    command!(
        "newCollection",
        "New collection",
        General,
        Window,
        NewCollection,
        ["ctrl-alt-n"]
    ),
    command!(
        "import",
        "Import",
        General,
        Window,
        ImportFile,
        ["ctrl-alt-i"]
    ),
    command!(
        "toggleSidebar",
        "Show or hide the sidebar",
        General,
        Window,
        ToggleSidebar,
        ["ctrl-b"]
    ),
    command!(
        "toggleHistory",
        "Show the history or the requests",
        General,
        Window,
        ToggleHistory,
        ["ctrl-h"]
    ),
    command!(
        "chooseEnvironment",
        "Choose environment",
        General,
        Window,
        ChooseEnvironment,
        ["ctrl-e"]
    ),
    command!(
        "editEnvironments",
        "Edit environments",
        General,
        Window,
        EditEnvironments,
        ["ctrl-shift-e"]
    ),
    command!(
        "exportCollection",
        "Export the collection",
        General,
        Window,
        ExportCollection,
        []
    ),
    command!(
        "convertCollection",
        "Convert the collection",
        General,
        Window,
        ConvertCollection,
        []
    ),
    command!(
        "collectionSettings",
        "Collection settings",
        General,
        Window,
        CollectionSettings,
        []
    ),
    command!(
        "removeCollection",
        "Remove the collection from Butter",
        General,
        Window,
        RemoveCollection,
        []
    ),
    command!(
        "cycleAppearance",
        "Switch between system, light and dark",
        General,
        Window,
        CycleAppearance,
        []
    ),
    command!(
        "zoomIn",
        "Zoom in",
        General,
        App,
        ZoomIn,
        ["ctrl-+", "ctrl-="]
    ),
    command!("zoomOut", "Zoom out", General, App, ZoomOut, ["ctrl--"]),
    command!(
        "resetZoom",
        "Reset zoom",
        General,
        App,
        ResetZoom,
        ["ctrl-alt-0"]
    ),
    command!("quit", "Quit", General, App, Quit, ["ctrl-q"]),
    command!(
        "sendRequest",
        "Send request",
        Requests,
        WindowAndPalette,
        SendRequest,
        ["ctrl-enter"]
    ),
    command!(
        "sendSeveral",
        "Send request several times",
        Requests,
        Window,
        SendSeveral,
        ["ctrl-alt-enter"]
    ),
    command!(
        "compareEnvironments",
        "Compare two environments",
        Requests,
        Window,
        CompareEnvironments,
        ["ctrl-alt-e"]
    ),
    command!(
        "runCollection",
        "Run the collection, or the run shown",
        Requests,
        Window,
        RunCollection,
        ["ctrl-shift-enter"]
    ),
    command!(
        "runFolder",
        "Run folder",
        Requests,
        Tree,
        RunFolder,
        ["ctrl-shift-enter"]
    ),
    command!(
        "saveRequest",
        "Save",
        Requests,
        WindowAndDialogs,
        SaveRequest,
        ["ctrl-s"]
    ),
    command!(
        "newRequest",
        "New request",
        Requests,
        Window,
        NewRequest,
        ["ctrl-n"]
    ),
    command!(
        "newFolder",
        "New folder",
        Requests,
        Window,
        NewFolder,
        ["ctrl-shift-n"]
    ),
    command!(
        "focusSidebar",
        "Go to the requests",
        General,
        Window,
        FocusSidebar,
        ["ctrl-0"]
    ),
    command!(
        "showParams",
        "Show the params",
        Requests,
        Window,
        ShowParams,
        ["ctrl-1"]
    ),
    command!(
        "showBody",
        "Show the body",
        Requests,
        Window,
        ShowBody,
        ["ctrl-2"]
    ),
    command!(
        "showHeaders",
        "Show the headers",
        Requests,
        Window,
        ShowHeaders,
        ["ctrl-3"]
    ),
    command!(
        "showAuth",
        "Show the auth",
        Requests,
        Window,
        ShowAuth,
        ["ctrl-4"]
    ),
    command!(
        "showVars",
        "Show the variables",
        Requests,
        Window,
        ShowVars,
        ["ctrl-5"]
    ),
    command!(
        "showScript",
        "Show the scripts",
        Requests,
        Window,
        ShowScript,
        ["ctrl-6"]
    ),
    command!(
        "showTests",
        "Show the tests",
        Requests,
        Window,
        ShowTests,
        ["ctrl-7"]
    ),
    command!(
        "showDocs",
        "Show the docs",
        Requests,
        Window,
        ShowDocs,
        ["ctrl-8"]
    ),
    command!(
        "focusUrl",
        "Go to the URL",
        Requests,
        Window,
        FocusUrl,
        ["ctrl-l"]
    ),
    command!(
        "formatBody",
        "Format the body",
        Requests,
        Body,
        FormatBody,
        ["ctrl-shift-f"]
    ),
    command!(
        "showCompletions",
        "Show completions",
        Requests,
        CodeEditor,
        ShowCompletions,
        ["ctrl-space"]
    ),
    command!(
        "showGitPanel",
        "Open the Git panel",
        General,
        Window,
        ShowGitPanel,
        ["ctrl-shift-g"]
    ),
    command!(
        "showApiSpec",
        "Open the API spec",
        General,
        Window,
        ShowApiSpec,
        []
    ),
    command!(
        "showMockServer",
        "Open the mock server",
        General,
        Window,
        ShowMockServer,
        []
    ),
    command!(
        "toggleMockServer",
        "Start or stop the mock server",
        General,
        Window,
        ToggleMockServer,
        []
    ),
    command!(
        "commitChanges",
        "Commit",
        General,
        GitPanel,
        CommitChanges,
        ["ctrl-enter"]
    ),
    command!(
        "newExample",
        "New example",
        Requests,
        Window,
        NewExample,
        []
    ),
    command!(
        "openExampleAsRequest",
        "Open the example as a request",
        Requests,
        Window,
        OpenExampleAsRequest,
        []
    ),
    command!(
        "gitHistory",
        "Git history",
        Requests,
        Window,
        GitHistory,
        []
    ),
    command!(
        "copyAsCurl",
        "Copy as cURL",
        Requests,
        Window,
        CopyAsCurl,
        []
    ),
    command!(
        "copyAsHttpie",
        "Copy as HTTPie",
        Requests,
        Window,
        CopyAsHttpie,
        []
    ),
    command!(
        "copyAsFetch",
        "Copy as fetch (JavaScript)",
        Requests,
        Window,
        CopyAsFetch,
        []
    ),
    command!(
        "copyAsPython",
        "Copy as Python requests",
        Requests,
        Window,
        CopyAsPython,
        []
    ),
    command!(
        "copyVariables",
        "Fill in variables when copying",
        Requests,
        Window,
        ToggleCopyVariables,
        []
    ),
    command!(
        "copySecrets",
        "Include secrets in the next copy",
        Requests,
        Window,
        ToggleCopySecrets,
        []
    ),
    command!("closeTab", "Close tab", Tabs, Window, CloseTab, ["ctrl-w"]),
    command!(
        "nextTab",
        "Next tab",
        Tabs,
        Window,
        NextTab,
        ["ctrl-tab", "ctrl-pagedown"]
    ),
    command!(
        "previousTab",
        "Previous tab",
        Tabs,
        Window,
        PreviousTab,
        ["ctrl-shift-tab", "ctrl-pageup"]
    ),
    command!(
        "reopenClosedTab",
        "Reopen closed tab",
        Tabs,
        Window,
        ReopenClosedTab,
        ["ctrl-shift-t"]
    ),
    command!("goBack", "Back", Tabs, Window, GoBack, ["alt-left"]),
    command!(
        "goForward",
        "Forward",
        Tabs,
        Window,
        GoForward,
        ["alt-right"]
    ),
    command!("renameItem", "Rename", Tree, Tree, RenameItem, ["f2"]),
    command!(
        "duplicateItem",
        "Duplicate",
        Tree,
        Tree,
        DuplicateItem,
        ["ctrl-d"]
    ),
    command!("deleteItem", "Delete", Tree, Tree, DeleteItem, ["delete"]),
    command!(
        "folderSettings",
        "Folder settings",
        Tree,
        Tree,
        FolderSettings,
        []
    ),
    command!(
        "exportFolder",
        "Export folder",
        Tree,
        Tree,
        ExportFolder,
        []
    ),
    command!(
        "revealItem",
        "Show in file manager",
        Tree,
        Tree,
        RevealItem,
        []
    ),
    command!(
        "findInText",
        "Find in the response",
        Response,
        Response,
        FindInText,
        ["ctrl-f"]
    ),
    command!(
        "showPretty",
        "Show the response formatted",
        Response,
        Window,
        ShowPretty,
        ["ctrl-alt-1"]
    ),
    command!(
        "showRaw",
        "Show the raw response",
        Response,
        Window,
        ShowRaw,
        ["ctrl-alt-2"]
    ),
    command!(
        "showResponseHeaders",
        "Show the response headers",
        Response,
        Window,
        ShowResponseHeaders,
        ["ctrl-alt-3"]
    ),
    command!(
        "showTestResults",
        "Show the test results",
        Response,
        Window,
        ShowTestResults,
        ["ctrl-alt-4"]
    ),
    command!(
        "showTimeline",
        "Show the timeline",
        Response,
        Window,
        ShowTimeline,
        ["ctrl-alt-5"]
    ),
    command!(
        "compareWithLast",
        "Compare with the last send",
        Response,
        Window,
        CompareWithLast,
        ["ctrl-alt-6"]
    ),
    command!(
        "saveAsExample",
        "Save the response as an example",
        Response,
        Window,
        SaveAsExample,
        []
    ),
];

/// Keys that can't be changed: moving around, and keys that mean the same
/// everywhere.
pub(crate) fn fixed_bindings() -> Vec<KeyBinding> {
    vec![
        // Menus move with j and k as well as the arrows.
        KeyBinding::new("j", gpui_base::actions::SelectDown, Some("PopupMenu")),
        KeyBinding::new("k", gpui_base::actions::SelectUp, Some("PopupMenu")),
        KeyBinding::new("escape", CloseDialog, Some(actions::ENVIRONMENTS)),
        KeyBinding::new("escape", CloseDialog, Some(actions::SETTINGS)),
        KeyBinding::new("f3", FindNext, Some(actions::RESPONSE_TEXT)),
        KeyBinding::new("shift-f3", FindPrevious, Some(actions::RESPONSE_TEXT)),
        KeyBinding::new("escape", CloseFind, Some(actions::RESPONSE_TEXT)),
        KeyBinding::new("ctrl-c", CopySelection, Some(actions::RESPONSE_TEXT)),
        KeyBinding::new("ctrl-a", SelectAllText, Some(actions::RESPONSE_TEXT)),
        KeyBinding::new("up", SelectPrevious, Some(actions::SIDEBAR)),
        KeyBinding::new("down", SelectNext, Some(actions::SIDEBAR)),
        KeyBinding::new("shift-up", ExtendPrevious, Some(actions::SIDEBAR)),
        KeyBinding::new("shift-down", ExtendNext, Some(actions::SIDEBAR)),
        KeyBinding::new("home", SelectFirst, Some(actions::SIDEBAR)),
        KeyBinding::new("end", SelectLast, Some(actions::SIDEBAR)),
        KeyBinding::new("left", CollapseOrParent, Some(actions::SIDEBAR)),
        KeyBinding::new("right", ExpandOrChild, Some(actions::SIDEBAR)),
        KeyBinding::new("enter", ToggleFolder, Some(actions::SIDEBAR)),
        // Not in a name or a search being typed: a bound key types nothing.
        KeyBinding::new("space", ToggleFolder, Some("Sidebar && !Input")),
        KeyBinding::new("up", SelectPrevious, Some(actions::SETTINGS_NAV)),
        KeyBinding::new("down", SelectNext, Some(actions::SETTINGS_NAV)),
        KeyBinding::new("home", SelectFirst, Some(actions::SETTINGS_NAV)),
        KeyBinding::new("end", SelectLast, Some(actions::SETTINGS_NAV)),
        KeyBinding::new("up", SelectPrevious, Some(actions::RUNNER)),
        KeyBinding::new("down", SelectNext, Some(actions::RUNNER)),
        KeyBinding::new("home", SelectFirst, Some(actions::RUNNER)),
        KeyBinding::new("end", SelectLast, Some(actions::RUNNER)),
        KeyBinding::new("up", SelectPrevious, Some(actions::API_SPEC)),
        KeyBinding::new("down", SelectNext, Some(actions::API_SPEC)),
        KeyBinding::new("home", SelectFirst, Some(actions::API_SPEC)),
        KeyBinding::new("end", SelectLast, Some(actions::API_SPEC)),
        KeyBinding::new("enter", ToggleFolder, Some(actions::API_SPEC)),
        KeyBinding::new("space", ToggleChange, Some(actions::API_SPEC)),
        KeyBinding::new("up", SelectPrevious, Some(actions::MOCK)),
        KeyBinding::new("down", SelectNext, Some(actions::MOCK)),
        KeyBinding::new("home", SelectFirst, Some(actions::MOCK)),
        KeyBinding::new("end", SelectLast, Some(actions::MOCK)),
        KeyBinding::new("up", SelectPrevious, Some(actions::TOGETHER)),
        KeyBinding::new("down", SelectNext, Some(actions::TOGETHER)),
        // In a dialog, Enter runs its action, but presses a button that has
        // the focus.
        KeyBinding::new("enter", gpui::NoAction, Some("Dialog > Button")),
        KeyBinding::new("shift-up", ExtendPrevious, Some(actions::TOGETHER)),
        KeyBinding::new("shift-down", ExtendNext, Some(actions::TOGETHER)),
        KeyBinding::new("home", SelectFirst, Some(actions::TOGETHER)),
        KeyBinding::new("end", SelectLast, Some(actions::TOGETHER)),
        KeyBinding::new("enter", ToggleFolder, Some(actions::TOGETHER)),
        KeyBinding::new("up", SelectPrevious, Some(actions::COMPARE)),
        KeyBinding::new("down", SelectNext, Some(actions::COMPARE)),
        KeyBinding::new("home", SelectFirst, Some(actions::COMPARE)),
        KeyBinding::new("end", SelectLast, Some(actions::COMPARE)),
    ]
}

/// The first key `command` has now, to show beside it.
pub fn shown_key(command: &Command, cx: &App) -> Option<Keystroke> {
    let first = match cx.try_global::<UserKeys>() {
        Some(keys) => keys.keys(command).into_iter().next(),
        None => command.defaults.first().map(|k| (*k).to_owned()),
    };
    keystroke(&first?)
}

pub fn command(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// The operating system keys are spelled for.
fn os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else {
        OperatingSystem::Linux
    }
}

/// `key` in the one spelling Butter writes, such as `ctrl-shift-e`, or an
/// error saying what is wrong with it.
pub fn normalize(key: &str) -> Result<String, String> {
    let lower = key.trim().to_lowercase();
    let keystroke =
        Keystroke::parse_with_os(&lower, os()).map_err(|_| format!("“{key}” isn't a key"))?;
    if key.split_whitespace().count() > 1 {
        return Err(format!("“{key}” is more than one key"));
    }
    if is_modifier(&keystroke.key) || keystroke.key.is_empty() {
        return Err(format!("“{key}” is only a modifier"));
    }
    Ok(keystroke.unparse(os()))
}

pub fn is_modifier(key: &str) -> bool {
    matches!(
        key,
        "shift" | "control" | "alt" | "platform" | "function" | "capslock"
    )
}

/// How Butter writes a pressed key.
pub fn key_of(keystroke: &Keystroke) -> String {
    let mut keystroke = keystroke.clone();
    if let Some((_, sign)) = KEYPAD.iter().find(|(name, _)| *name == keystroke.key) {
        (*sign).clone_into(&mut keystroke.key);
    }
    keystroke.unparse(os())
}

/// The keypad's keys with a sign, as they arrive, and the sign: a shortcut
/// with the sign works with both.
const KEYPAD: [(&str, &str); 4] = [
    ("add", "+"),
    ("subtract", "-"),
    ("multiply", "*"),
    ("divide", "/"),
];

/// `key` with the keypad's key in place of its sign, if it has one.
fn on_keypad(key: &str) -> Option<String> {
    let mut keystroke = keystroke(key)?;
    let (name, _) = KEYPAD.iter().find(|(_, sign)| *sign == keystroke.key)?;
    (*name).clone_into(&mut keystroke.key);
    Some(keystroke.unparse(os()))
}

/// The keystroke a key stands for, to draw it.
pub fn keystroke(key: &str) -> Option<Keystroke> {
    Keystroke::parse_with_os(key, os()).ok()
}

/// Why `keystroke` can't be `command`'s shortcut, if it can't.
pub fn refusal(command: &Command, keystroke: &Keystroke) -> Option<&'static str> {
    let m = &keystroke.modifiers;
    let function_key = keystroke.key.len() > 1
        && keystroke.key.starts_with('f')
        && keystroke.key[1..].parse::<u8>().is_ok();
    if m.control || m.alt || m.platform || function_key || command.scope.takes_plain_keys() {
        None
    } else {
        Some("Shortcuts need Ctrl or Alt, or a function key.")
    }
}

/// The user's keys, as read from `keybindings.json`.
#[derive(Debug, Default)]
pub struct UserKeys {
    path: Option<PathBuf>,
    /// The file as read: commands' keys, and anything else that was there.
    raw: Map<String, Value>,
    writable: bool,
}

impl Global for UserKeys {}

impl UserKeys {
    /// Reads the user's keys. Problems are returned beside what could be
    /// used, so the app can still start.
    pub fn load() -> (Self, Option<SettingsError>) {
        match paths::config_dir() {
            Some(dir) => Self::load_from(&dir.join("keybindings.json")),
            None => (Self::default(), None),
        }
    }

    pub fn load_from(path: &Path) -> (Self, Option<SettingsError>) {
        let mut keys = UserKeys {
            path: Some(path.to_owned()),
            raw: Map::new(),
            writable: true,
        };
        let error = |message: String| SettingsError {
            path: path.to_owned(),
            message,
        };
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return (keys, None),
            Err(err) => {
                keys.writable = false;
                return (keys, Some(error(err.to_string())));
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => keys.raw = map,
            Ok(_) => {
                keys.writable = false;
                return (keys, Some(error("expected a JSON object".to_owned())));
            }
            Err(err) => {
                keys.writable = false;
                return (keys, Some(error(err.to_string())));
            }
        }
        let problems: Vec<String> = keys
            .raw
            .iter()
            .filter_map(|(id, value)| match command(id) {
                None => Some(format!("“{id}” isn't a command")),
                Some(_) => parse_keys(value).err().map(|e| format!("“{id}”: {e}")),
            })
            .collect();
        let problem = (!problems.is_empty()).then(|| error(problems.join("; ")));
        (keys, problem)
    }

    /// The keys of `command`: the user's when they changed them and they
    /// can be read, otherwise the defaults.
    pub fn keys(&self, command: &Command) -> Vec<String> {
        self.raw
            .get(command.id)
            .and_then(|v| parse_keys(v).ok())
            .unwrap_or_else(|| command.defaults.iter().map(|k| (*k).to_owned()).collect())
    }

    /// Whether the user changed `command`'s keys.
    pub fn is_changed(&self, command: &Command) -> bool {
        let defaults: Vec<String> = command.defaults.iter().map(|k| (*k).to_owned()).collect();
        self.keys(command) != defaults
    }

    pub fn any_changed(&self) -> bool {
        COMMANDS.iter().any(|c| self.is_changed(c))
    }

    /// Gives `command` exactly `keys`; the defaults stop being stored.
    pub fn set(&mut self, command: &Command, keys: &[String]) {
        if keys
            .iter()
            .map(String::as_str)
            .eq(command.defaults.iter().copied())
        {
            self.raw.remove(command.id);
            return;
        }
        let value = match keys {
            [] => Value::Null,
            [one] => Value::String(one.clone()),
            many => Value::Array(many.iter().cloned().map(Value::String).collect()),
        };
        self.raw.insert(command.id.to_owned(), value);
    }

    pub fn reset(&mut self, command: &Command) {
        self.raw.remove(command.id);
    }

    pub fn reset_all(&mut self) {
        for command in COMMANDS {
            self.raw.remove(command.id);
        }
    }

    /// Makes `key` `command`'s only shortcut. Any other command that had
    /// it loses it, and is returned so the person can be told.
    pub fn assign(&mut self, command: &Command, key: &str) -> Vec<&'static Command> {
        let mut lost = Vec::new();
        for other in COMMANDS.iter().filter(|c| c.id != command.id) {
            let keys = self.keys(other);
            if keys.iter().any(|k| k == key) {
                let kept: Vec<String> = keys.into_iter().filter(|k| k != key).collect();
                self.set(other, &kept);
                lost.push(other);
            }
        }
        self.set(command, &[key.to_owned()]);
        lost
    }

    /// Whether changes can be saved: false when the file was there but
    /// couldn't be read, so it isn't overwritten.
    pub fn is_writable(&self) -> bool {
        self.writable
    }

    /// Where the file is, when there is a settings folder.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Writes the file. Without changes left it holds `{}`, which reads the
    /// same as no file at all.
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = self.path.as_ref().filter(|_| self.writable) else {
            return Ok(());
        };
        let mut text = serde_json::to_string_pretty(&self.raw).map_err(io::Error::other)?;
        text.push('\n');
        paths::write_atomic(path, text.as_bytes())
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label)
    }
}

/// A command's keys from the file: one key, a list, or none.
fn parse_keys(value: &Value) -> Result<Vec<String>, String> {
    let keys: Vec<&str> = match value {
        Value::Null => Vec::new(),
        Value::String(key) => vec![key],
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().ok_or("keys must be text"))
            .collect::<Result<_, _>>()?,
        _ => return Err("expected a key, a list of keys or null".to_owned()),
    };
    keys.into_iter().map(normalize).collect()
}

/// Binds Butter's shortcuts again from the user's keys, leaving the
/// toolkit's own (text fields, menus) as they are.
pub fn apply(cx: &mut App) {
    let keymap = cx.key_bindings();
    let others: Vec<KeyBinding> = keymap
        .borrow()
        .bindings()
        .filter(|b| !b.action().name().starts_with("butter::"))
        .cloned()
        .collect();
    let mut ours = fixed_bindings();
    let keys = cx.try_global::<UserKeys>();
    for command in COMMANDS {
        let list = keys.map_or_else(
            || command.defaults.iter().map(|k| (*k).to_owned()).collect(),
            |k| k.keys(command),
        );
        let keypad: Vec<String> = list.iter().filter_map(|key| on_keypad(key)).collect();
        for key in list.into_iter().chain(keypad) {
            for context in command.scope.contexts() {
                let predicate = context
                    .and_then(|c| KeyBindingContextPredicate::parse(c).ok())
                    .map(Rc::new);
                match KeyBinding::load(&key, (command.action)(), predicate, false, None, cx) {
                    Ok(binding) => ours.push(binding),
                    Err(err) => log::warn!("can't bind {key} to {}: {err}", command.id),
                }
            }
        }
    }
    cx.clear_key_bindings();
    cx.bind_keys(others);
    cx.bind_keys(ours);
}

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;

    fn file(contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keybindings.json");
        fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn every_default_key_reads_back_the_same() {
        let mut ids = std::collections::HashSet::new();
        for command in COMMANDS {
            assert!(ids.insert(command.id), "{} twice", command.id);
            for key in command.defaults {
                assert_eq!(normalize(key).as_deref(), Ok(*key), "{}", command.id);
            }
        }
    }

    #[test]
    fn the_keypad_has_the_same_shortcuts() {
        assert_eq!(on_keypad("ctrl-+").as_deref(), Some("ctrl-add"));
        assert_eq!(on_keypad("ctrl--").as_deref(), Some("ctrl-subtract"));
        assert_eq!(on_keypad("ctrl-="), None);
        for (pressed, written) in [("ctrl-add", "ctrl-+"), ("ctrl-subtract", "ctrl--")] {
            assert_eq!(key_of(&keystroke(pressed).unwrap()), written);
        }
    }

    #[test]
    fn no_two_commands_share_a_default_key() {
        // A key can mean one thing in the window and another where a
        // narrower part has focus, as Ctrl+Enter sends a request but
        // commits in the Git panel: the narrower part wins there. Within
        // one scope, a key means one thing.
        let mut seen = std::collections::HashMap::new();
        for command in COMMANDS {
            for key in command.defaults {
                if let Some(other) = seen.insert((*key, command.scope), command.id) {
                    panic!("{key} is both {other} and {}", command.id);
                }
            }
        }
    }

    #[test]
    fn changed_keys_are_read_and_the_rest_stay_default() {
        let (_dir, path) = file(r#"{ "closeTab": "Ctrl-F4", "quit": null, "nextTab": ["alt-]"] }"#);
        let (keys, problem) = UserKeys::load_from(&path);
        assert!(problem.is_none(), "{problem:?}");
        let get = |id: &str| keys.keys(command(id).unwrap());
        assert_eq!(get("closeTab"), ["ctrl-f4"]);
        assert_eq!(get("quit"), Vec::<String>::new());
        assert_eq!(get("nextTab"), ["alt-]"]);
        assert_eq!(get("saveRequest"), ["ctrl-s"]);
        assert!(keys.is_changed(command("quit").unwrap()));
        assert!(!keys.is_changed(command("saveRequest").unwrap()));
    }

    #[test]
    fn bad_entries_are_reported_and_ignored() {
        let (_dir, path) = file(r#"{ "closeTab": "ctrl-", "fly": "ctrl-k", "quit": 4 }"#);
        let (keys, problem) = UserKeys::load_from(&path);
        let message = problem.unwrap().message;
        assert!(message.contains("“fly” isn't a command"), "{message}");
        assert!(message.contains("“closeTab”"), "{message}");
        assert!(message.contains("“quit”"), "{message}");
        assert_eq!(keys.keys(command("closeTab").unwrap()), ["ctrl-w"]);
    }

    #[test]
    fn a_taken_key_moves_and_the_old_owner_is_named() {
        let mut keys = UserKeys::default();
        let close = command("closeTab").unwrap();
        let lost = keys.assign(close, "ctrl-d");
        assert_eq!(
            lost.iter().map(|c| c.id).collect::<Vec<_>>(),
            ["duplicateItem"]
        );
        assert_eq!(keys.keys(close), ["ctrl-d"]);
        assert_eq!(
            keys.keys(command("duplicateItem").unwrap()),
            Vec::<String>::new()
        );
        // Giving a command its default back stops storing it.
        keys.assign(close, "ctrl-w");
        assert!(!keys.is_changed(close));
    }

    #[test]
    fn only_changes_are_saved_and_other_keys_survive() {
        let (_dir, path) = file(r#"{ "note": "mine" }"#);
        let (mut keys, problem) = UserKeys::load_from(&path);
        assert!(problem.unwrap().message.contains("“note”"));
        keys.assign(command("closeTab").unwrap(), "ctrl-f4");
        keys.save().unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({ "closeTab": "ctrl-f4", "note": "mine" })
        );
        keys.reset_all();
        keys.save().unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved, serde_json::json!({ "note": "mine" }));
    }

    #[test]
    fn plain_keys_only_in_the_tree() {
        let plain = Keystroke::parse("x").unwrap();
        let f5 = Keystroke::parse("f5").unwrap();
        let ctrl = Keystroke::parse("ctrl-x").unwrap();
        let send = command("sendRequest").unwrap();
        assert!(refusal(send, &plain).is_some());
        assert!(refusal(send, &f5).is_none());
        assert!(refusal(send, &ctrl).is_none());
        assert!(refusal(command("renameItem").unwrap(), &plain).is_none());
    }
}
