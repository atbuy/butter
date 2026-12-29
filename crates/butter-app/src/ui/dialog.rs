//! Dialogs in Butter's frame: a raised surface with rounded corners and a
//! deep shadow, the title over a padded body, and the buttons on a strip of
//! their own at the bottom, the main action last. They open with Butter's
//! entrance, a short fade while the dialog settles a few pixels into place.
//! A click outside one closes it as Escape does.

#![allow(clippy::disallowed_methods)]

use std::rc::Rc;

use gpui::{
    App, BoxShadow, Div, FocusHandle, InteractiveElement as _, ParentElement as _, Pixels,
    SharedString, Styled, Window, hsla, point, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::dialog::{AlertDialog, Cancel, Confirm, Dialog, DialogEntrance, DialogId};
use gpui_component::{ActiveTheme as _, WindowExt as _, h_flex};

/// The width of a question with buttons to answer it.
pub const CONFIRM: Pixels = px(400.0);
/// The width of a short form.
pub const FORM: Pixels = px(480.0);
/// The width of a form with more to it.
pub const WIDE: Pixels = px(560.0);

/// Space around the title and body.
const PAD: Pixels = px(20.0);
/// The surface's corner radius, rounder than the controls inside it.
const RADIUS: Pixels = px(12.0);
/// The corner radius of content that fills the surface to its border.
pub const INNER_RADIUS: Pixels = px(11.0);

/// Opens a dialog that `build` fills in. Enter leaves it open unless `build`
/// says what it does with `on_ok`: closing without a word would look as if
/// the dialog's action had run.
pub fn open_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
) -> DialogId {
    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = frame(dialog, cx)
            .entrance(DialogEntrance::FadeSlide)
            .close_button(false)
            .on_ok(|_, _, _| false)
            .w(FORM);
        build(dialog, window, cx)
    })
}

/// Opens an alert: a question with buttons to answer it, from
/// [`buttons`]. `build` is given the focus handle for its [`ok`] button,
/// which has the focus at first.
pub fn open_alert_dialog(
    window: &mut Window,
    cx: &mut App,
    build: impl Fn(AlertDialog, &FocusHandle, &mut App) -> AlertDialog + 'static,
) -> DialogId {
    let focus = cx.focus_handle();
    let action = focus.clone();
    let id = window.open_alert_dialog(cx, move |alert, _, cx| {
        let alert = frame(alert, cx)
            .entrance(DialogEntrance::FadeSlide)
            .overlay_closable(true)
            .width(CONFIRM);
        build(alert, &action, cx)
    });
    window.focus(&focus, cx);
    id
}

/// The surface: raised, rounded and lifted off the window by its shadow.
/// The title and body keep [`PAD`] from the edges and the button strip sits
/// flush with the bottom.
fn frame<D: Styled>(dialog: D, cx: &App) -> D {
    let theme = cx.theme();
    let dark = theme.mode.is_dark();
    dialog
        .bg(theme.popover)
        .border_color(theme.border)
        .rounded(RADIUS)
        .shadow(vec![
            BoxShadow {
                color: hsla(0., 0., 0., if dark { 0.5 } else { 0.18 }),
                offset: point(px(0.), px(24.)),
                blur_radius: px(48.),
                spread_radius: px(-12.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., if dark { 0.3 } else { 0.06 }),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
                inset: false,
            },
        ])
        .px(PAD)
        .pt(PAD)
        .pb_0()
        .gap(PAD)
}

/// The strip of buttons along the bottom of a dialog, right-aligned: add
/// them in order, the main action last.
pub fn footer(cx: &App) -> Div {
    let theme = cx.theme();
    let fill = if theme.mode.is_dark() {
        theme.background
    } else {
        crate::theme::colors(cx).field
    };
    h_flex()
        // The dialog keeps its padding around the footer too: reach past it
        // to the surface's edges.
        .mx(-PAD)
        .px(PAD)
        .py(px(12.0))
        .justify_end()
        .gap_2()
        .bg(fill)
        .border_t_1()
        .border_color(theme.border)
        .rounded_b(INNER_RADIUS)
}

/// The button that runs a dialog's action, as Enter does unless another
/// button has the focus. It names the action, such as "Delete request"; make
/// it `.danger()` when the action can't be undone.
pub fn ok(label: impl Into<SharedString>, focus: &FocusHandle) -> super::Button {
    super::button("dialog-ok")
        .debug_selector(|| "dialog-ok".to_owned())
        .primary()
        .label(label)
        .track_focus(focus)
        .dialog_action()
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
        })
}

/// The button that closes a dialog without doing anything, as Escape does.
pub fn cancel(label: impl Into<SharedString>) -> super::Button {
    super::button("dialog-cancel")
        .debug_selector(|| "dialog-cancel".to_owned())
        .label(label)
        .on_click(|_, window, cx| window.dispatch_action(Box::new(Cancel), cx))
}

/// The footer of a question: Cancel, then `ok`.
pub fn buttons(ok: super::Button, cx: &App) -> Div {
    footer(cx).child(cancel("Cancel")).child(ok)
}

/// A button that closes the dialog it is in, for a dialog that only shows
/// something.
pub fn close(focus: &FocusHandle, cx: &App) -> Div {
    footer(cx).child(ok("Close", focus))
}

/// What to do with unsaved edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edits {
    Save,
    Discard,
    /// Leave them as they are, and don't go on.
    Keep,
}

/// Asks whether to save edits before going on, and calls `answer` once the
/// question has closed. Enter saves, unless another button has the focus:
/// then it presses that one.
pub fn ask_to_save(
    title: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
    answer: impl Fn(Edits, &mut Window, &mut App) + 'static,
) {
    let title = title.into();
    let answer = Rc::new(move |edits, window: &mut Window, cx: &mut App| {
        window.close_dialog(cx);
        answer(edits, window, cx);
    });
    let focus = cx.focus_handle();
    let save = focus.clone();
    open_dialog(window, cx, move |dialog, _, cx| {
        let button = |id: &'static str, label: &'static str, edits| {
            let answer = answer.clone();
            super::button(id)
                .debug_selector(move || id.to_owned())
                .label(label)
                .on_click(move |_, window, cx| answer(edits, window, cx))
        };
        let footer = footer(cx)
            .child(button("cancel", "Cancel", Edits::Keep))
            .child(button("discard", "Don't save", Edits::Discard).danger())
            .child(
                button("save", "Save", Edits::Save)
                    .primary()
                    .track_focus(&save)
                    .dialog_action(),
            );
        let answer = answer.clone();
        dialog
            .title(title.clone())
            .w(CONFIRM)
            .child("Your edits will be lost if you don't save them.")
            .footer(footer)
            .on_ok(move |_, window, cx| {
                answer(Edits::Save, window, cx);
                // The answer has closed it.
                false
            })
    });
    window.focus(&focus, cx);
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
        Modifiers, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
    };
    use gpui_component::Root;
    use gpui_component::button::ButtonVariants as _;

    /// A view that keeps focus until a dialog takes it.
    struct Page {
        focus: FocusHandle,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().track_focus(&self.focus)
        }
    }

    impl Focusable for Page {
        fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
            self.focus.clone()
        }
    }

    /// A focused page with a question open over it, and how often it was
    /// answered yes.
    fn ask(cx: &mut TestAppContext) -> (FocusHandle, Rc<Cell<u32>>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.bind_keys(crate::keymap::fixed_bindings());
        });
        let mut focus = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let page = cx.new(|cx| Page {
                focus: cx.focus_handle(),
            });
            focus = Some(page.read(cx).focus.clone());
            Root::new(page, window, cx)
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        let focus = focus.unwrap();
        let yes = Rc::new(Cell::new(0));
        let said = yes.clone();
        cx.update(|window, cx| {
            window.focus(&focus, cx);
            super::open_alert_dialog(window, cx, move |alert, focus, cx| {
                let said = said.clone();
                alert
                    .title("Delete “Create order”?")
                    .footer(super::buttons(
                        super::ok("Delete request", focus).danger(),
                        cx,
                    ))
                    .on_ok(move |_, _, _| {
                        said.set(said.get() + 1);
                        true
                    })
            });
        });
        cx.run_until_parked();
        (focus, yes, cx)
    }

    fn open(cx: &mut VisualTestContext) -> bool {
        cx.update(gpui_component::WindowExt::has_active_dialog)
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let at = cx
            .debug_bounds(selector)
            .map_or_else(|| panic!("nothing drawn for {selector}"), |b| b.center());
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_action_button_answers_and_closes(cx: &mut TestAppContext) {
        let (_, yes, cx) = ask(cx);
        click("dialog-ok", cx);
        assert_eq!(yes.get(), 1);
        assert!(!open(cx));
    }

    #[gpui::test]
    fn cancel_closes_without_answering(cx: &mut TestAppContext) {
        let (_, yes, cx) = ask(cx);
        click("dialog-cancel", cx);
        assert_eq!(yes.get(), 0);
        assert!(!open(cx));
    }

    #[gpui::test]
    fn a_click_outside_closes_without_answering(cx: &mut TestAppContext) {
        let (focus, yes, cx) = ask(cx);
        // On the question itself it does nothing.
        let surface = cx.debug_bounds("dialog-0").unwrap();
        let inside = surface.origin + gpui::point(px(8.), px(8.));
        cx.simulate_click(inside, Modifiers::none());
        cx.run_until_parked();
        assert!(open(cx));
        // The very top of the window is outside too.
        cx.simulate_click(gpui::point(px(450.), px(5.)), Modifiers::none());
        cx.run_until_parked();
        assert!(!open(cx));
        assert_eq!(yes.get(), 0);
        assert!(cx.update(|window, _| focus.is_focused(window)));
    }

    #[gpui::test]
    fn enter_answers_and_escape_closes(cx: &mut TestAppContext) {
        let (_, yes, cx) = ask(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(yes.get(), 1);
        assert!(!open(cx));

        let (_, yes, cx) = ask(&mut cx.cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(yes.get(), 0);
        assert!(!open(cx));
    }

    /// Presses and lets go of Enter, as a button with the focus needs.
    fn press_enter(cx: &mut VisualTestContext) {
        let keystroke = gpui::Keystroke::parse("enter").unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn enter_presses_the_button_with_the_focus(cx: &mut TestAppContext) {
        // The action has it at first; Cancel is next to it.
        for (keys, answered) in [("", 1), ("tab", 0), ("shift-tab", 0), ("tab tab", 1)] {
            let (_, yes, cx) = ask(cx);
            cx.simulate_keystrokes(keys);
            press_enter(cx);
            assert_eq!(yes.get(), answered, "after {keys:?}");
            assert!(!open(cx), "after {keys:?}");
        }
    }

    #[gpui::test]
    fn focus_goes_back_where_it_was(cx: &mut TestAppContext) {
        let (focus, _, cx) = ask(cx);
        assert!(!cx.update(|window, _| focus.is_focused(window)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|window, _| focus.is_focused(window)));
    }
}
