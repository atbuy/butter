//! The results of requests sent together, in a tab: a row for each request
//! with its status, time and size, and a bar on a clock they share, so what
//! overlapped and what was slowest shows at a glance. Below the rows is the
//! response of the one selected.
//!
//! Each send is kept in the history as it ends. Closing the tab doesn't stop
//! the requests on their way; cancelling them does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use butter_core::http::{Exchange, format_duration, format_size};
use butter_core::model::{Method, Request};
use butter_core::sending::Spot;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, px, relative, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::resizable::{resizable_panel, v_resizable};
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};
use tokio::task::AbortHandle;

use crate::actions::{self, SendRequest};
use crate::engine::{self, Moments, Outcome, Sending, Sent};
use crate::request_view::Started;
use crate::response_panel::{ResponsePanel, ResponsePanelEvent, status_color, status_text};
use crate::session::Session;
use crate::sidebar::method_label;
use crate::theme;
use crate::ui;
use crate::workspace::plural;

/// Where these tabs sit among the collection's files: a folder no request
/// can be in.
const TAB_DIR: &str = ".butter/together";

const ROW_HEIGHT: f32 = 32.0;
const AXIS_HEIGHT: f32 = 26.0;
const LEGEND_HEIGHT: f32 = 30.0;
const BAR_HEIGHT: f32 = 10.0;
/// How many rows show before the list scrolls, until it is resized.
const ROWS_SHOWN: usize = 8;
/// The parts the clock is divided into.
const DIVISIONS: u8 = 4;
/// The narrowest clock with room for the times between its two ends.
const LABELLED_CLOCK: f32 = 280.0;
/// How often the bars grow while requests are on their way.
const FRAME: Duration = Duration::from_millis(50);

/// Requests to send together, and how many times each.
pub type Group = Vec<(PathBuf, usize)>;

pub enum TogetherEvent {
    /// Open this request in its own tab.
    Open(PathBuf),
    /// Send these again, as they are now, with the results shown here.
    SendAgain(Group),
    /// Show this script line or assertion.
    GoTo(Spot),
    /// Something to tell, such as a link to a script that has gone.
    Notice(String),
}

enum State {
    /// Being prepared, or sent and not answered yet.
    Going,
    Done(Arc<Sent>),
    Cancelled {
        at: Instant,
    },
}

/// One of the requests, and how it went.
struct Row {
    path: PathBuf,
    name: SharedString,
    /// Which one it is of those that send the same request, from 1.
    number: Option<usize>,
    method: Option<Method>,
    moments: Arc<Moments>,
    abort: AbortHandle,
    stop: Arc<std::sync::atomic::AtomicBool>,
    state: State,
}

impl Row {
    /// Its name, and which one it is when there are several.
    fn title(&self) -> String {
        match self.number {
            Some(n) => format!("{} #{n}", self.name),
            None => self.name.to_string(),
        }
    }

    fn is_going(&self) -> bool {
        matches!(self.state, State::Going)
    }

    fn exchange(&self) -> Option<&Exchange> {
        match &self.state {
            State::Done(sent) => match &sent.outcome {
                Outcome::Response(exchange) => Some(exchange),
                Outcome::NotPrepared(_) | Outcome::NotSent(_) => None,
            },
            State::Going | State::Cancelled { .. } => None,
        }
    }

    /// Why there is no response, in words.
    fn problem(&self) -> Option<String> {
        match &self.state {
            State::Done(sent) => match &sent.outcome {
                Outcome::NotPrepared(why) => Some(why.clone()),
                Outcome::NotSent(err) => Some(engine::capitalized(&err.message)),
                Outcome::Response(_) => None,
            },
            State::Going | State::Cancelled { .. } => None,
        }
    }

    /// How long it has been on its way, or was.
    fn took(&self, now: Instant) -> Option<Duration> {
        let left = self.moments.left()?;
        let end = match self.state {
            State::Going => self.moments.back().unwrap_or(now),
            State::Done(_) => self.moments.back()?,
            State::Cancelled { at } => at,
        };
        Some(
            self.exchange()
                .map_or_else(|| end.saturating_duration_since(left), Exchange::total_time),
        )
    }

    /// Where it begins on the clock that starts at `start`, and how long it
    /// is.
    fn span(&self, start: Instant, now: Instant) -> Option<(Duration, Duration)> {
        let offset = self.moments.left()?.saturating_duration_since(start);
        Some((offset, self.took(now)?))
    }

    fn status(&self) -> String {
        match &self.state {
            State::Going if self.moments.left().is_none() => "Preparing".to_owned(),
            State::Going => "Sending".to_owned(),
            State::Cancelled { .. } => "Cancelled".to_owned(),
            State::Done(sent) => match &sent.outcome {
                Outcome::Response(exchange) => {
                    let r = exchange.response();
                    status_text(r.status, &r.reason)
                }
                Outcome::NotPrepared(_) => "Not sent".to_owned(),
                Outcome::NotSent(_) => "No response".to_owned(),
            },
        }
    }
}

/// The clock the bars are drawn on.
#[derive(Clone, Copy)]
struct Clock {
    start: Instant,
    now: Instant,
    length: Duration,
}

pub struct TogetherView {
    session: Entity<Session>,
    /// Tells this tab from others of its kind.
    number: usize,
    environment: Option<String>,
    rows: Vec<Row>,
    /// Counts the sends of the whole group, so one that ends late isn't
    /// taken for the group's next.
    round: usize,
    selected: usize,
    response: Entity<ResponsePanel>,
    /// Whether the clock is too narrow for all its times.
    narrow: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    tick: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<TogetherEvent> for TogetherView {}

impl TogetherView {
    pub fn new(
        session: Entity<Session>,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let response = cx.new(|_| ResponsePanel::new().read_only());
        let subscription = cx.subscribe_in(&response, window, Self::on_response_event);
        Self {
            session,
            number,
            environment: None,
            rows: Vec::new(),
            round: 0,
            selected: 0,
            response,
            narrow: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            tick: Task::ready(()),
            _subscription: subscription,
        }
    }

    /// The tab's path.
    pub fn path(&self) -> PathBuf {
        Path::new(TAB_DIR).join(self.number.to_string())
    }

    pub fn number(&self) -> usize {
        self.number
    }

    pub fn name(&self) -> String {
        match (self.only_request(), self.rows.as_slice()) {
            (Some(_), [first, _, ..]) => format!("{} × {}", first.name, self.rows.len()),
            _ => plural(self.rows.len(), "request", "requests"),
        }
    }

    /// The request, when all the results are of the same one.
    pub fn only_request(&self) -> Option<&Path> {
        let first = &self.rows.first()?.path;
        self.rows
            .iter()
            .all(|r| r.path == *first)
            .then_some(first.as_path())
    }

    /// Whether any request is still being prepared or on its way.
    pub fn is_sending(&self) -> bool {
        self.rows.iter().any(Row::is_going)
    }

    /// Sends each of `requests` as many times as it says, all together, in
    /// place of the results shown.
    pub fn send(&mut self, requests: &[(PathBuf, Request, usize)], cx: &mut Context<Self>) {
        if self.is_sending() || requests.is_empty() {
            return;
        }
        let session = self.session.read(cx);
        self.environment = session.environment().map(str::to_owned);
        let mut about = Vec::new();
        let mut jobs = Vec::new();
        for (path, request, times) in requests {
            let name = SharedString::from(request.name.clone());
            for n in 1..=*times {
                let number = (*times > 1).then_some(n);
                about.push((name.clone(), number, request.method));
                jobs.push(session.job(path, request.clone()));
            }
        }
        let started: Vec<_> = jobs.iter().map(Started::of).collect();
        self.round += 1;
        self.rows.clear();
        for (ix, (sending, (started, (name, number, method)))) in engine::send_together(jobs)
            .into_iter()
            .zip(started.into_iter().zip(about))
            .enumerate()
        {
            let Sending { handle, moments } = sending;
            self.rows.push(Row {
                path: started.path.clone(),
                name,
                number,
                method,
                moments,
                abort: handle.abort_handle(),
                stop: Arc::clone(&started.stop),
                state: State::Going,
            });
            let (round, session) = (self.round, self.session.clone());
            // Not stopped with the tab: what was sent is still kept.
            cx.spawn(async move |this, cx| {
                let sent = match handle.await {
                    Ok(sent) => sent,
                    Err(err) if err.is_cancelled() => return,
                    Err(err) => Sent::not_prepared(format!("Sending stopped unexpectedly: {err}")),
                };
                let sent = Arc::new(sent);
                session.update(cx, |session, cx| started.finish(&sent, session, cx));
                this.update(cx, |this, cx| this.finished(round, ix, sent, cx))
                    .ok();
            })
            .detach();
        }
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.show_response(cx);
        self.tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.is_sending()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        });
        cx.notify();
    }

    fn finished(&mut self, round: usize, ix: usize, sent: Arc<Sent>, cx: &mut Context<Self>) {
        if round != self.round {
            return;
        }
        if let Some(row) = self.rows.get_mut(ix)
            && row.is_going()
        {
            row.state = State::Done(sent);
            if ix == self.selected {
                self.show_response(cx);
            }
            cx.notify();
        }
    }

    /// Asks for the requests to be sent again, unless they still are.
    pub fn send_again(&mut self, cx: &mut Context<Self>) {
        if !self.is_sending() {
            let mut group = Group::new();
            for row in &self.rows {
                match group.last_mut() {
                    Some((path, times)) if *path == row.path => *times += 1,
                    _ => group.push((row.path.clone(), 1)),
                }
            }
            cx.emit(TogetherEvent::SendAgain(group));
        }
    }

    pub fn cancel(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(ix)
            && row.is_going()
        {
            row.stop.store(true, Ordering::Relaxed);
            row.abort.abort();
            row.state = State::Cancelled { at: Instant::now() };
            if ix == self.selected {
                self.show_response(cx);
            }
            cx.notify();
        }
    }

    fn cancel_all(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.rows.len() {
            self.cancel(ix, cx);
        }
    }

    /// A request or folder was renamed or moved.
    pub fn moved(&mut self, old: &Path, new: &Path) {
        for row in &mut self.rows {
            if let Ok(rest) = row.path.strip_prefix(old) {
                row.path = if rest.as_os_str().is_empty() {
                    new.to_owned()
                } else {
                    new.join(rest)
                };
            }
        }
    }

    // ----- The response -----

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.rows.len() {
            self.selected = ix;
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            self.show_response(cx);
            cx.notify();
        }
    }

    fn show_response(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        let now = Instant::now();
        let took = row.took(now).unwrap_or_default();
        let since = row.moments.left().unwrap_or(now);
        self.response.update(cx, |r, cx| match &row.state {
            State::Going => r.set_sending_since(since, cx),
            State::Done(sent) => r.set_shared(Arc::clone(sent), cx),
            State::Cancelled { .. } => r.set_cancelled_after(took, cx),
        });
    }

    fn on_response_event(
        &mut self,
        _: &Entity<ResponsePanel>,
        event: &ResponsePanelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ResponsePanelEvent::GoTo(location) = event {
            let root = self.session.read(cx).collection().root.clone();
            match butter_core::sending::locate(&root, location) {
                Some(spot) => cx.emit(TogetherEvent::GoTo(spot)),
                None => cx.emit(TogetherEvent::Notice(format!(
                    "{location} is no longer in a script"
                ))),
            }
        }
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(self.selected) {
            cx.emit(TogetherEvent::Open(row.path.clone()));
        }
    }

    // ----- The clock -----

    /// The moment the first request left: where the clock starts.
    fn start(&self) -> Option<Instant> {
        self.rows.iter().filter_map(|r| r.moments.left()).min()
    }

    /// The time until the last one ended, or until now.
    fn elapsed(&self, now: Instant) -> Duration {
        let Some(start) = self.start() else {
            return Duration::ZERO;
        };
        self.rows
            .iter()
            .filter_map(|r| r.span(start, now))
            .map(|(offset, took)| offset + took)
            .max()
            .unwrap_or_default()
    }

    /// What happened, in the order it matters: `true` marks what went wrong.
    fn summary(&self, now: Instant) -> Vec<(String, bool)> {
        let total = self.rows.len();
        let count = |f: &dyn Fn(&Row) -> bool| self.rows.iter().filter(|r| f(r)).count();
        let going = count(&Row::is_going);
        let not_sent = count(&|r| r.problem().is_some() && r.moments.left().is_none());
        let cancelled = count(&|r| matches!(r.state, State::Cancelled { .. }));
        let errors = count(&|r| {
            r.exchange().is_some_and(|e| e.response().status >= 400)
                || (r.problem().is_some() && r.moments.left().is_some())
        });
        let mut parts = Vec::new();
        if errors > 0 {
            parts.push((plural(errors, "error", "errors"), true));
        }
        if not_sent > 0 {
            parts.push((format!("{not_sent} not sent"), true));
        }
        if cancelled > 0 {
            parts.push((format!("{cancelled} cancelled"), false));
        }
        if going > 0 {
            parts.push((format!("{} of {total} finished", total - going), false));
        } else if self.start().is_some() {
            let elapsed = format_duration(self.elapsed(now));
            parts.push((format!("Finished in {elapsed}"), false));
        }
        parts
    }

    // ----- Drawing -----

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let summary = self.summary(Instant::now());
        let spoken = summary
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        h_flex()
            .h(px(48.0))
            .flex_none()
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .min_w(px(60.0))
                    .truncate()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.name()),
            )
            .children(self.environment.clone().map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(colors.text_secondary)
                    .child(name)
            }))
            .child(
                h_flex()
                    .id("together-summary")
                    .role(gpui::Role::Status)
                    .aria_label(spoken)
                    .flex_none()
                    .gap_3()
                    .text_size(px(12.5))
                    .children(summary.into_iter().map(|(text, wrong)| {
                        div()
                            .text_color(if wrong {
                                colors.status_server_error
                            } else {
                                colors.text_secondary
                            })
                            .child(text)
                    })),
            )
            .child(div().flex_1())
            .child(if self.is_sending() {
                ui::button("cancel-all")
                    .debug_selector(|| "cancel-all".to_owned())
                    .outline()
                    .label("Cancel all")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_all(cx)))
            } else {
                ui::button("send-again")
                    .primary()
                    .label("Send again")
                    .tooltip_with_action("Send again", &SendRequest, Some(actions::WORKSPACE))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_again(cx)))
            })
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // The selected row shows a ring while the list has keyboard focus.
        let keyboard = window.last_input_was_keyboard() && self.focus.is_focused(window);
        let now = Instant::now();
        let clock = Clock {
            start: self.start().unwrap_or(now),
            now,
            length: scale(self.elapsed(now)),
        };
        range
            .filter(|ix| *ix < self.rows.len())
            .map(|ix| self.render_row(ix, keyboard, clock, cx))
            .collect()
    }

    fn render_row(
        &self,
        ix: usize,
        keyboard: bool,
        clock: Clock,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let row = &self.rows[ix];
        let selected = self.selected == ix;
        let status = row.status();
        let status_color = match &row.state {
            State::Going | State::Cancelled { .. } => colors.text_secondary,
            State::Done(_) => row.exchange().map_or(colors.status_server_error, |e| {
                status_color(e.response().status, cx)
            }),
        };
        let problem = row.problem();
        let time = row
            .exchange()
            .map_or_default(|e| format_duration(e.total_time()));
        let size = row
            .exchange()
            .map_or_default(|e| format_size(e.response().body.len()));
        let mut description = vec![status.clone()];
        description.extend(problem.clone());
        description.extend(
            [&time, &size]
                .into_iter()
                .filter(|t| !t.is_empty())
                .cloned(),
        );
        let method = row.method.map_or("—", method_label);
        let track = match problem {
            Some(problem) => div()
                .truncate()
                .text_color(colors.text_secondary)
                .child(problem),
            None => render_track(row, clock, cx),
        };
        let cancel = row.is_going().then(|| {
            ui::button(("cancel", ix))
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tooltip("Cancel")
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.cancel(ix, cx);
                }))
        });
        cells([
            h_flex()
                .gap(px(8.0))
                .child(ui::method_badge(row.method, method, cx).w(px(ui::BADGE_COLUMN_WIDTH)))
                .child(div().min_w_0().truncate().child(row.name.clone()))
                .children(row.number.map(|n| {
                    div()
                        .flex_none()
                        .text_color(colors.text_secondary)
                        .child(format!("#{n}"))
                })),
            div().truncate().text_color(status_color).child(status),
            track,
            number(colors.text_secondary).child(time),
            number(colors.text_secondary).child(size),
            div().children(cancel),
        ])
        .id(("together", ix))
        .role(gpui::Role::ListItem)
        .aria_label(format!("{method} {}", row.title()))
        .aria_description(description.join(", "))
        .aria_selected(selected)
        .h(px(ROW_HEIGHT))
        .rounded(theme.radius)
        .border_1()
        .border_color(if selected && keyboard {
            theme.ring
        } else {
            gpui::transparent_black()
        })
        .cursor_pointer()
        .when(selected, |d| d.bg(colors.selected))
        .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            window.focus(&this.focus, cx);
            this.select(ix, cx);
            if event.click_count() > 1 {
                this.open_selected(cx);
            }
        }))
        .into_any_element()
    }

    fn render_axis(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let scale = scale(self.elapsed(Instant::now()));
        let narrow = self.narrow;
        let this = cx.entity().downgrade();
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let now = bounds.size.width < px(LABELLED_CLOCK);
                if now != narrow {
                    // Drawing is under way: change it for the next frame.
                    window.on_next_frame(move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.narrow = now;
                            cx.notify();
                        })
                        .ok();
                    });
                }
            },
            |_, (), _, _| {},
        );
        let shown = (0..=DIVISIONS).filter(|n| !narrow || [0, DIVISIONS].contains(n));
        let ticks = div()
            .relative()
            .h(px(AXIS_HEIGHT))
            .child(measure.absolute().size_full())
            .children(shown.map(|n| {
                let label = format_tick(scale * u32::from(n) / u32::from(DIVISIONS));
                let tick = div().absolute().top_0().whitespace_nowrap().child(label);
                if n == DIVISIONS {
                    tick.right_0()
                } else {
                    tick.left(relative(f32::from(n) / f32::from(DIVISIONS)))
                }
            }));
        let header = cells([
            div().child("Request"),
            div().child("Status"),
            ticks,
            number(colors.text_secondary).child("Time"),
            number(colors.text_secondary).child("Size"),
            div(),
        ]);
        // The rows sit inside the list's padding and their own border.
        div()
            .flex_none()
            .px(px(7.0))
            .line_height(px(AXIS_HEIGHT))
            .text_size(px(11.5))
            .text_color(colors.text_secondary)
            .child(header)
    }

    fn render_response(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = self.rows.get(self.selected);
        v_flex()
            .size_full()
            .children(row.map(|row| {
                let method = row.method.map_or("—", method_label);
                h_flex()
                    .flex_none()
                    .h(px(44.0))
                    .px_3()
                    .gap_2()
                    .child(ui::method_badge(row.method, method, cx))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(row.title()),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::button("open-request")
                            .outline()
                            .small()
                            .label("Open request")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.open_selected(cx)),
                            ),
                    )
            }))
            .child(div().flex_1().min_h_0().child(self.response.clone()))
    }

    // ----- For tests -----

    /// Each request's name, status and what stands for its response.
    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|r| {
                let mut line = format!("{}: {}", r.title(), r.status());
                if let Some(problem) = r.problem() {
                    line = format!("{line} ({problem})");
                }
                line
            })
            .collect()
    }

    #[cfg(test)]
    pub fn summary_text(&self) -> Vec<String> {
        self.summary(Instant::now())
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    #[cfg(test)]
    pub fn response(&self) -> Entity<ResponsePanel> {
        self.response.clone()
    }
}

/// A line of the table: the request, its status, the clock, the time, the
/// size and a place for the row's button.
fn cells(cells: [Div; 6]) -> Div {
    let [name, status, clock, time, size, button] = cells;
    h_flex()
        .w_full()
        .px(px(8.0))
        .gap(px(12.0))
        .child(name.w(px(200.0)).min_w(px(120.0)).overflow_hidden())
        .child(status.w(px(170.0)).min_w(px(80.0)).truncate())
        .child(clock.flex_1().min_w(px(120.0)))
        .child(time.w(px(60.0)))
        .child(size.w(px(60.0)))
        .child(button.w(px(22.0)).flex_none())
}

fn number(color: Hsla) -> Div {
    div()
        .flex_none()
        .flex()
        .justify_end()
        .whitespace_nowrap()
        .text_color(color)
}

/// The row's bar on the shared clock: one colour until the response is
/// in, then where its time went.
fn render_track(row: &Row, clock: Clock, cx: &App) -> Div {
    let colors = theme::colors(cx);
    let border = cx.theme().border;
    let track = div()
        .relative()
        .h(px(BAR_HEIGHT))
        .children((0..DIVISIONS).map(|n| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(f32::from(n) / f32::from(DIVISIONS)))
                .w(px(1.0))
                .bg(border)
        }));
    let Some((offset, took)) = row.span(clock.start, clock.now) else {
        return track;
    };
    let parts = match row.exchange() {
        Some(exchange) => phases(exchange, cx).to_vec(),
        None => vec![(took, colors.text_secondary)],
    };
    let parts: Vec<_> = parts.into_iter().filter(|(d, _)| !d.is_zero()).collect();
    let whole: Duration = parts.iter().map(|(part, _)| *part).sum();
    let last = parts.len().saturating_sub(1);
    track.child(
        h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(share(offset, clock.length)))
            .w(relative(share(took, clock.length)))
            .min_w(px(2.0))
            .children(parts.into_iter().enumerate().map(|(ix, (part, color))| {
                div()
                    .h_full()
                    .w(relative(share(part, whole)))
                    .bg(color)
                    .when(ix == 0, |d| d.rounded_l(px(3.0)))
                    .when(ix == last, |d| d.rounded_r(px(3.0)))
            })),
    )
}

/// Where the exchange's time went, all its hops together: connecting,
/// waiting and downloading, each with its colour.
fn phases(exchange: &Exchange, cx: &App) -> [(Duration, Hsla); 3] {
    let sum = |f: &dyn Fn(&butter_core::http::Timing) -> Duration| {
        exchange.hops.iter().map(|hop| f(&hop.timing)).sum()
    };
    let [connect, wait, download] = phase_colors(cx);
    [
        (sum(&|t| t.dns + t.connect + t.tls), connect),
        (sum(&|t| t.send + t.wait), wait),
        (sum(&|t| t.download), download),
    ]
}

fn phase_colors(cx: &App) -> [Hsla; 3] {
    let colors = theme::colors(cx);
    [
        colors.timing_connect,
        colors.timing_wait,
        colors.timing_download,
    ]
}

fn render_legend(cx: &App) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(px(LEGEND_HEIGHT))
        .px(px(15.0))
        .gap_4()
        .text_size(px(11.5))
        .text_color(theme::colors(cx).text_secondary)
        .children(
            ["Connecting", "Waiting", "Downloading"]
                .into_iter()
                .zip(phase_colors(cx))
                .map(|(name, color)| {
                    h_flex()
                        .gap(px(6.0))
                        .child(div().size(px(10.0)).rounded(px(3.0)).bg(color))
                        .child(name)
                }),
        )
}

/// `part` of `whole`, from 0 to 1.
fn share(part: Duration, whole: Duration) -> f32 {
    if whole.is_zero() {
        return 0.0;
    }
    part.div_duration_f32(whole).clamp(0.0, 1.0)
}

/// How long the clock is: the shortest that holds `longest` in divisions of
/// a round number, such as 200 ms in steps of 50 ms.
fn scale(longest: Duration) -> Duration {
    let mut unit = Duration::from_millis(1);
    loop {
        for step in [1, 2, 3, 4, 5, 6, 8] {
            let whole = unit * step * u32::from(DIVISIONS);
            if whole >= longest {
                return whole;
            }
        }
        unit *= 10;
    }
}

fn format_tick(at: Duration) -> String {
    if at.is_zero() {
        "0 ms".to_owned()
    } else if at >= Duration::from_secs(1) && at.subsec_millis() == 0 {
        format!("{} s", at.as_secs())
    } else {
        format_duration(at)
    }
}

impl Focusable for TogetherView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TogetherView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows.len();
        let list = div()
            .id("together-rows")
            .role(gpui::Role::List)
            .aria_label("Results")
            .flex_1()
            .min_h_0()
            .px(px(6.0))
            .child(
                uniform_list("together-list", rows, cx.processor(Self::render_rows))
                    .track_scroll(&self.scroll)
                    .size_full(),
            );
        #[allow(clippy::cast_precision_loss, reason = "at most ROWS_SHOWN")]
        let height =
            AXIS_HEIGHT + ROW_HEIGHT * rows.clamp(2, ROWS_SHOWN) as f32 + LEGEND_HEIGHT + 2.0;
        v_flex()
            .id("together-view")
            .key_context(actions::TOGETHER)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &actions::SelectPrevious, _, cx| {
                this.select(this.selected.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectNext, _, cx| {
                this.select(this.selected + 1, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &actions::SelectLast, _, cx| {
                this.select(this.rows.len().saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleFolder, _, cx| {
                this.open_selected(cx);
            }))
            .size_full()
            .child(self.render_header(cx))
            .child(
                div().flex_1().min_h_0().child(
                    v_resizable("results-and-response")
                        .child(
                            resizable_panel()
                                .size(px(height))
                                .size_range(px(110.0)..px(f32::MAX))
                                .child(
                                    v_flex()
                                        .size_full()
                                        .child(self.render_axis(cx))
                                        .child(list)
                                        .child(render_legend(cx)),
                                ),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(140.0)..px(f32::MAX))
                                .child(self.render_response(cx)),
                        ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_has_round_divisions() {
        let ms = Duration::from_millis;
        for (longest, whole) in [(0, 4), (3, 4), (5, 8), (55, 80), (181, 200), (201, 240)] {
            assert_eq!(scale(ms(longest)), ms(whole), "for {longest} ms");
        }
        assert_eq!(scale(ms(7_300)), ms(8_000));
        assert_eq!(format_tick(ms(0)), "0 ms");
        assert_eq!(format_tick(ms(50)), "50 ms");
        assert_eq!(format_tick(ms(1_500)), "1.5 s");
        assert_eq!(format_tick(ms(2_000)), "2 s");
    }

    #[test]
    fn shares_stay_within_the_bar() {
        let ms = Duration::from_millis;
        assert!((share(ms(50), ms(200)) - 0.25).abs() < 1e-6);
        assert!((share(ms(300), ms(200)) - 1.0).abs() < 1e-6);
        assert!(share(ms(5), ms(0)).abs() < 1e-6);
    }
}
