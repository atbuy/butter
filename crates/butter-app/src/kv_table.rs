//! An editable list of name/value pairs: query and path parameters,
//! headers, variables.
//!
//! Each row has a switch to enable it, its name, its value, and a remove
//! button. Typing in the blank row at the end adds a row. Bulk edit shows the
//! whole list as text, one `name: value` per line, with `//` in front of the
//! disabled ones.
//!
//! A table can also mark rows secret (environments do): a lock button per
//! row, the value hidden until shown, and a warning on a plain value that
//! looks like a secret. Such tables have no bulk edit, since the text would
//! show every secret.
//!
//! An assertions table has an operator between the name (the target) and
//! the value, picked from a list; its pairs hold `operator value` as the
//! value, as files do.

use butter_core::assertions::{self, Operator};
use butter_core::model::{About, KeyValue};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div,
    px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::headers;
use crate::theme;
use crate::ui::{self, Inactive as _};
use crate::var_input::{Suggestion, VarInput};
use crate::var_scope::VarScope;

pub const ROW_HEIGHT: f32 = 32.0;

/// What a table lets the person change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// Rows can be added, removed, renamed and switched off.
    Free,
    /// The names come from elsewhere (path parameters come from the URL):
    /// only the values can be typed.
    FixedNames,
}

/// What a table holds and helps with.
pub struct Options {
    pub shape: Shape,
    /// Shown in empty name and value fields.
    pub placeholders: [&'static str; 2],
    /// The variables values can use, for colours, completion and hover.
    pub vars: Option<Entity<VarScope>>,
    /// Suggests header names and common values.
    pub headers: bool,
    /// Rows can be marked secret.
    pub secrets: bool,
    /// Rows have an operator, as assertions do.
    pub operators: bool,
    /// Whether rows can say what they are for.
    pub descriptions: Descriptions,
}

/// The column for what each row is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Descriptions {
    Never,
    /// Once a row says what it is for.
    WhenGiven,
    /// Asked for.
    Shown,
}

impl Options {
    pub fn new(shape: Shape, placeholders: [&'static str; 2]) -> Self {
        Self {
            shape,
            placeholders,
            vars: None,
            headers: false,
            secrets: false,
            operators: false,
            descriptions: Descriptions::Never,
        }
    }

    #[must_use]
    pub fn operators(mut self) -> Self {
        self.operators = true;
        self
    }

    /// A column for what each row is for, hidden until one says so or it is
    /// asked for.
    #[must_use]
    pub fn descriptions(mut self) -> Self {
        self.descriptions = Descriptions::WhenGiven;
        self
    }

    #[must_use]
    pub fn secrets(mut self) -> Self {
        self.secrets = true;
        self
    }

    #[must_use]
    pub fn vars(mut self, vars: Entity<VarScope>) -> Self {
        self.vars = Some(vars);
        self
    }

    #[must_use]
    pub fn headers(mut self) -> Self {
        self.headers = true;
        self
    }
}

pub enum KvTableEvent {
    /// The pairs changed by an edit in the table.
    Changed,
}

struct Row {
    name: Entity<InputState>,
    value: Entity<InputState>,
    name_cell: Entity<VarInput>,
    value_cell: Entity<VarInput>,
    enabled: bool,
    about: About,
    /// The description's field, while the column is shown.
    description: Option<(Entity<InputState>, Subscription)>,
    secret: bool,
    /// With [`Options::operators`]: how the row compares.
    operator: Operator,
    _subscriptions: [Subscription; 2],
}

#[allow(clippy::struct_excessive_bools, reason = "independent switches")]
pub struct KvTable {
    id: SharedString,
    /// Shown above the table, beside the bulk-edit switch.
    title: SharedString,
    shape: Shape,
    rows: Vec<Row>,
    /// The pairs as last reported, so a change that changes nothing (such as
    /// the field reporting Enter) isn't reported again.
    pairs: Vec<KeyValue>,
    /// Which of `pairs` are secret, as last reported. Always false without
    /// [`Options::secrets`].
    secret: Vec<bool>,
    /// The text while bulk editing.
    bulk: Option<(Entity<TextareaState>, Subscription)>,
    /// The pairs the text started from. A name half typed is no pair's, so
    /// descriptions come from these and not from the last keystroke's.
    bulk_from: Vec<KeyValue>,
    name_placeholder: SharedString,
    value_placeholder: SharedString,
    vars: Option<Entity<VarScope>>,
    headers: bool,
    secrets: bool,
    /// The secrets can't be seen or changed: their environment is locked.
    locked: bool,
    operators: bool,
    descriptions: Descriptions,
}

impl EventEmitter<KvTableEvent> for KvTable {}

impl KvTable {
    pub fn new(
        id: impl Into<SharedString>,
        options: Options,
        pairs: &[KeyValue],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let [name_placeholder, value_placeholder] = options.placeholders;
        let mut this = Self {
            id: id.into(),
            title: SharedString::default(),
            shape: options.shape,
            rows: Vec::new(),
            pairs: Vec::new(),
            secret: Vec::new(),
            bulk: None,
            bulk_from: Vec::new(),
            name_placeholder: name_placeholder.into(),
            value_placeholder: value_placeholder.into(),
            vars: options.vars,
            headers: options.headers,
            secrets: options.secrets,
            locked: false,
            operators: options.operators,
            descriptions: options.descriptions,
        };
        this.set_pairs(pairs, window, cx);
        this
    }

    pub fn set_title(&mut self, title: &str) {
        self.title = title.to_owned().into();
    }

    pub fn pairs(&self) -> &[KeyValue] {
        &self.pairs
    }

    /// Which of [`KvTable::pairs`] are secret, in the same order.
    pub fn secret_flags(&self) -> &[bool] {
        &self.secret
    }

    /// Shows `pairs` with which of them are secret, as [`KvTable::set_pairs`]
    /// does. Doesn't report a change.
    pub fn set_rows(
        &mut self,
        pairs: &[KeyValue],
        secret: &[bool],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_pairs(pairs, window, cx);
        let flags: Vec<bool> = (0..pairs.len())
            .map(|ix| self.secrets && secret.get(ix).copied().unwrap_or(false))
            .collect();
        for (ix, row) in self.rows.iter_mut().enumerate() {
            let secret = flags.get(ix).copied().unwrap_or(false);
            if row.secret != secret {
                row.secret = secret;
                Self::show_secret(row, secret, window, cx);
            }
        }
        self.secret = flags;
        self.set_locked(self.locked, window, cx);
    }

    /// Locks the secret rows, which show dots and can't be changed, or
    /// unlocks them.
    pub fn set_locked(&mut self, locked: bool, window: &mut Window, cx: &mut Context<Self>) {
        let unlocking = self.locked && !locked;
        self.locked = locked;
        let fixed = self.shape == Shape::FixedNames;
        for row in &self.rows {
            row.name_cell.update(cx, |cell, _| {
                cell.set_readonly(fixed || (locked && row.secret));
            });
            if unlocking && row.secret {
                // One shown before stays hidden now.
                Self::show_secret(row, true, window, cx);
            }
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Hides or shows a row's value for whether it is secret.
    fn show_secret(row: &Row, secret: bool, window: &mut Window, cx: &mut App) {
        row.value
            .update(cx, |input, cx| input.set_masked(secret, window, cx));
        row.value_cell
            .update(cx, |cell, cx| cell.set_mask_toggle(secret, cx));
    }

    /// Shows `pairs`, as when the request was changed elsewhere. Rows are
    /// updated in place, so a field being typed in keeps its caret. Doesn't
    /// report a change.
    pub fn set_pairs(&mut self, pairs: &[KeyValue], window: &mut Window, cx: &mut Context<Self>) {
        if self.pairs == pairs && self.rows.len() == self.wanted_rows(pairs.len()) {
            return;
        }
        self.pairs = pairs.to_vec();
        let wanted = self.wanted_rows(pairs.len());
        self.rows.truncate(wanted);
        while self.rows.len() < wanted {
            let row = self.new_row(window, cx);
            self.rows.push(row);
        }
        let blank = KeyValue::new("", "");
        let operators = self.operators;
        for (ix, row) in self.rows.iter_mut().enumerate() {
            let pair = pairs.get(ix).unwrap_or(&blank);
            row.enabled = pair.enabled;
            row.about.clone_from(&pair.about);
            let value = if operators {
                let (operator, value) = assertions::split(&pair.value);
                row.operator = operator;
                value.to_owned()
            } else {
                pair.value.clone()
            };
            for (input, text) in [(&row.name, &pair.name), (&row.value, &value)] {
                if input.read(cx).value() != text.as_str() {
                    input.update(cx, |input, cx| input.set_value(text.clone(), window, cx));
                }
            }
        }
        if let Some((bulk, _)) = &self.bulk {
            let text = to_text(pairs);
            self.bulk_from = pairs.to_vec();
            if to_text(&parse_text(&bulk.read(cx).value())) != text {
                bulk.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        self.secret = self.read_secret(pairs.len());
        self.show_descriptions(window, cx);
        cx.notify();
    }

    /// Whether a row says what it is for.
    fn has_descriptions(&self) -> bool {
        self.rows.iter().any(|r| !r.about.description.is_empty())
    }

    /// Whether the descriptions' column is shown.
    pub fn describes(&self) -> bool {
        match self.descriptions {
            Descriptions::Never => false,
            Descriptions::WhenGiven => self.has_descriptions(),
            Descriptions::Shown => true,
        }
    }

    /// Shows or hides the empty descriptions' column.
    pub fn toggle_descriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.descriptions = match self.descriptions {
            Descriptions::Never => return,
            Descriptions::WhenGiven => Descriptions::Shown,
            Descriptions::Shown => Descriptions::WhenGiven,
        };
        self.show_descriptions(window, cx);
        cx.notify();
    }

    /// Gives every row a field for its description while the column is
    /// shown, and takes them away when it isn't.
    fn show_descriptions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Emptying the last one doesn't take the column away under the caret.
        let typing = self.rows.iter().any(|row| {
            let field = row.description.as_ref();
            field.is_some_and(|(f, _)| f.focus_handle(cx).is_focused(window))
        });
        if typing {
            self.descriptions = Descriptions::Shown;
        }
        let shown = self.describes();
        for ix in 0..self.rows.len() {
            if !shown {
                self.rows[ix].description = None;
                continue;
            }
            if self.rows[ix].description.is_none() {
                let field = cx.new(|cx| InputState::new(window, cx).placeholder("Description"));
                let subscription =
                    cx.subscribe_in(&field, window, |this, field, event, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.described(field, window, cx);
                        }
                    });
                self.rows[ix].description = Some((field, subscription));
            }
            let row = &self.rows[ix];
            if let Some((field, _)) = &row.description {
                // One line here, whatever the file has.
                let text = row.about.description.replace('\n', " ");
                if field.read(cx).value() != text.as_str() {
                    field.update(cx, |field, cx| field.set_value(text, window, cx));
                }
            }
        }
    }

    /// A description was typed.
    fn described(
        &mut self,
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = field.read(cx).value().to_string();
        let row = self
            .rows
            .iter_mut()
            .find(|r| r.description.as_ref().is_some_and(|(f, _)| f == field));
        let Some(row) = row else {
            return;
        };
        if row.about.description.replace('\n', " ") == text {
            return;
        }
        row.about.description = text;
        self.show_descriptions(window, cx);
        let pairs = self.read_rows(cx);
        self.report(pairs, cx);
    }

    #[cfg(test)]
    pub fn description(&self, row: usize) -> Option<Entity<InputState>> {
        self.rows[row].description.as_ref().map(|(f, _)| f.clone())
    }

    /// Free tables keep a blank row at the end to type new pairs into.
    fn wanted_rows(&self, pairs: usize) -> usize {
        match self.shape {
            Shape::Free => pairs + 1,
            Shape::FixedNames => pairs,
        }
    }

    fn new_row(&self, window: &mut Window, cx: &mut Context<Self>) -> Row {
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder(self.name_placeholder.clone()));
        let value =
            cx.new(|cx| InputState::new(window, cx).placeholder(self.value_placeholder.clone()));
        let watch = |input: &Entity<InputState>, cx: &mut Context<Self>| {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.rows_edited(window, cx);
                }
            })
        };
        let subscriptions = [watch(&name, cx), watch(&value, cx)];
        let readonly = self.shape == Shape::FixedNames;
        let name_suggest = self.headers.then(|| -> crate::var_input::Suggest {
            std::rc::Rc::new(|text: &str, _: &App| {
                headers::matching(headers::NAMES, text)
                    .into_iter()
                    .map(Suggestion::plain)
                    .collect()
            })
        });
        let value_suggest = self.headers.then(|| -> crate::var_input::Suggest {
            let name = name.clone();
            std::rc::Rc::new(move |text: &str, cx: &App| {
                let list = headers::values(&name.read(cx).value());
                headers::matching(list, text)
                    .into_iter()
                    .map(Suggestion::plain)
                    .collect()
            })
        });
        let name_cell = cx.new(|cx| {
            let mut cell = VarInput::new(name.clone(), None, window, cx)
                .plain()
                .small();
            cell.set_readonly(readonly);
            match name_suggest {
                Some(suggest) => cell.suggest(suggest),
                None => cell,
            }
        });
        let value_cell = cx.new(|cx| {
            let cell = VarInput::new(value.clone(), self.vars.clone(), window, cx)
                .plain()
                .small();
            match value_suggest {
                Some(suggest) => cell.suggest(suggest),
                None => cell,
            }
        });
        Row {
            name,
            value,
            name_cell,
            value_cell,
            enabled: true,
            about: About::default(),
            description: None,
            secret: false,
            operator: Operator::Eq,
            _subscriptions: subscriptions,
        }
    }

    /// The pairs as the rows now show them. Blank rows at the end don't
    /// count until something is typed in them.
    fn read_rows(&self, cx: &App) -> Vec<KeyValue> {
        let mut pairs: Vec<KeyValue> = self
            .rows
            .iter()
            .map(|row| {
                let name = row.name.read(cx).value().to_string();
                let mut value = row.value.read(cx).value().to_string();
                // A row with nothing typed stays blank, whatever its operator.
                let untouched = name.is_empty() && value.is_empty() && row.operator == Operator::Eq;
                if self.operators && !untouched {
                    value = assertions::join(row.operator, &value);
                }
                KeyValue {
                    name,
                    value,
                    enabled: row.enabled,
                    about: row.about.clone(),
                }
            })
            .collect();
        if self.shape == Shape::Free {
            while pairs
                .last()
                .is_some_and(|p| p.name.is_empty() && p.value.is_empty())
            {
                pairs.pop();
            }
        }
        pairs
    }

    /// Which rows holding pairs are secret.
    fn read_secret(&self, pairs: usize) -> Vec<bool> {
        self.rows.iter().take(pairs).map(|r| r.secret).collect()
    }

    fn rows_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pairs = self.read_rows(cx);
        let wanted = self.wanted_rows(pairs.len());
        // Typing in the blank row makes it a real one: add a new blank row.
        if self.rows.len() < wanted {
            let row = self.new_row(window, cx);
            self.rows.push(row);
        }
        // Emptying it again leaves blank rows to spare. The one being typed
        // in stays, so the keyboard isn't left without a field.
        while self.rows.len() > wanted
            && self.rows.last().is_some_and(|row| {
                [&row.name, &row.value]
                    .into_iter()
                    .all(|input| !input.focus_handle(cx).is_focused(window))
            })
        {
            self.rows.pop();
        }
        self.show_descriptions(window, cx);
        self.report(pairs, cx);
    }

    fn report(&mut self, pairs: Vec<KeyValue>, cx: &mut Context<Self>) {
        let secret = self.read_secret(pairs.len());
        if pairs != self.pairs || secret != self.secret {
            self.pairs = pairs;
            self.secret = secret;
            cx.emit(KvTableEvent::Changed);
        }
        cx.notify();
    }

    fn toggle_secret(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        row.secret = !row.secret;
        let secret = row.secret;
        Self::show_secret(&self.rows[ix], secret, window, cx);
        let pairs = self.read_rows(cx);
        self.report(pairs, cx);
    }

    /// Sets the operator of row `ix`. Picking one in the blank row makes it
    /// a real row.
    pub fn set_operator(
        &mut self,
        ix: usize,
        operator: Operator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        if row.operator == operator {
            return;
        }
        row.operator = operator;
        self.rows_edited(window, cx);
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get_mut(ix) else {
            return;
        };
        row.enabled = !row.enabled;
        let pairs = self.read_rows(cx);
        self.report(pairs, cx);
    }

    fn remove(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.pairs.len() {
            self.rows.remove(ix);
            let pairs = self.read_rows(cx);
            self.report(pairs, cx);
        }
    }

    /// Puts the caret in row `ix`'s value, as when showing an assertion.
    pub fn focus_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.bulk.is_some() {
            self.toggle_bulk(window, cx);
        }
        if let Some(row) = self.rows.get(ix) {
            let focus = row.value.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    /// Switches between rows and text.
    pub fn toggle_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bulk.take().is_some() {
            let pairs = self.pairs.clone();
            self.pairs.clear();
            self.set_pairs(&pairs, window, cx);
            return;
        }
        let text = to_text(&self.pairs);
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).auto_grow(4, 24);
            state.set_value(text, window, cx);
            state
        });
        let subscription = cx.subscribe_in(&input, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                let mut pairs = parse_text(&input.read(cx).value());
                KeyValue::keep_about(&this.bulk_from, &mut pairs);
                this.report(pairs, cx);
            }
        });
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
        self.bulk = Some((input, subscription));
        self.bulk_from = self.pairs.clone();
        cx.notify();
    }

    #[cfg(test)]
    pub fn cell(&self, row: usize, value: bool) -> Entity<InputState> {
        let row = &self.rows[row];
        if value {
            row.value.clone()
        } else {
            row.name.clone()
        }
    }

    #[cfg(test)]
    pub fn cell_view(&self, row: usize, value: bool) -> Entity<VarInput> {
        let row = &self.rows[row];
        if value {
            row.value_cell.clone()
        } else {
            row.name_cell.clone()
        }
    }

    #[cfg(test)]
    pub fn bulk_input(&self) -> Option<Entity<TextareaState>> {
        self.bulk.as_ref().map(|(input, _)| input.clone())
    }

    #[cfg(test)]
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let blank = ix >= self.pairs.len();
        let describes = self.describes();
        let locked = self.locked && row.secret;
        let free = self.shape == Shape::Free && !locked;
        let group: SharedString = format!("{}-row-{ix}", self.id).into();
        let name = self
            .pairs
            .get(ix)
            .map(|p| p.name.trim())
            .filter(|n| !n.is_empty())
            .map_or_else(|| format!("row {}", ix + 1), str::to_owned);
        h_flex()
            .id((self.id.clone(), ix))
            .group(group.clone())
            .h(px(ROW_HEIGHT))
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .w(px(32.0))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .debug_selector({
                        let id = self.id.clone();
                        move || format!("{id}-toggle-{ix}")
                    })
                    .when(!blank, |d| {
                        d.child(
                            ui::checkbox((self.id.clone(), ix))
                                .accessibility_label(format!("Use {name}"))
                                .checked(row.enabled)
                                .inactive(locked)
                                .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                    this.toggle(ix, cx);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .map(|d| {
                        if describes {
                            d.min_w_0()
                                .flex_shrink(1.0)
                                .flex_grow(0.8)
                                .flex_basis(px(0.0))
                        } else {
                            d.w(px(220.0)).flex_none()
                        }
                    })
                    .border_r_1()
                    .border_color(border)
                    .when(!row.enabled, |d| d.opacity(0.55))
                    .child(row.name_cell.clone()),
            )
            .when(self.operators, |d| {
                d.child(self.render_operator(ix, row, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!row.enabled, |d| d.opacity(0.55))
                    .map(|d| {
                        if locked {
                            d.child(
                                div()
                                    .px(px(9.0))
                                    .text_color(theme::colors(cx).text_secondary)
                                    .child("••••••••"),
                            )
                        } else if !self.operators || row.operator.takes_value() {
                            d.child(row.value_cell.clone())
                        } else {
                            d
                        }
                    }),
            )
            .when(describes, |d| {
                d.child(Self::render_description(row, blank, cx))
            })
            .when(self.secrets, |d| {
                d.child(self.render_lock(ix, row, blank, cx))
            })
            .child(self.render_remove(ix, &name, group, free && !blank, cx))
    }

    fn render_description(row: &Row, blank: bool, cx: &App) -> impl IntoElement + use<> {
        let field = row.description.as_ref().filter(|_| !blank);
        div()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .flex_shrink(1.0)
            .flex_grow(1.5)
            .flex_basis(px(0.0))
            .border_l_1()
            .border_color(cx.theme().border)
            .when(!row.enabled, |d| d.opacity(0.55))
            .children(field.map(|(field, _)| ui::input(field).plain().small()))
            .when(blank, |d| {
                d.child(
                    div()
                        .px(px(9.0))
                        .text_size(px(12.5))
                        .text_color(cx.theme().muted_foreground)
                        .child("Description"),
                )
            })
    }

    /// The button that removes a row, seen while the pointer is on it.
    fn render_remove(
        &self,
        ix: usize,
        name: &str,
        group: SharedString,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .w(px(32.0))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .debug_selector({
                let id = self.id.clone();
                move || format!("{id}-remove-{ix}")
            })
            .when(shown, |d| {
                d.child(
                    div()
                        .invisible()
                        .group_hover(group, gpui::Styled::visible)
                        .child(
                            ui::button((SharedString::from(format!("{}-remove", self.id)), ix))
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .accessibility_label(format!("Remove {name}"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.remove(ix, cx);
                                })),
                        ),
                )
            })
    }
}

impl KvTable {
    /// The operator of an assertions row, picked from a list.
    fn render_operator(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let current = row.operator;
        let this = cx.entity().downgrade();
        div()
            .w(px(128.0))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .border_r_1()
            .border_color(border)
            .when(!row.enabled, |d| d.opacity(0.55))
            .child(
                ui::button((SharedString::from(format!("{}-operator", self.id)), ix))
                    .ghost()
                    .small()
                    .w_full()
                    .h_full()
                    .accessibility_label(format!("Operator {current}"))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(current.as_str()),
                    )
                    .dropdown_menu(move |menu, window, cx| {
                        let menu = menu
                            .accessibility_label("Operator")
                            .scrollable(true)
                            .max_h(px(360.0));
                        let mut menu = menu;
                        for op in Operator::ALL {
                            let this = this.clone();
                            menu = menu.item(
                                PopupMenuItem::new(op.as_str())
                                    .checked(op == current)
                                    .on_click(move |_, window, cx| {
                                        this.update(cx, |this, cx| {
                                            this.set_operator(ix, op, window, cx);
                                        })
                                        .ok();
                                    }),
                            );
                            // Groups: comparisons, lists, text, length,
                            // then the checks that take no value.
                            if matches!(
                                op,
                                Operator::Lte
                                    | Operator::NotIn
                                    | Operator::EndsWith
                                    | Operator::Between
                            ) {
                                menu = menu.separator();
                            }
                        }
                        let _ = (window, cx);
                        menu
                    }),
            )
    }

    /// The button that makes a row secret or plain. A plain row whose name
    /// or value looks like a secret is marked with a warning.
    fn render_lock(
        &self,
        ix: usize,
        row: &Row,
        blank: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = theme::colors(cx);
        let warning = cx.theme().warning;
        let pair = self.pairs.get(ix);
        let looks = !row.secret && pair.is_some_and(|p| looks_secret(&p.name, &p.value));
        let (icon, color, tooltip) = if row.secret {
            ("icons/lock.svg", colors.accent_text, "Secret")
        } else if looks {
            ("icons/triangle-alert.svg", warning, "Looks like a secret")
        } else {
            ("icons/lock-open.svg", colors.text_secondary, "Make secret")
        };
        div()
            .w(px(32.0))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .border_l_1()
            .border_color(cx.theme().border)
            .debug_selector({
                let id = self.id.clone();
                move || format!("{id}-secret-{ix}")
            })
            .when(!blank && self.locked, |d| {
                d.child(
                    gpui_component::Icon::empty()
                        .path(icon)
                        .size(px(14.0))
                        .text_color(color),
                )
            })
            .when(!blank && !self.locked, |d| {
                d.child(
                    ui::button((SharedString::from(format!("{}-secret", self.id)), ix))
                        .ghost()
                        .xsmall()
                        .child(gpui_component::Icon::empty().path(icon).text_color(color))
                        .tooltip(tooltip)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.toggle_secret(ix, window, cx);
                        })),
                )
            })
    }
}

impl Render for KvTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let secondary = theme::colors(cx).text_secondary;
        let border = theme.border;
        let radius = theme.radius;
        let free = self.shape == Shape::Free;
        let bulk = self.bulk.as_ref().map(|(input, _)| input.clone());
        let toggle = ui::button(SharedString::from(format!("{}-bulk", self.id)))
            .ghost()
            .xsmall()
            .label(if bulk.is_some() {
                "Key/value"
            } else {
                "Bulk edit"
            })
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.toggle_bulk(window, cx)));
        let body = match bulk {
            Some(input) => ui::textarea(&input).mono().into_any_element(),
            None => v_flex()
                .border_1()
                .border_color(border)
                .rounded(radius)
                .overflow_hidden()
                .children(
                    self.rows
                        .iter()
                        .enumerate()
                        .map(|(ix, row)| self.render_row(ix, row, cx).into_any_element())
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
        };
        let bulk_edit = free && !self.secrets;
        // Once one row says what it is for, the column is there to stay.
        let can_describe = self.descriptions != Descriptions::Never;
        let describe =
            (can_describe && self.bulk.is_none() && !self.has_descriptions()).then(|| {
                ui::button(SharedString::from(format!("{}-describe", self.id)))
                    .ghost()
                    .xsmall()
                    .label(if self.describes() {
                        "Hide descriptions"
                    } else {
                        "Descriptions"
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.toggle_descriptions(window, cx);
                    }))
            });
        let header = !self.title.is_empty() || bulk_edit || describe.is_some();
        v_flex()
            .gap_1()
            .when(header, |d| {
                d.child(
                    h_flex()
                        .h(px(24.0))
                        .justify_between()
                        .text_color(secondary)
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_semibold()
                                .child(self.title.clone()),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .children(describe)
                                .when(bulk_edit, |d| d.child(toggle)),
                        ),
                )
            })
            .child(body)
    }
}

/// Whether a plain variable looks like it holds a secret, from its name
/// (`password`, `apiKey`, `client_secret`…) or its value (well-known token
/// prefixes, JSON Web Tokens). A value that refers to another variable,
/// such as `{{token}}`, doesn't: the other variable holds the secret.
pub fn looks_secret(name: &str, value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || value.starts_with("{{") {
        return false;
    }
    let name = name.to_ascii_lowercase().replace(['_', '-', '.', ' '], "");
    let secret_name = [
        "password",
        "passwd",
        "pwd",
        "secret",
        "token",
        "apikey",
        "accesskey",
        "privatekey",
        "credential",
        "authorization",
        "session",
        "cookie",
        "signature",
    ]
    .iter()
    .any(|word| name.contains(word));
    let secret_value = [
        "sk_",
        "sk-",
        "rk_",
        "pk_live_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
        "ASIA",
        "AIza",
        "ya29.",
        "Bearer ",
        "Basic ",
    ]
    .iter()
    .any(|prefix| value.starts_with(prefix))
        || (value.starts_with("eyJ") && value.matches('.').count() == 2)
        || value.contains("-----BEGIN");
    secret_name || secret_value
}

/// The pairs as bulk-edit text.
pub fn to_text(pairs: &[KeyValue]) -> String {
    pairs
        .iter()
        .map(|p| {
            let off = if p.enabled { "" } else { "//" };
            format!("{off}{}: {}", p.name, p.value)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pairs from bulk-edit text. A line without a colon is a name with an empty
/// value; blank lines are skipped.
pub fn parse_text(text: &str) -> Vec<KeyValue> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let line = line.trim_start();
            let (enabled, line) = match line.strip_prefix("//") {
                Some(rest) => (false, rest.trim_start()),
                None => (true, line),
            };
            let (name, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            KeyValue {
                enabled,
                ..KeyValue::new(name.trim(), value.trim_end())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_text_round_trips() {
        let pairs = vec![
            KeyValue::new("Accept", "application/json"),
            KeyValue {
                enabled: false,
                ..KeyValue::new("X-Debug", "1")
            },
            KeyValue::new("Referer", "https://example.test:8080/a"),
            KeyValue::new("Empty", ""),
        ];
        let text = to_text(&pairs);
        assert_eq!(
            text,
            "Accept: application/json\n//X-Debug: 1\nReferer: https://example.test:8080/a\nEmpty: "
        );
        assert_eq!(parse_text(&text), pairs);
    }

    #[test]
    fn secrets_are_spotted_by_name_or_value() {
        assert!(looks_secret("password", "hunter2"));
        assert!(looks_secret("client_secret", "abc"));
        assert!(looks_secret("API-Key", "abc"));
        assert!(looks_secret("x", "ghp_0123456789abcdef"));
        assert!(looks_secret(
            "x",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2ln"
        ));
        assert!(!looks_secret("password", "{{password}}"));
        assert!(!looks_secret("password", ""));
        assert!(!looks_secret("baseUrl", "https://api.example.test"));
        assert!(!looks_secret("pageSize", "50"));
    }

    #[test]
    fn bulk_text_is_forgiving() {
        assert_eq!(
            parse_text("  a:1\n\n// b :  two  \nc\n"),
            [
                KeyValue::new("a", "1"),
                KeyValue {
                    enabled: false,
                    ..KeyValue::new("b", " two")
                },
                KeyValue::new("c", ""),
            ]
        );
    }
}

#[cfg(test)]
mod ui_tests;
