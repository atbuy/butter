//! The mock server in a tab: starting it, its address and settings, what
//! answers each request, and the requests it got.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use butter_core::collection::{Collection, Node};
use butter_core::example::by_hand;
use butter_core::http::status_reason;
use butter_core::local::MockSettings;
use butter_core::mock::server::Exchange;
use butter_core::mock::{
    Answer, Answered, Choice, Missing, Mock, Offer, Reason, Route, Unanswered,
};
use butter_core::model::{Method, Request};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, UniformListScrollHandle, WeakEntity, Window, div, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::actions::{self, SelectFirst, SelectLast, SelectNext, SelectPrevious};
use crate::doc_view::DocView;
use crate::docs_reference::code_view;
use crate::examples;
use crate::mock_dialog::{self, Form, NewAnswer};
use crate::mock_server::{MockServer, Problem};
use crate::response_panel::{status_color, status_text};
use crate::session::Session;
use crate::sidebar::{ROW_HEIGHT, method_label, sentence};
use crate::split::Split;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// Where the tab sits among the collection's files: a place no request can
/// be at.
pub const TAB_PATH: &str = ".butter/mock-server";
const LEAST_ANSWERS: f32 = 340.0;
/// How long a request stands out after it answered or was added.
const STANDS_OUT: Duration = Duration::from_millis(1100);
const LEAST_RECEIVED: f32 = 360.0;
/// The width of the answers in the list.
const ANSWER_WIDTH: f32 = 124.0;
/// The longest wait before an answer: a minute.
const MOST_DELAY: u32 = 60_000;

pub enum MockViewEvent {
    /// Show this request.
    Open(PathBuf),
    Notice(String),
    /// Files of the collection changed.
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Port,
    Delay,
}

/// The request shown below the list.
struct Shown {
    id: u64,
    /// What was sent back; `None` for nothing, or what isn't text.
    body: Option<Entity<DocView>>,
}

pub struct MockView {
    server: Entity<MockServer>,
    session: Entity<Session>,
    port: Entity<InputState>,
    delay: Entity<InputState>,
    /// What the fields were filled from.
    filled: Option<MockSettings>,
    settings_open: bool,
    settings_focus: FocusHandle,
    shown: Option<Shown>,
    /// The key of the route that just answered or was added.
    lit: Option<String>,
    lighting: Task<()>,
    /// The request an example or itself was added for, until it is read.
    added: Option<PathBuf>,
    /// The newest request seen.
    newest: Option<u64>,
    answers: UniformListScrollHandle,
    received: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<MockViewEvent> for MockView {}

impl MockView {
    pub fn new(
        server: &Entity<MockServer>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let port = cx.new(|cx| InputState::new(window, cx));
        let delay = cx.new(|cx| InputState::new(window, cx));
        let commit = |field: Field, state: &Entity<InputState>, cx: &mut Context<Self>| {
            cx.subscribe_in(state, window, move |this, _, event, _, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.commit(field, cx);
                }
            })
        };
        let subscriptions = [
            commit(Field::Port, &port, cx),
            commit(Field::Delay, &delay, cx),
            cx.observe(server, |this, server, cx| {
                // It was cleared, or is too old to be kept.
                let gone = |shown: &Shown| {
                    let received = server.read(cx).received();
                    !received.iter().any(|one| one.id == shown.id)
                };
                if this.shown.as_ref().is_some_and(gone) {
                    this.shown = None;
                }
                this.light_newest(cx);
                this.light_added(cx);
                cx.notify();
            }),
            cx.observe(&session, |_, _, cx| cx.notify()),
        ];
        server.update(cx, MockServer::read);
        Self {
            server: server.clone(),
            session,
            port,
            delay,
            filled: None,
            settings_open: false,
            settings_focus: cx.focus_handle(),
            shown: None,
            lit: None,
            lighting: Task::ready(()),
            added: None,
            newest: server.read(cx).received().front().map(|one| one.id),
            answers: UniformListScrollHandle::new(),
            received: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    // ----- Settings -----

    /// Puts the settings in their fields when they changed.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.session.read(cx).local().mock_server().clone();
        if self.filled.as_ref() == Some(&settings) {
            return;
        }
        for (state, value) in [
            (&self.port, settings.port.to_string()),
            (&self.delay, settings.delay.to_string()),
        ] {
            if state.read(cx).value() != value.as_str() {
                state.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        self.filled = Some(settings);
    }

    /// Uses what was typed in a field. What can't be used is put back.
    fn commit(&mut self, field: Field, cx: &mut Context<Self>) {
        let state = match field {
            Field::Port => &self.port,
            Field::Delay => &self.delay,
        };
        let typed = state.read(cx).value().trim().to_owned();
        self.configure(
            |settings| match field {
                Field::Port => {
                    if let Some(port) = typed.parse().ok().filter(|port| *port > 0) {
                        settings.port = port;
                    }
                }
                Field::Delay if typed.is_empty() => settings.delay = 0,
                Field::Delay => {
                    if let Ok(delay) = typed.parse::<u32>() {
                        settings.delay = delay.min(MOST_DELAY);
                    }
                }
            },
            cx,
        );
        self.filled = None;
    }

    fn configure(&mut self, change: impl FnOnce(&mut MockSettings), cx: &mut Context<Self>) {
        let saved = self
            .server
            .update(cx, |server, cx| server.configure(change, cx));
        if let Err(message) = saved {
            cx.emit(MockViewEvent::Notice(message));
        }
        cx.notify();
    }

    fn set_settings_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open && !open {
            self.commit(Field::Port, cx);
            self.commit(Field::Delay, cx);
        }
        self.settings_open = open;
        if open {
            window.focus(&self.port.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// Takes the port that was offered, and starts.
    fn use_port(&mut self, port: u16, cx: &mut Context<Self>) {
        self.configure(|settings| settings.port = port, cx);
        self.server.update(cx, MockServer::start);
    }

    fn copy_address(&self, cx: &mut Context<Self>) {
        let url = self.server.read(cx).url(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        crate::toast::show(crate::toast::Toast::success("Address copied"), cx);
    }

    // ----- Answers -----

    fn choose(&mut self, route: String, choice: Option<Choice>, cx: &mut Context<Self>) {
        let saved = self
            .server
            .update(cx, |server, cx| server.choose(route, choice, cx));
        Self::report(saved, cx);
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        let saved = self.server.update(cx, MockServer::reset);
        Self::report(saved, cx);
    }

    fn report(saved: Result<(), String>, cx: &mut Context<Self>) {
        if let Err(message) = saved {
            cx.emit(MockViewEvent::Notice(message));
        }
    }

    /// Lets the row of a route stand out for a moment.
    fn light(&mut self, route: String, cx: &mut Context<Self>) {
        self.lit = Some(route);
        self.lighting = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STANDS_OUT).await;
            this.update(cx, |this, cx| {
                this.lit = None;
                cx.notify();
            })
            .ok();
        });
    }

    /// The route that answered the newest request.
    fn light_newest(&mut self, cx: &mut Context<Self>) {
        let server = self.server.read(cx);
        let newest = server.received().front();
        let id = newest.map(|one| one.id);
        if self.newest == id {
            return;
        }
        self.newest = id;
        let route = newest.and_then(|one| {
            let answer = one.exchange.outcome.as_ref().ok()?;
            Some(one.exchange.mock.routes().get(answer.route)?.key())
        });
        if let Some(route) = route {
            self.light(route, cx);
        }
    }

    /// The request that was added or got an example, once it is read.
    fn light_added(&mut self, cx: &mut Context<Self>) {
        let mock = self.server.read(cx).mock();
        let found = mock.zip(self.added.as_ref()).and_then(|(mock, added)| {
            let mut routes = mock.routes().iter();
            let ix = routes.position(|route| {
                route.request.as_ref() == Some(added) && !route.examples.is_empty()
            })?;
            Some((ix, mock.routes()[ix].key()))
        });
        if let Some((ix, route)) = found {
            self.added = None;
            self.answers.scroll_to_item(ix, ScrollStrategy::Nearest);
            self.light(route, cx);
        }
    }

    /// Asks for an answer to give for the request at `path`, and saves it as
    /// an example.
    fn add_example(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let server = self.server.read(cx);
        let Some(Node::Request(entry)) = server.collection().find(&path) else {
            return;
        };
        let request = entry.request.clone();
        let mock = server.mock();
        let route = mock.and_then(|mock| {
            let mut routes = mock.routes().iter();
            routes.find(|route| route.request.as_ref() == Some(&path))
        });
        let form = Form {
            title: "Add example",
            method: request.method.unwrap_or(Method::Get),
            path: route.map_or_else(|| request.url.clone(), |route| route.path.clone()),
            name: String::new(),
            taken: route.map_or_else(Vec::new, |route| {
                route.examples.iter().map(|e| e.name.clone()).collect()
            }),
            // As the API spec has it, to change what matters.
            answer: route.and_then(|route| route.described.first()).map(|d| {
                let status = d.status();
                (status, d.response.body.clone())
            }),
        };
        Self::ask(form, window, cx, move |answer, collection| {
            save_example(collection, &path, &request, &answer.name, &answer)?;
            Ok((path.clone(), "Example added".to_owned()))
        });
    }

    /// Asks for an answer to give to a request that has none, and adds a
    /// request with it.
    fn add_request(
        &mut self,
        method: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(missing) = Missing::of(self.server.read(cx).collection(), method, target) else {
            return;
        };
        let form = Form {
            title: "Add request",
            method: missing.request.method.unwrap_or(Method::Get),
            path: target.to_owned(),
            name: missing.request.name.clone(),
            taken: Vec::new(),
            answer: None,
        };
        Self::ask(form, window, cx, move |answer, collection| {
            let request = Request {
                name: answer.name.clone(),
                ..missing.request.clone()
            };
            let path = collection
                .add_request(&missing.dir, &request)
                .map_err(|err| err.to_string())?;
            let (status, reason) = &answer.status;
            let name = status_text(*status, reason);
            save_example(collection, &path, &request, &name, &answer)?;
            Ok((path, format!("Added “{}”", answer.name)))
        });
    }

    /// Shows the form, then changes the files as `save` does, off the UI
    /// thread. It gives the request to point out, and what to say.
    fn ask(
        form: Form,
        window: &mut Window,
        cx: &mut Context<Self>,
        save: impl Fn(NewAnswer, &Collection) -> Result<(PathBuf, String), String>
        + Send
        + Sync
        + 'static,
    ) {
        let (this, save) = (cx.entity().downgrade(), Arc::new(save));
        mock_dialog::ask(form, window, cx, move |answer, _, cx| {
            let save = Arc::clone(&save);
            this.update(cx, |this, cx| {
                let server = this.server.clone();
                Self::save(&server, move |c| save(answer, c), cx);
            })
            .ok();
        });
    }

    fn save(
        server: &Entity<MockServer>,
        save: impl FnOnce(&Collection) -> Result<(PathBuf, String), String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let collection = Arc::clone(server.read(cx).collection());
        cx.spawn(async move |this, cx| {
            let saved = cx.background_spawn(async move { save(&collection) }).await;
            this.update(cx, |this, cx| {
                match saved {
                    Ok((path, said)) => {
                        this.added = Some(path);
                        crate::toast::show(crate::toast::Toast::success(said), cx);
                    }
                    Err(message) => cx.emit(MockViewEvent::Notice(sentence(&message))),
                }
                // Also after an error: a part may be written.
                cx.emit(MockViewEvent::Changed);
            })
            .ok();
        })
        .detach();
    }

    // ----- What was received -----

    /// Shows the request at this place of the list.
    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let server = self.server.read(cx);
        let Some(one) = server.received().get(ix) else {
            return;
        };
        let id = one.id;
        let answer = one.exchange.outcome.as_ref().ok();
        let text = answer.and_then(|answer| {
            let text = std::str::from_utf8(&answer.body).ok()?;
            (!text.is_empty()).then(|| (text.to_owned(), content_type(answer).map(str::to_owned)))
        });
        let body = text.map(|(text, media)| code_view("Body", &text, media.as_deref(), cx));
        self.shown = Some(Shown { id, body });
        self.received.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<usize> {
        let id = self.shown.as_ref()?.id;
        let received = self.server.read(cx).received();
        received.iter().position(|one| one.id == id)
    }

    fn on_select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.select(self.selected(cx).map_or(0, |ix| ix.saturating_sub(1)), cx);
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.select(self.selected(cx).map_or(0, |ix| ix + 1), cx);
    }

    fn on_select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select(0, cx);
    }

    fn on_select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let count = self.server.read(cx).received().len();
        self.select(count.saturating_sub(1), cx);
    }
}

fn content_type(answer: &Answer) -> Option<&str> {
    let mut headers = answer.headers.iter();
    headers
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
}

fn source(exchange: &Exchange) -> String {
    in_words(&Answered::of(&exchange.outcome))
}

/// What answered, in a few words.
pub fn in_words(answered: &Answered) -> String {
    match answered {
        Answered::Example(name) => format!("Example, {name}"),
        Answered::Specification => "API spec".to_owned(),
        Answered::NoMatch => "No match".to_owned(),
        Answered::NoAnswer => "No answer".to_owned(),
    }
}

/// Why nothing answered, and the closest request there is.
fn why(exchange: &Exchange, unanswered: &Unanswered) -> (String, Option<String>) {
    let route = |ix: usize| exchange.mock.routes().get(ix);
    let name = |ix: usize| route(ix).map_or("", |r| r.name.as_str());
    match unanswered {
        Unanswered::NoMatch { closest } => {
            let path = exchange.target.split('?').next().unwrap_or_default();
            (
                format!("Nothing answers {} {path}.", exchange.method),
                closest
                    .and_then(route)
                    .map(|r| format!("{} {}", r.method, r.path)),
            )
        }
        Unanswered::NoAnswer { route } => (
            format!(
                "{} has no example, and isn’t in the API spec.",
                name(*route)
            ),
            None,
        ),
        Unanswered::NotFound { route, asked } => (
            format!("{} has no answer with {asked}.", name(*route)),
            None,
        ),
    }
}

/// Writes an example of `request`, whose file is `path`.
fn save_example(
    collection: &Collection,
    path: &std::path::Path,
    request: &Request,
    name: &str,
    answer: &NewAnswer,
) -> Result<(), String> {
    let (status, reason) = &answer.status;
    let status = (Some(*status), reason.as_str());
    let mut example = by_hand(request, name, status, answer.content.clone());
    if answer.body.is_empty() {
        example.response.headers.clear();
    }
    example.response.body.clone_from(&answer.body);
    examples::edit(&collection.root, path, |file| {
        file.insert_example(file.examples()?.len(), &example)
    })
    .map_err(|err| err.to_string())
}

/// What a request is answered with: what was chosen, or what there is.
fn label(route: &Route) -> String {
    match route.choice() {
        Some(Choice::Example(name)) => return name.clone(),
        Some(Choice::Status(status)) => return format!("API spec, {status}"),
        None => {}
    }
    match route.examples.as_slice() {
        [] if route.described.is_empty() => "No answer".to_owned(),
        [] => "API spec".to_owned(),
        [example] => example.name.clone(),
        examples => format!("{} examples", examples.len()),
    }
}

fn badge(method: &str, cx: &App) -> gpui::Div {
    let known = method.parse::<Method>().ok();
    let label: SharedString = known.map_or_else(
        || method.to_owned().into(),
        |method| method_label(method).into(),
    );
    ui::method_badge(known, label, cx).w(px(ui::BADGE_COLUMN_WIDTH))
}

fn mono(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .font_family("JetBrains Mono")
        .text_size(px(12.5))
        .child(text.into())
}

/// The top of a pane: what it is, then what goes beside it.
fn pane_heading(title: &'static str, cx: &App) -> gpui::Div {
    h_flex()
        .flex_none()
        .h(px(38.0))
        .px(px(14.0))
        .gap_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .id(title)
                .role(Role::Heading)
                .aria_level(2)
                .aria_label(title)
                .font_semibold()
                .child(title),
        )
}

impl MockView {
    fn render_start(&self, id: &'static str, cx: &mut Context<Self>) -> ui::Button {
        let server = self.server.read(cx);
        let (on, running) = (server.is_on(), server.is_running());
        let button = ui::button(id)
            .icon_size(14.0)
            .debug_selector(move || id.to_owned());
        let button = if running {
            button
                .outline()
                .icon(Icon::empty().path("icons/square.svg"))
                .label("Stop")
        } else {
            button
                .primary()
                .icon(Icon::empty().path("icons/play.svg"))
                .label("Start")
                .inactive(on)
        };
        button.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.server.update(cx, MockServer::toggle);
        }))
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let server = self.server.read(cx);
        let (url, running) = (server.url(cx), server.is_running());
        let sent_to = server.is_sent_to();
        let delay = self.session.read(cx).local().mock_server().delay;
        let secondary = theme::colors(cx).text_secondary;
        h_flex()
            .flex_none()
            .h(px(ui::HEADER_HEIGHT + 8.0))
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(self.render_start("mock-toggle", cx))
            .child(
                h_flex()
                    .debug_selector(|| "mock-address".to_owned())
                    .min_w_0()
                    .h(px(32.0))
                    .pl(px(10.0))
                    .pr(px(3.0))
                    .gap_1()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(cx.theme().input)
                    .bg(theme::colors(cx).field)
                    .when(!running, |d| d.text_color(secondary))
                    .child(mono(url).truncate())
                    .child(
                        ui::button("mock-copy")
                            .debug_selector(|| "mock-copy".to_owned())
                            .ghost()
                            .small()
                            .icon(IconName::Copy)
                            .tooltip("Copy address")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.copy_address(cx);
                            })),
                    ),
            )
            .when(running, |d| {
                d.child(
                    div()
                        .debug_selector(|| "mock-send-here".to_owned())
                        .flex_none()
                        .child(
                            ui::switch("mock-send-here")
                                .small()
                                .checked(sent_to)
                                .label("Send my requests here")
                                .on_click(cx.listener(|this, on: &bool, _, cx| {
                                    let on = *on;
                                    this.server.update(cx, |s, cx| s.send_here(on, cx));
                                })),
                        ),
                )
            })
            .child(div().flex_1())
            .when(delay > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(secondary)
                        .child(format!("{delay} ms delay")),
                )
            })
            .child(self.render_settings(cx))
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let content = cx.entity().downgrade();
        Popover::new("mock-settings")
            .track_focus(&self.settings_focus)
            .anchor(Anchor::TopRight)
            .offset(px(ui::MENU_GAP))
            .open(self.settings_open)
            .on_open_change(move |open, window, cx| {
                this.update(cx, |this, cx| this.set_settings_open(*open, window, cx))
                    .ok();
            })
            .trigger(
                ui::button("mock-settings-button")
                    .debug_selector(|| "mock-settings".to_owned())
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/settings-2.svg"))
                    .tooltip("Mock server settings"),
            )
            .content(move |_, _, cx| {
                content
                    .update(cx, |this, cx| this.render_fields(cx).into_any_element())
                    .unwrap_or_else(|_| div().into_any_element())
            })
    }

    fn render_fields(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lan = self.session.read(cx).local().mock_server().lan;
        let row = |label: &'static str, field: AnyElement| {
            h_flex()
                .h(px(32.0))
                .gap_3()
                .child(div().flex_1().child(label))
                .child(div().w(px(104.0)).child(field))
        };
        v_flex()
            .w(px(256.0))
            .gap_2()
            .child(row(
                "Port",
                ui::input(&self.port)
                    .mono()
                    .number(1..=u16::MAX.into())
                    .into_any_element(),
            ))
            .child(row(
                "Delay",
                ui::input(&self.delay)
                    .mono()
                    .number(0..=MOST_DELAY.into())
                    .unit("ms")
                    .into_any_element(),
            ))
            .child(
                h_flex()
                    .debug_selector(|| "mock-lan".to_owned())
                    .h(px(32.0))
                    .child(
                        ui::switch("mock-lan")
                            .small()
                            .checked(lan)
                            .label("Open to other devices")
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                let on = *on;
                                this.configure(|settings| settings.lan = on, cx);
                            })),
                    ),
            )
    }

    fn render_problem(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let problem = self.server.read(cx).problem()?.clone();
        let (text, next) = match problem {
            Problem::Busy { port, next } => {
                (format!("Port {port} is in use by another program."), next)
            }
            Problem::Other(text) => (text, None),
        };
        let colors = theme::colors(cx);
        let text: SharedString = text.into();
        Some(
            h_flex()
                .id("mock-problem")
                .debug_selector(|| "mock-problem".to_owned())
                .role(Role::Alert)
                .aria_label(text.clone())
                .flex_none()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(colors.raised)
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(colors.status_client_error),
                )
                .child(div().flex_1().min_w_0().child(text))
                .children(next.map(|port| {
                    ui::button("mock-next-port")
                        .debug_selector(|| "mock-next-port".to_owned())
                        .outline()
                        .small()
                        .accessibility_label(format!("Use port {port}"))
                        .child(
                            h_flex()
                                .gap(px(5.0))
                                .child("Use")
                                .child(mono(format!(":{port}")).text_size(px(12.0))),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.use_port(port, cx);
                        }))
                }))
                .into_any_element(),
        )
    }

    fn render_answers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let (secondary, warning) = (colors.text_secondary, colors.status_client_error);
        let mock = self.server.read(cx).mock().cloned();
        let count = mock.as_ref().map(|mock| mock.routes().len());
        let is_chosen = mock
            .as_ref()
            .is_some_and(|mock| mock.routes().iter().any(|r| r.choice().is_some()));
        let problems = mock.as_ref().map(|mock| mock.problems().join("\n"));
        let problems: Option<SharedString> = problems.filter(|p| !p.is_empty()).map(Into::into);
        v_flex()
            .size_full()
            .child(
                pane_heading("Answers", cx)
                    .children(problems.map(|problems| {
                        div()
                            .id("mock-unread")
                            .role(Role::Image)
                            .aria_label(problems.clone())
                            .text_color(warning)
                            .child(Icon::new(IconName::TriangleAlert).small())
                            .tooltip(move |window, cx| {
                                ui::tooltip(problems.clone()).build(window, cx)
                            })
                    }))
                    .when(is_chosen, |d| {
                        d.child(div().flex_1()).child(
                            ui::button("mock-reset")
                                .debug_selector(|| "mock-reset".to_owned())
                                .ghost()
                                .small()
                                .label("Reset")
                                .accessibility_label("Reset all answers")
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.reset(cx)),
                                ),
                        )
                    }),
            )
            .child(match count {
                // It takes a moment at most.
                None => div().into_any_element(),
                Some(0) => div()
                    .px(px(14.0))
                    .py_3()
                    .text_color(secondary)
                    .child("No requests")
                    .into_any_element(),
                Some(count) => div()
                    .id("mock-answers")
                    .role(Role::List)
                    .aria_label("Answers")
                    .flex_1()
                    .min_h_0()
                    .p(px(6.0))
                    .child(
                        uniform_list(
                            "mock-routes",
                            count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                let mock = this.server.read(cx).mock().cloned();
                                let Some(mock) = mock else {
                                    return Vec::new();
                                };
                                range
                                    .filter_map(|ix| this.render_answer(ix, &mock, cx))
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.answers)
                        .size_full(),
                    )
                    .into_any_element(),
            })
    }

    /// A request, and what it is answered with.
    fn render_answer(&self, ix: usize, mock: &Mock, cx: &mut Context<Self>) -> Option<AnyElement> {
        let route = mock.routes().get(ix)?;
        let secondary = theme::colors(cx).text_secondary;
        let label = label(route);
        let name: SharedString = route.name.clone().into();
        let tip: SharedString = format!("{} {}", route.method, route.path).into();
        let is_lit = self.lit.as_ref().is_some_and(|lit| *lit == route.key());
        let row = h_flex()
            .id(("mock-route", ix))
            .role(Role::ListItem)
            .aria_label(route.name.clone())
            .aria_description(format!("{tip}, {label}"))
            .h(px(ROW_HEIGHT + 2.0))
            .w_full()
            .px(px(8.0))
            .gap(px(8.0))
            .rounded(cx.theme().radius)
            .when(is_lit, |d| d.bg(theme::selected_row(true, false, cx)))
            .child(badge(&route.method, cx).flex_none())
            .child(
                div()
                    .id(("mock-name", ix))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(name.clone())
                    .tooltip(move |window, cx| ui::tooltip(name.clone()).build(window, cx)),
            )
            .child(
                mono(route.path.clone())
                    .id(("mock-path", ix))
                    .w(gpui::relative(0.31))
                    .flex_none()
                    .truncate()
                    .text_color(secondary)
                    .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx)),
            )
            .child(
                h_flex()
                    .w(px(ANSWER_WIDTH))
                    .flex_none()
                    .child(Self::render_choice(ix, route, label, cx)),
            );
        Some(row.into_any_element())
    }

    /// The button that shows the answer of a route and opens the others.
    fn render_choice(
        ix: usize,
        route: &Route,
        label: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme::colors(cx);
        let request = route.request.clone();
        let button = ui::button(("mock-answer", ix))
            .debug_selector(move || format!("mock-answer-{ix}"))
            .ghost()
            .small()
            .max_w_full();
        if !route.has_answer() {
            return match request {
                Some(path) => button
                    .icon(IconName::Plus)
                    .label("Add example")
                    .accessibility_label(format!("Add example for {}", route.name))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.add_example(path.clone(), window, cx);
                    }))
                    .into_any_element(),
                None => div()
                    .px(px(8.0))
                    .text_color(colors.text_secondary)
                    .child(label)
                    .into_any_element(),
            };
        }
        let is_chosen = route.choice().is_some();
        let name = format!("Answer for {}: {label}", route.name);
        let menu = AnswerMenu {
            view: cx.entity().downgrade(),
            route: route.key(),
            chosen: route.choice().cloned(),
            offers: route.offers(),
            request,
        };
        button
            .accessibility_label(name)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(!is_chosen, |d| d.text_color(colors.text_secondary))
                    .child(label),
            )
            .when(is_chosen, |button| {
                button
                    .bg(theme::selected_row(true, false, cx))
                    .border_1()
                    .border_color(cx.theme().ring)
            })
            .dropdown_menu(move |popup, _, cx| menu.build(popup, cx))
            .into_any_element()
    }

    fn render_received(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let count = self.server.read(cx).received().len();
        let heading = pane_heading("Received", cx).when(count > 0, |d| {
            d.child(div().text_color(secondary).child(count.to_string()))
                .child(div().flex_1())
                .child(
                    ui::button("mock-clear")
                        .debug_selector(|| "mock-clear".to_owned())
                        .ghost()
                        .small()
                        .label("Clear")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.server.update(cx, MockServer::clear);
                        })),
                )
        });
        let list = div()
            .id("mock-received")
            .key_context(actions::MOCK)
            .on_action(cx.listener(Self::on_select_previous))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_select_first))
            .on_action(cx.listener(Self::on_select_last))
            .track_focus(&self.focus)
            .role(Role::List)
            .aria_label("Received")
            .flex_1()
            .min_h_0();
        v_flex()
            .size_full()
            .child(heading)
            .child(if count == 0 {
                list.child(self.render_empty(cx))
            } else {
                list.p(px(6.0)).child(
                    uniform_list(
                        "mock-requests",
                        count,
                        cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                            let keyboard = theme::in_use(&this.focus, window);
                            range
                                .filter_map(|ix| this.render_exchange(ix, keyboard, cx))
                                .collect()
                        }),
                    )
                    .track_scroll(&self.received)
                    .size_full(),
                )
            })
            .children(self.render_shown(cx))
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let running = self.server.read(cx).is_running();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(theme::colors(cx).text_secondary)
            .child(Icon::empty().path("icons/server.svg").size(px(22.0)))
            .child(if running {
                "No requests yet"
            } else {
                "Not running"
            })
            .child(if running {
                ui::button("mock-copy-empty")
                    .outline()
                    .icon(IconName::Copy)
                    .label("Copy address")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy_address(cx)))
            } else {
                self.render_start("mock-start-empty", cx)
            })
    }

    fn render_exchange(
        &self,
        ix: usize,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let one = self.server.read(cx).received().get(ix)?;
        let exchange = &one.exchange;
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let selected = self.shown.as_ref().is_some_and(|shown| shown.id == one.id);
        let status = exchange.status();
        let source = source(exchange);
        let time = jiff::Timestamp::try_from(exchange.at)
            .unwrap_or_default()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%H:%M:%S")
            .to_string();
        let row = h_flex()
            .id(("mock-request", ix))
            .debug_selector(move || format!("mock-request-{ix}"))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(format!("{} {}", exchange.method, exchange.target))
            .aria_description(format!("{status}, {source}, {time}"))
            .aria_selected(selected)
            // Highlights next to each other stay apart.
            .h(px(ROW_HEIGHT - 2.0))
            .w_full()
            .px(px(8.0))
            .gap(px(8.0))
            .rounded(theme.radius)
            .when(selected, |d| d.bg(theme::selected_row(true, keyboard, cx)))
            .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
            .child(
                mono(time)
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(colors.text_secondary),
            )
            .child(badge(&exchange.method, cx).flex_none())
            .child(mono(exchange.target.clone()).flex_1().min_w_0().truncate())
            .child(
                mono(status.to_string())
                    .flex_none()
                    .font_semibold()
                    .text_color(status_color(status, cx)),
            )
            .child(
                div()
                    .w(px(150.0))
                    .flex_none()
                    .truncate()
                    .text_color(if exchange.outcome.is_ok() {
                        colors.text_secondary
                    } else {
                        colors.status_client_error
                    })
                    .child(source),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(ix, cx);
            }));
        Some(row.into_any_element())
    }

    /// The button that adds what a request without an answer lacks.
    fn render_add(&self, exchange: &Exchange, cx: &mut Context<Self>) -> Option<AnyElement> {
        let route = match exchange.outcome.as_ref().err()? {
            Unanswered::NoMatch { .. } => None,
            Unanswered::NoAnswer { route } | Unanswered::NotFound { route, .. } => {
                exchange.mock.routes().get(*route)
            }
        };
        let request = route.and_then(|route| route.request.clone());
        let collection = self.server.read(cx).collection();
        let button = ui::button("mock-add")
            .debug_selector(|| "mock-add".to_owned())
            .outline()
            .icon(IconName::Plus);
        let button = if let Some(path) = request {
            // It may have been moved or deleted since.
            collection.find(&path)?;
            button.label("Add example…").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.add_example(path.clone(), window, cx);
                },
            ))
        } else {
            let (method, target) = (exchange.method.clone(), exchange.target.clone());
            method.parse::<Method>().ok()?;
            button.label("Add request…").on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.add_request(&method, &target, window, cx);
                },
            ))
        };
        Some(h_flex().pt_2().child(button).into_any_element())
    }

    /// The request selected: what was sent back, or why nothing was.
    fn render_shown(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.shown.as_ref()?;
        let received = self.server.read(cx).received();
        let exchange = &received.iter().find(|one| one.id == shown.id)?.exchange;
        let secondary = theme::colors(cx).text_secondary;
        let status = exchange.status();
        let route = match &exchange.outcome {
            Ok(answer) => Some(answer.route),
            Err(Unanswered::NoAnswer { route } | Unanswered::NotFound { route, .. }) => {
                Some(*route)
            }
            Err(Unanswered::NoMatch { .. }) => None,
        };
        let request = route
            .and_then(|ix| exchange.mock.routes().get(ix))
            .and_then(|route| route.request.clone());
        let heading = h_flex()
            .flex_none()
            .h(px(38.0))
            .pl(px(14.0))
            .pr(px(6.0))
            .gap_2()
            .child(
                mono(status_text(status, status_reason(status)))
                    .font_semibold()
                    .text_color(status_color(status, cx)),
            )
            .child(
                div()
                    .text_color(secondary)
                    .child(format!("{} ms", exchange.took.as_millis())),
            )
            .child(div().flex_1())
            .children(request.map(|path| {
                ui::button("mock-open-request")
                    .debug_selector(|| "mock-open-request".to_owned())
                    .ghost()
                    .small()
                    .label("Open request")
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(MockViewEvent::Open(path.clone()));
                    }))
            }))
            .child(
                ui::button("mock-close")
                    .debug_selector(|| "mock-close".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Close")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.shown = None;
                        cx.notify();
                    })),
            );
        let content = render_outcome(exchange, shown, cx);
        // Without a body, a copy costs nothing.
        let unanswered = exchange.outcome.is_err().then(|| exchange.clone());
        let add = unanswered.and_then(|exchange| self.render_add(&exchange, cx));
        let content = content.children(add);
        Some(
            v_flex()
                .id("mock-shown")
                .debug_selector(|| "mock-shown".to_owned())
                .flex_none()
                .h(gpui::relative(0.46))
                .border_t_1()
                .border_color(cx.theme().border)
                .child(heading)
                .child(div().flex_1().min_h_0().pb_2().child(content))
                .into_any_element(),
        )
    }
}

/// What was sent back for a request, or why nothing was.
fn render_outcome(exchange: &Exchange, shown: &Shown, cx: &App) -> gpui::Div {
    let secondary = theme::colors(cx).text_secondary;
    match &exchange.outcome {
        Ok(answer) => {
            let mut by = source(exchange);
            match answer.reason {
                Reason::BestMatch => {}
                Reason::Chosen => by.push_str(", chosen by you"),
                Reason::Asked => by.push_str(", asked for by the request"),
            }
            v_flex()
                .size_full()
                .gap_1()
                .child(
                    div()
                        .px(px(14.0))
                        .text_size(px(12.0))
                        .text_color(secondary)
                        .child(by),
                )
                .child(match &shown.body {
                    Some(body) => div().flex_1().min_h_0().child(body.clone()),
                    None if answer.body.is_empty() => {
                        div().px(px(14.0)).text_color(secondary).child("No body")
                    }
                    None => div()
                        .px(px(14.0))
                        .text_color(secondary)
                        .child(crate::workspace::plural(answer.body.len(), "byte", "bytes")),
                })
        }
        Err(unanswered) => {
            let (text, closest) = why(exchange, unanswered);
            v_flex()
                .px(px(14.0))
                .gap_1()
                .child(text)
                .children(closest.map(|closest| {
                    h_flex()
                        .gap(px(5.0))
                        .text_color(secondary)
                        .child("Closest:")
                        .child(mono(closest))
                }))
        }
    }
}

/// The answers of a route to choose from.
struct AnswerMenu {
    view: WeakEntity<MockView>,
    route: String,
    chosen: Option<Choice>,
    offers: Vec<Offer>,
    /// Its request, which can get an example.
    request: Option<PathBuf>,
}

impl AnswerMenu {
    fn build(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        let pick = |item: PopupMenuItem, choice: Option<Choice>| {
            let (view, route) = (self.view.clone(), self.route.clone());
            item.checked(self.chosen == choice)
                .on_click(move |_, _, cx| {
                    view.update(cx, |view, cx| {
                        view.choose(route.clone(), choice.clone(), cx);
                    })
                    .ok();
                })
        };
        let mut menu = menu
            .accessibility_label("Answer")
            .max_h(px(420.0))
            .scrollable(true)
            .item(pick(PopupMenuItem::new("Best match"), None));
        let mut section = None;
        for offer in &self.offers {
            let (heading, name) = match &offer.choice {
                Choice::Example(name) => ("Examples", name.clone()),
                Choice::Status(status) => ("API spec", status_reason(*status).to_owned()),
            };
            if section != Some(heading) {
                section = Some(heading);
                menu = menu.label(heading);
            }
            let (status, color) = (offer.status, status_color(offer.status, cx));
            let spoken = format!("{name}, {status}");
            let item = PopupMenuItem::element(move |_, _| {
                h_flex()
                    .w_full()
                    .gap_4()
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .child(mono(status.to_string()).text_color(color))
            });
            menu = menu.item(pick(
                item.accessibility_label(spoken),
                Some(offer.choice.clone()),
            ));
        }
        let Some(path) = self.request.clone() else {
            return menu;
        };
        let view = self.view.clone();
        menu.separator().item(
            PopupMenuItem::new("Add example…")
                .icon(IconName::Plus)
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.add_example(path.clone(), window, cx))
                        .ok();
                }),
        )
    }
}

impl Focusable for MockView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fill(window, cx);
        let answers = self.render_answers(cx).into_any_element();
        let received = self.render_received(cx).into_any_element();
        v_flex()
            .size_full()
            .child(self.render_bar(cx))
            .children(self.render_problem(cx))
            .child(
                div().flex_1().min_h_0().child(
                    Split::new("mock-answers-and-received", answers, received)
                        .least(LEAST_ANSWERS, LEAST_RECEIVED),
                ),
            )
    }
}

#[cfg(test)]
impl MockView {
    /// Each request and what answers it.
    pub fn answer_lines(&self, cx: &App) -> Vec<String> {
        let mock = self.server.read(cx).mock();
        let routes = mock.map_or(&[][..], |mock| mock.routes());
        let line = |r: &Route| format!("{} {}: {}", r.method, r.path, label(r));
        routes.iter().map(line).collect()
    }

    /// Each request received, its status and what answered it.
    pub fn received_lines(&self, cx: &App) -> Vec<String> {
        let received = self.server.read(cx).received().iter();
        received
            .map(|one| {
                let e = &one.exchange;
                format!("{} {} {} {}", e.method, e.target, e.status(), source(e))
            })
            .collect()
    }

    pub fn server(&self) -> &Entity<MockServer> {
        &self.server
    }

    pub fn shown_body(&self) -> Option<&Entity<DocView>> {
        self.shown.as_ref()?.body.as_ref()
    }

    pub fn port_field(&self) -> &Entity<InputState> {
        &self.port
    }

    pub fn delay_field(&self) -> &Entity<InputState> {
        &self.delay
    }
}
