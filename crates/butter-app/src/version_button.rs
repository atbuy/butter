//! Butter's version in the corner of the window. It leads to the About page,
//! and has a dot when a newer version is out or waits for a restart.

use std::time::Duration;

use butter_core::update::Version;
use gpui::{
    Animation, AnimationExt as _, App, ClickEvent, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, px,
};
use gpui_component::{ActiveTheme as _, h_flex};

use crate::actions::ShowAbout;
use crate::{theme, ui, updates};

const DOT: f32 = 6.0;
/// How far the ripple grows past the dot.
const REACH: f32 = 4.0;
const RIPPLE: Duration = Duration::from_millis(1800);
/// From one ripple to the next: most of it is rest, when nothing is drawn.
const PERIOD: Duration = Duration::from_millis(5000);

pub struct VersionButton {
    /// Counts the ripples.
    ripple: u64,
    /// Starts the next ripples, while there is news and the window is in use.
    ripples: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl VersionButton {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            ripple: 0,
            ripples: None,
            _subscriptions: [
                cx.observe_global_in::<updates::State>(window, |this, window, cx| {
                    this.follow(window, cx);
                    cx.notify();
                }),
                cx.observe_window_activation(window, Self::follow),
            ],
        };
        this.follow(window, cx);
        this
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if updates::news(cx).is_none() || !window.is_window_active() {
            self.ripples = None;
        } else if self.ripples.is_none() {
            self.ripples = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PERIOD).await;
                    let next = this.update(cx, |this, cx| {
                        if !cx.reduce_motion() {
                            this.ripple += 1;
                            cx.notify();
                        }
                    });
                    if next.is_err() {
                        break;
                    }
                }
            }));
        }
    }

    #[cfg(test)]
    pub fn ripples(&self) -> Option<u64> {
        self.ripples.as_ref().map(|_| self.ripple)
    }

    fn render_dot(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let color = theme::colors(cx).accent_text;
        div()
            .debug_selector(|| "update-dot".to_owned())
            .relative()
            .flex_none()
            .size(px(DOT))
            .child(
                div().absolute().rounded_full().with_animation(
                    ("update-ripple", self.ripple),
                    Animation::new(RIPPLE)
                        .with_easing(ui::motion::ease_out)
                        .with_max_fps(30.0),
                    move |ring, t| {
                        ring.top(px(-REACH * t))
                            .left(px(-REACH * t))
                            .size(px(DOT + 2.0 * REACH * t))
                            .bg(color.opacity(0.6 * (1.0 - t)))
                    },
                ),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .bg(theme.primary)
                    // Yellow on white needs an outline.
                    .border_1()
                    .border_color(color),
            )
    }
}

/// The version as the button shows it: `v0.2.1`.
fn label(version: &str) -> SharedString {
    match Version::parse(version) {
        Some(version) => format!("v{}", version.short()).into(),
        None => version.to_owned().into(),
    }
}

impl Render for VersionButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = label(updates::current(cx));
        let news = updates::news(cx);
        let hint = SharedString::from(match news {
            None => "About Butter".to_owned(),
            Some((release, false)) => format!("Butter {} is available", release.name),
            Some((release, true)) => format!("Restart to use {}", release.name),
        });
        let dot = news.is_some().then(|| self.render_dot(cx));
        let theme = cx.theme();
        let colors = *theme::colors(cx);
        let foreground = theme.foreground;
        h_flex()
            .id("version")
            .debug_selector(|| "version".to_owned())
            .role(Role::Button)
            .aria_label(format!("Version {}", label.trim_start_matches('v')))
            .aria_description(hint.clone())
            .flex_none()
            .h(px(21.0))
            .px(px(7.0))
            .gap(px(6.0))
            .rounded(px(5.0))
            .text_size(px(11.5))
            .text_color(colors.text_secondary)
            .cursor_pointer()
            .hover(move |d| d.bg(colors.raised).text_color(foreground))
            .tooltip(move |window, cx| ui::tooltip(hint.clone()).build(window, cx))
            .on_click(|_: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(ShowAbout), cx);
            })
            .child(label)
            .children(dot)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_are_short() {
        assert_eq!(super::label("0.2.1").as_ref(), "v0.2.1");
        assert_eq!(super::label("0.2.1-3-gabc1234").as_ref(), "v0.2.1+3");
        assert_eq!(super::label("dev").as_ref(), "dev");
    }
}
