//! How large everything in the window is, as a browser zooms a page. One
//! value for all of Butter: the workspace gives it to its window and keeps it
//! in the settings.

use gpui::{
    App, ClickEvent, Global, InteractiveElement as _, IntoElement, ParentElement as _, Role,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use gpui_component::ActiveTheme as _;
use serde::{Deserialize, Serialize};

use crate::actions::{ResetZoom, ZoomIn, ZoomOut};
use crate::{theme, ui};

/// What zooming in and out goes through, in percent.
const STEPS: [u16; 11] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

/// A zoom in percent, within what Butter can be used at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub struct Zoom(u16);

impl Global for Zoom {}

impl Default for Zoom {
    fn default() -> Self {
        Self(100)
    }
}

impl TryFrom<u16> for Zoom {
    type Error = &'static str;

    fn try_from(percent: u16) -> Result<Self, Self::Error> {
        if (STEPS[0]..=STEPS[STEPS.len() - 1]).contains(&percent) {
            Ok(Self(percent))
        } else {
            Err("out of range")
        }
    }
}

impl From<Zoom> for u16 {
    fn from(zoom: Zoom) -> Self {
        zoom.0
    }
}

impl Zoom {
    pub fn factor(self) -> f32 {
        f32::from(self.0) / 100.0
    }

    pub fn label(self) -> String {
        format!("{}%", self.0)
    }

    pub fn is_default(self) -> bool {
        self == Self::default()
    }

    /// The next step up, unless this is the largest.
    pub fn larger(self) -> Option<Self> {
        STEPS.into_iter().find(|step| *step > self.0).map(Self)
    }

    /// The next step down, unless this is the smallest.
    pub fn smaller(self) -> Option<Self> {
        STEPS
            .into_iter()
            .rev()
            .find(|step| *step < self.0)
            .map(Self)
    }
}

/// Makes the commands work wherever the focus is, dialogs included.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &ZoomIn, cx| {
        if let Some(larger) = current(cx).larger() {
            cx.set_global(larger);
        }
    });
    cx.on_action(|_: &ZoomOut, cx| {
        if let Some(smaller) = current(cx).smaller() {
            cx.set_global(smaller);
        }
    });
    cx.on_action(|_: &ResetZoom, cx| cx.set_global(Zoom::default()));
}

pub fn current(cx: &App) -> Zoom {
    cx.try_global::<Zoom>().copied().unwrap_or_default()
}

/// The zoom for the corner of the window, unless it is the usual one. A
/// click resets it.
pub fn indicator(cx: &App) -> Option<impl IntoElement + use<>> {
    let zoom = current(cx);
    if zoom.is_default() {
        return None;
    }
    let theme = cx.theme();
    let colors = theme::colors(cx);
    let (raised, foreground) = (colors.raised, theme.foreground);
    Some(
        div()
            .id("zoom")
            .debug_selector(|| "zoom".to_owned())
            .role(Role::Button)
            .aria_label(format!("Zoom {}", zoom.label()))
            .aria_description("Reset zoom")
            .flex()
            .flex_none()
            .items_center()
            .h(px(21.0))
            .px(px(7.0))
            .rounded(px(5.0))
            .text_size(px(11.5))
            .text_color(colors.text_secondary)
            .cursor_pointer()
            .hover(move |d| d.bg(raised).text_color(foreground))
            .tooltip(|window, cx| {
                ui::tooltip("Reset zoom")
                    .action(&ResetZoom, None)
                    .build(window, cx)
            })
            .on_click(|_: &ClickEvent, window, cx| {
                window.dispatch_action(Box::new(ResetZoom), cx);
            })
            .child(zoom.label()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_lead_from_any_value_and_end() {
        let zoom = |percent| Zoom::try_from(percent).unwrap();
        assert_eq!(zoom(100).larger(), Some(zoom(110)));
        assert_eq!(zoom(100).smaller(), Some(zoom(90)));
        // One written into the settings by hand.
        assert_eq!(zoom(130).larger(), Some(zoom(150)));
        assert_eq!(zoom(130).smaller(), Some(zoom(125)));
        assert_eq!(zoom(200).larger(), None);
        assert_eq!(zoom(50).smaller(), None);
        assert!(Zoom::try_from(49).is_err() && Zoom::try_from(201).is_err());
    }
}
