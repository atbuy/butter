//! The Tests view's last part: how the request and its response compare
//! with the API specs of other environments. It never fails anything.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled as _, div, px,
};

use gpui_component::menu::PopupMenuItem;
use gpui_component::{Sizable as _, StyledExt as _, h_flex, v_flex};

use butter_core::specification::{Elsewhere, Standing, Unlike};

use super::{ResponsePanel, ResponsePanelEvent, State, section_title};
use crate::doc_view::CODE_SIZE;
use crate::engine::capitalized;
use crate::env_color;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// An environment besides the one the request was sent with.
#[derive(Debug, Clone, PartialEq)]
pub struct OtherEnvironment {
    pub name: String,
    pub color: Option<Hsla>,
    /// Whether there is a spec to compare with.
    pub standing: Standing,
    /// Whether the request is compared with it.
    pub chosen: bool,
}

impl OtherEnvironment {
    /// As its row in the menu.
    #[cfg(test)]
    pub fn line(&self) -> String {
        let chosen = if self.chosen { " chosen" } else { "" };
        format!("{} {}{chosen}", self.name, self.about())
    }

    /// Its spec's version, or that it has none.
    fn about(&self) -> SharedString {
        match &self.standing {
            Standing::Here(version) => version.clone().unwrap_or_default().into(),
            Standing::Missing => "No spec".into(),
            Standing::Unreadable(_) => "Can’t be read".into(),
        }
    }
}

/// The place of a difference as it is shown, and which side it is on.
fn place(one: &Unlike) -> (&str, Option<&'static str>) {
    let (rest, side) = if let Some(rest) = one.place.strip_prefix("req.") {
        (rest, "Sent")
    } else if let Some(rest) = one.place.strip_prefix("res.") {
        (rest, "Response")
    } else {
        // An operation, such as `GET /orders`.
        return (&one.place, None);
    };
    (rest.strip_prefix("body.").unwrap_or(rest), Some(side))
}

/// What is wrong, to stand on a line of its own: "Missing", not "is
/// missing".
fn sentence(message: &str) -> String {
    capitalized(message.strip_prefix("is ").unwrap_or(message))
}

fn breaking(one: &Elsewhere) -> usize {
    one.differences.iter().filter(|d| d.breaks).count()
}

fn code(text: &str) -> gpui::Div {
    div()
        .min_w_0()
        .font_family("JetBrains Mono")
        .text_size(px(CODE_SIZE))
        .child(text.to_owned())
}

impl ResponsePanel {
    /// The environments to offer comparing with, those compared with among
    /// them. None where that can't be chosen.
    pub fn set_other_environments(
        &mut self,
        others: Vec<OtherEnvironment>,
        cx: &mut Context<Self>,
    ) {
        if self.others != others {
            self.others = others;
            cx.notify();
        }
    }

    /// Shows how the response compares with other environments now, in place
    /// of how it did when it came.
    pub fn set_elsewhere(&mut self, elsewhere: Vec<Elsewhere>, cx: &mut Context<Self>) {
        if let State::Sent(shown) = &mut self.state {
            shown.elsewhere = elsewhere;
            cx.notify();
        }
    }

    pub fn elsewhere(&self) -> &[Elsewhere] {
        self.shown().map_or(&[], |shown| &shown.elsewhere)
    }

    /// How many differences with other environments wouldn't work there, and
    /// the environment when they are all of one.
    pub(super) fn count_elsewhere(&self) -> (usize, Option<&str>) {
        let mut differing = self.elsewhere().iter().filter(|one| !one.fits());
        let first = differing.next().map(|one| one.environment.as_str());
        let only = first.filter(|_| differing.next().is_none());
        (self.elsewhere().iter().map(breaking).sum(), only)
    }

    /// The colours of the environments, where none are offered.
    pub fn set_environment_colors(&mut self, colors: Vec<(String, Hsla)>) {
        self.environment_colors = colors;
    }

    pub(super) fn color_of(&self, environment: &str) -> Option<Hsla> {
        if let Some(other) = self.others.iter().find(|o| o.name == environment) {
            return other.color;
        }
        let mut colors = self.environment_colors.iter();
        colors
            .find(|(name, _)| name == environment)
            .map(|one| one.1)
    }

    /// As text, for copying the view.
    pub(super) fn elsewhere_rows(&self) -> Vec<String> {
        let mut rows = Vec::new();
        for one in self.elsewhere() {
            let whose = &one.environment;
            if one.fits() && one.notes.is_empty() {
                rows.push(format!("✓ {whose}: The request and response match"));
            }
            for difference in &one.differences {
                let mark = if difference.breaks { "≠" } else { "·" };
                let (name, side) = place(difference);
                let side = side.map_or_else(String::new, |side| format!(" ({side})"));
                rows.push(format!("{mark} {whose}: {name}{side}"));
                rows.push(format!("  {}", difference.message));
            }
            rows.extend(one.notes.iter().map(|note| format!("· {whose}: {note}")));
        }
        let without = self.without_spec();
        rows.extend(without.map(|other| format!("· {}: {}", other.name, other.about())));
        rows
    }

    /// Those chosen that there is no spec to compare with for.
    fn without_spec(&self) -> impl Iterator<Item = &OtherEnvironment> {
        self.others
            .iter()
            .filter(|other| other.chosen && !matches!(other.standing, Standing::Here(_)))
    }

    /// Whether the view has this part.
    pub(super) fn has_elsewhere(&self) -> bool {
        !self.others.is_empty() || !self.elsewhere().is_empty()
    }

    pub(super) fn render_elsewhere(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_elsewhere() {
            return None;
        }
        let compared = self.elsewhere().iter().map(|one| self.render_one(one, cx));
        let without = self.without_spec().map(|other| {
            let why = match &other.standing {
                Standing::Unreadable(why) => capitalized(why).into(),
                _ => other.about(),
            };
            heading(&other.name, other.color, Some(why), cx).into_any_element()
        });
        let rows: Vec<_> = compared.chain(without).collect();
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .items_end()
                        .child(section_title("Other environments", cx))
                        .when(!self.others.is_empty(), |row| {
                            row.child(self.render_choice(cx))
                        }),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub fn shows(&self, view: super::View) -> bool {
        self.view == view
    }

    /// What the menu offers, and which are chosen.
    #[cfg(test)]
    pub fn offered(&self) -> Vec<String> {
        self.others.iter().map(OtherEnvironment::line).collect()
    }

    /// The menu that chooses them.
    fn render_choice(&self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let choose = move |environment: &str, check: bool, cx: &mut App| {
            let environment = environment.to_owned();
            this.update(cx, |_, cx| {
                cx.emit(ResponsePanelEvent::CheckElsewhere { environment, check });
            })
            .ok();
        };
        environments_menu("Other environments", &self.others, false, choose, cx)
    }

    fn render_one(&self, one: &Elsewhere, cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        let version = one.version.clone().map(SharedString::from);
        let mark = |mark: &'static str, color: Hsla| {
            div().w(px(14.0)).flex_none().text_color(color).child(mark)
        };
        let differences = one.differences.iter().map(|difference| {
            let color = if difference.breaks {
                colors.status_client_error
            } else {
                colors.text_secondary
            };
            let (name, side) = place(difference);
            v_flex()
                .py_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .child(mark(if difference.breaks { "≠" } else { "·" }, color))
                        .child(code(name))
                        .children(side.map(|side| {
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(colors.text_secondary)
                                .child(side)
                        })),
                )
                .child(
                    div()
                        .pl(px(22.0))
                        .text_color(color)
                        .child(sentence(&difference.message)),
                )
        });
        let differences: Vec<_> = differences.collect();
        v_flex()
            .child(heading(
                &one.environment,
                self.color_of(&one.environment),
                version,
                cx,
            ))
            .when(one.fits() && one.notes.is_empty(), |list| {
                list.child(
                    h_flex()
                        .py_0p5()
                        .gap_2()
                        .child(mark("✓", colors.status_success))
                        .child("The request and response match"),
                )
            })
            .children(differences)
            .children(one.notes.iter().map(|note| {
                div()
                    .py_0p5()
                    .pl(px(22.0))
                    .text_color(colors.text_secondary)
                    .child(capitalized(note))
            }))
            .into_any_element()
    }
}

/// A menu that ticks environments to compare with: `choose` gets the one
/// clicked and whether to compare with it.
pub fn environments_menu(
    title: &'static str,
    others: &[OtherEnvironment],
    inactive: bool,
    choose: impl Fn(&str, bool, &mut App) + Clone + 'static,
    cx: &App,
) -> AnyElement {
    let chosen: Vec<&OtherEnvironment> = others.iter().filter(|o| o.chosen).collect();
    let (label, marker) = match chosen.as_slice() {
        [] => ("Choose…".to_owned(), None),
        [one] => (one.name.clone(), Some(env_color::marker(one.color, cx))),
        several => (format!("{} environments", several.len()), None),
    };
    let others = others.to_vec();
    ui::button("other-environments")
        .debug_selector(|| "other-environments".to_owned())
        .outline()
        .small()
        .accessibility_label(format!("{title}: {label}"))
        .when_some(marker, ui::Button::icon)
        .label(label)
        .inactive(inactive)
        .dropdown_menu(move |menu, _, _| {
            let menu = menu.accessibility_label(title).min_w(px(210.0));
            others.iter().fold(menu, |menu, other| {
                let (choose, name, chosen) = (choose.clone(), other.name.clone(), other.chosen);
                let here = matches!(other.standing, Standing::Here(_));
                let spoken = format!("{} {}", other.name, other.about());
                let shown = other.clone();
                menu.item(
                    PopupMenuItem::element(move |_, cx| choice(&shown, cx))
                        .accessibility_label(spoken.trim().to_owned())
                        .checked(chosen)
                        // One that is chosen can always be left out again.
                        .disabled(!here && !chosen)
                        .on_click(move |_, _, cx| choose(&name, !chosen, cx)),
                )
            })
        })
        .into_any_element()
}

/// An environment's name with its colour, and what is known of its spec.
fn heading(name: &str, color: Option<Hsla>, about: Option<SharedString>, cx: &App) -> gpui::Div {
    h_flex()
        .py_0p5()
        .gap_2()
        .child(env_color::marker(color, cx).size(px(14.0)))
        .child(div().flex_none().font_medium().child(name.to_owned()))
        .children(about.map(|about| {
            div()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(theme::colors(cx).text_secondary)
                .child(about)
        }))
}

/// A row of the menu.
fn choice(other: &OtherEnvironment, cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .w_full()
        .gap_2()
        .child(env_color::marker(other.color, cx).size(px(14.0)))
        .child(div().flex_1().child(other.name.clone()))
        .child(
            div()
                .pl_4()
                .text_size(px(11.5))
                .text_color(theme::colors(cx).text_secondary)
                .child(other.about()),
        )
}
