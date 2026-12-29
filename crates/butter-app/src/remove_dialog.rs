//! Asks before Butter forgets a collection. Only its place in the list goes:
//! the dialog says that the files stay, and where they are.

use std::path::Path;

use gpui::{App, ParentElement as _, SharedString, Styled as _, Window, div, px};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, v_flex};

use crate::paths::display_path;
use crate::theme;
use crate::ui;

/// Asks whether to remove the collection at `path`, and calls `remove` on a
/// yes, once the question has closed.
pub fn open_dialog(
    path: &Path,
    name: &str,
    window: &mut Window,
    cx: &mut App,
    remove: impl Fn(&mut Window, &mut App) + 'static,
) {
    let title: SharedString = format!("Remove “{name}” from Butter?").into();
    let folder: SharedString = display_path(path).into();
    let (before, after) = if path.exists() {
        (
            "Nothing is deleted. The collection's files stay in this folder:",
            Some("Open the folder again to bring the collection back, with its history."),
        )
    } else {
        ("The collection's folder is no longer here:", None)
    };
    let remove = std::rc::Rc::new(remove);
    ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
        let remove = remove.clone();
        let colors = theme::colors(cx);
        alert
            .title(title.clone())
            .width(ui::dialog::FORM)
            .child(
                v_flex()
                    .gap_3()
                    .child(before)
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(cx.theme().radius)
                            .bg(colors.field)
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .child(folder.clone()),
                    )
                    .children(
                        after.map(|after| div().text_color(colors.text_secondary).child(after)),
                    ),
            )
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Remove from Butter", focus).danger(),
                cx,
            ))
            .on_ok(move |_, window, cx| {
                // It may ask about unsaved edits, in a dialog of its own.
                let remove = remove.clone();
                window.defer(cx, move |window, cx| remove(window, cx));
                true
            })
    });
}
