//! The colours environments are told apart by: reading them, the square that
//! marks an environment wherever it is listed, and the picker.
//!
//! The marker is a square because a round dot means unsaved changes. Names
//! keep the usual text colour beside it, so any colour can be chosen without
//! making them hard to read.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, BoxShadow, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render, Rgba, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, Toggled, Window, div, hsla,
    linear_color_stop, linear_gradient, point, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::theme;
use crate::ui;

/// The colours offered first. Butter yellow isn't one: it marks what is
/// selected, and the main button.
const PRESETS: [(&str, &str); 9] = [
    ("Red", "#CE4F3B"),
    ("Orange", "#C77A0F"),
    ("Green", "#2E8A54"),
    ("Teal", "#1F8A8C"),
    ("Blue", "#346AB2"),
    ("Indigo", "#5B5FC7"),
    ("Purple", "#8D44B2"),
    ("Pink", "#B83D7F"),
    ("Gray", "#7A7670"),
];

/// Swatches in a row of the picker, "No color" included.
const COLUMNS: usize = 5;
const SWATCH_WIDTH: f32 = 38.0;
const SWATCH_HEIGHT: f32 = 32.0;
const SWATCH_GAP: f32 = 6.0;
/// The picker's width: five swatches and the gaps between them.
const WIDTH: f32 = 5.0 * SWATCH_WIDTH + 4.0 * SWATCH_GAP;

/// The colour `text` stands for, such as `#CE4F3B`; `None` when it isn't
/// one Butter can show. Transparency is ignored.
pub fn parse(text: &str) -> Option<Hsla> {
    let digits = text.trim().strip_prefix('#')?;
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut color = Rgba::try_from(format!("#{digits}").as_str()).ok()?;
    color.a = 1.0;
    Some(color.into())
}

/// The colour of `environment`, when it has one Butter can show.
pub fn of(environment: &butter_core::model::Environment) -> Option<Hsla> {
    environment.color.as_deref().and_then(parse)
}

/// `color` as it is written in a file.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "each part is within 0 to 255"
)]
fn hex(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    let part = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02X}{:02X}{:02X}",
        part(rgba.r),
        part(rgba.g),
        part(rgba.b)
    )
}

/// The colour the slider gives for a hue in degrees: as strong and as light
/// as the presets are.
fn from_hue(degrees: f32) -> Hsla {
    hsla(degrees / 360.0, 0.5, 0.48, 1.0)
}

/// The square that marks an environment: filled with its colour, or an empty
/// outline when it has none.
pub fn marker(color: Option<Hsla>, cx: &App) -> Icon {
    let (path, color) = match color {
        Some(color) => ("icons/environment.svg", color),
        None => (
            "icons/environment-none.svg",
            theme::colors(cx).text_secondary.opacity(0.7),
        ),
    };
    Icon::empty().path(path).text_color(color)
}

/// The lock shown for a protected environment: open while it is unlocked.
pub fn protection(session: &crate::session::Session, environment: &str) -> Option<Icon> {
    session.is_protected(environment).then(|| {
        Icon::empty().path(if session.is_locked(environment) {
            "icons/lock.svg"
        } else {
            "icons/lock-open.svg"
        })
    })
}

/// The fill and border of the header's button while an environment with
/// `color` is chosen.
pub fn tint(color: Hsla, cx: &App) -> (Hsla, Hsla) {
    let panel = theme::colors(cx).panel;
    (
        panel.blend(color.opacity(0.2)),
        panel.blend(color.opacity(0.5)),
    )
}

/// The colour in the picker changed.
pub struct ColorPicked {
    /// As it is to be written; `None` for no colour.
    pub color: Option<String>,
    /// False while the slider is still being dragged.
    pub done: bool,
}

pub struct ColorPicker {
    color: Option<String>,
    hue: Entity<SliderState>,
    hex: Entity<InputState>,
    /// The text can't be the start of a colour.
    invalid: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ColorPicked> for ColorPicker {}

impl ColorPicker {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hue = cx.new(|_| SliderState::new().min(0.0).max(359.0).step(1.0));
        let hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        let subscriptions = vec![
            cx.subscribe_in(&hue, window, |this, _, event, window, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(value) => (value, false),
                    SliderEvent::Release(value) => (value, true),
                };
                let color = hex(from_hue(value.end()));
                this.color = Some(color);
                this.fill_hex(window, cx);
                this.picked(done, cx);
            }),
            cx.subscribe_in(
                &hex_input,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::Change => this.typed(false, window, cx),
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.typed(true, window, cx);
                    }
                    InputEvent::Focus => {}
                },
            ),
        ];
        Self {
            color: None,
            hue,
            hex: hex_input,
            invalid: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows `color` as the current one.
    pub fn show(&mut self, color: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.color = color.map(str::to_owned);
        self.fill_hue(window, cx);
        self.fill_hex(window, cx);
        cx.notify();
    }

    fn picked(&mut self, done: bool, cx: &mut Context<Self>) {
        cx.emit(ColorPicked {
            color: self.color.clone(),
            done,
        });
        cx.notify();
    }

    fn choose(&mut self, color: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.show(color, window, cx);
        self.picked(true, cx);
    }

    /// The hex field changed, or was left (`leaving`). Six digits are taken
    /// as soon as they are there; three only on leaving, as they may be the
    /// start of six. Text that isn't a colour gives way to the current one.
    fn typed(&mut self, leaving: bool, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.hex.read(cx).value().trim().to_owned();
        let digits = text.strip_prefix('#').unwrap_or(&text);
        self.invalid = digits.len() > 6 || !digits.chars().all(|c| c.is_ascii_hexdigit());
        let whole = digits.len() == 6 || (leaving && digits.len() == 3);
        let color = (whole && !self.invalid)
            .then(|| parse(&format!("#{digits}")))
            .flatten()
            .map(hex);
        if let Some(color) = color
            && !self
                .color
                .as_ref()
                .is_some_and(|c| c.eq_ignore_ascii_case(&color))
        {
            self.color = Some(color);
            self.fill_hue(window, cx);
            self.picked(true, cx);
        }
        if leaving {
            self.fill_hex(window, cx);
        }
        cx.notify();
    }

    fn fill_hue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let degrees = self
            .color
            .as_deref()
            .and_then(parse)
            .map_or(0.0, |c| (c.h * 360.0).min(359.0));
        self.hue
            .update(cx, |hue, cx| hue.set_value(degrees, window, cx));
    }

    fn fill_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.invalid = false;
        let text = self.color.clone().unwrap_or_default();
        if self.hex.read(cx).value() != text.as_str() {
            self.hex
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    fn render_swatch(
        &self,
        preset: Option<(&'static str, &'static str)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let name = preset.map_or("No color", |(name, _)| name);
        let value = preset.map(|(_, value)| value);
        let selected = match (value, &self.color) {
            (Some(value), Some(color)) => color.eq_ignore_ascii_case(value),
            (None, None) => true,
            _ => false,
        };
        let ring = |color: Hsla, width: f32| BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(width),
            inset: false,
        };
        div()
            .id(name)
            .debug_selector(|| format!("env-color-{name}"))
            .role(Role::RadioButton)
            .aria_label(name)
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .tab_index(0)
            .w(px(SWATCH_WIDTH))
            .h(px(SWATCH_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .focus_visible(|d| d.border_color(theme.foreground))
            .map(|d| match value.and_then(parse) {
                Some(color) => d.bg(color).hover(|d| d.opacity(0.85)),
                None => d
                    .bg(theme::colors(cx).field)
                    .border_color(theme.border)
                    .hover(|d| d.border_color(theme.muted_foreground))
                    .child(
                        Icon::new(IconName::Close)
                            .size(px(14.0))
                            .text_color(theme::colors(cx).text_secondary),
                    ),
            })
            .when(selected, |d| {
                d.shadow(vec![ring(theme.foreground, 3.5), ring(theme.popover, 2.0)])
            })
            .tooltip(move |window, cx| ui::tooltip(name).build(window, cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.choose(value, window, cx);
            }))
    }

    /// The slider over a strip of the hues it gives.
    fn render_hue(&self, cx: &App) -> impl IntoElement {
        const PARTS: u8 = 6;
        let strip = (0..PARTS).map(|i| {
            let at = |i: u8| from_hue(f32::from(i) * 360.0 / f32::from(PARTS));
            div()
                .flex_1()
                .h_full()
                .bg(linear_gradient(
                    90.0,
                    linear_color_stop(at(i), 0.0),
                    linear_color_stop(at(i + 1), 1.0),
                ))
                .when(i == 0, gpui::Styled::rounded_l_full)
                .when(i + 1 == PARTS, gpui::Styled::rounded_r_full)
        });
        div()
            .debug_selector(|| "env-color-hue".to_owned())
            .relative()
            .w_full()
            .child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .child(h_flex().w_full().h(px(8.0)).children(strip)),
            )
            // The strip is the track, so the slider's own isn't drawn.
            .child(
                Slider::new(&self.hue)
                    .accessibility_label("Hue")
                    .bg(gpui::transparent_black())
                    .text_color(cx.theme().foreground),
            )
    }
}

impl Focusable for ColorPicker {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ColorPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let swatches: Vec<_> = std::iter::once(None)
            .chain(PRESETS.map(Some))
            .map(|preset| self.render_swatch(preset, cx).into_any_element())
            .collect();
        debug_assert_eq!(swatches.len() % COLUMNS, 0);
        v_flex()
            .id("env-color-picker")
            .track_focus(&self.focus)
            .w(px(WIDTH))
            .gap_2p5()
            .child(
                h_flex()
                    .id("env-colors")
                    .role(Role::RadioGroup)
                    .aria_label("Color")
                    .flex_wrap()
                    .gap(px(SWATCH_GAP))
                    .children(swatches),
            )
            .child(self.render_hue(cx))
            .child(ui::input(&self.hex).small().mono().error(self.invalid))
    }
}

#[cfg(test)]
impl ColorPicker {
    pub fn hex_input(&self) -> Entity<InputState> {
        self.hex.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_read_and_write_the_same() {
        for (_, value) in PRESETS {
            assert_eq!(hex(parse(value).unwrap()), value);
        }
        assert_eq!(hex(parse("#abc").unwrap()), "#AABBCC");
        assert_eq!(hex(parse(" #ce4f3b80 ").unwrap()), "#CE4F3B");
        for bad in ["", "#", "red", "CE4F3B", "#CE4F3", "#GGGGGG", "#éé"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_slider_gives_the_hue_it_shows() {
        for degrees in [0.0, 45.0, 180.0, 300.0] {
            let color = parse(&hex(from_hue(degrees))).unwrap();
            assert!((color.h * 360.0 - degrees).abs() < 1.5, "{degrees}");
        }
    }
}
