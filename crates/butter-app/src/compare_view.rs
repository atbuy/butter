//! Two responses next to each other, with what differs marked: their bodies
//! or their headers, side by side or in one column. Fields that change on
//! every send can be ignored from their rows; that is remembered on this
//! computer, for each request.

use std::fmt::Write as _;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use butter_core::compare::{self, Bodies, Comparison, Row, RowState};
use butter_core::http::{Exchange, format_size};
use butter_core::local::{IgnoredFields, ResponsePart};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, HighlightStyle, Hsla, InteractiveElement as _, IntoElement, ListAlignment,
    ListOffset, ListState, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, Window,
    combine_highlights, div, pattern_slash, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::PopupMenuItem;
use gpui_component::tab::TabBar;
use gpui_component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};

use crate::actions;
use crate::doc_view::CODE_SIZE;
use crate::engine::{Outcome, Sent};
use crate::response_text::json_spans;
use crate::session::Session;
use crate::theme;
use crate::ui;
use crate::workspace::plural;

const LINE_HEIGHT: f32 = 22.0;
const FOLD_HEIGHT: f32 = 26.0;
const BAR_HEIGHT: f32 = 44.0;
/// The narrowest view with room for the two side by side.
const TWO_COLUMNS: f32 = 720.0;
/// Lines longer than this are cut where shown.
const LONGEST_LINE: usize = 10_000;

/// One of the two responses.
#[derive(Clone)]
pub struct Side {
    /// Its request's file, relative to the collection.
    pub path: PathBuf,
    pub sent: Arc<Sent>,
    /// Whether it comes from the history, its secrets masked.
    pub kept: bool,
    /// Whether the history kept only the start of its body.
    pub cut: bool,
}

impl Side {
    fn exchange(&self) -> Option<&Exchange> {
        match &self.sent.outcome {
            Outcome::Response(exchange) => Some(exchange),
            Outcome::NotPrepared(_) | Outcome::NotSent(_) => None,
        }
    }

    fn as_compared<'a>(&'a self, exchange: &'a Exchange, reveal: bool) -> compare::Side<'a> {
        let response = exchange.response();
        compare::Side {
            body: &response.body,
            headers: &response.headers,
            secrets: if reveal { &[] } else { &self.sent.secrets },
            kept: self.kept,
        }
    }
}

pub enum CompareEvent {
    /// Something to tell, such as a setting that can't be saved.
    Notice(String),
}

/// What there is to show of the bodies.
enum Body {
    Compared(Comparison),
    /// Why they aren't compared line by line, and whether they are known to
    /// differ.
    Told(String, bool),
}

struct Result {
    body: Body,
    headers: Comparison,
}

/// An entry of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    /// A row of the comparison.
    Row(usize),
    /// Rows left out, starting with `first`.
    Fold {
        first: usize,
        same: usize,
        ignored: usize,
    },
}

impl Item {
    /// Its first row.
    fn row(self) -> usize {
        match self {
            Item::Row(ix) => ix,
            Item::Fold { first, .. } => first,
        }
    }
}

#[allow(clippy::struct_excessive_bools, reason = "independent choices")]
pub struct CompareView {
    session: Entity<Session>,
    sides: Option<[Side; 2]>,
    /// Why there is nothing to compare.
    message: Option<String>,
    ignored: IgnoredFields,
    result: Option<Result>,
    part: ResponsePart,
    only_differences: bool,
    side_by_side: bool,
    /// Whether there is no room for the two side by side.
    narrow: bool,
    /// Show secret values instead of hiding them.
    reveal: bool,
    items: Vec<Item>,
    list: ListState,
    /// The row selected.
    selected: Option<usize>,
    focus: FocusHandle,
    /// The comparison under way.
    work: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<CompareEvent> for CompareView {}

impl CompareView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        // Ignored in another tab, or a request moved.
        let subscription = cx.observe(&session, |this, _, cx| {
            if this.sides.is_some() && this.read_ignored(cx) != this.ignored {
                this.compare(cx);
            }
        });
        Self {
            session,
            sides: None,
            message: None,
            ignored: IgnoredFields::default(),
            result: None,
            part: ResponsePart::Body,
            only_differences: false,
            side_by_side: true,
            narrow: false,
            reveal: false,
            items: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(LINE_HEIGHT * 10.0)),
            selected: None,
            focus: cx.focus_handle().tab_stop(true),
            work: Task::ready(()),
            _subscription: subscription,
        }
    }

    /// Compares two responses, off the UI thread.
    pub fn show(&mut self, sides: [Side; 2], cx: &mut Context<Self>) {
        self.sides = Some(sides);
        self.message = None;
        self.result = None;
        self.selected = None;
        self.reveal = false;
        self.lay_out();
        self.compare(cx);
    }

    /// Shows nothing, or why there is nothing to compare.
    pub fn clear(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        self.sides = None;
        self.message = message;
        self.result = None;
        self.selected = None;
        self.work = Task::ready(());
        self.lay_out();
        cx.notify();
    }

    /// The requests' files changed names.
    pub fn moved(&mut self, paths: [PathBuf; 2]) {
        if let Some(sides) = &mut self.sides {
            for (side, path) in sides.iter_mut().zip(paths) {
                side.path = path;
            }
        }
    }

    /// What is ignored for either request.
    fn read_ignored(&self, cx: &App) -> IgnoredFields {
        let local = self.session.read(cx).local();
        let mut out = IgnoredFields::default();
        for side in self.sides.iter().flatten() {
            let ignored = local.ignored_differences(&side.path);
            for part in [ResponsePart::Body, ResponsePart::Headers] {
                for field in ignored.of(part) {
                    out.set(part, field, true);
                }
            }
        }
        out
    }

    fn compare(&mut self, cx: &mut Context<Self>) {
        let Some([left, right]) = self.sides.clone() else {
            return;
        };
        self.ignored = self.read_ignored(cx);
        let (ignored, reveal) = (self.ignored.clone(), self.reveal);
        self.work = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { result(&left, &right, &ignored, reveal) })
                .await;
            this.update(cx, |this, cx| {
                this.result = result;
                this.lay_out();
                cx.notify();
            })
            .ok();
        });
    }

    /// The comparison of the part shown.
    fn shown(&self) -> Option<&Comparison> {
        let result = self.result.as_ref()?;
        match (self.part, &result.body) {
            (ResponsePart::Headers, _) => Some(&result.headers),
            (ResponsePart::Body, Body::Compared(comparison)) => Some(comparison),
            (ResponsePart::Body, Body::Told(..)) => None,
        }
    }

    /// Works out the list's entries, keeping the rows in view.
    fn lay_out(&mut self) {
        let top = self.items.get(self.list.logical_scroll_top().item_ix);
        let top = top.map_or(0, |item| item.row());
        let only = self.only_differences;
        self.items = self.shown().map_or_default(|c| items(c, only));
        self.list
            .reset_with_uniform_height(self.items.len(), px(LINE_HEIGHT));
        self.list.scroll_to(ListOffset {
            item_ix: self.items.partition_point(|item| item.row() < top),
            offset_in_item: px(0.0),
        });
    }

    fn show_part(&mut self, part: ResponsePart, cx: &mut Context<Self>) {
        self.part = part;
        self.selected = None;
        self.items.clear();
        self.lay_out();
        cx.notify();
    }

    fn set_only_differences(&mut self, only: bool, cx: &mut Context<Self>) {
        self.only_differences = only;
        self.lay_out();
        cx.notify();
    }

    fn set_side_by_side(&mut self, on: bool, cx: &mut Context<Self>) {
        self.side_by_side = on;
        // The rows change height.
        self.lay_out();
        cx.notify();
    }

    fn set_reveal(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.reveal = reveal;
        self.compare(cx);
        cx.notify();
    }

    /// Ignores `field` for both requests, or counts it again.
    fn ignore(&mut self, field: &str, ignore: bool, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .sides
            .iter()
            .flatten()
            .map(|s| s.path.clone())
            .collect();
        let part = self.part;
        let saved = self.session.update(cx, |session, cx| {
            session.change_local(
                |local| {
                    for path in &paths {
                        local.ignore_difference(path, part, field, ignore);
                    }
                },
                cx,
            )
        });
        if let Err(message) = saved {
            cx.emit(CompareEvent::Notice(message));
        }
    }

    // ----- Moving through the differences -----

    fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected = Some(row);
        if let Some(ix) = self.items.iter().position(|item| *item == Item::Row(row)) {
            self.list.scroll_to_reveal_item(ix);
        }
        cx.notify();
    }

    /// Goes to the next difference, or the one before.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(comparison) = self.shown() else {
            return;
        };
        let next = match (self.selected, forward) {
            (None, _) => differences(comparison).next(),
            (Some(at), true) => differences(comparison).find(|row| *row > at),
            (Some(at), false) => differences(comparison).take_while(|row| *row < at).last(),
        };
        if let Some(row) = next {
            self.select(row, cx);
        }
    }

    fn step_to_end(&mut self, last: bool, cx: &mut Context<Self>) {
        let Some(comparison) = self.shown() else {
            return;
        };
        let row = if last {
            differences(comparison).last()
        } else {
            differences(comparison).next()
        };
        if let Some(row) = row {
            self.select(row, cx);
        }
    }

    // ----- Drawing -----

    fn count(&self, part: ResponsePart) -> usize {
        let Some(result) = &self.result else {
            return 0;
        };
        match (part, &result.body) {
            (ResponsePart::Headers, _) => result.headers.differences,
            (ResponsePart::Body, Body::Compared(comparison)) => comparison.differences,
            (ResponsePart::Body, Body::Told(_, differ)) => usize::from(*differ),
        }
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = |name: &str, part| -> SharedString {
            match self.count(part) {
                0 => name.to_owned().into(),
                count => format!("{name} {count}").into(),
            }
        };
        let has_secrets = self
            .sides
            .iter()
            .flatten()
            .any(|side| !side.sent.secrets.is_empty());
        let reveal = self.reveal;
        let tools = h_flex()
            .h(px(BAR_HEIGHT))
            .gap_3()
            .when(has_secrets, |d| {
                d.child(
                    ui::button("reveal-secrets")
                        .ghost()
                        .xsmall()
                        .label(if reveal {
                            "Hide secrets"
                        } else {
                            "Show secrets"
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.set_reveal(!reveal, cx);
                        })),
                )
            })
            .children(self.render_ignored(cx))
            .child(
                ui::checkbox("only-differences")
                    .label("Only differences")
                    .checked(self.only_differences)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.set_only_differences(*checked, cx);
                    })),
            )
            .when(!self.narrow, |d| {
                d.child(
                    TabBar::new("layout")
                        .segmented()
                        .xsmall()
                        .selected_index(usize::from(!self.side_by_side))
                        .child(ui::tab().label("Side by side"))
                        .child(ui::tab().label("Inline"))
                        .on_click(cx.listener(|this, ix: &usize, _, cx| {
                            this.set_side_by_side(*ix == 0, cx);
                        })),
                )
            });
        TabBar::new("compared-parts")
            .underline()
            .px_3()
            .selected_index(usize::from(self.part == ResponsePart::Headers))
            .child(ui::tab().label(label("Body", ResponsePart::Body)))
            .child(ui::tab().label(label("Headers", ResponsePart::Headers)))
            .suffix(tools)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                let part = if *ix == 0 {
                    ResponsePart::Body
                } else {
                    ResponsePart::Headers
                };
                this.show_part(part, cx);
            }))
    }

    /// The fields ignored, each to be counted again.
    fn render_ignored(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let fields = self.ignored.of(self.part).to_vec();
        if fields.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        Some(
            ui::button("ignored-fields")
                .debug_selector(|| "ignored-fields".to_owned())
                .ghost()
                .xsmall()
                .label(format!("Ignored {}", fields.len()))
                .dropdown_menu(move |menu, _, _| {
                    fields.iter().fold(menu, |menu, field| {
                        let (this, name) = (this.clone(), field.clone());
                        menu.item(PopupMenuItem::new(field.clone()).checked(true).on_click(
                            move |_, _, cx| {
                                this.update(cx, |this, cx| this.ignore(&name, false, cx))
                                    .ok();
                            },
                        ))
                    })
                }),
        )
    }

    fn render_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.items.get(ix) {
            Some(Item::Fold { same, ignored, .. }) => render_fold(*same, *ignored, cx),
            Some(Item::Row(row)) => {
                let keyboard = window.last_input_was_keyboard() && self.focus.is_focused(window);
                self.render_row(*row, keyboard, cx)
            }
            None => div().into_any_element(),
        }
    }

    fn render_row(&self, ix: usize, keyboard: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(comparison) = self.shown() else {
            return div().into_any_element();
        };
        let row = &comparison.rows[ix];
        let selected = self.selected == Some(ix);
        let ring = if keyboard {
            cx.theme().ring
        } else {
            theme::colors(cx).text_secondary.opacity(0.5)
        };
        let group = SharedString::from(format!("compared-{ix}"));
        let button = comparison
            .field(row)
            .filter(|_| row.state != RowState::Same)
            .map(|field| self.render_ignore(ix, field, row.state, selected, &group, cx));
        div()
            .id(("compared", ix))
            .role(gpui::Role::ListItem)
            .aria_label(row_name(comparison, row))
            .aria_selected(selected)
            .group(group)
            .relative()
            .w_full()
            .min_h(px(LINE_HEIGHT))
            .line_height(px(LINE_HEIGHT))
            .font_family("JetBrains Mono")
            .text_size(px(CODE_SIZE))
            .child(
                self.render_lines(comparison, row, cx)
                    .when(row.state == RowState::Ignored, |d| d.opacity(0.5)),
            )
            .when(selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(ring)
                        .rounded(px(3.0)),
                )
            })
            .children(button)
            .when(row.state != RowState::Same, |d| {
                d.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(ix, cx);
                }))
            })
            .into_any_element()
    }

    /// The row's two lines, next to each other or one above the other.
    fn render_lines(&self, comparison: &Comparison, row: &Row, cx: &App) -> Div {
        let (old, new) = comparison.changed(row);
        let line = |number: Option<usize>, right: bool, marks: Vec<Range<usize>>| {
            let number = number?;
            let text = if right {
                comparison.right(number)
            } else {
                comparison.left(number)
            };
            Some(Line {
                number: number + 1,
                text,
                right,
                differs: row.state == RowState::Different,
                spans: if self.part == ResponsePart::Headers {
                    header_spans(text)
                } else if comparison.json {
                    json_spans(text)
                        .into_iter()
                        .map(|(range, kind)| (range, kind.style_name()))
                        .collect()
                } else {
                    Vec::new()
                },
                marks,
            })
        };
        let left = line(row.left, false, old);
        let right = line(row.right, true, new);
        if self.side_by_side && !self.narrow {
            let nothing = pattern_slash(theme::colors(cx).raised, 1.0, 5.0);
            let cell = |line: Option<Line<'_>>| {
                line.map_or_else(|| div().pr_2().bg(nothing), |line| render_line(&line, cx))
                    .flex_1()
                    .flex_basis(px(0.0))
                    .min_w_0()
            };
            h_flex()
                .items_stretch()
                .child(cell(left))
                .child(div().w(px(1.0)).flex_none().bg(cx.theme().border))
                .child(cell(right))
        } else if row.state == RowState::Same {
            v_flex().children(right.or(left).map(|line| render_line(&line, cx)))
        } else {
            let lines = [left, right].into_iter().flatten();
            v_flex().children(lines.map(|line| render_line(&line, cx)))
        }
    }

    /// Ignores a row's field, or counts it again: on the row under the
    /// pointer and the one selected.
    fn render_ignore(
        &self,
        ix: usize,
        field: &str,
        state: RowState,
        selected: bool,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> Div {
        let ignore = state == RowState::Different;
        let about = if ignore {
            format!("Ignore {field}")
        } else {
            format!("Stop ignoring {field}")
        };
        // Ignored with the field it is in: that one is counted again.
        let field = if ignore {
            field.to_owned()
        } else {
            self.ignored
                .of(self.part)
                .iter()
                .find(|i| is_within(field, i))
                .map_or_else(|| field.to_owned(), Clone::clone)
        };
        div()
            .absolute()
            .top_0()
            .right_2()
            .h(px(LINE_HEIGHT))
            .flex()
            .items_center()
            .when(!selected, |d| {
                d.invisible()
                    .group_hover(group.clone(), gpui::Styled::visible)
            })
            .child(
                ui::button(("ignore", ix))
                    .when(selected, |b| b.debug_selector(|| "ignore-field".to_owned()))
                    .outline()
                    .xsmall()
                    .h(px(LINE_HEIGHT - 2.0))
                    .bg(cx.theme().background)
                    .label(if ignore { "Ignore" } else { "Stop ignoring" })
                    .accessibility_label(about.clone())
                    .tooltip(about)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus, cx);
                        this.ignore(&field, ignore, cx);
                    })),
            )
    }

    /// What to show in place of the list, when there is nothing in it.
    fn told(&self) -> Option<String> {
        if let Some(message) = &self.message {
            return Some(message.clone());
        }
        let result = self.result.as_ref()?;
        if let (ResponsePart::Body, Body::Told(message, _)) = (self.part, &result.body) {
            return Some(message.clone());
        }
        let comparison = self.shown()?;
        if comparison.rows.is_empty() {
            return Some(match self.part {
                ResponsePart::Body => "No body".to_owned(),
                ResponsePart::Headers => "No headers".to_owned(),
            });
        }
        (self.only_differences && comparison.differences == 0).then(|| {
            if comparison.ignored == 0 {
                "No differences".to_owned()
            } else {
                format!("No differences, {} ignored", comparison.ignored)
            }
        })
    }

    /// Notes when the view gets too narrow for two columns.
    fn measure(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let narrow = self.narrow;
        let this = cx.entity().downgrade();
        gpui::canvas(
            move |bounds, window, _| {
                let now = bounds.size.width < px(TWO_COLUMNS);
                if now != narrow {
                    // Drawing is under way: change it for the next frame.
                    window.on_next_frame(move |_, cx| {
                        this.update(cx, |this, cx| {
                            this.narrow = now;
                            this.lay_out();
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

    // ----- For tests -----

    /// What is listed: `-` and `+` lines, `~` before ignored ones, and what
    /// is left out in brackets.
    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        let Some(comparison) = self.shown() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in &self.items {
            let row = match item {
                Item::Fold { same, ignored, .. } => {
                    out.push(format!("[{}]", fold_text(*same, *ignored)));
                    continue;
                }
                Item::Row(ix) => &comparison.rows[*ix],
            };
            let (left, right) = (
                row.left.map(|ix| comparison.left(ix).trim()),
                row.right.map(|ix| comparison.right(ix).trim()),
            );
            let mark = match row.state {
                RowState::Same => {
                    out.push(right.unwrap_or_default().to_owned());
                    continue;
                }
                RowState::Different => "",
                RowState::Ignored => "~",
            };
            out.extend(left.map(|l| format!("{mark}- {l}")));
            out.extend(right.map(|r| format!("{mark}+ {r}")));
        }
        out
    }

    #[cfg(test)]
    pub fn told_text(&self) -> Option<String> {
        self.told()
    }

    /// How many differences the body and the headers have.
    #[cfg(test)]
    pub fn counts(&self) -> (usize, usize) {
        (
            self.count(ResponsePart::Body),
            self.count(ResponsePart::Headers),
        )
    }

    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        self.result.is_some() || self.message.is_some()
    }

    #[cfg(test)]
    pub fn has_two_columns(&self) -> bool {
        self.side_by_side && !self.narrow
    }
}

/// Whether the field at `path` is the one at `outer`, or in it.
fn is_within(path: &str, outer: &str) -> bool {
    path.strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

fn result(left: &Side, right: &Side, ignored: &IgnoredFields, reveal: bool) -> Option<Result> {
    let (l, r) = (left.exchange()?, right.exchange()?);
    let sides = (left.as_compared(l, reveal), right.as_compared(r, reveal));
    let headers = compare::headers(sides.0, sides.1, &ignored.headers);
    let body = if left.cut || right.cut {
        let kept = if left.cut { l } else { r }.response().body.len();
        Body::Told(
            format!(
                "The history kept only the first {} of this body, so it can't be compared.",
                format_size(kept)
            ),
            false,
        )
    } else {
        match compare::bodies(sides.0, sides.1, &ignored.body) {
            Bodies::Text(comparison) => Body::Compared(comparison),
            Bodies::Binary { same: true } => Body::Told(format!("The same {}", describe(l)), false),
            Bodies::Binary { same: false } => {
                Body::Told(format!("{}, then {}", describe(l), describe(r)), true)
            }
        }
    };
    Some(Result { body, headers })
}

/// Such as "12 kB of image/png".
fn describe(exchange: &Exchange) -> String {
    let response = exchange.response();
    format!(
        "{} of {}",
        format_size(response.body.len()),
        response.header("content-type").unwrap_or("data")
    )
}

/// The list's entries for `comparison`: all its rows, or only those that
/// differ, with how many were left out between them.
fn items(comparison: &Comparison, only: bool) -> Vec<Item> {
    if !only {
        return (0..comparison.rows.len()).map(Item::Row).collect();
    }
    let mut out = Vec::new();
    for (ix, row) in comparison.rows.iter().enumerate() {
        if row.state == RowState::Different {
            out.push(Item::Row(ix));
            continue;
        }
        if !matches!(out.last(), Some(Item::Fold { .. })) {
            out.push(Item::Fold {
                first: ix,
                same: 0,
                ignored: 0,
            });
        }
        if let Some(Item::Fold { same, ignored, .. }) = out.last_mut() {
            *(if row.state == RowState::Same {
                same
            } else {
                ignored
            }) += 1;
        }
    }
    out
}

/// Where each difference starts: the first row of those next to each other
/// in the same change.
fn differences(comparison: &Comparison) -> impl Iterator<Item = usize> + '_ {
    let differs = |ix: usize| comparison.rows[ix].state == RowState::Different;
    // Of the lines of something added or removed whole, only the first.
    let one_sided = |ix: usize| {
        let row = &comparison.rows[ix];
        (row.left.is_none(), row.right.is_none())
    };
    (0..comparison.rows.len()).filter(move |ix| {
        differs(*ix)
            && !(*ix > 0
                && differs(ix - 1)
                && one_sided(*ix) != (false, false)
                && one_sided(*ix) == one_sided(ix - 1))
    })
}

fn fold_text(same: usize, ignored: usize) -> String {
    let same = (same > 0).then(|| format!("{} the same", plural(same, "line", "lines")));
    let ignored = (ignored > 0).then(|| format!("{} ignored", plural(ignored, "line", "lines")));
    [same, ignored]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_fold(same: usize, ignored: usize, cx: &App) -> AnyElement {
    let colors = theme::colors(cx);
    div()
        .w_full()
        .h(px(FOLD_HEIGHT))
        .line_height(px(FOLD_HEIGHT))
        .px_3()
        .bg(colors.raised)
        .text_size(px(12.0))
        .text_color(colors.text_secondary)
        .child(fold_text(same, ignored))
        .into_any_element()
}

/// What screen readers say for a row.
fn row_name(comparison: &Comparison, row: &Row) -> String {
    let left = row.left.map(|ix| comparison.left(ix).trim());
    let right = row.right.map(|ix| comparison.right(ix).trim());
    let what = match row.state {
        RowState::Same => return right.or(left).unwrap_or_default().to_owned(),
        RowState::Different => "Different",
        RowState::Ignored => "Ignored",
    };
    let (left, right) = (left.unwrap_or("nothing"), right.unwrap_or("nothing"));
    format!("{what}: {left}, then {right}")
}

/// A line of one side, ready to draw.
struct Line<'a> {
    number: usize,
    text: &'a str,
    right: bool,
    differs: bool,
    spans: Vec<(Range<usize>, &'static str)>,
    marks: Vec<Range<usize>>,
}

fn render_line(line: &Line<'_>, cx: &App) -> Div {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let color = if line.right {
        colors.status_success
    } else {
        colors.status_client_error
    };
    let sign = match (line.differs, line.right) {
        (false, _) => "",
        (true, false) => "−",
        (true, true) => "+",
    };
    h_flex()
        .items_start()
        .pr_2()
        .when(line.differs, |d| d.bg(color.opacity(0.12)))
        .child(
            div()
                .w(px(44.0))
                .flex_none()
                .text_right()
                .pr_2()
                .text_color(theme.muted_foreground)
                .child(line.number.to_string()),
        )
        .child(div().w(px(16.0)).flex_none().text_color(color).child(sign))
        .child(div().flex_1().min_w_0().child(styled(line, color, cx)))
}

/// The line's text, coloured, with what changed marked.
fn styled(line: &Line<'_>, color: Hsla, cx: &App) -> StyledText {
    let end = line
        .text
        .char_indices()
        .nth(LONGEST_LINE)
        .map_or(line.text.len(), |(at, _)| at);
    // A tab is as wide as any other character here, so the ranges hold.
    let mut text = line.text[..end].replace('\t', " ");
    let within = |range: &Range<usize>| (range.end <= end).then(|| range.clone());
    let syntax = line.spans.iter().filter_map(|(range, name)| {
        Some((within(range)?, cx.theme().highlight_theme.style(name)?))
    });
    let mark = HighlightStyle {
        background_color: Some(color.opacity(0.35)),
        ..HighlightStyle::default()
    };
    let marks = line.marks.iter().filter_map(|r| Some((within(r)?, mark)));
    let highlights: Vec<_> = combine_highlights(syntax, marks).collect();
    if end < line.text.len() {
        let more = line.text[end..].chars().count();
        write!(text, " … {more} more characters").ok();
    }
    StyledText::new(text).with_highlights(highlights)
}

fn header_spans(line: &str) -> Vec<(Range<usize>, &'static str)> {
    line.find(':')
        .map(|at| (0..at, "property"))
        .into_iter()
        .collect()
}

impl Focusable for CompareView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.told() {
            Some(message) => div()
                .p_4()
                .text_color(theme::colors(cx).text_secondary)
                .child(message)
                .into_any_element(),
            None => gpui::list(self.list.clone(), cx.processor(Self::render_item))
                .size_full()
                .py_1()
                .into_any_element(),
        };
        let bar = self.sides.is_some().then(|| self.render_bar(cx));
        v_flex()
            .id("compare-view")
            .size_full()
            .relative()
            .child(self.measure(cx))
            .children(bar)
            .child(
                div()
                    .id("compared-lines")
                    .role(gpui::Role::List)
                    .aria_label("Differences")
                    .key_context(actions::COMPARE)
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &actions::SelectPrevious, _, cx| {
                        this.step(false, cx);
                    }))
                    .on_action(cx.listener(|this, _: &actions::SelectNext, _, cx| {
                        this.step(true, cx);
                    }))
                    .on_action(cx.listener(|this, _: &actions::SelectFirst, _, cx| {
                        this.step_to_end(false, cx);
                    }))
                    .on_action(cx.listener(|this, _: &actions::SelectLast, _, cx| {
                        this.step_to_end(true, cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .child(content),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compared(left: &str, right: &str, ignored: &[&str]) -> Comparison {
        fn side(body: &str) -> compare::Side<'_> {
            compare::Side {
                body: body.as_bytes(),
                headers: &[],
                secrets: &[],
                kept: false,
            }
        }
        let ignored: Vec<String> = ignored.iter().map(|i| (*i).to_owned()).collect();
        match compare::bodies(side(left), side(right), &ignored) {
            Bodies::Text(comparison) => comparison,
            Bodies::Binary { .. } => panic!("compared as binary data"),
        }
    }

    #[test]
    fn only_differences_folds_the_rest() {
        let c = compared(
            r#"{"at":1,"a":1,"b":[1,2],"c":1}"#,
            r#"{"at":2,"a":1,"b":[1,2],"c":2}"#,
            &["at"],
        );
        let shown = items(&c, true);
        assert_eq!(
            shown,
            [
                Item::Fold {
                    first: 0,
                    same: 6,
                    ignored: 1
                },
                Item::Row(7),
                Item::Fold {
                    first: 8,
                    same: 1,
                    ignored: 0
                },
            ]
        );
        assert_eq!(fold_text(6, 1), "6 lines the same, 1 line ignored");
        assert_eq!(fold_text(1, 0), "1 line the same");
        assert_eq!(items(&c, false).len(), c.rows.len());
    }

    #[test]
    fn something_added_whole_is_one_step() {
        let c = compared(
            r#"{"a":1,"b":1}"#,
            r#"{"a":2,"b":2,"c":{"d":1,"e":2}}"#,
            &[],
        );
        let steps: Vec<usize> = differences(&c).collect();
        assert_eq!(steps, [1, 2, 3]);
    }

    #[test]
    fn a_field_is_within_those_around_it() {
        assert!(is_within("orders[].at", "orders"));
        assert!(is_within("orders[].at", "orders[].at"));
        assert!(!is_within("orders[].at", "order"));
        assert!(!is_within("orders", "orders[].at"));
    }
}
