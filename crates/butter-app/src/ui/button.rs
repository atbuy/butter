//! Butter's button: gpui-component's button, laid out to Butter's own sizes.
//!
//! The library button keeps the behaviour: hover, pressed and open states,
//! focus, tooltips, the loading spinner, menus and the accessibility tree.
//! This wrapper owns how it looks: the height, padding and text of each size,
//! and the caret that marks a button which opens a menu.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, ElementId, FontWeight, Hsla, InteractiveElement, Interactivity,
    IntoElement, ParentElement, Refineable as _, RenderOnce, SharedString, StyleRefinement, Styled,
    Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button as Base, ButtonVariant, ButtonVariants};
use gpui_component::menu::{DropdownMenu as _, PopupMenu};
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
    loading: bool,
    caret: bool,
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
            loading: false,
            caret: false,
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

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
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
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let m = metrics(self.size);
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
        let mut icon = self.icon;
        if (icon_only || self.loading)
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
            Some(menu) => base
                .dropdown_menu(move |m, window, cx| menu(m, window, cx))
                .into_any_element(),
            None => base.into_any_element(),
        }
    }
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
