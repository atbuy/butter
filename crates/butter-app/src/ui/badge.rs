//! Badges: short monospace labels on a faint chip of their colour. Request
//! methods use them everywhere a request is listed or chosen, and statuses
//! where a saved example is.

use butter_core::model::Method;
use gpui::{App, Div, FontWeight, Hsla, ParentElement as _, SharedString, Styled as _, div, px};
use gpui_component::ActiveTheme as _;

use crate::theme;

/// The width of a badge in a list column, so the names beside them line up.
/// Fits the longest short method label, "PATCH".
pub const COLUMN_WIDTH: f32 = 44.0;

/// A badge showing `label` in `color`, on a faint chip of the same colour.
/// It fits its label; give it a width to line badges up in a list.
fn badge(color: Hsla, label: impl Into<SharedString>, cx: &App) -> Div {
    let tint = if cx.theme().mode.is_dark() {
        0.16
    } else {
        0.12
    };
    div()
        .flex_none()
        .h(px(18.0))
        .px(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(color.opacity(tint))
        .text_color(color)
        .font_family("JetBrains Mono")
        .font_weight(FontWeight::BOLD)
        .text_size(px(10.5))
        .child(label.into())
}

/// A request method's badge, in the method's colour. `label` is the text to
/// show: the method's name, or [`crate::sidebar::method_label`] in a narrow
/// column, or the raw text of a method Butter doesn't know.
pub fn method_badge(method: Option<Method>, label: impl Into<SharedString>, cx: &App) -> Div {
    let colors = theme::colors(cx);
    badge(
        method.map_or(colors.method_other, |m| colors.method(m)),
        label,
        cx,
    )
}

/// The badge of a saved example: its status, in the color responses with it
/// have.
pub fn status_badge(status: Option<u16>, cx: &App) -> Div {
    match status {
        Some(status) => badge(
            crate::response_panel::status_color(status, cx),
            status.to_string(),
            cx,
        ),
        None => badge(theme::colors(cx).text_secondary, "—", cx),
    }
}
