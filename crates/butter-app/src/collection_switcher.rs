//! The open collection's name in the header. Its menu switches to another
//! recent collection, and holds what else is done with whole collections.
//! Opens from a click or from Ctrl+Shift+O. A right click offers what is done
//! with the open one.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, Context, DismissEvent, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::{Icon, IconName, Side, StyledExt as _};

use crate::actions::{
    self, CollectionSettings, NewCollection, OpenCollection, RemoveCollection, SwitchCollection,
};
use crate::paths::display_path;
use crate::recent::RecentCollection;
use crate::session::Session;
use crate::ui;

/// The widest a name gets before it is cut short.
const NAME_WIDTH: f32 = 320.0;

pub enum CollectionSwitcherEvent {
    /// Another collection was chosen.
    Open(PathBuf),
}

pub struct CollectionSwitcher {
    session: Entity<Session>,
    /// Most recent first, the open one included.
    recent: Vec<RecentCollection>,
    /// The open menu.
    menu: Option<(Entity<PopupMenu>, [Subscription; 2])>,
    /// Held while the menu of a right click is open.
    context_menu: Option<Subscription>,
    _subscription: Subscription,
}

impl EventEmitter<CollectionSwitcherEvent> for CollectionSwitcher {}

impl CollectionSwitcher {
    pub fn new(
        session: Entity<Session>,
        recent: Vec<RecentCollection>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&session, |_, _, cx| cx.notify());
        Self {
            session,
            recent,
            menu: None,
            context_menu: None,
            _subscription: subscription,
        }
    }

    #[cfg(test)]
    pub fn has_context_menu(&self) -> bool {
        self.context_menu.is_some()
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.session.read(cx).collection().root.clone();
        let there: Vec<&RecentCollection> = self
            .recent
            .iter()
            .filter(|c| c.path == current || c.path.exists())
            .collect();
        let choices: Vec<(SharedString, PathBuf)> = labels(&there)
            .into_iter()
            .zip(there.iter().map(|c| c.path.clone()))
            .collect();
        let this = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu
                .accessibility_label("Collection")
                .check_side(Side::Right);
            choices
                .into_iter()
                .fold(menu, |menu, (label, path)| {
                    let is_open = path == current;
                    let this = this.clone();
                    menu.item(PopupMenuItem::new(label).checked(is_open).on_click(
                        move |_, _, cx| {
                            if !is_open {
                                this.update(cx, |_, cx| {
                                    cx.emit(CollectionSwitcherEvent::Open(path.clone()));
                                })
                                .ok();
                            }
                        },
                    ))
                })
                .separator()
                .item(
                    PopupMenuItem::new("Open collection…")
                        .icon(IconName::FolderOpen)
                        .action(Box::new(OpenCollection)),
                )
                .item(
                    PopupMenuItem::new("New collection…")
                        .icon(IconName::Plus)
                        .action(Box::new(NewCollection)),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Collection settings")
                        .icon(Icon::empty().path("icons/settings-2.svg"))
                        .action(Box::new(CollectionSettings)),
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

/// What each collection is listed as: its name, with its folder when another
/// one listed has the same name.
fn labels(collections: &[&RecentCollection]) -> Vec<SharedString> {
    collections
        .iter()
        .map(|c| {
            let shared = collections.iter().filter(|o| o.name == c.name).count() > 1;
            if shared {
                format!("{} ({})", c.name, display_path(&c.path)).into()
            } else {
                c.name.clone().into()
            }
        })
        .collect()
}

impl Render for CollectionSwitcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.session.read(cx).collection().name.clone();
        let this = cx.entity().downgrade();
        let switcher = this.clone();
        let context_menu = self.context_menu.is_some();
        let menu = self.menu.as_ref().map(|(menu, _)| menu.clone());
        let menu_focus = menu
            .as_ref()
            .map(|menu| gpui::Focusable::focus_handle(menu.read(cx), cx));
        let popover = Popover::new("collection-menu")
            .appearance(false)
            .when_some(menu_focus, |popover, focus| popover.track_focus(&focus))
            .anchor(Anchor::TopLeft)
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
                ui::button("collection")
                    .ghost()
                    .child(
                        div()
                            .max_w(px(NAME_WIDTH))
                            .truncate()
                            .text_size(px(13.0))
                            .font_semibold()
                            .child(name),
                    )
                    .dropdown_caret(true)
                    // It would cover the menu of a right click.
                    .when(!context_menu, |button| {
                        button.tooltip_with_action(
                            "Switch collection",
                            &SwitchCollection,
                            Some(actions::WORKSPACE),
                        )
                    }),
            )
            .content(move |_, _, _| match &menu {
                Some(menu) => menu.clone().into_any_element(),
                None => div().into_any_element(),
            });
        div()
            .id("collection-name")
            .debug_selector(|| "collection-name".to_owned())
            .min_w_0()
            .child(popover)
            .context_menu(move |menu, _, cx| {
                let opened = cx.entity();
                switcher
                    .update(cx, |this, cx| {
                        this.context_menu =
                            Some(cx.subscribe(&opened, |this, _, _: &DismissEvent, cx| {
                                this.context_menu = None;
                                cx.notify();
                            }));
                        cx.notify();
                    })
                    .ok();
                menu.item(
                    PopupMenuItem::new("Collection settings")
                        .icon(Icon::empty().path("icons/settings-2.svg"))
                        .action(Box::new(CollectionSettings)),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Remove…")
                        .icon(Icon::empty().path("icons/circle-minus.svg"))
                        .action(Box::new(RemoveCollection))
                        .danger(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collections_with_one_name_show_their_folders() {
        let collection = |path: &str, name: &str| RecentCollection {
            path: path.into(),
            name: name.to_owned(),
            environment: None,
        };
        let (a, b, c) = (
            collection("/srv/a", "Shop"),
            collection("/srv/b", "Shop"),
            collection("/srv/c", "Bank"),
        );
        assert_eq!(
            labels(&[&a, &b, &c]),
            ["Shop (/srv/a)", "Shop (/srv/b)", "Bank"]
        );
    }
}
