//! Asking before a collection's Python scripts run for the first time.
//!
//! Python scripts aren't sandboxed, so a collection someone else wrote
//! could do anything with them. Butter asks once per collection and keeps
//! the answer on this machine; the collection's Python settings change it.

use gpui::{App, Entity, Window};
use gpui_component::WindowExt as _;

use crate::session::Session;
use crate::ui;

/// Asks whether the collection's Python scripts may run, keeps the answer,
/// then carries on with `then`, which sends either way: refused scripts are
/// listed as not run.
pub fn ask(
    session: &Entity<Session>,
    window: &mut Window,
    cx: &mut App,
    then: impl Fn(&mut Window, &mut App) + 'static,
) {
    let name = session.read(cx).collection().name.clone();
    let session = session.downgrade();
    let then = std::rc::Rc::new(then);
    ui::open_alert_dialog(window, cx, move |alert, _, _| {
        let answer = |allow: bool| {
            let session = session.clone();
            let then = std::rc::Rc::clone(&then);
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                let kept = session.update(cx, |s, cx| s.set_python_answer(Some(allow), cx));
                if let Ok(Err(message)) = kept {
                    window.push_notification(
                        gpui_component::notification::Notification::warning(message),
                        cx,
                    );
                }
                then(window, cx);
                true
            }
        };
        alert
            .title(format!("Run the Python scripts of “{name}”?"))
            .description(
                "Python scripts aren't sandboxed: they can do anything you can on this computer.",
            )
            .show_cancel(true)
            .ok_text("Run Python scripts")
            .cancel_text("Don't run them")
            .on_ok(answer(true))
            .on_cancel(answer(false))
    });
}
