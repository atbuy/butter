//! The field for a saved example's status: typed, with the usual ones
//! suggested, or picked from a menu beside it. Any number a server could
//! answer with is accepted, with any words after it.

use butter_core::http::status_reason;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::h_flex;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::v_flex;

use crate::response_panel::{status_color, status_text};
use crate::ui;
use crate::var_input::{Suggestion, VarInput};

/// The statuses in the menu.
const USUAL: [u16; 22] = [
    200, 201, 202, 204, 301, 302, 304, 400, 401, 403, 404, 405, 409, 410, 415, 422, 429, 500, 501,
    502, 503, 504,
];

/// A status and the words after it.
pub type Status = (Option<u16>, String);

/// Reads `201 Created` or `201`; empty text is no status. `None` when it
/// isn't one.
fn parse(text: &str) -> Option<Status> {
    let text = text.trim();
    if text.is_empty() {
        return Some((None, String::new()));
    }
    let (code, reason) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let code: u16 = code.parse().ok().filter(|c| (100..=999).contains(c))?;
    let reason = match reason.trim() {
        "" => status_reason(code),
        reason => reason,
    };
    Some((Some(code), reason.to_owned()))
}

fn text_of((status, reason): &Status) -> String {
    status.map_or_else(String::new, |status| status_text(status, reason))
}

/// The usual statuses that match what is typed, by number or by words.
fn matching(text: &str) -> Vec<Suggestion> {
    let typed = text.trim().to_lowercase();
    let number = typed.split_whitespace().next().unwrap_or_default();
    let by_number = number.chars().all(|c| c.is_ascii_digit());
    (100..600)
        .filter(|code| !status_reason(*code).is_empty())
        .map(|code| status_text(code, status_reason(code)))
        .filter(|full| {
            let full = full.to_lowercase();
            full != typed
                && if by_number {
                    full.starts_with(number)
                } else {
                    full.contains(&typed)
                }
        })
        .take(8)
        .map(|full| Suggestion::plain(&full))
        .collect()
}

pub enum StatusFieldEvent {
    Changed,
}

pub struct StatusField {
    input: Entity<InputState>,
    field: Entity<VarInput>,
    status: Status,
    /// Whether the text is a status.
    valid: bool,
    _subscription: Subscription,
}

impl EventEmitter<StatusFieldEvent> for StatusField {}

impl StatusField {
    pub fn new(status: Status, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Status")
                .default_value(text_of(&status))
        });
        let field = cx.new(|cx| {
            VarInput::new(input.clone(), None, window, cx)
                .suggest(std::rc::Rc::new(|text, _| matching(text)))
        });
        let subscription = cx.subscribe(&input, |this: &mut Self, input, event, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value();
                this.typed(&text, cx);
            }
            InputEvent::Blur => cx.notify(),
            _ => {}
        });
        Self {
            input,
            field,
            status,
            valid: true,
            _subscription: subscription,
        }
    }

    /// The status, or `None` while the text isn't one.
    pub fn status(&self) -> Option<&Status> {
        self.valid.then_some(&self.status)
    }

    /// Shows `status`, without reporting it as an edit.
    pub fn set_status(&mut self, status: &Status, window: &mut Window, cx: &mut Context<Self>) {
        if self.valid && self.status == *status {
            return;
        }
        self.status.clone_from(status);
        self.valid = true;
        let text = text_of(status);
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    fn typed(&mut self, text: &str, cx: &mut Context<Self>) {
        let read = parse(text);
        // The field also reports changes that leave it as it was.
        if self.valid && text.trim() == text_of(&self.status) {
            return;
        }
        self.valid = read.is_some();
        if let Some(status) = read {
            self.status = status;
        }
        cx.emit(StatusFieldEvent::Changed);
        cx.notify();
    }

    fn pick(&mut self, code: u16, window: &mut Window, cx: &mut Context<Self>) {
        let status = (Some(code), status_reason(code).to_owned());
        self.set_status(&status, window, cx);
        cx.emit(StatusFieldEvent::Changed);
    }

    #[cfg(test)]
    pub fn input(&self) -> Entity<InputState> {
        self.input.clone()
    }
}

impl Render for StatusField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `40` may be on its way to `404`: wrong only once it is left, or
        // when nothing starts like it.
        let input = self.input.read(cx);
        let typing =
            input.focus_handle(cx).is_focused(window) && !matching(&input.value()).is_empty();
        let wrong = !self.valid && !typing;
        let this = cx.entity().downgrade();
        let chosen = self.status.0.filter(|_| self.valid);
        v_flex()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(self.field.clone()))
                    .child(
                        ui::button("status-menu")
                            .debug_selector(|| "status-menu".to_owned())
                            .ghost()
                            .dropdown_caret(true)
                            .accessibility_label("Choose a status")
                            .dropdown_menu(move |menu, _, _| {
                                let menu = menu
                                    .accessibility_label("Status")
                                    .scrollable(true)
                                    .max_h(px(320.0));
                                USUAL.into_iter().fold(menu, |menu, code| {
                                    let this = this.clone();
                                    let text = status_text(code, status_reason(code));
                                    let label = text.clone();
                                    menu.item(
                                        PopupMenuItem::element(move |_, cx| {
                                            div()
                                                .text_color(status_color(code, cx))
                                                .child(label.clone())
                                        })
                                        .accessibility_label(text)
                                        .checked(chosen == Some(code))
                                        .on_click(
                                            move |_, window, cx| {
                                                this.update(cx, |this, cx| {
                                                    this.pick(code, window, cx);
                                                })
                                                .ok();
                                            },
                                        ),
                                    )
                                })
                            }),
                    ),
            )
            .when(wrong, |d| {
                d.child(ui::field_error(
                    "Use a status such as 404 or 404 Not Found.",
                    cx,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_a_number_and_words() {
        let status = |code, reason: &str| Some((Some(code), reason.to_owned()));
        assert_eq!(parse("404"), status(404, "Not Found"));
        assert_eq!(parse(" 404  No such order "), status(404, "No such order"));
        assert_eq!(parse("299"), status(299, ""));
        assert_eq!(parse(""), Some((None, String::new())));
        for wrong in ["Created", "20", "2010", "20x OK"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn statuses_are_found_by_number_and_by_words() {
        let labels = |text: &str| -> Vec<String> {
            let found = matching(text).into_iter();
            found.map(|s| s.label.to_string()).collect()
        };
        assert_eq!(labels("404 Created"), ["404 Not Found"]);
        assert_eq!(labels("gone"), ["410 Gone"]);
        assert_eq!(labels("404 Not Found"), Vec::<String>::new());
        assert!(labels("50").contains(&"503 Service Unavailable".to_owned()));
    }
}
