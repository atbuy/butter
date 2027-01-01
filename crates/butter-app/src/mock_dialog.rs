//! The form for an answer the mock server lacks: a name, a status and a
//! body.

use std::rc::Rc;

use butter_core::http::status_reason;
use butter_core::model::{ContentKind, Method};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::{WindowExt as _, h_flex, v_flex};

use crate::example_dialogs::{field, focus_name};
use crate::examples;
use crate::sidebar::method_label;
use crate::status_field::{StatusField, StatusFieldEvent};
use crate::theme;
use crate::ui::{self, Inactive as _};

/// What the form starts with.
pub struct Form {
    pub title: &'static str,
    pub method: Method,
    pub path: String,
    pub name: String,
    /// Names that can't be used again.
    pub taken: Vec<String>,
    /// The status and the body.
    pub answer: Option<(u16, String)>,
}

/// The form filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAnswer {
    pub name: String,
    pub status: (u16, String),
    pub content: ContentKind,
    pub body: String,
}

struct Done(NewAnswer);

struct AnswerForm {
    method: Method,
    path: SharedString,
    taken: Vec<String>,
    name: Entity<InputState>,
    status: Entity<StatusField>,
    body: Entity<TextareaState>,
    /// Whether to say what is wrong: once adding was tried.
    tried: bool,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Done> for AnswerForm {}

/// What a body is. What starts as JSON but isn't is a mistake.
fn kind(body: &str) -> Result<ContentKind, String> {
    let text = body.trim();
    if text.is_empty() {
        return Ok(ContentKind::Text);
    }
    match serde_json::from_str::<serde::de::IgnoredAny>(text) {
        Ok(_) => Ok(ContentKind::Json),
        Err(err) if text.starts_with(['{', '[']) => {
            Err(format!("Not valid JSON at line {}", err.line()))
        }
        Err(_) => {
            let start: String = text.chars().take(9).collect::<String>().to_lowercase();
            Ok(
                if start.starts_with("<!doctype") || start.starts_with("<html") {
                    ContentKind::Html
                } else if start.starts_with('<') {
                    ContentKind::Xml
                } else {
                    ContentKind::Text
                },
            )
        }
    }
}

impl AnswerForm {
    fn new(form: Form, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (status, body) = form.answer.unwrap_or_else(|| (200, "{}".to_owned()));
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(form.name)
        });
        let status = (Some(status), status_reason(status).to_owned());
        let status = cx.new(|cx| StatusField::new(status, window, cx));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(8, 16)
                .default_value(body)
        });
        let subscriptions = [
            cx.observe(&name, |_, _, cx| cx.notify()),
            cx.subscribe(&status, |_, _, StatusFieldEvent::Changed, cx| cx.notify()),
            cx.subscribe(&body, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            method: form.method,
            path: form.path.into(),
            taken: form.taken,
            name,
            status,
            body,
            tried: false,
            _subscriptions: subscriptions,
        }
    }

    fn is_taken(&self, cx: &App) -> bool {
        let name = self.name.read(cx).value();
        self.taken.iter().any(|t| examples::same_name(t, &name))
    }

    /// Whether there is enough to try.
    fn is_ready(&self, cx: &App) -> bool {
        let status = self.status.read(cx).status();
        !self.name.read(cx).value().trim().is_empty()
            && status.is_some_and(|(code, _)| code.is_some())
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        self.tried = true;
        cx.notify();
        let Some((Some(code), reason)) = self.status.read(cx).status().cloned() else {
            return;
        };
        let body = self.body.read(cx).value().to_string();
        let Ok(content) = kind(&body) else {
            return;
        };
        if !self.is_ready(cx) || self.is_taken(cx) {
            return;
        }
        cx.emit(Done(NewAnswer {
            name: self.name.read(cx).value().trim().to_owned(),
            status: (code, reason),
            content,
            body: if body.trim().is_empty() {
                String::new()
            } else {
                body
            },
        }));
    }
}

impl Render for AnswerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let taken = self
            .is_taken(cx)
            .then(|| ui::field_error("Another example has this name", cx));
        let problem = kind(&self.body.read(cx).value())
            .err()
            .filter(|_| self.tried)
            .map(|why| ui::field_error(why, cx));
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_2()
                    .child(ui::method_badge(
                        Some(self.method),
                        method_label(self.method),
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .text_color(theme::colors(cx).text_secondary)
                            .child(self.path.clone()),
                    ),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        field("Name", ui::input(&self.name).error(taken.is_some()), cx)
                            .children(taken)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(field("Status", self.status.clone(), cx).w(px(190.0))),
            )
            .child(
                field("Body", ui::textarea(&self.body).mono(), cx)
                    .when_some(problem, gpui::ParentElement::child),
            )
    }
}

/// Asks for the answer, and calls `added` with it once the dialog has
/// closed.
pub fn ask(
    form: Form,
    window: &mut Window,
    cx: &mut App,
    added: impl Fn(NewAnswer, &mut Window, &mut App) + 'static,
) {
    let title = form.title;
    let form = cx.new(|cx| AnswerForm::new(form, window, cx));
    let name = form.read(cx).name.clone();
    let added = Rc::new(added);
    window
        .subscribe(&form, cx, move |_, Done(answer), window, cx| {
            window.close_dialog(cx);
            added(answer.clone(), window, cx);
        })
        .detach();
    let focus = cx.focus_handle().tab_stop(true);
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let ready = form.read(cx).is_ready(cx);
        let enter = form.clone();
        dialog
            .title(title)
            .w(ui::dialog::WIDE)
            .child(form.clone())
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Add", &focus).inactive(!ready),
                cx,
            ))
            .on_ok(move |_, _, cx| {
                enter.update(cx, AnswerForm::add);
                false
            })
    });
    focus_name(&name, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_says_what_it_is() {
        for (body, wanted) in [
            (" ", ContentKind::Text),
            ("{\"a\": 1}", ContentKind::Json),
            ("12", ContentKind::Json),
            ("fine", ContentKind::Text),
            ("<order/>", ContentKind::Xml),
            ("<!DOCTYPE html><p>", ContentKind::Html),
            ("é, not much", ContentKind::Text),
        ] {
            assert_eq!(kind(body), Ok(wanted), "{body}");
        }
        assert_eq!(
            kind("{\n\"a\": }"),
            Err("Not valid JSON at line 2".to_owned())
        );
    }
}
