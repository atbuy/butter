//! What the command palette offers in this window, and running what is
//! chosen there.
//!
//! A command does here what its shortcut or menu item does. Those of the tree
//! act on what is selected there when the palette is opened from the tree,
//! and otherwise on the request or folder shown.

use std::path::Path;

use butter_core::collection::Node;
use butter_core::snippet::Language;
use gpui::{App, Context, Entity, Focusable as _, SharedString, Window};
use gpui_component::WindowExt as _;

use super::{Open, Screen, Workspace};
use crate::actions::{
    DeleteItem, DuplicateItem, ExportFolder, FolderSettings, OpenPalette, RenameItem, RevealItem,
    RunFolder,
};
use crate::examples;
use crate::flight::Target as SendTarget;
use crate::keymap::{COMMANDS, Command};
use crate::palette::{self, Area, Offer, Opened, Palette, PaletteEvent, Setup};
use crate::request_view::{RequestView, Section};
use crate::response_panel::ResponsePanel;
use crate::sidebar::Target;

/// The icon beside a command: the one its menu item or button has.
fn icon(id: &str) -> &'static str {
    match id {
        "sendRequest" | "sendSeveral" | "runCollection" | "runFolder" => "icons/play.svg",
        "compareEnvironments" | "compareWithLast" => "icons/diff.svg",
        "copyAsCurl" | "copyAsHttpie" | "copyAsFetch" | "copyAsPython" | "duplicateItem" => {
            "icons/copy.svg"
        }
        "saveAsExample" | "newExample" => "icons/bookmark.svg",
        "gitHistory" | "commitChanges" => "icons/git-commit-horizontal.svg",
        "showGitPanel" => "icons/git-branch.svg",
        "showApiSpec" => "icons/file-code.svg",
        "renameItem" => "icons/pencil.svg",
        "deleteItem" => "icons/trash.svg",
        "revealItem" | "openCollection" | "switchCollection" => "icons/folder-open.svg",
        "folderSettings" | "collectionSettings" | "editEnvironments" => "icons/settings-2.svg",
        "openSettings" => "icons/settings.svg",
        "newRequest" | "newCollection" => "icons/plus.svg",
        "newFolder" => "icons/folder-plus.svg",
        "import" | "checkForUpdates" => "icons/download.svg",
        "exportCollection" | "exportFolder" => "icons/upload.svg",
        "convertCollection" => "icons/refresh-cw.svg",
        "chooseEnvironment" => "icons/environment.svg",
        "cycleAppearance" => "icons/sun-moon.svg",
        "toggleHistory" => "icons/history.svg",
        "findInText" => "icons/search.svg",
        "quit" => "icons/circle-x.svg",
        "copyVariables" | "copySecrets" | "formatBody" | "showCompletions" => "icons/code.svg",
        _ => "icons/panel-top.svg",
    }
}

/// The section of a request or its settings a command shows.
fn section(id: &str) -> Option<Section> {
    Some(match id {
        "showParams" => Section::Params,
        "showBody" => Section::Body,
        "showHeaders" => Section::Headers,
        "showAuth" => Section::Auth,
        "showVars" => Section::Vars,
        "showScript" => Section::Script,
        "showTests" => Section::Tests,
        "showDocs" => Section::Docs,
        _ => return None,
    })
}

/// What decides which commands can run.
struct State {
    /// The commands the focus alone makes possible, such as Commit in the
    /// Git panel.
    here: Vec<&'static str>,
    target: Option<Target>,
    /// Whether the tab shown is of the target.
    tab_is_target: bool,
}

impl Workspace {
    pub(super) fn on_open_palette(
        &mut self,
        _: &OpenPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let setup = self.palette_setup(window, cx);
        let palette = palette::open_dialog(setup, window, cx);
        self.palette = Some((
            palette.downgrade(),
            cx.subscribe_in(&palette, window, Self::on_palette_event),
        ));
    }

    #[cfg(test)]
    pub(super) fn palette(&self) -> Option<Entity<Palette>> {
        self.palette.as_ref()?.0.upgrade()
    }

    fn palette_setup(&self, window: &Window, cx: &Context<Self>) -> Setup {
        let here = COMMANDS
            .iter()
            .filter(|c| matches!(c.id, "commitChanges" | "showCompletions"))
            .filter(|c| window.is_action_available(&*c.action(), cx))
            .map(|c| c.id)
            .collect();
        let Screen::Collection(open) = &self.screen else {
            let state = State {
                here,
                target: None,
                tab_is_target: false,
            };
            return Setup {
                opened: None,
                target: None,
                tab: SharedString::default(),
                offers: offers(&state, None, cx),
            };
        };
        let editor = open.editor.read(cx);
        let shown = editor
            .active_request(cx)
            .or_else(|| editor.shown_in_tree(cx));
        let shown = shown.and_then(|path| match open.collection.find(&path) {
            _ if examples::find(&open.collection, &path).is_some() => Some(Target::Example(path)),
            Some(Node::Request(_)) => Some(Target::Request(path)),
            Some(Node::Folder(_)) => Some(Target::Folder(path)),
            None => None,
        });
        let sidebar = open.sidebar.read(cx);
        let in_tree = self.sidebar_open
            && !open.showing_history
            && sidebar.focus_handle(cx).contains_focused(window, cx);
        let selected = if in_tree { sidebar.target() } else { None };
        let target = selected.or_else(|| shown.clone());
        let state = State {
            here,
            tab_is_target: target.is_some() && target == shown,
            target: target.clone(),
        };
        // As a new request made from here is put: beside what is selected.
        let new_in = sidebar.target_dir();
        Setup {
            offers: offers(&state, Some(open), cx),
            target,
            tab: editor
                .active_tab()
                .map_or_else(SharedString::default, |tab| tab.name(cx).into()),
            opened: Some(Opened {
                collection: open.collection.clone(),
                session: open.session.clone(),
                editor: open.editor.clone(),
                new_in,
            }),
        }
    }

    fn on_palette_event(
        &mut self,
        _: &Entity<Palette>,
        event: &PaletteEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The target as it was when the palette opened: closing it gives the
        // focus back, and what was selected hasn't changed.
        window.close_dialog(cx);
        self.palette = None;
        match event {
            PaletteEvent::Open(path) => self.open_from_palette(path, false, window, cx),
            PaletteEvent::Send(path) => self.open_from_palette(path, true, window, cx),
            PaletteEvent::CopyAsCurl(path) => {
                self.copy_as(Language::Curl, Some(path.clone()), window, cx);
            }
            PaletteEvent::Create(name) => {
                if let Screen::Collection(open) = &mut self.screen {
                    self.sidebar_open = true;
                    open.showing_history = false;
                    open.sidebar.update(cx, |sidebar, cx| {
                        sidebar.new_request_named(name.clone(), cx);
                    });
                    cx.notify();
                }
            }
            PaletteEvent::Run { command, target } => {
                self.run_command(command, target.as_ref(), window, cx);
            }
        }
    }

    /// Shows the request at `path` with the focus on it, and sends it when
    /// asked to.
    fn open_from_palette(
        &mut self,
        path: &Path,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_editor(cx, |editor, cx| editor.open(path, true, window, cx));
        let Screen::Collection(open) = &self.screen else {
            return;
        };
        let Some(view) = open.editor.read(cx).active_view().cloned() else {
            return;
        };
        window.focus(&view.focus_handle(cx), cx);
        if send && view.read(cx).path() == path {
            view.update(cx, |view, cx| view.request_send(window, cx));
        }
    }

    fn run_command(
        &mut self,
        command: &'static Command,
        target: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.run_on_target(command.id, target, window, cx) {
            return;
        }
        if let Screen::Collection(open) = &self.screen
            && let Some(view) = open.editor.read(cx).active_view().cloned()
        {
            match command.id {
                "formatBody" => {
                    view.update(cx, |view, cx| view.format_body(window, cx));
                    return;
                }
                "findInText" => {
                    let response = view.read(cx).response();
                    response.update(cx, |r, cx| r.open_find(window, cx));
                    return;
                }
                _ => {}
            }
        }
        // As its shortcut would, once this is done. The ones that need the
        // focus where it was have it back by then.
        let action = command.action();
        let root = self.focus.clone();
        let needs_focus = matches!(command.id, "commitChanges" | "showCompletions");
        window.defer(cx, move |window, cx| {
            if needs_focus {
                window.dispatch_action(action, cx);
            } else {
                root.dispatch_action(&*action, window, cx);
            }
        });
    }

    /// Runs a command about a request or folder on `target`. Returns whether
    /// it was one.
    fn run_on_target(
        &mut self,
        id: &str,
        target: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let (Some(language), Some(Target::Request(path))) = (palette::copy_language(id), target)
        {
            self.copy_as(language, Some(path.clone()), window, cx);
            return true;
        }
        match (id, target) {
            ("sendRequest", Some(Target::Request(path))) => {
                self.open_from_palette(path, true, window, cx);
            }
            ("sendRequest", Some(Target::Several(paths))) => {
                let group = paths
                    .iter()
                    .map(|p| SendTarget::new(p.clone(), 1))
                    .collect();
                self.with_editor(cx, |editor, cx| {
                    editor.request_send_together(group, None, window, cx);
                });
            }
            ("sendSeveral", Some(Target::Request(path))) => {
                self.with_editor(cx, |editor, cx| editor.ask_how_many(path, window, cx));
            }
            ("compareEnvironments", Some(Target::Request(path))) => {
                self.with_editor(cx, |editor, cx| {
                    editor.ask_which_environments(path, window, cx);
                });
            }
            ("newExample", Some(Target::Request(path))) => self.new_example(path, window, cx),
            ("newExample", Some(Target::Example(path))) => {
                if let Some((request, _)) = examples::parse(path) {
                    self.new_example(request, window, cx);
                }
            }
            ("openExampleAsRequest", Some(Target::Example(path))) => {
                self.with_editor(cx, |editor, cx| {
                    editor.open_example_as_request(path, window, cx);
                });
            }
            ("gitHistory", Some(Target::Request(path))) => {
                self.git_history(Some(path.clone()), window, cx);
            }
            (
                "renameItem" | "duplicateItem" | "deleteItem" | "revealItem" | "runFolder"
                | "folderSettings" | "exportFolder",
                Some(
                    Target::Request(path)
                    | Target::Folder(path)
                    | Target::Example(path)
                    | Target::Broken(path),
                ),
            ) => self.run_in_tree(id, path, window, cx),
            _ => return false,
        }
        true
    }

    /// Runs a command of the tree on the item at `path`, selected first.
    fn run_in_tree(&mut self, id: &str, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Collection(open) = &mut self.screen else {
            return;
        };
        // What changes in the tree is seen there.
        if matches!(id, "renameItem" | "duplicateItem" | "deleteItem") {
            self.sidebar_open = true;
            open.showing_history = false;
        }
        open.sidebar.update(cx, |sidebar, cx| {
            sidebar.show(path, cx);
            match id {
                "renameItem" => sidebar.on_rename(&RenameItem, window, cx),
                "duplicateItem" => sidebar.on_duplicate(&DuplicateItem, window, cx),
                "deleteItem" => sidebar.on_delete(&DeleteItem, window, cx),
                "revealItem" => sidebar.on_reveal(&RevealItem, window, cx),
                "runFolder" => sidebar.on_run_folder(&RunFolder, window, cx),
                "folderSettings" => sidebar.on_folder_settings(&FolderSettings, window, cx),
                "exportFolder" => sidebar.on_export_folder(&ExportFolder, window, cx),
                _ => {}
            }
        });
        cx.notify();
    }
}

/// The commands that can run now, those about the target first.
fn offers(state: &State, open: Option<&Open>, cx: &App) -> Vec<Offer> {
    let mut offers: Vec<Offer> = COMMANDS
        .iter()
        .filter_map(|command| {
            let (area, label) = match open {
                Some(open) => offer(command, state, open, cx)?,
                None => (start_screen(command.id)?, None),
            };
            let choices = crate::copy_code::choices(cx);
            Some(Offer {
                command,
                label: label.unwrap_or_else(|| command.label.into()),
                area,
                icon: icon(command.id),
                on: match command.id {
                    "copyVariables" => Some(choices.fill_variables),
                    "copySecrets" => Some(choices.secrets_once),
                    _ => None,
                },
            })
        })
        .collect();
    // What is done most, first; the rest as the shortcuts are listed.
    let first = [
        "sendRequest",
        "openExampleAsRequest",
        "copyAsCurl",
        "copyAsHttpie",
        "copyAsFetch",
        "copyAsPython",
        "newExample",
        "gitHistory",
        "runFolder",
        "folderSettings",
        "exportFolder",
        "renameItem",
        "duplicateItem",
        "revealItem",
        "deleteItem",
    ];
    offers.sort_by_key(|o| {
        let place = first.iter().position(|id| *id == o.command.id);
        let last = first.len() + usize::from(o.command.id == "quit");
        place.unwrap_or(last)
    });
    offers
}

/// Where `command` is listed, and under which name when not its own;
/// `None` when it would do nothing now.
#[allow(
    clippy::too_many_lines,
    reason = "one line or two for each command, side by side"
)]
fn offer(
    command: &Command,
    state: &State,
    open: &Open,
    cx: &App,
) -> Option<(Area, Option<SharedString>)> {
    let editor = open.editor.read(cx);
    let on_request = matches!(state.target, Some(Target::Request(_)));
    let on_folder = matches!(state.target, Some(Target::Folder(_)));
    let on_example = matches!(state.target, Some(Target::Example(_)));
    let tab = if state.tab_is_target {
        Area::Target
    } else {
        Area::Tab
    };
    let view = editor.active_view().map(|view| view.read(cx));
    let response = view.map(RequestView::response);
    let response = response.as_ref().map(|r| r.read(cx));
    let (back, forward, reopen) = editor.can_travel();
    let (area, possible) = match command.id {
        "sendRequest" => {
            let label = match &state.target {
                Some(Target::Request(_)) => None,
                Some(Target::Several(paths)) if paths.len() == 2 => Some("Send and compare".into()),
                Some(Target::Several(_)) => Some("Send together".into()),
                _ if editor.active_results().is_some() => {
                    return Some((tab, Some("Send again".into())));
                }
                _ => return None,
            };
            return Some((Area::Target, label));
        }
        "sendSeveral" | "copyAsCurl" | "copyAsHttpie" | "copyAsFetch" | "copyAsPython"
        | "copyVariables" => (Area::Target, on_request),
        "newExample" => (Area::Target, on_request || on_example),
        "copySecrets" => (
            Area::Target,
            on_request && crate::copy_code::choices(cx).fill_variables,
        ),
        "compareEnvironments" => (
            Area::Target,
            on_request && !open.collection.environments.is_empty(),
        ),
        "gitHistory" => (Area::Target, on_request && open.git.is_some()),
        "openExampleAsRequest" => (Area::Target, on_example),
        "renameItem" | "duplicateItem" | "deleteItem" => {
            (Area::Target, on_request || on_folder || on_example)
        }
        "revealItem" => (
            Area::Target,
            on_request
                || on_folder
                || on_example
                || matches!(state.target, Some(Target::Broken(_))),
        ),
        "runFolder" | "folderSettings" | "exportFolder" => (Area::Target, on_folder),
        "saveRequest" => (tab, editor.active_tab().is_some_and(|t| t.is_dirty(cx))),
        "focusUrl" => (tab, view.is_some() || editor.active_example().is_some()),
        "formatBody" => (tab, view.is_some_and(|v| v.can_format_body(cx))),
        "findInText" => (tab, response.is_some_and(ResponsePanel::can_find)),
        "compareWithLast" => (
            tab,
            response.is_some_and(ResponsePanel::can_compare_with_last),
        ),
        "saveAsExample" => (tab, response.is_some_and(ResponsePanel::can_save_example)),
        "showPretty" | "showRaw" | "showResponseHeaders" | "showTestResults" | "showTimeline" => {
            (tab, response.is_some_and(|r| r.exchange().is_some()))
        }
        "commitChanges" | "showCompletions" => (tab, state.here.contains(&command.id)),
        "closeTab" => (Area::App, editor.active_tab().is_some()),
        "nextTab" | "previousTab" => (Area::App, editor.tab_count() > 1),
        "reopenClosedTab" => (Area::App, reopen),
        "goBack" => (Area::App, back),
        "goForward" => (Area::App, forward),
        "newRequest" | "newFolder" | "exportCollection" | "convertCollection"
        | "collectionSettings" | "runCollection" | "editEnvironments" | "switchCollection" => {
            (Area::Collection, true)
        }
        "chooseEnvironment" => (Area::Collection, !open.collection.environments.is_empty()),
        "showGitPanel" => (Area::Collection, open.git.is_some()),
        "showApiSpec" => {
            let specs = open.session.read(cx).specs();
            (Area::Collection, specs.is_some_and(|s| !s.is_empty()))
        }
        "toggleSidebar" | "toggleHistory" | "focusSidebar" => (Area::App, true),
        id => {
            if let Some(section) = section(id) {
                let settings = editor.active_settings();
                let has = view.is_some()
                    || settings.is_some_and(|s| s.read(cx).has_section(section.label(), cx));
                (tab, has)
            } else {
                (start_screen(id)?, true)
            }
        }
    };
    possible.then_some((area, None))
}

/// The commands that need no collection.
fn start_screen(id: &str) -> Option<Area> {
    matches!(
        id,
        "openSettings"
            | "checkForUpdates"
            | "openCollection"
            | "newCollection"
            | "import"
            | "cycleAppearance"
            | "quit"
    )
    .then_some(Area::App)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_bundled() {
        for command in COMMANDS {
            let path = icon(command.id);
            let found = gpui::AssetSource::load(&crate::assets::Assets, path);
            assert!(
                found.is_ok_and(|f| f.is_some()),
                "{path} for {}",
                command.id
            );
        }
    }
}
