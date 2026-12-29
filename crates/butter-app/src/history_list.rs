//! The requests sent from the collection, newest first and grouped by day,
//! in the sidebar's History view. A search narrows them by name, URL,
//! method or status.

use butter_core::history::{RunSummary, Summary};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    UniformListScrollHandle, WeakEntity, Window, div, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use jiff::{Timestamp, Zoned, tz::TimeZone};

use crate::actions::{
    self, DeleteItem, SelectFirst, SelectLast, SelectNext, SelectPrevious, ShowHistory,
    ShowRequests, ToggleFolder,
};
use crate::agents;
use crate::response_panel::{error_title, status_color};
use crate::session::Session;
use crate::sidebar::{ROW_HEIGHT, TOOLBAR_HEIGHT};
use crate::theme;
use crate::ui::{self, Inactive as _};

pub enum HistoryListEvent {
    /// Show this sent request.
    Open(String),
    /// Show this collection run.
    OpenRun(String),
    /// Put this sent request back in its editor.
    Restore(String),
}

enum Row {
    Day(SharedString),
    Sent(Box<Summary>),
    /// A collection run, in place of the requests it sent.
    Run(Box<RunSummary>),
}

impl Row {
    /// The entry's or run's id; none for a day's heading.
    fn id(&self) -> Option<&str> {
        match self {
            Row::Day(_) => None,
            Row::Sent(summary) => Some(&summary.id),
            Row::Run(run) => Some(&run.id),
        }
    }
}

pub struct HistoryList {
    session: Entity<Session>,
    rows: Vec<Row>,
    /// The selected entry's id.
    selected: Option<String>,
    search: Entity<InputState>,
    query: String,
    /// Whether only what AI agents sent is shown.
    only_agents: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<HistoryListEvent> for HistoryList {}

impl HistoryList {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search history"));
        let subscriptions = [
            cx.observe(&session, |this, _, cx| this.rebuild(cx)),
            cx.observe_global::<agents::State>(Self::rebuild),
            cx.subscribe_in(&search, window, |this, input, event, _, cx| match event {
                InputEvent::Change => {
                    this.query = input.read(cx).value().to_string();
                    this.rebuild(cx);
                }
                InputEvent::PressEnter { .. } => this.open_selected(cx),
                _ => {}
            }),
        ];
        let mut this = Self {
            session,
            rows: Vec::new(),
            selected: None,
            search,
            query: String::new(),
            only_agents: false,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.rebuild(cx);
        this
    }

    #[cfg(test)]
    pub(crate) fn search_field(&self) -> &Entity<InputState> {
        &self.search
    }

    /// The list as the session has it, searched, with a heading per day.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let now = Zoned::now();
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let only_agents = self.only_agents && agents::enabled(cx);
        let session = self.session.read(cx);
        let runs = session.runs();
        // A run's sends are shown as the run; sends of a run that wasn't
        // kept, as after a crash, are shown on their own.
        let sent = session.history().iter().filter(|s| {
            s.run
                .as_deref()
                .is_none_or(|id| !runs.iter().any(|r| r.id == id))
        });
        let mut items: Vec<Row> = sent
            .filter(|s| matches(s, &words) && (!only_agents || s.agent.is_some()))
            .map(|s| Row::Sent(Box::new(s.clone())))
            .chain(
                runs.iter()
                    .filter(|r| !only_agents && run_matches(r, &words))
                    .map(|r| Row::Run(Box::new(r.clone()))),
            )
            .collect();
        // Newest first; ids sort by time.
        items.sort_by(|a, b| b.id().cmp(&a.id()));
        let mut rows = Vec::new();
        let mut day = None;
        for item in items {
            let millis = match &item {
                Row::Sent(s) => s.time,
                Row::Run(r) => r.time,
                Row::Day(_) => continue,
            };
            let when = local_millis(millis);
            if day != Some(when.date()) {
                day = Some(when.date());
                rows.push(Row::Day(day_label(&when, &now).into()));
            }
            rows.push(item);
        }
        self.rows = rows;
        if self.selected_row().is_none() {
            self.selected = None;
        }
        cx.notify();
    }

    /// How many requests and runs are listed.
    #[cfg(test)]
    pub fn listed(&self) -> usize {
        self.entry_rows().count()
    }

    fn selected_row(&self) -> Option<usize> {
        let id = self.selected.as_ref()?;
        self.rows.iter().position(|r| r.id() == Some(id.as_str()))
    }

    fn entry_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.id().is_some())
            .map(|(ix, _)| ix)
    }

    fn select_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.rows.get(ix).and_then(Row::id) {
            self.selected = Some(id.to_owned());
            // Its day heading comes into view with the first entry.
            let top = if ix > 0 && matches!(self.rows[ix - 1], Row::Day(_)) {
                ix - 1
            } else {
                ix
            };
            self.scroll.scroll_to_item(top, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            return;
        };
        match &self.rows[ix] {
            Row::Sent(s) => cx.emit(HistoryListEvent::Open(s.id.clone())),
            Row::Run(r) => cx.emit(HistoryListEvent::OpenRun(r.id.clone())),
            Row::Day(_) => {}
        }
    }

    /// Puts the focus in the list, the newest entry selected if none is.
    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.entry_rows().next();
        if self.selected.is_none()
            && let Some(first) = first
        {
            self.select_row(first, cx);
        }
        window.focus(&self.focus, cx);
    }

    fn on_select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected_row();
        let previous = self
            .entry_rows()
            .filter(|ix| current.is_none_or(|c| *ix < c))
            .last();
        if let Some(ix) = previous.or_else(|| self.entry_rows().next()) {
            self.select_row(ix, cx);
        }
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected_row();
        let next = self.entry_rows().find(|ix| current.is_none_or(|c| *ix > c));
        if let Some(ix) = next.or(current) {
            self.select_row(ix, cx);
        }
    }

    fn on_select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        let first = self.entry_rows().next();
        if let Some(ix) = first {
            self.select_row(ix, cx);
        }
    }

    fn on_select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let last = self.entry_rows().last();
        if let Some(ix) = last {
            self.select_row(ix, cx);
        }
    }

    fn on_open(&mut self, _: &ToggleFolder, _: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(cx);
    }

    /// Forgets the selected entry, and selects the one that takes its place.
    fn on_delete(&mut self, _: &DeleteItem, _: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_row() else {
            return;
        };
        let Some(id) = self.selected.clone() else {
            return;
        };
        let next = self
            .entry_rows()
            .find(|r| *r > ix)
            .or_else(|| self.entry_rows().filter(|r| *r < ix).last())
            .and_then(|r| self.rows[r].id().map(str::to_owned));
        let is_run = matches!(self.rows[ix], Row::Run(_));
        self.selected = next;
        self.session.update(cx, |s, cx| {
            if is_run {
                s.forget_run(&id, cx);
            } else {
                s.forget(&id, cx);
            }
        });
    }

    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.clone();
        let name = session.read(cx).collection().name.clone();
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let session = session.clone();
            alert
                .title(format!("Clear the history of “{name}”?"))
                .footer(ui::dialog::buttons(
                    ui::dialog::ok("Clear history", focus).danger(),
                    cx,
                ))
                .on_ok(move |_, _, cx| {
                    session.update(cx, Session::clear_history);
                    true
                })
        });
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let keyboard = theme::in_use(&self.focus, window);
        range.map(|ix| self.render_row(ix, keyboard, cx)).collect()
    }

    fn render_row(&self, ix: usize, keyboard: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let summary = match &self.rows[ix] {
            Row::Day(label) => return day_heading(ix, label.clone(), colors.text_secondary),
            Row::Run(run) => return self.render_run(ix, run, keyboard, cx),
            Row::Sent(summary) => summary,
        };
        let selected = self.selected.as_ref() == Some(&summary.id);
        let (status, status_text) = match (summary.status, summary.error) {
            (Some(status), _) => (status_color(status, cx), status.to_string()),
            (None, _) => (theme.danger, "ERR".to_owned()),
        };
        let method = summary.method.parse::<butter_core::model::Method>().ok();
        let method_text: SharedString = method.map_or_else(
            || summary.method.clone().into(),
            |m| crate::sidebar::method_label(m).into(),
        );
        let outcome = match (summary.status, summary.error) {
            (Some(status), _) => status.to_string(),
            (None, Some(kind)) => error_title(kind).to_owned(),
            (None, None) => "No response".to_owned(),
        };
        let time = local(summary).strftime("%H:%M").to_string();
        let id = summary.id.clone();
        let tooltip: SharedString = match &summary.agent {
            Some(agent) => format!("{agent}: {}", summary.url).into(),
            None => summary.url.clone().into(),
        };
        let focus = self.focus.clone();
        div()
            .id(("sent", ix))
            .cursor_pointer()
            .role(gpui::Role::ListItem)
            .aria_label(format!("{} {}", summary.method, summary.name))
            .aria_description(match &summary.agent {
                Some(agent) => format!("{outcome}, {time}, {agent}"),
                None => format!("{outcome}, {time}"),
            })
            .aria_selected(selected)
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            // Highlights next to each other stay apart.
            .py(px(1.0))
            .child(
                h_flex()
                    // gpui only redraws for a hover style on an element with an id.
                    .id("fill")
                    .size_full()
                    .pl(px(8.0))
                    .pr(px(8.0))
                    .gap(px(6.0))
                    .rounded(theme.radius)
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        colors.text_secondary
                    })
                    .when(selected, |d| d.bg(theme::selected_row(true, keyboard, cx)))
                    .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
                    .child(mono(11.0, status).w(px(26.0)).child(status_text))
                    .child(ui::method_badge(method, method_text, cx).w(px(ui::BADGE_COLUMN_WIDTH)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(summary.name.clone()),
                    )
                    .when(summary.agent.is_some(), |d| {
                        d.child(
                            Icon::empty()
                                .path("icons/bot.svg")
                                .with_size(px(13.0))
                                .text_color(colors.text_secondary),
                        )
                    })
                    .child(mono(11.0, colors.text_secondary).child(time)),
            )
            .tooltip(move |window, cx| ui::tooltip(tooltip.clone()).build(window, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let id = id.clone();
                    move |this, _: &MouseDownEvent, window, cx| {
                        this.selected = Some(id.clone());
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.selected = Some(id.clone());
                cx.emit(HistoryListEvent::Open(id.clone()));
                cx.notify();
            }))
            .context_menu({
                let id = summary.id.clone();
                let this = cx.entity().downgrade();
                move |menu, _, _| entry_menu(menu, &focus, &id, &this)
            })
            .into_any_element()
    }
}

impl HistoryList {
    fn render_run(
        &self,
        ix: usize,
        run: &RunSummary,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let selected = self.selected.as_deref() == Some(run.id.as_str());
        let ran = run.passed + run.failed;
        let (count_color, outcome) = if run.failed > 0 {
            (
                colors.status_server_error,
                format!("{} of {ran} failed", run.failed),
            )
        } else {
            (colors.status_success, format!("{} passed", run.passed))
        };
        let time = local_millis(run.time).strftime("%H:%M").to_string();
        let id = run.id.clone();
        let tooltip: SharedString = if run.path.is_empty() {
            "Collection run".into()
        } else {
            format!("Run of {}", run.path).into()
        };
        let focus = self.focus.clone();
        div()
            .id(("run", ix))
            .cursor_pointer()
            .role(gpui::Role::ListItem)
            .aria_label(format!("Run {}", run.name))
            .aria_description(format!("{outcome}, {time}"))
            .aria_selected(selected)
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            // Highlights next to each other stay apart.
            .py(px(1.0))
            .child(
                h_flex()
                    // gpui only redraws for a hover style on an element with an id.
                    .id("fill")
                    .size_full()
                    .pl(px(8.0))
                    .pr(px(8.0))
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
                        div().w(px(26.0)).flex_none().child(
                            Icon::empty()
                                .path("icons/play.svg")
                                .xsmall()
                                .text_color(colors.accent_text),
                        ),
                    )
                    .child(ui::method_badge(None, "RUN", cx).w(px(ui::BADGE_COLUMN_WIDTH)))
                    .child(div().flex_1().min_w_0().truncate().child(run.name.clone()))
                    .child(mono(11.0, count_color).child(format!("{}/{ran}", run.passed)))
                    .child(mono(11.0, colors.text_secondary).child(time)),
            )
            .tooltip(move |window, cx| ui::tooltip(tooltip.clone()).build(window, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let id = id.clone();
                    move |this, _: &MouseDownEvent, window, cx| {
                        this.selected = Some(id.clone());
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.selected = Some(id.clone());
                cx.emit(HistoryListEvent::OpenRun(id.clone()));
                cx.notify();
            }))
            .context_menu({
                let id = run.id.clone();
                let this = cx.entity().downgrade();
                move |menu, _, _| run_menu(menu, &focus, &id, &this)
            })
            .into_any_element()
    }
}

/// Open or remove a run.
fn run_menu(
    menu: PopupMenu,
    focus: &FocusHandle,
    id: &str,
    this: &WeakEntity<HistoryList>,
) -> PopupMenu {
    let (id, this) = (id.to_owned(), this.clone());
    menu.action_context(focus.clone())
        .item(PopupMenuItem::new("Open").on_click(
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |_, cx| cx.emit(HistoryListEvent::OpenRun(id.clone())))
                    .ok();
            },
        ))
        .separator()
        .item(
            PopupMenuItem::new("Remove from history")
                .icon(Icon::empty().path("icons/trash.svg"))
                .action(Box::new(DeleteItem)),
        )
}

/// Whether every word of the search is in the run's name, folder or
/// environment, or is "run".
fn run_matches(run: &RunSummary, words: &[String]) -> bool {
    let text = format!(
        "run {} {} {}",
        run.name,
        run.path,
        run.environment.as_deref().unwrap_or_default(),
    )
    .to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// A cell of fixed-width text in an entry's row.
fn mono(size: f32, color: Hsla) -> Div {
    div()
        .flex_none()
        .font_family("JetBrains Mono")
        .text_size(px(size))
        .text_color(color)
}

/// "Today", above the entries sent that day.
fn day_heading(ix: usize, label: SharedString, color: Hsla) -> AnyElement {
    div()
        .id(("day", ix))
        .role(gpui::Role::Heading)
        .h(px(ROW_HEIGHT))
        .px(px(14.0))
        .flex()
        .items_end()
        .pb_1()
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(label)
        .into_any_element()
}

/// Open, restore or remove a sent request.
fn entry_menu(
    menu: PopupMenu,
    focus: &FocusHandle,
    id: &str,
    this: &WeakEntity<HistoryList>,
) -> PopupMenu {
    let emit = |event: fn(String) -> HistoryListEvent| {
        let (id, this) = (id.to_owned(), this.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            this.update(cx, |_, cx| cx.emit(event(id.clone()))).ok();
        }
    };
    menu.action_context(focus.clone())
        .item(PopupMenuItem::new("Open").on_click(emit(HistoryListEvent::Open)))
        .item(
            PopupMenuItem::new("Restore request")
                .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                .on_click(emit(HistoryListEvent::Restore)),
        )
        .separator()
        .item(
            PopupMenuItem::new("Remove from history")
                .icon(Icon::empty().path("icons/trash.svg"))
                .action(Box::new(DeleteItem)),
        )
}

/// Whether every word of the search is in the entry's name, URL, method,
/// status, file, environment or agent.
fn matches(summary: &Summary, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let text = format!(
        "{} {} {} {} {} {} {}",
        summary.name,
        summary.url,
        summary.method,
        summary.status.map_or_else(String::new, |s| s.to_string()),
        summary.path,
        summary.environment.as_deref().unwrap_or_default(),
        summary.agent.as_deref().unwrap_or_default(),
    )
    .to_lowercase();
    words.iter().all(|w| text.contains(w.as_str()))
}

/// When it was sent, in this machine's time zone.
pub(crate) fn local(summary: &Summary) -> Zoned {
    local_millis(summary.time)
}

/// A time in milliseconds since 1970, in this machine's time zone.
pub(crate) fn local_millis(time: u64) -> Zoned {
    let millis = i64::try_from(time).unwrap_or(i64::MAX);
    Timestamp::from_millisecond(millis)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::system())
}

/// "Today", "Yesterday", "Mon 14 Dec", or "14 Dec 2025" in another year.
pub(crate) fn day_label(when: &Zoned, now: &Zoned) -> String {
    let (day, today) = (when.date(), now.date());
    if day == today {
        "Today".to_owned()
    } else if today.yesterday().is_ok_and(|y| y == day) {
        "Yesterday".to_owned()
    } else if day.year() == today.year() {
        day.strftime("%a %-d %b").to_string()
    } else {
        day.strftime("%-d %b %Y").to_string()
    }
}

/// The switch between the collection's requests and its history, at the
/// top of the sidebar.
pub(crate) fn sidebar_switch(history: bool, cx: &App) -> impl IntoElement {
    let colors = theme::colors(cx);
    let foreground = cx.theme().foreground;
    let item = |id: &'static str, label: &'static str, on: bool| {
        div()
            .id(id)
            .role(gpui::Role::Tab)
            .aria_label(label)
            .aria_selected(on)
            .px(px(2.0))
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(if on {
                foreground
            } else {
                colors.text_secondary
            })
            .when(!on, |d| {
                d.cursor_pointer().hover(|s| s.text_color(foreground))
            })
    };
    h_flex()
        .id("sidebar-switch")
        .role(gpui::Role::TabList)
        .aria_label("Sidebar")
        .flex_1()
        .gap_3()
        .child(
            item("show-requests", "Requests", !history)
                .child("Requests")
                .on_click(|_: &ClickEvent, window, cx| {
                    window.dispatch_action(Box::new(ShowRequests), cx);
                }),
        )
        .child(
            item("show-history", "History", history)
                .child("History")
                .on_click(|_: &ClickEvent, window, cx| {
                    window.dispatch_action(Box::new(ShowHistory), cx);
                }),
        )
}

impl Focusable for HistoryList {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HistoryList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let empty = self.rows.is_empty();
        let has_history = !self.session.read(cx).history().is_empty();
        let message = if self.only_agents && self.query.trim().is_empty() {
            "No agent requests yet"
        } else if has_history {
            "No matches"
        } else {
            "No requests sent yet"
        };
        v_flex()
            .key_context(actions::SIDEBAR)
            .on_action(cx.listener(Self::on_select_previous))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_select_first))
            .on_action(cx.listener(Self::on_select_last))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_delete))
            .size_full()
            .bg(colors.panel)
            .child(
                h_flex()
                    .h(px(TOOLBAR_HEIGHT))
                    .flex_none()
                    .pl(px(14.0))
                    .pr(px(6.0))
                    .gap_1()
                    .child(sidebar_switch(true, cx))
                    .when(agents::enabled(cx), |d| {
                        let on = self.only_agents;
                        d.child(
                            ui::button("only-agents")
                                .debug_selector(|| "only-agents".to_owned())
                                .ghost()
                                .small()
                                .selected(on)
                                .icon(Icon::empty().path("icons/bot.svg"))
                                .tooltip(if on {
                                    "Show every request"
                                } else {
                                    "Only agent requests"
                                })
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.only_agents = !this.only_agents;
                                    this.rebuild(cx);
                                })),
                        )
                    })
                    .child(
                        ui::button("clear-history")
                            .ghost()
                            .small()
                            .icon(Icon::empty().path("icons/trash.svg"))
                            .tooltip("Clear history")
                            .inactive(!has_history)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.clear(window, cx);
                            })),
                    )
                    .text_color(theme.foreground),
            )
            .child(
                div()
                    .px(px(10.0))
                    .pb_2()
                    .child(ui::input(&self.search).small().cleanable(true)),
            )
            .child(
                div()
                    .id("history-list")
                    .role(gpui::Role::List)
                    .aria_label("History")
                    .track_focus(&self.focus)
                    .flex_1()
                    .min_h_0()
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(14.0))
                                .pt_2()
                                .text_color(colors.text_secondary)
                                .child(message),
                        )
                    })
                    .when(!empty, |d| {
                        d.child(
                            uniform_list(
                                "history-rows",
                                self.rows.len(),
                                cx.processor(Self::render_rows),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Zoned {
        text.parse().unwrap()
    }

    #[test]
    fn days_read_naturally() {
        let now = at("2026-12-21T10:00[Europe/Athens]");
        assert_eq!(
            day_label(&at("2026-12-21T00:01[Europe/Athens]"), &now),
            "Today"
        );
        assert_eq!(
            day_label(&at("2026-12-20T23:59[Europe/Athens]"), &now),
            "Yesterday"
        );
        assert_eq!(
            day_label(&at("2026-12-14T09:00[Europe/Athens]"), &now),
            "Mon 14 Dec"
        );
        assert_eq!(
            day_label(&at("2025-12-14T09:00[Europe/Athens]"), &now),
            "14 Dec 2025"
        );
    }

    #[test]
    fn every_word_of_a_search_must_match() {
        let summary = Summary {
            id: "1".into(),
            time: 0,
            path: "orders/get.bru".into(),
            name: "Get order".into(),
            method: "GET".into(),
            url: "https://shop.test/orders/7".into(),
            status: Some(404),
            error: None,
            duration_ms: 3,
            size: 0,
            environment: Some("staging".into()),
            bytes: 0,
            run: None,
            agent: None,
        };
        let search = |q: &str| {
            let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
            matches(&summary, &words)
        };
        assert!(search(""));
        assert!(search("order 404"));
        assert!(search("SHOP.test staging"));
        assert!(!search("order 200"));
    }
}
