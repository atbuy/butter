//! The Agents bar at the bottom of the sidebar: what AI agents do with the
//! collection as they do it, and the requests they need a yes for. It is
//! there only while agents are turned on.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use butter_core::agent::connect::{Program, State as Connection};
use butter_core::agent::live::{Answer, Ask, Changed, Did, FileChange, Happened, Live, Open};
use butter_core::git::diff::{FileDiff, LineKind};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AppContext as _, Axis, ClickEvent, Context,
    Entity, EventEmitter, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, percentage, px, relative, uniform_list,
};
use gpui_base::{
    InteractiveElementExt as _, ResizeHandleState, Transition, resize_handle, transition,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use notify::Watcher as _;

use crate::agents;
use crate::env_color;
use crate::history_list::local_millis;
use crate::layout::{LEAST_AGENTS, Layout};
use crate::response_panel::status_color;
use crate::session::Session;
use crate::theme;
use crate::ui;

/// A little slower than the dialogs: it moves further.
const SLIDE: Duration = Duration::from_millis(220);
const HEADER_HEIGHT: f32 = 35.0;
const ROW_HEIGHT: f32 = 42.0;
const GRIP_HEIGHT: f32 = 4.0;
/// How long an agent counts as at work after what it did last.
const AT_WORK: Duration = Duration::from_secs(12);
/// How long to gather changes to the files before reading them.
const READ_DELAY: Duration = Duration::from_millis(40);

pub enum AgentsBarEvent {
    /// Show what an agent did in the main area.
    Show(Happened),
    ShowAsk(Ask),
    /// An agent has something new to ask.
    Asked,
    /// What is waiting, or what happened, is no longer what it was.
    Changed,
    /// Show what agents may do with the collection.
    Permissions,
    /// Show the settings that connect agents.
    Connect,
    /// Give the open bar its usual height again.
    UsualHeight,
}

/// Dragged to make the open bar taller or lower. What it is dragged to is
/// up to the workspace, which keeps the sizes of panels.
pub struct AgentsEdge;

/// What an agent did, with the lines a change added and removed.
#[derive(Clone)]
struct Row {
    happened: Happened,
    lines: (usize, usize),
}

pub struct AgentsBar {
    session: Entity<Session>,
    root: PathBuf,
    /// None without a home folder.
    live: Option<Live>,
    /// Held while agents are on, so that they know somebody can answer.
    presence: Option<Open>,
    /// Whether agents were on when last looked.
    on: bool,
    watcher: Option<notify::RecommendedWatcher>,
    changes: Task<()>,
    rows: Vec<Row>,
    asks: Vec<Ask>,
    /// Whether some agent on this computer can start Butter, once known.
    connected: Option<bool>,
    open: bool,
    /// How much of the sidebar it takes when open.
    share: f32,
    /// The last slide: when it began, and how far open the bar was then.
    slide: Option<(Instant, f32)>,
    slides: usize,
    /// Counts reads, so that a slow one doesn't undo a newer one.
    reads: usize,
    /// Redraws while time is shown.
    clock: Option<Task<()>>,
    _agents: Subscription,
}

impl EventEmitter<AgentsBarEvent> for AgentsBar {}

impl AgentsBar {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let share = cx.global::<Layout>().agents();
        let root = session.read(cx).collection().root.clone();
        let mut this = Self {
            session,
            live: agents::live(&root),
            root,
            presence: None,
            on: false,
            watcher: None,
            changes: Task::ready(()),
            rows: Vec::new(),
            asks: Vec::new(),
            connected: None,
            open: false,
            share,
            slide: None,
            slides: 0,
            reads: 0,
            clock: None,
            _agents: cx.observe_global::<agents::State>(Self::switched),
        };
        this.switched(cx);
        this
    }

    /// Agents were turned on or off, stopped, or allowed something else.
    fn switched(&mut self, cx: &mut Context<Self>) {
        let was_on = std::mem::replace(&mut self.on, agents::enabled(cx));
        if !self.on {
            self.presence = None;
            self.watcher = None;
            self.asks.clear();
        } else if !was_on && let Some(live) = self.live.clone() {
            self.presence = live.open();
            self.watch(&live, cx);
            self.refresh(cx);
            Self::look_for_agents(cx);
        }
        cx.notify();
    }

    /// Reads again when an agent's server writes.
    fn watch(&mut self, live: &Live, cx: &mut Context<Self>) {
        // As for the collection: a watcher's thread would wake the tests'
        // scheduler from outside.
        if cfg!(test) {
            return;
        }
        let (tx, rx) = async_channel::unbounded::<()>();
        let watcher = watcher(live, tx);
        match watcher {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(err) => log::warn!("can't follow what agents do: {err}"),
        }
        self.changes = cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                cx.background_executor().timer(READ_DELAY).await;
                while rx.try_recv().is_ok() {}
                if this.update(cx, Self::refresh).is_err() {
                    break;
                }
            }
        });
    }

    fn look_for_agents(cx: &mut Context<Self>) {
        let Some(homes) = agents::homes() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let connected = cx
                .background_spawn(async move {
                    Program::ALL
                        .iter()
                        .any(|program| program.state(&homes) == Ok(Connection::Connected))
                })
                .await;
            this.update(cx, |this, cx| {
                this.connected = Some(connected);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads what agents did and ask, off the UI thread.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone().filter(|_| agents::enabled(cx)) else {
            return;
        };
        self.reads += 1;
        let read = self.reads;
        cx.spawn(async move |this, cx| {
            let (rows, asks) = cx
                .background_spawn(async move {
                    let rows = live.activity().into_iter().map(|happened| Row {
                        lines: match &happened.did {
                            Did::Changed { files, .. } => lines_changed(files),
                            _ => (0, 0),
                        },
                        happened,
                    });
                    (rows.collect::<Vec<_>>(), live.asks())
                })
                .await;
            this.update(cx, |this, cx| {
                if this.reads == read && agents::enabled(cx) {
                    this.read(rows, asks, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn read(&mut self, rows: Vec<Row>, asks: Vec<Ask>, cx: &mut Context<Self>) {
        let newest = |rows: &[Row]| rows.first().map(|row| row.happened.id.clone());
        if newest(&rows) != newest(&self.rows) {
            self.session.update(cx, Session::refresh_history);
        }
        let asked = asks
            .iter()
            .any(|ask| !self.asks.iter().any(|old| old.id == ask.id));
        self.rows = rows;
        self.asks = asks;
        cx.emit(AgentsBarEvent::Changed);
        if asked {
            cx.emit(AgentsBarEvent::Asked);
        }
        self.keep_time(cx);
        cx.notify();
    }

    /// Redraws every second while there is a clock to show, and once more
    /// when an agent is no longer at work.
    fn keep_time(&mut self, cx: &mut Context<Self>) {
        if self.clock.is_some() || !self.has_time() {
            return;
        }
        self.clock = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let goes_on = this.update(cx, |this, cx| {
                    let before = this.asks.len();
                    this.asks.retain(|ask| !ask.left().is_zero());
                    if this.asks.len() != before {
                        cx.emit(AgentsBarEvent::Changed);
                    }
                    cx.notify();
                    if !this.has_time() {
                        this.clock = None;
                    }
                    this.has_time()
                });
                if !matches!(goes_on, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn has_time(&self) -> bool {
        !self.asks.is_empty() || self.at_work().is_some()
    }

    /// The agent that did something a moment ago.
    fn at_work(&self) -> Option<&str> {
        let last = &self.rows.first()?.happened;
        let since = butter_core::history::now_ms().saturating_sub(last.time);
        (u128::from(since) < AT_WORK.as_millis()).then_some(last.agent.as_str())
    }

    /// What waits for an answer, the oldest first.
    pub fn asks(&self) -> &[Ask] {
        &self.asks
    }

    /// What agents did, newest first.
    pub fn activity(&self) -> impl Iterator<Item = &Happened> {
        self.rows.iter().map(|row| &row.happened)
    }

    /// Shows some things agents did, and one that waits, for screenshots.
    #[cfg(test)]
    pub fn pretend(&mut self, waits: bool, cx: &mut Context<Self>) {
        use butter_core::agent::live::Item;

        let now = butter_core::history::now_ms();
        let item = |method: &str, name: &str| Item {
            path: "orders/create-order.butter".into(),
            name: name.into(),
            method: method.into(),
        };
        let sent = |environment: &str, status, passed, checks| Did::Sent {
            environment: Some(environment.into()),
            status: Some(status),
            passed,
            checks,
            entry: None,
        };
        let refused = Did::Refused {
            environment: Some("Staging".into()),
            why: "a redirect led to `payments.example.com:443`, which isn't a host agents may use \
                  with `Staging`"
                .into(),
            answer: None,
        };
        let before = "[[assertions]]\nexpr = \"res.status\"\nvalue = \"200\"\n";
        let tests = "test(\"creates an open order\", () => {\n  \
                     expect(res.body.status).to.equal(\"open\");\n});\n";
        let changed = Did::Changed {
            what: Changed::Tests,
            files: vec![
                FileChange {
                    path: "orders/create.butter".into(),
                    before: Some(before.into()),
                    after: Some(before.replace("200", "201")),
                },
                FileChange {
                    path: "orders/create.test.js".into(),
                    before: None,
                    after: Some(tests.into()),
                },
            ],
            undone: false,
        };
        let dids = [
            (item("POST", "Create order"), changed),
            (item("GET", "List orders"), refused),
            (item("POST", "Create order"), sent("local", 201, 2, 2)),
            (item("GET", "Get order"), sent("local", 404, 1, 2)),
            (item("POST", "Log in"), sent("local", 200, 0, 0)),
        ];
        let rows = dids.into_iter().enumerate().map(|(n, (item, did))| Row {
            lines: match &did {
                Did::Changed { files, .. } => lines_changed(files),
                _ => (0, 0),
            },
            happened: Happened {
                id: n.to_string(),
                time: now,
                agent: "Claude Code".into(),
                item,
                did,
            },
        });
        let ask = Ask {
            id: "ask".into(),
            until: now + 43_000,
            agent: "Claude Code".into(),
            item: item("POST", "Create order"),
            environment: Some("Production".into()),
            url: "https://api.example.com/orders".into(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Authorization".into(), butter_core::agent::HIDDEN.into()),
            ],
            body: r#"{"sku": "TPS-001", "quantity": 3}"#.into(),
        };
        self.reads += 1;
        self.read(
            rows.collect(),
            waits.then_some(ask).into_iter().collect(),
            cx,
        );
    }

    #[cfg(test)]
    pub fn show(&mut self, ix: usize, cx: &mut Context<Self>) {
        cx.emit(AgentsBarEvent::Show(self.rows[ix].happened.clone()));
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Opens or closes the bar. Opening it while an agent waits shows what
    /// it wants to send.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let from = self.how_open();
        self.open = !self.open;
        if self.open {
            Self::look_for_agents(cx);
            if let Some(ask) = self.asks.first() {
                cx.emit(AgentsBarEvent::ShowAsk(ask.clone()));
            }
        }
        if !cx.reduce_motion() {
            self.slides += 1;
            self.slide = Some((Instant::now(), from));
            let slide = self.slides;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLIDE).await;
                this.update(cx, |this, cx| {
                    if this.slides == slide {
                        this.slide = None;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// Takes this much of the sidebar when open.
    pub fn set_share(&mut self, share: f32, cx: &mut Context<Self>) {
        self.share = share;
        // A drag is followed at once.
        self.slide = None;
        cx.notify();
    }

    /// How far open it is now, from 0 to 1, also halfway through a slide.
    fn how_open(&self) -> f32 {
        let to = if self.open { 1.0 } else { 0.0 };
        self.slide.map_or(to, |(began, from)| {
            let done = began.elapsed().as_secs_f32() / SLIDE.as_secs_f32();
            from + (to - from) * ui::motion::ease_out(done.min(1.0))
        })
    }

    /// Answers a request an agent wants to send.
    pub fn answer(&mut self, id: &str, yes: bool, cx: &mut Context<Self>) {
        let Some(live) = &self.live else {
            return;
        };
        if let Err(err) = live.answer(id, yes) {
            crate::toast::show(
                crate::toast::Toast::error("Couldn't answer").detail(err.to_string()),
                cx,
            );
            return;
        }
        self.asks.retain(|ask| ask.id != id);
        cx.emit(AgentsBarEvent::Changed);
        cx.notify();
    }

    /// Puts files back as they were before an agent's change.
    pub fn undo(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(live) = self.live.clone() else {
            return;
        };
        let (id, root) = (id.to_owned(), self.root.clone());
        cx.spawn(async move |this, cx| {
            let done = cx
                .background_spawn(async move { live.undo(&id, &root) })
                .await;
            this.update(cx, |this, cx| {
                let toast = match done {
                    Ok(()) => crate::toast::Toast::success("Change undone"),
                    Err(why) => crate::toast::Toast::error("Couldn't undo the change").detail(why),
                };
                crate::toast::show(toast, cx);
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    /// What the closed bar says at its end.
    fn state(&self, cx: &App) -> Option<SharedString> {
        let waiting = self.asks.len();
        if waiting > 0 {
            Some(format!("{waiting} waiting").into())
        } else if agents::stopped(cx) {
            Some("Stopped".into())
        } else if let Some(agent) = self.at_work() {
            Some(agent.to_owned().into())
        } else if self.rows.is_empty() && self.connected == Some(false) {
            Some("None connected".into())
        } else {
            None
        }
    }

    /// Points down when the bar is open, and turns as it slides.
    fn render_caret(&self, color: Hsla) -> AnyElement {
        let caret = Icon::new(IconName::ChevronRight)
            .with_size(px(12.0))
            .text_color(color);
        let turn = |t: f32| gpui::Transformation::rotate(percentage(0.25 * t));
        let to = if self.open { 1.0 } else { 0.0 };
        match self.slide {
            Some((_, from)) => caret
                .with_animation(
                    ("agents-caret", self.slides),
                    Animation::new(SLIDE).with_easing(ui::motion::ease_out),
                    move |icon, t| icon.transform(turn(from + (to - from) * t)),
                )
                .into_any_element(),
            None => caret.transform(turn(to)).into_any_element(),
        }
    }

    /// Stop, or continue, and the permissions.
    fn render_buttons(cx: &mut Context<Self>) -> Vec<ui::Button> {
        let button = |id: &'static str, icon: &'static str| {
            ui::button(id)
                .debug_selector(move || id.to_owned())
                .ghost()
                .small()
                .icon(Icon::empty().path(icon))
        };
        let stopped = agents::stopped(cx);
        let stop = if stopped {
            button("agents-continue", "icons/play.svg").tooltip("Let agents continue")
        } else {
            button("agents-stop", "icons/square.svg").tooltip("Stop agents")
        };
        vec![
            stop.on_click(move |_: &ClickEvent, _, cx| stop_agents(!stopped, cx)),
            button("agents-permissions", "icons/settings-2.svg")
                .tooltip("Agent permissions")
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.emit(AgentsBarEvent::Permissions);
                })),
        ]
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let waiting = self.asks.len();
        let stands_out = waiting > 0 && !self.open;
        let at_work = self.at_work().is_some() && !agents::stopped(cx);
        let (ink, quiet) = if stands_out {
            (theme.primary_foreground, theme.primary_foreground)
        } else {
            (theme.foreground, colors.text_secondary)
        };
        let hover = if self.open {
            theme.accent
        } else {
            colors.raised
        };
        let (line, raised) = (theme.border, colors.raised);
        let state = self.state(cx);
        let caret = self.render_caret(quiet);
        h_flex()
            .h(px(HEADER_HEIGHT - 1.0))
            .flex_none()
            .child(
                h_flex()
                    .id("agents-bar")
                    .debug_selector(|| "agents-bar".to_owned())
                    .role(Role::Button)
                    .aria_label("Agents")
                    .aria_expanded(self.open)
                    .when_some(
                        state.clone(),
                        gpui::StatefulInteractiveElement::aria_description,
                    )
                    .tab_index(0)
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(10.0))
                    .pr(px(10.0))
                    .gap(px(7.0))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|d| d.border_color(theme.ring))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink)
                    .map(|d| {
                        if stands_out {
                            d.bg(theme.primary).hover(|s| s.bg(theme.primary_hover))
                        } else {
                            d.hover(|s| s.bg(hover))
                        }
                    })
                    .child(caret)
                    .child(Icon::empty().path("icons/bot.svg").small().text_color(ink))
                    .child(div().flex_1().child("Agents"))
                    .when(at_work && waiting == 0, |d| {
                        d.child(
                            div()
                                .size(px(7.0))
                                .flex_none()
                                .rounded_full()
                                .bg(colors.status_success),
                        )
                    })
                    .children(state.map(|state| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .when(waiting == 0, |d| d.font_weight(FontWeight::NORMAL))
                            .text_color(quiet)
                            .child(state)
                    }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle(cx))),
            )
            .when(self.open, |d| {
                d.pr(px(6.0))
                    .bg(raised)
                    .border_b_1()
                    .border_color(line)
                    .children(Self::render_buttons(cx))
            })
    }

    fn render_ask(&self, ix: usize, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let title = format!("{} wants to send", ask.agent);
        let show = ask.clone();
        v_flex()
            .id(("agent-ask", ix))
            .role(Role::Group)
            .aria_label(title.clone())
            .m(px(8.0))
            .p(px(10.0))
            .gap(px(8.0))
            .rounded(px(8.0))
            .bg(colors.selected)
            .border_1()
            .border_color(theme.primary.opacity(0.55))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(clock(ask, cx)),
            )
            .child(
                h_flex()
                    .id("ask-request")
                    .role(Role::Button)
                    .aria_label(format!("Show {} {}", ask.item.method, ask.item.name))
                    .tab_index(0)
                    .cursor_pointer()
                    .gap_2()
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .rounded(theme.radius)
                    .focus_visible(|d| d.border_color(theme.ring))
                    .child(method(&ask.item.method, cx))
                    .child(div().min_w_0().truncate().child(ask.item.name.clone()))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(AgentsBarEvent::ShowAsk(show.clone()));
                    })),
            )
            .child(environment(&self.session, ask.environment.as_deref(), cx))
            .child(h_flex().gap_2().children(answers(
                &ask.id,
                true,
                cx.listener(|this, (id, yes): &(String, bool), _, cx| this.answer(id, *yes, cx)),
            )))
            .into_any_element()
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let Row { happened, lines } = &self.rows[ix];
        let item = &happened.item;
        let badge = match &happened.did {
            Did::Changed {
                what: Changed::Tests,
                ..
            } => ui::method_badge(None, "TEST", cx),
            _ => method(&item.method, cx),
        };
        let (detail, color, end) = outcome(&happened.did, *lines, cx);
        let time = local_millis(happened.time).strftime("%H:%M").to_string();
        let show = happened.clone();
        let tip: SharedString = format!("{}, {time}", happened.agent).into();
        div()
            .id(("agent-did", ix))
            .debug_selector(move || format!("agent-did-{ix}"))
            .role(Role::ListItem)
            .aria_label(format!("{} {}", item.method, item.name))
            .aria_description(format!("{detail}, {tip}"))
            .cursor_pointer()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            .py(px(1.0))
            .child(
                h_flex()
                    .id("fill")
                    .size_full()
                    .px(px(8.0))
                    .gap(px(8.0))
                    .rounded(theme.radius)
                    .hover(|s| s.bg(colors.raised))
                    .child(badge.w(px(ui::BADGE_COLUMN_WIDTH)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(item.name.clone()))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(color)
                                    .child(detail),
                            ),
                    )
                    .child(end),
            )
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                cx.emit(AgentsBarEvent::Show(show.clone()));
            }))
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let asks: Vec<_> = self
            .asks
            .iter()
            .enumerate()
            .map(|(ix, ask)| self.render_ask(ix, ask, cx))
            .collect();
        let quiet = theme::colors(cx).text_secondary;
        let empty = self.rows.is_empty();
        v_flex()
            .flex_1()
            .min_h_0()
            .pt(px(4.0))
            .bg(cx.theme().background)
            .when(!asks.is_empty(), |d| {
                d.child(
                    div()
                        .id("agent-asks")
                        .flex_none()
                        .max_h(relative(0.7))
                        .overflow_y_scroll()
                        .children(asks),
                )
            })
            .when(empty && self.connected == Some(false), |d| {
                d.child(
                    div().px(px(14.0)).py(px(6.0)).child(
                        ui::button("connect-agent")
                            .debug_selector(|| "connect-agent".to_owned())
                            .outline()
                            .small()
                            .label("Connect an agent…")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(AgentsBarEvent::Connect);
                            })),
                    ),
                )
            })
            .when(
                empty && self.connected != Some(false) && self.asks.is_empty(),
                |d| {
                    d.child(
                        div()
                            .px(px(14.0))
                            .py(px(6.0))
                            .text_color(quiet)
                            .child("No requests yet"),
                    )
                },
            )
            .when(!empty, |d| {
                d.child(
                    div()
                        .id("agent-activity")
                        .role(Role::List)
                        .aria_label("What agents did")
                        .flex_1()
                        .min_h_0()
                        .child(
                            uniform_list(
                                "agent-rows",
                                self.rows.len(),
                                cx.processor(|this: &mut Self, range, _, cx| {
                                    std::ops::Range::map(range, |ix| this.render_row(ix, cx))
                                        .collect()
                                }),
                            )
                            .size_full(),
                        ),
                )
            })
    }
}

/// The line along the top of the open bar, with a grip that always shows.
/// A double click gives the bar its usual height again.
fn edge(cx: &Context<AgentsBar>) -> impl IntoElement + use<> {
    resize_handle("agents-edge", Axis::Vertical)
        .with_appearance(Rc::new(|handle, window, cx| {
            Some(render_grip(handle.state(), window, cx))
        }))
        .debug_selector(|| "agents-edge".to_owned())
        .on_drag(AgentsEdge, |_, _, _, cx| cx.new(|_| gpui::Empty))
        .on_double_click(cx.listener(|_, _: &ClickEvent, _, cx| {
            cx.emit(AgentsBarEvent::UsualHeight);
        }))
}

/// The grip grows under the pointer, and takes the accent while it is held.
fn render_grip(state: ResizeHandleState, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = cx.theme();
    let (width, color) = match state {
        ResizeHandleState::Idle => (28.0, theme::colors(cx).text_secondary),
        ResizeHandleState::Hovered => (40.0, theme.foreground),
        ResizeHandleState::Pressed | ResizeHandleState::Dragging => (52.0, theme.primary),
    };
    let motion = theme.motion_tokens();
    let policy = Transition::new(motion.duration_fast).easing(motion.easing_move.clone());
    let width = transition("agents-grip", px(width), policy, window, cx);
    h_flex()
        .flex_none()
        .h(px(1.0))
        .w_full()
        .items_start()
        .justify_center()
        .bg(cx.theme().border)
        .child(
            div()
                .flex_none()
                .h(px(GRIP_HEIGHT))
                .w(width)
                // Its middle is on the line.
                .mt(px((1.0 - GRIP_HEIGHT) / 2.0))
                .rounded_full()
                .bg(color),
        )
        .into_any_element()
}

impl Render for AgentsBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = v_flex()
            .size_full()
            .overflow_hidden()
            .bg(theme::colors(cx).panel)
            .border_t_1()
            .border_color(cx.theme().border)
            .child(self.render_header(cx))
            .when(self.open || self.slide.is_some(), |d| {
                d.child(self.render_body(cx))
            });
        // The edge reaches over the requests, so it is beside what is cut
        // off at the bar's bounds.
        let bar = div()
            .id("agents")
            .debug_selector(|| "agents".to_owned())
            .role(Role::Region)
            .aria_label("Agents")
            .relative()
            .w_full()
            .child(content)
            .when(self.open, |d| d.child(edge(cx)));
        // In a small window it gives way to the requests, down to its least.
        let share = self.share;
        let sized = move |bar: gpui::Stateful<gpui::Div>, open: f32| {
            bar.h(relative(share * open))
                .min_h(px(HEADER_HEIGHT + (LEAST_AGENTS - HEADER_HEIGHT) * open))
        };
        let to = if self.open { 1.0 } else { 0.0 };
        match self.slide {
            Some((_, from)) => bar
                .with_animation(
                    ("agents-slide", self.slides),
                    Animation::new(SLIDE).with_easing(ui::motion::ease_out),
                    move |bar, t| sized(bar, from + (to - from) * t),
                )
                .into_any_element(),
            None => sized(bar, to).into_any_element(),
        }
    }
}

/// Tells `tx` when something is written where agents and the app meet.
fn watcher(
    live: &Live,
    tx: async_channel::Sender<()>,
) -> notify::Result<notify::RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|e| !matches!(e.kind, notify::EventKind::Access(_))) {
            let _ = tx.try_send(());
        }
    })?;
    watcher.watch(live.dir(), notify::RecursiveMode::Recursive)?;
    Ok(watcher)
}

fn stop_agents(stop: bool, cx: &mut App) {
    if let Err(err) = agents::stop(stop, cx) {
        crate::toast::show(
            crate::toast::Toast::error("Couldn't stop agents").detail(err),
            cx,
        );
    }
}

/// What a row says of how it went, in which color, and at its end.
fn outcome(did: &Did, lines: (usize, usize), cx: &App) -> (String, Hsla, gpui::Div) {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let mono = |color| {
        div()
            .flex_none()
            .font_family("JetBrains Mono")
            .text_size(px(11.0))
            .text_color(color)
    };
    let none = "No environment".to_owned();
    let refused = theme.danger;
    match did {
        Did::Sent {
            environment,
            status,
            passed,
            checks,
            ..
        } => {
            let mut detail = environment.clone().unwrap_or(none);
            if *checks > 0 {
                let _ = write!(detail, ", tests {passed}/{checks}");
            }
            let end = match status {
                Some(status) => mono(status_color(*status, cx)).child(status.to_string()),
                None => mono(refused).child("ERR"),
            };
            (detail, colors.text_secondary, end)
        }
        Did::Refused { answer, .. } => (
            refused_label(*answer).to_owned(),
            refused,
            div().flex_none().child(
                Icon::empty()
                    .path("icons/ban.svg")
                    .xsmall()
                    .text_color(refused),
            ),
        ),
        Did::Changed { what, undone, .. } => {
            let (added, removed) = lines;
            let end = h_flex()
                .flex_none()
                .gap_1()
                .when(added > 0, |d| {
                    d.child(mono(colors.status_success).child(format!("+{added}")))
                })
                .when(removed > 0, |d| {
                    d.child(mono(colors.status_client_error).child(format!("−{removed}")))
                });
            let detail = if *undone {
                "Change undone"
            } else {
                changed_label(*what)
            };
            let end = if *undone { div() } else { end };
            (detail.to_owned(), colors.text_secondary, end)
        }
    }
}

/// How many lines were added and removed in all of `files`.
fn lines_changed(files: &[FileChange]) -> (usize, usize) {
    let mut lines = (0, 0);
    for file in files {
        for line in diff_of(file).hunks.iter().flat_map(|hunk| &hunk.lines) {
            match line.kind {
                LineKind::Added => lines.0 += 1,
                LineKind::Removed => lines.1 += 1,
                LineKind::Context => {}
            }
        }
    }
    lines
}

pub fn diff_of(file: &FileChange) -> FileDiff {
    let text = |side: &Option<String>| side.clone().unwrap_or_default();
    FileDiff::between(&text(&file.before), &text(&file.after))
}

fn changed_label(what: Changed) -> &'static str {
    match what {
        Changed::Tests => "Tests changed",
        Changed::Request => "Request changed",
        Changed::Created => "Request created",
    }
}

fn refused_label(answer: Option<Answer>) -> &'static str {
    match answer {
        Some(Answer::No) => "Not allowed by you",
        Some(Answer::Late) => "No answer in time",
        Some(_) => "You weren't here to ask",
        None => "Blocked",
    }
}

/// The badge of a method by its name, such as one of an agent's request.
pub fn method(name: &str, cx: &App) -> gpui::Div {
    let method = name.parse::<butter_core::model::Method>().ok();
    let label: SharedString = method.map_or_else(
        || name.to_owned().into(),
        |m| crate::sidebar::method_label(m).into(),
    );
    ui::method_badge(method, label, cx)
}

/// How long there is to answer, as "0:42".
pub fn clock(ask: &Ask, cx: &App) -> impl IntoElement {
    let left = ask.left().as_secs();
    div()
        .flex_none()
        .font_family("JetBrains Mono")
        .text_size(px(11.5))
        .text_color(theme::colors(cx).text_secondary)
        .child(format!("{}:{:02}", left / 60, left % 60))
}

/// An environment's marker and name.
pub fn environment(session: &Entity<Session>, name: Option<&str>, cx: &App) -> impl IntoElement {
    let collection = session.read(cx).collection();
    let color = name
        .and_then(|name| collection.environments.iter().find(|e| e.name == name))
        .and_then(env_color::of);
    h_flex()
        .min_w_0()
        .gap(px(6.0))
        .child(env_color::marker(color, cx).xsmall())
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(name.unwrap_or("No environment").to_owned()),
        )
}

/// The two answers to an agent's request. A double click is one answer: the
/// next request may have come up under the pointer.
pub fn answers(
    id: &str,
    small: bool,
    answer: impl Fn(&(String, bool), &mut Window, &mut App) + 'static,
) -> [ui::Button; 2] {
    let answer = std::rc::Rc::new(answer);
    [
        ("deny", "Don't allow", false),
        ("allow", "Allow once", true),
    ]
    .map(|(name, label, yes)| {
        let (answer, said) = (answer.clone(), (id.to_owned(), yes));
        let name = format!("agent-{name}-{id}");
        ui::button(SharedString::from(name.clone()))
            .debug_selector(move || name)
            .label(label)
            .map(|b| if yes { b.primary() } else { b.outline() })
            .when(small, gpui_component::Sizable::small)
            .on_click(move |event: &ClickEvent, window, cx| {
                if event.click_count() < 2 {
                    answer(&said, window, cx);
                }
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_agents_do_and_ask_is_noticed() {
        let dir = tempfile::tempdir().unwrap();
        let live = Live::new(&dir.path().join("agents.json"), dir.path());
        let open = live.open().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let _watcher = watcher(&live, tx).unwrap();
        // Comes within a moment, and then nothing more.
        let noticed = || {
            let end = Instant::now() + Duration::from_secs(5);
            while rx.is_empty() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(100));
            std::iter::from_fn(|| rx.try_recv().ok()).count() > 0
        };
        let refused = Did::Refused {
            environment: None,
            why: String::new(),
            answer: None,
        };
        live.add("Codex", butter_core::agent::live::Item::default(), refused)
            .unwrap();
        assert!(noticed());
        let ask = Ask {
            id: String::new(),
            until: 0,
            agent: "Codex".into(),
            item: butter_core::agent::live::Item::default(),
            environment: None,
            url: String::new(),
            headers: Vec::new(),
            body: String::new(),
        };
        std::thread::scope(|scope| {
            let asking = scope.spawn(|| live.ask(ask, Duration::from_secs(20), || false));
            assert!(noticed());
            assert_eq!(live.asks().len(), 1);
            // Reading isn't news, or it would never end.
            assert!(rx.is_empty());
            drop(open);
            assert_eq!(asking.join().unwrap().unwrap(), Answer::NotOpen);
        });
        // A question that is gone is news too.
        assert!(noticed());
    }
}
