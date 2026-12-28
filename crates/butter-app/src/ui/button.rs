//! Butter's button: gpui-component's button, laid out to Butter's own sizes.
//!
//! The library button keeps the behaviour: hover, pressed and open states,
//! focus, tooltips, the loading spinner, menus and the accessibility tree.
//! This wrapper owns how it looks: the height, padding and text of each size,
//! and the caret that marks a button which opens a menu.

use std::rc::Rc;

use gpui::{
    Anchor, AnyElement, App, Context, DismissEvent, ElementId, Entity, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement, Interactivity, IntoElement, ParentElement,
    Refineable as _, RenderOnce, SharedString, StyleRefinement, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button as Base, ButtonVariant, ButtonVariants};
use gpui_component::menu::PopupMenu;
use gpui_component::popover::Popover;
use gpui_component::{
    ActiveTheme as _, Disableable, Icon, IconName, Selectable, Sizable, Size, h_flex,
};

type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// What one size of button measures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// The icon's size, next to a label or on its own.
    pub icon: f32,
    /// The height, and the width of a button that shows only an icon.
    pub height: f32,
    /// Space either side of the label.
    pub padding: f32,
    pub text: f32,
    /// The caret's size; it sits closer to the edge than the label does.
    pub caret: f32,
}

/// The measurements for `size`. Medium matches the height of an input field,
/// so buttons line up with the fields beside them.
pub fn metrics(size: Size) -> Metrics {
    match size {
        Size::XSmall => Metrics {
            icon: 14.0,
            height: 24.0,
            padding: 8.0,
            text: 12.0,
            caret: 12.0,
        },
        Size::Small => Metrics {
            icon: 15.0,
            height: 28.0,
            padding: 10.0,
            text: 12.5,
            caret: 13.0,
        },
        Size::Large => Metrics {
            icon: 16.0,
            height: 36.0,
            padding: 16.0,
            text: 13.5,
            caret: 15.0,
        },
        Size::Medium | Size::Size(_) => Metrics {
            icon: 16.0,
            height: 32.0,
            padding: 14.0,
            text: 13.0,
            caret: 14.0,
        },
    }
}

/// A button; build one with [`super::button`].
#[allow(
    clippy::struct_excessive_bools,
    reason = "the builder's switches, each set by its own method"
)]
#[derive(IntoElement)]
pub struct Button {
    base: Base,
    size: Size,
    variant: ButtonVariant,
    outline: bool,
    disabled: bool,
    label: Option<SharedString>,
    named: bool,
    icon: Option<Icon>,
    icon_size: Option<f32>,
    /// What the tooltip says, which names a button that has only an icon.
    hint: Option<SharedString>,
    loading: bool,
    caret: bool,
    dialog_action: bool,
    children: Vec<AnyElement>,
    menu: Option<MenuBuilder>,
}

impl Button {
    pub(super) fn new(id: impl Into<ElementId>) -> Self {
        #[allow(clippy::disallowed_methods)]
        let base = Base::new(id).cursor_pointer();
        Self {
            base,
            size: Size::Medium,
            variant: ButtonVariant::default(),
            outline: false,
            disabled: false,
            label: None,
            named: false,
            icon: None,
            icon_size: None,
            hint: None,
            loading: false,
            caret: false,
            dialog_action: false,
            children: Vec::new(),
            menu: None,
        }
    }

    /// The text on the button, which also names it for screen readers unless
    /// [`Self::accessibility_label`] gives another name.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    /// Draws the icon at this size instead of the one that goes with the
    /// button's.
    pub fn icon_size(mut self, size: f32) -> Self {
        self.icon_size = Some(size);
        self
    }

    /// A border and no fill.
    pub fn outline(mut self) -> Self {
        self.base = self.base.outline();
        self.outline = true;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.base = self.base.accessibility_label(label);
        self.named = true;
        self
    }

    /// Uses this focus handle, so the button can be given the focus.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.base = self.base.track_focus(focus);
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        let tooltip = tooltip.into();
        self.hint = Some(tooltip.clone());
        self.base = self.base.tooltip(tooltip);
        self
    }

    /// A tooltip that also shows the shortcut bound to `action`.
    pub fn tooltip_with_action(
        mut self,
        tooltip: impl Into<SharedString>,
        action: &dyn gpui::Action,
        context: Option<&str>,
    ) -> Self {
        let tooltip = tooltip.into();
        self.hint = Some(tooltip.clone());
        self.base = self.base.tooltip_with_action(tooltip, action, context);
        self
    }

    /// Shows a spinner in place of the icon.
    pub fn loading(mut self, loading: bool) -> Self {
        self.base = self.base.loading(loading);
        self.loading = loading;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.base = self.base.on_click(handler);
        self
    }

    /// Marks the button that runs its dialog's action: Enter does so without
    /// it being pressed.
    pub fn dialog_action(mut self) -> Self {
        self.dialog_action = true;
        self
    }

    /// Shows a caret after the label, for a button that opens a menu.
    /// [`Self::dropdown_menu`] adds it on its own.
    pub fn dropdown_caret(mut self, caret: bool) -> Self {
        self.caret = caret;
        self
    }

    /// Opens a menu below the button when clicked. The button shows a caret,
    /// and looks pressed while the menu is open.
    pub fn dropdown_menu(
        mut self,
        f: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
    ) -> Self {
        self.menu = Some(Rc::new(f));
        self.caret = true;
        self
    }

    /// The fill and text of a disabled filled button: a neutral fill with
    /// muted text. The library fades the button's own colour instead, which
    /// turns butter yellow brown on a dark window.
    fn disabled_colors(&self, cx: &App) -> Option<(Hsla, Hsla)> {
        let filled = !self.outline
            && !matches!(
                self.variant,
                ButtonVariant::Default
                    | ButtonVariant::Ghost
                    | ButtonVariant::Link
                    | ButtonVariant::Text
            );
        filled.then(|| (crate::theme::colors(cx).raised, cx.theme().muted_foreground))
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut m = metrics(self.size);
        m.icon = self.icon_size.unwrap_or(m.icon);
        let has_text = self.label.is_some() || !self.children.is_empty();
        let icon_only = self.icon.is_some() && !has_text && !self.caret;
        let disabled_colors = self.disabled.then(|| self.disabled_colors(cx)).flatten();
        let secondary = cx.theme().muted_foreground;
        let mut base = self.base.with_size(self.size);

        // Butter's size first, then whatever the caller set on top of it.
        let caller = base.style().clone();
        let mut style = StyleRefinement::default().h(px(m.height));
        style = if icon_only {
            style.w(px(m.height)).px_0()
        } else if self.caret {
            style.pl(px(m.padding)).pr(px(m.padding - 4.0))
        } else {
            style.px(px(m.padding))
        };
        if let Some((bg, fg)) = disabled_colors {
            style = style.bg(bg).border_color(bg).text_color(fg);
        }
        style.refine(&caller);
        *base.style() = style;

        if let Some(label) = self.label.clone().filter(|_| !self.named) {
            base = base.accessibility_label(label);
        }
        // The library places the icon only on its own or while loading, where
        // it swaps the icon for a spinner; next to a label or a caret Butter
        // spaces it.
        // An icon on its own also gets the library's size, so one with a size
        // of its own is Butter's to place, and to name.
        let own_icon = icon_only && self.icon_size.is_some() && !self.loading;
        if let Some(hint) = self.hint.filter(|_| own_icon && !self.named) {
            base = base.accessibility_label(hint);
        }
        let mut icon = self.icon;
        if ((icon_only && !own_icon) || self.loading)
            && let Some(icon) = icon.take()
        {
            base = base.icon(icon.size(px(m.icon)));
        }
        if has_text || icon.is_some() || self.caret {
            // One row for everything, so Butter sets every gap. With a caret
            // the label starts at the left and the caret sits at the end, even
            // when the button is wider than its label.
            base = base.child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .map(|d| {
                        if self.caret {
                            d.justify_start()
                        } else {
                            d.justify_center()
                        }
                    })
                    .text_size(px(m.text))
                    .font_weight(FontWeight::MEDIUM)
                    .when_some(icon, |d, icon| d.child(icon.size(px(m.icon)).flex_none()))
                    .when_some(self.label, |d, label| {
                        d.child(div().min_w_0().truncate().child(label))
                    })
                    .children(self.children)
                    .when(self.caret, |d| {
                        d.child(
                            Icon::new(IconName::ChevronDown)
                                .size(px(m.caret))
                                .flex_none()
                                .ml_auto()
                                .text_color(secondary),
                        )
                    }),
            );
        }
        match self.menu {
            Some(menu) => menu_popover(base, menu, window, cx).into_any_element(),
            None if self.dialog_action => base.into_any_element(),
            None => base.key_context(crate::actions::BUTTON).into_any_element(),
        }
    }
}

/// The space between a button and the menu it opens.
pub const MENU_GAP: f32 = 6.0;

/// The menu a button has open, kept between frames.
#[derive(Default)]
struct OpenMenu {
    menu: Option<(Entity<PopupMenu>, [Subscription; 2])>,
    /// Counts the opens, so each one plays its entrance afresh.
    opened: u64,
}

/// Closes `menu` when the focus leaves it, as a shortcut can make it do: an
/// open menu without the focus can't be closed with Escape. Keep the
/// subscription while the menu is open.
pub fn close_when_left(
    menu: &Entity<PopupMenu>,
    window: &mut Window,
    cx: &mut App,
) -> Subscription {
    let focus = menu.focus_handle(cx);
    let menu = menu.downgrade();
    window.on_focus_out(&focus.clone(), cx, move |_, window, cx| {
        // The window losing the focus keeps the menu's own.
        if !focus.contains_focused(window, cx) {
            menu.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
        }
    })
}

/// `base` as the trigger of a popover holding the menu `build` makes, opened
/// [`MENU_GAP`] below it. The library's own dropdown menu opens almost
/// touching its button and has no setting for the gap.
fn menu_popover(mut base: Base, build: MenuBuilder, window: &mut Window, cx: &mut App) -> Popover {
    let id = base
        .interactivity()
        .element_id
        .clone()
        .unwrap_or_else(|| ElementId::from("menu-button"));
    let id = SharedString::from(format!("menu:{id:?}"));
    let state = window.use_keyed_state(id.clone(), cx, |_, _| OpenMenu::default());
    let menu = state.read(cx).menu.as_ref().map(|(menu, _)| menu.clone());
    let opened = state.read(cx).opened;
    let focus = menu.as_ref().map(|menu| menu.focus_handle(cx));
    Popover::new(id)
        .appearance(false)
        .anchor(Anchor::TopLeft)
        .offset(px(MENU_GAP))
        .when_some(focus, |popover, focus| popover.track_focus(&focus))
        .open(menu.is_some())
        .on_open_change(move |open, window, cx| {
            if !*open {
                state.update(cx, |state, _| state.menu = None);
                return;
            }
            let build = build.clone();
            let menu =
                PopupMenu::build(window, cx, move |menu, window, cx| build(menu, window, cx));
            menu.focus_handle(cx).focus(window, cx);
            let closing = state.downgrade();
            let subscription = window.subscribe(&menu, cx, move |_, _: &DismissEvent, _, cx| {
                closing
                    .update(cx, |state, cx| {
                        state.menu = None;
                        cx.notify();
                    })
                    .ok();
            });
            let left = close_when_left(&menu, window, cx);
            state.update(cx, |state, cx| {
                state.menu = Some((menu, [subscription, left]));
                state.opened += 1;
                cx.notify();
            });
        })
        .trigger(base)
        .content(move |_, _, _| match &menu {
            // Rises the last 2px of the gap as it fades in.
            Some(menu) => {
                super::motion::rise_in(("menu-enter", opened), 2.0, menu.clone()).into_any_element()
            }
            None => div().into_any_element(),
        })
}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Button {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl Sizable for Button {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl ButtonVariants for Button {
    fn with_variant(mut self, variant: ButtonVariant) -> Self {
        self.base = self.base.with_variant(variant);
        self.variant = variant;
        self
    }
}

impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.base = self.base.disabled(disabled);
        self.disabled = disabled;
        self
    }
}

impl Selectable for Button {
    fn selected(mut self, selected: bool) -> Self {
        self.base = self.base.selected(selected);
        self
    }

    fn is_selected(&self) -> bool {
        self.base.is_selected()
    }

    fn open(mut self, open: bool) -> Self {
        self.base = self.base.open(open);
        self
    }

    fn is_open(&self) -> bool {
        self.base.is_open()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, Modifiers,
        ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
    };
    use gpui_component::menu::PopupMenuItem;

    use crate::keymap::UserKeys;

    struct Toolbar {
        chosen: Rc<Cell<u32>>,
    }

    impl Render for Toolbar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let chosen = self.chosen.clone();
            div().size_full().p_4().child(
                crate::ui::button("kind")
                    .debug_selector(|| "kind".into())
                    .label("JSON")
                    .dropdown_menu(move |menu, _, _| {
                        let chosen = chosen.clone();
                        menu.item(PopupMenuItem::new("JSON")).item(
                            PopupMenuItem::new("GraphQL").on_click(move |_, _, _| {
                                chosen.set(chosen.get() + 1);
                            }),
                        )
                    }),
            )
        }
    }

    #[gpui::test]
    fn a_menu_moves_with_j_and_closes_after_a_choice(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.set_global(UserKeys::load_from(&dir.path().join("keybindings.json")).0);
            crate::actions::init(cx);
        });
        let chosen = Rc::new(Cell::new(0));
        let seen = chosen.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|_| Toolbar { chosen: seen });
            gpui_component::Root::new(view, window, cx)
        });
        let cx = &mut VisualTestContext::from_window(*window, cx);
        cx.run_until_parked();

        let button = cx.debug_bounds("kind").expect("no menu button").center();
        cx.simulate_click(button, Modifiers::none());
        cx.simulate_keystrokes("j j enter");
        assert_eq!(chosen.get(), 1, "the second item runs on enter");

        // Closed: the same keys reach no menu.
        cx.simulate_keystrokes("j j enter");
        assert_eq!(chosen.get(), 1, "the menu closed after the choice");

        // And it opens again.
        cx.simulate_click(button, Modifiers::none());
        cx.simulate_keystrokes("j j enter");
        assert_eq!(chosen.get(), 2);
    }
}
