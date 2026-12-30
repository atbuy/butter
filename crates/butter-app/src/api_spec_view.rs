//! The API spec the requests come from, in a tab: its operations, what the
//! requests and tests cover of them, what each takes and answers with, and
//! what changed since the requests were last in step with it. It is only
//! read here; the file is edited elsewhere.

mod changes;
mod compare;
mod source;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Node};
use butter_core::model::Method;
use butter_core::specification::sync::{Changes, Undo};
use butter_core::specification::{
    self, Answer, Content, CoveredOperation, Field, Missing, Outline, Specifications,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    ScrollHandle, ScrollStrategy, SharedString, SharedUri, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, UniformListScrollHandle, Window, div, px, relative,
    uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::text::TextView;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::actions::{self, SelectFirst, SelectLast, SelectNext, SelectPrevious, ToggleFolder};
use crate::api_spec;
use crate::doc_view::DocView;
use crate::docs_editor::image_source;
use crate::docs_reference::{code_up_to, code_view};
use crate::response_panel::{SentTo, status_color};
use crate::session::Session;
use crate::sidebar::{ROW_HEIGHT, method_label, sentence};
use crate::theme;
use crate::ui::{self, Inactive as _};

use changes::Review;
use compare::Comparing;
use source::{Kind, Problem, Section, Source};

/// Where these tabs sit among the collection's files: a folder no request
/// can be in. A folder's own spec is at `.butter/api-spec/<folder>`.
const TAB_DIR: &str = ".butter/api-spec";
/// The most an example takes up; a longer one scrolls.
const EXAMPLE_HEIGHT: f32 = 420.0;

/// The tab path of the API spec named for `dir`.
pub fn tab_path(dir: &Path) -> PathBuf {
    if dir.as_os_str().is_empty() {
        // Joined to nothing, it would end with a slash.
        return PathBuf::from(TAB_DIR);
    }
    Path::new(TAB_DIR).join(dir)
}

/// The folder whose API spec is at this tab path.
pub fn dir_of(path: &Path) -> Option<&Path> {
    path.strip_prefix(TAB_DIR).ok()
}

pub enum ApiSpecEvent {
    /// Show this request.
    Open(PathBuf),
    /// Files of the collection were written.
    Changed,
    /// The requests were updated from the spec: what to say, and what undoes
    /// it.
    Updated {
        said: SharedString,
        undo: Arc<Undo>,
    },
    Notice(String),
}

/// The operation to show: the one a request was sent to.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub path: PathBuf,
    pub sent: SentTo,
}

enum State {
    Reading,
    /// The collection has none yet.
    Unlinked,
    /// It can't be used: the file isn't there, or why else.
    Failed {
        missing: bool,
        why: SharedString,
    },
    Ready(Box<Spec>),
}

/// Where the spec comes from, what is in it, and how the requests differ.
type Read = (Source, State, Option<Result<Changes, String>>);

/// What was read, for one version of the file and the collection.
struct Spec {
    title: SharedString,
    specs: Arc<Specifications>,
    operations: Vec<Listed>,
    /// The requests it doesn't have: their paths, names and methods.
    others: Vec<(PathBuf, SharedString, Option<Method>)>,
}

/// An operation in the list.
struct Listed {
    /// `GET /orders/{id}`, which it is known by.
    name: String,
    title: SharedString,
    tag: SharedString,
    method: Option<Method>,
    path: SharedString,
    covered: CoveredOperation,
    /// Whether the spec the requests follow has it.
    addable: bool,
}

impl Listed {
    /// Whether a test names the documented status `code`; `None` when that
    /// isn't counted.
    fn tests(&self, code: &str) -> Option<bool> {
        if code == "default" {
            return None;
        }
        match &self.covered.missing {
            None => Some(true),
            Some(Missing::Request) => None,
            Some(Missing::Tests) => Some(false),
            Some(Missing::Statuses(left)) => Some(!left.iter().any(|c| c == code)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    NotTested,
    NoRequest,
}

impl Filter {
    fn has(self, missing: Option<&Missing>) -> bool {
        match self {
            Filter::All => true,
            Filter::NotTested => {
                matches!(missing, Some(Missing::Tests | Missing::Statuses(_)))
            }
            Filter::NoRequest => matches!(missing, Some(Missing::Request)),
        }
    }
}

/// A row of the list.
enum Row {
    Heading(SharedString),
    /// The operation at this place.
    Operation(usize),
    /// The request at this place among those the spec doesn't have.
    Other(usize),
}

/// The operation shown beside the list.
struct Shown {
    name: String,
    outline: Outline,
    /// Which response is open.
    answer: usize,
    /// Whether the example of the body, and of the response, is shown in
    /// place of its fields.
    body_example: bool,
    answer_example: bool,
    body_code: Option<Entity<DocView>>,
    answer_code: Option<Entity<DocView>>,
    /// The fields closed by hand, by where they are.
    shut: HashSet<String>,
}

pub struct ApiSpecView {
    collection: Arc<Collection>,
    session: Entity<Session>,
    dir: PathBuf,
    state: State,
    rows: Vec<Row>,
    filter: Filter,
    search: Entity<InputState>,
    query: String,
    shown: Option<Shown>,
    /// Where it comes from, once read.
    source: Option<Source>,
    section: Section,
    /// What was picked to come from instead, until it is said which.
    kind: Option<Kind>,
    address: Entity<InputState>,
    /// Whether that field still has the address used before.
    refill: bool,
    /// The environments whose spec is being fetched.
    syncing: HashSet<Option<String>>,
    problem: Option<Problem>,
    /// The environment the spec was read for.
    environment: Option<String>,
    /// To show once the spec is read.
    wanted: Option<Wanted>,
    /// The operation whose request is being added.
    adding: Option<String>,
    /// How the requests differ from the spec they follow, or why that can't
    /// be told; `None` before it is read.
    review: Option<Result<Review, String>>,
    /// The operation whose change is shown, once one was picked.
    change: Option<String>,
    /// Whether what was picked is being written.
    applying: bool,
    change_list: UniformListScrollHandle,
    change_detail: ScrollHandle,
    pub(crate) change_focus: FocusHandle,
    /// The specs of two environments beside each other.
    comparing: Comparing,
    pub(crate) compare_focus: FocusHandle,
    reading: Task<()>,
    list: UniformListScrollHandle,
    detail: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<ApiSpecEvent> for ApiSpecView {}

impl ApiSpecView {
    pub fn new(
        collection: Arc<Collection>,
        session: Entity<Session>,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search operations"));
        let address =
            cx.new(|cx| InputState::new(window, cx).placeholder("{{baseUrl}}/openapi.json"));
        let environment = session.read(cx).environment().map(str::to_owned);
        let subscriptions = [
            cx.observe(&session, |this, session, cx| {
                let environment = session.read(cx).environment();
                if environment != this.environment.as_deref() {
                    this.environment = environment.map(str::to_owned);
                    this.problem = None;
                    this.refresh(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&address, |this, _, event, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.use_address(cx),
                _ => {}
            }),
            cx.subscribe(&search, |this, input, event, cx| match event {
                InputEvent::Change => {
                    this.query = input.read(cx).value().to_string();
                    this.rebuild(cx);
                    // What Enter opens is among those found.
                    if this.shown_row().is_none() {
                        this.select_first(cx);
                    }
                }
                InputEvent::PressEnter { .. } => this.open_request(cx),
                _ => {}
            }),
            // The file may have been edited in another window.
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh(cx);
                }
            }),
        ];
        let mut this = Self {
            collection,
            session,
            dir,
            state: State::Reading,
            rows: Vec::new(),
            filter: Filter::All,
            search,
            query: String::new(),
            shown: None,
            source: None,
            section: Section::Operations,
            kind: None,
            address,
            refill: true,
            syncing: HashSet::new(),
            problem: None,
            environment,
            wanted: None,
            adding: None,
            review: None,
            change: None,
            applying: false,
            change_list: UniformListScrollHandle::new(),
            change_detail: ScrollHandle::new(),
            change_focus: cx.focus_handle().tab_stop(true),
            comparing: Comparing::default(),
            compare_focus: cx.focus_handle().tab_stop(true),
            reading: Task::ready(()),
            list: UniformListScrollHandle::new(),
            detail: ScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// The folder it is for, empty for the collection.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Its folder was renamed or moved; the collection is read again next.
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = dir;
    }

    pub fn name(&self) -> String {
        match self.collection.find(&self.dir) {
            Some(Node::Folder(folder)) => format!("API spec · {}", folder.name),
            _ => "API spec".to_owned(),
        }
    }

    pub fn set_collection(&mut self, collection: Arc<Collection>, cx: &mut Context<Self>) {
        self.collection = collection;
        self.refresh(cx);
    }

    /// Shows the operation wanted, once the spec is read.
    pub fn show(&mut self, wanted: Wanted, window: &mut Window, cx: &mut Context<Self>) {
        self.section = Section::Operations;
        // It is found even when the list was narrowed to others.
        self.filter = Filter::All;
        self.query.clear();
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.rebuild(cx);
        self.wanted = Some(wanted);
        self.show_wanted(cx);
    }

    // ----- Reading -----

    /// Reads the spec when its file changed, and what is covered of it.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let collection = Arc::clone(&self.collection);
        let dir = self.dir.clone();
        let environment = self.environment.clone();
        self.reading = cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    let environment = environment.as_deref();
                    let source = Source::read(&collection, &dir, environment)?;
                    let state = read(&collection, &dir, environment)?;
                    Some((source, state, changes::read(&collection, &dir)))
                })
                .await;
            this.update(cx, |this, cx| this.take(read, cx)).ok();
        });
    }

    fn take(&mut self, read: Option<Read>, cx: &mut Context<Self>) {
        let Some((source, read, changes)) = read else {
            // A folder's tab closes with its link; the collection's is where
            // another is added.
            if self.dir.as_os_str().is_empty() {
                self.unlinked(cx);
            }
            return;
        };
        self.state = read;
        self.take_changes(changes);
        let used = |source: &Source| source.address().map(|a| a.text.clone());
        self.refill |= self.source.as_ref().map(used) != Some(used(&source));
        self.source = Some(source);
        self.compare_again(cx);
        self.adding = None;
        // The sidebar says whether the file is there.
        self.session.update(cx, Session::look_for_specs);
        self.rebuild(cx);
        self.show_wanted(cx);
        // What is shown may say something else now.
        match self.shown.as_ref().map(|shown| shown.name.clone()) {
            Some(name) if self.place_of(&name).is_some() => self.select(&name, cx),
            _ => self.select_first(cx),
        }
        cx.notify();
    }

    fn unlinked(&mut self, cx: &mut Context<Self>) {
        self.refill |= self.source.is_some();
        self.state = State::Unlinked;
        self.source = None;
        self.take_changes(None);
        self.section = Section::Operations;
        self.problem = None;
        self.adding = None;
        self.shown = None;
        self.session.update(cx, Session::look_for_specs);
        self.rebuild(cx);
    }

    fn spec(&self) -> Option<&Spec> {
        match &self.state {
            State::Ready(spec) => Some(spec),
            _ => None,
        }
    }

    fn place_of(&self, name: &str) -> Option<usize> {
        let operations = &self.spec()?.operations;
        operations.iter().position(|o| o.name == name)
    }

    fn shown_operation(&self) -> Option<&Listed> {
        let ix = self.place_of(&self.shown.as_ref()?.name)?;
        self.spec()?.operations.get(ix)
    }

    /// The list, filtered and searched, with a heading for each tag.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let fits = |text: String| {
            let text = text.to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        };
        let mut rows = Vec::new();
        if let State::Ready(spec) = &self.state {
            let mut tag = None;
            for (ix, operation) in spec.operations.iter().enumerate() {
                if !self.filter.has(operation.covered.missing.as_ref())
                    || !fits(format!("{} {}", operation.name, operation.title))
                {
                    continue;
                }
                if tag != Some(&operation.tag) {
                    tag = Some(&operation.tag);
                    let heading = if operation.tag.is_empty() {
                        "No tag".into()
                    } else {
                        operation.tag.clone()
                    };
                    rows.push(Row::Heading(heading));
                }
                rows.push(Row::Operation(ix));
            }
            if self.filter == Filter::All {
                let mut others = spec
                    .others
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, name, _))| fits(name.to_string()))
                    .map(|(ix, _)| Row::Other(ix))
                    .peekable();
                if others.peek().is_some() {
                    rows.push(Row::Heading("Not in the spec".into()));
                    rows.extend(others);
                }
            }
        }
        self.rows = rows;
        cx.notify();
    }

    // ----- Which operation is shown -----

    /// The places of the operations listed.
    fn listed(&self) -> impl DoubleEndedIterator<Item = (usize, &Listed)> {
        self.rows
            .iter()
            .enumerate()
            .filter_map(|(row, kind)| match kind {
                Row::Operation(ix) => Some((row, self.spec()?.operations.get(*ix)?)),
                _ => None,
            })
    }

    fn shown_row(&self) -> Option<usize> {
        let name = &self.shown.as_ref()?.name;
        self.listed()
            .find(|(_, o)| o.name == *name)
            .map(|(row, _)| row)
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let name = self
            .listed()
            .find(|(r, _)| *r == row)
            .map(|(_, o)| o.name.clone());
        if let Some(name) = name {
            self.select(&name, cx);
            // Its heading comes into view with the first of a tag.
            let top = match row.checked_sub(1).map(|above| &self.rows[above]) {
                Some(Row::Heading(_)) => row - 1,
                _ => row,
            };
            self.list.scroll_to_item(top, ScrollStrategy::Nearest);
        }
    }

    fn select_first(&mut self, cx: &mut Context<Self>) {
        self.shown = None;
        let first = self.listed().next().map(|(row, _)| row);
        if let Some(row) = first {
            self.select_row(row, cx);
        }
    }

    /// Shows the operation `name`. What is open of it stays so when it still
    /// says the same.
    fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        let outline = self.spec().and_then(|spec| {
            let specification = spec.specs.at(&self.dir)?.ok()?;
            Some(specification.outline(&specification.operation(name)?))
        });
        let Some(outline) = outline else {
            self.shown = None;
            return;
        };
        if let Some(shown) = &self.shown
            && shown.name == name
            && shown.outline == outline
        {
            return;
        }
        let body_code = outline
            .body
            .as_ref()
            .and_then(|body| example("Example body", body, cx));
        self.shown = Some(Shown {
            name: name.to_owned(),
            outline,
            answer: 0,
            body_example: false,
            answer_example: false,
            body_code,
            answer_code: None,
            shut: HashSet::new(),
        });
        self.show_answer(0, cx);
        self.detail.set_offset(gpui::Point::default());
        cx.notify();
    }

    fn show_answer(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        shown.answer = ix;
        shown.answer_code = shown
            .outline
            .responses
            .get(ix)
            .and_then(|answer| answer.content.as_ref())
            .and_then(|content| example("Example response", content, cx));
        cx.notify();
    }

    fn show_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(spec) = self.spec() else {
            return;
        };
        let Some(wanted) = &self.wanted else {
            return;
        };
        let sent = spec
            .specs
            .at(&self.dir)
            .and_then(Result::ok)
            .and_then(|s| s.operation_for(&wanted.sent.method, &wanted.sent.url))
            .map(|operation| operation.name());
        let name = sent.or_else(|| {
            let covering = |o: &&Listed| o.covered.requests.contains(&wanted.path);
            spec.operations
                .iter()
                .find(covering)
                .map(|o| o.name.clone())
        });
        self.wanted = None;
        let Some(name) = name else {
            return;
        };
        self.select(&name, cx);
        if let Some(row) = self.shown_row() {
            self.list.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.rebuild(cx);
        if self.shown_row().is_none() {
            self.select_first(cx);
        }
    }

    // ----- Keyboard -----

    fn on_select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.shown_row();
        let previous = self
            .listed()
            .map(|(row, _)| row)
            .rfind(|row| current.is_some_and(|c| *row < c));
        if let Some(row) = previous.or(current) {
            self.select_row(row, cx);
        }
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.shown_row();
        let next = self
            .listed()
            .map(|(row, _)| row)
            .find(|row| current.is_none_or(|c| *row > c));
        if let Some(row) = next.or(current) {
            self.select_row(row, cx);
        }
    }

    fn on_select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        let first = self.listed().next().map(|(row, _)| row);
        if let Some(row) = first {
            self.select_row(row, cx);
        }
    }

    fn on_select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.listed().next_back().map(|(row, _)| row);
        if let Some(row) = last {
            self.select_row(row, cx);
        }
    }

    fn on_open(&mut self, _: &ToggleFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.open_request(cx);
    }

    /// Opens the request of the operation shown, the first when it has
    /// several.
    fn open_request(&mut self, cx: &mut Context<Self>) {
        let request = self
            .shown_operation()
            .and_then(|o| o.covered.requests.first().cloned());
        if let Some(path) = request {
            cx.emit(ApiSpecEvent::Open(path));
        }
    }

    // ----- Changes -----

    /// Runs a change to the collection's files off the UI thread, then has
    /// them read again.
    fn change<T: Send + 'static>(
        &mut self,
        change: impl FnOnce(&Collection, &Path) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let collection = Arc::clone(&self.collection);
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { change(&collection, &dir) })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        done(this, value, cx);
                        cx.emit(ApiSpecEvent::Changed);
                    }
                    Err(why) => {
                        this.adding = None;
                        this.applying = false;
                        // It may be about something that changed since.
                        this.refresh(cx);
                        cx.emit(ApiSpecEvent::Notice(sentence(&why)));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Adds the request of the operation shown, as the spec has it.
    fn add_request(&mut self, cx: &mut Context<Self>) {
        let Some(operation) = self.shown_operation() else {
            return;
        };
        if self.adding.is_some() || !operation.covered.requests.is_empty() {
            return;
        }
        let (name, title) = (operation.name.clone(), operation.title.clone());
        self.adding = Some(name.clone());
        self.change(
            move |collection, dir| {
                let specs = api_spec::of(collection, None);
                let specification = specs
                    .at(dir)
                    .unwrap_or(Err("the API spec is gone"))
                    .map_err(str::to_owned)?;
                Changes::of(collection, dir, specification)?.add(collection, &name)
            },
            move |_, _, cx| {
                let toast = crate::toast::Toast::success(format!("Added “{title}”"));
                crate::toast::show(toast, cx);
            },
            cx,
        );
        cx.notify();
    }

    fn file(&self, cx: &App) -> Option<PathBuf> {
        let places = self.session.read(cx).specs()?;
        let place = places.iter().find(|place| place.dir == self.dir)?;
        Some(place.file.clone())
    }

    /// The file as people know it: from the collection's folder, unless it
    /// is somewhere else entirely.
    fn shown_file(&self, cx: &App) -> Option<String> {
        let file = self.file(cx)?;
        let near = specification::relative(&self.collection.root, &file)
            .filter(|path| !path.starts_with("../../../"));
        Some(near.unwrap_or_else(|| crate::paths::display_path(&file)))
    }

    fn set_checks_responses(&mut self, check: bool, cx: &mut Context<Self>) {
        let saved = self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_checks_responses(check), cx)
        });
        if let Err(message) = saved {
            cx.emit(ApiSpecEvent::Notice(message));
        }
    }
}

/// Reads the spec named for `dir` and what the collection covers of it;
/// `None` when none is named.
fn read(collection: &Collection, dir: &Path, environment: Option<&str>) -> Option<State> {
    let specs = api_spec::of(collection, environment);
    let specification = match specs.at(dir)? {
        Ok(specification) => specification,
        Err(why) => {
            let file = specification::files(collection)
                .into_iter()
                .find(|(d, _)| d == dir)
                .map(|(_, file)| file);
            return Some(State::Failed {
                // An address isn't a file that went missing.
                missing: !why.contains("://") && file.is_some_and(|file| !file.exists()),
                why: sentence(why).into(),
            });
        }
    };
    // The requests follow one spec: another environment's has operations
    // that can't be added from it.
    let followed = api_spec::of(collection, None);
    let followed = followed.at(dir).and_then(Result::ok);
    let covered = specs.covered(collection, dir);
    let mut by_name: HashMap<String, CoveredOperation> = specification
        .operations()
        .iter()
        .map(specification::Operation::name)
        .zip(covered.operations)
        .collect();
    let operations = specification
        .by_tag()
        .into_iter()
        .flat_map(|(tag, operations)| {
            let tag = SharedString::from(tag);
            operations.into_iter().map(move |o| (tag.clone(), o))
        })
        .filter_map(|(tag, operation)| {
            let name = operation.name();
            Some(Listed {
                title: operation.title().into(),
                tag,
                method: operation.method.parse().ok(),
                path: operation.path.to_owned().into(),
                covered: by_name.remove(&name)?,
                addable: followed.is_some_and(|s| s.operation(&name).is_some()),
                name,
            })
        })
        .collect();
    let others = covered
        .others
        .into_iter()
        .filter_map(|path| match collection.find(&path)? {
            Node::Request(entry) => Some((
                path,
                entry.request.name.clone().into(),
                entry.request.method,
            )),
            Node::Folder(_) => None,
        })
        .collect();
    let title = specification.title().unwrap_or(&collection.name);
    let title = match specification.version() {
        Some(version) => format!("{title} {version}"),
        None => title.to_owned(),
    };
    Some(State::Ready(Box::new(Spec {
        title: title.into(),
        specs: Arc::clone(&specs),
        operations,
        others,
    })))
}

/// A read-only view of the example of a body, when there is one.
fn example(name: &'static str, content: &Content, cx: &mut App) -> Option<Entity<DocView>> {
    (!content.example.trim().is_empty())
        .then(|| code_view(name, &content.example, Some(&content.media), cx))
}

// ----- Drawing -----

/// What is said beside an operation of what covers it.
fn gap(missing: &Missing) -> String {
    match missing {
        Missing::Request => "No request".to_owned(),
        Missing::Tests => "No tests".to_owned(),
        Missing::Statuses(left) if left.len() > 2 => format!("{} not tested", left.len()),
        Missing::Statuses(left) => format!("{} not tested", left.join(", ")),
    }
}

/// `OK` ticked, as the list and the responses show what is tested.
fn tested_mark(cx: &App) -> Icon {
    Icon::new(IconName::Check)
        .xsmall()
        .flex_none()
        .text_color(theme::colors(cx).status_success)
}

fn caption(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    let text = text.into();
    div().child(
        div()
            .id(text.clone())
            .role(Role::Heading)
            .aria_level(2)
            .aria_label(text.clone())
            .text_size(px(12.0))
            .font_semibold()
            .text_color(theme::colors(cx).text_secondary)
            .child(text),
    )
}

fn boxed(id: impl Into<SharedString>, label: impl Into<SharedString>, cx: &App) -> AnyBox {
    v_flex()
        .id(id.into())
        .role(Role::List)
        .aria_label(label.into())
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .overflow_hidden()
}

type AnyBox = gpui::Stateful<gpui::Div>;

fn heading_row(ix: usize, label: SharedString, cx: &App) -> AnyElement {
    h_flex()
        .id(("spec-tag", ix))
        .role(Role::Heading)
        .aria_label(label.clone())
        .h(px(ROW_HEIGHT))
        .px(px(8.0))
        .items_end()
        .pb_1()
        .text_size(px(11.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::colors(cx).text_secondary)
        .child(div().truncate().child(label))
        .into_any_element()
}

impl ApiSpecView {
    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let keyboard = theme::in_use(&self.focus, window);
        range
            .filter_map(|ix| {
                let spec = self.spec()?;
                Some(match self.rows.get(ix)? {
                    Row::Heading(label) => heading_row(ix, label.clone(), cx),
                    Row::Operation(at) => {
                        self.render_operation(ix, spec.operations.get(*at)?, keyboard, cx)
                    }
                    Row::Other(at) => {
                        let (path, name, method) = spec.others.get(*at)?;
                        let path = path.clone();
                        Self::row(ix, name.clone(), *method, false, keyboard, cx)
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(ApiSpecEvent::Open(path.clone()));
                            }))
                            .into_any_element()
                    }
                })
            })
            .map(|row| {
                h_flex()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px(px(6.0))
                    .child(row)
                    .into_any_element()
            })
            .collect()
    }

    fn render_operation(
        &self,
        ix: usize,
        operation: &Listed,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme::colors(cx);
        let selected = self
            .shown
            .as_ref()
            .is_some_and(|s| s.name == operation.name);
        let missing = operation.covered.missing.as_ref();
        let (note, color) = match missing {
            Some(Missing::Request) => (gap(&Missing::Request), colors.accent_text),
            Some(missing) => (gap(missing), colors.text_secondary),
            None => (String::new(), colors.text_secondary),
        };
        let said = match missing {
            Some(missing) => gap(missing),
            None => "Tested".to_owned(),
        };
        let trailing = if missing.is_none() {
            tested_mark(cx).into_any_element()
        } else {
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(color)
                .child(note)
                .into_any_element()
        };
        let tip: SharedString = operation.name.clone().into();
        Self::row(
            ix,
            operation.title.clone(),
            operation.method,
            selected,
            keyboard,
            cx,
        )
        .aria_description(format!("{}, {said}", operation.name))
        .child(trailing)
        .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            window.focus(&this.focus, cx);
            this.select_row(ix, cx);
            if event.click_count() > 1 {
                this.open_request(cx);
            }
        }))
        .into_any_element()
    }

    /// A row of the list with a method and a name; what follows them is
    /// added to it.
    fn row(
        ix: usize,
        name: SharedString,
        method: Option<Method>,
        selected: bool,
        keyboard: bool,
        cx: &Context<Self>,
    ) -> AnyBox {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        h_flex()
            .id(("spec-row", ix))
            .debug_selector(move || format!("spec-row-{ix}"))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(name.clone())
            .aria_selected(selected)
            // Highlights next to each other stay apart.
            .h(px(ROW_HEIGHT - 2.0))
            .w_full()
            .px(px(8.0))
            .gap(px(6.0))
            .rounded(theme.radius)
            .text_color(if selected {
                theme.foreground
            } else {
                colors.text_secondary
            })
            .when(selected, |d| d.bg(theme::selected_row(true, keyboard, cx)))
            .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
            .child(
                ui::method_badge(method, method.map_or("—", method_label), cx)
                    .w(px(ui::BADGE_COLUMN_WIDTH)),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
    }

    fn render_bar(&self, title: SharedString, cx: &mut Context<Self>) -> impl IntoElement {
        let checks = self.session.read(cx).local().checks_responses();
        h_flex()
            .flex_none()
            .h(px(ui::HEADER_HEIGHT))
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.4))
                    .truncate()
                    .font_semibold()
                    .child(title),
            )
            .children(self.render_whence(cx))
            .child(
                div()
                    .debug_selector(|| "check-responses".to_owned())
                    .flex_none()
                    .child(
                        ui::switch("check-responses")
                            .small()
                            .checked(checks)
                            .label("Check responses")
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.set_checks_responses(*on, cx);
                            })),
                    ),
            )
            .child(self.render_bar_button(cx))
    }

    fn render_operations(
        &self,
        spec: &Spec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let detail = self
            .shown
            .as_ref()
            .zip(self.shown_operation())
            .map(|(shown, operation)| {
                self.render_detail(operation, shown, window, cx)
                    .into_any_element()
            });
        h_resizable("spec-list-and-detail")
            .child(
                resizable_panel()
                    .size(px(372.0))
                    .size_range(px(300.0)..px(f32::MAX))
                    .child(self.render_list(spec, cx)),
            )
            .child(
                resizable_panel()
                    .size_range(px(360.0)..px(f32::MAX))
                    .children(detail),
            )
            .into_any_element()
    }

    fn render_list(&self, spec: &Spec, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |filter: Filter| {
            let missing = spec.operations.iter().map(|o| o.covered.missing.as_ref());
            missing.filter(|m| filter.has(*m)).count()
        };
        let this = cx.entity().downgrade();
        let filters = ui::segments("spec-filter", "Which operations", self.filter)
            .choice(Filter::All, "All")
            .count(count(Filter::All))
            .choice(Filter::NotTested, "Not tested")
            .count(count(Filter::NotTested))
            .choice(Filter::NoRequest, "No request")
            .count(count(Filter::NoRequest))
            .on_pick(move |filter, _, cx| {
                this.update(cx, |this, cx| this.set_filter(filter, cx)).ok();
            });
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .flex_none()
                    .p(px(10.0))
                    .pb_1()
                    .gap_2()
                    .child(
                        ui::input(&self.search)
                            .cleanable(true)
                            .prefix(Icon::empty().path("icons/search.svg").small()),
                    )
                    .child(h_flex().child(filters)),
            )
            .child(
                div()
                    .id("spec-operations")
                    .key_context(actions::API_SPEC)
                    .on_action(cx.listener(Self::on_select_previous))
                    .on_action(cx.listener(Self::on_select_next))
                    .on_action(cx.listener(Self::on_select_first))
                    .on_action(cx.listener(Self::on_select_last))
                    .on_action(cx.listener(Self::on_open))
                    .track_focus(&self.focus)
                    .role(Role::List)
                    .aria_label("Operations")
                    .flex_1()
                    .min_h_0()
                    .pb_2()
                    .when(self.rows.is_empty(), |d| {
                        d.child(
                            div()
                                .px(px(14.0))
                                .py_2()
                                .text_color(theme::colors(cx).text_secondary)
                                .child("No operations found"),
                        )
                    })
                    .child(
                        uniform_list(
                            "spec-rows",
                            self.rows.len(),
                            cx.processor(Self::render_rows),
                        )
                        .track_scroll(&self.list)
                        .size_full(),
                    ),
            )
    }

    /// The button for the operation's requests: opens the one, offers which
    /// of several, or adds the one that is missing.
    fn render_request_button(&self, operation: &Listed, cx: &mut Context<Self>) -> AnyElement {
        let requests = &operation.covered.requests;
        if requests.is_empty() && !operation.addable {
            return div().into_any_element();
        }
        if requests.is_empty() {
            return ui::button("add-request")
                .debug_selector(|| "add-request".to_owned())
                .primary()
                .icon(IconName::Plus)
                .label("Add request")
                .inactive(self.adding.is_some())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.add_request(cx)))
                .into_any_element();
        }
        let open = ui::button("open-request")
            .debug_selector(|| "open-request".to_owned())
            .outline();
        if requests.len() == 1 {
            return open
                .label("Open request")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_request(cx)))
                .into_any_element();
        }
        let choices: Vec<(PathBuf, SharedString)> = requests
            .iter()
            .filter_map(|path| match self.collection.find(path)? {
                Node::Request(entry) => Some((path.clone(), entry.request.name.clone().into())),
                Node::Folder(_) => None,
            })
            .collect();
        let this = cx.entity().downgrade();
        open.label(format!("Open one of {}", choices.len()))
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for (path, name) in &choices {
                    let (this, path) = (this.clone(), path.clone());
                    menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                        move |_: &ClickEvent, _, cx| {
                            this.update(cx, |_, cx| cx.emit(ApiSpecEvent::Open(path.clone())))
                                .ok();
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }

    /// The operation's name, its request, path and description.
    fn render_heading(
        &self,
        operation: &Listed,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let warning = cx.theme().warning;
        let root = self.collection.root.clone();
        let description = Some(&shown.outline.description).filter(|d| !d.is_empty());
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .id("spec-operation")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(operation.title.clone())
                            .flex_1()
                            .min_w_0()
                            .text_size(px(18.0))
                            .font_semibold()
                            .child(operation.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .child(self.render_request_button(operation, cx)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::method_badge(
                        operation.method,
                        operation.method.map_or("—", method_label),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(operation.path.clone()),
                    )
                    .when(shown.outline.deprecated, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(warning)
                                .child("Deprecated"),
                        )
                    }),
            )
            .children(description.map(|text| {
                div().max_w(px(720.0)).child(
                    TextView::markdown(
                        SharedString::from(format!("about {}", shown.name)),
                        text.clone(),
                    )
                    // Only files of the collection, never the web.
                    .image_source(move |uri: &SharedUri| image_source(&root, uri))
                    .selectable(true),
                )
            }))
    }

    fn render_detail(
        &self,
        operation: &Listed,
        shown: &Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let parameters: Vec<AnyElement> = shown
            .outline
            .parameters
            .iter()
            .enumerate()
            .map(|(ix, (place, field))| {
                let name = field.name.clone().into_any_element();
                let mut kind = field.kind.clone();
                if !kind.is_empty() {
                    kind.push(' ');
                }
                let kind = format!("{kind}in {place}");
                field_row(ix, &name_of(field), name, kind, field, cx)
            })
            .collect();
        v_flex()
            .id("spec-detail")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.detail)
            .p_4()
            .gap_5()
            .child(self.render_heading(operation, shown, cx))
            .when(!parameters.is_empty(), |d| {
                d.child(
                    v_flex()
                        .gap_2()
                        .child(caption("Parameters", cx))
                        .child(boxed("spec-parameters", "Parameters", cx).children(parameters)),
                )
            })
            .children(shown.outline.body.as_ref().map(|body| {
                let toggle = shown
                    .body_code
                    .as_ref()
                    .map(|_| Self::render_toggle(true, shown.body_example, cx).into_any_element());
                let code = shown.body_code.as_ref().filter(|_| shown.body_example);
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .min_h(px(32.0))
                            .justify_between()
                            .child(caption(format!("Body, {}", body.media), cx))
                            .children(toggle),
                    )
                    .child(Self::render_content("body", body, code, shown, window, cx))
            }))
            .when(!shown.outline.responses.is_empty(), |d| {
                d.child(Self::render_answers(operation, shown, window, cx))
            })
            .when(shown.outline.responses.is_empty(), |d| {
                d.child(
                    div()
                        .text_color(secondary)
                        .child("No responses are documented"),
                )
            })
    }

    /// Fields or an example, of the body or of the response.
    fn render_toggle(of_body: bool, example: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let (id, label) = if of_body {
            ("spec-body", "How the body is shown")
        } else {
            ("spec-answer", "How the response is shown")
        };
        ui::segments(id, label, example)
            .choice(false, "Fields")
            .choice(true, "Example")
            .on_pick(move |example, _, cx| {
                this.update(cx, |this, cx| {
                    if let Some(shown) = &mut this.shown {
                        if of_body {
                            shown.body_example = example;
                        } else {
                            shown.answer_example = example;
                        }
                        cx.notify();
                    }
                })
                .ok();
            })
    }

    fn render_answers(
        operation: &Listed,
        shown: &Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let toggle = shown
            .answer_code
            .as_ref()
            .map(|_| Self::render_toggle(false, shown.answer_example, cx).into_any_element());
        let codes: Vec<AnyElement> = shown
            .outline
            .responses
            .iter()
            .enumerate()
            .map(|(ix, answer)| Self::render_code(ix, answer, operation, shown, cx))
            .collect();
        let answer = shown.outline.responses.get(shown.answer);
        let headers: Vec<AnyElement> = answer
            .iter()
            .flat_map(|answer| &answer.headers)
            .enumerate()
            .map(|(ix, field)| {
                let name = field.name.clone().into_any_element();
                field_row(ix, &name_of(field), name, field.kind.clone(), field, cx)
            })
            .collect();
        let code = shown.answer_code.as_ref().filter(|_| shown.answer_example);
        let content = answer.and_then(|answer| answer.content.as_ref());
        let secondary = theme::colors(cx).text_secondary;
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .min_h(px(32.0))
                    .justify_between()
                    .child(caption("Responses", cx))
                    .children(toggle),
            )
            .child(h_flex().flex_wrap().gap_1p5().children(codes))
            .when(!headers.is_empty(), |d| {
                d.child(div().pt_2().child(caption("Headers", cx)))
                    .child(boxed("spec-headers", "Headers", cx).children(headers))
            })
            .map(|d| match content {
                Some(content) => d
                    .child(
                        div()
                            .pt_2()
                            .child(caption(format!("Body, {}", content.media), cx)),
                    )
                    .child(Self::render_content(
                        "answer", content, code, shown, window, cx,
                    )),
                None => d.child(div().pt_1().text_color(secondary).child("No body")),
            })
    }

    /// The button of one documented response.
    fn render_code(
        ix: usize,
        answer: &Answer,
        operation: &Listed,
        shown: &Shown,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let selected = shown.answer == ix;
        let status = answer.code.to_ascii_uppercase().replace("XX", "00");
        let color = status
            .parse()
            .map_or(colors.text_secondary, |status| status_color(status, cx));
        let tested = operation.tests(&answer.code);
        let said = match tested {
            Some(true) => ", tested",
            Some(false) => ", not tested",
            None => "",
        };
        h_flex()
            .id(("spec-code", ix))
            .debug_selector(move || format!("spec-code-{ix}"))
            .role(Role::RadioButton)
            .aria_label(format!("{} {}{said}", answer.code, answer.description))
            .aria_toggled(if selected {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .tab_index(0)
            .max_w_full()
            .h(px(30.0))
            .px(px(10.0))
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(if selected {
                colors.accent_text
            } else {
                theme.border
            })
            .focus_visible(|d| d.border_color(theme.ring))
            .cursor_pointer()
            .when(selected, |d| d.bg(colors.selected))
            .when(!selected, |d| d.hover(|d| d.bg(colors.raised)))
            .child(
                div()
                    .flex_none()
                    .font_family("JetBrains Mono")
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(12.0))
                    .text_color(color)
                    .child(answer.code.clone()),
            )
            .when(!answer.description.is_empty(), |d| {
                d.child(
                    div()
                        .min_w_0()
                        .max_w(px(280.0))
                        .truncate()
                        .child(answer.description.clone()),
                )
            })
            .children(match tested {
                Some(true) => Some(tested_mark(cx).into_any_element()),
                Some(false) => Some(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(colors.text_secondary)
                        .child("not tested")
                        .into_any_element(),
                ),
                None => None,
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.show_answer(ix, cx);
            }))
            .into_any_element()
    }

    /// A body's fields, or its example.
    fn render_content(
        place: &'static str,
        content: &Content,
        code: Option<&Entity<DocView>>,
        shown: &Shown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(code) = code {
            return div()
                .debug_selector(move || format!("spec-{place}-example"))
                .rounded(cx.theme().radius)
                .bg(theme::colors(cx).field)
                .child(code_up_to(EXAMPLE_HEIGHT, code, window, cx))
                .into_any_element();
        }
        let whole = &content.whole;
        let mut rows = Vec::new();
        if whole.fields.is_empty() {
            let kind = if whole.kind.is_empty() {
                "Any".to_owned()
            } else {
                whole.kind.clone()
            };
            let name = div()
                .text_color(theme::colors(cx).text_secondary)
                .child(kind.clone())
                .into_any_element();
            rows.push(field_row(0, &kind, name, String::new(), whole, cx));
        } else {
            let base = match place {
                "answer" => format!("{place}{}", shown.answer),
                _ => place.to_owned(),
            };
            // What is around the fields, when that isn't one object.
            if whole.kind.starts_with("array") || !whole.description.is_empty() {
                let name = div()
                    .text_color(theme::colors(cx).text_secondary)
                    .child(whole.kind.clone())
                    .into_any_element();
                rows.push(field_row(0, &whole.kind, name, String::new(), whole, cx));
            }
            let nested = whole.fields.iter().any(|field| !field.fields.is_empty());
            Self::render_fields(&whole.fields, nested, 0, &base, shown, &mut rows, cx);
        }
        boxed(format!("spec-{place}"), "Fields", cx)
            .children(rows)
            .into_any_element()
    }

    /// A row for each field, with those inside it below unless it is shut.
    fn render_fields(
        fields: &[Field],
        // Whether any field has others inside, so that all names leave room
        // for a caret.
        nested: bool,
        depth: usize,
        base: &str,
        shown: &Shown,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for field in fields {
            let key = format!("{base}.{}", field.name);
            let open = !shown.shut.contains(&key);
            #[allow(clippy::cast_precision_loss, reason = "depths are small")]
            let indent = px(depth as f32 * 18.0);
            let caret = (!field.fields.is_empty()).then(|| {
                let key = key.clone();
                let icon = if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                };
                h_flex()
                    .id(SharedString::from(format!("shut {key}")))
                    .debug_selector({
                        let key = key.clone();
                        move || format!("shut-{key}")
                    })
                    .role(Role::Button)
                    .aria_label(format!("Fields of {}", field.name))
                    .aria_expanded(open)
                    .tab_index(0)
                    .flex_none()
                    .size(px(18.0))
                    .justify_center()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|d| d.border_color(cx.theme().ring))
                    .cursor_pointer()
                    .text_color(theme::colors(cx).text_secondary)
                    .hover(|d| d.text_color(cx.theme().foreground))
                    .child(Icon::new(icon).xsmall())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(shown) = &mut this.shown {
                            if !shown.shut.remove(&key) {
                                shown.shut.insert(key.clone());
                            }
                            cx.notify();
                        }
                    }))
            });
            let name = h_flex()
                .pl(indent)
                .gap_1()
                .when(nested && caret.is_none(), |d| {
                    d.child(div().flex_none().w(px(18.0)))
                })
                .children(caret)
                .child(div().min_w_0().child(name_of(field)))
                .into_any_element();
            let row = field_row(
                rows.len(),
                &name_of(field),
                name,
                field.kind.clone(),
                field,
                cx,
            );
            rows.push(row);
            if open {
                Self::render_fields(&field.fields, nested, depth + 1, &key, shown, rows, cx);
            }
        }
    }

    fn render_failed(
        &self,
        missing: bool,
        why: &SharedString,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let secondary = theme::colors(cx).text_secondary;
        let file = self.file(cx);
        let name = file.as_ref().and_then(|file| file.file_name()).map_or_else(
            || "The file".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let (title, detail) = if missing {
            let path = file.as_deref().map(crate::paths::display_path);
            (format!("{name} isn’t there"), path.unwrap_or_default())
        } else {
            ("The API spec can’t be read".to_owned(), why.to_string())
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                Icon::empty()
                    .path("icons/unlink.svg")
                    .large()
                    .text_color(secondary),
            )
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .max_w(px(560.0))
                    .text_center()
                    .child(div().text_size(px(15.0)).font_semibold().child(title))
                    .child(
                        div()
                            .text_color(secondary)
                            .when(missing, |d| {
                                d.font_family("JetBrains Mono").text_size(px(12.0))
                            })
                            .child(detail),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        ui::button("choose-spec")
                            .primary()
                            .label("Choose file…")
                            .on_click(
                                cx.listener(|_, _: &ClickEvent, _, cx| Self::choose_file(cx)),
                            ),
                    )
                    .child(
                        ui::button("remove-spec")
                            .debug_selector(|| "remove-spec".to_owned())
                            .outline()
                            .label("Remove link")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.remove_link(cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// A field's name as it is shown.
fn name_of(field: &Field) -> SharedString {
    match field.name.as_str() {
        "*" => "any name".into(),
        name => name.to_owned().into(),
    }
}

/// A row of a table: `name`, what kind of value it is, and what is said
/// about it.
fn field_row(
    ix: usize,
    said: &str,
    name: AnyElement,
    mut kind: String,
    field: &Field,
    cx: &App,
) -> AnyElement {
    if field.required == Some(false) {
        if !kind.is_empty() {
            kind.push_str(", ");
        }
        kind.push_str("optional");
    }
    let mut spoken = vec![said.to_owned(), kind.clone(), field.description.clone()];
    spoken.retain(|part| !part.is_empty());
    h_flex()
        .id(("spec-field", ix))
        .role(Role::ListItem)
        .aria_label(spoken.join(", "))
        .items_start()
        .min_h(px(32.0))
        .px_3()
        .py(px(6.0))
        .gap_3()
        .when(ix > 0, |d| d.border_t_1().border_color(cx.theme().border))
        .child(
            div()
                .w(relative(0.28))
                .flex_none()
                .font_family("JetBrains Mono")
                .text_size(px(12.5))
                .child(name),
        )
        .child(
            div()
                .w(relative(0.33))
                .flex_none()
                .text_color(theme::colors(cx).text_secondary)
                .child(kind),
        )
        .child(div().flex_1().min_w_0().child(field.description.clone()))
        .into_any_element()
}

impl Focusable for ApiSpecView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ApiSpecView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refill {
            self.refill = false;
            self.fill_address(window, cx);
        }
        let root = v_flex().size_full();
        let from_address = self.source.as_ref().and_then(Source::address).is_some();
        let (title, content) = match &self.state {
            // It takes a moment at most.
            State::Reading => return root.track_focus(&self.focus),
            State::Unlinked => {
                return root.track_focus(&self.focus).child(self.render_add(cx));
            }
            // Without its file there is nothing else to see here.
            State::Failed { missing, why } if !from_address => {
                return root
                    .track_focus(&self.focus)
                    .child(self.render_failed(*missing, why, cx));
            }
            State::Failed { why, .. } => {
                let content = match self.section {
                    Section::Source => self.render_source(cx),
                    Section::Changes => self.render_changes(window, cx),
                    Section::Compare => self.render_compare(window, cx),
                    Section::Operations if self.is_unsynced() => self.render_unsynced(cx),
                    Section::Operations => self.render_failed(false, why, cx),
                };
                let content = div().size_full().track_focus(&self.focus).child(content);
                ("API spec".into(), content.into_any_element())
            }
            State::Ready(spec) => {
                let content = match self.section {
                    Section::Source => self.render_source(cx),
                    Section::Changes => self.render_changes(window, cx),
                    Section::Compare => self.render_compare(window, cx),
                    Section::Operations => self.render_operations(spec, window, cx),
                };
                (spec.title.clone(), content)
            }
        };
        root.child(self.render_bar(title, cx))
            .children(self.render_problem(cx))
            .child(self.render_sections(cx))
            .child(div().flex_1().min_h_0().child(content))
    }
}

#[cfg(test)]
impl ApiSpecView {
    /// The list as text: tags, then each operation and what covers it.
    pub fn lines(&self) -> Vec<String> {
        let Some(spec) = self.spec() else {
            return Vec::new();
        };
        self.rows
            .iter()
            .map(|row| match row {
                Row::Heading(label) => format!("# {label}"),
                Row::Operation(ix) => {
                    let operation = &spec.operations[*ix];
                    let missing = operation.covered.missing.as_ref();
                    let note = missing.map_or_else(|| "tested".to_owned(), gap);
                    format!("{}: {note}", operation.title)
                }
                Row::Other(ix) => spec.others[*ix].1.to_string(),
            })
            .collect()
    }

    pub fn title(&self) -> Option<SharedString> {
        self.spec().map(|spec| spec.title.clone())
    }

    /// Why the spec can't be shown, and whether that is as its file is gone.
    pub fn failure(&self) -> Option<(bool, String)> {
        match &self.state {
            State::Failed { missing, why } => Some((*missing, why.to_string())),
            _ => None,
        }
    }

    /// Whether a spec can be added here, as there is none.
    pub fn is_unlinked(&self) -> bool {
        matches!(self.state, State::Unlinked)
    }

    pub fn shown_name(&self) -> Option<&str> {
        self.shown.as_ref().map(|shown| shown.name.as_str())
    }

    pub fn shown_code(&self) -> Option<&str> {
        let shown = self.shown.as_ref()?;
        Some(&shown.outline.responses.get(shown.answer)?.code)
    }

    pub fn search_field(&self) -> &Entity<InputState> {
        &self.search
    }

    pub fn use_file_for_test(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.use_file(file, cx);
    }
}
