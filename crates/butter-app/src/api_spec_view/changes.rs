//! What changed in the API spec since the last sync, with a choice for
//! every value, and putting what was chosen into the requests.

use std::path::Path;
use std::sync::Arc;

use butter_core::collection::{Collection, Node, RequestEntry};
use butter_core::model::{Body, KeyValue, Method, PartValue, Request};
use butter_core::specification::sync::{
    Applied, Change, Changes, Choice, Difference, Entry, Kind, Place,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Role, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};

use super::source::Section;
use super::{ApiSpecEvent, ApiSpecView, Filter, boxed, caption, heading_row};
use crate::actions::{
    self, SelectFirst, SelectLast, SelectNext, SelectPrevious, ToggleChange, ToggleFolder,
};
use crate::api_spec;
use crate::sidebar::{ROW_HEIGHT, method_label, sentence};
use crate::theme;
use crate::ui::{self, Inactive as _};

/// The most a value takes up; a longer one scrolls.
const VALUE_HEIGHT: f32 = 240.0;

/// How the requests differ from the spec they follow, and what was picked
/// for each.
pub(super) struct Review {
    changes: Changes,
    /// One for each of the changes.
    picks: Vec<Pick>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pick {
    /// Add it, update it or, for one that is gone, delete it.
    ticked: bool,
    /// For a changed one: which differences follow the spec.
    takes: Vec<bool>,
}

impl Pick {
    fn of(change: &Change) -> Self {
        Self {
            ticked: !matches!(change.kind, Kind::Removed { .. }),
            takes: match change.default_choice() {
                Choice::Take(takes) => takes,
                Choice::Do | Choice::Leave => Vec::new(),
            },
        }
    }

    fn choice(&self, change: &Change) -> Choice {
        match (&change.kind, self.ticked) {
            (Kind::Changed { .. }, true) => Choice::Take(self.takes.clone()),
            (Kind::New | Kind::Removed { .. }, true) => Choice::Do,
            // The request stays, and isn't asked about again.
            (Kind::Removed { .. }, false) => Choice::Take(Vec::new()),
            (Kind::New | Kind::Changed { .. }, false) => Choice::Leave,
        }
    }
}

/// How the requests in `dir` differ from the spec they follow, whichever
/// environment is chosen; `None` when no spec is named there.
pub(super) fn read(collection: &Collection, dir: &Path) -> Option<Result<Changes, String>> {
    let specs = api_spec::of(collection, None);
    let specification = specs.at(dir)?;
    Some(
        specification
            .map_err(str::to_owned)
            .and_then(|specification| Changes::of(collection, dir, specification)),
    )
}

impl Review {
    /// What was picked before stays, for changes that are still the same.
    pub fn new(changes: Changes, before: Option<&Review>) -> Self {
        let picks = changes
            .list
            .iter()
            .map(|change| {
                before
                    .and_then(|before| {
                        let ix = before.changes.list.iter().position(|c| c == change)?;
                        before.picks.get(ix).cloned()
                    })
                    .unwrap_or_else(|| Pick::of(change))
            })
            .collect();
        Self { changes, picks }
    }

    pub fn count(&self) -> usize {
        self.changes.list.len()
    }

    /// What the button does, in words; `None` when that is nothing.
    fn summary(&self) -> Option<String> {
        let mut counts = [0; 4];
        for (change, pick) in self.changes.list.iter().zip(&self.picks) {
            let ix = match (&change.kind, pick.ticked) {
                (Kind::New, true) => 0,
                (Kind::Changed { .. }, true) if pick.takes.contains(&true) => 1,
                (Kind::Changed { .. }, true) | (Kind::Removed { .. }, false) => 2,
                (Kind::Removed { .. }, true) => 3,
                (Kind::New | Kind::Changed { .. }, false) => continue,
            };
            counts[ix] += 1;
        }
        in_words(["add", "update", "keep", "delete"], counts)
    }
}

/// `Add 2, update 1`, without what is none.
fn in_words(words: [&str; 4], counts: [usize; 4]) -> Option<String> {
    let parts: Vec<String> = words
        .iter()
        .zip(counts)
        .filter(|(_, count)| *count > 0)
        .map(|(word, count)| format!("{word} {count}"))
        .collect();
    let text = parts.join(", ");
    let mut chars = text.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

fn said_of(done: &Applied) -> String {
    let counts = [&done.added, &done.updated, &done.kept, &done.deleted].map(Vec::len);
    in_words(["added", "updated", "kept", "deleted"], counts)
        .unwrap_or_else(|| "Nothing changed".to_owned())
}

/// The method and path of `GET /orders/{id}`.
fn parts(operation: &str) -> (Option<Method>, &str) {
    let (method, path) = operation.split_once(' ').unwrap_or(("", operation));
    (method.parse().ok(), path)
}

fn request_of(change: &Change) -> Option<&Path> {
    match &change.kind {
        Kind::New => None,
        Kind::Changed { request, .. } | Kind::Removed { request } => Some(request),
    }
}

fn is_edited(change: &Change) -> bool {
    matches!(&change.kind, Kind::Changed { differences, .. } if differences.iter().any(|d| d.edited))
}

/// A row of the list.
enum Row {
    Heading(&'static str),
    /// The change at this place.
    Change(usize),
}

// ----- Choosing -----

impl ApiSpecView {
    fn review(&self) -> Option<&Review> {
        self.review.as_ref()?.as_ref().ok()
    }

    fn review_mut(&mut self) -> Option<&mut Review> {
        self.review.as_mut()?.as_mut().ok()
    }

    /// How many operations differ from their requests.
    pub(super) fn changes_count(&self) -> usize {
        self.review().map_or(0, Review::count)
    }

    pub(super) fn take_changes(&mut self, read: Option<Result<Changes, String>>) {
        let review = read.map(|read| read.map(|changes| Review::new(changes, self.review())));
        self.review = review;
        if self.shown_change().is_none() {
            self.change = None;
        }
    }

    fn change_rows(&self) -> Vec<Row> {
        let Some(review) = self.review() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for heading in ["New", "Changed", "Removed"] {
            let is_in = |change: &Change| {
                heading
                    == match change.kind {
                        Kind::New => "New",
                        Kind::Changed { .. } => "Changed",
                        Kind::Removed { .. } => "Removed",
                    }
            };
            let list = review.changes.list.iter().enumerate();
            let mut found = list.filter(|(_, c)| is_in(c)).peekable();
            if found.peek().is_some() {
                rows.push(Row::Heading(heading));
                rows.extend(found.map(|(ix, _)| Row::Change(ix)));
            }
        }
        rows
    }

    /// Where the change shown is among them: the first until one is picked.
    fn shown_change(&self) -> Option<usize> {
        let list = &self.review()?.changes.list;
        let picked = self
            .change
            .as_ref()
            .and_then(|name| list.iter().position(|c| c.operation == *name));
        picked.or_else(|| {
            self.change_rows().iter().find_map(|row| match row {
                Row::Change(ix) => Some(*ix),
                Row::Heading(_) => None,
            })
        })
    }

    fn show_change(&mut self, ix: usize, cx: &mut Context<Self>) {
        let name = self.review().and_then(|review| review.changes.list.get(ix));
        let name = name.map(|change| change.operation.clone());
        if name == self.change {
            return;
        }
        self.change = name;
        self.change_detail.set_offset(gpui::Point::default());
        cx.notify();
    }

    fn tick(&mut self, ix: usize, ticked: bool, cx: &mut Context<Self>) {
        self.show_change(ix, cx);
        if let Some(pick) = self.review_mut().and_then(|r| r.picks.get_mut(ix)) {
            pick.ticked = ticked;
        }
        cx.notify();
    }

    /// Has a value of a changed operation follow the spec, or stay.
    fn pick(&mut self, ix: usize, value: usize, take: bool, cx: &mut Context<Self>) {
        if let Some(pick) = self.review_mut().and_then(|r| r.picks.get_mut(ix)) {
            pick.ticked = true;
            if let Some(takes) = pick.takes.get_mut(value) {
                *takes = take;
            }
        }
        cx.notify();
    }

    /// Goes to another row, picked from the changes' rows and which of them
    /// is shown.
    fn go_to_change(
        &mut self,
        to: impl FnOnce(&[usize], usize) -> Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rows = self.change_rows();
        let places: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(row, kind)| matches!(kind, Row::Change(_)).then_some(row))
            .collect();
        let shown = self.shown_change();
        let at = places
            .iter()
            .position(|row| matches!(rows[*row], Row::Change(ix) if Some(ix) == shown));
        let Some(row) = at
            .and_then(|at| to(&places, at))
            .and_then(|at| places.get(at).copied())
        else {
            return;
        };
        if let Row::Change(ix) = rows[row] {
            self.show_change(ix, cx);
            // Its heading comes into view with the first of a kind.
            let above = row.checked_sub(1);
            let top = above.filter(|above| matches!(rows[*above], Row::Heading(_)));
            self.change_list
                .scroll_to_item(top.unwrap_or(row), ScrollStrategy::Nearest);
        }
    }

    fn open_changed_request(&mut self, cx: &mut Context<Self>) {
        let review = self.review();
        let change = self
            .shown_change()
            .and_then(|ix| review?.changes.list.get(ix));
        if let Some(path) = change.and_then(request_of) {
            cx.emit(ApiSpecEvent::Open(path.to_owned()));
        }
    }

    /// Puts what was picked into the requests.
    fn apply_changes(&mut self, cx: &mut Context<Self>) {
        let Some(review) = self.review() else {
            return;
        };
        if self.applying || review.summary().is_none() {
            return;
        }
        let list = review.changes.list.clone();
        let choices: Vec<Choice> = list
            .iter()
            .zip(&review.picks)
            .map(|(change, pick)| pick.choice(change))
            .collect();
        self.applying = true;
        self.change(
            move |collection, dir| {
                // What was looked at is what is written, or nothing is.
                let now = Collection::open(&collection.root).map_err(|err| err.to_string())?;
                let changes = read(&now, dir).unwrap_or_else(|| Err("the API spec is gone".into()));
                let changes = changes?;
                if changes.list != list {
                    return Err("the requests or the API spec changed in the meantime, \
                                so nothing was updated"
                        .to_owned());
                }
                changes.apply_undoable(&now, &choices)
            },
            |this, (done, undo), cx| {
                this.applying = false;
                cx.emit(ApiSpecEvent::Updated {
                    said: said_of(&done).into(),
                    undo: Arc::new(undo),
                });
            },
            cx,
        );
        cx.notify();
    }
}

// ----- Drawing -----

/// `50`, and what is said of it beside that.
fn value_text(entry: Option<&Entry>) -> (SharedString, Option<&'static str>, bool) {
    match entry {
        None => ("Not there".into(), None, false),
        Some(entry) => {
            let off = (!entry.enabled).then_some("Switched off");
            if entry.value.is_empty() {
                ("Empty".into(), off, false)
            } else {
                (entry.value.clone().into(), off, true)
            }
        }
    }
}

/// What a value is called, and where it is.
fn label_of(difference: &Difference) -> (SharedString, &'static str) {
    let place = match difference.place {
        Place::Address => "Address",
        Place::Path => "Path",
        Place::Query => "Query",
        Place::Header => "Header",
        Place::Body => "Body",
    };
    if difference.name.is_empty() {
        (place.into(), "")
    } else {
        (difference.name.clone().into(), place)
    }
}

/// `Spec, was 20`: the value at the last sync, when it is short.
fn spec_label(difference: &Difference) -> SharedString {
    let was = difference.was.as_ref().map(|was| was.value.trim());
    let now = difference.spec.as_ref().map(|now| now.value.trim());
    match was {
        Some(was)
            if !was.is_empty() && Some(was) != now && !was.contains('\n') && was.len() <= 40 =>
        {
            format!("Spec, was {was}").into()
        }
        _ => "Spec".into(),
    }
}

/// `name: value` on a line each.
fn pairs(pairs: &[KeyValue]) -> String {
    let line = |p: &KeyValue| {
        let off = if p.enabled { "" } else { " (switched off)" };
        if p.value.is_empty() {
            format!("{}{off}", p.name)
        } else {
            format!("{}: {}{off}", p.name, p.value)
        }
    };
    pairs.iter().map(line).collect::<Vec<_>>().join("\n")
}

fn body_text(body: &Body) -> String {
    match body {
        Body::Json(text) | Body::Text(text) | Body::Xml(text) | Body::Sparql(text) => {
            text.trim().to_owned()
        }
        Body::Form(fields) => pairs(fields),
        Body::Multipart(parts) => {
            let line = |p: &butter_core::model::FormPart| match &p.value {
                PartValue::Text(text) => format!("{}: {text}", p.name),
                PartValue::Files(_) => format!("{}: a file", p.name),
            };
            parts.iter().map(line).collect::<Vec<_>>().join("\n")
        }
        Body::GraphQl { query, .. } => query.trim().to_owned(),
        Body::File(_) => "A file".to_owned(),
        Body::None | Body::Unknown(_) => String::new(),
    }
}

/// What goes with a request that is deleted: `The request, its tests and 2
/// examples`.
fn all_of(entry: &RequestEntry) -> String {
    let request = &entry.request;
    let has_tests =
        !request.assertions.is_empty() || request.tests.is_some() || request.python.tests.is_some();
    let examples = match entry.examples.len() {
        0 => None,
        1 => Some("1 example".to_owned()),
        n => Some(format!("{n} examples")),
    };
    match (has_tests, examples) {
        (false, None) => "The request".to_owned(),
        (true, None) => "The request and its tests".to_owned(),
        (false, Some(examples)) => format!("The request and {examples}"),
        (true, Some(examples)) => format!("The request, its tests and {examples}"),
    }
}

/// One of the two values to pick from.
struct Side {
    label: SharedString,
    text: SharedString,
    note: Option<&'static str>,
    mono: bool,
}

type OnPick = std::rc::Rc<dyn Fn(&mut ApiSpecView, bool, &mut Context<ApiSpecView>)>;

/// Two cards, one of which is picked: the second when `second` is.
fn two_sides(
    id: usize,
    name: &str,
    sides: [Side; 2],
    second: bool,
    on_pick: &OnPick,
    cx: &mut Context<ApiSpecView>,
) -> AnyElement {
    let border = cx.theme().border;
    let secondary = theme::colors(cx).text_secondary;
    let raised = theme::colors(cx).raised;
    let picked_color = theme::selected_row(true, false, cx);
    let cards = sides.into_iter().enumerate().map(|(ix, side)| {
        let is_second = ix == 1;
        let picked = is_second == second;
        let choose = std::rc::Rc::clone(on_pick);
        let by_radio = std::rc::Rc::clone(on_pick);
        let spoken = format!("{}: {}", side.label, side.text);
        h_flex()
            .id(("side", id * 2 + ix))
            .debug_selector(move || format!("side-{id}-{ix}"))
            .flex_1()
            .min_w_0()
            .items_start()
            .gap_2()
            .px_3()
            .py(px(9.0))
            .cursor_pointer()
            .when(is_second, |d| d.border_l_1().border_color(border))
            .when(picked, |d| d.bg(picked_color))
            .when(!picked, |d| d.hover(|s| s.bg(raised)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| choose(this, is_second, cx)))
            .child(
                ui::radio(("side-radio", id * 2 + ix))
                    .mt(px(3.0))
                    .checked(picked)
                    .aria_label(spoken)
                    .on_click(
                        cx.listener(move |this, _: &bool, _, cx| by_radio(this, is_second, cx)),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(secondary)
                            .child(side.label),
                    )
                    .child(
                        div()
                            .id(("side-value", id * 2 + ix))
                            .max_h(px(VALUE_HEIGHT))
                            .overflow_y_scroll()
                            .when(!picked, |d| d.text_color(secondary))
                            .when(side.mono, |d| {
                                d.font_family("JetBrains Mono").text_size(px(12.5))
                            })
                            .child(side.text),
                    )
                    .children(
                        side.note.map(|note| {
                            div().text_size(px(12.0)).text_color(secondary).child(note)
                        }),
                    ),
            )
            .into_any_element()
    });
    let cards: Vec<AnyElement> = cards.collect();
    h_flex()
        .id(("sides", id))
        .role(Role::RadioGroup)
        .aria_label(name.to_owned())
        .items_stretch()
        .border_1()
        .border_color(border)
        .rounded(cx.theme().radius)
        .overflow_hidden()
        .children(cards)
        .into_any_element()
}

fn edited_mark(cx: &App) -> Icon {
    Icon::empty()
        .path("icons/pencil.svg")
        .xsmall()
        .flex_none()
        .text_color(theme::colors(cx).text_secondary)
}

impl ApiSpecView {
    pub(super) fn render_changes(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let review = match &self.review {
            Some(Ok(review)) if review.count() > 0 => review,
            Some(Ok(_)) => return self.render_in_step(cx),
            Some(Err(_)) if self.is_unsynced() => return self.render_unsynced(cx),
            Some(Err(why)) => return self.render_failed(false, &sentence(why).into(), cx),
            None => return div().into_any_element(),
        };
        let detail = self
            .shown_change()
            .map(|ix| self.render_change(review, ix, cx).into_any_element());
        v_flex()
            .size_full()
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("spec-changes-and-detail")
                        .child(
                            resizable_panel()
                                .size(px(372.0))
                                .size_range(px(300.0)..px(f32::MAX))
                                .child(self.render_change_list(window, cx)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(360.0)..px(f32::MAX))
                                .children(detail),
                        ),
                ),
            )
            .child(self.render_apply(review, cx))
            .into_any_element()
    }

    /// Shown when nothing differs, or everything was decided.
    fn render_in_step(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .track_focus(&self.change_focus)
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                Icon::empty()
                    .path("icons/circle-check.svg")
                    .size(px(28.0))
                    .text_color(theme::colors(cx).status_success),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_semibold()
                    .text_center()
                    .child("No changes to review"),
            )
            .child(
                ui::button("show-untested")
                    .debug_selector(|| "show-untested".to_owned())
                    .outline()
                    .label("Show what isn’t tested")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_section(Section::Operations, window, cx);
                        this.set_filter(Filter::NotTested, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_change_list(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.change_rows().len();
        let keyboard = theme::in_use(&self.change_focus, window);
        div()
            .id("spec-changes")
            .key_context(actions::API_SPEC)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
                this.go_to_change(|_, at| at.checked_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| {
                this.go_to_change(|_, at| Some(at + 1), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| {
                this.go_to_change(|_, _| Some(0), cx);
            }))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| {
                this.go_to_change(|places, _| places.len().checked_sub(1), cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFolder, _, cx| this.open_changed_request(cx)))
            .on_action(cx.listener(|this, _: &ToggleChange, _, cx| {
                if let Some(ix) = this.shown_change()
                    && let Some(pick) = this.review().and_then(|r| r.picks.get(ix))
                {
                    this.tick(ix, !pick.ticked, cx);
                }
            }))
            .track_focus(&self.change_focus)
            .role(Role::List)
            .aria_label("Changes")
            .size_full()
            .py_2()
            .child(
                uniform_list(
                    "spec-change-rows",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        let rows = this.change_rows();
                        range
                            .filter_map(|ix| {
                                Some(match rows.get(ix)? {
                                    Row::Heading(label) => heading_row(ix, (*label).into(), cx),
                                    Row::Change(at) => {
                                        this.render_change_row(ix, *at, keyboard, cx)?
                                    }
                                })
                            })
                            .map(|row| {
                                h_flex()
                                    .w_full()
                                    .h(px(ROW_HEIGHT))
                                    .px(px(6.0))
                                    .child(row)
                                    .into_any_element()
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.change_list)
                .size_full(),
            )
    }

    fn render_change_row(
        &self,
        row: usize,
        ix: usize,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let review = self.review()?;
        let (change, pick) = (review.changes.list.get(ix)?, review.picks.get(ix)?);
        let secondary = theme::colors(cx).text_secondary;
        let moved = matches!(
            &change.kind,
            Kind::Changed {
                moved_from: Some(_),
                ..
            }
        );
        let (verb, note) = match (&change.kind, pick.ticked) {
            (Kind::New, _) => ("Add", None),
            (Kind::Changed { .. }, _) => ("Update", moved.then_some("Moved")),
            (Kind::Removed { .. }, true) => ("Delete", Some("Delete")),
            (Kind::Removed { .. }, false) => ("Delete", Some("Keep")),
        };
        let selected = self.shown_change() == Some(ix);
        let (method, _) = parts(&change.operation);
        let name: SharedString = change.name.clone().into();
        let tip: SharedString = change.operation.clone().into();
        let mut said = vec![change.operation.clone()];
        said.extend(note.map(str::to_owned));
        said.extend(is_edited(change).then(|| "edited by you".to_owned()));
        let ticked = pick.ticked;
        let element = Self::row(row, name.clone(), method, selected, keyboard, cx)
            .aria_description(said.join(", "))
            .when(is_edited(change), |d| d.child(edited_mark(cx)))
            .children(note.map(|note| {
                div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(secondary)
                    .child(note)
            }))
            .tooltip(move |window, cx| ui::tooltip(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                window.focus(&this.change_focus, cx);
                this.show_change(ix, cx);
                if event.click_count() > 1 {
                    this.open_changed_request(cx);
                }
            }));
        Some(
            h_flex()
                .w_full()
                .gap_1()
                .child(
                    div()
                        .debug_selector(move || format!("change-{ix}"))
                        .flex_none()
                        .pl(px(8.0))
                        .pr(px(2.0))
                        .child(
                            ui::checkbox(("change", ix))
                                .checked(ticked)
                                .aria_label(format!("{verb} {name}"))
                                .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                    this.tick(ix, *on, cx);
                                })),
                        ),
                )
                .child(div().flex_1().min_w_0().child(element))
                .into_any_element(),
        )
    }

    fn render_change(
        &self,
        review: &Review,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let change = &review.changes.list[ix];
        let pick = &review.picks[ix];
        let secondary = theme::colors(cx).text_secondary;
        let (method, path) = parts(&change.operation);
        let from = match &change.kind {
            Kind::Changed { moved_from, .. } => moved_from.clone(),
            _ => None,
        };
        let heading = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .id("spec-change")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(change.name.clone())
                            .flex_1()
                            .min_w_0()
                            .text_size(px(18.0))
                            .font_semibold()
                            .child(change.name.clone()),
                    )
                    .when(request_of(change).is_some(), |d| {
                        d.child(
                            ui::button("open-changed")
                                .debug_selector(|| "open-changed".to_owned())
                                .outline()
                                .label("Open request")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.open_changed_request(cx);
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::method_badge(
                        method,
                        method.map_or("—", method_label),
                        cx,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(path.to_owned()),
                    ),
            )
            .children(from.map(|from| {
                h_flex()
                    .gap_1()
                    .text_size(px(12.0))
                    .text_color(secondary)
                    .child("Moved from")
                    .child(div().font_family("JetBrains Mono").child(from))
            }));
        let parts = match &change.kind {
            Kind::New => Self::render_new(review, &change.operation, cx),
            Kind::Changed { differences, .. } => differences
                .iter()
                .enumerate()
                .map(|(value, difference)| {
                    let taken = pick.takes.get(value).copied().unwrap_or(false);
                    Self::render_difference(ix, value, difference, taken, cx)
                })
                .collect(),
            Kind::Removed { request } => vec![self.render_removed(ix, change, request, pick, cx)],
        };
        v_flex()
            .id("spec-change-detail")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.change_detail)
            .p_4()
            .gap_5()
            .child(heading)
            .children(parts)
    }

    /// Whether to keep the request of an operation that is gone.
    fn render_removed(
        &self,
        ix: usize,
        change: &Change,
        request: &Path,
        pick: &Pick,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let all: SharedString = match self.collection.find(request) {
            Some(Node::Request(entry)) => all_of(entry).into(),
            _ => "The request".into(),
        };
        let side = |label: &'static str| Side {
            label: label.into(),
            text: all.clone(),
            note: None,
            mono: false,
        };
        let on_pick: OnPick = std::rc::Rc::new(move |this, delete, cx| this.tick(ix, delete, cx));
        let sides = [side("Keep"), side("Delete")];
        two_sides(0, &change.name, sides, pick.ticked, &on_pick, cx)
    }

    /// What the request of a new operation will have.
    fn render_new(review: &Review, operation: &str, cx: &App) -> Vec<AnyElement> {
        let Some(request) = review.changes.given(operation) else {
            return Vec::new();
        };
        let folder = review.changes.folder_of(operation).unwrap_or_default();
        let Request {
            url,
            query,
            path_params,
            headers,
            body,
            ..
        } = request;
        let border = cx.theme().border;
        let secondary = theme::colors(cx).text_secondary;
        let rows = [
            ("Folder", folder.to_owned(), false),
            (
                "Address",
                url.split('?').next().unwrap_or_default().to_owned(),
                true,
            ),
            ("Path", pairs(path_params), true),
            ("Query", pairs(query), true),
            ("Headers", pairs(headers), true),
            ("Body", body_text(body), true),
        ];
        let rows = rows
            .into_iter()
            .filter(|(_, text, _)| !text.is_empty())
            .enumerate()
            .map(|(ix, (label, text, mono))| {
                h_flex()
                    .id(("new-part", ix))
                    .role(Role::ListItem)
                    .aria_label(format!("{label}: {text}"))
                    .items_start()
                    .min_h(px(32.0))
                    .px_3()
                    .py(px(6.0))
                    .gap_3()
                    .when(ix > 0, |d| d.border_t_1().border_color(border))
                    .child(
                        div()
                            .w(px(88.0))
                            .flex_none()
                            .text_color(secondary)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(mono, |d| {
                                d.font_family("JetBrains Mono").text_size(px(12.5))
                            })
                            .child(text),
                    )
            });
        let rows: Vec<_> = rows.collect();
        vec![
            v_flex()
                .gap_2()
                .child(caption("New request", cx))
                .child(boxed("new-request", "New request", cx).children(rows))
                .into_any_element(),
        ]
    }

    fn render_difference(
        ix: usize,
        value: usize,
        difference: &Difference,
        taken: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let secondary = theme::colors(cx).text_secondary;
        let (name, place) = label_of(difference);
        let side = |label: SharedString, entry: Option<&Entry>| {
            let (text, note, mono) = value_text(entry);
            Side {
                label,
                text,
                note,
                mono,
            }
        };
        let sides = [
            side("Yours".into(), difference.yours.as_ref()),
            side(spec_label(difference), difference.spec.as_ref()),
        ];
        let on_pick: OnPick =
            std::rc::Rc::new(move |this, take, cx| this.pick(ix, value, take, cx));
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .when(!place.is_empty(), |d| {
                                d.font_family("JetBrains Mono").text_size(px(12.5))
                            })
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.0))
                            .text_color(secondary)
                            .child(place),
                    )
                    .when(difference.edited, |d| {
                        d.child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .text_size(px(12.0))
                                .text_color(secondary)
                                .child(edited_mark(cx))
                                .child("Edited by you"),
                        )
                    }),
            )
            .child(two_sides(value, &name, sides, taken, &on_pick, cx))
            .into_any_element()
    }

    /// The button that does what was picked, and whose spec it is.
    fn render_apply(&self, review: &Review, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = review.summary();
        let nothing = summary.is_none();
        let whose = self.source.as_ref().and_then(|source| source.followed(cx));
        h_flex()
            .flex_none()
            .justify_end()
            .gap_3()
            .px_3()
            .py(px(9.0))
            .border_t_1()
            .border_color(cx.theme().border)
            .children(whose)
            .child(
                ui::button("apply-changes")
                    .debug_selector(|| "apply-changes".to_owned())
                    .primary()
                    .label(summary.unwrap_or_else(|| "Nothing ticked".to_owned()))
                    .loading(self.applying)
                    .inactive(self.applying || nothing)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.apply_changes(cx))),
            )
    }
}

#[cfg(test)]
impl ApiSpecView {
    /// The changes as text, each with what is picked: `+` for ticked.
    pub fn changes_shown(&self) -> Vec<String> {
        use std::fmt::Write as _;

        let Some(review) = self.review() else {
            return Vec::new();
        };
        let line = |ix: usize| {
            let (change, pick) = (&review.changes.list[ix], &review.picks[ix]);
            let tick = if pick.ticked { '+' } else { '-' };
            let mut line = format!("{tick} {}", change.operation);
            if let Kind::Changed { differences, .. } = &change.kind {
                for (difference, take) in differences.iter().zip(&pick.takes) {
                    let whose = if *take { "spec" } else { "yours" };
                    let _ = write!(line, " {}={whose}", label_of(difference).0);
                }
            }
            line
        };
        self.change_rows()
            .into_iter()
            .map(|row| match row {
                Row::Heading(label) => format!("# {label}"),
                Row::Change(ix) => line(ix),
            })
            .collect()
    }

    pub fn changes_button(&self) -> Option<String> {
        self.review()?.summary()
    }

    pub fn shown_change_name(&self) -> Option<String> {
        let ix = self.shown_change()?;
        Some(self.review()?.changes.list[ix].operation.clone())
    }

    pub fn is_showing_changes(&self) -> bool {
        self.section == Section::Changes
    }

    pub fn show_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Changes, window, cx);
    }
}
