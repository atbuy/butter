//! A response's text: drawn a line at a time, only the lines in view, with
//! colours, JSON folding, search and selection.
//!
//! Every character of the code font is the same width (tabs are shown as
//! spaces), so a pointer position maps to a line and column by arithmetic.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, FocusHandle,
    Focusable, FontFeatures, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement as _, Pixels, Point, Render, ScrollEvent, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Subscription, Task, UnderlineStyle,
    UniformListScrollHandle, Window, combine_highlights, div, font, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Escape, InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::actions::{
    CloseFind, CopySelection, FindInText, FindNext, FindPrevious, RESPONSE_TEXT, SelectAllText,
};
use crate::response_text::{Doc, MOST_MATCHES, Mark};
use crate::theme;
use crate::ui;

pub const LINE_HEIGHT: f32 = 19.0;
pub const CODE_SIZE: f32 = 12.5;
const CODE_FONT: &str = "JetBrains Mono";
/// Space after the line number, where the fold arrow sits.
const FOLD_SLOT: f32 = 16.0;

/// Matches as ranges of the whole text, in order.
type Matches = Arc<Vec<Range<usize>>>;

/// The open search.
struct Find {
    input: Entity<InputState>,
    matches: Matches,
    /// The match gone to last.
    current: Option<usize>,
    /// The text searched for: the field reports changes that leave it as it was.
    query: String,
    search: Task<()>,
    _subscription: Subscription,
}

pub struct DocView {
    /// What screen readers call it.
    name: &'static str,
    doc: Arc<Doc>,
    numbered: bool,
    /// Lines that open a folded object or array.
    folded: BTreeSet<usize>,
    /// The lines shown, when some are folded away.
    shown: Option<Vec<usize>>,
    scroll: UniformListScrollHandle,
    /// How far down the text was scrolled when the wheel last turned.
    settled: gpui::Pixels,
    focus: FocusHandle,
    /// Where the selection started and where it ends now, as offsets of
    /// the whole text.
    anchor: usize,
    head: usize,
    dragging: bool,
    find: Option<Find>,
    /// Pieces that something is said about, in order.
    marks: Arc<Vec<Mark>>,
    /// The width of one character of the code font, measured when drawn.
    char_width: Pixels,
}

impl DocView {
    pub fn new(name: &'static str, doc: Arc<Doc>, numbered: bool, cx: &mut Context<Self>) -> Self {
        Self {
            name,
            doc,
            numbered,
            folded: BTreeSet::new(),
            shown: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            settled: px(0.0),
            anchor: 0,
            head: 0,
            dragging: false,
            find: None,
            marks: Arc::default(),
            char_width: px(7.5),
        }
    }

    /// Underlines these pieces, and says what they are about on hover.
    pub fn with_marks(mut self, marks: Vec<Mark>) -> Self {
        self.marks = Arc::new(marks);
        self
    }

    #[cfg(test)]
    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    pub fn doc(&self) -> &Arc<Doc> {
        &self.doc
    }

    /// Shows another text in place of this one, scrolled as it was.
    pub fn set_doc(&mut self, doc: Arc<Doc>, cx: &mut Context<Self>) {
        self.doc = doc;
        self.folded.clear();
        self.shown = None;
        self.find = None;
        self.marks = Arc::default();
        (self.anchor, self.head) = (0, 0);
        cx.notify();
    }

    // ----- Lines and folds -----

    fn shown_count(&self) -> usize {
        self.shown.as_ref().map_or(self.doc.len(), Vec::len)
    }

    /// The line drawn in row `row`.
    fn line_at_row(&self, row: usize) -> usize {
        self.shown.as_ref().map_or(row, |shown| shown[row])
    }

    /// The row line `ix` is drawn in, when it isn't folded away.
    fn row_of(&self, ix: usize) -> Option<usize> {
        match &self.shown {
            None => Some(ix),
            Some(shown) => shown.binary_search(&ix).ok(),
        }
    }

    pub fn toggle_fold(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.doc.fold_end(ix).is_none() {
            return;
        }
        if !self.folded.remove(&ix) {
            self.folded.insert(ix);
        }
        self.work_out_shown();
        cx.notify();
    }

    fn work_out_shown(&mut self) {
        if self.folded.is_empty() {
            self.shown = None;
            return;
        }
        let mut shown = Vec::new();
        let mut ix = 0;
        while ix < self.doc.len() {
            shown.push(ix);
            ix = match self.doc.fold_end(ix) {
                Some(end) if self.folded.contains(&ix) => end + 1,
                _ => ix + 1,
            };
        }
        self.shown = Some(shown);
    }

    /// Unfolds whatever hides line `ix`.
    fn reveal_line(&mut self, ix: usize) {
        let hiding: Vec<usize> = self
            .folded
            .range(..ix)
            .copied()
            .filter(|open| self.doc.fold_end(*open).is_some_and(|end| ix <= end))
            .collect();
        if !hiding.is_empty() {
            for open in hiding {
                self.folded.remove(&open);
            }
            self.work_out_shown();
        }
    }

    // ----- Selection -----

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub fn selected_text(&self) -> &str {
        self.doc.slice(self.selection())
    }

    fn gutter_width(&self) -> Pixels {
        #[allow(clippy::cast_precision_loss)]
        let digits = if self.numbered {
            self.doc.len().to_string().len() as f32
        } else {
            0.0
        };
        px(digits * 7.6 + 10.0 + FOLD_SLOT)
    }

    /// The line and the offset of the whole text under a window position,
    /// and whether it is over the gutter.
    fn position_at(&self, at: Point<Pixels>) -> Option<(usize, usize, bool)> {
        if self.doc.is_empty() {
            return None;
        }
        let state = self.scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let scrolled = state.base_handle.offset();
        let y = at.y - bounds.origin.y - scrolled.y;
        let x = at.x - bounds.origin.x - scrolled.x - self.gutter_width();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = ((y / px(LINE_HEIGHT)).floor().max(0.0) as usize).min(self.shown_count() - 1);
        let ix = self.line_at_row(row);
        let line = self.doc.line(ix);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let column = (x / self.char_width).round().max(0.0) as usize;
        let byte = line
            .char_indices()
            .nth(column)
            .map_or(line.len(), |(i, _)| i);
        Some((ix, self.doc.start(ix) + byte, x < px(0.0)))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some((ix, offset, in_gutter)) = self.position_at(event.position) else {
            return;
        };
        if in_gutter && self.doc.fold_end(ix).is_some() {
            self.toggle_fold(ix, cx);
            return;
        }
        if event.click_count == 2 {
            let (start, end) = word_around(self.doc.text(), offset, self.doc.start(ix));
            self.anchor = start;
            self.head = end;
        } else {
            if !event.modifiers.shift {
                self.anchor = offset;
            }
            self.head = offset;
            self.dragging = true;
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging || event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        if let Some((_, offset, _)) = self.position_at(event.position)
            && offset != self.head
        {
            self.head = offset;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn offset(&self) -> gpui::Point<gpui::Pixels> {
        self.scroll.0.borrow().base_handle.offset()
    }

    /// How far down the text is scrolled, within what there is.
    fn settled_offset(&self) -> gpui::Pixels {
        let handle = &self.scroll.0.borrow().base_handle;
        handle.offset().y.clamp(-handle.max_offset().y, px(0.0))
    }

    /// Keeps a turn of the wheel that scrolled the text from scrolling the
    /// page around it as well.
    fn keep_wheel(&mut self, _: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let now = self.settled_offset();
        if now != self.settled {
            self.settled = now;
            cx.stop_propagation();
        }
    }

    /// Scrolls with the keys while the text has the focus.
    fn scroll_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let page = handle.bounds().size.height - px(LINE_HEIGHT);
        let most = handle.max_offset();
        let mut offset = handle.offset();
        match event.keystroke.key.as_str() {
            "down" => offset.y -= px(LINE_HEIGHT),
            "up" => offset.y += px(LINE_HEIGHT),
            "right" => offset.x -= px(40.0),
            "left" => offset.x += px(40.0),
            "pagedown" => offset.y -= page,
            "pageup" => offset.y += page,
            "home" => offset.y = px(0.0),
            "end" => offset.y = -most.y,
            _ => return,
        }
        offset.x = offset.x.clamp(-most.x, px(0.0));
        offset.y = offset.y.clamp(-most.y, px(0.0));
        handle.set_offset(offset);
        cx.stop_propagation();
        cx.notify();
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    pub fn select_all(&mut self, _: &SelectAllText, _: &mut Window, cx: &mut Context<Self>) {
        self.anchor = 0;
        self.head = self.doc.text().len();
        cx.notify();
    }

    // ----- Search -----

    pub fn open_find(&mut self, _: &FindInText, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_text();
        let preset =
            (!selected.is_empty() && !selected.contains('\n')).then(|| selected.to_owned());
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
            let subscription =
                cx.subscribe_in(
                    &input,
                    window,
                    |this, input, event, window, cx| match event {
                        InputEvent::Change => {
                            let query = input.read(cx).value().to_string();
                            this.search(query, cx);
                        }
                        InputEvent::PressEnter { shift, .. } => {
                            this.step(if *shift { -1 } else { 1 }, window, cx);
                        }
                        _ => {}
                    },
                );
            self.find = Some(Find {
                input,
                matches: Arc::default(),
                current: None,
                query: String::new(),
                search: Task::ready(()),
                _subscription: subscription,
            });
        }
        let find = self.find.as_ref().expect("the search was just opened");
        let input = find.input.clone();
        input.update(cx, |input, cx| {
            if let Some(text) = preset {
                input.set_value(text, window, cx);
            }
            input.select_all(window, cx);
        });
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            window.focus(&self.focus, cx);
        } else {
            self.anchor = self.head;
        }
        cx.notify();
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.query == query {
            return;
        }
        find.query.clone_from(&query);
        let doc = Arc::clone(&self.doc);
        find.search = cx.spawn(async move |this, cx| {
            let matches = cx.background_spawn(async move { doc.find(&query) }).await;
            this.update(cx, |this, cx| {
                // Start from the first match at or below the top line in view.
                let top = this.line_at_row(this.first_row());
                let start = this.doc.start(top);
                if let Some(find) = &mut this.find {
                    find.current = if matches.is_empty() {
                        None
                    } else {
                        Some(matches.partition_point(|m| m.start < start) % matches.len())
                    };
                    find.matches = Arc::new(matches);
                }
                this.go_to_current(cx);
            })
            .ok();
        });
    }

    fn first_row(&self) -> usize {
        let state = self.scroll.0.borrow();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (-state.base_handle.offset().y / px(LINE_HEIGHT)).max(0.0) as usize;
        row.min(self.shown_count().saturating_sub(1))
    }

    fn step(&mut self, by: isize, _: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        let count = find.matches.len();
        if count == 0 {
            return;
        }
        #[allow(clippy::cast_possible_wrap, clippy::cast_sign_loss)]
        let next = find
            .current
            .map_or(0, |c| (c as isize + by).rem_euclid(count as isize) as usize);
        find.current = Some(next);
        self.go_to_current(cx);
    }

    fn find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        self.step(1, window, cx);
    }

    fn find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.step(-1, window, cx);
    }

    /// Shows the current match, unfolding what hides it.
    fn go_to_current(&mut self, cx: &mut Context<Self>) {
        let Some(range) = self
            .find
            .as_ref()
            .and_then(|f| Some(f.matches.get(f.current?)?.clone()))
        else {
            cx.notify();
            return;
        };
        let ix = self.doc.line_of(range.start);
        self.reveal_line(ix);
        if let Some(row) = self.row_of(ix) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn find_state(&self) -> Option<(usize, Option<usize>)> {
        self.find.as_ref().map(|f| (f.matches.len(), f.current))
    }

    #[cfg(test)]
    pub fn shown_lines(&self) -> Vec<usize> {
        (0..self.shown_count())
            .map(|r| self.line_at_row(r))
            .collect()
    }

    /// The window position of a column of a shown line.
    #[cfg(test)]
    pub fn point_at(&self, ix: usize, column: usize) -> Point<Pixels> {
        let state = self.scroll.0.borrow();
        let bounds = state.base_handle.bounds();
        let scrolled = state.base_handle.offset();
        #[allow(clippy::cast_precision_loss)]
        let row = self.row_of(ix).expect("the line is shown") as f32;
        #[allow(clippy::cast_precision_loss)]
        let x = self.gutter_width() + self.char_width * column as f32 + px(1.0);
        Point::new(
            bounds.origin.x + scrolled.x + x,
            bounds.origin.y + scrolled.y + px(LINE_HEIGHT * row + LINE_HEIGHT / 2.0),
        )
    }

    // ----- Drawing -----

    fn render_find(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let find = self.find.as_ref()?;
        let colors = theme::colors(cx);
        let count = find.matches.len();
        let query_empty = find.input.read(cx).value().is_empty();
        let label: SharedString = match (count, find.current) {
            _ if query_empty => "".into(),
            (0, _) => "No matches".into(),
            (n, Some(c)) if n >= MOST_MATCHES => format!("{} of {n}+", c + 1).into(),
            (n, Some(c)) => format!("{} of {n}", c + 1).into(),
            (n, None) => format!("{n}").into(),
        };
        Some(
            h_flex()
                .flex_none()
                .px_3()
                .py_1p5()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                // Escape in the field closes the search.
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.close_find(&CloseFind, window, cx);
                }))
                .child(
                    div().flex_1().min_w_0().child(
                        ui::input(&find.input)
                            .small()
                            .prefix(Icon::empty().path("icons/search.svg").small()),
                    ),
                )
                .child(
                    div()
                        .min_w(px(72.0))
                        .text_size(px(12.0))
                        .text_color(if count == 0 && !query_empty {
                            cx.theme().warning
                        } else {
                            colors.text_secondary
                        })
                        .child(label),
                )
                .child(
                    ui::button("find-previous")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/chevron-up.svg"))
                        .tooltip_with_action("Previous match", &FindPrevious, Some(RESPONSE_TEXT))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.step(-1, window, cx);
                        })),
                )
                .child(
                    ui::button("find-next")
                        .ghost()
                        .xsmall()
                        .icon(Icon::empty().path("icons/chevron-down.svg"))
                        .tooltip_with_action("Next match", &FindNext, Some(RESPONSE_TEXT))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.step(1, window, cx);
                        })),
                )
                .child(
                    ui::button("find-close")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.close_find(&CloseFind, window, cx);
                        })),
                ),
        )
    }

    fn measure(&mut self, window: &Window) {
        let text = window.text_system();
        let id = text.resolve_font(&font(CODE_FONT));
        if let Ok(size) = text.advance(id, px(CODE_SIZE), 'm') {
            self.char_width = size.width;
        }
    }

    fn render_rows(&self, focused: bool) -> impl IntoElement + use<> {
        let rows = Rows {
            doc: Arc::clone(&self.doc),
            shown: self.shown.clone(),
            folded: self.folded.clone(),
            numbered: self.numbered,
            gutter: self.gutter_width(),
            selection: self.selection(),
            matches: self
                .find
                .as_ref()
                .map(|f| (Arc::clone(&f.matches), f.current)),
            marks: Arc::clone(&self.marks),
            focused,
        };
        let widest_row = self.row_of(self.doc.widest).unwrap_or(0);
        uniform_list("doc-lines", self.shown_count(), move |range, _, cx| {
            let styles = Styles::new(rows.focused, cx);
            range.map(|row| rows.row(row, &styles, cx)).collect()
        })
        .with_width_from_item(Some(widest_row))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .size_full()
        .font_family(CODE_FONT)
        // Shown as sent: `-->` stays three characters, not an arrow.
        .font_features(FontFeatures::disable_ligatures())
        .text_size(px(CODE_SIZE))
    }
}

/// What drawing the lines needs, taken from the view when it renders.
struct Rows {
    doc: Arc<Doc>,
    shown: Option<Vec<usize>>,
    folded: BTreeSet<usize>,
    numbered: bool,
    gutter: Pixels,
    selection: Range<usize>,
    matches: Option<(Matches, Option<usize>)>,
    marks: Arc<Vec<Mark>>,
    focused: bool,
}

/// The backgrounds laid over the text.
struct Styles {
    found: HighlightStyle,
    current: HighlightStyle,
    selected: HighlightStyle,
    folded: HighlightStyle,
    marked: HighlightStyle,
}

impl Styles {
    fn new(focused: bool, cx: &App) -> Self {
        let theme = cx.theme();
        let background = |color: Hsla| HighlightStyle {
            background_color: Some(color),
            ..HighlightStyle::default()
        };
        Self {
            found: background(theme.warning.opacity(0.28)),
            current: background(theme.warning.opacity(0.65)),
            selected: background(if focused {
                theme.selection
            } else {
                theme.selection.opacity(0.5)
            }),
            folded: HighlightStyle {
                color: Some(theme::colors(cx).text_secondary),
                ..HighlightStyle::default()
            },
            marked: HighlightStyle {
                underline: Some(UnderlineStyle {
                    color: Some(theme::colors(cx).status_server_error),
                    thickness: px(1.0),
                    wavy: true,
                }),
                ..HighlightStyle::default()
            },
        }
    }
}

impl Rows {
    fn row(&self, row: usize, styles: &Styles, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let doc = &self.doc;
        let ix = self.shown.as_ref().map_or(row, |s| s[row]);
        let text = doc.line(ix);
        let fold_end = doc.fold_end(ix);
        let is_folded = self.folded.contains(&ix);
        let mut line = text.to_owned();
        if let (true, Some(end)) = (is_folded, fold_end) {
            line.push_str(" … ");
            line.push_str(doc.line(end).trim());
        }
        let line: SharedString = line.into();

        let fold_arrow = fold_end.map(|_| {
            Icon::new(if is_folded {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .size(px(12.0))
            .text_color(colors.text_secondary)
        });
        let gutter = h_flex()
            .w(self.gutter)
            .flex_none()
            .justify_end()
            .text_color(colors.text_secondary.opacity(0.7))
            .when(self.numbered, |d| d.child((ix + 1).to_string()))
            .child(
                div()
                    .w(px(FOLD_SLOT))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .children(fold_arrow),
            );
        let row = h_flex()
            .h(px(LINE_HEIGHT))
            .flex_none()
            .whitespace_nowrap()
            .child(gutter);
        if doc.is_heading(ix) {
            return row
                .child(
                    div()
                        .font_family(theme.font_family.clone())
                        .text_size(px(12.0))
                        .font_semibold()
                        .text_color(colors.text_secondary)
                        .child(line),
                )
                .into_any_element();
        }

        let syntax = doc
            .spans(ix)
            .into_iter()
            .filter_map(|(range, name)| Some((range, theme.highlight_theme.style(name)?)));
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> =
            combine_highlights(syntax, self.overlays(ix, styles)).collect();
        if is_folded {
            highlights.push((text.len()..line.len(), styles.folded));
        }
        let about: Vec<&str> = self.marks_on(ix).map(|m| m.text.as_str()).collect();
        let about: SharedString = about.join("\n").into();
        row.child(
            div()
                .id(("line", ix))
                .pr_4()
                .when(!about.is_empty(), |d| {
                    d.tooltip(move |window, cx| ui::tooltip(about.clone()).build(window, cx))
                })
                .child(StyledText::new(line).with_highlights(highlights)),
        )
        .into_any_element()
    }

    fn marks_on(&self, ix: usize) -> impl Iterator<Item = &Mark> {
        let start = self.doc.start(ix);
        let end = start + self.doc.line(ix).len();
        let first = self.marks.partition_point(|m| m.range.end <= start);
        self.marks[first..]
            .iter()
            .take_while(move |m| m.range.start < end)
    }

    /// Marks, matches and the selection on line `ix`, as ranges of the line.
    fn overlays(&self, ix: usize, styles: &Styles) -> Vec<(Range<usize>, HighlightStyle)> {
        let start = self.doc.start(ix);
        let end = start + self.doc.line(ix).len();
        let mut overlays: Vec<_> = self
            .marks_on(ix)
            .map(|m| {
                let range = m.range.start.max(start) - start..m.range.end.min(end) - start;
                (range, styles.marked)
            })
            .collect();
        if let Some((matches, current)) = &self.matches {
            let first = matches.partition_point(|m| m.end <= start);
            for (i, m) in matches[first..]
                .iter()
                .enumerate()
                .take_while(|(_, m)| m.start < end)
            {
                let style = if Some(first + i) == *current {
                    styles.current
                } else {
                    styles.found
                };
                overlays.push((m.start.max(start) - start..m.end.min(end) - start, style));
            }
        }
        let selection = &self.selection;
        let from = selection.start.max(start);
        let to = selection.end.min(end);
        if to > from {
            overlays.push((from - start..to - start, styles.selected));
        }
        overlays
    }
}

/// The word around `offset` of `text`, as offsets: letters, digits, `_`,
/// `-` and `.`, so a token, number or host is taken whole. `start` is where
/// its line starts, which a word doesn't cross.
fn word_around(text: &str, offset: usize, start: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let end_of_line = text[start..].find('\n').map_or(text.len(), |e| start + e);
    let offset = offset.min(end_of_line);
    let before = text[start..offset]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(offset, |(i, _)| start + i);
    let after = text[offset..end_of_line]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(end_of_line, |(i, _)| offset + i);
    (before, after)
}

impl Focusable for DocView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DocView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.measure(window);
        self.settled = self.settled_offset();
        let find = self.render_find(cx);
        let rows = self.render_rows(self.focus.contains_focused(window, cx));
        v_flex()
            .id("doc-view")
            .role(gpui::Role::Document)
            .aria_label(self.name)
            .key_context(RESPONSE_TEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(Self::open_find))
            .on_action(cx.listener(Self::close_find))
            .on_action(cx.listener(Self::find_next))
            .on_action(cx.listener(Self::find_previous))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::select_all))
            .on_key_down(cx.listener(Self::scroll_key))
            .on_scroll(cx.listener(Self::keep_wheel))
            .children(find)
            .child(
                div()
                    .id("doc-lines-area")
                    .flex_1()
                    .min_h_0()
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.dragging = false),
                    )
                    .child(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::word_around;

    #[test]
    fn a_double_click_takes_a_whole_token() {
        let text = "x\n  \"token\": \"eyJ0.abc-def_1\",\n";
        let at = text.find("abc").unwrap();
        let start = text.find('\n').unwrap() + 1;
        let (a, b) = word_around(text, at, start);
        assert_eq!(&text[a..b], "eyJ0.abc-def_1");
        // At the end of a line nothing past it is taken.
        let end = text.rfind(',').unwrap() + 1;
        let (a, b) = word_around(text, end, start);
        assert_eq!(&text[a..b], "");
    }
}
