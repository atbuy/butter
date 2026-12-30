//! The results of requests sent together, in a tab: a row for each request
//! with its status, time and size, and a bar on a clock they share, so what
//! overlapped and what was slowest shows at a glance. Below the rows is the
//! response of the one selected, or two of them compared.
//!
//! Two requests sent together are there to be compared, so they are from the
//! start. So are a request's last two sends, which weren't sent together.
//!
//! Each send is kept in the history as it ends. Closing the tab doesn't stop
//! the requests on their way; cancelling them does.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use butter_core::http::{Exchange, Hop, format_duration, format_size};
use butter_core::model::{Method, Request};
use butter_core::sending::Spot;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, px, relative, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::resizable::{resizable_panel, v_resizable};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use jiff::Zoned;

use crate::actions::{self, SendRequest};
use crate::also_check::{self, AlsoCheck, Item};
use crate::compare_view::{CompareEvent, CompareView, Side};
use crate::engine::{Outcome, Sent};
use crate::env_color;
use crate::flight::{
    self, Clock, DIVISIONS, Earlier, Flight, Label, State, Target, phase_colors, render_track,
};
use crate::history_list::{day_label, local_millis};
use crate::response_panel::{
    ResponsePanel, ResponsePanelEvent, SentTo, View, environments_menu, status_color,
};
use crate::session::{Session, SessionEvent};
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
/// How many rows show before the list scrolls, until it is resized.
const ROWS_SHOWN: usize = 8;
/// The narrowest clock with room for the times between its two ends.
const LABELLED_CLOCK: f32 = 280.0;
/// How often the bars grow while requests are on their way.
const FRAME: Duration = Duration::from_millis(50);

/// Requests to send together, and how many times each.
pub type Group = Vec<Target>;

pub enum TogetherEvent {
    /// Open this request in its own tab.
    Open(PathBuf),
    /// Send these again, as they are now, with the results shown here.
    SendAgain(Group),
    /// Show this script line or assertion.
    GoTo(Spot),
    /// Show what the API spec says of the operation this request was sent
    /// to.
    ShowOperation(PathBuf, SentTo),
    /// Something to tell, such as a link to a script that has gone.
    Notice(String),
}

/// The last two sends of a request, to compare.
#[derive(Clone)]
pub struct LastTwo {
    pub path: PathBuf,
    pub name: String,
    pub earlier: Earlier,
    pub latest: Earlier,
}

pub struct TogetherView {
    session: Entity<Session>,
    /// Tells this tab from others of its kind.
    number: usize,
    environment: Option<String>,
    rows: Vec<Flight>,
    /// Whether they are the last two sends of a request: sending again
    /// compares the new one with the latest of them.
    last_two: bool,
    /// Counts the sends of the whole group, so one that ends late isn't
    /// taken for the group's next.
    round: usize,
    selected: usize,
    /// The row compared with the one selected.
    other: Option<usize>,
    /// The environments they can be compared with too.
    also: AlsoCheck,
    response: Entity<ResponsePanel>,
    compare: Entity<CompareView>,
    /// Whether the clock is too narrow for all its times.
    narrow: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    tick: Task<()>,
    _subscriptions: [Subscription; 4],
}

impl EventEmitter<TogetherEvent> for TogetherView {}

impl TogetherView {
    pub fn new(
        session: Entity<Session>,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let response = cx.new(|_| ResponsePanel::new().read_only().leading_to_spec());
        let compare = cx.new(|cx| CompareView::new(session.clone(), cx));
        let subscriptions = [
            cx.subscribe_in(&response, window, Self::on_response_event),
            cx.subscribe(&compare, |_, _, CompareEvent::Notice(message), cx| {
                cx.emit(TogetherEvent::Notice(message.clone()));
            }),
            cx.observe(&session, |this, _, cx| this.look_elsewhere(cx)),
            cx.subscribe(&session, |this, _, event, cx| {
                if matches!(event, SessionEvent::SpecsRead) {
                    this.also.forget();
                    this.look_elsewhere(cx);
                }
            }),
        ];
        Self {
            session,
            number,
            environment: None,
            rows: Vec::new(),
            last_two: false,
            round: 0,
            selected: 0,
            other: None,
            also: AlsoCheck::new(),
            response,
            compare,
            narrow: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            tick: Task::ready(()),
            _subscriptions: subscriptions,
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
            (Some(_), [first, _]) => format!("Compare {}", first.name),
            (None, [_, _]) => "Compare 2 requests".to_owned(),
            (Some(_), [first, _, ..]) => format!("{} × {}", first.name, self.rows.len()),
            _ => plural(self.rows.len(), "request", "requests"),
        }
    }

    /// Whether it is two requests, shown to be compared.
    pub fn is_pair(&self) -> bool {
        self.rows.len() == 2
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
        self.rows.iter().any(Flight::is_going)
    }

    /// Sends each of `requests` as many times as it says, all together, in
    /// place of the results shown. With `again` they are those shown.
    pub fn send(&mut self, requests: &[(Target, Request)], again: bool, cx: &mut Context<Self>) {
        if self.is_sending() || requests.is_empty() {
            return;
        }
        let session = self.session.read(cx);
        self.environment = session.environment().map(str::to_owned);
        let mut jobs = Vec::new();
        for (target, request) in requests {
            let environment = target.environment.name(session).map(str::to_owned);
            for n in 1..=target.times {
                let label = Label {
                    name: request.name.clone().into(),
                    number: (target.times > 1).then_some(n),
                    choice: target.environment.clone(),
                };
                let job = session.job_with(&target.path, request.clone(), environment.clone());
                jobs.push((label, job));
            }
        }
        self.last_two &= again && jobs.len() == 1;
        for (_, job) in &mut jobs {
            job.several = !self.last_two;
        }
        self.also.forget();
        // The latest that has a response stays, to compare the new one with.
        let mut kept = std::mem::take(&mut self.rows);
        kept.retain(|_| self.last_two);
        if let Some(latest) = kept.iter().rposition(|row| row.exchange().is_some()) {
            self.rows.push(kept.swap_remove(latest));
        }
        for row in &mut self.rows {
            row.set_earlier();
        }
        let first = self.rows.len();
        self.round += 1;
        let round = self.round;
        let session = self.session.clone();
        let sent = flight::launch(jobs, &session, cx, move |this, ix, sent, cx| {
            this.finished(round, first + ix, sent, cx);
        });
        self.rows.extend(sent);
        self.show_rows(cx);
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

    /// Compares the last two sends of a request.
    pub fn compare_last_two(&mut self, two: LastTwo, cx: &mut Context<Self>) {
        let LastTwo {
            path,
            name,
            earlier,
            latest,
        } = two;
        self.round += 1;
        self.last_two = true;
        self.rows = [earlier, latest]
            .into_iter()
            .map(|sent| {
                let method = method_of(&sent.sent);
                Flight::ended(path.clone(), name.clone().into(), method, sent)
            })
            .collect();
        self.also.forget();
        self.show_rows(cx);
        cx.notify();
    }

    /// Shows the first of new rows, or compares them when there are two.
    fn show_rows(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        self.other = self.is_pair().then_some(1);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.show_selected(cx);
    }

    fn finished(&mut self, round: usize, ix: usize, sent: Arc<Sent>, cx: &mut Context<Self>) {
        if round != self.round {
            return;
        }
        if let Some(row) = self.rows.get_mut(ix)
            && row.is_going()
        {
            row.state = State::Done(sent);
            if self.is_selected(ix) {
                self.show_selected(cx);
            }
            self.look_elsewhere(cx);
            cx.notify();
        }
    }

    // ----- Other environments -----

    /// Finds out which other environments the requests can be compared
    /// with, once all have ended, and how they compare with those chosen
    /// now. Nothing is sent.
    fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if self.is_sending() || !self.also.is_due(session) {
            return;
        }
        let items: Vec<Item> = self
            .rows
            .iter()
            .map(|row| Item {
                path: row.path.clone(),
                environment: row.environment.clone(),
                answered: match (&row.request, &row.state) {
                    (Some(request), State::Done(sent)) => {
                        Some((Arc::clone(request), Arc::clone(sent)))
                    }
                    _ => None,
                },
            })
            .collect();
        let (collection, local) = (Arc::clone(session.collection()), session.local().clone());
        // The last two sends of a request have only its own choice.
        let several = !self.last_two;
        self.also.work = cx.spawn(async move |this, cx| {
            let work = async move { also_check::look(&collection, &local, several, &items) };
            let found = cx.background_spawn(work).await;
            this.update(cx, |this, cx| {
                this.also.offered = found.offered;
                for (row, compared) in this.rows.iter_mut().zip(found.compared) {
                    if compared.is_some() {
                        row.elsewhere = compared;
                    }
                }
                this.show_elsewhere(cx);
                cx.notify();
            })
            .ok();
        });
    }

    /// Has the response shown say how it compares now.
    fn show_elsewhere(&mut self, cx: &mut Context<Self>) {
        let elsewhere = self
            .rows
            .get(self.selected)
            .and_then(|r| r.elsewhere.clone());
        let colors = also_check::colors(self.session.read(cx).collection());
        self.response.update(cx, |response, cx| {
            response.set_environment_colors(colors);
            if let Some(elsewhere) = elsewhere {
                response.set_elsewhere(elsewhere, cx);
            }
        });
    }

    /// Compares all of them with this environment too, or no longer.
    pub fn also_check(&mut self, environment: &str, check: bool, cx: &mut Context<Self>) {
        // What is shown follows the session.
        let kept = self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_several_also_check(environment, check), cx)
        });
        if let Err(message) = kept {
            cx.emit(TogetherEvent::Notice(message));
        }
    }

    /// Shows how row `ix` differs from other environments.
    fn show_differences(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.select(ix, None, cx);
        self.response.update(cx, |r, cx| r.show(View::Tests, cx));
    }

    fn render_also_check(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.last_two || self.also.offered.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        let choose = move |environment: &str, check: bool, cx: &mut App| {
            this.update(cx, |this, cx| this.also_check(environment, check, cx))
                .ok();
        };
        let going = self.is_sending();
        let menu = environments_menu("Also check with", &self.also.offered, going, choose, cx);
        let label = div()
            .text_color(theme::colors(cx).text_secondary)
            .child("Also check with");
        Some(
            h_flex()
                .flex_none()
                .gap_2()
                .child(label)
                .child(menu)
                .into_any_element(),
        )
    }

    /// What the column of how they compare is called, when there is one.
    fn elsewhere_column(&self) -> Option<String> {
        let fits: Vec<_> = self.rows.iter().flat_map(Flight::fits).collect();
        also_check::column(fits.iter())
    }

    /// Row `ix`'s part of that column.
    fn render_fits(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let fits = self.rows[ix].fits();
        let words = also_check::in_words(&fits).join("\n");
        let differs = fits.iter().any(|fit| fit.differences > 0);
        also_check::mark(&fits, cx)
            .id(("elsewhere", ix))
            .when(!words.is_empty(), |d| {
                d.tooltip(move |window, cx| ui::tooltip(words.clone()).build(window, cx))
            })
            .when(differs, |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                    this.show_differences(ix, cx);
                }))
            })
            .into_any_element()
    }

    /// Asks for the requests to be sent again, unless they still are.
    pub fn send_again(&mut self, cx: &mut Context<Self>) {
        if !self.is_sending() {
            let mut group = Group::new();
            let rows = if self.last_two {
                &self.rows[..1]
            } else {
                &self.rows[..]
            };
            for row in rows {
                match group.last_mut() {
                    Some(target) if target.path == row.path && target.environment == row.choice => {
                        target.times += 1;
                    }
                    _ => group.push(Target {
                        path: row.path.clone(),
                        times: 1,
                        environment: row.choice.clone(),
                    }),
                }
            }
            cx.emit(TogetherEvent::SendAgain(group));
        }
    }

    pub fn cancel(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.rows.get_mut(ix).is_some_and(Flight::cancel) {
            if self.is_selected(ix) {
                self.show_selected(cx);
            }
            self.look_elsewhere(cx);
            cx.notify();
        }
    }

    fn cancel_all(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.rows.len() {
            self.cancel(ix, cx);
        }
    }

    /// A request or folder was renamed or moved.
    pub fn moved(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        for row in &mut self.rows {
            if let Some(path) = crate::paths::moved(&row.path, old, new) {
                row.path = path;
            }
        }
        if let Some((left, right)) = self.pair() {
            let paths = [left, right].map(|ix| self.rows[ix].path.clone());
            self.compare.update(cx, |c, _| c.moved(paths));
        }
    }

    // ----- The response -----

    /// Whether row `ix` is selected, or compared with the one selected.
    fn is_selected(&self, ix: usize) -> bool {
        self.selected == ix || self.other == Some(ix)
    }

    /// The two rows compared, in order.
    fn pair(&self) -> Option<(usize, usize)> {
        let other = self.other.filter(|other| *other < self.rows.len())?;
        let (a, b) = (self.selected.min(other), self.selected.max(other));
        (a != b && b < self.rows.len()).then_some((a, b))
    }

    /// Selects row `ix`: alone, or together with the one it is compared to.
    fn select(&mut self, ix: usize, other: Option<usize>, cx: &mut Context<Self>) {
        if ix < self.rows.len() {
            self.selected = ix;
            self.other = other.filter(|other| *other != ix);
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            self.show_selected(cx);
            cx.notify();
        }
    }

    /// Selects row `ix` too, to compare it with the one selected first.
    fn extend_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let first = self.other.unwrap_or(self.selected);
        self.select(ix, Some(first), cx);
    }

    /// Compares the two there are.
    fn compare_both(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_pair() {
            self.select(0, Some(1), cx);
            window.focus(&self.compare.focus_handle(cx), cx);
        }
    }

    /// Shows the response of the row selected, or the two selected
    /// compared.
    fn show_selected(&mut self, cx: &mut Context<Self>) {
        let Some((left, right)) = self.pair() else {
            self.show_response(cx);
            return;
        };
        let rows = [left, right].map(|ix| &self.rows[ix]);
        let sides = rows.map(|row| {
            let State::Done(sent) = &row.state else {
                return None;
            };
            row.exchange()?;
            Some(Side {
                path: row.path.clone(),
                sent: Arc::clone(sent),
                kept: row.kept,
                cut: row.cut,
            })
        });
        let message = if rows.iter().any(|row| row.is_going()) {
            None
        } else {
            let mut without = rows.iter().filter(|row| row.exchange().is_none());
            without.next().map(|row| {
                if without.next().is_some() {
                    "Neither has a response to compare.".to_owned()
                } else {
                    format!("{} has no response to compare.", self.described(row))
                }
            })
        };
        self.compare.update(cx, |compare, cx| match sides {
            [Some(left), Some(right)] => compare.show([left, right], cx),
            _ => compare.clear(message, cx),
        });
    }

    /// The request in words, with what tells it from the one it is compared
    /// with.
    fn described(&self, row: &Flight) -> String {
        let title = format!("“{}”", row.title());
        match &row.environment {
            Some(environment) if self.only_request().is_some() && row.number.is_none() => {
                format!("{title} with {environment}")
            }
            _ => title,
        }
    }

    fn show_response(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        let now = Instant::now();
        let took = row.took(now).unwrap_or_default();
        let since = row.left().unwrap_or(now);
        self.response.update(cx, |r, cx| match &row.state {
            State::Going => r.set_sending_since(since, cx),
            State::Done(sent) => r.set_shared(Arc::clone(sent), cx),
            State::Cancelled { .. } => r.set_cancelled_after(took, cx),
        });
        self.show_elsewhere(cx);
    }

    fn on_response_event(
        &mut self,
        _: &Entity<ResponsePanel>,
        event: &ResponsePanelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ResponsePanelEvent::ShowOperation(sent) = event
            && let Some(row) = self.rows.get(self.selected)
        {
            let path = row.path.clone();
            cx.emit(TogetherEvent::ShowOperation(path, sent.clone()));
        }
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
        self.rows.iter().filter_map(Flight::left).min()
    }

    /// The time until the last one ended, or until now.
    fn elapsed(&self, now: Instant) -> Duration {
        let start = self.start().unwrap_or(now);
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
        let count = |f: &dyn Fn(&Flight) -> bool| self.rows.iter().filter(|r| f(r)).count();
        let going = count(&Flight::is_going);
        let not_sent = count(&|r| r.problem().is_some() && r.left().is_none());
        let cancelled = count(&|r| matches!(r.state, State::Cancelled { .. }));
        let errors = count(&|r| {
            r.exchange().is_some_and(|e| e.response().status >= 400)
                || (r.problem().is_some() && r.left().is_some())
        });
        let mut parts = Vec::new();
        if errors > 0 {
            parts.push((plural(errors, "error", "errors"), true));
        }
        if not_sent > 0 {
            parts.push((format!("{not_sent} not sent"), true));
        }
        if cancelled > 0 {
            parts.push((format!("{cancelled} canceled"), false));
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
            .children(self.render_also_check(cx))
            .child(self.render_send(cx))
    }

    /// Sends them again, or stops those on their way.
    fn render_send(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if self.is_sending() {
            return ui::button("cancel-all")
                .debug_selector(|| "cancel-all".to_owned())
                .outline()
                .label(if self.last_two {
                    "Cancel"
                } else {
                    "Cancel all"
                })
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cancel_all(cx)));
        }
        let label = if self.is_pair() && !self.last_two {
            "Send both"
        } else {
            "Send again"
        };
        ui::button("send-again")
            .primary()
            .label(label)
            .tooltip_with_action(label, &SendRequest, Some(actions::WORKSPACE))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_again(cx)))
    }

    /// Two requests to compare: their rows, and the button to send them.
    fn render_pair(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let keyboard = theme::in_use(&self.focus, window);
        let clock = self.clock();
        let column = self.elsewhere_column().is_some();
        let rows: Vec<_> = (0..self.rows.len())
            .map(|ix| self.render_row(ix, keyboard, clock, column, cx))
            .collect();
        h_flex()
            .flex_none()
            .pl(px(6.0))
            .pr_3()
            .py(px(6.0))
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                v_flex()
                    .id("together-rows")
                    .role(gpui::Role::List)
                    .aria_label("Results")
                    .flex_1()
                    .min_w_0()
                    .children(rows),
            )
            .children(self.render_also_check(cx))
            .child(self.render_send(cx))
    }

    fn clock(&self) -> Clock {
        let now = Instant::now();
        Clock {
            start: self.start().unwrap_or(now),
            now,
            length: scale(self.elapsed(now)),
        }
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let keyboard = theme::in_use(&self.focus, window);
        let clock = self.clock();
        let column = self.elsewhere_column().is_some();
        range
            .filter(|ix| *ix < self.rows.len())
            .map(|ix| self.render_row(ix, keyboard, clock, column, cx))
            .collect()
    }

    fn render_row(
        &self,
        ix: usize,
        keyboard: bool,
        clock: Clock,
        column: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let row = &self.rows[ix];
        let selected = self.is_selected(ix);
        // Of two, both being compared needs no marking.
        let marked = selected && (keyboard || !(self.is_pair() && self.pair().is_some()));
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
        let origin = self.is_pair().then(|| self.origin(row, cx));
        let mut description: Vec<String> = origin.iter().map(|(name, _)| name.clone()).collect();
        description.push(status.clone());
        description.extend(problem.clone());
        description.extend(
            [&time, &size]
                .into_iter()
                .filter(|t| !t.is_empty())
                .cloned(),
        );
        description.extend(also_check::in_words(&row.fits()));
        let method = row.method.map_or("—", method_label);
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
        cells(
            self.is_pair(),
            [
                render_name(row, method, origin, cx),
                div().truncate().text_color(status_color).child(status),
                self.render_clock(ix, problem, clock, cx),
                number(colors.text_secondary).child(time),
                number(colors.text_secondary).child(size),
                div().children(cancel),
            ],
            column.then(|| self.render_fits(ix, cx)),
        )
        .id(("together", ix))
        .role(gpui::Role::ListItem)
        .aria_label(format!("{method} {}", row.title()))
        .aria_description(description.join(", "))
        .aria_selected(selected)
        .h(px(ROW_HEIGHT))
        .rounded(theme.radius)
        .cursor_pointer()
        .when(marked, |d| d.bg(theme::selected_row(true, keyboard, cx)))
        .when(!marked, |d| d.hover(|s| s.bg(colors.raised)))
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            window.focus(&this.focus, cx);
            let modifiers = event.modifiers();
            if modifiers.shift || modifiers.secondary(cx) {
                this.extend_to(ix, cx);
                return;
            }
            this.select(ix, None, cx);
            if event.click_count() > 1 {
                this.open_selected(cx);
            }
        }))
        .context_menu(self.row_menu(ix, cx))
        .into_any_element()
    }

    /// Where row `ix`'s time went, or why it has no response.
    fn render_clock(&self, ix: usize, problem: Option<String>, clock: Clock, cx: &App) -> Div {
        if let Some(problem) = problem {
            return div()
                .truncate()
                .text_color(theme::colors(cx).text_secondary)
                .child(problem);
        }
        let row = &self.rows[ix];
        let track = render_track(row, clock, cx);
        // Two have no legend below them to say what the colours are.
        match row.phases_in_words().filter(|_| self.is_pair()) {
            Some(words) => div().child(
                track
                    .id(("clock", ix))
                    .tooltip(move |window, cx| ui::tooltip(words.clone()).build(window, cx)),
            ),
            None => track,
        }
    }

    /// The right-click menu of row `ix`.
    fn row_menu(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static + use<>
    {
        let this = cx.entity().downgrade();
        let first = self.other.unwrap_or(self.selected);
        let with = self
            .rows
            .get(first)
            .filter(|_| first != ix)
            .map(|row| format!("Compare with {}", row.title()));
        move |menu, _, _| {
            let (compare, open) = (this.clone(), this.clone());
            let menu = match &with {
                Some(label) => menu.item(
                    PopupMenuItem::new(label.clone())
                        .icon(Icon::empty().path("icons/diff.svg"))
                        .on_click(move |_, _, cx| {
                            compare
                                .update(cx, |this, cx| this.select(ix, Some(first), cx))
                                .ok();
                        }),
                ),
                None => menu,
            };
            menu.item(
                PopupMenuItem::new("Open request")
                    .icon(Icon::empty().path("icons/external-link.svg"))
                    .on_click(move |_, _, cx| {
                        open.update(cx, |this, cx| {
                            if let Some(row) = this.rows.get(ix) {
                                cx.emit(TogetherEvent::Open(row.path.clone()));
                            }
                        })
                        .ok();
                    }),
            )
        }
    }

    /// What tells one of two apart: the environment it was sent with, and
    /// when, for one sent earlier.
    fn origin(&self, row: &Flight, cx: &App) -> (String, Option<Hsla>) {
        let session = self.session.read(cx);
        let color = row
            .environment
            .as_deref()
            .and_then(|name| session.collection().environment(name))
            .and_then(env_color::of);
        let mut text = row
            .environment
            .clone()
            .unwrap_or_else(|| "No environment".to_owned());
        if let Some(sent) = row.earlier {
            let millis = sent.duration_since(UNIX_EPOCH).unwrap_or_default();
            let when = local_millis(u64::try_from(millis.as_millis()).unwrap_or(u64::MAX));
            let now = Zoned::now();
            text.push_str(", ");
            if when.date() != now.date() {
                text.push_str(&day_label(&when, &now));
                text.push(' ');
            }
            text.push_str(&when.strftime("%H:%M:%S").to_string());
        }
        (text, color)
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
        let header = cells(
            false,
            [
                div().child("Request"),
                div().child("Status"),
                ticks,
                number(colors.text_secondary).child("Time"),
                number(colors.text_secondary).child("Size"),
                div(),
            ],
            self.elsewhere_column().map(|name| {
                div()
                    .w(px(also_check::MARK_WIDTH))
                    .flex_none()
                    .truncate()
                    .child(name)
                    .into_any_element()
            }),
        );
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
                    .when(self.is_pair(), |d| {
                        d.child(
                            ui::button("compare")
                                .debug_selector(|| "compare".to_owned())
                                .outline()
                                .small()
                                .label("Compare")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.compare_both(window, cx);
                                })),
                        )
                    })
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

    /// What each row says of other environments.
    #[cfg(test)]
    pub fn fits(&self) -> Vec<String> {
        let rows = self.rows.iter();
        rows.map(|row| also_check::in_words(&row.fits()).join(", "))
            .collect()
    }

    /// The same as each was sent, which is what the history has.
    #[cfg(test)]
    pub fn fits_when_sent(&self) -> Vec<String> {
        let in_words = |sent: &Sent| {
            let all = sent.report.elsewhere.iter();
            let fits: Vec<_> = all
                .map(butter_core::specification::Elsewhere::in_short)
                .collect();
            also_check::in_words(&fits).join(", ")
        };
        let rows = self.rows.iter();
        rows.map(|row| match &row.state {
            State::Done(sent) => in_words(sent),
            _ => String::new(),
        })
        .collect()
    }

    /// What the menu of other environments offers.
    #[cfg(test)]
    pub fn offered(&self) -> Vec<String> {
        let offered = self.also.offered.iter();
        offered
            .map(crate::response_panel::OtherEnvironment::line)
            .collect()
    }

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

    #[cfg(test)]
    pub fn rows_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The comparison, when two rows are.
    #[cfg(test)]
    pub fn comparison(&self) -> Option<Entity<CompareView>> {
        self.pair().map(|_| self.compare.clone())
    }

    /// What tells the rows apart, as shown next to their names.
    #[cfg(test)]
    pub fn origins(&self, cx: &App) -> Vec<String> {
        self.rows.iter().map(|r| self.origin(r, cx).0).collect()
    }
}

/// A line of the table: the request, its status, the clock, the time, the
/// size, how it compares with other environments, and a place for the row's
/// button.
fn cells(pair: bool, cells: [Div; 6], elsewhere: Option<AnyElement>) -> Div {
    // Two are told apart by more than their names, so those have more room and
    // the others give way first.
    let (width, least, least_other) = if pair {
        (320.0, 190.0, [60.0, 24.0])
    } else {
        (200.0, 120.0, [80.0, 120.0])
    };
    let [name, status, clock, time, size, button] = cells;
    h_flex()
        .w_full()
        .px(px(8.0))
        .gap(px(12.0))
        .child(name.w(px(width)).min_w(px(least)).overflow_hidden())
        .child(status.w(px(170.0)).min_w(px(least_other[0])).truncate())
        .child(clock.flex_1().min_w(px(least_other[1])))
        .child(time.w(px(60.0)))
        .child(size.w(px(60.0)))
        .children(elsewhere)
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

/// The request's name, with what tells it from the one it is compared with.
fn render_name(
    row: &Flight,
    method: &'static str,
    origin: Option<(String, Option<Hsla>)>,
    cx: &App,
) -> Div {
    let quiet = theme::colors(cx).text_secondary;
    let number = row
        .number
        .map(|n| div().flex_none().text_color(quiet).child(format!("#{n}")));
    let origin = origin.map(|(name, color)| {
        let marker = env_color::marker(color, cx).size(px(12.0)).flex_none();
        h_flex()
            .flex_none()
            .max_w(px(180.0))
            .gap(px(6.0))
            .text_color(quiet)
            .children(row.environment.is_some().then_some(marker))
            .child(div().min_w_0().truncate().child(name))
    });
    h_flex()
        .gap(px(8.0))
        .child(ui::method_badge(row.method, method, cx).w(px(ui::BADGE_COLUMN_WIDTH)))
        .child(div().min_w_0().truncate().child(row.name.clone()))
        .children(number)
        .children(origin)
}

/// The method a finished request was sent with.
fn method_of(sent: &Sent) -> Option<Method> {
    let hops: &[Hop] = match &sent.outcome {
        Outcome::Response(Exchange { hops }) => hops,
        Outcome::NotSent(err) => &err.hops,
        Outcome::NotPrepared(_) => &[],
    };
    hops.first()?.request.method.parse().ok()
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
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.is_pair() && self.pair().is_some() {
            self.compare.focus_handle(cx)
        } else {
            self.focus.clone()
        }
    }
}

impl TogetherView {
    /// More than two requests: the table of them, over what is selected.
    fn render_table(&self, bottom: AnyElement, cx: &mut Context<Self>) -> AnyElement {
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
                                .child(bottom),
                        ),
                ),
            )
            .into_any_element()
    }
}

impl Render for TogetherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bottom = if self.pair().is_some() {
            self.compare.clone().into_any_element()
        } else {
            self.render_response(cx).into_any_element()
        };
        let content = if self.is_pair() {
            v_flex()
                .size_full()
                .child(self.render_pair(window, cx))
                .child(div().flex_1().min_h_0().child(bottom))
                .into_any_element()
        } else {
            self.render_table(bottom, cx)
        };
        div()
            .id("together-view")
            .key_context(actions::TOGETHER)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &actions::SelectPrevious, _, cx| {
                this.select(this.selected.saturating_sub(1), None, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectNext, _, cx| {
                let last = this.rows.len().saturating_sub(1);
                this.select((this.selected + 1).min(last), None, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectFirst, _, cx| {
                this.select(0, None, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectLast, _, cx| {
                this.select(this.rows.len().saturating_sub(1), None, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ExtendPrevious, _, cx| {
                this.extend_to(this.selected.saturating_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ExtendNext, _, cx| {
                let last = this.rows.len().saturating_sub(1);
                this.extend_to((this.selected + 1).min(last), cx);
            }))
            .on_action(cx.listener(|this, _: &actions::ToggleFolder, window, cx| {
                if this.focus.is_focused(window) {
                    this.open_selected(cx);
                } else {
                    // Enter on a button presses it.
                    cx.propagate();
                }
            }))
            .size_full()
            .child(content)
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
}
