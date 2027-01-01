//! The environment requests are sent with, shown in the header. Opens from
//! a click or from Ctrl+E. Also whether they go to the mock server instead.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, DismissEvent, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{Icon, Side, Sizable as _, h_flex};

use crate::actions::{self, ChooseEnvironment, EditEnvironments};
use crate::env_color;
use crate::mock_server::MockServer;
use crate::session::Session;
use crate::theme;
use crate::ui;

pub struct EnvSwitcher {
    session: Entity<Session>,
    mock_server: Entity<MockServer>,
    /// The open menu.
    menu: Option<(Entity<PopupMenu>, [Subscription; 2])>,
    _subscription: Subscription,
}

impl EnvSwitcher {
    pub fn new(
        session: Entity<Session>,
        mock_server: Entity<MockServer>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            mock_server,
            menu: None,
            _subscription: subscription,
        }
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let current = session.environment().map(str::to_owned);
        let environments: Vec<(String, (Icon, Option<Icon>))> = session
            .collection()
            .environments
            .iter()
            .map(|e| {
                let marker = env_color::marker(env_color::of(e), cx);
                (
                    e.name.clone(),
                    (marker, env_color::protection(session, &e.name)),
                )
            })
            .collect();
        let unlocked: Vec<String> = environments
            .iter()
            .map(|(name, _)| name.clone())
            .filter(|name| session.is_protected(name) && !session.is_locked(name))
            .collect();
        let locks = self.session.clone();
        let target = self.session.clone();
        let mock_server = self.mock_server.clone();
        let mocked = mock_server.read(cx).is_sent_to();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu
                .accessibility_label("Environment")
                .check_side(Side::Right);
            let menu = std::iter::once(None)
                .chain(environments.into_iter().map(Some))
                .fold(menu, |menu, environment| {
                    let (name, marker) = environment.unzip();
                    let label: SharedString = name
                        .clone()
                        .map_or_else(|| "No environment".into(), Into::into);
                    let checked = name == current;
                    let target = target.clone();
                    let item = match marker {
                        Some((marker, Some(lock))) => PopupMenuItem::element({
                            let label = label.clone();
                            move |_, cx| {
                                h_flex()
                                    .flex_1()
                                    .gap_2()
                                    .justify_between()
                                    .child(label.clone())
                                    .child(
                                        lock.clone()
                                            .size(px(13.0))
                                            .text_color(theme::colors(cx).text_secondary),
                                    )
                            }
                        })
                        .accessibility_label(format!("{label}, protected"))
                        .icon(marker),
                        Some((marker, None)) => PopupMenuItem::new(label).icon(marker),
                        None => PopupMenuItem::new(label),
                    }
                    .checked(checked);
                    menu.item(item.on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.set_environment(name.as_deref(), cx));
                    }))
                })
                .separator()
                .item(mock_item(mock_server, mocked))
                .separator();
            unlocked
                .into_iter()
                .fold(menu, |menu, name| {
                    let session = locks.clone();
                    menu.item(
                        PopupMenuItem::new(format!("Lock {name} now"))
                            .icon(Icon::empty().path("icons/lock.svg"))
                            .on_click(move |_, _, cx| {
                                session.update(cx, |s, cx| s.lock(&name, cx));
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new("Edit environments…")
                        .icon(gpui_component::Icon::empty().path("icons/settings-2.svg"))
                        .action(Box::new(EditEnvironments)),
                )
        });
        // The popover moves the focus to the menu as it opens.
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| this.close(cx));
        let left = ui::close_when_left(&menu, window, cx);
        self.menu = Some((menu, [subscription, left]));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }
}

impl Render for EnvSwitcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let session = self.session.read(cx);
        let chosen = session.environment().map(str::to_owned);
        let color = session.environment_color();
        let lock = chosen
            .as_deref()
            .and_then(|name| env_color::protection(session, name));
        let mocked = session.is_mocked();
        let left = chosen
            .as_deref()
            .and_then(|name| session.minutes_left(name));
        let label = match chosen {
            Some(name) => div().child(name),
            None => div()
                .text_color(colors.text_secondary)
                .child("No environment"),
        };
        let this = cx.entity().downgrade();
        let menu = self.menu.as_ref().map(|(menu, _)| menu.clone());
        let menu_focus = menu
            .as_ref()
            .map(|menu| gpui::Focusable::focus_handle(menu.read(cx), cx));
        let popover = Popover::new("environment-menu")
            .appearance(false)
            .when_some(menu_focus, |popover, focus| popover.track_focus(&focus))
            .anchor(Anchor::TopRight)
            .offset(px(ui::MENU_GAP))
            .open(menu.is_some())
            .on_open_change(move |open, window, cx| {
                this.update(cx, |this, cx| {
                    if *open {
                        this.open(window, cx);
                    } else {
                        this.close(cx);
                    }
                })
                .ok();
            })
            .trigger(
                ui::button("environment")
                    .ghost()
                    .small()
                    .when_some(color, |button, color| {
                        let (fill, border) = env_color::tint(color, cx);
                        button.bg(fill).border_1().border_color(border).when(
                            lock.is_none(),
                            |button| {
                                button.child(env_color::marker(Some(color), cx).size(px(12.0)))
                            },
                        )
                    })
                    .children(lock.map(|lock| {
                        let color = color.unwrap_or(colors.text_secondary);
                        lock.size(px(13.0)).text_color(color)
                    }))
                    .child(label)
                    .when(mocked, |button| {
                        let line = color.unwrap_or(colors.text_secondary);
                        button.child(
                            h_flex()
                                .debug_selector(|| "environment-mock".to_owned())
                                .ml(px(3.0))
                                .pl(px(9.0))
                                .gap(px(5.0))
                                .border_l_1()
                                .border_color(line.opacity(0.45))
                                .child(Icon::empty().path("icons/server.svg").size(px(13.0)))
                                .child("Mock"),
                        )
                    })
                    .dropdown_caret(true)
                    .tooltip_with_action(
                        "Environment",
                        &ChooseEnvironment,
                        Some(actions::WORKSPACE),
                    ),
            )
            .content(move |_, _, _| match &menu {
                Some(menu) => menu.clone().into_any_element(),
                None => div().into_any_element(),
            });
        h_flex()
            .gap_2()
            .children(left.map(|minutes| {
                div()
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(format!("{minutes} min left"))
            }))
            .child(popover)
    }
}

/// Sends requests to the mock server, or no longer.
fn mock_item(server: Entity<MockServer>, on: bool) -> PopupMenuItem {
    PopupMenuItem::new("Send to mock server")
        .icon(Icon::empty().path("icons/server.svg"))
        .checked(on)
        .on_click(move |_, _, cx| server.update(cx, |server, cx| server.send_here(!on, cx)))
}
