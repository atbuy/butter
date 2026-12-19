//! One open request: its method and URL, its sections, and its unsaved edits.
//!
//! The view keeps two copies of the request: as it is on disk, and as
//! edited. Saving writes the edited copy back through
//! [`RequestFile::set_request`], which changes only the lines that differ.

use std::path::{Path, PathBuf};

use butter_core::collection::RequestFile;
use butter_core::model::{Auth, Body, KeyValue, Method, Request};
use butter_core::url_params::{path_params_from_url, query_from_url, url_with_query};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::kv_table::{KvTable, KvTableEvent, Shape};
use crate::theme;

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
    /// One table per [`List`], in that order.
    tables: [Entity<KvTable>; 5],
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestViewEvent> for RequestView {}

impl RequestView {
    pub fn new(
        root: PathBuf,
        path: PathBuf,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
        let tables = List::ALL.map(|list| {
            let (shape, placeholders) = match list {
                List::Path => (Shape::FixedNames, ["Name", "Value"]),
                List::Headers => (Shape::Free, ["Header", "Value"]),
                _ => (Shape::Free, ["Name", "Value"]),
            };
            let pairs = list.of(&request).clone();
            let id = format!("{list:?}").to_lowercase();
            let title = match list {
                List::Query => "Query",
                List::Path => "Path",
                List::Headers => "",
                List::VarsBefore => "Before the request",
                List::VarsAfter => "From the response",
            };
            let table = cx.new(|cx| {
                let mut table = KvTable::new(id, shape, placeholders, &pairs, window, cx);
                table.set_title(title);
                table
            });
            subscriptions.push(cx.subscribe_in(
                &table,
                window,
                move |this, _, KvTableEvent::Changed, window, cx| {
                    this.table_edited(list, window, cx);
                },
            ));
            table
        });
        Self {
            root,
            path,
            saved: request.clone(),
            draft: request,
            conflict: None,
            missing: false,
            saving: false,
            section: Section::Params,
            url,
            tables,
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

    /// The file was renamed or moved.
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.path = path;
        cx.notify();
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
            .child(div().flex_1().min_w_0().child(Input::new(&self.url)))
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

    fn render_section(&self, cx: &mut Context<Self>) -> AnyElement {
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
            Section::Body => body_view(&r.body, cx),
            Section::Auth => auth_view(&r.auth, cx),
            Section::Docs => match &r.docs {
                Some(docs) => mono_block(docs, cx),
                None => empty("No docs", cx),
            },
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

fn pair_rows(title: &str, pairs: &[KeyValue], cx: &App) -> Vec<AnyElement> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let colors = theme::colors(cx);
    let mut rows = Vec::new();
    if !title.is_empty() {
        rows.push(
            div()
                .pt_2()
                .pb_1()
                .text_size(px(11.5))
                .font_semibold()
                .text_color(colors.text_secondary)
                .child(title.to_owned())
                .into_any_element(),
        );
    }
    for pair in pairs {
        rows.push(
            h_flex()
                .gap_3()
                .py_1()
                .when(!pair.enabled, |d| d.opacity(0.5))
                .child(
                    div()
                        .w(px(220.0))
                        .flex_none()
                        .truncate()
                        .child(pair.name.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .child(pair.value.clone()),
                )
                .into_any_element(),
        );
    }
    rows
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

fn list_or_empty(rows: Vec<AnyElement>, cx: &App) -> AnyElement {
    if rows.is_empty() {
        return empty("Nothing here yet", cx);
    }
    v_flex().px_3().children(rows).into_any_element()
}

fn empty(message: &str, cx: &App) -> AnyElement {
    div()
        .p_3()
        .text_color(theme::colors(cx).text_secondary)
        .child(message.to_owned())
        .into_any_element()
}

fn mono_block(text: &str, cx: &App) -> AnyElement {
    div()
        .id("section-text")
        .mx_3()
        .p_3()
        .rounded(cx.theme().radius)
        .bg(theme::colors(cx).field)
        .font_family("JetBrains Mono")
        .text_size(px(12.5))
        .overflow_y_scroll()
        .whitespace_normal()
        .children(
            text.lines()
                .map(|l| div().min_h(px(16.0)).child(l.to_owned())),
        )
        .into_any_element()
}

fn body_view(body: &Body, cx: &App) -> AnyElement {
    match body {
        Body::None => empty("No body", cx),
        Body::Json(t) | Body::Text(t) | Body::Xml(t) | Body::Sparql(t) => mono_block(t, cx),
        Body::GraphQl { query, variables } => {
            let mut text = query.clone();
            if !variables.is_empty() {
                text.push_str("\n\n");
                text.push_str(variables);
            }
            mono_block(&text, cx)
        }
        Body::Form(fields) => list_or_empty(pair_rows("", fields, cx), cx),
        Body::Multipart(parts) => {
            let pairs: Vec<KeyValue> = parts
                .iter()
                .map(|p| KeyValue {
                    name: p.name.clone(),
                    value: match &p.value {
                        butter_core::model::PartValue::Text(t) => t.clone(),
                        butter_core::model::PartValue::Files(f) => f
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", "),
                    },
                    enabled: p.enabled,
                })
                .collect();
            list_or_empty(pair_rows("", &pairs, cx), cx)
        }
        Body::File(files) => {
            let pairs: Vec<KeyValue> = files
                .iter()
                .map(|f| KeyValue {
                    name: f.content_type.clone().unwrap_or_default(),
                    value: f.path.display().to_string(),
                    enabled: f.enabled,
                })
                .collect();
            list_or_empty(pair_rows("", &pairs, cx), cx)
        }
        Body::Unknown(kind) => empty(&format!("Body type “{kind}”"), cx),
    }
}

fn auth_view(auth: &Auth, cx: &App) -> AnyElement {
    let masked = |s: &str| {
        if s.is_empty() {
            String::new()
        } else {
            "••••••".to_owned()
        }
    };
    let (kind, fields): (&str, Vec<(&str, String)>) = match auth {
        Auth::None => ("No auth", vec![]),
        Auth::Inherit => ("From the folder or collection", vec![]),
        Auth::Basic { username, password } => (
            "Basic",
            vec![
                ("Username", username.clone()),
                ("Password", masked(password)),
            ],
        ),
        Auth::Bearer { token } => ("Bearer token", vec![("Token", masked(token))]),
        Auth::ApiKey { key, value, .. } => (
            "API key",
            vec![("Key", key.clone()), ("Value", masked(value))],
        ),
        other => (auth_name(other), vec![]),
    };
    let pairs: Vec<KeyValue> = fields
        .into_iter()
        .map(|(k, v)| KeyValue::new(k, v))
        .collect();
    v_flex()
        .px_3()
        .gap_1()
        .child(div().font_medium().child(kind.to_owned()))
        .children(pair_rows("", &pairs, cx))
        .into_any_element()
}

fn auth_name(auth: &Auth) -> &'static str {
    match auth {
        Auth::Digest { .. } => "Digest",
        Auth::Ntlm { .. } => "NTLM",
        Auth::Wsse { .. } => "WSSE",
        Auth::AwsV4 { .. } => "AWS Signature v4",
        Auth::OAuth2 { .. } => "OAuth 2.0",
        _ => "Other",
    }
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
