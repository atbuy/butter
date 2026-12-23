//! Butter's motion: short, eased, and only in answer to something the user
//! did. Opacity and a few pixels of travel, nothing that bounces or loops.
//!
//! gpui's animations settle on their final frame at once when reduced motion
//! is on (see [`crate::settings::Motion`]), so callers don't check for it.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Deferred, ElementId, IntoElement, ParentElement as _,
    Styled as _, deferred, div, ease_in_out, px, relative,
};
use gpui_component::ActiveTheme as _;

/// Small things appearing or turning: menus and carets.
pub const FAST: Duration = Duration::from_millis(120);

/// Dialogs fading in, and out.
pub const DIALOG: Duration = Duration::from_millis(160);

/// How long a send runs before the sending bar shows, so a quick one
/// doesn't flash it.
pub const SENDING_DELAY: Duration = Duration::from_millis(150);

/// One sweep of the sending bar.
pub const SENDING_SWEEP: Duration = Duration::from_millis(1100);

/// Decelerates into place: quick to start, gentle to land.
pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// `element` fading in while it rises `travel` pixels into place. Give each
/// appearance its own `id`; an id that was already used shows no motion.
pub fn rise_in(
    id: impl Into<ElementId>,
    travel: f32,
    element: impl IntoElement,
) -> impl IntoElement {
    div().relative().child(element).with_animation(
        id,
        Animation::new(FAST).with_easing(ease_out),
        move |d, t| d.top(px(travel * (1.0 - t))).opacity(t),
    )
}

/// How much of the width the sending line covers.
const SWEEP_WIDTH: f32 = 0.3;

/// A thin line sweeping along the bottom edge of a `relative` parent while a
/// send runs, over any border below it; still, and fainter, when motion is
/// reduced. Give each send its own `id`.
pub fn sending_bar(id: impl Into<ElementId>, cx: &App) -> Deferred {
    let accent = cx.theme().primary;
    let line = if cx.reduce_motion() {
        div().size_full().bg(accent.opacity(0.6)).into_any_element()
    } else {
        div()
            .absolute()
            .top_0()
            .h_full()
            .w(relative(SWEEP_WIDTH))
            .rounded_full()
            .bg(accent)
            .with_animation(
                id,
                Animation::new(SENDING_SWEEP)
                    .repeat()
                    .with_easing(ease_in_out),
                |line, t| line.left(relative(-SWEEP_WIDTH + (1.0 + SWEEP_WIDTH) * t)),
            )
            .into_any_element()
    };
    // Deferred, to paint over what follows the parent rather than under it.
    deferred(
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(-1.0))
            .h(px(2.0))
            .overflow_hidden()
            .child(line),
    )
}
