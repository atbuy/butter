//! One open request: its method and URL, its sections, and its unsaved edits.
//!
//! The view keeps two copies of the request: as it is on disk, and as
//! edited. Saving writes the edited copy back through
//! [`RequestFile::set_request`], which changes only the lines that differ.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::RequestFile;
use butter_core::model::{Body, KeyValue, Method, Request};
use butter_core::url_params::{path_params_from_url, query_from_url, url_with_query};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::auth_editor::{AuthEditor, AuthEditorEvent};
use crate::body_editor::{BodyEditor, BodyEditorEvent};
use crate::docs_editor::{DocsEditor, DocsEditorEvent};
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::theme;
use crate::var_input::VarInput;
use crate::var_scope::{CollectionVars, VarScope};

/// The parts of a request, each on its own tab under the URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Params,
    Body,
    Headers,
    Auth,
    Vars,
    Docs,
}

impl Section {
    const ALL: [Section; 6] = [
        Section::Params,
        Section::Body,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Docs,
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Params => "Params",
            Section::Body => "Body",
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Docs => "Docs",
        }
    }
}

/// The request's lists that are edited as tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    Query,
    Path,
    Headers,
    VarsBefore,
    VarsAfter,
}

impl List {
    const ALL: [List; 5] = [
        List::Query,
        List::Path,
        List::Headers,
        List::VarsBefore,
        List::VarsAfter,
    ];

    fn of(self, request: &Request) -> &Vec<KeyValue> {
        match self {
            List::Query => &request.query,
            List::Path => &request.path_params,
            List::Headers => &request.headers,
            List::VarsBefore => &request.vars_pre_request,
            List::VarsAfter => &request.vars_post_response,
        }
    }

    fn of_mut(self, request: &mut Request) -> &mut Vec<KeyValue> {
        match self {
            List::Query => &mut request.query,
            List::Path => &mut request.path_params,
            List::Headers => &mut request.headers,
            List::VarsBefore => &mut request.vars_pre_request,
            List::VarsAfter => &mut request.vars_post_response,
        }
    }
}

pub enum RequestViewEvent {
    /// The request was edited, saved, or replaced from disk: whether it has
    /// unsaved edits may have changed.
    Changed,
    /// The request was edited, so a preview tab should stay.
    Engaged,
    Notice(String),
}

pub struct RequestView {
    root: PathBuf,
    /// What the collection gives the request's variables.
    collection_vars: Arc<CollectionVars>,
    /// The variables the request can use, shared by its fields.
    scope: Entity<VarScope>,
    /// The file, relative to the collection root.
    path: PathBuf,
    /// The request as it is on disk.
    saved: Request,
    /// The request as edited.
    draft: Request,
    /// A newer version on disk, while there are unsaved edits.
    conflict: Option<Request>,
    /// The file is gone from disk.
    missing: bool,
    saving: bool,
    section: Section,
    url: Entity<InputState>,
    url_field: Entity<VarInput>,
    /// One table per [`List`], in that order.
    tables: [Entity<KvTable>; 5],
    body: Entity<BodyEditor>,
    auth: Entity<AuthEditor>,
    docs: Entity<DocsEditor>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestViewEvent> for RequestView {}

impl RequestView {
    pub fn new(
        collection_vars: Arc<CollectionVars>,
        path: PathBuf,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let root = collection_vars.root().to_path_buf();
        let scope = cx.new(|_| VarScope::new(Arc::clone(&collection_vars), &path, &request));
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter a URL")
                .default_value(request.url.clone())
        });
        let mut subscriptions =
            vec![
                cx.subscribe_in(&url, window, |this, input, event, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let url = input.read(cx).value().to_string();
                        this.url_edited(url, window, cx);
                    }
                }),
            ];
        let url_field = cx.new(|cx| VarInput::new(url.clone(), Some(scope.clone()), window, cx));
        let tables = List::ALL.map(|list| {
            let (table, subscription) = Self::make_table(list, &request, &scope, window, cx);
            subscriptions.push(subscription);
            table
        });
        let body = cx.new(|cx| {
            BodyEditor::new(
                root.clone(),
                request.body.clone(),
                scope.clone(),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &body,
            window,
            |this, body, BodyEditorEvent::Changed, _, cx| {
                this.draft.body = body.read(cx).body().clone();
                // A GraphQL body makes a GraphQL request.
                this.draft.kind = if matches!(this.draft.body, Body::GraphQl { .. }) {
                    butter_core::model::RequestKind::GraphQl
                } else {
                    butter_core::model::RequestKind::Http
                };
                Self::edited(cx);
            },
        ));
        let auth = cx.new(|cx| AuthEditor::new(request.auth.clone(), scope.clone(), window, cx));
        subscriptions.push(cx.subscribe_in(
            &auth,
            window,
            |this, auth, AuthEditorEvent::Changed, _, cx| {
                this.draft.auth = auth.read(cx).auth().clone();
                Self::edited(cx);
            },
        ));
        let folder = root
            .join(&path)
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        let docs = cx.new(|_| DocsEditor::new(folder, request.docs.clone()));
        subscriptions.push(cx.subscribe_in(
            &docs,
            window,
            |this, docs, DocsEditorEvent::Changed, _, cx| {
                this.draft.docs = docs.read(cx).docs().map(str::to_owned);
                Self::edited(cx);
            },
        ));
        Self {
            root,
            collection_vars,
            scope,
            path,
            saved: request.clone(),
            draft: request,
            conflict: None,
            missing: false,
            saving: false,
            section: Section::Params,
            url,
            url_field,
            tables,
            body,
            auth,
            docs,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn url_input(&self) -> Entity<InputState> {
        self.url.clone()
    }

    #[cfg(test)]
    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    #[cfg(test)]
    pub fn table_for_test(&self, ix: usize) -> Entity<KvTable> {
        self.tables[ix].clone()
    }

    #[cfg(test)]
    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    #[cfg(test)]
    pub fn url_field(&self) -> Entity<VarInput> {
        self.url_field.clone()
    }

    #[cfg(test)]
    pub fn editors(&self) -> (Entity<BodyEditor>, Entity<AuthEditor>, Entity<DocsEditor>) {
        (self.body.clone(), self.auth.clone(), self.docs.clone())
    }

    #[cfg(test)]
    pub fn draft(&self) -> &Request {
        &self.draft
    }

    #[cfg(test)]
    pub fn url(&self) -> &str {
        &self.draft.url
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> &str {
        &self.saved.name
    }

    pub fn method(&self) -> Option<Method> {
        self.draft.method
    }

    /// Whether there are edits that aren't saved.
    pub fn is_dirty(&self) -> bool {
        !same_content(&self.draft, &self.saved)
    }

    /// The table for `list`, and its subscription.
    fn make_table(
        list: List,
        request: &Request,
        scope: &Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<KvTable>, Subscription) {
        let options = match list {
            List::Path => Options::new(Shape::FixedNames, ["Name", "Value"]),
            List::Headers => Options::new(Shape::Free, ["Header", "Value"]).headers(),
            _ => Options::new(Shape::Free, ["Name", "Value"]),
        }
        .vars(scope.clone());
        let pairs = list.of(request).clone();
        let id = format!("{list:?}").to_lowercase();
        let title = match list {
            List::Query => "Query",
            List::Path => "Path",
            List::Headers => "",
            List::VarsBefore => "Before the request",
            List::VarsAfter => "From the response",
        };
        let table = cx.new(|cx| {
            let mut table = KvTable::new(id, options, &pairs, window, cx);
            table.set_title(title);
            table
        });
        let subscription = cx.subscribe_in(
            &table,
            window,
            move |this, _, KvTableEvent::Changed, window, cx| {
                this.table_edited(list, window, cx);
            },
        );
        (table, subscription)
    }

    /// The file was renamed or moved.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let folder = self
            .root
            .join(&path)
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        self.docs.update(cx, |docs, _| docs.set_folder(folder));
        self.path = path;
        self.update_scope(cx);
        cx.notify();
    }

    /// Puts the caret in the URL, with the URL selected to type over.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.url.focus_handle(cx);
        window.focus(&focus, cx);
        self.url.update(cx, |url, cx| url.select_all(window, cx));
    }

    /// The collection as read again: its variables may have changed.
    pub fn set_collection_vars(&mut self, vars: Arc<CollectionVars>, cx: &mut Context<Self>) {
        self.collection_vars = vars;
        self.update_scope(cx);
    }

    /// Works out the variables again, after the request's own changed.
    fn update_scope(&mut self, cx: &mut Context<Self>) {
        let scope = VarScope::new(Arc::clone(&self.collection_vars), &self.path, &self.draft);
        self.scope.update(cx, |old, cx| {
            *old = scope;
            cx.notify();
        });
    }

    /// The request as now read from disk. Without unsaved edits it simply
    /// replaces what is shown; with them, the person chooses.
    pub fn disk_changed(&mut self, request: &Request, window: &mut Window, cx: &mut Context<Self>) {
        self.missing = false;
        // A rename in the sidebar changes the name on disk; it is not an edit.
        self.draft.name.clone_from(&request.name);
        if same_content(request, &self.saved) {
            self.saved.name.clone_from(&request.name);
            cx.notify();
            return;
        }
        if self.is_dirty() {
            self.conflict = Some(request.clone());
        } else {
            self.replace(request.clone(), window, cx);
        }
        cx.emit(RequestViewEvent::Changed);
        cx.notify();
    }

    /// The file is gone from disk, but there are unsaved edits worth keeping.
    pub fn set_missing(&mut self, cx: &mut Context<Self>) {
        self.missing = true;
        cx.notify();
    }

    fn replace(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.saved = request.clone();
        self.draft = request;
        self.conflict = None;
        self.show_url(window, cx);
        for list in List::ALL {
            self.show_list(list, window, cx);
        }
        self.update_scope(cx);
        let (body, auth, docs) = (
            self.draft.body.clone(),
            self.draft.auth.clone(),
            self.draft.docs.clone(),
        );
        self.body.update(cx, |e, cx| e.set_body(&body, window, cx));
        self.auth.update(cx, |e, cx| e.set_auth(&auth, window, cx));
        self.docs
            .update(cx, |e, cx| e.set_docs(docs.as_deref(), window, cx));
    }

    fn table(&self, list: List) -> &Entity<KvTable> {
        &self.tables[List::ALL.iter().position(|l| *l == list).unwrap_or(0)]
    }

    /// Puts the draft's URL in the URL field. Setting a field's text doesn't
    /// report a change, so this isn't taken for an edit.
    fn show_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.draft.url.clone();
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

    /// The URL was typed in: its query string and `:path` segments update
    /// the parameter tables.
    fn url_edited(&mut self, url: String, window: &mut Window, cx: &mut Context<Self>) {
        if url == self.draft.url {
            return;
        }
        self.draft.query = query_from_url(&self.draft.query, &url);
        self.draft.path_params = path_params_from_url(&self.draft.path_params, &url);
        self.draft.url = url;
        self.show_list(List::Query, window, cx);
        self.show_list(List::Path, window, cx);
        Self::edited(cx);
    }

    /// A table was edited. Query parameters are written into the URL.
    fn table_edited(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        let pairs = self.table(list).read(cx).pairs().to_vec();
        *list.of_mut(&mut self.draft) = pairs;
        if list == List::Query {
            self.draft.url = url_with_query(&self.draft.url, &self.draft.query);
            self.show_url(window, cx);
        }
        if matches!(list, List::VarsBefore | List::VarsAfter) {
            self.update_scope(cx);
        }
        Self::edited(cx);
    }

    fn edited(cx: &mut Context<Self>) {
        cx.emit(RequestViewEvent::Engaged);
        cx.emit(RequestViewEvent::Changed);
        cx.notify();
    }

    /// Discards the unsaved edits.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.conflict.take().unwrap_or_else(|| self.saved.clone());
        self.replace(saved, window, cx);
        cx.emit(RequestViewEvent::Changed);
        cx.notify();
    }

    /// Keeps the edits over a version changed on disk; saving overwrites it.
    fn keep_mine(&mut self, cx: &mut Context<Self>) {
        if let Some(disk) = self.conflict.take() {
            self.saved = disk;
        }
        cx.notify();
    }

    fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        if self.draft.method != Some(method) {
            self.draft.method = Some(method);
            cx.emit(RequestViewEvent::Engaged);
            cx.emit(RequestViewEvent::Changed);
            cx.notify();
        }
    }

    /// Writes the edits to disk, off the UI thread. Returns a task that
    /// finishes with whether it worked, for "save all and quit".
    pub fn save(&mut self, cx: &mut Context<Self>) -> gpui::Task<bool> {
        if !self.is_dirty() || self.saving {
            return gpui::Task::ready(!self.saving);
        }
        self.saving = true;
        let file = self.root.join(&self.path);
        let request = self.draft.clone();
        cx.spawn(async move |this, cx| {
            let to_write = request.clone();
            let result = cx
                .background_spawn(async move {
                    let mut file = RequestFile::open(&file)?;
                    file.set_request(&to_write);
                    file.save()
                })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.saved = request;
                        this.conflict = None;
                        this.missing = false;
                        cx.emit(RequestViewEvent::Changed);
                        cx.notify();
                        true
                    }
                    Err(err) => {
                        cx.emit(RequestViewEvent::Notice(format!(
                            "Couldn't save “{}”: {err}",
                            this.saved.name
                        )));
                        false
                    }
                }
            })
            .unwrap_or(false)
        })
    }

    // ----- Drawing -----

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let method = self.draft.method;
        let label = method.map_or("—", Method::as_str);
        let color = method.map_or(colors.method_other, |m| colors.method(m));
        let this = cx.entity().downgrade();
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                Button::new("method")
                    .outline()
                    .w(px(96.0))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .font_bold()
                            .text_size(px(12.5))
                            .text_color(color)
                            .child(label),
                    )
                    .dropdown_menu(move |menu, _, _| {
                        Method::ALL.into_iter().fold(menu, |menu, m| {
                            let this = this.clone();
                            menu.item(
                                PopupMenuItem::new(m.as_str())
                                    .checked(Some(m) == method)
                                    .on_click(move |_, _, cx| {
                                        this.update(cx, |this, cx| this.set_method(m, cx)).ok();
                                    }),
                            )
                        })
                    }),
            )
            .child(div().flex_1().min_w_0().child(self.url_field.clone()))
            .child(Button::new("send").primary().label("Send").disabled(true))
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (message, actions): (&str, bool) = if self.conflict.is_some() {
            ("Changed on disk since you started editing.", true)
        } else if self.missing {
            ("The file is gone from disk.", false)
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
                        Button::new("reload-from-disk")
                            .small()
                            .label("Load from disk")
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.revert(window, cx);
                            })),
                    )
                    .child(
                        Button::new("keep-mine")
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

    fn count(&self, section: Section) -> usize {
        let r = &self.draft;
        match section {
            Section::Params => r.query.len() + r.path_params.len(),
            Section::Headers => r.headers.len(),
            Section::Vars => r.vars_pre_request.len() + r.vars_post_response.len(),
            Section::Body | Section::Auth | Section::Docs => 0,
        }
    }

    fn render_sections(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = Section::ALL
            .iter()
            .position(|s| *s == self.section)
            .unwrap_or(0);
        let this = cx.entity().downgrade();
        TabBar::new("sections")
            .underline()
            .px_3()
            .selected_index(selected)
            .children(Section::ALL.map(|s| {
                let count = self.count(s);
                let label: SharedString = if count > 0 {
                    format!("{} {count}", s.label()).into()
                } else {
                    s.label().into()
                };
                Tab::new().label(label)
            }))
            .on_click(move |ix, _, cx| {
                this.update(cx, |this, cx| {
                    this.section = Section::ALL[*ix];
                    cx.notify();
                })
                .ok();
            })
    }

    fn render_section(&self, _: &mut Context<Self>) -> AnyElement {
        let r = &self.draft;
        match self.section {
            Section::Params => {
                let mut parts = vec![self.table(List::Query)];
                if !r.path_params.is_empty() {
                    parts.push(self.table(List::Path));
                }
                tables(parts)
            }
            Section::Headers => tables(vec![self.table(List::Headers)]),
            Section::Vars => tables(vec![
                self.table(List::VarsBefore),
                self.table(List::VarsAfter),
            ]),
            Section::Body => self.body.clone().into_any_element(),
            Section::Auth => self.auth.clone().into_any_element(),
            Section::Docs => self.docs.clone().into_any_element(),
        }
    }
}

/// Requests compared as files store them: their position in the folder
/// isn't part of the file, and scripts of `.butter` requests live in files of
/// their own.
fn same_content(a: &Request, b: &Request) -> bool {
    let strip = |r: &Request| Request {
        seq: None,
        ..r.clone()
    };
    strip(a) == strip(b)
}

/// Tables, one under the other.
fn tables(parts: Vec<&Entity<KvTable>>) -> AnyElement {
    v_flex()
        .px_3()
        .pb_3()
        .gap_4()
        .children(parts.into_iter().cloned())
        .into_any_element()
}

impl Focusable for RequestView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RequestView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("request-view")
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_bar(cx))
            .children(self.render_banner(cx))
            .child(self.render_sections(cx))
            .child(
                div()
                    .id("section")
                    .flex_1()
                    .min_h_0()
                    .pt_2()
                    .overflow_y_scroll()
                    .child(self.render_section(cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_isnt_an_edit() {
        let a = Request {
            name: "A".to_owned(),
            seq: Some(1),
            ..Request::default()
        };
        let b = Request {
            seq: Some(4),
            ..a.clone()
        };
        assert!(same_content(&a, &b));
        let c = Request {
            url: "x".to_owned(),
            ..a.clone()
        };
        assert!(!same_content(&a, &c));
    }
}
