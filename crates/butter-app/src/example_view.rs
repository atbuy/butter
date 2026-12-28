//! One saved example in a tab: its name and description, the request it
//! answers, and the response, all of it edited in place.
//!
//! The collection only lists examples by name and status, so the view reads
//! its own from the request's file, off the UI thread, and again whenever
//! the collection changes. Like a request, it keeps the example as it is on
//! disk beside the example as edited, and saving changes only the lines that
//! differ.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Node;
use butter_core::http::format_size;
use butter_core::model::{Body, ContentKind, Example, ExampleRequest, KeyValue, Method, Request};
use butter_core::url_params::{
    path_params_from_url, query_as_sent, query_from_url, query_pairs, url_with_query,
};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::tab::TabBar;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};

use crate::actions::{FormatBody, LeaveEditor, RevertEditor};
use crate::body_editor::{self, BodyEditor, BodyEditorEvent};
use crate::code_editor::{CodeEditor, CodeEditorEvent};
use crate::examples;
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::request_view::section_tab;
use crate::session::Session;
use crate::sidebar::sentence;
use crate::status_field::{StatusField, StatusFieldEvent};
use crate::theme;
use crate::ui;
use crate::var_input::VarInput;
use crate::var_scope::{CollectionVars, VarScope};

/// The narrowest view with room for the request and the response side by
/// side; below it, one is shown at a time.
const TWO_HALVES: f32 = 660.0;

/// The parts of the request, each on its own tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Params,
    Body,
    Headers,
}

impl Asked {
    const ALL: [Asked; 3] = [Asked::Params, Asked::Body, Asked::Headers];

    fn label(self) -> &'static str {
        match self {
            Asked::Params => "Params",
            Asked::Body => "Body",
            Asked::Headers => "Headers",
        }
    }
}

/// The parts of the response, each on its own tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    Body,
    Headers,
}

impl Answered {
    const ALL: [Answered; 2] = [Answered::Body, Answered::Headers];
}

/// The lists edited as tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Query,
    Path,
    Headers,
    ResponseHeaders,
}

impl List {
    const ALL: [List; 4] = [
        List::Query,
        List::Path,
        List::Headers,
        List::ResponseHeaders,
    ];

    fn of(self, example: &Example) -> &Vec<KeyValue> {
        match self {
            List::Query => &example.request.query,
            List::Path => &example.request.path_params,
            List::Headers => &example.request.headers,
            List::ResponseHeaders => &example.response.headers,
        }
    }

    fn of_mut(self, example: &mut Example) -> &mut Vec<KeyValue> {
        match self {
            List::Query => &mut example.request.query,
            List::Path => &mut example.request.path_params,
            List::Headers => &mut example.request.headers,
            List::ResponseHeaders => &mut example.response.headers,
        }
    }
}

pub enum ExampleViewEvent {
    /// Edited, saved or read again: its name, status or whether it has
    /// unsaved edits may have changed.
    Changed,
    /// It was edited, so a preview tab should stay.
    Engaged,
    Notice(String),
    /// The example is no longer in the file.
    Gone,
    /// Put this request in the tab of the example's request.
    OpenAsRequest(Box<ExampleRequest>),
}

/// An example as read from its file.
struct Read {
    index: usize,
    /// How many examples the file has.
    count: usize,
    example: Example,
}

#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct ExampleView {
    root: PathBuf,
    collection_vars: Arc<CollectionVars>,
    session: Entity<Session>,
    /// The variables its request can use.
    scope: Entity<VarScope>,
    /// The request's file, relative to the collection root.
    request_path: PathBuf,
    /// Its place among the request's examples.
    index: usize,
    /// How many the file had when last read; `None` before that.
    count: Option<usize>,
    saved: Example,
    draft: Example,
    /// A newer version on disk, while there are unsaved edits.
    conflict: Option<Example>,
    /// It is gone from disk.
    missing: bool,
    read_only: Option<String>,
    /// Why it couldn't be read.
    error: Option<String>,
    saving: bool,
    reading: Task<()>,
    asked: Asked,
    answered: Answered,
    narrow: bool,
    /// In a narrow view: whether the response is the half shown.
    shows_response: bool,
    name: Entity<InputState>,
    description: Entity<TextareaState>,
    url: Entity<InputState>,
    url_field: Entity<VarInput>,
    /// One table per [`List`], in that order.
    tables: [Entity<KvTable>; 4],
    body: Entity<BodyEditor>,
    status: Entity<StatusField>,
    response_body: Entity<CodeEditor>,
    /// Bytes the body was before it was made text, to go back to.
    bytes: Option<String>,
    /// Why the last Format didn't work.
    problem: Option<String>,
    focus: FocusHandle,
    response_edits: Subscription,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ExampleViewEvent> for ExampleView {}

impl ExampleView {
    /// The example `index` of the request at `request_path`, called `name`
    /// and with `status` until the rest is read.
    #[allow(
        clippy::too_many_lines,
        reason = "one view's fields, each wired to its editor"
    )]
    pub fn new(
        collection_vars: Arc<CollectionVars>,
        session: Entity<Session>,
        request_path: PathBuf,
        index: usize,
        summary: &butter_core::collection::ExampleSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut example = Example {
            name: summary.name.clone(),
            ..Example::default()
        };
        example.response.status = summary.status;
        let root = collection_vars.root().to_path_buf();
        let scope = cx.new(|cx| scope_of(&collection_vars, &request_path, session.read(cx)));
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(example.name.clone())
        });
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .placeholder("Description")
        });
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("Enter a URL"));
        let url_field = cx.new(|cx| VarInput::new(url.clone(), Some(scope.clone()), window, cx));
        let status = cx.new(|cx| {
            let status = (example.response.status, String::new());
            StatusField::new(status, window, cx)
        });
        let mut subscriptions = vec![
            cx.observe(&session, |this, _, cx| this.update_scope(cx)),
            cx.subscribe(&name, |this: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let name = input.read(cx).value().trim().to_owned();
                    this.edit(cx, |draft| draft.name = name);
                }
            }),
            cx.subscribe(&description, |this: &mut Self, input, event, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    let text = (!text.trim().is_empty()).then_some(text);
                    this.edit(cx, |draft| draft.description = text);
                }
            }),
            cx.subscribe_in(&url, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let url = input.read(cx).value().to_string();
                    this.url_edited(url, window, cx);
                }
            }),
            cx.subscribe(
                &status,
                |this: &mut Self, field, StatusFieldEvent::Changed, cx| {
                    match field.read(cx).status().cloned() {
                        Some((status, reason)) => this.edit(cx, |draft| {
                            draft.response.status = status;
                            draft.response.reason = reason;
                        }),
                        // Not saved while it isn't one, but it is an edit.
                        None => Self::edited(cx),
                    }
                },
            ),
        ];
        let tables = List::ALL.map(|list| {
            let table = cx.new(|cx| new_table(list, &scope, window, cx));
            subscriptions.push(cx.subscribe_in(
                &table,
                window,
                move |this, _, KvTableEvent::Changed, window, cx| {
                    this.table_edited(list, window, cx);
                },
            ));
            table
        });
        let body =
            cx.new(|cx| BodyEditor::new(root.clone(), Body::None, scope.clone(), window, cx));
        subscriptions.push(
            cx.subscribe(&body, |this, body, BodyEditorEvent::Changed, cx| {
                let body = body.read(cx).body().clone();
                this.edit(cx, |draft| draft.request.body = body);
            }),
        );
        let (response_body, response_edits) =
            Self::make_response_body(&ContentKind::Text, "", window, cx);
        let mut this = Self {
            root,
            collection_vars,
            session,
            scope,
            request_path,
            index,
            count: None,
            saved: example.clone(),
            draft: example,
            conflict: None,
            missing: false,
            read_only: None,
            error: None,
            saving: false,
            reading: Task::ready(()),
            asked: Asked::Params,
            answered: Answered::Body,
            narrow: false,
            shows_response: true,
            name,
            description,
            url,
            url_field,
            tables,
            body,
            status,
            response_body,
            bytes: None,
            problem: None,
            focus: cx.focus_handle(),
            response_edits,
            _subscriptions: subscriptions,
        };
        this.read(window, cx);
        this
    }

    /// The editor of the response's body, colored for its kind.
    fn make_response_body(
        kind: &ContentKind,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<CodeEditor>, Subscription) {
        let editor =
            cx.new(|cx| CodeEditor::new("Response body", language(kind), text, None, window, cx));
        let subscription = cx.subscribe(&editor, |this, editor, CodeEditorEvent::Changed, cx| {
            let text = editor.read(cx).text(cx);
            this.problem = None;
            this.edit(cx, |draft| draft.response.body = text);
        });
        (editor, subscription)
    }

    // ----- What it is -----

    /// The path it goes by in the tree and among the tabs.
    pub fn path(&self) -> PathBuf {
        examples::path_of(&self.request_path, self.index)
    }

    pub fn request_path(&self) -> &Path {
        &self.request_path
    }

    pub fn name(&self) -> &str {
        &self.draft.name
    }

    pub fn status(&self) -> Option<u16> {
        self.draft.response.status
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.count.is_some() && (self.draft != self.saved || self.status_is_wrong(cx))
    }

    fn status_is_wrong(&self, cx: &App) -> bool {
        self.status.read(cx).status().is_none()
    }

    #[cfg(test)]
    pub fn draft(&self) -> &Example {
        &self.draft
    }

    #[cfg(test)]
    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    #[cfg(test)]
    pub fn is_narrow(&self) -> bool {
        self.narrow
    }

    #[cfg(test)]
    pub fn name_input(&self) -> Entity<InputState> {
        self.name.clone()
    }

    #[cfg(test)]
    pub fn status_field(&self) -> Entity<StatusField> {
        self.status.clone()
    }

    #[cfg(test)]
    pub fn response_editor(&self) -> Entity<CodeEditor> {
        self.response_body.clone()
    }

    /// Its request or its place changed, as when the request was moved.
    pub fn set_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some((request, index)) = examples::parse(path) {
            request.clone_into(&mut self.request_path);
            self.index = index;
            self.update_scope(cx);
            cx.notify();
        }
    }

    pub fn set_collection_vars(&mut self, vars: Arc<CollectionVars>, cx: &mut Context<Self>) {
        self.collection_vars = vars;
        self.update_scope(cx);
    }

    fn update_scope(&mut self, cx: &mut Context<Self>) {
        let scope = scope_of(
            &self.collection_vars,
            &self.request_path,
            self.session.read(cx),
        );
        self.scope.update(cx, |s, cx| {
            *s = scope;
            cx.notify();
        });
    }

    // ----- The file -----

    /// Reads the example from its file, as when the collection changed.
    pub fn read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            // Read once it is written.
            return;
        }
        let file = self.root.join(&self.request_path);
        let (index, name, count) = (self.index, self.saved.name.clone(), self.count);
        self.reading = cx.spawn_in(window, async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    let all = butter_core::collection::RequestFile::open(&file)?.examples()?;
                    let found = locate(&all, index, &name, count);
                    let count = all.len();
                    Ok::<_, butter_core::collection::FileError>(found.and_then(|index| {
                        let example = all.into_iter().nth(index).map(shown)?;
                        Some(Read {
                            index,
                            count,
                            example,
                        })
                    }))
                })
                .await;
            this.update_in(cx, |this, window, cx| match read {
                Ok(Some(read)) => this.show_read(read, window, cx),
                Ok(None) if this.is_dirty(cx) => this.set_missing(cx),
                Ok(None) => cx.emit(ExampleViewEvent::Gone),
                Err(err) => {
                    this.error = Some(sentence(&err.to_string()));
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn show_read(&mut self, read: Read, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.count.is_none();
        self.error = None;
        self.missing = false;
        self.index = read.index;
        self.count = Some(read.count);
        let example = read.example;
        if first {
            self.asked = first_section(&example);
        } else if example.name != self.saved.name && self.draft.name == self.saved.name {
            // Renamed in the tree: not an edit made here to lose.
            self.draft.name.clone_from(&example.name);
            self.saved.name.clone_from(&example.name);
            self.show_name(window, cx);
        }
        if first || (example != self.saved && !self.is_dirty(cx)) {
            self.replace(example, window, cx);
        } else if example != self.saved && example != self.draft {
            self.conflict = Some(example);
        } else {
            self.saved = example;
            self.conflict = None;
        }
        cx.emit(ExampleViewEvent::Changed);
        cx.notify();
    }

    /// Notes whether the file can be edited in place, and why not.
    pub fn set_read_only(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        if self.read_only != reason {
            self.read_only = reason;
            cx.notify();
        }
    }

    /// It is gone from disk, but there are unsaved edits worth keeping.
    pub fn set_missing(&mut self, cx: &mut Context<Self>) {
        self.missing = true;
        cx.notify();
    }

    /// Writes the edits to disk, off the UI thread. Returns a task that
    /// finishes with whether it worked.
    pub fn save(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        if !self.is_dirty(cx) || self.saving {
            return Task::ready(!self.saving);
        }
        let wrong = if self.draft.name.is_empty() {
            Some("An example needs a name.")
        } else if self.status_is_wrong(cx) {
            Some("The status has to start with a number, such as 404.")
        } else {
            None
        };
        if let Some(message) = wrong {
            cx.emit(ExampleViewEvent::Notice(message.to_owned()));
            return Task::ready(false);
        }
        self.saving = true;
        // What is being read is about to be out of date.
        self.reading = Task::ready(());
        let (root, request) = (self.root.clone(), self.request_path.clone());
        let (index, name, count) = (self.index, self.saved.name.clone(), self.count);
        let example = self.draft.clone();
        cx.spawn(async move |this, cx| {
            let mut to_write = example.clone();
            let result = cx
                .background_spawn(async move {
                    examples::edit(&root, &request, |file| {
                        let all = file.examples()?;
                        if let Some(index) = locate(&all, index, &name, count) {
                            keep_written_query(&mut to_write.request, &all[index].request);
                            file.set_example(index, &to_write)?;
                            return Ok((index, all.len()));
                        }
                        // It was taken out since: put it back.
                        let index = index.min(all.len());
                        file.insert_example(index, &to_write)?;
                        Ok((index, all.len() + 1))
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok((index, count)) => {
                        this.index = index;
                        this.count = Some(count);
                        this.saved = example;
                        this.conflict = None;
                        this.missing = false;
                        cx.emit(ExampleViewEvent::Changed);
                        cx.notify();
                        true
                    }
                    Err(err) => {
                        cx.emit(ExampleViewEvent::Notice(format!(
                            "Couldn't save “{}”: {err}",
                            this.draft.name
                        )));
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    /// Discards the unsaved edits.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.conflict.take().unwrap_or_else(|| self.saved.clone());
        self.replace(saved, window, cx);
        cx.emit(ExampleViewEvent::Changed);
        cx.notify();
    }

    /// Keeps the edits over a version changed on disk; saving overwrites it.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(disk) = self.conflict.take() {
            self.saved = disk;
        }
        cx.notify();
    }

    // ----- Showing and editing -----

    fn replace(&mut self, example: Example, window: &mut Window, cx: &mut Context<Self>) {
        let same_kind = language(&example.response.content)
            == language(&self.draft.response.content)
            && self.count.is_some();
        self.saved = example.clone();
        self.draft = example;
        self.conflict = None;
        self.bytes = None;
        self.problem = None;
        self.show_name(window, cx);
        let description = self.draft.description.clone().unwrap_or_default();
        if self.description.read(cx).value() != description {
            self.description
                .update(cx, |input, cx| input.set_value(description, window, cx));
        }
        self.show_url(window, cx);
        for list in List::ALL {
            self.show_list(list, window, cx);
        }
        let body = self.draft.request.body.clone();
        self.body.update(cx, |e, cx| e.set_body(&body, window, cx));
        let response = &self.draft.response;
        let status = (response.status, response.reason.clone());
        self.status
            .update(cx, |field, cx| field.set_status(&status, window, cx));
        self.show_response_body(same_kind, window, cx);
    }

    fn show_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.draft.name.clone();
        if self.name.read(cx).value().trim() != name {
            self.name
                .update(cx, |input, cx| input.set_value(name, window, cx));
        }
    }

    /// Puts the response's body in its editor, a new one for another kind of
    /// text.
    fn show_response_body(&mut self, same_kind: bool, window: &mut Window, cx: &mut Context<Self>) {
        let response = &self.draft.response;
        let text = match response.content {
            // Its Base64 isn't shown.
            ContentKind::Binary => String::new(),
            _ => response.body.clone(),
        };
        if same_kind {
            self.response_body
                .update(cx, |editor, cx| editor.set_text(&text, window, cx));
        } else {
            let kind = response.content.clone();
            (self.response_body, self.response_edits) =
                Self::make_response_body(&kind, &text, window, cx);
        }
    }

    fn table(&self, list: List) -> &Entity<KvTable> {
        &self.tables[List::ALL.iter().position(|l| *l == list).unwrap_or(0)]
    }

    fn show_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.draft.request.url.clone();
        if self.url.read(cx).value() != url {
            self.url
                .update(cx, |input, cx| input.set_value(url, window, cx));
        }
    }

    fn show_list(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        let pairs = list.of(&self.draft).clone();
        self.table(list)
            .clone()
            .update(cx, |table, cx| table.set_pairs(&pairs, window, cx));
    }

    /// Makes a change typed in a field; one that changes nothing isn't an
    /// edit.
    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Example)) {
        let mut draft = self.draft.clone();
        change(&mut draft);
        if draft != self.draft {
            self.draft = draft;
            Self::edited(cx);
        }
    }

    fn edited(cx: &mut Context<Self>) {
        cx.emit(ExampleViewEvent::Engaged);
        cx.emit(ExampleViewEvent::Changed);
        cx.notify();
    }

    fn url_edited(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        let request = &mut self.draft.request;
        if url == request.url {
            return;
        }
        request.query = query_from_url(&request.query, &url);
        request.path_params = path_params_from_url(&request.path_params, &url);
        request.url = url;
        self.show_list(List::Query, window, cx);
        self.show_list(List::Path, window, cx);
        Self::edited(cx);
    }

    fn table_edited(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        let pairs = self.table(list).read(cx).pairs().to_vec();
        *list.of_mut(&mut self.draft) = pairs;
        if list == List::Query {
            let request = &mut self.draft.request;
            request.url = url_with_query(&request.url, &request.query);
            self.show_url(window, cx);
        }
        Self::edited(cx);
    }

    fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        self.edit(cx, |draft| draft.request.method = Some(method));
    }

    /// Makes the body another kind. Bytes that are text stay as text, and
    /// other bytes can be gone back to.
    pub fn set_content(&mut self, kind: ContentKind, window: &mut Window, cx: &mut Context<Self>) {
        let response = &mut self.draft.response;
        if response.content == kind {
            return;
        }
        let old = response.content.clone();
        if old == ContentKind::Binary {
            let text = response.bytes().and_then(|b| String::from_utf8(b).ok());
            let bytes = std::mem::replace(&mut response.body, text.unwrap_or_default());
            self.bytes = Some(bytes);
        } else if kind == ContentKind::Binary {
            response.body = self.bytes.take().unwrap_or_default();
        }
        response.content = kind;
        // The header that says what the body is follows, when it said the
        // usual thing.
        let media = response.content.media();
        for header in &mut response.headers {
            if header.name.eq_ignore_ascii_case("content-type")
                && header.value.trim().eq_ignore_ascii_case(old.media())
            {
                media.clone_into(&mut header.value);
            }
        }
        self.problem = None;
        self.show_list(List::ResponseHeaders, window, cx);
        self.show_response_body(false, window, cx);
        Self::edited(cx);
    }

    fn format_response(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft.response.content != ContentKind::Json {
            return;
        }
        self.problem = self
            .response_body
            .update(cx, |e, cx| e.format(window, cx))
            .err()
            .map(|e| sentence(&format!("Can't format: {e}")));
        cx.notify();
    }

    /// Asks for the example's request in the tab of its request.
    pub fn open_as_request(&self, cx: &mut Context<Self>) {
        if self.count.is_some() {
            let request = Box::new(self.draft.request.clone());
            cx.emit(ExampleViewEvent::OpenAsRequest(request));
        }
    }

    /// Shows a part of the request, or with the same name of the response
    /// when only that is shown.
    pub fn show_labelled(&mut self, label: &str, cx: &mut Context<Self>) {
        if let Some(section) = Asked::ALL.into_iter().find(|s| s.label() == label) {
            self.asked = section;
            self.shows_response = false;
            cx.notify();
        }
    }

    pub fn show_answered(&mut self, section: Answered, cx: &mut Context<Self>) {
        self.answered = section;
        self.shows_response = true;
        cx.notify();
    }

    /// Puts the caret in the URL, with the URL selected.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shows_response = false;
        self.url.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    /// Puts back the saved text of the body being edited.
    fn revert_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_focus = |editor: &Entity<CodeEditor>, cx: &App| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        };
        if has_focus(&self.response_body, cx) {
            let saved = self.saved.response.clone();
            let same_kind = language(&saved.content) == language(&self.draft.response.content);
            self.draft.response.content = saved.content;
            self.draft.response.body = saved.body;
            self.show_response_body(same_kind, window, cx);
        } else if self
            .body
            .read(cx)
            .editors()
            .iter()
            .any(|e| has_focus(e, cx))
        {
            let body = self.saved.request.body.clone();
            self.draft.request.body = body.clone();
            self.body.update(cx, |e, cx| e.set_body(&body, window, cx));
        } else {
            return;
        }
        cx.emit(ExampleViewEvent::Changed);
        cx.notify();
    }

    // ----- Drawing -----

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let unnamed = self.count.is_some() && self.draft.name.is_empty();
        let description = div()
            .min_w(px(160.0))
            .flex_1()
            .child(ui::textarea(&self.description));
        h_flex()
            .items_start()
            .px_3()
            .py_2()
            .gap_2()
            .child(
                div()
                    .when(self.narrow, gpui::Styled::flex_1)
                    .when(!self.narrow, |d| d.w(px(260.0)))
                    .min_w(px(120.0))
                    .child(ui::input(&self.name).error(unnamed))
                    .when(unnamed, |d| {
                        d.child(ui::field_error("An example needs a name.", cx))
                    }),
            )
            .when(!self.narrow, |bar| bar.child(description))
            .child(
                ui::button("open-as-request")
                    .debug_selector(|| "open-as-request".to_owned())
                    .outline()
                    .label("Open as request")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_as_request(cx);
                    })),
            )
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (message, actions): (String, bool) = if self.conflict.is_some() {
            (
                "Changed on disk since you started editing.".to_owned(),
                true,
            )
        } else if self.missing {
            ("The example is gone from disk.".to_owned(), false)
        } else if let Some(error) = &self.error {
            (error.clone(), false)
        } else if let Some(reason) = &self.read_only {
            (format!("Read-only: {}", sentence(reason)), false)
        } else {
            return None;
        };
        Some(
            h_flex()
                .mx_3()
                .mb_2()
                .px_3()
                .py_1p5()
                .gap_2()
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.15))
                .child(div().flex_1().child(message))
                .when(actions, |d| {
                    d.child(
                        ui::button("reload-from-disk")
                            .small()
                            .label("Load from disk")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.revert(window, cx);
                            })),
                    )
                    .child(
                        ui::button("keep-mine")
                            .small()
                            .ghost()
                            .label("Keep my edits")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.keep_mine(cx)),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    /// In a narrow view: which half is shown.
    fn render_halves_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        TabBar::new("example-halves")
            .underline()
            .large()
            .px_3()
            .selected_index(usize::from(self.shows_response))
            .children(["Request", "Response"].map(|label| ui::tab().label(label)))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.shows_response = *ix == 1;
                cx.notify();
            }))
    }

    fn render_request(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let request = &self.draft.request;
        let method = request.method;
        let label = method.map_or("—", Method::as_str);
        let this = cx.entity().downgrade();
        let selected = Asked::ALL
            .iter()
            .position(|s| *s == self.asked)
            .unwrap_or(0);
        let tabs = Asked::ALL.map(|section| {
            let (count, set) = match section {
                Asked::Params => (request.query.len() + request.path_params.len(), false),
                Asked::Body => (0, !matches!(request.body, Body::None)),
                Asked::Headers => (request.headers.len(), false),
            };
            section_tab(section.label(), count, set, cx)
        });
        let content = match self.asked {
            Asked::Params => {
                let mut parts = vec![self.table(List::Query).clone()];
                if !request.path_params.is_empty() {
                    parts.push(self.table(List::Path).clone());
                }
                tables(parts)
            }
            Asked::Body => self.body.clone().into_any_element(),
            Asked::Headers => tables(vec![self.table(List::Headers).clone()]),
        };
        v_flex()
            .size_full()
            .min_w_0()
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        ui::button("example-method")
                            .accessibility_label(format!("Method {label}"))
                            .outline()
                            .w(px(92.0))
                            .child(ui::method_badge(method, label, cx))
                            .dropdown_menu(move |menu, _, _| {
                                let menu = menu.accessibility_label("Method");
                                Method::ALL.into_iter().fold(menu, |menu, m| {
                                    let this = this.clone();
                                    menu.item(
                                        PopupMenuItem::element(move |_, cx| {
                                            ui::method_badge(Some(m), m.as_str(), cx)
                                        })
                                        .accessibility_label(m.as_str())
                                        .checked(Some(m) == method)
                                        .on_click(
                                            move |_, _, cx| {
                                                this.update(cx, |this, cx| this.set_method(m, cx))
                                                    .ok();
                                            },
                                        ),
                                    )
                                })
                            }),
                    )
                    .child(div().flex_1().min_w_0().child(self.url_field.clone())),
            )
            .child(
                TabBar::new("example-request")
                    .underline()
                    .large()
                    .px_3()
                    .selected_index(selected)
                    .children(tabs)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.asked = Asked::ALL[*ix];
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("example-request-section")
                    .flex_1()
                    .min_h_0()
                    .pt_2()
                    .overflow_y_scroll()
                    .child(content),
            )
    }

    /// The kind of the response's body, and Format for JSON.
    fn render_body_tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let kind = self.draft.response.content.clone();
        let label = examples::content_label(&kind);
        let mut kinds = examples::CONTENT.to_vec();
        if kind == ContentKind::Binary || self.bytes.is_some() {
            kinds.push(ContentKind::Binary);
        }
        let this = cx.entity().downgrade();
        let is_json = kind == ContentKind::Json;
        h_flex()
            .gap_1()
            .pr_2()
            .when(is_json, |d| {
                d.child(
                    ui::button("format-response")
                        .ghost()
                        .xsmall()
                        .label("Format")
                        .tooltip_with_action("Format JSON", &FormatBody, Some(body_editor::CONTEXT))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.format_response(window, cx);
                        })),
                )
            })
            .child(
                ui::button("response-kind")
                    .debug_selector(|| "response-kind".to_owned())
                    .ghost()
                    .xsmall()
                    .accessibility_label(format!("Body type {label}"))
                    .label(label)
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let menu = menu.accessibility_label("Body type");
                        kinds.iter().fold(menu, |menu, option| {
                            let (this, pick) = (this.clone(), option.clone());
                            menu.item(
                                PopupMenuItem::new(examples::content_label(option))
                                    .checked(*option == kind)
                                    .on_click(move |_, window, cx| {
                                        this.update(cx, |this, cx| {
                                            this.set_content(pick.clone(), window, cx);
                                        })
                                        .ok();
                                    }),
                            )
                        })
                    }),
            )
    }

    fn render_response(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let response = &self.draft.response;
        let theme = cx.theme();
        let secondary = theme::colors(cx).text_secondary;
        let content = match self.answered {
            Answered::Headers => div()
                .id("example-response-headers")
                .size_full()
                .overflow_y_scroll()
                .child(tables(vec![self.table(List::ResponseHeaders).clone()]))
                .into_any_element(),
            Answered::Body if response.content == ContentKind::Binary => div()
                .p_4()
                .text_color(secondary)
                .child(format!(
                    "{} of {}",
                    format_size(bytes_in(&response.body)),
                    response.media()
                ))
                .into_any_element(),
            Answered::Body => v_flex()
                .key_context(body_editor::CONTEXT)
                .on_action(cx.listener(|this, _: &FormatBody, window, cx| {
                    this.format_response(window, cx);
                }))
                .size_full()
                .px_3()
                .pb_3()
                .gap_2()
                .children(
                    self.problem
                        .clone()
                        .map(|problem| ui::field_error(problem, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius)
                        .overflow_hidden()
                        .child(self.response_body.clone()),
                )
                .into_any_element(),
        };
        let selected = usize::from(self.answered == Answered::Headers);
        let body_tools = (self.answered == Answered::Body).then(|| self.render_body_tools(cx));
        let tabs = Answered::ALL.map(|section| match section {
            Answered::Body => section_tab("Body", 0, !response.body.is_empty(), cx),
            Answered::Headers => section_tab("Headers", response.headers.len(), false, cx),
        });
        v_flex()
            .size_full()
            .min_w_0()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .child(div().max_w(px(360.0)).child(self.status.clone())),
            )
            .child(
                TabBar::new("example-response")
                    .underline()
                    .large()
                    .px_3()
                    .selected_index(selected)
                    .children(tabs)
                    .when_some(body_tools, TabBar::suffix)
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.answered = Answered::ALL[*ix];
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_h_0().pt_2().child(content))
    }

    /// Notes when the view gets too narrow for the two halves.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let narrow = self.narrow;
        let this = cx.entity().downgrade();
        gpui::canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width < px(TWO_HALVES);
                if now != narrow {
                    // Drawing is under way: change it afterwards.
                    window.defer(cx, move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.narrow = now;
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full()
    }
}

/// The variables the example's request can use: those of the request it is
/// an example of.
fn scope_of(vars: &Arc<CollectionVars>, request: &Path, session: &Session) -> VarScope {
    let empty = Request::default();
    let own = match vars.collection().find(request) {
        Some(Node::Request(entry)) => &entry.request,
        _ => &empty,
    };
    VarScope::new(
        Arc::clone(vars),
        request,
        own,
        session.environment(),
        session.captured(),
    )
}

fn new_table(
    list: List,
    scope: &Entity<VarScope>,
    window: &mut Window,
    cx: &mut Context<KvTable>,
) -> KvTable {
    let (id, title, options) = match list {
        List::Query => (
            "example-query",
            "Query",
            Options::new(Shape::Free, ["Name", "Value"]).vars(scope.clone()),
        ),
        List::Path => (
            "example-path",
            "Path",
            Options::new(Shape::FixedNames, ["Name", "Value"]).vars(scope.clone()),
        ),
        List::Headers => (
            "example-headers",
            "",
            Options::new(Shape::Free, ["Header", "Value"])
                .headers()
                .vars(scope.clone()),
        ),
        List::ResponseHeaders => (
            "example-response-headers",
            "",
            Options::new(Shape::Free, ["Header", "Value"]).headers(),
        ),
    };
    let mut table = KvTable::new(id, options, &[], window, cx);
    table.set_title(title);
    table
}

/// Where the example that was at `index` and called `name` is in `all`,
/// which had `count` of them then.
fn locate(all: &[Example], index: usize, name: &str, count: Option<usize>) -> Option<usize> {
    if all.get(index).is_some_and(|e| e.name == name) {
        return Some(index);
    }
    // Moved, or else renamed where it is.
    all.iter().position(|e| e.name == name).or_else(|| {
        let still = count.is_none_or(|count| count == all.len());
        (still && index < all.len()).then_some(index)
    })
}

/// The example with the parameters written only in its URL listed too, for
/// the table to show.
fn shown(mut example: Example) -> Example {
    let request = &mut example.request;
    request.query = query_as_sent(&request.query, &request.url);
    example
}

/// Leaves the file's own query list as it is when the query wasn't edited.
fn keep_written_query(to_write: &mut ExampleRequest, file: &ExampleRequest) {
    if query_pairs(&to_write.url) == query_pairs(&file.url)
        && to_write.query == query_as_sent(&file.query, &file.url)
    {
        to_write.query.clone_from(&file.query);
    }
}

/// The section to open on: what the request sends.
fn first_section(example: &Example) -> Asked {
    let request = &example.request;
    if request.query.is_empty()
        && request.path_params.is_empty()
        && !matches!(request.body, Body::None)
    {
        Asked::Body
    } else {
        Asked::Params
    }
}

/// How the editor colors a kind of body.
fn language(kind: &ContentKind) -> &'static str {
    match kind {
        ContentKind::Json => "json",
        ContentKind::Xml | ContentKind::Html => "html",
        ContentKind::Text | ContentKind::Binary | ContentKind::Other(_) => "",
    }
}

/// How many bytes `encoded` stands for in Base64.
pub(crate) fn bytes_in(encoded: &str) -> usize {
    let digits = encoded
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .count();
    digits * 3 / 4
}

/// Tables, one under the other.
fn tables(parts: Vec<Entity<KvTable>>) -> AnyElement {
    v_flex()
        .px_3()
        .pb_3()
        .gap_4()
        .children(parts)
        .into_any_element()
}

impl Focusable for ExampleView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ExampleView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let view = v_flex()
            .id("example-view")
            .relative()
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &LeaveEditor, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .on_action(cx.listener(|this, _: &RevertEditor, window, cx| {
                this.revert_editor(window, cx);
                window.focus(&this.focus, cx);
            }))
            .child(self.measure(cx));
        // Nothing to edit until it is read, which takes no time to notice.
        if self.count.is_none() {
            return view.children(self.render_banner(cx));
        }
        let halves: AnyElement = if self.narrow {
            let half = if self.shows_response {
                self.render_response(cx).into_any_element()
            } else {
                self.render_request(cx).into_any_element()
            };
            v_flex()
                .size_full()
                .child(self.render_halves_tabs(cx))
                .child(div().flex_1().min_h_0().child(half))
                .into_any_element()
        } else {
            h_resizable("example-request-and-response")
                .child(
                    resizable_panel()
                        .size_range(px(320.0)..px(f32::MAX))
                        .child(self.render_request(cx)),
                )
                .child(
                    resizable_panel()
                        .size_range(px(280.0)..px(f32::MAX))
                        .child(self.render_response(cx)),
                )
                .into_any_element()
        };
        view.child(self.render_bar(cx))
            .when(self.narrow, |view| {
                let label: SharedString = "example-description".into();
                view.child(
                    div()
                        .id(label)
                        .px_3()
                        .pb_2()
                        .child(ui::textarea(&self.description)),
                )
            })
            .children(self.render_banner(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(halves),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(names: &[&str]) -> Vec<Example> {
        let example = |name: &&str| Example {
            name: (*name).to_owned(),
            ..Example::default()
        };
        names.iter().map(example).collect()
    }

    #[test]
    fn an_example_is_found_again() {
        let all = named(&["A", "B", "C"]);
        // Where it was, moved, renamed, and gone.
        assert_eq!(locate(&all, 1, "B", Some(3)), Some(1));
        assert_eq!(locate(&all, 0, "C", Some(3)), Some(2));
        assert_eq!(locate(&all, 1, "Old", Some(3)), Some(1));
        assert_eq!(locate(&all, 1, "Old", Some(4)), None);
        assert_eq!(locate(&named(&["B", "B"]), 1, "B", Some(2)), Some(1));
    }

    #[test]
    fn bytes_are_counted_from_base64() {
        for (encoded, bytes) in [
            ("", 0),
            ("YQ==", 1),
            ("YWI=", 2),
            ("YWJj", 3),
            ("YWJj\nZA==", 4),
        ] {
            assert_eq!(bytes_in(encoded), bytes, "{encoded}");
        }
    }
}
