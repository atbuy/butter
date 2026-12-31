//! The collection tree: folders, requests and their saved examples, with
//! selection, keyboard
//! navigation, right-click menus, inline renaming and drag and drop.
//!
//! Only the rows on screen are drawn, so a collection with thousands of
//! requests scrolls as smoothly as a small one. Changes go to disk through
//! [`butter_core::collection::Collection`]'s edit functions, off the UI
//! thread; the workspace then reloads the collection and hands it back here.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use butter_core::collection::{Collection, FileError, Kind, Node, RequestFile};
use butter_core::git;
use butter_core::http::status_reason;
use butter_core::model::{Example, Method};
use gpui::AnimationExt as _;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, DragMoveEvent, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Render, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement,
    Styled as _, Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt, h_flex, v_flex};

use crate::actions::ToggleMockServer;
use crate::actions::{
    self, CollapseOrParent, CompareEnvironments, DeleteItem, DuplicateItem, ExpandOrChild,
    ExportFolder, ExtendNext, ExtendPrevious, FolderSettings, GitHistory, ImportFile, NewExample,
    NewFolder, NewRequest, OpenExampleAsRequest, RenameItem, RevealItem, RunCollection, RunFolder,
    SelectFirst, SelectLast, SelectNext, SelectPrevious, SendRequest, SendSeveral, ToggleFolder,
};
use crate::api_spec_view;
use crate::examples::{self, Change};
use crate::mock_view;
use crate::response_panel::status_text;
use crate::session::SpecPlace;
use crate::theme::{self, Colors};
use crate::ui;

pub(crate) const ROW_HEIGHT: f32 = 28.0;
const INDENT: f32 = 14.0;
/// The room for the chevron before a badge.
const CARET_COLUMN: f32 = 18.0;
pub(crate) const TOOLBAR_HEIGHT: f32 = 36.0;

/// What the sidebar asks the workspace to do.
pub enum SidebarEvent {
    /// Files changed on disk: read the collection again.
    Changed,
    /// Something went wrong; show it.
    Notice(String),
    /// Show this request. `keep` is false for a single click, which only
    /// previews it when previews are on.
    Open { path: PathBuf, keep: bool },
    /// A request or folder was renamed or moved: open tabs follow it.
    Moved { old: PathBuf, new: PathBuf },
    /// A request or folder was deleted.
    Deleted(PathBuf),
    /// Show the API spec of this folder; empty for the collection.
    OpenSpec(PathBuf),
    /// Show the mock server.
    OpenMock,
    /// Show the settings of this folder.
    OpenSettings(PathBuf),
    /// Export this folder to another format.
    Export(PathBuf),
    /// Open the runner of this folder; empty for the collection.
    Run(PathBuf),
    /// Send these requests together, in the tree's order.
    SendTogether(Vec<PathBuf>),
    /// Send this request several times at once.
    SendSeveral(PathBuf),
    /// Compare this request in two environments.
    CompareEnvironments(PathBuf),
    /// Write an example of this request by hand.
    NewExample(PathBuf),
    /// Put the request of the example at this path in its request's tab.
    OpenExampleAsRequest(PathBuf),
    /// The list of examples of this request changed: open tabs follow it.
    ExamplesChanged(PathBuf, examples::Change),
    /// Show the Git history of this request.
    GitHistory(PathBuf),
    /// Copy this request as code.
    CopyAs {
        path: PathBuf,
        language: butter_core::snippet::Language,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    Folder,
    Request,
    /// A saved example of the request above it.
    Example,
    /// A request file that couldn't be read. Shown so the problem is visible
    /// where the file is, but it can't be moved or renamed until fixed.
    Broken,
    /// The API spec of the folder it is in, or of the collection.
    Spec,
    /// The collection's mock server.
    Mock,
}

struct Row {
    path: PathBuf,
    depth: usize,
    kind: RowKind,
    name: SharedString,
    method: Option<Method>,
    /// An example's.
    status: Option<u16>,
    /// Requests inside a folder, at any depth, a request's examples, or an
    /// API spec's changes.
    count: usize,
    expanded: bool,
    /// Problems with this file, one per line.
    problems: Option<SharedString>,
    /// Whether it is an API spec still to be added.
    to_add: bool,
    /// Whether it is the mock server, and that runs.
    running: bool,
}

impl Row {
    /// Whether it has something to show under it: a folder, or a request
    /// with examples.
    fn opens(&self) -> bool {
        self.kind == RowKind::Folder || (self.kind == RowKind::Request && self.count > 0)
    }

    /// The folder it is in, or that it is.
    fn folder(&self) -> PathBuf {
        if self.kind == RowKind::Folder {
            return self.path.clone();
        }
        if self.kind == RowKind::Mock {
            return PathBuf::new();
        }
        if let Some(dir) = api_spec_view::dir_of(&self.path) {
            return dir.to_owned();
        }
        let file = examples::parse(&self.path).map_or(self.path.as_path(), |(request, _)| request);
        file.parent().map_or_default(Path::to_path_buf)
    }
}

/// A row being dragged.
#[derive(Clone)]
struct Dragged {
    path: PathBuf,
    kind: RowKind,
    name: SharedString,
    method: Option<Method>,
    status: Option<u16>,
}

/// Where a drop would go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropTarget {
    Before(usize),
    After(usize),
    Into(usize),
    /// The end of the top level, below the last row.
    End,
}

struct Renaming {
    path: PathBuf,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// What to do once the reloaded collection arrives.
#[derive(Default)]
struct Pending {
    select: Option<PathBuf>,
    rename: bool,
    /// Show the selected request in a tab.
    open: bool,
}

/// What the tree's commands act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Request(PathBuf),
    Folder(PathBuf),
    /// A saved example.
    Example(PathBuf),
    /// A request file that can't be read.
    Broken(PathBuf),
    /// Requests selected together, in the tree's order.
    Several(Vec<PathBuf>),
}

pub struct Sidebar {
    collection: Arc<Collection>,
    rows: Vec<Row>,
    expanded: HashSet<PathBuf>,
    /// The folder last opened or closed by hand, so only its caret turns.
    turned: Option<Turn>,
    /// The row the keys act on.
    selected: Option<PathBuf>,
    /// The requests selected together: empty, or at least two that are all
    /// shown. What acts on one item does nothing then.
    picked: HashSet<PathBuf>,
    /// Where a selection made with Shift starts.
    anchor: Option<PathBuf>,
    renaming: Option<Renaming>,
    drop: Option<DropTarget>,
    dragging: Option<PathBuf>,
    /// An edit is running; others wait until the collection is reloaded.
    busy: bool,
    pending: Pending,
    /// Events from an edit that finished, sent with its reload.
    events: Vec<SidebarEvent>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// What Git says about the collection's files, when it is in a
    /// repository.
    git: Option<Arc<git::Status>>,
    /// The API specs, each with a row in its folder; `None` until they were
    /// looked for.
    specs: Option<Vec<SpecPlace>>,
    mock_runs: bool,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Sidebar {
    pub fn new(collection: Arc<Collection>, cx: &mut Context<Self>) -> Self {
        // Top-level folders start open, so the tree isn't a column of closed
        // folders the first time.
        let expanded = collection
            .items
            .iter()
            .filter(|n| matches!(n, Node::Folder(_)))
            .map(|n| n.path().to_path_buf())
            .collect();
        let mut this = Self {
            collection,
            rows: Vec::new(),
            expanded,
            turned: None,
            selected: None,
            picked: HashSet::new(),
            anchor: None,
            renaming: None,
            drop: None,
            dragging: None,
            busy: false,
            pending: Pending::default(),
            events: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            git: None,
            specs: None,
            mock_runs: false,
            focus: cx.focus_handle().tab_stop(true),
        };
        this.rebuild_rows();
        this
    }

    /// Shows a row for each of the collection's API specs, and one to add
    /// the collection's own while it has none.
    pub fn set_specs(&mut self, specs: &[SpecPlace], cx: &mut Context<Self>) {
        if self.specs.as_deref() != Some(specs) {
            self.specs = Some(specs.to_vec());
            self.rebuild_rows();
            cx.notify();
        }
    }

    /// The row of the API spec named for `dir`. The collection has one
    /// without a spec too, to add it from; a folder doesn't.
    fn spec_row(&self, dir: &Path, depth: usize) -> Option<Row> {
        let place = self.specs.as_ref()?.iter().find(|place| place.dir == dir);
        if place.is_none() && !dir.as_os_str().is_empty() {
            return None;
        }
        Some(Row {
            path: api_spec_view::tab_path(dir),
            depth,
            kind: RowKind::Spec,
            name: "API spec".into(),
            method: None,
            status: None,
            count: place.map_or(0, |place| place.changes),
            expanded: false,
            to_add: place.is_none(),
            running: false,
            problems: place
                .filter(|place| !place.exists)
                .map(|place| match &place.address {
                    Some(address) => format!("{address} wasn’t synced yet").into(),
                    None => {
                        format!("{} isn’t there", crate::paths::display_path(&place.file)).into()
                    }
                }),
        })
    }

    /// The row of the mock server, below the collection's API spec.
    fn mock_row(&self) -> Row {
        Row {
            path: PathBuf::from(mock_view::TAB_PATH),
            depth: 0,
            kind: RowKind::Mock,
            name: "Mock server".into(),
            method: None,
            status: None,
            count: 0,
            expanded: false,
            problems: None,
            to_add: false,
            running: self.mock_runs,
        }
    }

    /// Shows whether the mock server runs.
    pub fn set_mock_runs(&mut self, runs: bool, cx: &mut Context<Self>) {
        if self.mock_runs != runs {
            self.mock_runs = runs;
            self.rebuild_rows();
            cx.notify();
        }
    }

    /// Marks the files Git sees as new, changed or conflicted; `None` when
    /// the collection isn't in a repository.
    pub fn set_git_status(&mut self, status: Option<Arc<git::Status>>, cx: &mut Context<Self>) {
        if self.git != status {
            self.git = status;
            cx.notify();
        }
    }

    /// What Git says about the row's file, or the files in its folder. A
    /// request whose examples are kept in a file beside it changes with
    /// them.
    fn git_state(&self, row: &Row) -> Option<git::FileState> {
        let git = self.git.as_ref()?;
        match row.kind {
            RowKind::Example | RowKind::Spec | RowKind::Mock => None,
            RowKind::Request => git.state_of(&row.path, false).or_else(|| {
                match git.state_of(&examples::file_of(&row.path), false)? {
                    git::FileState::Conflicted => Some(git::FileState::Conflicted),
                    _ => Some(git::FileState::Modified),
                }
            }),
            kind => git.state_of(&row.path, kind == RowKind::Folder),
        }
    }

    /// Takes the collection as it now is on disk, keeping what is open and
    /// selected where those still exist.
    pub fn set_collection(
        &mut self,
        collection: Arc<Collection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.collection = collection;
        self.busy = false;
        let pending = std::mem::take(&mut self.pending);
        if let Some(path) = pending.select {
            self.reveal(&path);
            self.select_only(path);
        }
        self.rebuild_rows();
        if self
            .selected
            .as_ref()
            .is_some_and(|p| self.row_of(p).is_none())
        {
            self.selected = None;
        }
        if let Some(renaming) = &self.renaming
            && self.row_of(&renaming.path).is_none()
        {
            self.renaming = None;
        }
        if let Some(ix) = self.selected_row() {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            if pending.rename {
                self.start_rename(window, cx);
            }
            if pending.open {
                cx.emit(SidebarEvent::Open {
                    path: self.rows[ix].path.clone(),
                    keep: true,
                });
            }
        }
        cx.notify();
    }

    /// The rows to show, from the collection and what is expanded.
    fn rebuild_rows(&mut self) {
        let collection = Arc::clone(&self.collection);
        let problems = attribute_problems(&collection);
        let mut rows = Vec::new();
        self.walk(&collection.items, Path::new(""), 0, &problems, &mut rows);
        self.rows = rows;
        // Requests no longer shown aren't acted on unseen.
        if !self.picked.is_empty() {
            let picked = std::mem::take(&mut self.picked);
            let shown = self
                .request_rows(0..self.rows.len())
                .filter(|path| picked.contains(path))
                .collect();
            self.pick(shown);
        }
    }

    fn walk(
        &self,
        items: &[Node],
        dir: &Path,
        depth: usize,
        problems: &Problems,
        rows: &mut Vec<Row>,
    ) {
        rows.extend(self.spec_row(dir, depth));
        if dir.as_os_str().is_empty() && self.specs.is_some() {
            rows.push(self.mock_row());
        }
        for item in items {
            match item {
                Node::Folder(folder) => {
                    let expanded = self.expanded.contains(&folder.path);
                    rows.push(Row {
                        path: folder.path.clone(),
                        depth,
                        kind: RowKind::Folder,
                        name: folder.name.clone().into(),
                        method: None,
                        status: None,
                        count: count_requests(&folder.items),
                        expanded,
                        problems: problems.on.get(&folder.path).map(|p| p.join("\n").into()),
                        to_add: false,
                        running: false,
                    });
                    if expanded {
                        self.walk(&folder.items, &folder.path, depth + 1, problems, rows);
                    }
                }
                Node::Request(entry) => {
                    let count = entry.examples.len();
                    let expanded = count > 0 && self.expanded.contains(&entry.path);
                    rows.push(Row {
                        path: entry.path.clone(),
                        depth,
                        kind: RowKind::Request,
                        name: entry.request.name.clone().into(),
                        method: entry.request.method,
                        status: None,
                        count,
                        expanded,
                        problems: problems.on.get(&entry.path).map(|p| p.join("\n").into()),
                        to_add: false,
                        running: false,
                    });
                    let shown = if expanded { &*entry.examples } else { &[] };
                    rows.extend(shown.iter().enumerate().map(|(ix, example)| Row {
                        path: examples::path_of(&entry.path, ix),
                        depth: depth + 1,
                        kind: RowKind::Example,
                        name: example.name.clone().into(),
                        method: None,
                        status: example.status,
                        count: 0,
                        expanded: false,
                        problems: None,
                        to_add: false,
                        running: false,
                    }));
                }
            }
        }
        if let Some(broken) = problems.broken.get(dir) {
            for (path, messages) in broken {
                rows.push(Row {
                    path: path.clone(),
                    depth,
                    kind: RowKind::Broken,
                    name: path
                        .file_stem()
                        .map_or_default(|s| s.to_string_lossy().into_owned())
                        .into(),
                    method: None,
                    status: None,
                    count: 0,
                    expanded: false,
                    problems: Some(messages.join("\n").into()),
                    to_add: false,
                    running: false,
                });
            }
        }
    }

    fn row_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.path == path)
    }

    fn selected_row(&self) -> Option<usize> {
        self.selected.as_deref().and_then(|p| self.row_of(p))
    }

    /// Opens every folder above `path`, so its row is shown.
    fn reveal(&mut self, path: &Path) {
        if path == Path::new(mock_view::TAB_PATH) {
            return;
        }
        // An API spec's row is inside the folder it is for.
        let folder = api_spec_view::dir_of(path).or_else(|| path.parent());
        for dir in folder.into_iter().flat_map(Path::ancestors) {
            if dir.as_os_str().is_empty() {
                break;
            }
            self.expanded.insert(dir.to_path_buf());
        }
    }

    /// The row selected, unless several are.
    fn only_row(&self) -> Option<usize> {
        self.selected_row().filter(|_| self.picked.is_empty())
    }

    fn select_only(&mut self, path: PathBuf) {
        self.selected = Some(path);
        self.picked.clear();
        self.anchor = None;
    }

    /// The paths of the requests among the rows in `range`.
    fn request_rows(&self, range: Range<usize>) -> impl DoubleEndedIterator<Item = PathBuf> {
        self.rows[range]
            .iter()
            .filter(|r| r.kind == RowKind::Request)
            .map(|r| r.path.clone())
    }

    /// Selects `requests` together; one is selected as usual.
    fn pick(&mut self, requests: HashSet<PathBuf>) {
        self.picked = requests;
        if self.picked.len() == 1 {
            self.selected = self.picked.drain().next();
        }
    }

    /// Adds the request in row `ix` to the selection, or takes it out.
    fn toggle_picked(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.request_rows(ix..ix + 1).next() else {
            return;
        };
        let mut picked = std::mem::take(&mut self.picked);
        if picked.is_empty()
            && let Some(selected) = self.selected_row()
        {
            picked.extend(self.request_rows(selected..selected + 1));
        }
        if !picked.remove(&path) || picked.is_empty() {
            picked.insert(path.clone());
        }
        self.anchor = Some(path.clone());
        self.selected = Some(path);
        self.pick(picked);
        cx.notify();
    }

    /// Selects the requests from where the selection starts to row `ix`.
    fn extend_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let start = self
            .anchor
            .as_deref()
            .and_then(|p| self.row_of(p))
            .or_else(|| self.selected_row())
            .unwrap_or(ix);
        let requests: Vec<PathBuf> = self
            .request_rows(start.min(ix)..start.max(ix) + 1)
            .collect();
        let end = if ix < start {
            requests.first()
        } else {
            requests.last()
        };
        let Some(end) = end.cloned() else {
            return;
        };
        self.anchor = Some(self.rows[start].path.clone());
        self.selected = Some(end);
        self.pick(requests.into_iter().collect());
        if let Some(ix) = self.selected_row() {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn on_extend_previous(&mut self, _: &ExtendPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            self.select_row(0, cx);
            return;
        };
        let above = self.request_rows(0..ix).next_back();
        if let Some(ix) = above.and_then(|p| self.row_of(&p)) {
            self.extend_to(ix, cx);
        }
    }

    fn on_extend_next(&mut self, _: &ExtendNext, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            self.select_row(0, cx);
            return;
        };
        let below = self.request_rows(ix + 1..self.rows.len()).next();
        if let Some(ix) = below.and_then(|p| self.row_of(&p)) {
            self.extend_to(ix, cx);
        }
    }

    /// Sends the requests selected together. With one selected, the request
    /// shown is sent, as everywhere else in the window.
    fn on_send(&mut self, _: &SendRequest, _: &mut Window, cx: &mut Context<Self>) {
        if self.picked.is_empty() {
            cx.propagate();
            return;
        }
        let paths = self
            .request_rows(0..self.rows.len())
            .filter(|path| self.picked.contains(path))
            .collect();
        cx.emit(SidebarEvent::SendTogether(paths));
    }

    fn on_send_several(&mut self, _: &SendSeveral, _: &mut Window, cx: &mut Context<Self>) {
        self.on_one_request(SidebarEvent::SendSeveral, cx);
    }

    fn on_compare_environments(
        &mut self,
        _: &CompareEnvironments,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.on_one_request(SidebarEvent::CompareEnvironments, cx);
    }

    /// Asks for something with the selected request. On a folder it is the
    /// request shown, as everywhere else in the window.
    fn on_one_request(&self, event: fn(PathBuf) -> SidebarEvent, cx: &mut Context<Self>) {
        let row = self.only_row().map(|ix| &self.rows[ix]);
        match row {
            Some(row) if row.kind == RowKind::Request => cx.emit(event(row.path.clone())),
            _ if self.picked.is_empty() => cx.propagate(),
            _ => {}
        }
    }

    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(path) = self.rows.get(ix).map(|r| r.path.clone()) {
            self.select_only(path);
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn set_expanded(&mut self, ix: usize, open: bool, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix) else {
            return;
        };
        if !row.opens() || row.expanded == open {
            return;
        }
        let path = row.path.clone();
        if open {
            self.expanded.insert(path.clone());
        } else {
            self.expanded.remove(&path);
        }
        let count = self.turned.as_ref().map_or(0, |t| t.count + 1);
        self.turned = Some(Turn {
            path,
            count,
            at: Instant::now(),
        });
        self.rebuild_rows();
        cx.notify();
    }

    // ----- Keyboard -----

    fn on_select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self.selected_row().map_or(0, |ix| ix.saturating_sub(1));
        self.select_row(ix, cx);
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self
            .selected_row()
            .map_or(0, |ix| (ix + 1).min(self.rows.len().saturating_sub(1)));
        self.select_row(ix, cx);
    }

    fn on_select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select_row(0, cx);
    }

    fn on_select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.select_row(self.rows.len().saturating_sub(1), cx);
    }

    fn on_collapse_or_parent(
        &mut self,
        _: &CollapseOrParent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.selected_row() else {
            return;
        };
        let row = &self.rows[ix];
        if row.expanded {
            self.set_expanded(ix, false, cx);
        } else {
            let parent = match row.kind {
                RowKind::Spec => self.row_of(&row.folder()),
                _ => row.path.parent().and_then(|p| self.row_of(p)),
            };
            if let Some(parent) = parent {
                self.select_row(parent, cx);
            }
        }
    }

    fn on_expand_or_child(&mut self, _: &ExpandOrChild, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            return;
        };
        let row = &self.rows[ix];
        if !row.opens() {
            return;
        }
        if row.expanded {
            if self.rows.get(ix + 1).is_some_and(|r| r.depth > row.depth) {
                self.select_row(ix + 1, cx);
            }
        } else {
            self.set_expanded(ix, true, cx);
        }
    }

    fn on_toggle_folder(&mut self, _: &ToggleFolder, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.selected_row() {
            if self.rows[ix].kind == RowKind::Mock {
                cx.emit(SidebarEvent::OpenMock);
                return;
            }
            if self.rows[ix].kind == RowKind::Spec {
                cx.emit(SidebarEvent::OpenSpec(self.rows[ix].folder()));
                return;
            }
            if matches!(self.rows[ix].kind, RowKind::Request | RowKind::Example) {
                cx.emit(SidebarEvent::Open {
                    path: self.rows[ix].path.clone(),
                    keep: true,
                });
                return;
            }
            let open = !self.rows[ix].expanded;
            self.set_expanded(ix, open, cx);
        }
    }

    /// Selects the row of `path`, opening the folders above it, as when its
    /// tab is shown.
    pub fn show(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(path) {
            return;
        }
        // Showing one of the requests selected together keeps them selected.
        if self.picked.contains(path) {
            self.selected = Some(path.to_owned());
            cx.notify();
            return;
        }
        self.reveal(path);
        self.rebuild_rows();
        if let Some(ix) = self.row_of(path) {
            self.select_row(ix, cx);
        } else {
            self.select_only(path.to_owned());
            cx.notify();
        }
    }

    // ----- Clicks -----

    /// Ctrl adds a request to the selection, Shift selects up to it. A plain
    /// click selects one row, and opens the request or opens or closes the
    /// folder.
    fn clicked(
        &mut self,
        ix: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        let Some(row) = self.rows.get(ix) else {
            return;
        };
        let (path, kind, open) = (row.path.clone(), row.kind, row.expanded);
        let folder = row.folder();
        let modifiers = event.modifiers();
        if modifiers.shift {
            self.extend_to(ix, cx);
            return;
        }
        if modifiers.secondary(cx) {
            self.toggle_picked(ix, cx);
            return;
        }
        self.select_only(path.clone());
        match kind {
            // Every click counts, however quickly it follows the last.
            RowKind::Folder => self.set_expanded(ix, !open, cx),
            RowKind::Request | RowKind::Example => cx.emit(SidebarEvent::Open {
                path,
                keep: event.click_count() > 1,
            }),
            RowKind::Spec => cx.emit(SidebarEvent::OpenSpec(folder)),
            RowKind::Mock => cx.emit(SidebarEvent::OpenMock),
            RowKind::Broken => {}
        }
        cx.notify();
    }

    /// The menu acts on the row clicked, or on all selected with it.
    fn right_clicked(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.rows.get(ix).map(|r| r.path.clone()) else {
            return;
        };
        if self.picked.contains(&path) {
            self.selected = Some(path);
        } else {
            self.select_only(path);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // ----- Edits -----

    /// Runs a change to the files off the UI thread, then asks for a reload.
    /// `done` turns the result into what to select afterwards.
    fn run_edit<T: Send + 'static>(
        &mut self,
        edit: impl FnOnce(&Collection) -> Result<T, butter_core::collection::EditError> + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        let collection = Arc::clone(&self.collection);
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { edit(&collection) }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        done(this, value);
                        for event in std::mem::take(&mut this.events) {
                            cx.emit(event);
                        }
                    }
                    Err(err) => {
                        this.busy = false;
                        cx.emit(SidebarEvent::Notice(sentence(&err.to_string())));
                    }
                }
                // Reload either way: a failed change may have done part of
                // its work.
                cx.emit(SidebarEvent::Changed);
            })
            .ok();
        })
        .detach();
    }

    /// The folder new items go in: the selected folder, or the one holding
    /// the selected request.
    pub(crate) fn target_dir(&self) -> PathBuf {
        self.selected_row()
            .map_or_default(|ix| self.rows[ix].folder())
    }

    /// Adds a request or folder and starts renaming it.
    pub fn new_item(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let dir = self.target_dir();
        if !dir.as_os_str().is_empty() {
            self.expanded.insert(dir.clone());
        }
        self.run_edit(
            move |c| match kind {
                Kind::Request => c.create_request(&dir, "New request"),
                Kind::Folder => c.create_folder(&dir, "New folder"),
            },
            |this, path| {
                this.pending = Pending {
                    select: Some(path),
                    rename: true,
                    open: false,
                };
            },
            cx,
        );
    }

    /// Adds a request called `name` and shows it.
    pub fn new_request_named(&mut self, name: String, cx: &mut Context<Self>) {
        let dir = self.target_dir();
        if !dir.as_os_str().is_empty() {
            self.expanded.insert(dir.clone());
        }
        self.run_edit(
            move |c| c.create_request(&dir, &name),
            |this, path| {
                this.pending = Pending {
                    select: Some(path),
                    rename: false,
                    open: true,
                };
            },
            cx,
        );
    }

    /// What is selected.
    pub fn target(&self) -> Option<Target> {
        if !self.picked.is_empty() {
            let paths = self
                .request_rows(0..self.rows.len())
                .filter(|path| self.picked.contains(path))
                .collect();
            return Some(Target::Several(paths));
        }
        let row = &self.rows[self.selected_row()?];
        let path = row.path.clone();
        Some(match row.kind {
            RowKind::Request => Target::Request(path),
            RowKind::Folder => Target::Folder(path),
            RowKind::Example => Target::Example(path),
            RowKind::Broken => Target::Broken(path),
            RowKind::Spec | RowKind::Mock => return None,
        })
    }

    pub(crate) fn on_rename(
        &mut self,
        _: &RenameItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_rename(window, cx);
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.only_row().map(|ix| &self.rows[ix]) else {
            return;
        };
        if matches!(row.kind, RowKind::Broken | RowKind::Spec | RowKind::Mock) {
            return;
        }
        let path = row.path.clone();
        let name = row.name.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_rename(true, window, cx);
                }
                _ => {}
            });
        self.renaming = Some(Renaming {
            path,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn finish_rename(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        cx.notify();
        let name = renaming.input.read(cx).value().trim().to_owned();
        let unchanged = self
            .row_of(&renaming.path)
            .is_some_and(|ix| self.rows[ix].name.as_ref() == name);
        if !keep || name.is_empty() || unchanged {
            return;
        }
        let old = renaming.path;
        if let Some((request, index)) = examples::parse(&old) {
            self.edit_examples(
                request.to_owned(),
                move |file| {
                    let mut all = file.examples()?;
                    if index < all.len() {
                        let mut example = all.swap_remove(index);
                        example.name = name;
                        file.set_example(index, &example)?;
                    }
                    Ok((index, None))
                },
                cx,
            );
            return;
        }
        let from = old.clone();
        self.run_edit(
            move |c| c.rename(&from, &name),
            move |this, new: PathBuf| {
                this.moved(&old, &new);
                this.pending.select = Some(new);
            },
            cx,
        );
    }

    fn on_escape(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.is_some() {
            self.finish_rename(false, window, cx);
        } else {
            cx.propagate();
        }
    }

    pub(crate) fn on_duplicate(
        &mut self,
        _: &DuplicateItem,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.editable_selection() else {
            return;
        };
        if let Some((request, index)) = examples::parse(&path) {
            self.edit_examples(
                request.to_owned(),
                move |file| {
                    let mut all = file.examples()?;
                    if index >= all.len() {
                        return Ok((index, None));
                    }
                    let names: Vec<String> = all.iter().map(|e| e.name.clone()).collect();
                    let mut copy = all.swap_remove(index);
                    copy.name = examples::free_name(&format!("{} copy", copy.name), &names);
                    file.insert_example(index + 1, &copy)?;
                    Ok((index + 1, Some(Change::Added(index + 1))))
                },
                cx,
            );
            return;
        }
        self.run_edit(
            move |c| c.duplicate(&path),
            |this, copy| this.pending.select = Some(copy),
            cx,
        );
    }

    pub(crate) fn on_delete(
        &mut self,
        _: &DeleteItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.only_row() else {
            return;
        };
        let row = &self.rows[ix];
        if matches!(row.kind, RowKind::Broken | RowKind::Spec | RowKind::Mock) {
            return;
        }
        let path = row.path.clone();
        let title = match row.kind {
            RowKind::Folder if row.count > 0 => format!(
                "Delete “{}” and the {} in it?",
                row.name,
                crate::workspace::plural(row.count, "request", "requests")
            ),
            _ => format!("Delete “{}”?", row.name),
        };
        // Afterwards, select the row that takes this one's place.
        let next = self
            .rows
            .iter()
            .skip(ix + 1)
            .find(|r| !r.path.starts_with(&path))
            .or_else(|| ix.checked_sub(1).map(|i| &self.rows[i]))
            .map(|r| r.path.clone());
        let this = cx.entity().downgrade();
        let ok = match row.kind {
            RowKind::Folder => "Delete folder",
            RowKind::Example => "Delete example",
            RowKind::Request | RowKind::Broken | RowKind::Spec | RowKind::Mock => "Delete request",
        };
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let this = this.clone();
            let path = path.clone();
            let next = next.clone();
            alert
                .title(title.clone())
                .footer(ui::dialog::buttons(ui::dialog::ok(ok, focus).danger(), cx))
                .on_ok(move |_, _, cx| {
                    let path = path.clone();
                    let next = next.clone();
                    this.update(cx, |this, cx| {
                        if let Some((request, index)) = examples::parse(&path) {
                            this.delete_example(request.to_owned(), index, cx);
                            return;
                        }
                        let deleted = path.clone();
                        this.run_edit(
                            move |c| c.delete(&path),
                            move |this, ()| {
                                this.events.push(SidebarEvent::Deleted(deleted));
                                this.pending.select = next;
                            },
                            cx,
                        );
                    })
                    .ok();
                    true
                })
        });
    }

    /// Changes the examples of the request at `request` on disk. `edit`
    /// returns the place of the one to select afterwards, and how the list
    /// changed.
    fn edit_examples(
        &mut self,
        request: PathBuf,
        edit: impl FnOnce(&mut RequestFile) -> Result<(usize, Option<Change>), FileError>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let file = request.clone();
        self.run_edit(
            move |c| Ok(examples::edit(&c.root, &file, edit)?),
            move |this, (index, change)| {
                this.pending.select = Some(examples::path_of(&request, index));
                if let Some(change) = change {
                    this.events
                        .push(SidebarEvent::ExamplesChanged(request, change));
                }
            },
            cx,
        );
    }

    fn delete_example(&mut self, request: PathBuf, index: usize, cx: &mut Context<Self>) {
        let file = request.clone();
        self.run_edit(
            move |c| {
                Ok(examples::edit(&c.root, &file, |file| {
                    file.remove_example(index)?;
                    Ok(file.examples()?.len())
                })?)
            },
            move |this, left| {
                // The one that takes its place, or the last, or the request.
                this.pending.select = Some(match left {
                    0 => request.clone(),
                    left => examples::path_of(&request, index.min(left - 1)),
                });
                let change = Change::Removed(index);
                this.events
                    .push(SidebarEvent::ExamplesChanged(request, change));
            },
            cx,
        );
    }

    /// Adds `example` after the others of the request at `request`, and
    /// shows it.
    pub fn add_example(&mut self, request: PathBuf, example: Example, cx: &mut Context<Self>) {
        let file = request.clone();
        self.run_edit(
            move |c| {
                Ok(examples::edit(&c.root, &file, |file| {
                    let index = file.examples()?.len();
                    file.insert_example(index, &example)?;
                    Ok(index)
                })?)
            },
            move |this, index| {
                this.pending = Pending {
                    select: Some(examples::path_of(&request, index)),
                    rename: false,
                    open: true,
                };
            },
            cx,
        );
    }

    /// Opens the request of the example at `path`, so the example is among
    /// the rows, without selecting it.
    pub fn show_example(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.reveal(path);
        self.rebuild_rows();
        cx.notify();
    }

    fn on_new_example(&mut self, _: &NewExample, _: &mut Window, cx: &mut Context<Self>) {
        // From an example: another of the same request.
        if let Some(row) = self.only_row().map(|ix| &self.rows[ix])
            && let Some((request, _)) = examples::parse(&row.path)
        {
            cx.emit(SidebarEvent::NewExample(request.to_owned()));
            return;
        }
        self.on_one_request(SidebarEvent::NewExample, cx);
    }

    fn on_open_example(
        &mut self,
        _: &OpenExampleAsRequest,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.only_row().map(|ix| &self.rows[ix]) {
            Some(row) if row.kind == RowKind::Example => {
                cx.emit(SidebarEvent::OpenExampleAsRequest(row.path.clone()));
            }
            _ => cx.propagate(),
        }
    }

    pub(crate) fn on_folder_settings(
        &mut self,
        _: &FolderSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.selected_row()
            && self.rows[ix].kind == RowKind::Folder
        {
            cx.emit(SidebarEvent::OpenSettings(self.rows[ix].path.clone()));
        }
    }

    fn on_git_history(&mut self, _: &GitHistory, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.only_row()
            && self.rows[ix].kind == RowKind::Request
        {
            cx.emit(SidebarEvent::GitHistory(self.rows[ix].path.clone()));
        }
    }

    pub(crate) fn on_export_folder(
        &mut self,
        _: &ExportFolder,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.selected_row()
            && self.rows[ix].kind == RowKind::Folder
        {
            cx.emit(SidebarEvent::Export(self.rows[ix].path.clone()));
        }
    }

    /// Opens the runner of the selected folder, or of the folder the
    /// selected request is in.
    pub(crate) fn on_run_folder(&mut self, _: &RunFolder, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            cx.emit(SidebarEvent::Run(PathBuf::new()));
            return;
        };
        let row = &self.rows[ix];
        cx.emit(SidebarEvent::Run(row.folder()));
    }

    /// Copies the selected request as code, if a request is selected.
    fn copy_as(&mut self, language: butter_core::snippet::Language, cx: &mut Context<Self>) {
        let Some(ix) = self.only_row() else {
            return;
        };
        let row = &self.rows[ix];
        if row.kind == RowKind::Request {
            cx.emit(SidebarEvent::CopyAs {
                path: row.path.clone(),
                language,
            });
        }
    }

    pub(crate) fn on_reveal(&mut self, _: &RevealItem, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &self.selected
            && self.picked.is_empty()
        {
            if path == Path::new(mock_view::TAB_PATH) {
                return;
            }
            if let Some(dir) = api_spec_view::dir_of(path) {
                let mut specs = self.specs.iter().flatten();
                if let Some(place) = specs.find(|place| place.dir == dir) {
                    cx.reveal_path(&place.file);
                }
                return;
            }
            let file = match examples::parse(path) {
                Some((request, _)) => examples::file_of(request),
                None => path.clone(),
            };
            cx.reveal_path(&self.collection.root.join(file));
        }
    }

    /// The selected path, if it can be renamed, moved or copied.
    fn editable_selection(&self) -> Option<PathBuf> {
        let ix = self.only_row()?;
        let row = &self.rows[ix];
        (!matches!(row.kind, RowKind::Broken | RowKind::Spec | RowKind::Mock))
            .then(|| row.path.clone())
    }

    /// Carries open folders and the selection over to an item's new path.
    fn moved(&mut self, old: &Path, new: &Path) {
        if old == new {
            return;
        }
        self.events.push(SidebarEvent::Moved {
            old: old.to_owned(),
            new: new.to_owned(),
        });
        let remap = |p: &Path| crate::paths::moved(p, old, new);
        self.expanded = self
            .expanded
            .iter()
            .map(|p| remap(p).unwrap_or_else(|| p.clone()))
            .collect();
        if let Some(selected) = &self.selected
            && let Some(path) = remap(selected)
        {
            self.selected = Some(path);
        }
    }

    // ----- Drag and drop -----

    fn drag_moved(&mut self, event: &DragMoveEvent<Dragged>, cx: &mut Context<Self>) {
        let bounds = event.bounds;
        let position = event.event.position;
        let target = if bounds.contains(&position) {
            let offset = self.scroll.0.borrow().base_handle.offset().y;
            let y = f32::from(position.y - bounds.top() - offset);
            let dragged = event.drag(cx);
            self.drop_target(dragged, y)
        } else {
            None
        };
        if target != self.drop {
            self.drop = target;
            cx.notify();
        }
    }

    /// Where `dragged` would land with the pointer `y` pixels from the top
    /// of the list, or `None` where it can't go.
    fn drop_target(&self, dragged: &Dragged, y: f32) -> Option<DropTarget> {
        if y < 0.0 {
            return None;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "y is positive and far below usize::MAX rows"
        )]
        let ix = (y / ROW_HEIGHT) as usize;
        let is_example = dragged.kind == RowKind::Example;
        let Some(row) = self.rows.get(ix) else {
            return (!is_example).then_some(DropTarget::End);
        };
        #[allow(clippy::cast_precision_loss, reason = "row indexes are small")]
        let within = (y - ix as f32 * ROW_HEIGHT) / ROW_HEIGHT;
        if is_example {
            // An example stays with its request: only its place changes.
            let sibling =
                row.kind == RowKind::Example && row.path.parent() == dragged.path.parent();
            return (sibling && row.path != dragged.path).then_some(if within < 0.5 {
                DropTarget::Before(ix)
            } else {
                DropTarget::After(ix)
            });
        }
        if dragged.kind == RowKind::Request && row.kind == RowKind::Example {
            // Between a request's examples is after the request.
            let request = row.path.parent().filter(|p| *p != dragged.path)?;
            return self.row_of(request).map(DropTarget::After);
        }
        let target = match (dragged.kind, row.kind) {
            (RowKind::Request, RowKind::Request) if within < 0.5 => DropTarget::Before(ix),
            (RowKind::Request, RowKind::Request) => DropTarget::After(ix),
            (RowKind::Folder, RowKind::Folder) if within < 0.25 => DropTarget::Before(ix),
            (RowKind::Folder, RowKind::Folder) if within > 0.75 && !row.expanded => {
                DropTarget::After(ix)
            }
            (_, RowKind::Folder) => DropTarget::Into(ix),
            _ => return None,
        };
        let dir = match target {
            DropTarget::Into(_) => row.path.as_path(),
            _ => row.path.parent().unwrap_or(Path::new("")),
        };
        let onto_itself = row.path == dragged.path;
        let into_itself = dragged.kind == RowKind::Folder && dir.starts_with(&dragged.path);
        (!onto_itself && !into_itself).then_some(target)
    }

    fn dropped(&mut self, dragged: &Dragged, cx: &mut Context<Self>) {
        let target = self.drop.take();
        self.dragging = None;
        cx.notify();
        let Some(target) = target else {
            return;
        };
        if let Some((request, from)) = examples::parse(&dragged.path) {
            self.drop_example(request, from, target, cx);
            return;
        }
        let kind = if dragged.kind == RowKind::Folder {
            Kind::Folder
        } else {
            Kind::Request
        };
        let (dir, index) = match target {
            DropTarget::End => (PathBuf::new(), usize::MAX),
            DropTarget::Into(ix) => (self.rows[ix].path.clone(), usize::MAX),
            DropTarget::Before(ix) | DropTarget::After(ix) => {
                let row = &self.rows[ix];
                let dir = row.path.parent().map_or_default(Path::to_path_buf);
                let siblings: Vec<&Path> = self
                    .collection
                    .items_in(&dir)
                    .unwrap_or_default()
                    .iter()
                    .filter(|n| n.kind() == kind && n.path() != dragged.path)
                    .map(Node::path)
                    .collect();
                let at = siblings.iter().position(|p| *p == row.path).unwrap_or(0);
                let index = if matches!(target, DropTarget::After(_)) {
                    at + 1
                } else {
                    at
                };
                (dir, index)
            }
        };
        if !dir.as_os_str().is_empty() {
            self.expanded.insert(dir.clone());
        }
        let item = dragged.path.clone();
        self.run_edit(
            move |c| c.place(&item, &dir, index),
            {
                let old = dragged.path.clone();
                move |this, new: PathBuf| {
                    this.moved(&old, &new);
                    this.pending.select = Some(new);
                }
            },
            cx,
        );
    }

    fn drop_example(
        &mut self,
        request: &Path,
        from: usize,
        target: DropTarget,
        cx: &mut Context<Self>,
    ) {
        let (row, after) = match target {
            DropTarget::Before(row) => (row, 0),
            DropTarget::After(row) => (row, 1),
            DropTarget::Into(_) | DropTarget::End => return,
        };
        let Some((_, at)) = self.rows.get(row).and_then(|r| examples::parse(&r.path)) else {
            return;
        };
        // Its place once it is taken out from where it was.
        let to = at + after - usize::from(at > from);
        if to == from {
            return;
        }
        self.edit_examples(
            request.to_owned(),
            move |file| {
                file.move_example(from, to)?;
                Ok((to, Some(Change::Moved { from, to })))
            },
            cx,
        );
    }

    // ----- Drawing -----

    fn render_rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        range
            .filter(|ix| *ix < self.rows.len())
            .map(|ix| self.render_row(ix, window, cx))
            .collect()
    }

    /// Whether the arrow keys act on row `ix`: the selected one or else the
    /// first, while the tree has keyboard focus.
    fn has_keys(&self, ix: usize, window: &Window) -> bool {
        theme::in_use(&self.focus, window)
            && match &self.selected {
                Some(selected) => *selected == self.rows[ix].path,
                None => ix == 0,
            }
    }

    /// Which turn of `row`'s caret to animate: only one turned a moment ago,
    /// not one scrolled into view.
    fn turn(&self, row: &Row) -> Option<u64> {
        self.turned
            .as_ref()
            .filter(|t| t.path == row.path && t.at.elapsed() < ui::motion::FAST * 2)
            .map(|t| t.count)
    }

    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let keys_here = self.has_keys(ix, window);
        let secondary = theme::colors(cx).text_secondary;
        let label = self.render_label(row, secondary, cx);
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let current = self.selected.as_ref() == Some(&row.path);
        let picked = self.picked.contains(&row.path);
        let selected = picked || (current && self.picked.is_empty());
        let drop = self.drop.filter(|_| cx.has_active_drag());
        let into = drop == Some(DropTarget::Into(ix));
        let line_before = drop == Some(DropTarget::Before(ix));
        let line_after = drop == Some(DropTarget::After(ix));
        let dimmed = cx.has_active_drag() && self.dragging.as_ref() == Some(&row.path);

        #[allow(clippy::cast_precision_loss, reason = "depths are small")]
        let indent = px(6.0 + row.depth as f32 * INDENT);
        let leading = row_leading(ix, row, self.turn(row), theme.muted_foreground, cx);

        let trailing = row_trailing(ix, row, theme.muted_foreground, cx);
        let git_state = self.git_state(row);
        let git_mark = git_state.map(|state| git_mark(ix, row.kind, state, theme.warning, colors));

        let fill = theme::selected_row(keys_here, theme::in_use(&self.focus, window), cx);
        let element = tree_item(div().id(("row", ix)), row, selected, current, git_state)
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            // Highlights next to each other stay apart.
            .py(px(1.0))
            .relative()
            .child(
                h_flex()
                    // gpui only redraws for a hover style on an element with an id.
                    .id("fill")
                    .size_full()
                    .pl(indent)
                    .pr(px(8.0))
                    .gap(px(6.0))
                    .rounded(theme.radius)
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        colors.text_secondary
                    })
                    .when(selected && !into, |d| d.bg(fill))
                    .when(into, |d| d.bg(colors.selected))
                    .when(!selected && !into, |d| d.hover(|s| s.bg(colors.raised)))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .when(keys_here && !selected, |d| d.bg(colors.raised))
                    .when(into, |d| d.border_color(colors.accent_text))
                    .when(dimmed, |d| d.opacity(0.4))
                    .child(leading)
                    .child(label)
                    .children(git_mark)
                    .children(trailing),
            )
            .when(line_before || line_after, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(indent + px(6.0))
                        .right(px(6.0))
                        .h(px(2.0))
                        .rounded_full()
                        .bg(colors.accent_text)
                        .when(line_before, |l| l.top(px(-1.0)))
                        .when(line_after, |l| l.bottom(px(-1.0))),
                )
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.right_clicked(ix, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.clicked(ix, event, window, cx);
            }));

        let element = self.draggable(element, row, cx);

        let focus = self.focus.clone();
        let (row_kind, to_add, running) = (row.kind, row.to_add, row.running);
        let in_git = self.git.is_some();
        let together = if picked { self.picked.len() } else { 0 };
        element
            .context_menu(move |menu, window, cx| {
                if together > 0 {
                    return menu.action_context(focus.clone()).item(
                        PopupMenuItem::new(if together == 2 {
                            "Send and compare 2 requests".to_owned()
                        } else {
                            format!("Send {together} requests")
                        })
                        .icon(Icon::empty().path("icons/play.svg"))
                        .action(Box::new(SendRequest)),
                    );
                }
                if row_kind == RowKind::Mock {
                    return mock_menu(menu.action_context(focus.clone()), running);
                }
                row_menu(menu, &focus, row_kind, to_add, in_git, window, cx)
            })
            .into_any_element()
    }

    /// The row's name, or the field to rename it in.
    fn render_label(&self, row: &Row, secondary: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let renaming = self
            .renaming
            .as_ref()
            .filter(|r| r.path == row.path)
            .map(|r| r.input.clone());
        match renaming {
            Some(input) => div()
                .flex_1()
                .min_w_0()
                .on_action(cx.listener(Self::on_escape))
                .map(keep_tree_keys_out)
                // Escape here cancels the rename outright.
                .child(ui::input(&input).xsmall().restore_on_escape(false))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(row.kind == RowKind::Folder, StyledExt::font_medium)
                .when(row.kind == RowKind::Broken, |d| d.text_color(secondary))
                .child(row.name.clone())
                .into_any_element(),
        }
    }

    /// Lets a row be dragged, unless it is being renamed or can't be moved.
    fn draggable(
        &self,
        element: Stateful<Div>,
        row: &Row,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.renaming.is_none()
            && !matches!(row.kind, RowKind::Broken | RowKind::Spec | RowKind::Mock)
        {
            let dragged = Dragged {
                path: row.path.clone(),
                kind: row.kind,
                name: row.name.clone(),
                method: row.method,
                status: row.status,
            };
            let this = cx.entity().downgrade();
            return element.on_drag(dragged, move |dragged, _, _, cx| {
                this.update(cx, |this, cx| {
                    this.dragging = Some(dragged.path.clone());
                    cx.notify();
                })
                .ok();
                let dragged = dragged.clone();
                cx.new(|_| DragPreview(dragged))
            });
        }

        element
    }

    fn render_toolbar(cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .h(px(TOOLBAR_HEIGHT))
            .flex_none()
            .pl(px(14.0))
            .pr(px(6.0))
            .gap_1()
            .child(crate::history_list::sidebar_switch(false, cx))
            .child(
                ui::button("new-request")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip_with_action("New request", &NewRequest, Some(actions::WORKSPACE))
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(NewRequest), cx);
                    }),
            )
            .child(
                ui::button("new-folder")
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/folder-plus.svg"))
                    .tooltip_with_action("New folder", &NewFolder, Some(actions::WORKSPACE))
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(NewFolder), cx);
                    }),
            )
            .child(
                ui::button("run-collection")
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/play.svg"))
                    .tooltip_with_action(
                        "Run the collection",
                        &RunCollection,
                        Some(actions::WORKSPACE),
                    )
                    .on_click(|_: &ClickEvent, window, cx| {
                        window.dispatch_action(Box::new(RunCollection), cx);
                    }),
            )
            .text_color(theme.foreground)
    }

    fn render_problems(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let problems = &self.collection.problems;
        if problems.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let message: SharedString = problems
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        let files: HashSet<&Path> = problems.iter().map(|p| p.path.as_path()).collect();
        Some(
            h_flex()
                .id("problems")
                .flex_none()
                .gap_2()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .text_size(px(12.0))
                .text_color(colors.status_client_error)
                .child(Icon::new(IconName::TriangleAlert).small())
                .child(crate::workspace::plural(
                    files.len(),
                    "file with problems",
                    "files with problems",
                ))
                .tooltip(move |window, cx| ui::tooltip(message.clone()).build(window, cx))
                .into_any_element(),
        )
    }

    /// The files that open read-only, with why in a tooltip.
    fn render_read_only(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let files = &self.collection.read_only;
        if files.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let message: SharedString = files
            .iter()
            .map(|f| format!("{}: {}", f.path.display(), sentence(&f.message)))
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        Some(
            h_flex()
                .id("read-only")
                .flex_none()
                .gap_2()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(theme.border)
                .text_size(px(12.0))
                .text_color(colors.text_secondary)
                .child(Icon::empty().path("icons/lock.svg").small())
                .child(crate::workspace::plural(
                    files.len(),
                    "file opens read-only",
                    "files open read-only",
                ))
                .tooltip(move |window, cx| ui::tooltip(message.clone()).build(window, cx))
                .into_any_element(),
        )
    }
}

/// While a name is being typed, keys the field doesn't use itself (Enter,
/// the arrows, Delete, Ctrl+D…) must not also act on the tree around it.
fn keep_tree_keys_out(field: Div) -> Div {
    field
        .on_action(|_: &SelectPrevious, _, _| {})
        .on_action(|_: &SelectNext, _, _| {})
        .on_action(|_: &ExtendPrevious, _, _| {})
        .on_action(|_: &ExtendNext, _, _| {})
        .on_action(|_: &SelectFirst, _, _| {})
        .on_action(|_: &SelectLast, _, _| {})
        .on_action(|_: &CollapseOrParent, _, _| {})
        .on_action(|_: &ExpandOrChild, _, _| {})
        .on_action(|_: &ToggleFolder, _, _| {})
        .on_action(|_: &RenameItem, _, _| {})
        .on_action(|_: &DuplicateItem, _, _| {})
        .on_action(|_: &DeleteItem, _, _| {})
}

/// A row as screen readers know it: an item of the tree, named, with its
/// level, whether it is open and selected, and after its name a request's
/// method or what is wrong with its file. The current row, the one the keys
/// act on, is the one read while the tree has the focus.
fn tree_item(
    element: Stateful<Div>,
    row: &Row,
    selected: bool,
    current: bool,
    git_state: Option<git::FileState>,
) -> Stateful<Div> {
    let description = match (row_description(row), git_state) {
        (Some(d), Some(state)) => Some(format!("{d}, {}", state.as_str()).into()),
        (None, Some(state)) => Some(state.as_str().into()),
        (d, None) => d,
    };
    element
        .cursor_pointer()
        .role(gpui::Role::TreeItem)
        .aria_label(row.name.clone())
        .aria_level(row.depth + 1)
        .aria_selected(selected)
        .when(current, StatefulInteractiveElement::aria_active_descendant)
        .when(row.opens(), |d| d.aria_expanded(row.expanded))
        .when_some(description, StatefulInteractiveElement::aria_description)
}

/// What is said of a row after its name: the method, the status, or what is
/// wrong with its file.
fn row_description(row: &Row) -> Option<SharedString> {
    match (row.kind, row.method) {
        (RowKind::Spec, _) if row.to_add => Some("Not added yet".into()),
        (RowKind::Spec, _) => row.problems.clone().or_else(|| {
            (row.count > 0).then(|| crate::workspace::plural(row.count, "change", "changes").into())
        }),
        (RowKind::Mock, _) => row.running.then(|| "Running".into()),
        (RowKind::Broken, _) => Some(
            row.problems
                .clone()
                .unwrap_or_else(|| "Can't be read".into()),
        ),
        (RowKind::Request, Some(method)) => Some(method.as_str().into()),
        (RowKind::Example, _) => row
            .status
            .map(|status| status_text(status, status_reason(status)).into()),
        _ => None,
    }
}

/// The chevron and folder icon, the request's method after the chevron of
/// its examples, or an example's status.
fn row_leading(
    ix: usize,
    row: &Row,
    turn: Option<u64>,
    muted: Hsla,
    cx: &Context<Sidebar>,
) -> AnyElement {
    let colors = theme::colors(cx);
    match row.kind {
        RowKind::Folder => h_flex()
            .flex_none()
            .gap_1()
            .text_color(muted)
            .child(folder_caret(row, turn))
            .child(
                Icon::new(if row.expanded {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                })
                .small(),
            )
            .into_any_element(),
        // In line with the folders' carets.
        RowKind::Spec => Icon::empty()
            .path(if row.problems.is_some() {
                "icons/unlink.svg"
            } else {
                "icons/file-code.svg"
            })
            .small()
            .flex_none()
            .text_color(muted)
            .into_any_element(),
        RowKind::Mock => Icon::empty()
            .path("icons/server.svg")
            .small()
            .flex_none()
            .text_color(muted)
            .into_any_element(),
        RowKind::Example => ui::status_badge(row.status, cx)
            .w(px(ui::BADGE_COLUMN_WIDTH))
            .ml(px(CARET_COLUMN))
            .into_any_element(),
        RowKind::Request if row.opens() => {
            let open = row.expanded;
            let badge = ui::method_badge(row.method, row.method.map_or("—", method_label), cx);
            h_flex()
                .flex_none()
                .child(
                    h_flex()
                        .id(("examples", ix))
                        .debug_selector(move || format!("examples-{ix}"))
                        .w(px(CARET_COLUMN))
                        .h(px(ROW_HEIGHT - 4.0))
                        .text_color(muted)
                        .hover(|d| d.text_color(cx.theme().foreground))
                        .child(folder_caret(row, turn))
                        // The rest of the row opens the request.
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            window.focus(&this.focus, cx);
                            this.set_expanded(ix, !open, cx);
                        })),
                )
                .child(badge.w(px(ui::BADGE_COLUMN_WIDTH)))
                .into_any_element()
        }
        RowKind::Request | RowKind::Broken => match (row.kind, row.method) {
            (RowKind::Request, Some(m)) => ui::method_badge(Some(m), method_label(m), cx)
                .w(px(ui::BADGE_COLUMN_WIDTH))
                .ml(px(CARET_COLUMN)),
            (kind, _) => div()
                .flex_none()
                .w(px(ui::BADGE_COLUMN_WIDTH))
                .ml(px(CARET_COLUMN))
                .text_center()
                .text_color(if kind == RowKind::Broken {
                    colors.status_client_error
                } else {
                    colors.method_other
                })
                .child("—"),
        }
        .into_any_element(),
    }
}

/// The caret before a folder: pointing right when closed, down when open.
/// After a click it turns between the two; `turn` numbers that click.
fn folder_caret(row: &Row, turn: Option<u64>) -> AnyElement {
    let open = row.expanded;
    let angle = move |t: f32| {
        let t = if open { t } else { 1.0 - t };
        gpui::radians(std::f32::consts::FRAC_PI_2 * t)
    };
    let caret = Icon::new(IconName::ChevronRight).xsmall();
    match turn {
        Some(count) => caret
            .with_animation(
                ("caret-turn", count),
                gpui::Animation::new(ui::motion::FAST).with_easing(ui::motion::ease_out),
                move |caret, t| caret.rotate(angle(t)),
            )
            .into_any_element(),
        None => caret.rotate(angle(1.0)).into_any_element(),
    }
}

/// The last folder opened or closed by hand.
struct Turn {
    path: PathBuf,
    /// Counts the turns, so each plays its animation afresh.
    count: u64,
    at: Instant,
}

/// A problem marker, or a folder's request count.
fn row_trailing(ix: usize, row: &Row, muted: Hsla, cx: &App) -> Option<AnyElement> {
    let colors = theme::colors(cx);
    // A missing API spec has an icon of its own: the requests work without.
    let problems = row.problems.clone().filter(|_| row.kind != RowKind::Spec);
    if let Some(problems) = problems {
        Some(
            div()
                .id(("problem", ix))
                .flex_none()
                .text_color(colors.status_client_error)
                .child(Icon::new(IconName::TriangleAlert).xsmall())
                .tooltip(move |window, cx| ui::tooltip(problems.clone()).build(window, cx))
                .into_any_element(),
        )
    } else if row.kind == RowKind::Folder {
        Some(
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(muted)
                .child(row.count.to_string())
                .into_any_element(),
        )
    } else if row.to_add {
        Some(
            Icon::new(IconName::Plus)
                .xsmall()
                .flex_none()
                .text_color(muted)
                .into_any_element(),
        )
    } else if row.running {
        Some(
            div()
                .id(("running", ix))
                .debug_selector(|| "mock-running".to_owned())
                .flex_none()
                .size(px(8.0))
                .mr(px(4.0))
                .rounded_full()
                .bg(colors.status_success)
                .into_any_element(),
        )
    } else if row.kind == RowKind::Spec && row.count > 0 {
        // Not how many it holds, but how many wait to be looked at.
        Some(
            div()
                .flex_none()
                .min_w(px(18.0))
                .h(px(18.0))
                .px(px(5.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(cx.theme().primary)
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(cx.theme().primary_foreground)
                .child(row.count.to_string())
                .into_any_element(),
        )
    } else {
        None
    }
}

/// How a row shows what Git says about it: a letter for a file, a dot for
/// a folder with changes inside.
fn git_mark(
    ix: usize,
    kind: RowKind,
    state: git::FileState,
    warning: Hsla,
    colors: &Colors,
) -> AnyElement {
    use git::FileState;
    let (letter, color, word) = match state {
        FileState::New => ("N", colors.status_success, "New"),
        FileState::Modified => ("M", warning, "Changed"),
        FileState::Renamed => ("R", colors.status_redirect, "Moved"),
        FileState::Deleted => ("D", colors.status_client_error, "Deleted"),
        FileState::Conflicted => ("C", colors.status_client_error, "Conflicted"),
    };
    let mark = div().id(("git", ix)).flex_none().text_color(color);
    let mark = if kind == RowKind::Folder {
        mark.size(px(6.0)).rounded_full().bg(color)
    } else {
        mark.font_family("JetBrains Mono")
            .font_bold()
            .text_size(px(10.5))
            .child(letter)
    };
    mark.tooltip(move |window, cx| ui::tooltip(word).build(window, cx))
        .into_any_element()
}

/// The right-click menu of the mock server's row.
fn mock_menu(menu: PopupMenu, running: bool) -> PopupMenu {
    let (label, icon) = if running {
        ("Stop", "icons/square.svg")
    } else {
        ("Start", "icons/play.svg")
    };
    menu.item(
        PopupMenuItem::new(label)
            .icon(Icon::empty().path(icon))
            .action(Box::new(ToggleMockServer)),
    )
}

/// The right-click menu of a row. Its items are the sidebar's actions, so
/// they show their keys and work on the row just selected.
fn row_menu(
    menu: PopupMenu,
    focus: &FocusHandle,
    kind: RowKind,
    to_add: bool,
    in_git: bool,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let menu = menu.action_context(focus.clone());
    if to_add {
        return menu.item(
            PopupMenuItem::new("Add API spec…")
                .icon(IconName::Plus)
                .action(Box::new(ToggleFolder)),
        );
    }
    let reveal = PopupMenuItem::new("Show in file manager")
        .icon(IconName::FolderOpen)
        .action(Box::new(RevealItem));
    if matches!(kind, RowKind::Broken | RowKind::Spec) {
        return menu.item(reveal);
    }
    if kind == RowKind::Example {
        let menu = menu.item(
            PopupMenuItem::new("Open as request")
                .icon(Icon::empty().path("icons/panel-top.svg"))
                .action(Box::new(OpenExampleAsRequest)),
        );
        return changes(menu, reveal);
    }
    let menu = menu
        .item(
            PopupMenuItem::new("New request")
                .icon(IconName::Plus)
                .action(Box::new(NewRequest)),
        )
        .item(
            PopupMenuItem::new("New folder")
                .icon(Icon::empty().path("icons/folder-plus.svg"))
                .action(Box::new(NewFolder)),
        )
        .item(
            PopupMenuItem::new("Import…")
                .icon(Icon::empty().path("icons/download.svg"))
                .action(Box::new(ImportFile)),
        )
        .when(kind == RowKind::Request, |menu| {
            menu.item(
                PopupMenuItem::new("New example")
                    .icon(Icon::empty().path("icons/bookmark.svg"))
                    .action(Box::new(NewExample)),
            )
        })
        .separator();
    let menu = if kind == RowKind::Folder {
        menu.item(
            PopupMenuItem::new("Run")
                .icon(Icon::empty().path("icons/play.svg"))
                .action(Box::new(RunFolder)),
        )
        .item(
            PopupMenuItem::new("Settings")
                .icon(Icon::empty().path("icons/settings-2.svg"))
                .action(Box::new(FolderSettings)),
        )
        .item(
            PopupMenuItem::new("Export…")
                .icon(Icon::empty().path("icons/upload.svg"))
                .action(Box::new(ExportFolder)),
        )
    } else {
        let menu = menu
            .item(
                PopupMenuItem::new("Send several…")
                    .icon(Icon::empty().path("icons/play.svg"))
                    .action(Box::new(SendSeveral)),
            )
            .item(
                PopupMenuItem::new("Compare environments…")
                    .icon(Icon::empty().path("icons/diff.svg"))
                    .action(Box::new(CompareEnvironments)),
            );
        crate::copy_code::submenu(menu, window, cx).when(in_git, |menu| {
            menu.item(
                PopupMenuItem::new("Git history")
                    .icon(Icon::empty().path("icons/git-commit-horizontal.svg"))
                    .action(Box::new(GitHistory)),
            )
        })
    };
    changes(menu, reveal)
}

/// The end of a row's menu: what every item of the tree can have done.
fn changes(menu: PopupMenu, reveal: PopupMenuItem) -> PopupMenu {
    menu.item(
        PopupMenuItem::new("Rename")
            .icon(Icon::empty().path("icons/pencil.svg"))
            .action(Box::new(RenameItem)),
    )
    .item(
        PopupMenuItem::new("Duplicate")
            .icon(IconName::Copy)
            .action(Box::new(DuplicateItem)),
    )
    .item(reveal)
    .separator()
    .item(
        PopupMenuItem::new("Delete")
            .icon(Icon::empty().path("icons/trash.svg"))
            .action(Box::new(DeleteItem))
            .danger(),
    )
}

/// What follows the pointer while a row is dragged.
struct DragPreview(Dragged);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        h_flex()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap(px(6.0))
            .rounded(theme.radius)
            .bg(colors.raised)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(theme.font_size)
            .map(|d| match (self.0.kind, self.0.method) {
                (RowKind::Example, _) => d.child(ui::status_badge(self.0.status, cx)),
                (RowKind::Folder, _) => d.child(
                    Icon::new(IconName::Folder)
                        .small()
                        .text_color(theme.muted_foreground),
                ),
                (RowKind::Request | RowKind::Broken | RowKind::Spec | RowKind::Mock, method) => d
                    .child(ui::method_badge(
                        method,
                        method.map_or("—", method_label),
                        cx,
                    )),
            })
            .child(self.0.name.clone())
    }
}

/// The method as the tree shows it: short enough for a narrow column.
pub(crate) fn method_label(method: Method) -> &'static str {
    match method {
        Method::Delete => "DEL",
        Method::Options => "OPT",
        Method::Connect => "CONN",
        other => other.as_str(),
    }
}

fn count_requests(items: &[Node]) -> usize {
    items
        .iter()
        .map(|n| match n {
            Node::Folder(f) => count_requests(&f.items),
            Node::Request(_) => 1,
        })
        .sum()
}

/// The collection's problems, placed on the rows they belong to.
#[derive(Default)]
struct Problems {
    /// Problems with a request or folder in the tree, by its path.
    on: HashMap<PathBuf, Vec<String>>,
    /// Request files that couldn't be read at all, by the folder they are in.
    broken: HashMap<PathBuf, Vec<(PathBuf, Vec<String>)>>,
}

fn attribute_problems(collection: &Collection) -> Problems {
    let mut problems = Problems::default();
    let ext = collection.format.extension();
    for problem in &collection.problems {
        let path = problem.path.as_path();
        let dir = path.parent().unwrap_or(Path::new(""));
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let message = match problem.line {
            Some(line) => format!("Line {line}: {}", sentence(&problem.message)),
            None => sentence(&problem.message),
        };
        let in_tree = |p: &Path| collection.find(p).is_some();
        let target = if in_tree(path) {
            Some(path.to_path_buf())
        } else if file.as_deref() == Some(collection.format.folder_file()) && in_tree(dir) {
            Some(dir.to_path_buf())
        } else {
            script_owner(path, ext).filter(|p| in_tree(p))
        };
        if let Some(target) = target {
            problems.on.entry(target).or_default().push(message);
            continue;
        }
        let is_request_file = path.extension().is_some_and(|e| e == ext)
            && file.as_deref() != Some(collection.format.folder_file())
            && !(dir.as_os_str().is_empty()
                && file.as_deref() == Some(collection.format.collection_file()))
            && !path.starts_with("environments");
        let dir_shown = dir.as_os_str().is_empty() || in_tree(dir);
        if is_request_file && dir_shown {
            let broken = problems.broken.entry(dir.to_path_buf()).or_default();
            match broken.iter_mut().find(|(p, _)| p == path) {
                Some((_, messages)) => messages.push(message),
                None => broken.push((path.to_path_buf(), vec![message])),
            }
        }
    }
    for list in problems.broken.values_mut() {
        list.sort_by(|a, b| a.0.cmp(&b.0));
    }
    problems
}

/// The request a file beside it belongs to: a script, such as
/// `get-user.pre.js`, or its examples.
fn script_owner(path: &Path, ext: &str) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let (stem, rest) = name.split_once('.')?;
    let known = [
        "pre.js",
        "post.js",
        "test.js",
        "pre.py",
        "post.py",
        "test.py",
        "examples.toml",
    ];
    known
        .contains(&rest)
        .then(|| path.with_file_name(format!("{stem}.{ext}")))
}

/// A message from the core as a sentence: capital first letter, full stop.
/// An address it starts with stays as it is.
pub(crate) fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    let first = message.split_whitespace().next().unwrap_or_default();
    let mut out: String = if first.contains("://") {
        message.to_owned()
    } else {
        chars
            .next()
            .map_or_default(|c| c.to_uppercase().chain(chars).collect())
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

impl Focusable for Sidebar {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        if !cx.has_active_drag() {
            self.drop = None;
            self.dragging = None;
        }
        let at_end = self.drop == Some(DropTarget::End);
        let empty = self.rows.is_empty();

        let list = uniform_list(
            "sidebar-rows",
            self.rows.len(),
            cx.processor(Self::render_rows),
        )
        .track_scroll(&self.scroll)
        .size_full();

        v_flex()
            .key_context(actions::SIDEBAR)
            .on_action(cx.listener(Self::on_select_previous))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_extend_previous))
            .on_action(cx.listener(Self::on_extend_next))
            .on_action(cx.listener(Self::on_send))
            .on_action(cx.listener(Self::on_send_several))
            .on_action(cx.listener(Self::on_compare_environments))
            .on_action(cx.listener(Self::on_select_first))
            .on_action(cx.listener(Self::on_select_last))
            .on_action(cx.listener(Self::on_collapse_or_parent))
            .on_action(cx.listener(Self::on_expand_or_child))
            .on_action(cx.listener(Self::on_toggle_folder))
            .on_action(cx.listener(Self::on_rename))
            .on_action(cx.listener(Self::on_duplicate))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_reveal))
            .on_action(cx.listener(Self::on_folder_settings))
            .on_action(cx.listener(Self::on_export_folder))
            .on_action(cx.listener(Self::on_run_folder))
            .on_action(cx.listener(Self::on_git_history))
            .on_action(cx.listener(Self::on_new_example))
            .on_action(cx.listener(Self::on_open_example))
            .on_action(cx.listener(|this, _: &crate::actions::CopyAsCurl, _, cx| {
                this.copy_as(butter_core::snippet::Language::Curl, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::CopyAsHttpie, _, cx| {
                    this.copy_as(butter_core::snippet::Language::Httpie, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &crate::actions::CopyAsFetch, _, cx| {
                this.copy_as(butter_core::snippet::Language::Fetch, cx);
            }))
            .on_action(
                cx.listener(|this, _: &crate::actions::CopyAsPython, _, cx| {
                    this.copy_as(butter_core::snippet::Language::Python, cx);
                }),
            )
            .size_full()
            .bg(colors.panel)
            .child(Self::render_toolbar(cx))
            .child(
                div()
                    .id("sidebar-tree")
                    .track_focus(&self.focus)
                    .role(gpui::Role::Tree)
                    .aria_label("Requests")
                    .flex_1()
                    .min_h_0()
                    .pb_2()
                    .when(at_end, |d| d.bg(colors.selected))
                    .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Dragged>, _, cx| {
                        this.drag_moved(event, cx);
                    }))
                    .on_drop(cx.listener(|this, dragged: &Dragged, _, cx| {
                        this.dropped(dragged, cx);
                    }))
                    .when(empty, |d| {
                        d.child(
                            v_flex()
                                .items_center()
                                .pt_8()
                                .gap_3()
                                .text_color(colors.text_secondary)
                                .child("No requests"),
                        )
                    })
                    .when(!empty, |d| d.child(list)),
            )
            .children(self.render_problems(cx))
            .children(self.render_read_only(cx))
            .text_color(theme.foreground)
    }
}

#[cfg(test)]
pub(crate) mod ui_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use butter_core::collection::Format;

    fn fixture(name: &str) -> Collection {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections")
            .join(name);
        Collection::open(root).unwrap()
    }

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(sentence("the name is empty"), "The name is empty.");
        assert_eq!(sentence("Done."), "Done.");
    }

    #[test]
    fn scripts_belong_to_their_request() {
        assert_eq!(
            script_owner(Path::new("a/get-user.pre.js"), "butter"),
            Some(PathBuf::from("a/get-user.butter"))
        );
        assert_eq!(
            script_owner(Path::new("a/get-user.examples.toml"), "butter"),
            Some(PathBuf::from("a/get-user.butter"))
        );
        assert_eq!(script_owner(Path::new("a/notes.txt"), "butter"), None);
    }

    #[test]
    fn broken_files_show_in_their_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("c");
        std::fs::create_dir_all(root.join("orders")).unwrap();
        std::fs::write(root.join("collection.butter"), "name = \"C\"\n").unwrap();
        std::fs::write(
            root.join("orders/ok.butter"),
            "name = \"Ok\"\nmethod = \"GET\"\nurl = \"\"\n",
        )
        .unwrap();
        std::fs::write(root.join("orders/bad.butter"), "name = \n").unwrap();
        std::fs::write(
            root.join("orders/no-method.butter"),
            "name = \"No method\"\n",
        )
        .unwrap();
        let collection = Collection::open(&root).unwrap();
        assert_eq!(collection.format, Format::Butter);
        let problems = attribute_problems(&collection);
        let broken = &problems.broken[Path::new("orders")];
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].0, Path::new("orders/bad.butter"));
        assert!(broken[0].1[0].starts_with("Line 1: "), "{:?}", broken[0].1);
        assert!(
            problems
                .on
                .contains_key(Path::new("orders/no-method.butter"))
        );
    }

    #[test]
    fn counts_requests_at_any_depth() {
        let collection = fixture("shop-butter");
        assert_eq!(
            count_requests(&collection.items),
            collection.requests().len()
        );
    }
}
