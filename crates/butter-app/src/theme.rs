//! Butter's theme: gpui-component's colours for the widgets, plus Butter's
//! own (method badges, variables, statuses, timings) for everything else.
//!
//! A theme file holds a light and a dark variant. The appearance setting picks
//! one, or follows the desktop's preference when set to System.

use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context as _, Result, anyhow};
use butter_core::model::Method;
use gpui::{App, Global, Hsla, Rgba, Window, WindowAppearance};
use gpui_component::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use serde::Deserialize;

use crate::assets::BUTTER_THEME;
use crate::settings::Appearance;

/// Butter's colours beyond gpui-component's, for the active variant.
#[derive(Debug, Clone, Copy)]
#[allow(
    dead_code,
    reason = "the whole palette is loaded; screens still to come use the rest"
)]
pub struct Colors {
    /// Sidebar, header and status bar.
    pub panel: Hsla,
    /// Hovered and pressed surfaces.
    pub raised: Hsla,
    /// Input fields.
    pub field: Hsla,
    pub text_secondary: Hsla,
    /// The selected row.
    pub selected: Hsla,
    /// The accent where it is text or an outline (darker in light mode).
    pub accent_text: Hsla,
    pub method_get: Hsla,
    pub method_post: Hsla,
    pub method_put: Hsla,
    pub method_patch: Hsla,
    pub method_delete: Hsla,
    pub method_other: Hsla,
    pub variable: Hsla,
    pub status_success: Hsla,
    pub status_redirect: Hsla,
    pub status_client_error: Hsla,
    pub status_server_error: Hsla,
    pub timing_dns: Hsla,
    pub timing_connect: Hsla,
    pub timing_tls: Hsla,
    pub timing_wait: Hsla,
    pub timing_download: Hsla,
}

impl Global for Colors {}

impl Colors {
    pub fn method(&self, method: Method) -> Hsla {
        match method {
            Method::Get => self.method_get,
            Method::Post => self.method_post,
            Method::Put => self.method_put,
            Method::Patch => self.method_patch,
            Method::Delete => self.method_delete,
            _ => self.method_other,
        }
    }

    fn from_map(map: &HashMap<String, String>) -> Result<Self> {
        let get = |key: &str| -> Result<Hsla> {
            let hex = map
                .get(key)
                .ok_or_else(|| anyhow!("missing colour \"{key}\""))?;
            let rgba = Rgba::try_from(hex.as_str())
                .map_err(|_| anyhow!("\"{key}\": {hex} is not a colour"))?;
            Ok(rgba.into())
        };
        Ok(Self {
            panel: get("panel")?,
            raised: get("raised")?,
            field: get("field")?,
            text_secondary: get("text_secondary")?,
            selected: get("selected")?,
            accent_text: get("accent_text")?,
            method_get: get("method.get")?,
            method_post: get("method.post")?,
            method_put: get("method.put")?,
            method_patch: get("method.patch")?,
            method_delete: get("method.delete")?,
            method_other: get("method.other")?,
            variable: get("variable")?,
            status_success: get("status.success")?,
            status_redirect: get("status.redirect")?,
            status_client_error: get("status.client_error")?,
            status_server_error: get("status.server_error")?,
            timing_dns: get("timing.dns")?,
            timing_connect: get("timing.connect")?,
            timing_tls: get("timing.tls")?,
            timing_wait: get("timing.wait")?,
            timing_download: get("timing.download")?,
        })
    }
}

/// One variant of a theme: the widget colours and Butter's own.
#[derive(Clone)]
struct Variant {
    config: Rc<ThemeConfig>,
    colors: Colors,
}

/// The light and dark variants of the active theme.
struct Themes {
    light: Variant,
    dark: Variant,
}

impl Global for Themes {}

/// The parts of a theme file gpui-component doesn't read.
#[derive(Deserialize)]
struct ButterParts {
    themes: Vec<ButterPart>,
}

#[derive(Deserialize)]
struct ButterPart {
    mode: ThemeMode,
    butter: HashMap<String, String>,
}

/// Reads a theme file into its light and dark variants.
fn parse(json: &str) -> Result<(Variant, Variant)> {
    let set: ThemeSet = serde_json::from_str(json).context("theme file")?;
    let parts: ButterParts = serde_json::from_str(json).context("theme file")?;
    let variant = |mode: ThemeMode| -> Result<Variant> {
        let config = set
            .themes
            .iter()
            .find(|t| t.mode == mode)
            .ok_or_else(|| anyhow!("no {} variant", mode.name()))?;
        let part = parts
            .themes
            .iter()
            .find(|t| t.mode == mode)
            .ok_or_else(|| anyhow!("no {} variant", mode.name()))?;
        let colors =
            Colors::from_map(&part.butter).with_context(|| format!("{} variant", mode.name()))?;
        Ok(Variant {
            config: Rc::new(config.clone()),
            colors,
        })
    };
    Ok((variant(ThemeMode::Light)?, variant(ThemeMode::Dark)?))
}

/// Installs the Butter theme. Call once, after `gpui_component::init`.
pub fn init(cx: &mut App) -> Result<()> {
    let (light, dark) = parse(BUTTER_THEME)?;
    Theme::update(cx, |theme| {
        theme.light_theme = light.config.clone();
        theme.dark_theme = dark.config.clone();
    });
    cx.set_global(dark.colors);
    cx.set_global(Themes { light, dark });
    Ok(())
}

/// The mode an appearance setting means on a desktop that prefers `system`.
pub fn resolve(appearance: Appearance, system: WindowAppearance) -> ThemeMode {
    match appearance {
        Appearance::System => system.into(),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    }
}

/// Switches every window to the variant `appearance` asks for.
pub fn apply(appearance: Appearance, window: &mut Window, cx: &mut App) {
    let mode = resolve(appearance, window.appearance());
    let colors = {
        let themes = cx.global::<Themes>();
        if mode.is_dark() {
            themes.dark.colors
        } else {
            themes.light.colors
        }
    };
    cx.set_global(colors);
    Theme::change(mode, Some(window), cx);
}

/// Butter's colours for the active variant.
pub fn colors(cx: &App) -> &Colors {
    cx.global::<Colors>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn butter_theme_has_both_variants_with_every_colour() {
        let (light, dark) = parse(BUTTER_THEME).unwrap();
        assert_eq!(light.config.mode, ThemeMode::Light);
        assert_eq!(dark.config.mode, ThemeMode::Dark);
        assert_eq!(light.config.font_family.as_deref(), Some("Inter"));
        assert_eq!(
            dark.config.mono_font_family.as_deref(),
            Some("JetBrains Mono")
        );
        // The accent is the same butter yellow in both.
        let accent = Rgba::try_from("#F5C84C").unwrap();
        assert_eq!(dark.colors.accent_text, Hsla::from(accent));
        assert_ne!(light.colors.accent_text, dark.colors.accent_text);
    }

    #[test]
    fn missing_colour_is_named() {
        let json = BUTTER_THEME.replacen("\"method.patch\"", "\"method.patchy\"", 1);
        let err = format!("{:#}", parse(&json).err().unwrap());
        assert!(err.contains("method.patch"), "{err}");
    }

    #[test]
    fn appearance_resolves_against_the_desktop() {
        use Appearance::*;
        assert_eq!(resolve(System, WindowAppearance::Dark), ThemeMode::Dark);
        assert_eq!(resolve(System, WindowAppearance::Light), ThemeMode::Light);
        assert_eq!(resolve(Light, WindowAppearance::Dark), ThemeMode::Light);
        assert_eq!(resolve(Dark, WindowAppearance::Light), ThemeMode::Dark);
    }
}
