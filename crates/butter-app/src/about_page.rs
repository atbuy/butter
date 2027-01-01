//! The About page of the Settings dialog: Butter's version, a newer one and
//! installing it, and whether Butter looks for one when it starts and
//! installs it by itself.

use butter_core::update::{Release, Version};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Div, EventEmitter,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px, relative,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::settings::Settings;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui::{self, Inactive as _};
use crate::updates::{self, Available, Status};

const RELEASES: &str = "https://github.com/atbuy/butter/releases";
const WEBSITE: &str = "https://atbuy.github.io/butter/";
const LICENSE: &str = "https://github.com/atbuy/butter/blob/main/LICENSE.md";

const CHECK: &str = "Check for updates when Butter starts";
const INSTALL: &str = "Install updates automatically";

pub enum AboutPageEvent {
    /// Looking for updates at the start was turned on or off.
    CheckAtStart(bool),
    /// Installing them without being asked was turned on or off.
    Install(bool),
    /// The version now installed was asked for.
    Restart,
}

pub struct AboutPage {
    check_at_start: bool,
    install: bool,
    _updates: Subscription,
}

impl EventEmitter<AboutPageEvent> for AboutPage {}

impl AboutPage {
    pub fn new(settings: &Settings, cx: &mut Context<Self>) -> Self {
        updates::look_at_installation(cx);
        Self {
            check_at_start: settings.check_for_updates,
            install: settings.install_updates,
            _updates: cx.observe_global::<updates::State>(|_, cx| cx.notify()),
        }
    }

    /// What is known about a newer version, and what can be done about it.
    #[allow(clippy::too_many_lines, reason = "one row for each status")]
    fn render_update(cx: &mut Context<Self>) -> Stateful<Div> {
        // Screen readers say what it changes to.
        let row = h_flex()
            .id("update-status")
            .role(Role::Status)
            .min_h(px(58.0))
            .px_3p5()
            .py_2()
            .gap_2p5();
        let green = theme::colors(cx).method_get;
        let secondary = theme::colors(cx).text_secondary;
        let danger = cx.theme().danger;
        let done = |text: String| {
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(Icon::new(IconName::Check).size(px(16.0)).text_color(green))
                .child(text)
        };
        let text = |text: String| div().flex_1().min_w_0().child(text);
        let again = |label: &'static str| {
            check_button("check-updates", label)
                .small()
                .into_any_element()
        };
        match updates::status(cx).clone() {
            Status::Unknown => row.child(check_button("check-updates", "Check for updates")),
            Status::Checking => row
                .text_color(secondary)
                .child(Spinner::new().small())
                .child("Checking…"),
            Status::Latest => row
                .child(done("This is the latest version".to_owned()))
                .child(again("Check again")),
            Status::Newer(release) => row
                .child(done(format!(
                    "This build is newer than the latest release, {}",
                    release.name
                )))
                .child(again("Check again")),
            Status::NoVersion(release) => row
                .child(text(format!(
                    "This build has no version. The latest release is {}",
                    release.name
                )))
                .child(whats_new(&release)),
            Status::NoResponse(why) => row
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_color(danger).child("Couldn’t reach github.com"))
                        .child(detail(&why, cx)),
                )
                .child(again("Try again")),
            Status::Available(Available {
                release,
                refusal,
                failure,
            }) => {
                let can = refusal.is_none();
                let label = if failure.is_some() {
                    "Try again"
                } else {
                    "Update"
                };
                row.child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .font_semibold()
                                .child(format!("Butter {} is available", release.name)),
                        )
                        .children(refusal.as_deref().map(|why| render_refusal(why, cx)))
                        .children(failure.map(|why| detail(&why, cx).text_color(danger))),
                )
                .child(whats_new(&release))
                .when(can, |row| {
                    row.child(
                        ui::button("update")
                            .debug_selector(|| "update".to_owned())
                            .primary()
                            .label(label)
                            .on_click(|_: &ClickEvent, _, cx| updates::update(cx)),
                    )
                })
            }
            Status::Downloading {
                release,
                received,
                total,
            } => row
                .child(render_progress(&release, received, total, cx))
                .child(
                    ui::button("cancel-update")
                        .debug_selector(|| "cancel-update".to_owned())
                        .small()
                        .label("Cancel")
                        .on_click(|_: &ClickEvent, _, cx| updates::cancel(cx)),
                ),
            Status::Installing(release) => row
                .text_color(secondary)
                .child(Spinner::new().small())
                .child(format!("Installing Butter {}…", release.name)),
            Status::Installed(release) => row
                .child(done(format!("Butter {} is installed", release.name)))
                .child(
                    ui::button("restart")
                        .debug_selector(|| "restart".to_owned())
                        .primary()
                        .label("Restart Butter")
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                            cx.emit(AboutPageEvent::Restart);
                        })),
                ),
        }
    }
}

fn check_button(id: &'static str, label: &'static str) -> ui::Button {
    ui::button(id)
        .debug_selector(move || id.to_owned())
        .label(label)
        .on_click(|_: &ClickEvent, _, cx| updates::check(cx))
}

fn whats_new(release: &Release) -> ui::Button {
    let page = format!("{RELEASES}/tag/v{}", release.name);
    ui::button("whats-new-in-update")
        .small()
        .ghost()
        .label("What’s new")
        .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&page))
}

fn detail(why: &str, cx: &App) -> Div {
    div()
        .text_size(px(12.5))
        .text_color(theme::colors(cx).text_secondary)
        .child(sentence(why))
}

/// Why this copy can't be updated here, with the command that does it when
/// there is one.
fn render_refusal(why: &str, cx: &App) -> Div {
    let mut parts = why.splitn(3, '`');
    let (Some(text), Some(command)) = (parts.next(), parts.next()) else {
        return detail(why, cx);
    };
    let text = sentence(text.trim_end());
    let command = SharedString::from(command.to_owned());
    h_flex()
        .flex_wrap()
        .gap_x_1p5()
        .text_size(px(12.5))
        .text_color(theme::colors(cx).text_secondary)
        .child(text.trim_end_matches('.').to_owned())
        .child(
            div()
                .font_family("JetBrains Mono")
                .text_color(cx.theme().foreground)
                .child(command.clone()),
        )
        .child(
            ui::button("copy-update-command")
                .xsmall()
                .ghost()
                .icon(IconName::Copy)
                .tooltip("Copy command")
                .on_click(move |_: &ClickEvent, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.to_string()));
                }),
        )
}

fn render_progress(release: &Release, received: u64, total: Option<u64>, cx: &App) -> AnyElement {
    let colors = theme::colors(cx);
    let percent = total.map(|total| (received * 100 / total.max(1)).min(100));
    #[allow(clippy::cast_precision_loss, reason = "0 to 100")]
    let part = percent.unwrap_or(0) as f32 / 100.0;
    v_flex()
        .id("download")
        .role(Role::ProgressIndicator)
        .aria_label(format!("Downloading Butter {}", release.name))
        .aria_numeric_value(f64::from(part) * 100.0)
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            h_flex()
                .child(
                    div()
                        .flex_1()
                        .child(format!("Downloading Butter {}", release.name)),
                )
                .children(percent.map(|percent| {
                    div()
                        .text_color(colors.text_secondary)
                        .child(format!("{percent}%"))
                })),
        )
        .child(
            div()
                .h(px(5.0))
                .w_full()
                .rounded_full()
                .overflow_hidden()
                .bg(cx.theme().foreground.opacity(0.12))
                .child(
                    div()
                        .h_full()
                        .w(relative(part))
                        .rounded_full()
                        .bg(cx.theme().primary),
                ),
        )
        .into_any_element()
}

fn link(
    id: &'static str,
    label: &'static str,
    url: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let color = theme::colors(cx).accent_text;
    let url = url.into();
    div()
        .id(id)
        .role(Role::Link)
        .aria_label(label)
        .font_medium()
        .text_color(color)
        .cursor_pointer()
        .hover(gpui::Styled::underline)
        .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url))
        .child(label)
        .into_any_element()
}

fn switch_row(name: &'static str, label: &'static str, switch: Switch, cx: &App) -> Div {
    h_flex()
        .min_h(px(46.0))
        .px_3p5()
        .gap_3()
        .border_t_1()
        .border_color(cx.theme().border)
        .child(div().flex_1().child(label))
        .child(div().debug_selector(move || name.to_owned()).child(switch))
}

impl Render for AboutPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = updates::current(cx).to_owned();
        let border = cx.theme().border;
        let released = Version::parse(&current).is_some_and(|version| !version.is_own_build());
        let page = if released {
            format!("{RELEASES}/tag/v{current}")
        } else {
            RELEASES.to_owned()
        };
        let check = ui::switch("check-at-start")
            .checked(self.check_at_start)
            .accessibility_label(CHECK)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.check_at_start = *on;
                cx.emit(AboutPageEvent::CheckAtStart(*on));
                cx.notify();
            }));
        let unsuited = updates::unsuited(cx).map(|why| sentence(&why.replace('`', "")));
        let can = self.check_at_start && unsuited.is_none();
        let install = ui::switch("install-updates")
            .checked(can && self.install)
            .inactive(!can)
            .accessibility_label(INSTALL)
            .when_some(unsuited, Switch::tooltip)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.install = *on;
                cx.emit(AboutPageEvent::Install(*on));
                cx.notify();
            }));
        v_flex()
            .gap_5()
            .child(
                h_flex().gap_4().child(ui::logo(56.0)).child(
                    v_flex()
                        .child(div().text_size(px(20.0)).font_semibold().child("Butter"))
                        .child(
                            div()
                                .text_color(theme::colors(cx).text_secondary)
                                .child(format!("Version {current}")),
                        ),
                ),
            )
            .child(
                v_flex()
                    .border_1()
                    .border_color(border)
                    .rounded(cx.theme().radius)
                    .child(Self::render_update(cx))
                    .child(switch_row("check-at-start", CHECK, check, cx))
                    .child(switch_row("install-updates", INSTALL, install, cx)),
            )
            .child(
                h_flex()
                    .gap_5()
                    .child(link("whats-new", "What’s new", page, cx))
                    .child(link("website", "Website", WEBSITE, cx))
                    .child(link("license", "License", LICENSE, cx)),
            )
    }
}
