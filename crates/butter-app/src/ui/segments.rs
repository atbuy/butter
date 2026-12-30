//! A few choices side by side in one field, of which one is chosen.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, BoxShadow, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Toggled, Window, point, px,
};
use gpui_component::{ActiveTheme as _, StyledExt as _, h_flex};

use crate::theme;

type OnPick<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

/// One of the choices.
struct Segment<T> {
    value: T,
    label: &'static str,
    tip: Option<&'static str>,
    /// How many there are of it, beside the label.
    count: Option<usize>,
    /// Drawn in the accent colour while chosen: the choice that allows most.
    strong: bool,
}

/// The choices named `label` for screen readers, with `selected` chosen.
pub fn segments<T: Copy + PartialEq + 'static>(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: T,
) -> Segments<T> {
    Segments {
        id: id.into(),
        label: label.into(),
        selected,
        choices: Vec::new(),
        on_pick: None,
    }
}

#[derive(IntoElement)]
pub struct Segments<T: Copy + PartialEq + 'static> {
    id: SharedString,
    label: SharedString,
    selected: T,
    choices: Vec<Segment<T>>,
    on_pick: Option<OnPick<T>>,
}

impl<T: Copy + PartialEq + 'static> Segments<T> {
    pub fn choice(mut self, value: T, label: &'static str) -> Self {
        self.choices.push(Segment {
            value,
            label,
            tip: None,
            count: None,
            strong: false,
        });
        self
    }

    /// Explains the choice added last in a tooltip.
    pub fn tip(mut self, tip: &'static str) -> Self {
        if let Some(last) = self.choices.last_mut() {
            last.tip = Some(tip);
        }
        self
    }

    /// Says how many there are of the choice added last.
    pub fn count(mut self, count: usize) -> Self {
        if let Some(last) = self.choices.last_mut() {
            last.count = Some(count);
        }
        self
    }

    /// Has the choice added last stand out while chosen.
    pub fn strong(mut self) -> Self {
        if let Some(last) = self.choices.last_mut() {
            last.strong = true;
        }
        self
    }

    /// Runs `pick` with another choice than the one chosen now.
    pub fn on_pick(mut self, pick: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_pick = Some(Rc::new(pick));
        self
    }
}

impl<T: Copy + PartialEq + 'static> RenderOnce for Segments<T> {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let id = self.id.clone();
        h_flex()
            .id(self.id)
            .role(Role::RadioGroup)
            .aria_label(self.label)
            .flex_none()
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .bg(colors.field)
            .border_1()
            .border_color(theme.border)
            .children(self.choices.into_iter().map(|segment| {
                let selected = segment.value == self.selected;
                let strong = selected && segment.strong;
                let name = SharedString::from(format!("{id}-{}", segment.label));
                let selector = name.to_string();
                h_flex()
                    .id(name)
                    .debug_selector(move || selector)
                    .role(Role::RadioButton)
                    .aria_label(match segment.count {
                        Some(count) => format!("{}, {count}", segment.label).into(),
                        None => SharedString::from(segment.label),
                    })
                    .aria_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tab_index(0)
                    .h(px(26.0))
                    .px_2p5()
                    .rounded(theme.radius - px(2.0))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|d| d.border_color(theme.ring))
                    .text_size(px(12.5))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.font_medium()
                            .bg(if strong {
                                theme.primary
                            } else {
                                theme.background
                            })
                            .when(strong, |d| d.text_color(theme.primary_foreground))
                            .shadow(vec![BoxShadow {
                                color: theme.border,
                                offset: point(px(0.0), px(0.0)),
                                blur_radius: px(0.0),
                                spread_radius: px(1.0),
                                inset: false,
                            }])
                    })
                    .when(!selected, |d| {
                        d.text_color(colors.text_secondary)
                            .hover(|d| d.text_color(theme.foreground))
                    })
                    .when_some(segment.tip, |d, tip| {
                        d.tooltip(move |window, cx| super::tooltip(tip).build(window, cx))
                    })
                    .gap_1p5()
                    .child(segment.label)
                    .children(segment.count.map(|count| {
                        gpui::div()
                            .text_color(colors.text_secondary)
                            .child(count.to_string())
                    }))
                    .when_some(self.on_pick.clone(), |d, pick| {
                        d.on_click(move |_, window, cx| {
                            if !selected {
                                pick(segment.value, window, cx);
                            }
                        })
                    })
            }))
    }
}
