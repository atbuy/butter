//! The question asked before sending one request several times at once: how
//! many times. There is no upper limit; the last answer is the next default.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{StyledExt as _, WindowExt as _, v_flex};

use crate::theme;
use crate::ui;

/// The answer: this many times.
struct Chosen(usize);

struct Question {
    times: Entity<InputState>,
    /// Whether what is typed isn't a number of times, once tried.
    wrong: bool,
    _subscription: Subscription,
}

impl EventEmitter<Chosen> for Question {}

impl Question {
    fn new(times: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let times = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(times.to_string())
                // Its name for screen readers.
                .placeholder("Times")
        });
        let subscription = cx.subscribe(&times, |this, _, event, cx| {
            // Enter reports a change too: only a good answer clears the
            // message.
            if matches!(event, InputEvent::Change)
                && this.wrong
                && parse(&this.times.read(cx).value()).is_some()
            {
                this.wrong = false;
                cx.notify();
            }
        });
        Self {
            times,
            wrong: false,
            _subscription: subscription,
        }
    }

    fn answer(&mut self, cx: &mut Context<Self>) {
        if let Some(times) = parse(&self.times.read(cx).value()) {
            cx.emit(Chosen(times));
        } else {
            self.wrong = true;
            cx.notify();
        }
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_1p5()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_medium()
                    .text_color(theme::colors(cx).text_secondary)
                    .child("Times"),
            )
            .child(
                div().w(px(140.0)).child(
                    ui::input(&self.times)
                        .number(1..=u64::MAX)
                        .error(self.wrong),
                ),
            )
            .when(self.wrong, |d| {
                d.child(ui::field_error("Type a whole number, 1 or more.", cx))
            })
    }
}

/// The number of times typed, from 1.
fn parse(text: &str) -> Option<usize> {
    text.trim().parse().ok().filter(|times| *times > 0)
}

/// Asks how many times to send the request called `name`, offering `times`,
/// and calls `chosen` with the answer once the question has closed.
pub fn ask(
    name: &str,
    times: usize,
    window: &mut Window,
    cx: &mut App,
    chosen: impl Fn(usize, &mut Window, &mut App) + 'static,
) {
    let question = cx.new(|cx| Question::new(times, window, cx));
    let chosen = Rc::new(chosen);
    window
        .subscribe(&question, cx, move |_, Chosen(times), window, cx| {
            window.close_dialog(cx);
            chosen(*times, window, cx);
        })
        .detach();
    let field = question.read(cx).times.clone();
    let send = cx.focus_handle();
    let title = format!("Send “{name}” several times");
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let answer = question.clone();
        dialog
            .title(title.clone())
            .child(question.clone())
            .footer(ui::dialog::buttons(ui::dialog::ok("Send", &send), cx))
            // The answer closes it, so a wrong one leaves it open.
            .on_ok(move |_, _, cx| {
                answer.update(cx, Question::answer);
                false
            })
    });
    field.update(cx, |field, cx| {
        field.focus(window, cx);
        field.select_all(window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn any_whole_number_from_one_is_an_answer() {
        assert_eq!(parse("1"), Some(1));
        assert_eq!(parse(" 25 "), Some(25));
        assert_eq!(parse("1000000"), Some(1_000_000));
        for wrong in ["", "0", "-3", "2.5", "ten"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }
}
