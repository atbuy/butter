//! The open requests and settings: their tabs, which one is shown, and
//! history.
//!
//! Three ways to work, from the `tabMode` setting:
//!
//! - **Tabs**: every request opened gets a tab.
//! - **Preview**: a single click shows a request in a preview tab, drawn in
//!   italics, that the next single click replaces. Editing it, a double click,
//!   or Enter keeps it.
//! - **None**: one request at a time, with Back and Forward. Requests with
//!   unsaved edits stay open out of sight, so nothing is lost by moving on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Node, RequestFile};
use butter_core::git::Repo;
use butter_core::model::{ExampleRequest, Method, Request};
use butter_core::sending::{Owner, Spot};
use butter_core::specification::sync::Undo;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, MouseButton, MouseUpEvent, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::agent_view::{AgentView, AgentViewEvent, Shown as ShownAgent};
use crate::agents_bar::AgentsBar;
use crate::api_spec_view::{self, ApiSpecEvent, ApiSpecView, Wanted};
use crate::example_view::{ExampleView, ExampleViewEvent};
use crate::examples;
use crate::flight::Target;
use crate::git_history::{self, GitHistoryEvent, GitHistoryView};
use crate::git_panel::{self, GitPanel, GitPanelEvent};
use crate::history_view::{self, HistoryView, HistoryViewEvent};
use crate::mock_server::MockServer;
use crate::mock_view::{self, MockView, MockViewEvent};
use crate::request_view::{RequestView, RequestViewEvent};
use crate::response_panel::SentTo;
use crate::runner_view::{self, RunnerEvent, RunnerView};
use crate::session::Session;
use crate::settings::TabMode;
use crate::settings_view::{
    Section, SettingsView, SettingsViewEvent, settings_dir, settings_of, settings_path,
};
use crate::sidebar::{method_label, sentence};
use crate::theme;
use crate::toast::Toast;
use crate::together_view::{Group, LastTwo, TogetherEvent, TogetherView};
use crate::ui;
use crate::var_scope::{CollectionVars, VarScope};

pub const TAB_BAR_HEIGHT: f32 = 36.0;
/// How many closed tabs Ctrl+Shift+T can bring back.
const CLOSED_LIMIT: usize = 20;
/// How far Back can go.
const HISTORY_LIMIT: usize = 100;

pub enum EditorEvent {
    /// Another request or folder is shown, or none.
    Shown(Option<PathBuf>),
    Notice(String),
    /// The Git panel changed the repository.
    GitChanged,
    /// The collection's files were changed: read them again.
    FilesChanged,
    /// Something was chosen on the page of what an agent did or asks.
    Agent(AgentViewEvent),
    /// A response was saved as the example that goes by this path.
    ExampleSaved(PathBuf),
}

/// What a tab shows: a request, the settings of a folder or of the
/// collection, a saved example, or a request sent earlier. The first three
/// are in the collection's files and saved the same way; a sent request is
/// only looked at.
#[derive(Clone, PartialEq)]
pub enum TabView {
    Request(Entity<RequestView>),
    Settings(Entity<SettingsView>),
    History(Entity<HistoryView>),
    Git(Entity<GitHistoryView>),
    GitPanel(Entity<GitPanel>),
    Spec(Entity<ApiSpecView>),
    Mock(Entity<MockView>),
    Runner(Entity<RunnerView>),
    Together(Entity<TogetherView>),
    Example(Entity<ExampleView>),
    Agent(Entity<AgentView>),
}

impl TabView {
    /// The file, relative to the collection root. A folder's settings file
    /// may not exist yet.
    pub fn path(&self, cx: &App) -> PathBuf {
        match self {
            TabView::Request(view) => view.read(cx).path().to_owned(),
            TabView::Settings(view) => view.read(cx).path(),
            TabView::History(view) => history_view::tab_path(view.read(cx).id()),
            TabView::Git(view) => git_history::tab_path(view.read(cx).request_path()),
            TabView::GitPanel(_) => PathBuf::from(git_panel::TAB_PATH),
            TabView::Spec(view) => api_spec_view::tab_path(view.read(cx).dir()),
            TabView::Mock(_) => PathBuf::from(mock_view::TAB_PATH),
            TabView::Runner(view) => view.read(cx).path(),
            TabView::Together(view) => view.read(cx).path(),
            TabView::Example(view) => view.read(cx).path(),
            TabView::Agent(view) => view.read(cx).shown().tab_path(),
        }
    }

    /// What to select in the tree while the tab is shown.
    fn tree_path(&self, cx: &App) -> Option<PathBuf> {
        match self {
            TabView::Request(view) => Some(view.read(cx).path().to_owned()),
            TabView::Settings(view) => {
                let view = view.read(cx);
                (!view.is_collection()).then(|| view.dir().to_owned())
            }
            TabView::History(_)
            | TabView::GitPanel(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => None,
            TabView::Spec(view) => Some(api_spec_view::tab_path(view.read(cx).dir())),
            TabView::Mock(_) => Some(PathBuf::from(mock_view::TAB_PATH)),
            TabView::Git(view) => Some(view.read(cx).request_path().to_owned()),
            TabView::Example(view) => Some(view.read(cx).path()),
        }
    }

    pub fn name(&self, cx: &App) -> String {
        match self {
            TabView::Request(view) => view.read(cx).name().to_owned(),
            TabView::Settings(view) => view.read(cx).name().to_owned(),
            TabView::History(view) => view.read(cx).name().to_owned(),
            TabView::Git(view) => view.read(cx).name().to_owned(),
            TabView::GitPanel(_) => "Git".to_owned(),
            TabView::Spec(view) => view.read(cx).name(),
            TabView::Mock(_) => "Mock server".to_owned(),
            TabView::Runner(view) => format!("Run · {}", view.read(cx).name()),
            TabView::Together(view) => view.read(cx).name(),
            TabView::Example(view) => view.read(cx).name().to_owned(),
            TabView::Agent(view) => view.read(cx).name().to_owned(),
        }
    }

    /// What takes the keys while the tab is shown and nothing in it has the
    /// focus.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            TabView::Request(view) => view.focus_handle(cx),
            TabView::Settings(view) => view.focus_handle(cx),
            TabView::History(view) => view.focus_handle(cx),
            TabView::Git(view) => view.focus_handle(cx),
            TabView::GitPanel(view) => view.focus_handle(cx),
            TabView::Spec(view) => view.focus_handle(cx),
            TabView::Mock(view) => view.focus_handle(cx),
            TabView::Runner(view) => view.focus_handle(cx),
            TabView::Together(view) => view.focus_handle(cx),
            TabView::Example(view) => view.focus_handle(cx),
            TabView::Agent(view) => view.focus_handle(cx),
        }
    }

    /// The question asked before closing it with unsaved edits.
    pub fn save_question(&self, cx: &App) -> String {
        match self {
            TabView::Request(view) => format!("Save changes to “{}”?", view.read(cx).name()),
            TabView::Example(view) => {
                format!("Save changes to the example “{}”?", view.read(cx).name())
            }
            TabView::Settings(view) if view.read(cx).is_collection() => {
                "Save changes to the collection settings?".to_owned()
            }
            TabView::Settings(view) => {
                format!(
                    "Save changes to the settings of “{}”?",
                    view.read(cx).name()
                )
            }
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => String::new(),
        }
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        match self {
            TabView::Request(view) => view.read(cx).is_dirty(),
            TabView::Settings(view) => view.read(cx).is_dirty(),
            TabView::Example(view) => view.read(cx).is_dirty(cx),
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => false,
        }
    }

    /// Whether it stays open out of sight when there are no tabs: with
    /// unsaved edits, a request on its way, or results to come back to.
    fn stays(&self, cx: &App) -> bool {
        match self {
            TabView::Request(view) => view.read(cx).is_dirty() || view.read(cx).is_sending(),
            TabView::Together(_) => true,
            view => view.is_dirty(cx),
        }
    }

    pub fn save(&self, cx: &mut App) -> Task<bool> {
        match self {
            TabView::Request(view) => view.update(cx, RequestView::save),
            TabView::Settings(view) => view.update(cx, SettingsView::save),
            TabView::Example(view) => view.update(cx, ExampleView::save),
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => Task::ready(true),
        }
    }

    pub fn revert(&self, window: &mut Window, cx: &mut App) {
        match self {
            TabView::Request(view) => view.update(cx, |view, cx| view.revert(window, cx)),
            TabView::Settings(view) => view.update(cx, |view, cx| view.revert(window, cx)),
            TabView::Example(view) => view.update(cx, |view, cx| view.revert(window, cx)),
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => {}
        }
    }

    fn set_path(&self, path: PathBuf, cx: &mut App) {
        match self {
            TabView::Request(view) => view.update(cx, |view, cx| view.set_path(path, cx)),
            TabView::Settings(view) => view.update(cx, |view, cx| view.set_path(&path, cx)),
            TabView::Example(view) => view.update(cx, |view, cx| view.set_path(&path, cx)),
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => {}
        }
    }

    fn set_collection_vars(&self, vars: Arc<CollectionVars>, cx: &mut App) {
        match self {
            TabView::Request(view) => {
                view.update(cx, |view, cx| view.set_collection_vars(vars, cx));
            }
            TabView::Settings(view) => {
                view.update(cx, |view, cx| view.set_collection_vars(vars, cx));
            }
            TabView::Example(view) => {
                view.update(cx, |view, cx| view.set_collection_vars(vars, cx));
            }
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => {}
        }
    }

    fn set_missing(&self, cx: &mut App) {
        match self {
            TabView::Request(view) => view.update(cx, RequestView::set_missing),
            TabView::Settings(view) => view.update(cx, SettingsView::set_missing),
            TabView::Example(view) => view.update(cx, ExampleView::set_missing),
            TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_) => {}
        }
    }

    fn element(&self) -> AnyElement {
        match self {
            TabView::Request(view) => view.clone().into_any_element(),
            TabView::Settings(view) => view.clone().into_any_element(),
            TabView::History(view) => view.clone().into_any_element(),
            TabView::Git(view) => view.clone().into_any_element(),
            TabView::GitPanel(view) => view.clone().into_any_element(),
            TabView::Spec(view) => view.clone().into_any_element(),
            TabView::Mock(view) => view.clone().into_any_element(),
            TabView::Runner(view) => view.clone().into_any_element(),
            TabView::Together(view) => view.clone().into_any_element(),
            TabView::Example(view) => view.clone().into_any_element(),
            TabView::Agent(view) => view.clone().into_any_element(),
        }
    }
}

struct OpenTab {
    view: TabView,
    /// Replaced by the next request previewed.
    preview: bool,
    _subscription: Subscription,
}

pub struct Editor {
    /// How many times a request was last sent with "Send several…".
    several: usize,
    collection: Arc<Collection>,
    /// What the collection gives every request's variables.
    vars: Arc<CollectionVars>,
    /// The chosen environment and captured values, for every request.
    session: Entity<Session>,
    mock_server: Entity<MockServer>,
    mode: TabMode,
    tabs: Vec<OpenTab>,
    active: Option<usize>,
    /// Recently closed, newest last.
    closed: Vec<PathBuf>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    scroll: ScrollHandle,
    _session: Subscription,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Editor {
    pub fn new(
        collection: Arc<Collection>,
        session: Entity<Session>,
        mode: TabMode,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&session, |this, _, cx| this.close_forgotten(cx));
        let mock_server = {
            let (collection, session) = (Arc::clone(&collection), session.clone());
            cx.new(|cx| MockServer::new(collection, session, cx))
        };
        Self {
            several: 10,
            vars: Arc::new(CollectionVars::new(Arc::clone(&collection))),
            session,
            mock_server,
            collection,
            mode,
            tabs: Vec::new(),
            active: None,
            closed: Vec::new(),
            back: Vec::new(),
            forward: Vec::new(),
            scroll: ScrollHandle::new(),
            _session: subscription,
        }
    }

    /// Closes the tabs of sent requests removed from the history, and of
    /// folders' API specs the collection no longer names. The collection's
    /// own stays: another is added there.
    fn close_forgotten(&mut self, cx: &mut Context<Self>) {
        let history = self.session.read(cx).history();
        let specs = self.session.read(cx).specs();
        let forgotten: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| match &t.view {
                TabView::History(view) => {
                    let id = view.read(cx).id();
                    !history.iter().any(|s| s.id == id)
                }
                TabView::Runner(view) => view
                    .read(cx)
                    .past_id()
                    .is_some_and(|id| !self.session.read(cx).runs().iter().any(|r| r.id == id)),
                TabView::Spec(view) => {
                    let dir = view.read(cx).dir();
                    !dir.as_os_str().is_empty()
                        && specs.is_some_and(|specs| !specs.iter().any(|place| place.dir == dir))
                }
                _ => false,
            })
            .map(|t| t.view.clone())
            .collect();
        for view in forgotten {
            self.remove(&view, cx);
        }
    }

    /// Changes how requests open, keeping what is open: previews become
    /// tabs unless previews are on, and without tabs only the request shown
    /// and those with unsaved edits stay.
    pub fn set_mode(&mut self, mode: TabMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        if mode != TabMode::Preview {
            for tab in &mut self.tabs {
                tab.preview = false;
            }
        }
        if mode == TabMode::None {
            self.drop_hidden_clean(cx);
        }
        cx.notify();
    }

    /// The open request tab of `path`, if there is one.
    pub fn request_view(&self, path: &Path, cx: &App) -> Option<&Entity<RequestView>> {
        self.tabs.iter().find_map(|t| match &t.view {
            TabView::Request(view) if view.read(cx).path() == path => Some(view),
            _ => None,
        })
    }

    fn position(&self, path: &Path, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|t| t.view.path(cx) == path)
    }

    fn active_path(&self, cx: &App) -> Option<PathBuf> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.view.path(cx))
    }

    /// The paths of the open tabs' files, in tab order.
    #[cfg(test)]
    pub fn open_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.tabs.iter().map(|t| t.view.path(cx)).collect()
    }

    /// The tab shown.
    pub fn active_tab(&self) -> Option<&TabView> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| &t.view)
    }

    /// The request shown, if a request is.
    pub fn active_view(&self) -> Option<&Entity<RequestView>> {
        match self.active_tab()? {
            TabView::Request(view) => Some(view),
            TabView::Settings(_)
            | TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_)
            | TabView::Example(_) => None,
        }
    }

    /// The request shown, or the one whose results are.
    pub fn active_request(&self, cx: &App) -> Option<PathBuf> {
        match self.active_tab()? {
            TabView::Request(view) => Some(view.read(cx).path().to_owned()),
            TabView::Together(view) => view.read(cx).only_request().map(Path::to_owned),
            _ => None,
        }
    }

    /// The requests seen lately, the last one first, without the one shown.
    pub fn seen_requests(&self, cx: &App) -> Vec<PathBuf> {
        let shown = self.active_request(cx);
        let mut seen: Vec<PathBuf> = Vec::new();
        let open = self.tabs.iter().rev().map(|t| t.view.path(cx));
        for path in self.back.iter().rev().cloned().chain(open) {
            if Some(&path) != shown.as_ref()
                && !seen.contains(&path)
                && matches!(self.collection.find(&path), Some(Node::Request(_)))
            {
                seen.push(path);
            }
        }
        seen
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Whether Back, Forward and Reopen closed tab have somewhere to go.
    pub fn can_travel(&self) -> (bool, bool, bool) {
        (
            !self.back.is_empty(),
            !self.forward.is_empty(),
            !self.closed.is_empty(),
        )
    }

    /// The settings shown, if settings are.
    pub fn active_settings(&self) -> Option<&Entity<SettingsView>> {
        match self.active_tab()? {
            TabView::Settings(view) => Some(view),
            TabView::Request(_)
            | TabView::History(_)
            | TabView::Git(_)
            | TabView::GitPanel(_)
            | TabView::Spec(_)
            | TabView::Mock(_)
            | TabView::Runner(_)
            | TabView::Together(_)
            | TabView::Agent(_)
            | TabView::Example(_) => None,
        }
    }

    /// The example shown, if one is.
    pub fn active_example(&self) -> Option<&Entity<ExampleView>> {
        match self.active_tab()? {
            TabView::Example(view) => Some(view),
            _ => None,
        }
    }

    /// Tabs with unsaved edits.
    pub fn dirty(&self, cx: &App) -> Vec<TabView> {
        self.tabs
            .iter()
            .filter(|t| t.view.is_dirty(cx))
            .map(|t| t.view.clone())
            .collect()
    }

    /// Whether `path` is a request, or the settings file of a folder or of
    /// the collection, that can be opened in a tab.
    fn can_open(&self, path: &Path, cx: &App) -> bool {
        if let Some(id) = history_view::entry_id(path) {
            return self.session.read(cx).history().iter().any(|s| s.id == id);
        }
        if path == Path::new(mock_view::TAB_PATH) {
            return true;
        }
        if let Some(dir) = api_spec_view::dir_of(path) {
            let specs = self.session.read(cx).specs();
            return dir.as_os_str().is_empty()
                || specs.is_some_and(|specs| specs.iter().any(|place| place.dir == dir));
        }
        if examples::parse(path).is_some() {
            return examples::find(&self.collection, path).is_some();
        }
        match settings_dir(&self.collection, path) {
            Some(dir) => settings_of(&self.collection, &dir).is_some(),
            None => matches!(self.collection.find(path), Some(Node::Request(_))),
        }
    }

    // ----- Opening and showing -----

    /// Shows the settings of the folder `dir`, or of the collection when
    /// `dir` is empty, in a tab of their own.
    pub fn open_settings(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let path = settings_path(&self.collection, dir);
        self.open(&path, true, window, cx);
    }

    /// Shows the request at `path`, or the settings whose file it is. `keep`
    /// is false for a single click in the tree, which previews a request
    /// when previews are on.
    pub fn open(&mut self, path: &Path, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = history_view::entry_id(path) {
            let id = id.to_owned();
            self.open_history(&id, window, cx);
            return;
        }
        if path == Path::new(mock_view::TAB_PATH) {
            self.open_mock(window, cx);
            return;
        }
        if let Some(dir) = api_spec_view::dir_of(path) {
            self.open_spec(dir, None, window, cx);
            return;
        }
        let settings = settings_dir(&self.collection, path);
        // Settings are opened on purpose, never previewed.
        let keep = keep || settings.is_some() || self.mode != TabMode::Preview;
        if let Some(ix) = self.position(path, cx) {
            if keep {
                self.tabs[ix].preview = false;
            }
            self.activate(ix, true, cx);
            return;
        }
        let vars = Arc::clone(&self.vars);
        let session = self.session.clone();
        let (view, subscription) = if let Some(dir) = settings {
            let Some((name, defaults)) = settings_of(&self.collection, &dir) else {
                return;
            };
            let view =
                cx.new(|cx| SettingsView::new(vars, session, dir, name, defaults, window, cx));
            let subscription = cx.subscribe(&view, |_, _, event, cx| {
                Self::on_settings_event(event, cx);
            });
            (TabView::Settings(view), subscription)
        } else if let Some((request, index)) = examples::parse(path) {
            let Some(opened) = self.new_example_view(request, index, window, cx) else {
                return;
            };
            opened
        } else {
            let Some((view, subscription)) = self.new_request_view(path, window, cx) else {
                return;
            };
            (TabView::Request(view), subscription)
        };
        let tab = OpenTab {
            view,
            preview: !keep,
            _subscription: subscription,
        };

        // A new preview takes the place of the old one, unless that has
        // edits waiting to be saved.
        let replace = self
            .tabs
            .iter()
            .position(|t| t.preview && !t.view.is_dirty(cx))
            .filter(|_| !keep);
        let ix = if let Some(ix) = replace {
            self.tabs[ix] = tab;
            ix
        } else {
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(ix, tab);
            ix
        };
        self.activate(ix, true, cx);
    }

    /// A view of the request at `path`, for a tab of its own.
    fn new_request_view(
        &self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<RequestView>, Subscription)> {
        let Some(Node::Request(entry)) = self.collection.find(path) else {
            return None;
        };
        let (request, read_only) = (entry.request.clone(), entry.read_only.clone());
        let (vars, session) = (Arc::clone(&self.vars), self.session.clone());
        let view = cx.new(|cx| {
            let mut view = RequestView::new(vars, session, path.to_owned(), request, window, cx);
            view.set_read_only(read_only, cx);
            view
        });
        let subscription = cx.subscribe_in(&view, window, Self::on_view_event);
        Some((view, subscription))
    }

    /// A view of the example `index` of the request at `request`.
    fn new_example_view(
        &self,
        request: &Path,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(TabView, Subscription)> {
        let Some(Node::Request(entry)) = self.collection.find(request) else {
            return None;
        };
        let summary = entry.examples.get(index)?;
        let read_only = entry.read_only.clone();
        let (vars, session) = (Arc::clone(&self.vars), self.session.clone());
        let view = cx.new(|cx| {
            let path = request.to_owned();
            let mut view = ExampleView::new(vars, session, path, index, summary, window, cx);
            view.set_read_only(read_only, cx);
            view
        });
        let subscription = cx.subscribe_in(&view, window, Self::on_example_event);
        Some((TabView::Example(view), subscription))
    }

    fn on_example_event(
        &mut self,
        view: &Entity<ExampleView>,
        event: &ExampleViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ExampleViewEvent::Changed => cx.notify(),
            ExampleViewEvent::Engaged => self.keep_tab(&TabView::Example(view.clone()), cx),
            ExampleViewEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
            ExampleViewEvent::Gone => self.remove(&TabView::Example(view.clone()), cx),
            ExampleViewEvent::OpenAsRequest(request) => {
                let path = view.read(cx).request_path().to_owned();
                self.use_example(&path, request, window, cx);
            }
        }
    }

    /// Puts an example's request in the tab of the request at `path`, as
    /// unsaved edits. Edits already there are asked about first.
    fn use_example(
        &mut self,
        path: &Path,
        request: &ExampleRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(path, true, window, cx);
        let Some(view) = self.active_view().cloned() else {
            return;
        };
        let request = request.clone();
        let put = move |view: &Entity<RequestView>, window: &mut Window, cx: &mut App| {
            view.update(cx, |view, cx| view.use_example(request.clone(), window, cx));
            window.focus(&view.focus_handle(cx), cx);
        };
        if !view.read(cx).is_dirty() {
            put(&view, window, cx);
            return;
        }
        let tab = TabView::Request(view.clone());
        confirm_unsaved(
            &tab.save_question(cx),
            vec![tab],
            window,
            cx,
            move |saved, window, cx| {
                if saved {
                    put(&view, window, cx);
                }
            },
        );
    }

    /// Opens the example at `path`'s request with the example's values in
    /// it, reading the example first when it isn't open.
    pub fn open_example_as_request(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.position(path, cx)
            && let TabView::Example(view) = self.tabs[ix].view.clone()
        {
            view.update(cx, |view, cx| view.open_as_request(cx));
            return;
        }
        let Some((request, index)) = examples::parse(path) else {
            return;
        };
        let (file, request) = (self.collection.root.join(request), request.to_owned());
        cx.spawn_in(window, async move |this, cx| {
            let read = cx
                .background_spawn(async move { RequestFile::open(file)?.examples() })
                .await;
            this.update_in(cx, |this, window, cx| match read {
                Ok(all) => {
                    if let Some(example) = all.get(index) {
                        this.use_example(&request, &example.request, window, cx);
                    }
                }
                Err(err) => cx.emit(EditorEvent::Notice(crate::sidebar::sentence(
                    &err.to_string(),
                ))),
            })
            .ok();
        })
        .detach();
    }

    /// The list of examples of the request at `request` changed: the open
    /// ones follow to their new places, and one taken out closes.
    pub fn examples_changed(
        &mut self,
        request: &Path,
        change: examples::Change,
        cx: &mut Context<Self>,
    ) {
        let place = |path: &Path| {
            examples::parse(path)
                .filter(|(of, _)| *of == request)
                .map(|(_, index)| change.place(index).map(|ix| examples::path_of(request, ix)))
        };
        let mut gone = Vec::new();
        for tab in &self.tabs {
            match place(&tab.view.path(cx)) {
                Some(Some(path)) => tab.view.set_path(path, cx),
                Some(None) => gone.push(tab.view.clone()),
                None => {}
            }
        }
        for list in [&mut self.back, &mut self.forward, &mut self.closed] {
            list.retain_mut(|path| match place(path) {
                Some(Some(now)) => {
                    *path = now;
                    true
                }
                Some(None) => false,
                None => true,
            });
        }
        for view in gone {
            self.remove(&view, cx);
            // Its old place is another example's now.
            self.closed.pop();
        }
        cx.notify();
    }

    /// Keeps a tab that was only previewed.
    fn keep_tab(&mut self, view: &TabView, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.view == *view)
            && tab.preview
        {
            tab.preview = false;
            cx.notify();
        }
    }

    // ----- Sending together -----

    /// Sends the requests of `group` together, first asking when the chosen
    /// environment wants that or they have Python scripts not allowed yet:
    /// one question for all of them. The results show in `tab`, when they
    /// are sent again from there.
    pub fn request_send_together(
        &mut self,
        group: Group,
        tab: Option<Entity<TogetherView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requests = self.group_as_edited(&group, cx);
        let this = cx.entity().downgrade();
        let session = self.session.read(cx);
        if requests
            .iter()
            .any(|(target, request)| session.asks_about_python(&target.path, request))
        {
            crate::python_prompt::ask(&self.session, window, cx, move |window, cx| {
                this.update(cx, |this, cx| {
                    this.request_send_together(group.clone(), tab.clone(), window, cx);
                })
                .ok();
            });
            return;
        }
        // Those sent with an environment that asks, or all when any does.
        let mut environments: Vec<&str> = Vec::new();
        for (target, _) in &requests {
            if let Some(name) = target.environment.name(session)
                && !environments.contains(&name)
            {
                environments.push(name);
            }
        }
        if let Some(locked) = environments.iter().find(|name| session.is_locked(name)) {
            let locked = (*locked).to_owned();
            crate::protect_dialog::unlock(&self.session, locked, window, cx, {
                move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.request_send_together(group.clone(), tab.clone(), window, cx);
                    })
                    .ok();
                }
            });
            return;
        }
        let asks = |(target, request): &(Target, Request)| {
            let environment = target.environment.name(session);
            environment.is_some_and(|name| session.asks_to_send(name, [request.method]))
        };
        if !requests.iter().any(asks) {
            self.send_together(&group, tab.as_ref(), window, cx);
            return;
        }
        let title = format!(
            "Send {} with {}?",
            crate::workspace::plural(
                requests.iter().map(|(target, _)| target.times).sum(),
                "request",
                "requests"
            ),
            environments.join(" and ")
        );
        let targets: Vec<SharedString> = requests
            .iter()
            .map(|(target, request)| {
                let scope = VarScope::new(
                    Arc::clone(&self.vars),
                    &target.path,
                    request,
                    target.environment.name(session),
                    session.captured(),
                );
                let method = request.method.map_or("GET", Method::as_str);
                let line = format!("{method} {}", scope.preview(&request.url));
                if target.times == 1 {
                    line.into()
                } else {
                    format!("{} × {line}", target.times).into()
                }
            })
            .collect();
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let (this, group, tab) = (this.clone(), group.clone(), tab.clone());
            alert
                .title(title.clone())
                .description(
                    v_flex()
                        .id("send-targets")
                        .max_h(px(200.0))
                        .overflow_y_scroll()
                        .gap_1()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(theme::colors(cx).text_secondary)
                        .children(
                            targets
                                .iter()
                                .map(|target| div().flex_none().truncate().child(target.clone())),
                        ),
                )
                .width(ui::dialog::FORM)
                .footer(ui::dialog::buttons(ui::dialog::ok("Send", focus), cx))
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.send_together(&group, tab.as_ref(), window, cx);
                    })
                    .ok();
                    true
                })
        });
    }

    /// Asks how many times to send the request at `path`, then sends it
    /// that many times at once.
    pub fn ask_how_many(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.request_as_edited(path, cx) else {
            return;
        };
        let (this, path) = (cx.entity().downgrade(), path.to_owned());
        crate::send_several::ask(
            &request.name,
            self.several,
            window,
            cx,
            move |times, window, cx| {
                this.update(cx, |this, cx| {
                    this.several = times;
                    let group = vec![Target::new(path.clone(), times)];
                    this.request_send_together(group, None, window, cx);
                })
                .ok();
            },
        );
    }

    /// Asks in which two environments to send the request at `path`, then
    /// sends it in both and compares the responses.
    pub fn ask_which_environments(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.request_as_edited(path, cx) else {
            return;
        };
        if self.collection.environments.is_empty() {
            cx.emit(EditorEvent::Notice(
                "This collection has no environments to compare.".to_owned(),
            ));
            return;
        }
        let current = self.session.read(cx).environment().map(str::to_owned);
        let (this, path) = (cx.entity().downgrade(), path.to_owned());
        crate::compare_environments::ask(
            &request.name,
            &self.collection,
            current.as_deref(),
            window,
            cx,
            move |environments, window, cx| {
                let group = environments
                    .map(|name| Target::new(path.clone(), 1).with(name))
                    .to_vec();
                this.update(cx, |this, cx| {
                    this.request_send_together(group, None, window, cx);
                })
                .ok();
            },
        );
    }

    /// Compares the last two sends of a request.
    fn compare_last_two(&mut self, two: LastTwo, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.results_tab(None, window, cx);
        view.update(cx, |view, cx| view.compare_last_two(two, cx));
        self.show_results(&view, window, cx);
    }

    /// The requests of `group` still there, with their unsaved edits.
    fn group_as_edited(&self, group: &Group, cx: &App) -> Vec<(Target, Request)> {
        group
            .iter()
            .filter_map(|target| Some((target.clone(), self.request_as_edited(&target.path, cx)?)))
            .collect()
    }

    /// The request at `path` with its unsaved edits, when it is open.
    pub fn request_as_edited(&self, path: &Path, cx: &App) -> Option<Request> {
        if let Some(view) = self.request_view(path, cx) {
            return Some(view.read(cx).draft().clone());
        }
        match self.collection.find(path) {
            Some(Node::Request(entry)) => Some(entry.request.clone()),
            _ => None,
        }
    }

    /// Sends the requests of `group` together and shows the results: in
    /// `tab` when they are sent again from there, or else in a results tab
    /// that isn't busy, or a new one.
    fn send_together(
        &mut self,
        group: &Group,
        tab: Option<&Entity<TogetherView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let requests = self.group_as_edited(group, cx);
        if requests.is_empty() {
            return;
        }
        let view = self.results_tab(tab, window, cx);
        let again = tab == Some(&view);
        view.update(cx, |view, cx| view.send(&requests, again, cx));
        self.show_results(&view, window, cx);
    }

    /// Where to show results: in `tab` when it isn't busy, or else in another
    /// results tab that isn't, or a new one.
    fn results_tab(
        &mut self,
        tab: Option<&Entity<TogetherView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TogetherView> {
        let free = self
            .tabs
            .iter()
            .filter_map(|t| match &t.view {
                TabView::Together(view) if !view.read(cx).is_sending() => Some(view),
                _ => None,
            })
            .max_by_key(|view| tab == Some(view))
            .cloned();
        free.unwrap_or_else(|| self.new_results(window, cx))
    }

    /// Brings the results forward, with the focus in them.
    fn show_results(
        &mut self,
        view: &Entity<TogetherView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| t.view == TabView::Together(view.clone()))
        {
            self.activate(ix, true, cx);
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// A results tab next to the active one.
    fn new_results(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TogetherView> {
        let last = self.tabs.iter().filter_map(|t| match &t.view {
            TabView::Together(view) => Some(view.read(cx).number()),
            _ => None,
        });
        let number = last.max().unwrap_or(0) + 1;
        let session = self.session.clone();
        let view = cx.new(|cx| TogetherView::new(session, number, window, cx));
        let subscription =
            cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
                TogetherEvent::Open(path) if this.can_open(path, cx) => {
                    this.open(path, true, window, cx);
                }
                TogetherEvent::Open(_) => cx.emit(EditorEvent::Notice(
                    "This request is no longer in the collection.".to_owned(),
                )),
                TogetherEvent::SendAgain(group) => {
                    this.request_send_together(group.clone(), Some(view.clone()), window, cx);
                }
                TogetherEvent::GoTo(spot) => this.go_to(spot, window, cx),
                TogetherEvent::ShowOperation(path, sent) => {
                    this.show_operation(path, sent, window, cx);
                }
                TogetherEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
            });
        let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
        self.tabs.insert(
            ix,
            OpenTab {
                view: TabView::Together(view.clone()),
                preview: false,
                _subscription: subscription,
            },
        );
        view
    }

    /// The results shown, if results are.
    pub fn active_results(&self) -> Option<&Entity<TogetherView>> {
        match self.active_tab()? {
            TabView::Together(view) => Some(view),
            _ => None,
        }
    }

    /// Shows a request sent earlier. One tab shows the history: opening
    /// another entry takes its place.
    /// Shows the Git history of the request at `path` in a tab next to the
    /// active one, or brings its tab forward.
    pub fn open_git_history(
        &mut self,
        repo: Repo,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Node::Request(entry)) = self.collection.find(path) else {
            return;
        };
        let tab = git_history::tab_path(path);
        if let Some(ix) = self.position(&tab, cx) {
            if let Some(TabView::Git(view)) = self.tabs.get(ix).map(|t| &t.view) {
                view.update(cx, GitHistoryView::refresh);
            }
            self.activate(ix, true, cx);
            return;
        }
        let name = entry.request.name.clone();
        let view = cx.new(|cx| GitHistoryView::new(repo, path.to_owned(), name, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            let GitHistoryEvent::Restore { path, request } = event;
            this.restore(path, request.clone(), window, cx);
        });
        let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
        self.tabs.insert(
            ix,
            OpenTab {
                view: TabView::Git(view),
                preview: false,
                _subscription: subscription,
            },
        );
        self.activate(ix, true, cx);
    }

    /// Says that the requests were updated from the API spec, with a button
    /// that undoes it. That works after the spec's tab was closed too.
    fn offer_undo(said: SharedString, undo: Arc<Undo>, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let toast = Toast::success(said).action("Undo", move |_, cx| {
            let (this, undo) = (this.clone(), Arc::clone(&undo));
            cx.spawn(async move |cx| {
                let undone = cx.background_spawn(async move { undo.undo() }).await;
                cx.update(|cx| {
                    let toast = match undone {
                        Ok(()) => Toast::success("Update undone"),
                        Err(why) => Toast::error("Couldn't undo the update").detail(sentence(&why)),
                    };
                    crate::toast::show(toast, cx);
                    this.update(cx, |_, cx| cx.emit(EditorEvent::FilesChanged))
                        .ok();
                });
            })
            .detach();
        });
        crate::toast::show(toast, cx);
    }

    /// Shows the API spec named for `dir`, at an operation when one is
    /// wanted.
    pub fn open_spec(
        &mut self,
        dir: &Path,
        wanted: Option<Wanted>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = if let Some(ix) = self.position(&api_spec_view::tab_path(dir), cx) {
            ix
        } else {
            let collection = Arc::clone(&self.collection);
            let session = self.session.clone();
            let dir = dir.to_owned();
            let view = cx.new(|cx| ApiSpecView::new(collection, session, dir, window, cx));
            let subscription =
                cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                    ApiSpecEvent::Open(path) => this.open(path, true, window, cx),
                    ApiSpecEvent::Changed => cx.emit(EditorEvent::FilesChanged),
                    ApiSpecEvent::Updated { said, undo } => {
                        Self::offer_undo(said.clone(), Arc::clone(undo), cx);
                    }
                    ApiSpecEvent::Notice(message) => {
                        cx.emit(EditorEvent::Notice(message.clone()));
                    }
                });
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(
                ix,
                OpenTab {
                    view: TabView::Spec(view),
                    preview: false,
                    _subscription: subscription,
                },
            );
            ix
        };
        self.activate(ix, true, cx);
        if let Some(TabView::Spec(view)) = self.active_tab().cloned() {
            if let Some(wanted) = wanted {
                view.update(cx, |view, cx| view.show(wanted, window, cx));
            }
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// The collection's mock server, running or not.
    pub fn mock_server(&self) -> &Entity<MockServer> {
        &self.mock_server
    }

    /// Shows the mock server.
    pub fn open_mock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = if let Some(ix) = self.position(Path::new(mock_view::TAB_PATH), cx) {
            ix
        } else {
            let (server, session) = (self.mock_server.clone(), self.session.clone());
            let view = cx.new(|cx| MockView::new(&server, session, window, cx));
            let subscription =
                cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                    MockViewEvent::Open(path) => this.open(path, true, window, cx),
                    MockViewEvent::Changed => cx.emit(EditorEvent::FilesChanged),
                    MockViewEvent::Notice(message) => {
                        cx.emit(EditorEvent::Notice(message.clone()));
                    }
                });
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(
                ix,
                OpenTab {
                    view: TabView::Mock(view),
                    preview: false,
                    _subscription: subscription,
                },
            );
            ix
        };
        self.activate(ix, true, cx);
        if let Some(view) = self.active_tab() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// The mock server's tab, if it is shown.
    #[cfg(test)]
    pub fn active_mock(&self) -> Option<&Entity<MockView>> {
        match self.active_tab()? {
            TabView::Mock(view) => Some(view),
            _ => None,
        }
    }

    /// Shows what the API spec of the request at `path` says of the
    /// operation it was sent to.
    fn show_operation(
        &mut self,
        path: &Path,
        sent: &SentTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.session.read(cx).spec_for(path).map(|p| p.dir.clone()) else {
            cx.emit(EditorEvent::Notice(
                "The collection no longer has an API spec.".to_owned(),
            ));
            return;
        };
        let wanted = Wanted {
            path: path.to_owned(),
            sent: sent.clone(),
        };
        self.open_spec(&dir, Some(wanted), window, cx);
    }

    /// The API spec shown, if one is.
    #[cfg(test)]
    pub fn active_spec(&self) -> Option<&Entity<ApiSpecView>> {
        match self.active_tab()? {
            TabView::Spec(view) => Some(view),
            _ => None,
        }
    }

    /// Shows the Git panel next to the active tab, or brings it forward.
    pub fn open_git_panel(
        &mut self,
        repo: Repo,
        status: Arc<butter_core::git::Status>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.position(Path::new(git_panel::TAB_PATH), cx) {
            self.activate(ix, true, cx);
            if let Some(TabView::GitPanel(view)) = self.tabs.get(ix).map(|t| &t.view) {
                window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
            }
            return;
        }
        let collection = Arc::clone(&self.collection);
        let session = self.session.clone();
        let view = cx.new(|cx| GitPanel::new(repo, status, session, &collection, window, cx));
        let subscription =
            cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                GitPanelEvent::Changed => cx.emit(EditorEvent::GitChanged),
                GitPanelEvent::Open(path) => this.open(path, true, window, cx),
            });
        let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
        self.tabs.insert(
            ix,
            OpenTab {
                view: TabView::GitPanel(view.clone()),
                preview: false,
                _subscription: subscription,
            },
        );
        self.activate(ix, true, cx);
        // Ready to type the commit message.
        window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
    }

    /// Gives the Git panel, when open, the status just read.
    pub fn set_git_status(
        &self,
        status: &Arc<butter_core::git::Status>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for tab in &self.tabs {
            if let TabView::GitPanel(view) = &tab.view {
                let status = Arc::clone(status);
                view.update(cx, |view, cx| view.set_status(status, window, cx));
            }
        }
    }

    /// The Git panel, when open.
    #[cfg(test)]
    pub fn git_panel(&self) -> Option<&Entity<GitPanel>> {
        self.tabs.iter().find_map(|t| match &t.view {
            TabView::GitPanel(view) => Some(view),
            _ => None,
        })
    }

    /// Reads the open Git histories again, as after a commit or a pull.
    pub fn refresh_git_histories(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let TabView::Git(view) = &tab.view {
                view.update(cx, GitHistoryView::refresh);
            }
        }
    }

    pub fn open_history(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = history_view::tab_path(id);
        if let Some(ix) = self.position(&path, cx) {
            self.activate(ix, true, cx);
            return;
        }
        let session = self.session.read(cx);
        let (Some(summary), Some(store)) = (
            session.history().iter().find(|s| s.id == id).cloned(),
            session.history_store().cloned(),
        ) else {
            return;
        };
        let view = cx.new(|cx| HistoryView::new(summary, store, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            let HistoryViewEvent::Restore { path, request } = event;
            this.restore(path, request.clone(), window, cx);
        });
        let tab = OpenTab {
            view: TabView::History(view),
            preview: false,
            _subscription: subscription,
        };
        let ix = if let Some(ix) = self
            .tabs
            .iter()
            .position(|t| matches!(t.view, TabView::History(_)))
        {
            self.tabs[ix] = tab;
            ix
        } else {
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(ix, tab);
            ix
        };
        self.activate(ix, true, cx);
    }

    /// Shows what an agent asks or did next to the active tab, in place of
    /// another such tab.
    pub fn open_agent(&mut self, shown: ShownAgent, cx: &mut Context<Self>) {
        if let Some(ix) = self.position(&shown.tab_path(), cx) {
            self.activate(ix, true, cx);
            return;
        }
        let session = self.session.clone();
        let view = cx.new(|cx| AgentView::new(shown, session, cx));
        let subscription = cx.subscribe(&view, |_, _, event: &AgentViewEvent, cx| {
            cx.emit(EditorEvent::Agent(event.clone()));
        });
        let tab = OpenTab {
            view: TabView::Agent(view),
            preview: false,
            _subscription: subscription,
        };
        let other = self
            .tabs
            .iter()
            .position(|t| matches!(t.view, TabView::Agent(_)));
        let ix = if let Some(ix) = other {
            self.tabs[ix] = tab;
            ix
        } else {
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(ix, tab);
            ix
        };
        self.activate(ix, true, cx);
    }

    /// What of an agent's is shown in the active tab.
    #[cfg(test)]
    pub fn active_agent(&self) -> Option<&Entity<AgentView>> {
        match self.active_tab()? {
            TabView::Agent(view) => Some(view),
            _ => None,
        }
    }

    /// Brings the agent's tab up to date, and closes the one of a request
    /// that no longer waits for an answer.
    pub fn agents_changed(&mut self, bar: &Entity<AgentsBar>, cx: &mut Context<Self>) {
        let view = self.tabs.iter().find_map(|t| match &t.view {
            TabView::Agent(view) => Some(view.clone()),
            _ => None,
        });
        let Some(view) = view else {
            return;
        };
        let shown = view.read(cx).shown().clone();
        match shown {
            ShownAgent::Ask(ask) => {
                if !bar.read(cx).asks().iter().any(|a| a.id == ask.id) {
                    self.remove(&TabView::Agent(view), cx);
                    // It can't be opened again.
                    self.closed.pop();
                }
            }
            ShownAgent::Did(did) => {
                let now = bar.read(cx).activity().find(|a| a.id == did.id).cloned();
                if let Some(now) = now {
                    view.update(cx, |view, cx| view.set_happened(&now, cx));
                }
            }
        }
    }

    /// Shows the runner of the folder at `start` (empty for the
    /// collection), opening it next to the active tab if it isn't open.
    pub fn open_runner(
        &mut self,
        start: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<RunnerView> {
        let path = runner_view::tab_path(start);
        if let Some(ix) = self.position(&path, cx)
            && let Some(TabView::Runner(view)) = self.tabs.get(ix).map(|t| t.view.clone())
        {
            self.activate(ix, true, cx);
            window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
            return view;
        }
        let session = self.session.clone();
        let view = cx.new(|cx| RunnerView::new(session, start.to_owned(), window, cx));
        self.add_runner(&view, window, cx);
        view
    }

    /// Shows a run kept in the history.
    pub fn open_past_run(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = runner_view::past_tab_path(id);
        if let Some(ix) = self.position(&path, cx) {
            self.activate(ix, true, cx);
            return;
        }
        let session = self.session.read(cx);
        let (Some(summary), Some(store)) = (
            session.runs().iter().find(|r| r.id == id).cloned(),
            session.history_store().cloned(),
        ) else {
            return;
        };
        let session = self.session.clone();
        let view = cx.new(|cx| RunnerView::past(session, &summary, store, window, cx));
        self.add_runner(&view, window, cx);
    }

    fn add_runner(
        &mut self,
        view: &Entity<RunnerView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription =
            cx.subscribe_in(view, window, |this, _, event, window, cx| match event {
                RunnerEvent::GoTo(spot) => this.go_to(spot, window, cx),
                RunnerEvent::ShowOperation(path, sent) => {
                    this.show_operation(path, sent, window, cx);
                }
                RunnerEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
                RunnerEvent::RunAgain { start, settings } => {
                    let view = this.open_runner(start, window, cx);
                    view.update(cx, |view, cx| {
                        view.use_settings(settings, window, cx);
                        view.request_start(window, cx);
                    });
                }
            });
        let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
        self.tabs.insert(
            ix,
            OpenTab {
                view: TabView::Runner(view.clone()),
                preview: false,
                _subscription: subscription,
            },
        );
        self.activate(ix, true, cx);
        window.focus(&gpui::Focusable::focus_handle(view.read(cx), cx), cx);
    }

    /// The runner in the active tab, when one is shown.
    pub fn active_runner(&self) -> Option<&Entity<RunnerView>> {
        match self.active_tab()? {
            TabView::Runner(view) => Some(view),
            _ => None,
        }
    }

    /// Opens the request at `path` and puts `request`, as it was sent
    /// earlier, in its editor as unsaved edits.
    pub fn restore(
        &mut self,
        path: &Path,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.collection.find(path), Some(Node::Request(_))) {
            cx.emit(EditorEvent::Notice(format!(
                "“{}” is no longer in the collection.",
                request.name
            )));
            return;
        }
        self.open(path, true, window, cx);
        if let Some(view) = self.active_view().cloned() {
            view.update(cx, |view, cx| view.restore(request, window, cx));
        }
    }

    fn activate(&mut self, ix: usize, record: bool, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if self.active != Some(ix)
            && record
            && let Some(previous) = self.active_path(cx)
        {
            self.back.push(previous);
            if self.back.len() > HISTORY_LIMIT {
                self.back.remove(0);
            }
            self.forward.clear();
        }
        self.active = Some(ix);
        if self.mode == TabMode::None {
            self.drop_hidden_clean(cx);
        }
        self.scroll.scroll_to_item(self.active.unwrap_or(0));
        if let Some(TabView::Spec(view)) = self.active_tab().cloned() {
            // Its file may have changed out of sight.
            view.update(cx, ApiSpecView::refresh);
        }
        cx.emit(EditorEvent::Shown(self.shown_in_tree(cx)));
        cx.notify();
    }

    /// What the tree should select for the tab shown.
    pub fn shown_in_tree(&self, cx: &App) -> Option<PathBuf> {
        self.active_tab().and_then(|t| t.tree_path(cx))
    }

    /// Without tabs, only what is shown stays open, and what can't be lost.
    fn drop_hidden_clean(&mut self, cx: &App) {
        let Some(active) = self.active else {
            return;
        };
        let shown = self.tabs[active].view.clone();
        self.tabs.retain(|t| t.view == shown || t.view.stays(cx));
        self.active = self.tabs.iter().position(|t| t.view == shown);
    }

    pub fn next_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.activate((ix + 1) % self.tabs.len(), true, cx);
        }
    }

    pub fn previous_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            let len = self.tabs.len();
            self.activate((ix + len - 1) % len, true, cx);
        }
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(true, window, cx);
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(false, window, cx);
    }

    fn travel(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_path(cx);
        loop {
            let next = if back {
                self.back.pop()
            } else {
                self.forward.pop()
            };
            let Some(path) = next else {
                return;
            };
            // Skip what no longer exists.
            if self.position(&path, cx).is_none() && !self.can_open(&path, cx) {
                continue;
            }
            if let Some(current) = current {
                if back {
                    self.forward.push(current);
                } else {
                    self.back.push(current);
                }
            }
            let (back_stack, forward_stack) = (self.back.clone(), self.forward.clone());
            self.open(&path, true, window, cx);
            // Opening records history of its own; travel keeps its stacks.
            self.back = back_stack;
            self.forward = forward_stack;
            return;
        }
    }

    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(path) = self.closed.pop() {
            if self.can_open(&path, cx) {
                self.open(&path, true, window, cx);
                return;
            }
        }
    }

    // ----- Saving and closing -----

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_tab().cloned() {
            view.save(cx).detach();
        }
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close(ix, window, cx);
        }
    }

    /// Closes tab `ix`, asking first when it has unsaved edits.
    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let view = tab.view.clone();
        if !view.is_dirty(cx) {
            self.remove(&view, cx);
            return;
        }
        let question = view.save_question(cx);
        let this = cx.entity().downgrade();
        confirm_unsaved(
            &question,
            vec![view.clone()],
            window,
            cx,
            move |saved, _, cx| {
                if saved {
                    this.update(cx, |this, cx| this.remove(&view, cx)).ok();
                }
            },
        );
    }

    fn remove(&mut self, view: &TabView, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| &t.view == view) else {
            return;
        };
        let tab = self.tabs.remove(ix);
        self.closed.push(tab.view.path(cx));
        if self.closed.len() > CLOSED_LIMIT {
            self.closed.remove(0);
        }
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > ix => Some(active - 1),
            // The closed tab was shown: show its right neighbour, or the
            // left one at the end.
            Some(active) if active == ix => Some(ix.min(self.tabs.len() - 1)),
            other => other,
        };
        cx.emit(EditorEvent::Shown(self.shown_in_tree(cx)));
        cx.notify();
    }

    // ----- Keeping up with the files -----

    /// The collection as read again from disk.
    pub fn set_collection(
        &mut self,
        collection: Arc<Collection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vars = Arc::new(CollectionVars::new(Arc::clone(&collection)));
        self.mock_server.update(cx, |server, cx| {
            server.set_collection(Arc::clone(&collection), cx);
        });
        self.collection = collection;
        let mut gone = Vec::new();
        for tab in &self.tabs {
            tab.view.set_collection_vars(Arc::clone(&self.vars), cx);
            let found = match &tab.view {
                TabView::Request(view) => {
                    let path = view.read(cx).path().to_owned();
                    match self.collection.find(&path) {
                        Some(Node::Request(entry)) => {
                            let request = entry.request.clone();
                            let read_only = entry.read_only.clone();
                            view.update(cx, |view, cx| {
                                view.set_read_only(read_only, cx);
                                view.disk_changed(&request, window, cx);
                                view.read_examples(cx);
                            });
                            true
                        }
                        _ => false,
                    }
                }
                TabView::Settings(view) => {
                    let dir = view.read(cx).dir().to_owned();
                    match settings_of(&self.collection, &dir) {
                        Some((name, defaults)) => {
                            view.update(cx, |view, cx| {
                                view.disk_changed(&name, &defaults, window, cx);
                            });
                            true
                        }
                        None => false,
                    }
                }
                TabView::Example(view) => {
                    match self.collection.find(view.read(cx).request_path()) {
                        Some(Node::Request(entry)) => {
                            let read_only = entry.read_only.clone();
                            view.update(cx, |view, cx| {
                                view.set_read_only(read_only, cx);
                                view.read(window, cx);
                            });
                            true
                        }
                        _ => false,
                    }
                }
                TabView::History(_)
                | TabView::Together(_)
                | TabView::Agent(_)
                | TabView::Mock(_) => true,
                TabView::Git(view) => matches!(
                    self.collection.find(view.read(cx).request_path()),
                    Some(Node::Request(_))
                ),
                TabView::Spec(view) => {
                    let collection = Arc::clone(&self.collection);
                    view.update(cx, |view, cx| view.set_collection(collection, cx));
                    // It closes once the collection no longer names it.
                    true
                }
                TabView::GitPanel(view) => {
                    let collection = Arc::clone(&self.collection);
                    view.update(cx, |view, cx| view.set_collection(&collection, cx));
                    true
                }
                TabView::Runner(view) => {
                    let start = view.read(cx).start_path().to_owned();
                    let kept = view.read(cx).past_id().is_some() || view.read(cx).is_running();
                    let there = start.as_os_str().is_empty()
                        || matches!(self.collection.find(&start), Some(Node::Folder(_)));
                    if there {
                        view.update(cx, RunnerView::collection_changed);
                    }
                    there || kept
                }
            };
            if found {
                continue;
            }
            if tab.view.is_dirty(cx) {
                tab.view.set_missing(cx);
            } else {
                gone.push(tab.view.clone());
            }
        }
        for view in gone {
            self.remove(&view, cx);
        }
        cx.notify();
    }

    /// A request or folder was renamed or moved in the tree.
    pub fn moved(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        let remap = |p: &Path| crate::paths::moved(p, old, new);
        self.session
            .update(cx, |session, cx| session.specs_moved(old, new, cx));
        for tab in &self.tabs {
            if let TabView::Git(view) = &tab.view
                && let Some(path) = remap(view.read(cx).request_path())
            {
                view.update(cx, |view, cx| view.set_request_path(path, cx));
            }
            if let TabView::Together(view) = &tab.view {
                view.update(cx, |view, cx| view.moved(old, new, cx));
            }
            if let TabView::Spec(view) = &tab.view
                && let Some(dir) = remap(view.read(cx).dir())
            {
                view.update(cx, |view, _| view.set_dir(dir));
            }
            if let TabView::Runner(view) = &tab.view
                && view.read(cx).past_id().is_none()
                && let Some(start) = remap(view.read(cx).start_path())
            {
                view.update(cx, |view, cx| view.set_start(start, cx));
                continue;
            }
            if let Some(path) = remap(&tab.view.path(cx)) {
                tab.view.set_path(path, cx);
            }
        }
        for path in self
            .back
            .iter_mut()
            .chain(&mut self.forward)
            .chain(&mut self.closed)
        {
            if let Some(new) = remap(path) {
                *path = new;
            }
        }
        cx.emit(EditorEvent::Shown(self.shown_in_tree(cx)));
        cx.notify();
    }

    /// A request or folder was deleted from the tree: its tabs close, edits
    /// or not, since the person asked for it to go.
    pub fn deleted(&mut self, path: &Path, cx: &mut Context<Self>) {
        let doomed: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| match &t.view {
                TabView::Git(view) => view.read(cx).request_path().starts_with(path),
                TabView::Runner(view) => {
                    let view = view.read(cx);
                    view.past_id().is_none() && view.start_path().starts_with(path)
                }
                view => view.path(cx).starts_with(path),
            })
            .map(|t| t.view.clone())
            .collect();
        for view in doomed {
            self.remove(&view, cx);
        }
        self.closed.retain(|p| !p.starts_with(path));
    }

    fn on_settings_event(event: &SettingsViewEvent, cx: &mut Context<Self>) {
        match event {
            SettingsViewEvent::Changed => cx.notify(),
            SettingsViewEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
        }
    }

    fn on_view_event(
        &mut self,
        view: &Entity<RequestView>,
        event: &RequestViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RequestViewEvent::Changed => cx.notify(),
            RequestViewEvent::Engaged => {
                self.keep_tab(&TabView::Request(view.clone()), cx);
            }
            RequestViewEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
            RequestViewEvent::ExampleSaved(index) => {
                let path = examples::path_of(view.read(cx).path(), *index);
                cx.emit(EditorEvent::ExampleSaved(path));
            }
            RequestViewEvent::OpenExample(index) => {
                let path = examples::path_of(view.read(cx).path(), *index);
                self.open(&path, true, window, cx);
            }
            RequestViewEvent::Compare(two) => {
                self.compare_last_two(two.as_ref().clone(), window, cx);
            }
            RequestViewEvent::GoTo(spot) => self.go_to(spot, window, cx),
            RequestViewEvent::ShowOperation(sent) => {
                let path = view.read(cx).path().to_owned();
                self.show_operation(&path, sent, window, cx);
            }
            RequestViewEvent::ShowProxySettings => {
                self.open_settings(Path::new(""), window, cx);
                if let Some(settings) = self.active_settings().cloned() {
                    settings.update(cx, |settings, cx| {
                        settings.show_section(Section::Proxy, cx);
                    });
                }
            }
        }
    }

    /// Opens the request, folder or collection a script belongs to, at the
    /// script's line.
    fn go_to(&mut self, spot: &Spot, window: &mut Window, cx: &mut Context<Self>) {
        match &spot.owner {
            Owner::Folder(dir) => {
                self.open_settings(dir, window, cx);
                if let Some(settings) = self.active_settings().cloned() {
                    settings.update(cx, |settings, cx| settings.go_to(spot, window, cx));
                }
            }
            Owner::Request(path) => {
                self.open(path, true, window, cx);
                if let Some(view) = self.active_view().cloned() {
                    view.update(cx, |view, cx| view.go_to(spot, window, cx));
                }
            }
        }
    }

    // ----- Drawing -----

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let (border, background, selected_bg) = (theme.border, colors.panel, theme.background);
        let tabs: Vec<AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| self.render_tab(ix, tab, selected_bg, cx))
            .collect();
        h_flex()
            .id("tabs")
            .role(gpui::Role::TabList)
            .aria_label("Open requests")
            .h(px(TAB_BAR_HEIGHT))
            .flex_none()
            .bg(background)
            .border_b_1()
            .border_color(border)
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            .children(tabs)
    }

    /// The end of a tab: the unsaved-edits dot, which gives way to the
    /// close button on hover.
    fn tab_end(
        ix: usize,
        dirty: bool,
        group: gpui::SharedString,
        close: String,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = theme::colors(cx);
        div()
            .size(px(20.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(8.0))
                    .rounded_full()
                    .bg(colors.accent_text)
                    .when(!dirty, gpui::Styled::invisible)
                    .group_hover(group.clone(), gpui::Styled::invisible),
            )
            .child(
                div()
                    .absolute()
                    .invisible()
                    .group_hover(group, gpui::Styled::visible)
                    .child(
                        ui::button(("close-tab", ix))
                            .accessibility_label(close)
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                this.close(ix, window, cx);
                            })),
                    ),
            )
    }

    fn render_tab(
        &self,
        ix: usize,
        tab: &OpenTab,
        selected_bg: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme::colors(cx);
        let border = cx.theme().border;
        let active = self.active == Some(ix);
        let dirty = tab.view.is_dirty(cx);
        let name = tab.view.name(cx);
        let close = format!("Close {name}");
        let leading = match &tab.view {
            TabView::Request(view) => {
                let method = view.read(cx).method();
                ui::method_badge(method, method.map_or("—", method_label), cx).into_any_element()
            }
            TabView::Example(view) => {
                ui::status_badge(view.read(cx).status(), cx).into_any_element()
            }
            TabView::Settings(_) => tab_icon("icons/settings-2.svg", colors.text_secondary),
            TabView::History(view) if view.read(cx).agent().is_none() => {
                tab_icon("icons/history.svg", colors.text_secondary)
            }
            TabView::History(_) | TabView::Agent(_) => {
                tab_icon("icons/bot.svg", colors.text_secondary)
            }
            TabView::Git(_) => tab_icon("icons/git-commit-horizontal.svg", colors.text_secondary),
            TabView::GitPanel(_) => tab_icon("icons/git-branch.svg", colors.text_secondary),
            TabView::Spec(_) => tab_icon("icons/file-code.svg", colors.text_secondary),
            TabView::Mock(_) => tab_icon("icons/server.svg", colors.text_secondary),
            TabView::Runner(_) => tab_icon("icons/play.svg", colors.text_secondary),
            TabView::Together(view) if view.read(cx).is_pair() => {
                tab_icon("icons/diff.svg", colors.text_secondary)
            }
            TabView::Together(_) => tab_icon("icons/chart-gantt.svg", colors.text_secondary),
        };
        let group: gpui::SharedString = format!("tab-{ix}").into();
        let element = h_flex()
            .id(("tab", ix))
            .role(gpui::Role::Tab)
            .aria_label(name.clone())
            .aria_selected(active)
            .when(dirty, |d| d.aria_description("Unsaved changes"))
            .group(group.clone())
            .h_full()
            .flex_none()
            .max_w(px(220.0))
            .pl_3()
            .pr_1()
            .gap_2()
            .border_r_1()
            .border_color(border)
            .cursor_pointer()
            .when(active, |d| d.bg(selected_bg))
            .when(!active, |d| d.text_color(colors.text_secondary))
            .child(leading)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(tab.preview, gpui::Styled::italic)
                    .child(name),
            )
            .child(Self::tab_end(ix, dirty, group, close, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() > 1
                    && let Some(tab) = this.tabs.get_mut(ix)
                {
                    tab.preview = false;
                }
                this.activate(ix, true, cx);
            }))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseUpEvent, window, cx| this.close(ix, window, cx)),
            )
            // The menu is about the tab clicked: show it first.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    this.activate(ix, false, cx);
                }),
            );
        if matches!(tab.view, TabView::Request(_)) {
            element
                .context_menu(crate::copy_code::submenu)
                .into_any_element()
        } else {
            element.into_any_element()
        }
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_tab() {
            Some(view) => view.element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(div().opacity(0.12).child(ui::logo(96.0)))
                .into_any_element(),
        };
        gpui_component::v_flex()
            .size_full()
            .when(self.mode != TabMode::None && !self.tabs.is_empty(), |d| {
                d.child(self.render_tabs(cx))
            })
            .child(div().flex_1().min_h_0().child(body))
    }
}

/// The icon at the start of a tab that shows no request.
fn tab_icon(path: &'static str, color: gpui::Hsla) -> AnyElement {
    Icon::empty()
        .path(path)
        .xsmall()
        .text_color(color)
        .into_any_element()
}

/// Asks whether to save `views` before going on. `done` runs with true when
/// the edits were saved or thrown away, and false when the person cancelled
/// or saving failed.
pub fn confirm_unsaved(
    title: &str,
    views: Vec<TabView>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let done = std::rc::Rc::new(done);
    ui::dialog::ask_to_save(
        title.to_owned(),
        window,
        cx,
        move |edits, window, cx| match edits {
            ui::dialog::Edits::Keep => done(false, window, cx),
            ui::dialog::Edits::Discard => {
                for view in &views {
                    view.revert(window, cx);
                }
                done(true, window, cx);
            }
            ui::dialog::Edits::Save => {
                let saves: Vec<Task<bool>> = views.iter().map(|v| v.save(cx)).collect();
                let done = done.clone();
                window
                    .spawn(cx, async move |cx| {
                        let mut ok = true;
                        for save in saves {
                            ok &= save.await;
                        }
                        cx.update(|window, cx| done(ok, window, cx)).ok();
                    })
                    .detach();
            }
        },
    );
}

#[cfg(test)]
pub(crate) mod ui_tests;
