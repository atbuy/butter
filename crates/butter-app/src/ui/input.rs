//! Butter's text fields: the toolkit's inputs, sized to match the buttons
//! beside them, filled so they read as places to type, and answering the
//! pointer and Escape the same way everywhere.
//!
//! - Heights 24, 28 and 32 px, as `ui::button`, with 12 to 13 px text.
//! - A filled well with a hairline border that brightens under the pointer;
//!   a focused field keeps the 1px accent border.
//! - Disabled: no fill and dimmed text. An error: a red border, which stays
//!   red while focused, and [`field_error`] under the field says why.
//! - `mono` for values typed exactly: URLs, headers, variables.
//! - Escape in a field changed since it was focused puts its earlier value
//!   back, as an edit of its own: whoever listens to the field hears of it,
//!   and undo reverses it. A second Escape goes on to whatever Escape does
//!   around it.
//! - [`Input::number`] keeps a field to whole numbers, which Up and Down step.

use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui::{
    App, ElementId, Entity, Focusable as _, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Refineable as _, RenderOnce, SharedString, StatefulInteractiveElement as _,
    StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::input::{
    Escape, Input as Base, InputState, MoveDown, MoveUp, Textarea as BaseTextarea, TextareaState,
};
use gpui_component::{ActiveTheme as _, Disableable, Sizable, Size};

/// Height, text size and side padding for a field of `size`.
fn metrics(size: Size) -> (f32, f32, f32) {
    match size {
        Size::XSmall => (24.0, 12.0, 8.0),
        Size::Small => (28.0, 12.5, 9.0),
        Size::Large => (36.0, 13.5, 12.0),
        _ => (32.0, 13.0, 10.0),
    }
}

/// Monospaced text is set half a pixel smaller, to sit level with Inter.
const MONO_SHRINK: f32 = 0.5;

/// The border of a field under the pointer.
fn hover_border(cx: &App) -> Hsla {
    let theme = cx.theme();
    theme.input.blend(theme.foreground.opacity(0.14))
}

/// Whether the pointer is over the element keyed `id`, kept across frames.
fn hover_state(id: &ElementId, window: &mut Window, cx: &mut App) -> Entity<bool> {
    window.use_keyed_state(ElementId::Name(format!("{id}-hover").into()), cx, |_, _| {
        false
    })
}

/// A one-line text field showing `state`.
pub fn input(state: &Entity<InputState>) -> Input {
    #[allow(clippy::disallowed_methods, reason = "this is the wrapper")]
    let base = Base::new(state);
    Input {
        base,
        state: state.clone(),
        style: StyleRefinement::default(),
        size: Size::Medium,
        plain: false,
        disabled: false,
        error: false,
        mono: false,
        restores: true,
        on_restore: None,
        number: None,
    }
}

/// A one-line text field. Styles set on it lay out the field as a whole.
#[derive(IntoElement)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an independent part of the field's look"
)]
pub struct Input {
    base: Base,
    state: Entity<InputState>,
    style: StyleRefinement,
    size: Size,
    plain: bool,
    disabled: bool,
    error: bool,
    mono: bool,
    restores: bool,
    on_restore: Option<RestoreHandler>,
    number: Option<RangeInclusive<u64>>,
}

type RestoreHandler = Rc<dyn Fn(&mut App)>;

impl Input {
    /// Without fill or border, for a field inside a table cell.
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// Marks the field as holding a value that isn't accepted.
    pub fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }

    /// Sets the value in the monospaced font, for text typed exactly.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Whether Escape puts back the value the field had when focused. On by
    /// default; off for fields where Escape already cancels or closes.
    pub fn restore_on_escape(mut self, restores: bool) -> Self {
        self.restores = restores;
        self
    }

    /// Runs `handler` when Escape puts back the earlier value, before the
    /// field reports the change.
    pub fn on_restore(mut self, handler: impl Fn(&mut App) + 'static) -> Self {
        self.on_restore = Some(Rc::new(handler));
        self
    }

    /// Keeps the field to whole numbers within `range`; Up and Down step it.
    pub fn number(mut self, range: RangeInclusive<u64>) -> Self {
        self.number = Some(range);
        self
    }

    /// A unit shown after the value, such as "ms".
    pub fn unit(self, unit: impl Into<SharedString>) -> Self {
        let unit = unit.into();
        self.suffix(UnitLabel(unit))
    }

    pub fn prefix(mut self, prefix: impl IntoElement) -> Self {
        self.base = self.base.prefix(prefix);
        self
    }

    pub fn suffix(mut self, suffix: impl IntoElement) -> Self {
        self.base = self.base.suffix(suffix);
        self
    }

    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.base = self.base.cleanable(cleanable);
        self
    }

    pub fn mask_toggle(mut self) -> Self {
        self.base = self.base.mask_toggle();
        self
    }

    pub fn readonly(mut self, readonly: bool) -> Self {
        self.base = self.base.readonly(readonly);
        self
    }

    pub fn on_paste(
        mut self,
        handler: impl Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.base = self.base.on_paste(handler);
        self
    }
}

/// A unit after a field's value.
#[derive(IntoElement)]
struct UnitLabel(SharedString);

impl RenderOnce for UnitLabel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .text_size(px(12.0))
            .text_color(cx.theme().muted_foreground)
            .child(self.0)
    }
}

impl Styled for Input {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Sizable for Input {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl Disableable for Input {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// Moves the number in `state` by `by`, within `range`.
fn step(
    state: &Entity<InputState>,
    range: &RangeInclusive<u64>,
    by: i64,
    window: &mut Window,
    cx: &mut App,
) {
    let now = state.read(cx).value().trim().parse::<u64>().ok();
    let next = match now {
        Some(n) => n.saturating_add_signed(by),
        None => *range.start(),
    }
    .clamp(*range.start(), *range.end());
    state.update(cx, |s, cx| s.set_value(next.to_string(), window, cx));
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = ElementId::NamedInteger("field".into(), self.state.entity_id().as_u64());
        let hovered = hover_state(&id, window, cx);
        // The value when the field was last unfocused, or first drawn as in a
        // form that opens on it: what Escape puts back.
        let now = self.state.read(cx).value();
        let start = window.use_keyed_state(
            ElementId::NamedInteger("field-start".into(), self.state.entity_id().as_u64()),
            cx,
            |_, _| now,
        );
        let focused = self.state.read(cx).focus_handle(cx).is_focused(window);
        if !focused {
            let value = self.state.read(cx).value();
            start.update(cx, |start, _| *start = value);
        }
        if let Some(range) = self.number.clone() {
            // Applied each frame: the state may be made anywhere.
            self.state.update(cx, |s, cx| {
                s.set_validator(
                    move |text, _| {
                        text.is_empty()
                            || (text.chars().all(|c| c.is_ascii_digit())
                                && text.parse::<u64>().is_ok_and(|n| n <= *range.end()))
                    },
                    cx,
                );
            });
        }

        let theme = cx.theme();
        let field = crate::theme::colors(cx).field;
        let (height, text, pad) = metrics(self.size);
        let text = if self.mono { text - MONO_SHRINK } else { text };
        let mut base = self
            .base
            .with_size(self.size)
            .disabled(self.disabled)
            .text_size(px(text));
        if self.mono {
            base = base.font_family(theme.mono_font_family.clone());
        }
        if self.plain {
            base = base.appearance(false);
        } else {
            let border = if self.error {
                theme.danger
            } else if self.disabled {
                theme.input.opacity(0.6)
            } else if *hovered.read(cx) {
                hover_border(cx)
            } else {
                theme.input
            };
            base = Styled::h(base, px(height))
                .py_0()
                .px(px(pad))
                .bg(if self.disabled {
                    theme.background
                } else {
                    field
                })
                .border_color(border)
                // An error keeps its red border while focused.
                .focus_bordered(!self.error);
            if self.disabled {
                base = base.text_color(theme.muted_foreground);
            }
        }

        let mut wrapper = div().id(id).w_full();
        wrapper.style().refine(&self.style);
        let state = self.state.clone();
        let restores = self.restores;
        let on_restore = self.on_restore;
        wrapper
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |h, cx| {
                    if *h != *over {
                        *h = *over;
                        cx.notify();
                    }
                });
            })
            .on_action(move |_: &Escape, window, cx| {
                let earlier = start.read(cx).clone();
                if restores && state.read(cx).value() != earlier {
                    if let Some(handler) = &on_restore {
                        handler(cx);
                    }
                    // `set_value` reports no change, so whoever holds the
                    // value would keep the edit.
                    state.update(cx, |s, cx| s.replace_all(earlier, window, cx));
                } else {
                    cx.propagate();
                }
            })
            .when_some(self.number, |wrapper, range| {
                let (up, down) = (self.state.clone(), self.state.clone());
                let range_down = range.clone();
                wrapper
                    .capture_action(move |_: &MoveUp, window, cx| {
                        step(&up, &range, 1, window, cx);
                    })
                    .capture_action(move |_: &MoveDown, window, cx| {
                        step(&down, &range_down, -1, window, cx);
                    })
            })
            .child(base)
    }
}

/// A multi-line text field showing `state`, filled like [`input`].
pub fn textarea(state: &Entity<TextareaState>) -> Textarea {
    #[allow(clippy::disallowed_methods, reason = "this is the wrapper")]
    let base = BaseTextarea::new(state);
    Textarea {
        base,
        state: state.clone(),
        style: StyleRefinement::default(),
        mono: false,
    }
}

/// A multi-line text field. Styles set on it lay out the field as a whole.
#[derive(IntoElement)]
pub struct Textarea {
    base: BaseTextarea,
    state: Entity<TextareaState>,
    style: StyleRefinement,
    mono: bool,
}

impl Textarea {
    /// Sets the text in the monospaced font, for text typed exactly.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

impl Styled for Textarea {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Textarea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = ElementId::NamedInteger("textarea".into(), self.state.entity_id().as_u64());
        let hovered = hover_state(&id, window, cx);
        let theme = cx.theme();
        let border = if *hovered.read(cx) {
            hover_border(cx)
        } else {
            theme.input
        };
        let (_, text, _) = metrics(Size::Medium);
        let mut base = self
            .base
            .bg(crate::theme::colors(cx).field)
            .border_color(border);
        base = if self.mono {
            base.font_family(theme.mono_font_family.clone())
                .text_size(px(text - MONO_SHRINK))
        } else {
            base.text_size(px(text))
        };
        let mut wrapper = div().id(id).w_full();
        wrapper.style().refine(&self.style);
        wrapper
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |h, cx| {
                    if *h != *over {
                        *h = *over;
                        cx.notify();
                    }
                });
            })
            .child(base)
    }
}

/// Why the field above isn't accepted, to set just under it.
pub fn field_error(message: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .text_size(px(12.0))
        .text_color(cx.theme().danger)
        .child(message.into())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, TestAppContext, VisualTestContext, Window, div,
    };
    use gpui_component::input::{Escape, InputEvent, InputState};

    use crate::keymap::UserKeys;

    /// A field inside a view that counts the Escapes reaching it.
    struct Form {
        field: Entity<InputState>,
        restores: bool,
        number: bool,
        escapes: Rc<Cell<u32>>,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let escapes = self.escapes.clone();
            let mut field = super::input(&self.field).restore_on_escape(self.restores);
            if self.number {
                field = field.number(1..=10);
            }
            div()
                .on_action(move |_: &Escape, _, _| escapes.set(escapes.get() + 1))
                .child(field)
        }
    }

    fn open<'a>(
        value: &str,
        restores: bool,
        number: bool,
        cx: &'a mut TestAppContext,
    ) -> (Entity<InputState>, Rc<Cell<u32>>, &'a mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.set_global(UserKeys::load_from(&dir.path().join("keybindings.json")).0);
            crate::actions::init(cx);
        });
        let escapes = Rc::new(Cell::new(0));
        let seen = escapes.clone();
        let value = value.to_owned();
        let (form, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
            Form {
                field,
                restores,
                number,
                escapes: seen,
            }
        });
        let field = cx.read_entity(&form, |f, _| f.field.clone());
        cx.run_until_parked();
        field.update_in(cx, |f, window, cx| f.focus(window, cx));
        cx.run_until_parked();
        (field, escapes, cx)
    }

    fn value(field: &Entity<InputState>, cx: &mut VisualTestContext) -> String {
        cx.read_entity(field, |f, _| f.value().to_string())
    }

    #[gpui::test]
    fn escape_puts_back_the_value_then_goes_on(cx: &mut TestAppContext) {
        let (field, escapes, cx) = open("orders", true, false, cx);
        cx.simulate_keystrokes("end");
        cx.simulate_input("-v2");
        assert_eq!(value(&field, cx), "orders-v2");
        cx.simulate_keystrokes("escape");
        assert_eq!(value(&field, cx), "orders", "the first Escape restores");
        assert_eq!(escapes.get(), 0, "and goes no further");
        cx.simulate_keystrokes("escape");
        assert_eq!(escapes.get(), 1, "the second goes on to the form");
    }

    #[gpui::test]
    fn escape_leaves_a_field_that_had_the_focus_from_the_start(cx: &mut TestAppContext) {
        let (field, _, cx) = open("orders", true, false, cx);
        let escapes = Rc::new(Cell::new(0));
        let seen = escapes.clone();
        let mut shown = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| InputState::new(window, cx).default_value("refunds"));
            field.update(cx, |f, cx| f.focus(window, cx));
            shown = Some(field.clone());
            Form {
                field,
                restores: true,
                number: false,
                escapes: seen,
            }
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        assert_eq!(value(&shown.unwrap(), cx), "refunds");
        assert_eq!(escapes.get(), 1, "it goes on to the form");
        drop(field);
    }

    #[gpui::test]
    fn escape_reports_the_change_and_can_be_undone(cx: &mut TestAppContext) {
        let (field, _, cx) = open("orders", true, false, cx);
        cx.simulate_keystrokes("end");
        cx.simulate_input("-v2");
        let heard = Rc::new(Cell::new(0));
        let count = heard.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&field, move |_, event: &InputEvent, _| {
                if matches!(event, InputEvent::Change) {
                    count.set(count.get() + 1);
                }
            })
        });
        cx.simulate_keystrokes("escape");
        assert_eq!(value(&field, cx), "orders");
        assert_eq!(heard.get(), 1, "whoever holds the value hears of it");
        cx.simulate_keystrokes("ctrl-z");
        assert_eq!(value(&field, cx), "orders-v2", "undo brings the edit back");
    }

    #[gpui::test]
    fn escape_goes_straight_on_where_it_cancels(cx: &mut TestAppContext) {
        let (field, escapes, cx) = open("orders", false, false, cx);
        cx.simulate_keystrokes("end");
        cx.simulate_input("-v2");
        cx.simulate_keystrokes("escape");
        assert_eq!(value(&field, cx), "orders-v2");
        assert_eq!(escapes.get(), 1);
    }

    #[gpui::test]
    fn a_number_field_takes_digits_and_steps_within_its_range(cx: &mut TestAppContext) {
        let (field, _, cx) = open("9", true, true, cx);
        cx.simulate_input("x");
        assert_eq!(value(&field, cx), "9", "letters are refused");
        cx.simulate_keystrokes("up");
        assert_eq!(value(&field, cx), "10");
        cx.simulate_keystrokes("up");
        assert_eq!(value(&field, cx), "10", "kept within the range");
        cx.simulate_keystrokes("down down");
        assert_eq!(value(&field, cx), "8");
    }
}
