//! The environment requests are sent with, shown in the header. Opens from
//! a click or from Ctrl+E.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, DismissEvent, Entity, IntoElement, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{IconName, Sizable as _, h_flex};

use crate::actions::{self, ChooseEnvironment, EditEnvironments};
use crate::session::Session;
use crate::theme;
use crate::ui;

pub struct EnvSwitcher {
    session: Entity<Session>,
    /// The open menu.
    menu: Option<(Entity<PopupMenu>, Subscription)>,
    _subscription: Subscription,
}

impl EnvSwitcher {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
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
        let names: Vec<String> = session
            .collection()
            .environments
            .iter()
            .map(|e| e.name.clone())
            .collect();
        let target = self.session.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu.accessibility_label("Environment");
            std::iter::once(None)
                .chain(names.into_iter().map(Some))
                .fold(menu, |menu, name| {
                    let label: SharedString = name
                        .clone()
                        .map_or_else(|| "No environment".into(), Into::into);
                    let checked = name == current;
                    let target = target.clone();
                    menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                        move |_, _, cx| {
                            target.update(cx, |s, cx| s.set_environment(name.as_deref(), cx));
                        },
                    ))
                })
                .separator()
                .item(
                    PopupMenuItem::new("Edit environments…")
                        .icon(gpui_component::Icon::empty().path("icons/settings-2.svg"))
                        .action(Box::new(EditEnvironments)),
                )
        });
        // The popover moves the focus to the menu as it opens.
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| this.close(cx));
        self.menu = Some((menu, subscription));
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
        let chosen = self.session.read(cx).environment().map(str::to_owned);
        let label = h_flex()
            .gap_1p5()
            .child(match chosen {
                Some(name) => div().child(name),
                None => div()
                    .text_color(colors.text_secondary)
                    .child("No environment"),
            })
            .child(
                gpui_component::Icon::new(IconName::ChevronDown)
                    .size(px(14.0))
                    .text_color(colors.text_secondary),
            );
        let this = cx.entity().downgrade();
        let menu = self.menu.as_ref().map(|(menu, _)| menu.clone());
        let menu_focus = menu
            .as_ref()
            .map(|menu| gpui::Focusable::focus_handle(menu.read(cx), cx));
        Popover::new("environment-menu")
            .appearance(false)
            .when_some(menu_focus, |popover, focus| popover.track_focus(&focus))
            .anchor(Anchor::TopRight)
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
                    .child(label)
                    .tooltip_with_action(
                        "Environment",
                        &ChooseEnvironment,
                        Some(actions::WORKSPACE),
                    ),
            )
            .content(move |_, _, _| match &menu {
                Some(menu) => menu.clone().into_any_element(),
                None => div().into_any_element(),
            })
    }
}
