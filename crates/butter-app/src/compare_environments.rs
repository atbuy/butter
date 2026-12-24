//! The question asked before comparing one request in two environments:
//! which two. It starts with the one chosen and the next.

use std::rc::Rc;

use butter_core::collection::Collection;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Window, div, px,
};
use gpui_component::menu::PopupMenuItem;
use gpui_component::{Side, StyledExt as _, WindowExt as _, h_flex, v_flex};

use crate::env_color;
use crate::theme;
use crate::ui;

type Name = Option<String>;

/// The answer: these two.
struct Chosen([Name; 2]);

struct Question {
    /// Every environment with its colour, and none.
    environments: Vec<(Name, Option<Hsla>)>,
    chosen: [Name; 2],
    /// Whether the same one was chosen twice, once tried.
    wrong: bool,
}

impl EventEmitter<Chosen> for Question {}

impl Question {
    fn new(collection: &Collection, current: Option<&str>) -> Self {
        let environments: Vec<(Name, Option<Hsla>)> = collection
            .environments
            .iter()
            .map(|e| (Some(e.name.clone()), env_color::of(e)))
            .chain([(None, None)])
            .collect();
        let first = match current {
            Some(name) => Some(name.to_owned()),
            None => environments[0].0.clone(),
        };
        let second = environments
            .iter()
            .map(|(name, _)| name.clone())
            .find(|name| *name != first)
            .unwrap_or_default();
        Self {
            environments,
            chosen: [first, second],
            wrong: false,
        }
    }

    fn choose(&mut self, ix: usize, name: Name, cx: &mut Context<Self>) {
        self.chosen[ix] = name;
        self.wrong = false;
        cx.notify();
    }

    fn answer(&mut self, cx: &mut Context<Self>) {
        if self.chosen[0] == self.chosen[1] {
            self.wrong = true;
            cx.notify();
        } else {
            cx.emit(Chosen(self.chosen.clone()));
        }
    }

    fn render_choice(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = |name: &Name| name.clone().unwrap_or_else(|| "No environment".to_owned());
        let title = ["First", "Second"][ix];
        let chosen = self.chosen[ix].clone();
        let color = self
            .environments
            .iter()
            .find(|(name, _)| *name == chosen)
            .and_then(|(_, color)| *color);
        let this = cx.entity().downgrade();
        let choices: Vec<_> = self
            .environments
            .iter()
            .map(|(name, color)| (name.clone(), env_color::marker(*color, cx)))
            .collect();
        let shown = label(&chosen);
        let button = ui::button(("compared-environment", ix))
            .debug_selector(move || format!("compared-environment-{ix}"))
            .outline()
            .w_full()
            .accessibility_label(format!("{title}: {shown}"))
            .icon(env_color::marker(color, cx))
            .label(shown)
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(
                    menu.accessibility_label(title).check_side(Side::Right),
                    |menu, (name, marker)| {
                        let (this, name, marker) = (this.clone(), name.clone(), marker.clone());
                        let item = PopupMenuItem::new(label(&name)).checked(name == chosen);
                        menu.item(item.icon(marker).on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.choose(ix, name.clone(), cx))
                                .ok();
                        }))
                    },
                )
            });
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1p5()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_medium()
                    .text_color(theme::colors(cx).text_secondary)
                    .child(title),
            )
            .child(button)
    }
}

impl Render for Question {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self
            .wrong
            .then(|| ui::field_error("Choose two different environments.", cx));
        v_flex()
            .gap_1p5()
            .child(
                h_flex()
                    .gap_3()
                    .child(self.render_choice(0, cx))
                    .child(self.render_choice(1, cx)),
            )
            .children(error)
    }
}

/// Asks in which two of `collection`'s environments to send the request
/// called `name`, `current` being the one chosen, and calls `chosen` with
/// the answer once the question has closed.
pub fn ask(
    name: &str,
    collection: &Collection,
    current: Option<&str>,
    window: &mut Window,
    cx: &mut App,
    chosen: impl Fn([Name; 2], &mut Window, &mut App) + 'static,
) {
    let question: Entity<Question> = cx.new(|_| Question::new(collection, current));
    let chosen = Rc::new(chosen);
    window
        .subscribe(&question, cx, move |_, Chosen(names), window, cx| {
            window.close_dialog(cx);
            chosen(names.clone(), window, cx);
        })
        .detach();
    // Enter sends to the two suggested, as it does in other questions.
    let send = cx.focus_handle().tab_stop(true);
    let focus = send.clone();
    let title = format!("Compare “{name}” in two environments");
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let answer = question.clone();
        dialog
            .title(title.clone())
            .child(question.clone())
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Send both").track_focus(&send),
                cx,
            ))
            // The answer closes it, so a wrong one leaves it open.
            .on_ok(move |_, _, cx| {
                answer.update(cx, Question::answer);
                false
            })
    });
    window.focus(&focus, cx);
}
