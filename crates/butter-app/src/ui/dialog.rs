//! Dialogs, opened with Butter's entrance: a short fade while the dialog
//! settles a few pixels into place, rather than the library's slide down
//! from the top of the window.

#![allow(clippy::disallowed_methods)]

use gpui::{App, Window};
use gpui_component::WindowExt as _;
use gpui_component::dialog::{AlertDialog, Dialog, DialogEntrance, DialogId};

/// Opens a dialog that `build` fills in.
pub fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) -> DialogId {
    window.open_dialog(cx, move |dialog, window, cx| {
        build(dialog.entrance(DialogEntrance::FadeSlide), window, cx)
    })
}

/// Opens an alert: a question with buttons to answer it.
pub fn open_alert_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(AlertDialog, &mut Window, &mut App) -> AlertDialog + 'static,
) -> DialogId {
    window.open_alert_dialog(cx, move |alert, window, cx| {
        build(alert.entrance(DialogEntrance::FadeSlide), window, cx)
    })
}
