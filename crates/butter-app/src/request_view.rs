//! One open request: its method and URL, its sections, and its unsaved edits.
//!
//! The view keeps two copies of the request: as it is on disk, and as
//! edited. Saving writes the edited copy back through
//! [`RequestFile::set_request`], which changes only the lines that differ.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use butter_core::collection::{Collection, FileError, RequestFile, parse_tags};
use butter_core::example::Draft;
use butter_core::history::{Entry, Limits, Store};
use butter_core::import;
use butter_core::model::{Auth, Body, ExampleRequest, KeyValue, Method, Request};
use butter_core::secret_check::{self, Known};
use butter_core::sending::{self, Owner, Part, Spot};
use butter_core::specification::{Elsewhere, Standing};
use butter_core::url_params::{
    path_params_from_url, query_as_sent, query_from_url, query_pairs, url_with_query,
};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Enter, InputEvent, InputState, Undo};
use gpui_component::menu::PopupMenuItem;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use tokio::task::JoinHandle;

use crate::actions::{self, LeaveEditor, RevertEditor, SendRequest};
use crate::auth_editor::{AuthEditor, AuthEditorEvent};
use crate::body_editor::{BodyEditor, BodyEditorEvent};
use crate::code_editor::CodeEditor;
use crate::docs_editor::{DocsEditor, DocsEditorEvent};
use crate::docs_reference::{Reference, ReferenceEvent};
use crate::engine::{self, Outcome, Sent};
use crate::example_dialogs::{self, Material};
use crate::flight::Earlier;
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::response_panel::{OtherEnvironment, ResponsePanel, ResponsePanelEvent, SentTo};
use crate::script_editor::{ScriptEditorEvent, ScriptTexts, ScriptsEditor, TestsEditor};
use crate::script_help::ScriptPlace;
use crate::session::{OpenSecrets, Session, SessionEvent};
use crate::sidebar::sentence;
use crate::theme;
use crate::together_view::LastTwo;
use crate::ui;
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
    Script,
    Tests,
    Docs,
}

impl Section {
    pub(crate) const ALL: [Section; 8] = [
        Section::Params,
        Section::Body,
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Script,
        Section::Tests,
        Section::Docs,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Section::Params => "Params",
            Section::Body => "Body",
            Section::Headers => "Headers",
            Section::Auth => "Auth",
            Section::Vars => "Vars",
            Section::Script => "Script",
            Section::Tests => "Tests",
            Section::Docs => "Docs",
        }
    }

    /// The section a request opens on: its query or path params when it has
    /// them, otherwise its body when it has one.
    fn first_for(request: &Request) -> Self {
        let has_params = !request.query.is_empty() || !request.path_params.is_empty();
        if !has_params && !matches!(request.body, Body::None) {
            Section::Body
        } else {
            Section::Params
        }
    }
}

/// A section's tab: its label with a count when it holds a list, or a dot
/// when it holds something that isn't counted.
pub(crate) fn section_tab(label: &str, count: usize, set: bool, cx: &App) -> Tab {
    if count > 0 {
        return ui::tab().label(format!("{label} {count}"));
    }
    let tab = ui::tab().label(label.to_owned());
    if !set {
        return tab;
    }
    tab.aria_label(format!("{label}, set")).suffix(
        div()
            .size(px(5.0))
            .rounded_full()
            .bg(theme::colors(cx).text_secondary),
    )
}

/// Whether a script or text field holds more than whitespace.
pub(crate) fn written(text: Option<&str>) -> bool {
    text.is_some_and(|t| !t.trim().is_empty())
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
    /// Compare the last two sends.
    Compare(Box<LastTwo>),
    /// The request was edited, saved, or replaced from disk: whether it has
    /// unsaved edits may have changed.
    Changed,
    /// The request was edited, so a preview tab should stay.
    Engaged,
    Notice(String),
    /// Open the example at this place in a tab.
    OpenExample(usize),
    /// The response was saved as the example at this place.
    ExampleSaved(usize),
    /// Show the collection's proxy setting.
    ShowProxySettings,
    /// Show what the API spec says of the operation it was sent to.
    ShowOperation(SentTo),
    /// Show a script or assertion of a folder or the collection, such as a
    /// failed test's.
    GoTo(Spot),
}

#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct RequestView {
    root: PathBuf,
    /// What the collection gives the request's variables.
    collection_vars: Arc<CollectionVars>,
    /// The chosen environment and captured values, shared by the
    /// collection's requests.
    session: Entity<Session>,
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
    /// Why the file can't be edited in place, when it can't.
    read_only: Option<String>,
    saving: bool,
    section: Section,
    url: Entity<InputState>,
    url_field: Entity<VarInput>,
    /// One table per [`List`], in that order.
    tables: [Entity<KvTable>; 5],
    body: Entity<BodyEditor>,
    auth: Entity<AuthEditor>,
    docs: Entity<DocsEditor>,
    /// What the request takes and answers with, once Docs was shown.
    reference: Option<(Entity<Reference>, Subscription)>,
    docs_scroll: ScrollHandle,
    docs_focus: FocusHandle,
    /// The tags, as typed: separated by commas or spaces.
    tags: Entity<InputState>,
    scripts: Entity<ScriptsEditor>,
    tests: Entity<TestsEditor>,
    response: Entity<ResponsePanel>,
    /// The last send that got a response, and the one before it here.
    latest: Option<Earlier>,
    before: Option<Earlier>,
    /// The request the last response answers, as written when it was sent.
    answered: Option<Request>,
    /// An example being made from the response.
    making_example: Task<()>,
    /// The send before being read from the history.
    reading_last: Task<()>,
    /// The response being compared with other environments.
    looking_elsewhere: Task<()>,
    /// Whether the specs may have changed since it last was.
    specs_changed: bool,
    /// The send under way, and how to cancel it and stop its scripts.
    sending: Option<(Task<()>, tokio::task::AbortHandle, Arc<AtomicBool>)>,
    /// Shows the sending bar once a send has run a moment; true once it has.
    reveal: Option<Task<()>>,
    sending_bar: bool,
    /// Counts the sends, so each one's bar starts its sweep afresh.
    sends: u64,
    /// The request before a cURL command was pasted, and as the paste left
    /// it: Undo puts the first back while nothing else has changed.
    pasted: Option<(Request, Request)>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<RequestViewEvent> for RequestView {}

/// A send under way: what the history keeps of it, which is the request as
/// it was when it started, edits and all, and how to stop it.
pub(crate) struct Started {
    pub(crate) path: PathBuf,
    request: Request,
    pub(crate) environment: Option<String>,
    pub(crate) stop: Arc<AtomicBool>,
}

impl Started {
    pub(crate) fn of(job: &engine::Job) -> Self {
        Self {
            path: job.path.clone(),
            request: job.request.clone(),
            environment: job.environment.clone(),
            stop: Arc::clone(&job.cancel),
        }
    }

    /// Keeps the finished send in the history, and what it set for the
    /// sends after.
    pub(crate) fn finish(self, sent: &Arc<Sent>, session: &mut Session, cx: &mut Context<Session>) {
        session.remember(&sent.report, self.environment.as_deref(), cx);
        session.record(
            self.path,
            self.request,
            self.environment,
            Arc::clone(sent),
            cx,
        );
    }
}

/// Where the send before is.
enum Last {
    Here(Earlier),
    /// The history entry with this id.
    Kept(String, Store),
}

/// The environments the response in `latest` can be compared with, and how
/// it compares with those `chosen`, unless that is what is `shown`.
fn elsewhere(
    collection: &Collection,
    path: &Path,
    request: &Request,
    latest: &Earlier,
    chosen: &[String],
    shown: Option<Vec<Elsewhere>>,
) -> (Vec<OtherEnvironment>, Option<Vec<Elsewhere>>) {
    let is_chosen = |name: &str| chosen.iter().any(|c| c.eq_ignore_ascii_case(name));
    let others = crate::api_spec::others(collection, latest.environment.as_deref());
    let (Some(others), Outcome::Response(exchange)) = (others, &latest.sent.outcome) else {
        return (Vec::new(), Some(Vec::new()));
    };
    let offered: Vec<OtherEnvironment> = others
        .standing(path)
        .into_iter()
        .map(|(name, standing)| OtherEnvironment {
            name: name.to_owned(),
            color: collection.environment(name).and_then(crate::env_color::of),
            standing,
            chosen: is_chosen(name),
        })
        .collect();
    let wanted: Vec<(&str, Option<&str>)> = offered
        .iter()
        .filter_map(|other| match &other.standing {
            Standing::Here(version) if other.chosen => Some((&*other.name, version.as_deref())),
            _ => None,
        })
        .collect();
    let same = shown.is_some_and(|shown| {
        let shown = shown.iter();
        let shown = shown.map(|one| (&*one.environment, one.version.as_deref()));
        shown.eq(wanted)
    });
    let compared = (!same)
        .then(|| others.check_with(is_chosen, path, request, exchange, &latest.sent.secrets));
    (offered, compared)
}

fn millis(time: SystemTime) -> u64 {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

fn from_history(entry: Entry) -> Earlier {
    let cut = entry.body_was_cut(&Limits::default());
    let duration = Duration::from_millis(entry.summary.duration_ms);
    let ended = entry.summary.sent_at();
    Earlier {
        environment: entry.summary.environment.clone(),
        started: ended.checked_sub(duration).unwrap_or(ended),
        sent: Arc::new(Sent::from_history(entry)),
        kept: true,
        cut,
    }
}

impl RequestView {
    #[allow(
        clippy::too_many_lines,
        reason = "one view's fields, each wired to its editor"
    )]
    pub fn new(
        collection_vars: Arc<CollectionVars>,
        session: Entity<Session>,
        path: PathBuf,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let request = with_url_query(request);
        let root = collection_vars.root().to_path_buf();
        let scope = cx.new(|cx| {
            let session = session.read(cx);
            VarScope::new(
                Arc::clone(&collection_vars),
                &path,
                &request,
                session.environment(),
                session.captured(),
            )
        });
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter a URL")
                .default_value(request.url.clone())
        });
        let mut subscriptions = vec![
            cx.subscribe_in(&url, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let url = input.read(cx).value().to_string();
                    this.url_edited(url, window, cx);
                }
            }),
            cx.observe(&session, |this, _, cx| {
                this.update_scope(cx);
                this.update_has_last(cx);
            }),
        ];
        let url_field = Self::make_url_field(&url, &scope, window, cx);
        let tables = List::ALL.map(|list| {
            let (table, subscription) = Self::make_table(list, &request, &scope, window, cx);
            subscriptions.push(subscription);
            table
        });
        let (body, subscription) = Self::make_body(&root, &request, &scope, window, cx);
        subscriptions.push(subscription);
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
        let docs = cx.new(|_| DocsEditor::new(folder, request.docs.clone()).inline());
        subscriptions.push(cx.subscribe_in(
            &docs,
            window,
            |this, docs, DocsEditorEvent::Changed, _, cx| {
                this.draft.docs = docs.read(cx).docs().map(str::to_owned);
                Self::edited(cx);
            },
        ));
        let tags = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("smoke, orders")
                .default_value(request.tags.join(", "))
        });
        subscriptions.push(cx.subscribe_in(&tags, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                let tags = parse_tags(&input.read(cx).value());
                if tags != this.draft.tags {
                    this.draft.tags = tags;
                    Self::edited(cx);
                }
            }
        }));
        let python =
            session.read(cx).collection().format == butter_core::collection::Format::Butter;
        let place = ScriptPlace {
            session: session.downgrade(),
            scope: scope.clone(),
            stem: root.join(&path).with_extension(""),
        };
        let (scripts, tests) =
            Self::make_script_editors(&request, python, &place, &mut subscriptions, window, cx);
        let response = cx.new(|_| ResponsePanel::new().leading_to_spec());
        let format = session.read(cx).response_format(&path);
        response.update(cx, |panel, cx| panel.set_format(format, cx));
        subscriptions.push(cx.subscribe_in(&response, window, Self::on_response_event));
        // Another environment was ticked, or its spec was synced.
        subscriptions.push(cx.observe(&session, |this, _, cx| this.look_elsewhere(cx)));
        subscriptions.push(cx.subscribe(&session, |this, _, event, cx| {
            if matches!(event, SessionEvent::SpecsRead) {
                this.specs_changed = true;
                this.look_elsewhere(cx);
            }
        }));
        let section = Section::first_for(&request);
        Self {
            root,
            collection_vars,
            session,
            scope,
            path,
            saved: request.clone(),
            draft: request,
            conflict: None,
            missing: false,
            read_only: None,
            saving: false,
            section,
            url,
            url_field,
            tables,
            body,
            auth,
            docs,
            reference: None,
            docs_scroll: ScrollHandle::new(),
            docs_focus: cx.focus_handle().tab_stop(true),
            tags,
            scripts,
            tests,
            response,
            latest: None,
            before: None,
            answered: None,
            making_example: Task::ready(()),
            reading_last: Task::ready(()),
            looking_elsewhere: Task::ready(()),
            specs_changed: false,
            sending: None,
            reveal: None,
            sending_bar: false,
            sends: 0,
            pasted: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// The Script and Tests sections' editors.
    /// The Script and Tests sections' editors. With `python`, the
    /// collection can hold Python scripts.
    fn make_script_editors(
        request: &Request,
        python: bool,
        place: &ScriptPlace,
        subscriptions: &mut Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<ScriptsEditor>, Entity<TestsEditor>) {
        let scripts = cx
            .new(|cx| ScriptsEditor::new(&script_texts(request), python, Some(place), window, cx));
        subscriptions.push(cx.subscribe(
            &scripts,
            |this, scripts, ScriptEditorEvent::Changed, cx| {
                if let Some(texts) = scripts.update(cx, |s, cx| s.take_changed(cx)) {
                    set_script_texts(&mut this.draft, texts);
                    Self::edited(cx);
                }
            },
        ));
        let tests = cx.new(|cx| {
            TestsEditor::new(
                "assertions",
                Some(&request.assertions),
                request.tests.as_deref(),
                python,
                request.python.tests.as_deref(),
                Some(place),
                window,
                cx,
            )
        });
        subscriptions.push(
            cx.subscribe(&tests, |this, tests, ScriptEditorEvent::Changed, cx| {
                if let Some(change) = tests.update(cx, |t, cx| t.take_changed(cx)) {
                    if let Some(assertions) = change.assertions {
                        this.draft.assertions = assertions;
                    }
                    this.draft.tests = change.tests;
                    this.draft.python.tests = change.python;
                    Self::edited(cx);
                }
            }),
        );
        (scripts, tests)
    }

    /// The body editor. A GraphQL body makes a GraphQL request.
    fn make_body(
        root: &Path,
        request: &Request,
        scope: &Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<BodyEditor>, Subscription) {
        let body = cx.new(|cx| {
            BodyEditor::new(
                root.to_path_buf(),
                request.body.clone(),
                scope.clone(),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &body,
            window,
            |this, body, BodyEditorEvent::Changed, _, cx| {
                this.draft.body = body.read(cx).body().clone();
                this.draft.kind = if matches!(this.draft.body, Body::GraphQl { .. }) {
                    butter_core::model::RequestKind::GraphQl
                } else {
                    butter_core::model::RequestKind::Http
                };
                Self::edited(cx);
            },
        );
        (body, subscription)
    }

    /// The URL field. A pasted cURL command fills the whole request.
    fn make_url_field(
        url: &Entity<InputState>,
        scope: &Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<VarInput> {
        let this = cx.weak_entity();
        cx.new(|cx| {
            VarInput::new(url.clone(), Some(scope.clone()), window, cx).on_paste(
                move |item, window, cx| {
                    let Some(text) = item.text() else {
                        return false;
                    };
                    if !matches!(import::detect(&text), Some(import::Source::Curl(_))) {
                        return false;
                    }
                    this.update(cx, |this, cx| this.paste_curl(&text, window, cx))
                        .is_ok()
                },
            )
        })
    }

    /// A certificate trusted, or checks skipped, from the response: kept
    /// for the collection on this machine, then the request is sent again.
    fn on_response_event(
        &mut self,
        _: &Entity<ResponsePanel>,
        event: &ResponsePanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, ResponsePanelEvent::ShowProxySettings) {
            cx.emit(RequestViewEvent::ShowProxySettings);
            return;
        }
        if let ResponsePanelEvent::ShowOperation(sent) = event {
            cx.emit(RequestViewEvent::ShowOperation(sent.clone()));
            return;
        }
        if let ResponsePanelEvent::FormatChosen(format) = event {
            let (path, format) = (self.path.clone(), *format);
            self.session
                .update(cx, |session, _| session.set_response_format(path, format));
            return;
        }
        if let ResponsePanelEvent::CheckElsewhere { environment, check } = event {
            let path = self.path.clone();
            // What is shown follows the session.
            let kept = self.session.update(cx, |session, cx| {
                session.change_local(
                    |local| local.set_also_checks(&path, environment, *check),
                    cx,
                )
            });
            if let Err(message) = kept {
                cx.emit(RequestViewEvent::Notice(message));
            }
            return;
        }
        if matches!(event, ResponsePanelEvent::CompareWithLast) {
            self.compare_with_last(cx);
            return;
        }
        if matches!(event, ResponsePanelEvent::SaveAsExample) {
            self.save_as_example(window, cx);
            return;
        }
        if let ResponsePanelEvent::GoTo(location) = event {
            match sending::locate(&self.root, location) {
                Some(spot) if spot.owner == Owner::Request(self.path.clone()) => {
                    self.go_to(&spot, window, cx);
                }
                Some(spot) => cx.emit(RequestViewEvent::GoTo(spot)),
                None => cx.emit(RequestViewEvent::Notice(format!(
                    "{location} is no longer in a script"
                ))),
            }
            return;
        }
        if let ResponsePanelEvent::AddClientCertificate(server) = event {
            // Sent again once the certificate is set.
            let this = cx.entity().downgrade();
            crate::client_certificate_form::open_dialog(
                self.session.clone(),
                Some(server),
                window,
                cx,
                move |_, window, cx| {
                    this.update(cx, |this, cx| this.request_send(window, cx))
                        .ok();
                },
            );
            return;
        }
        let kept = self.session.update(cx, |session, cx| match event {
            ResponsePanelEvent::TrustCertificate(certificate) => {
                session.trust_certificate(certificate, cx)
            }
            ResponsePanelEvent::SkipChecks(server) => session.skip_certificate_checks(server, cx),
            ResponsePanelEvent::AddClientCertificate(_)
            | ResponsePanelEvent::ShowProxySettings
            | ResponsePanelEvent::CheckElsewhere { .. }
            | ResponsePanelEvent::CompareWithLast
            | ResponsePanelEvent::SaveAsExample
            | ResponsePanelEvent::FormatChosen(_)
            | ResponsePanelEvent::ShowOperation(_)
            | ResponsePanelEvent::GoTo(_) => Ok(()),
        });
        match kept {
            Ok(()) => self.request_send(window, cx),
            Err(message) => cx.emit(RequestViewEvent::Notice(message)),
        }
    }

    /// Sends the request, first asking when the chosen environment wants
    /// that.
    pub fn request_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        if self
            .session
            .read(cx)
            .asks_about_python(&self.path, &self.draft)
        {
            let this = cx.entity().downgrade();
            crate::python_prompt::ask(&self.session, window, cx, move |window, cx| {
                this.update(cx, |this, cx| this.request_send(window, cx))
                    .ok();
            });
            return;
        }
        let session = self.session.read(cx);
        if let Some(environment) = session.environment().filter(|e| session.is_locked(e)) {
            let environment = environment.to_owned();
            let this = cx.entity().downgrade();
            crate::protect_dialog::unlock(&self.session, environment, window, cx, {
                move |window, cx| {
                    this.update(cx, |this, cx| this.request_send(window, cx))
                        .ok();
                }
            });
            return;
        }
        let Some(environment) = session
            .environment()
            .filter(|e| session.asks_to_send(e, [self.draft.method]))
            .map(str::to_owned)
        else {
            self.send(cx);
            return;
        };
        let method = self.draft.method.map_or("GET", Method::as_str);
        let target = format!("{method} {}", self.scope.read(cx).preview(&self.draft.url));
        let name = self.draft.name.clone();
        let this = cx.entity().downgrade();
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let this = this.clone();
            let secondary = theme::colors(cx).text_secondary;
            alert
                .title(format!("Send “{name}” with {environment}?"))
                .description(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(secondary)
                        .truncate()
                        .child(target.clone()),
                )
                .width(ui::dialog::FORM)
                .footer(ui::dialog::buttons(ui::dialog::ok("Send", focus), cx))
                .on_ok(move |_, _, cx| {
                    this.update(cx, RequestView::send).ok();
                    true
                })
        });
    }

    /// Sends the request as edited, saved or not, without asking.
    pub fn send(&mut self, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        let job = self.job(cx);
        let started = Started::of(&job);
        self.follow(engine::send(job), started, cx);
    }

    /// What sending the request as it is now needs.
    fn job(&self, cx: &App) -> engine::Job {
        self.session.read(cx).job(&self.path, self.draft.clone())
    }

    /// Shows a send that just started, and its response when it comes.
    fn follow(&mut self, handle: JoinHandle<Sent>, started: Started, cx: &mut Context<Self>) {
        let stop = Arc::clone(&started.stop);
        let (environment, at) = (started.environment.clone(), SystemTime::now());
        let request = started.request.clone();
        let abort = handle.abort_handle();
        self.response.update(cx, ResponsePanel::set_sending);
        let task = cx.spawn(async move |this, cx| {
            let result = handle.await;
            this.update(cx, |this, cx| {
                this.sending = None;
                let sent = match result {
                    Ok(sent) => sent,
                    Err(err) if err.is_cancelled() => return,
                    Err(err) => Sent::not_prepared(format!("Sending stopped unexpectedly: {err}")),
                };
                let sent = Arc::new(sent);
                this.session
                    .update(cx, |session, cx| started.finish(&sent, session, cx));
                if matches!(sent.outcome, Outcome::Response(_)) {
                    let latest = Earlier {
                        sent: Arc::clone(&sent),
                        environment,
                        started: at,
                        kept: false,
                        cut: false,
                    };
                    this.before = this.latest.replace(latest);
                    this.answered = Some(request);
                    this.update_has_last(cx);
                }
                this.response.update(cx, |r, cx| r.set_shared(sent, cx));
                this.look_elsewhere(cx);
                cx.notify();
            })
            .ok();
        });
        self.sending = Some((task, abort, stop));
        self.sends += 1;
        self.sending_bar = false;
        self.reveal = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(ui::motion::SENDING_DELAY)
                .await;
            this.update(cx, |this, cx| {
                if this.sending.is_some() {
                    this.sending_bar = true;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Finds out which other environments the response can be compared with,
    /// and compares it with those chosen, off the UI thread. Nothing is sent.
    fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        let panel = self.response.read(cx);
        let Some((request, latest)) = self.answered.clone().zip(self.latest.clone()) else {
            return;
        };
        if panel.exchange().is_none() {
            return;
        }
        // What is shown stays while it is about the same specs.
        let shown = (!self.specs_changed).then(|| panel.elsewhere().to_vec());
        let session = self.session.read(cx);
        let checks = session.local().checks_responses();
        let chosen = session.local().also_checks(&self.path).to_vec();
        let collection = Arc::clone(session.collection());
        let path = self.path.clone();
        self.looking_elsewhere = cx.spawn(async move |this, cx| {
            let work = cx.background_spawn(async move {
                if !checks {
                    return (Vec::new(), Some(Vec::new()));
                }
                elsewhere(&collection, &path, &request, &latest, &chosen, shown)
            });
            let (others, compared) = work.await;
            this.update(cx, |this, cx| {
                this.specs_changed = false;
                this.response.update(cx, |panel, cx| {
                    panel.set_other_environments(others, cx);
                    if let Some(compared) = compared {
                        panel.set_elsewhere(compared, cx);
                    }
                });
            })
            .ok();
        });
    }

    /// The send before the one whose response is shown.
    fn last(&self, cx: &App) -> Option<Last> {
        let latest = millis(self.latest.as_ref()?.started);
        let since = self.before.as_ref().map(|before| millis(before.started));
        let session = self.session.read(cx);
        // Kept as each ended: what was sent before this one started.
        let mut kept = session
            .history()
            .iter()
            .filter(|s| s.status.is_some() && s.time <= latest && Path::new(&s.path) == self.path);
        let newest = kept.next();
        if let Some((before, since)) = self.before.as_ref().zip(since) {
            // Its own entry is the only one since then, unless the request
            // was sent from elsewhere too.
            if kept.next().is_none_or(|second| second.time < since)
                || newest.is_none_or(|newest| newest.time < since)
            {
                return Some(Last::Here(before.clone()));
            }
        }
        let store = session.history_store()?.clone();
        Some(Last::Kept(newest?.id.clone(), store))
    }

    fn update_has_last(&self, cx: &mut Context<Self>) {
        let has_last = self.last(cx).is_some();
        self.response
            .update(cx, |r, cx| r.set_has_last(has_last, cx));
    }

    /// Compares the response shown with the one of the send before, read
    /// from the history when it wasn't sent from here.
    pub fn compare_with_last(&mut self, cx: &mut Context<Self>) {
        let Some((last, latest)) = self.last(cx).zip(self.latest.clone()) else {
            return;
        };
        if self.response.read(cx).exchange().is_none() {
            return;
        }
        let (path, name) = (self.path.clone(), self.draft.name.clone());
        let two = move |earlier| {
            RequestViewEvent::Compare(Box::new(LastTwo {
                path,
                name,
                earlier,
                latest,
            }))
        };
        match last {
            Last::Here(before) => cx.emit(two(before)),
            Last::Kept(id, store) => {
                self.reading_last = cx.spawn(async move |this, cx| {
                    let entry = cx.background_spawn(async move { store.load(&id) }).await;
                    this.update(cx, |_, cx| match entry {
                        Ok(entry) => cx.emit(two(from_history(entry))),
                        Err(err) => cx.emit(RequestViewEvent::Notice(format!(
                            "Couldn't read the last send from the history: {err}"
                        ))),
                    })
                    .ok();
                });
            }
        }
    }

    /// Asks for a name and keeps the response shown as an example of the
    /// request it answered. What is secret is looked for first, off the UI
    /// thread: the keyring may take a moment.
    pub fn save_as_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.response.read(cx).can_save_example() {
            return;
        }
        let Some((request, latest)) = self.answered.clone().zip(self.latest.as_ref()) else {
            return;
        };
        let sent = Arc::clone(&latest.sent);
        let (root, path) = (self.root.clone(), self.path.clone());
        let session = self.session.read(cx);
        let (open_secrets, collection) = (session.open_secrets(), session.collection().clone());
        self.making_example = cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move {
                    let known = known_secrets(&collection, open_secrets);
                    let Outcome::Response(exchange) = &sent.outcome else {
                        return Ok(None);
                    };
                    let draft = Draft::new(&request, exchange.response(), &known, &sent.secrets);
                    let all = RequestFile::open(root.join(&path))?.examples()?;
                    Ok::<_, FileError>(Some(Material {
                        names: all.into_iter().map(|e| e.name).collect(),
                        root,
                        request: path,
                        draft,
                    }))
                })
                .await;
            this.update_in(cx, |_, window, cx| match made {
                Ok(Some(material)) => {
                    let this = cx.entity().downgrade();
                    example_dialogs::save(material, window, cx, move |index, _, cx| {
                        this.update(cx, |this, cx| {
                            this.response
                                .update(cx, |r, cx| r.show_note("Example saved", cx));
                            cx.emit(RequestViewEvent::ExampleSaved(index));
                        })
                        .ok();
                    });
                }
                Ok(None) => {}
                Err(err) => cx.emit(RequestViewEvent::Notice(sentence(&err.to_string()))),
            })
            .ok();
        });
    }

    /// Puts an example's request in the editor, as unsaved edits. What
    /// examples don't hold, such as auth and scripts, stays.
    pub fn use_example(
        &mut self,
        example: ExampleRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = Request {
            method: example.method,
            url: example.url,
            query: example.query,
            path_params: example.path_params,
            headers: example.headers,
            body: example.body,
            ..self.draft.clone()
        };
        self.restore(request, window, cx);
    }

    /// Stops the send under way.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some((_, abort, stop)) = self.sending.take() {
            stop.store(true, Ordering::Relaxed);
            abort.abort();
            self.response.update(cx, ResponsePanel::set_cancelled);
            cx.notify();
        }
    }

    /// Whether the request is on its way.
    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }

    #[cfg(test)]
    pub fn shows_sending_bar(&self) -> bool {
        self.sending.is_some() && self.sending_bar
    }

    pub fn response(&self) -> Entity<ResponsePanel> {
        self.response.clone()
    }

    #[cfg(test)]
    pub fn url_input(&self) -> Entity<InputState> {
        self.url.clone()
    }

    #[cfg(test)]
    pub fn tags_input(&self) -> Entity<InputState> {
        self.tags.clone()
    }

    #[cfg(test)]
    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    #[cfg(test)]
    pub fn table_for_test(&self, ix: usize) -> Entity<KvTable> {
        self.tables[ix].clone()
    }

    pub fn show_section(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        if section == Section::Docs && self.reference.is_none() {
            let view = cx.entity();
            let (root, path) = (self.root.clone(), self.path.clone());
            let draft = &self.draft;
            let reference = cx.new(|cx| Reference::new(root, path, draft, &view, cx));
            let subscription = cx.subscribe(&reference, |_, _, event, cx| {
                cx.emit(match event {
                    ReferenceEvent::OpenExample(index) => RequestViewEvent::OpenExample(*index),
                    ReferenceEvent::Notice(text) => RequestViewEvent::Notice(text.clone()),
                });
            });
            self.reference = Some((reference, subscription));
        }
        cx.notify();
    }

    /// The files were read again: the examples may have changed.
    pub fn read_examples(&self, cx: &mut Context<Self>) {
        if let Some((reference, _)) = &self.reference {
            reference.update(cx, Reference::read_examples);
        }
    }

    #[cfg(test)]
    pub fn reference(&self) -> Option<Entity<Reference>> {
        self.reference.as_ref().map(|(r, _)| r.clone())
    }

    #[cfg(test)]
    pub fn docs_focus(&self) -> FocusHandle {
        self.docs_focus.clone()
    }

    #[cfg(test)]
    pub fn docs_offset(&self) -> gpui::Pixels {
        self.docs_scroll.offset().y
    }

    #[cfg(test)]
    pub fn table_named(&self, name: &str) -> Entity<KvTable> {
        let ix = List::ALL.iter().position(|l| format!("{l:?}") == name);
        self.tables[ix.unwrap()].clone()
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
    pub fn script_editors(&self) -> (Entity<ScriptsEditor>, Entity<TestsEditor>) {
        (self.scripts.clone(), self.tests.clone())
    }

    pub fn section(&self) -> Section {
        self.section
    }

    /// The request as edited, saved or not.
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
            List::Path => Options::new(Shape::FixedNames, ["Name", "Value"]).descriptions(),
            List::Query => Options::new(Shape::Free, ["Name", "Value"]).descriptions(),
            List::Headers => Options::new(Shape::Free, ["Header", "Value"])
                .headers()
                .descriptions(),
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

    /// Shows a script at a line, or an assertion, of this request.
    pub fn go_to(&mut self, spot: &Spot, window: &mut Window, cx: &mut Context<Self>) {
        self.section = match spot.part {
            Part::PreRequest | Part::PostResponse => Section::Script,
            Part::Tests | Part::Assertions => Section::Tests,
        };
        cx.notify();
        let line = spot.line;
        match spot.part {
            Part::PreRequest | Part::PostResponse => {
                let post = spot.part == Part::PostResponse;
                self.scripts
                    .update(cx, |e, cx| e.go_to(post, spot.python, line, window, cx));
            }
            Part::Tests => self
                .tests
                .update(cx, |e, cx| e.go_to_line(spot.python, line, window, cx)),
            Part::Assertions => self
                .tests
                .update(cx, |e, cx| e.go_to_assertion(line, window, cx)),
        }
    }

    /// Puts the caret in the URL, with the URL selected to type over.
    /// The last send since the request was opened.
    pub fn latest(&self) -> Option<&Earlier> {
        self.latest.as_ref()
    }

    /// Whether the body can be reformatted.
    pub fn can_format_body(&self, cx: &App) -> bool {
        self.body.read(cx).can_format()
    }

    /// Shows the body and reformats it.
    pub fn format_body(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Body, cx);
        self.body.update(cx, |body, cx| body.format(window, cx));
    }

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
        let session = self.session.read(cx);
        let scope = VarScope::new(
            Arc::clone(&self.collection_vars),
            &self.path,
            &self.draft,
            session.environment(),
            session.captured(),
        );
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
        self.saved.name.clone_from(&request.name);
        let request = with_url_query(request.clone());
        if same_content(&request, &self.saved) {
            cx.notify();
            return;
        }
        if self.is_dirty() {
            self.conflict = Some(request);
        } else {
            self.replace(request, window, cx);
        }
        cx.emit(RequestViewEvent::Changed);
        cx.notify();
    }

    /// Notes whether the file can be edited in place, and why not.
    pub fn set_read_only(&mut self, reason: Option<String>, cx: &mut Context<Self>) {
        if self.read_only != reason {
            self.read_only = reason;
            cx.notify();
        }
    }

    /// The file is gone from disk, but there are unsaved edits worth keeping.
    pub fn set_missing(&mut self, cx: &mut Context<Self>) {
        self.missing = true;
        cx.notify();
    }

    /// Puts `request`, as it was sent earlier, in the editor. What the
    /// history doesn't keep (the name, the place in the folder, scripts and
    /// tests) stays as it is; saving writes the rest.
    pub fn restore(&mut self, mut request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let current = &self.draft;
        // What was sent doesn't say what its parameters are for.
        for (now, sent) in [
            (&current.query, &mut request.query),
            (&current.path_params, &mut request.path_params),
            (&current.headers, &mut request.headers),
        ] {
            KeyValue::keep_about(now, sent);
        }
        if let (Body::Form(now), Body::Form(sent)) = (&current.body, &mut request.body) {
            KeyValue::keep_about(now, sent);
        }
        let kind = if matches!(request.body, Body::GraphQl { .. }) {
            butter_core::model::RequestKind::GraphQl
        } else {
            butter_core::model::RequestKind::Http
        };
        self.draft = with_url_query(Request {
            name: current.name.clone(),
            seq: current.seq,
            kind,
            script_pre_request: current.script_pre_request.clone(),
            script_post_response: current.script_post_response.clone(),
            tests: current.tests.clone(),
            python: current.python.clone(),
            ..request
        });
        self.show_draft(window, cx);
        cx.emit(RequestViewEvent::Changed);
        cx.notify();
    }

    /// Fills the request from a pasted cURL command: method, URL, headers,
    /// body and auth. The name, its place, scripts, variables and docs stay.
    /// With several commands, the first is used.
    pub fn paste_curl(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let imported = match import::curl::read(text) {
            Ok(imported) => imported,
            Err(err) => {
                cx.emit(RequestViewEvent::Notice(format!(
                    "Can't use the cURL command: {err}"
                )));
                return;
            }
        };
        let count = imported.requests().count();
        let Some(request) = imported.requests().next().cloned() else {
            return;
        };
        let before = self.draft.clone();
        self.draft = Request {
            kind: request.kind,
            method: request.method,
            path_params: path_params_from_url(&[], &request.url),
            query: request.query,
            url: request.url,
            headers: request.headers,
            body: request.body,
            auth: request.auth,
            ..before.clone()
        };
        self.pasted = Some((before, self.draft.clone()));
        self.show_draft(window, cx);
        let mut notice = "Filled from the cURL command.".to_owned();
        if count > 1 {
            let _ = write!(notice, " It has {count} requests; the first is used.");
        }
        if let Some(lost) = imported
            .report
            .notes()
            .into_iter()
            .find(|n| n.level == import::Level::Lost)
        {
            let _ = write!(notice, " Not imported: {}", lost.message);
        }
        cx.emit(RequestViewEvent::Notice(notice));
        Self::edited(cx);
    }

    /// Undo right after pasting a cURL command puts the request back as it
    /// was. Returns whether it did.
    fn undo_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((before, after)) = self.pasted.take() else {
            return false;
        };
        if self.draft != after {
            return false;
        }
        self.draft = before;
        self.show_draft(window, cx);
        Self::edited(cx);
        true
    }

    fn replace(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        self.saved = request.clone();
        self.draft = request;
        self.conflict = None;
        self.show_draft(window, cx);
    }

    /// Shows the draft in every field.
    fn show_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        // Left alone while it reads as the same tags, so typing isn't undone.
        if parse_tags(&self.tags.read(cx).value()) != self.draft.tags {
            let text = self.draft.tags.join(", ");
            self.tags
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let r = &self.draft;
        let (scripts, tests, python_tests, assertions) = (
            script_texts(r),
            r.tests.clone(),
            r.python.tests.clone(),
            r.assertions.clone(),
        );
        self.scripts
            .update(cx, |e, cx| e.set_scripts(&scripts, window, cx));
        self.tests.update(cx, |e, cx| {
            e.set_tests(
                &assertions,
                tests.as_deref(),
                python_tests.as_deref(),
                window,
                cx,
            );
        });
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

    /// Puts back the saved body, docs or script, whichever is being edited.
    fn revert_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let has_focus = |editor: &Entity<CodeEditor>, cx: &App| {
            editor.read(cx).focus_handle(cx).is_focused(window)
        };
        let script_editors = self.scripts.read(cx).editors();
        let test_editors = self.tests.read(cx).editors();
        if let Some(focused) = script_editors.iter().position(|e| has_focus(e, cx)) {
            let saved = script_texts(&self.saved);
            let mut texts = script_texts(&self.draft);
            match focused {
                0 => texts.pre = saved.pre,
                1 => texts.post = saved.post,
                2 => texts.python_pre = saved.python_pre,
                _ => texts.python_post = saved.python_post,
            }
            set_script_texts(&mut self.draft, texts.clone());
            self.scripts
                .update(cx, |e, cx| e.set_scripts(&texts, window, cx));
        } else if let Some(focused) = test_editors.iter().position(|e| has_focus(e, cx)) {
            if focused == 0 {
                self.draft.tests.clone_from(&self.saved.tests);
            } else {
                self.draft.python.tests.clone_from(&self.saved.python.tests);
            }
            let (tests, python) = (self.draft.tests.clone(), self.draft.python.tests.clone());
            let assertions = self.draft.assertions.clone();
            self.tests.update(cx, |e, cx| {
                e.set_tests(&assertions, tests.as_deref(), python.as_deref(), window, cx);
            });
        } else if self
            .body
            .read(cx)
            .editors()
            .iter()
            .any(|e| has_focus(e, cx))
        {
            let body = self.saved.body.clone();
            self.draft.body = body.clone();
            self.draft.kind = self.saved.kind;
            self.body.update(cx, |e, cx| e.set_body(&body, window, cx));
        } else if self
            .docs
            .read(cx)
            .editor()
            .is_some_and(|e| has_focus(&e, cx))
        {
            let docs = self.saved.docs.clone();
            self.draft.docs.clone_from(&docs);
            self.docs
                .update(cx, |e, cx| e.set_docs(docs.as_deref(), window, cx));
        } else {
            return;
        }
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

    pub(crate) fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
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
            let mut to_write = request.clone();
            let result = cx
                .background_spawn(async move {
                    let mut file = RequestFile::open(&file)?;
                    keep_written_query(&mut to_write, file.request());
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
        let method = self.draft.method;
        let label = method.map_or("—", Method::as_str);
        let this = cx.entity().downgrade();
        h_flex()
            .relative()
            .gap_2()
            .px_3()
            .py_2()
            .when(self.sending.is_some() && self.sending_bar, |bar| {
                bar.child(ui::motion::sending_bar(("sending-bar", self.sends), cx))
            })
            .child(
                ui::button("method")
                    .accessibility_label(format!("Method {label}"))
                    .outline()
                    .w(px(104.0))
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
                                .on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.set_method(m, cx)).ok();
                                }),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_action(cx.listener(|this, _: &Undo, window, cx| {
                        if this.undo_paste(window, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.url_field.clone()),
            )
            .child(
                ui::button("copy-as")
                    .ghost()
                    .icon(IconName::Copy)
                    .accessibility_label("Copy as")
                    .tooltip("Copy as")
                    .dropdown_menu(|menu, _, cx| crate::copy_code::items(menu, cx)),
            )
            .child(if self.sending.is_some() {
                ui::button("cancel")
                    .outline()
                    .w(px(84.0))
                    .label("Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel(cx)))
            } else {
                ui::button("send")
                    .primary()
                    .w(px(84.0))
                    .label("Send")
                    .tooltip_with_action("Send", &SendRequest, Some(actions::WORKSPACE))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.request_send(window, cx);
                    }))
            })
    }

    fn render_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (message, actions): (String, bool) = if self.conflict.is_some() {
            (
                "Changed on disk since you started editing.".to_owned(),
                true,
            )
        } else if self.missing {
            ("The file is gone from disk.".to_owned(), false)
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

    fn count(&self, section: Section) -> usize {
        let r = &self.draft;
        match section {
            Section::Params => r.query.len() + r.path_params.len(),
            Section::Headers => r.headers.len(),
            Section::Vars => r.vars_pre_request.len() + r.vars_post_response.len(),
            Section::Tests => r.assertions.len(),
            Section::Body | Section::Auth | Section::Script | Section::Docs => 0,
        }
    }

    /// Whether a section without a count holds something, shown as a dot.
    fn is_set(&self, section: Section) -> bool {
        let r = &self.draft;
        match section {
            Section::Body => !matches!(r.body, Body::None),
            Section::Auth => !matches!(r.auth, Auth::None | Auth::Inherit),
            Section::Script => {
                written(r.script_pre_request.as_deref())
                    || written(r.script_post_response.as_deref())
                    || written(r.python.pre_request.as_deref())
                    || written(r.python.post_response.as_deref())
            }
            Section::Tests => {
                r.assertions.is_empty()
                    && (written(r.tests.as_deref()) || written(r.python.tests.as_deref()))
            }
            Section::Docs => written(r.docs.as_deref()),
            Section::Params | Section::Headers | Section::Vars => false,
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
            .large()
            .px_3()
            .selected_index(selected)
            .children(Section::ALL.map(|s| {
                section_tab(s.label(), self.count(s), self.is_set(s), cx)
                    .min_h(px(ui::HEADER_HEIGHT))
            }))
            .on_click(move |ix, _, cx| {
                this.update(cx, |this, cx| {
                    this.show_section(Section::ALL[*ix], cx);
                })
                .ok();
            })
    }

    /// The tags, the Markdown, and what the request takes and answers with.
    fn render_docs(&self, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.docs.read(cx).is_editing();
        let toggle = self.docs.update(cx, |docs, cx| docs.toggle_button(cx));
        let written = self.draft.docs.is_some();
        let reference = self
            .reference
            .as_ref()
            .map(|(reference, _)| reference.clone())
            .filter(|reference| !editing && !reference.read(cx).is_empty());
        let border = cx.theme().border;
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_3()
                    .pb_2()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::colors(cx).text_secondary)
                            .child("Tags"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(360.0))
                            .child(ui::input(&self.tags).small()),
                    )
                    .child(div().ml_auto().child(toggle)),
            )
            .child(
                div()
                    .id("docs")
                    .role(gpui::Role::Document)
                    .aria_label("Docs")
                    .track_focus(&self.docs_focus)
                    .track_scroll(&self.docs_scroll)
                    .on_key_down(cx.listener(Self::docs_key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(written || editing || reference.is_none(), |d| {
                        d.child(self.docs.clone())
                    })
                    .when_some(reference, |d, reference| {
                        d.child(
                            div()
                                .mx_3()
                                .pb_4()
                                .when(written, |d| {
                                    d.mt_4().pt_3().border_t_1().border_color(border)
                                })
                                .child(reference),
                        )
                    }),
            )
            .into_any_element()
    }

    /// Scrolls the docs with the keys while they have the focus.
    fn docs_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.docs_focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let page = self.docs_scroll.bounds().size.height - px(40.0);
        let most = self.docs_scroll.max_offset().y;
        let mut offset = self.docs_scroll.offset();
        offset.y = match event.keystroke.key.as_str() {
            "down" => offset.y - px(40.0),
            "up" => offset.y + px(40.0),
            "pagedown" | "space" => offset.y - page,
            "pageup" => offset.y + page,
            "home" => px(0.0),
            "end" => -most,
            _ => return,
        }
        .clamp(-most, px(0.0));
        self.docs_scroll.set_offset(offset);
        cx.stop_propagation();
        cx.notify();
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
            Section::Body => self.body.clone().into_any_element(),
            Section::Auth => self.auth.clone().into_any_element(),
            Section::Script => self.scripts.clone().into_any_element(),
            Section::Tests => self.tests.clone().into_any_element(),
            Section::Docs => self.render_docs(cx),
        }
    }
}

/// The values of the collection's secret variables. The store is only
/// opened when there are any, since opening the keyring can ask for a
/// password.
fn known_secrets(collection: &Collection, open: OpenSecrets) -> Vec<Known> {
    let mut variables = collection.environments.iter().flat_map(|e| &e.variables);
    if !variables.any(|v| v.secret) {
        return Vec::new();
    }
    let (known, problems) = secret_check::known_secrets(&collection.environments, &*open());
    for problem in problems {
        log::warn!("a secret's value can't be read, so it isn't looked for: {problem}");
    }
    known
}

/// `request` with the parameters its file writes only in the URL in its query
/// list too, for the Params table to show.
fn with_url_query(mut request: Request) -> Request {
    request.query = query_as_sent(&request.query, &request.url);
    request
}

/// Leaves the file's own query list as it is when the query wasn't edited:
/// listing the URL's parameters is for showing them, not a change to write.
fn keep_written_query(to_write: &mut Request, file: Request) {
    if query_pairs(&to_write.url) == query_pairs(&file.url)
        && to_write.query == query_as_sent(&file.query, &file.url)
    {
        to_write.query = file.query;
    }
}

/// Requests compared as files store them: their position in the folder
/// isn't part of the file.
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
        let border = cx.theme().border;
        let request = v_flex().size_full().child(self.render_sections(cx)).child(
            div()
                .id("section")
                .flex_1()
                .min_h_0()
                .pt_2()
                // Docs scroll under their tags.
                .when(
                    self.section != Section::Docs,
                    StatefulInteractiveElement::overflow_y_scroll,
                )
                .child(self.render_section(cx)),
        );
        v_flex()
            .id("request-view")
            .track_focus(&self.focus)
            .size_full()
            // Ctrl+Enter sends from anywhere in the request, fields included,
            // which would otherwise take it as their own Enter.
            .capture_action(cx.listener(|this, enter: &Enter, window, cx| {
                if enter.secondary {
                    cx.stop_propagation();
                    this.request_send(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SendRequest, window, cx| {
                this.request_send(window, cx);
            }))
            .on_action(cx.listener(|this, _: &LeaveEditor, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .on_action(cx.listener(|this, _: &RevertEditor, window, cx| {
                this.revert_editor(window, cx);
                window.focus(&this.focus, cx);
            }))
            .child(self.render_bar(cx))
            .children(self.render_banner(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        h_resizable("request-and-response")
                            .child(
                                resizable_panel()
                                    .size_range(px(320.0)..px(f32::MAX))
                                    .child(request),
                            )
                            .child(
                                resizable_panel()
                                    .size_range(px(280.0)..px(f32::MAX))
                                    .child(self.response.clone()),
                            ),
                    ),
            )
    }
}

/// A request's pre-request and post-response scripts, in both languages.
fn script_texts(request: &Request) -> ScriptTexts {
    ScriptTexts {
        pre: request.script_pre_request.clone(),
        post: request.script_post_response.clone(),
        python_pre: request.python.pre_request.clone(),
        python_post: request.python.post_response.clone(),
    }
}

fn set_script_texts(request: &mut Request, texts: ScriptTexts) {
    request.script_pre_request = texts.pre;
    request.script_post_response = texts.post;
    request.python.pre_request = texts.python_pre;
    request.python.post_response = texts.python_post;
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
