//! Butter's controls: gpui-component's widgets with Butter's interaction
//! rules applied, so every screen gets them by construction.
//!
//! Anything you can click shows the pointer, and a disabled control goes back
//! to the arrow. gpui-component gives its buttons the arrow, so the app builds
//! its controls here instead of calling their constructors directly (clippy's
//! `disallowed-methods` enforces this). Disable them with
//! [`Inactive::inactive`] rather than `Disableable::disabled`, so the cursor
//! follows.
//!
//! Clickable rows built from `div()` set `cursor_pointer()` themselves.

#![allow(clippy::disallowed_methods)]

mod button;
pub mod dialog;
mod input;
mod logo;
pub mod motion;
mod segments;

mod badge;

pub use badge::{COLUMN_WIDTH as BADGE_COLUMN_WIDTH, method_badge, status_badge};
pub use button::{Button, MENU_GAP, close_when_left};
pub use dialog::{open_alert_dialog, open_dialog};
pub use input::{field_error, input, textarea};
pub use logo::logo;
pub use segments::segments;

use gpui::{ElementId, Styled};
use gpui_component::Disableable;
use gpui_component::checkbox::Checkbox;
use gpui_component::radio::Radio;
use gpui_component::switch::Switch;
use gpui_component::tab::Tab;

/// How far below the pointer a tooltip on a row starts, so the pointer
/// doesn't cover it. Such tooltips follow the pointer rather than their row.
const POINTER_CLEARANCE: f32 = 24.0;

/// A tooltip for an element that isn't a button, such as a list row. Buttons
/// take theirs with `.tooltip(text)`, which places it below the button.
pub fn tooltip(text: impl Into<gpui_component::text::Text>) -> gpui_component::tooltip::Tooltip {
    gpui_component::tooltip::Tooltip::new(text).mt(gpui::px(POINTER_CLEARANCE))
}

/// A button in Butter's sizes that shows the pointer.
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
}

/// A checkbox that shows the pointer.
pub fn checkbox(id: impl Into<ElementId>) -> Checkbox {
    Checkbox::new(id).cursor_pointer()
}

/// A radio button that shows the pointer.
pub fn radio(id: impl Into<ElementId>) -> Radio {
    Radio::new(id).cursor_pointer()
}

/// A switch that shows the pointer.
pub fn switch(id: impl Into<ElementId>) -> Switch {
    Switch::new(id).cursor_pointer()
}

/// The height of the first row of the request and of the response, which sit
/// side by side.
pub const HEADER_HEIGHT: f32 = 44.0;

/// A tab that shows the pointer.
pub fn tab() -> Tab {
    Tab::new().cursor_pointer()
}

/// Disabling that also puts the cursor back to the arrow.
pub trait Inactive: Disableable + Styled + Sized {
    /// Disables the control when `inactive` is true. A disabled control shows
    /// the arrow, since there is nothing to click.
    #[must_use]
    fn inactive(self, inactive: bool) -> Self {
        let this = self.disabled(inactive);
        if inactive {
            this.cursor_default()
        } else {
            this
        }
    }
}

impl<T: Disableable + Styled> Inactive for T {}

#[cfg(test)]
mod tests {
    use gpui::CursorStyle;

    use super::*;

    fn cursor(mut control: impl Styled) -> Option<CursorStyle> {
        control.style().mouse_cursor
    }

    #[test]
    fn controls_show_the_pointer() {
        let pointer = Some(CursorStyle::PointingHand);
        assert_eq!(cursor(button("b")), pointer);
        assert_eq!(cursor(checkbox("c")), pointer);
        assert_eq!(cursor(radio("r")), pointer);
        assert_eq!(cursor(switch("s")), pointer);
        assert_eq!(cursor(tab()), pointer);
    }

    #[test]
    fn a_disabled_control_shows_the_arrow() {
        assert_eq!(cursor(button("b").inactive(true)), Some(CursorStyle::Arrow));
        assert_eq!(
            cursor(checkbox("c").inactive(true)),
            Some(CursorStyle::Arrow)
        );
        assert_eq!(
            cursor(button("b").inactive(false)),
            Some(CursorStyle::PointingHand)
        );
    }
}
