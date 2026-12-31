//! Themes: gpui-component's colours for the widgets, plus Butter's own
//! (method badges, variables, statuses, timings) for everything else.
//!
//! A theme file holds a light and a dark variant. The appearance setting picks
//! one, or follows the desktop's preference when set to System.
//!
//! Butter comes with a few themes, Butter first. More can be added as JSON
//! files in the `themes` folder of Butter's settings folder. Such a file only
//! needs what differs from Butter: everything it leaves out, a whole variant
//! included, is taken from the Butter theme.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, anyhow};
use butter_core::model::Method;
use gpui::{App, FocusHandle, Global, Hsla, Rgba, SharedString, Window, WindowAppearance};
use gpui_component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeSet};
use serde::Deserialize;
use serde_json::Value;

use crate::assets::{BUILT_IN_THEMES, BUTTER_THEME};
use crate::settings::Appearance;

/// The theme used when the settings name none, or one that isn't there.
pub const DEFAULT_THEME: &str = "Butter";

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
                .ok_or_else(|| anyhow!("missing color \"{key}\""))?;
            let rgba = Rgba::try_from(hex.as_str())
                .map_err(|_| anyhow!("\"{key}\": {hex} is not a color"))?;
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

/// The colours a theme's sample is drawn with, in the settings.
#[derive(Debug, Clone, Copy)]
pub struct Preview {
    pub background: Hsla,
    pub panel: Hsla,
    pub border: Hsla,
    pub foreground: Hsla,
    pub secondary: Hsla,
    pub accent: Hsla,
    pub selected: Hsla,
    pub method_get: Hsla,
    pub method_post: Hsla,
    pub string: Hsla,
    pub keyword: Hsla,
}

/// One variant of a theme: the widget colours and Butter's own.
#[derive(Clone)]
struct Variant {
    config: Rc<ThemeConfig>,
    colors: Colors,
    preview: Preview,
}

/// A theme: its name and its light and dark variants.
#[derive(Clone)]
pub struct Family {
    pub name: SharedString,
    /// The file it was read from, for themes of the user's own.
    pub file: Option<PathBuf>,
    light: Variant,
    dark: Variant,
}

impl Family {
    pub fn preview(&self, dark: bool) -> &Preview {
        if dark {
            &self.dark.preview
        } else {
            &self.light.preview
        }
    }

    fn variant(&self, dark: bool) -> &Variant {
        if dark { &self.dark } else { &self.light }
    }
}

/// Every theme there is, and the one in use.
struct Themes {
    families: Vec<Family>,
    active: usize,
    /// Theme files of the user's that couldn't be used.
    problems: Vec<String>,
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
#[cfg(test)]
fn parse(json: &str) -> Result<(Variant, Variant)> {
    let value: Value = serde_json::from_str(json).context("theme file")?;
    parse_value(&value)
}

fn parse_value(value: &Value) -> Result<(Variant, Variant)> {
    let set: ThemeSet = serde_json::from_value(value.clone()).context("theme file")?;
    let parts: ButterParts = serde_json::from_value(value.clone()).context("theme file")?;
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
        let raw = value["themes"]
            .as_array()
            .and_then(|v| v.iter().find(|t| t["mode"] == mode.name()))
            .ok_or_else(|| anyhow!("no {} variant", mode.name()))?;
        let preview =
            preview_of(raw, &colors).with_context(|| format!("{} variant", mode.name()))?;
        Ok(Variant {
            config: Rc::new(config.clone()),
            colors,
            preview,
        })
    };
    Ok((variant(ThemeMode::Light)?, variant(ThemeMode::Dark)?))
}

/// The colours of a variant's sample, from the variant as written.
fn preview_of(raw: &Value, colors: &Colors) -> Result<Preview> {
    let colour = |path: &[&str]| -> Result<Hsla> {
        let mut at = raw;
        for key in path {
            at = &at[*key];
        }
        let hex = at
            .as_str()
            .ok_or_else(|| anyhow!("missing color \"{}\"", path.join(".")))?;
        let rgba = Rgba::try_from(hex)
            .map_err(|_| anyhow!("\"{}\": {hex} is not a color", path.join(".")))?;
        Ok(rgba.into())
    };
    Ok(Preview {
        background: colour(&["colors", "background"])?,
        panel: colors.panel,
        border: colour(&["colors", "border"])?,
        foreground: colour(&["colors", "foreground"])?,
        secondary: colors.text_secondary,
        accent: colour(&["colors", "primary.background"])?,
        selected: colors.selected,
        method_get: colors.method_get,
        method_post: colors.method_post,
        string: colour(&["highlight", "syntax", "string", "color"])?,
        keyword: colour(&["highlight", "syntax", "keyword", "color"])?,
    })
}

/// `over` laid over `base`: objects are merged key by key, anything else in
/// `over` replaces what `base` has.
fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                match base.get_mut(key) {
                    Some(old) => merge(old, value),
                    None => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (base, over) => *base = over.clone(),
    }
}

/// A theme from its file, with what the file leaves out taken from `base`
/// (the Butter theme): colours, settings and whole variants.
fn family(json: &str, base: &Value, file: Option<PathBuf>) -> Result<Family> {
    let value: Value = serde_json::from_str(json)?;
    let name = value["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| anyhow!("the theme has no \"name\""))?
        .to_owned();
    let own = value["themes"].as_array().cloned().unwrap_or_default();
    let mut themes = Vec::new();
    for mode in ["light", "dark"] {
        let mut variant = base["themes"]
            .as_array()
            .and_then(|v| v.iter().find(|t| t["mode"] == mode))
            .cloned()
            .ok_or_else(|| anyhow!("the base theme has no {mode} variant"))?;
        variant["name"] = Value::from(format!(
            "{name} {}",
            if mode == "dark" { "Dark" } else { "Light" }
        ));
        variant["is_default"] = Value::Bool(false);
        if let Some(over) = own.iter().find(|t| t["mode"] == mode) {
            merge(&mut variant, over);
        }
        themes.push(variant);
    }
    let merged = serde_json::json!({ "name": name, "themes": themes });
    let (light, dark) = parse_value(&merged)?;
    Ok(Family {
        name: name.into(),
        file,
        light,
        dark,
    })
}

/// Installs the built-in themes, with Butter in use. Call once, after
/// `gpui_component::init`.
pub fn init(cx: &mut App) -> Result<()> {
    let base: Value = serde_json::from_str(BUTTER_THEME).context("the Butter theme")?;
    let families = BUILT_IN_THEMES
        .iter()
        .map(|json| family(json, &base, None))
        .collect::<Result<Vec<_>>>()?;
    let butter = &families[0];
    Theme::update(cx, |theme| {
        theme.light_theme = butter.light.config.clone();
        theme.dark_theme = butter.dark.config.clone();
    });
    cx.set_global(butter.dark.colors);
    cx.set_global(Themes {
        families,
        active: 0,
        problems: Vec::new(),
    });
    Ok(())
}

/// The user's own themes folder.
pub fn user_dir() -> Option<PathBuf> {
    crate::paths::config_dir().map(|d| d.join("themes"))
}

/// Reads the themes in `dir` (the user's own), replacing any read before.
/// A file that can't be used is noted, and the rest still load.
pub fn load_user_themes(dir: &Path, cx: &mut App) {
    let base: Value = match serde_json::from_str(BUTTER_THEME) {
        Ok(base) => base,
        Err(_) => return,
    };
    let active = active_name(cx);
    let mut files: Vec<PathBuf> = fs::read_dir(dir).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "json") && p.is_file())
            .collect()
    });
    files.sort();
    let themes = cx.global_mut::<Themes>();
    themes.families.retain(|f| f.file.is_none());
    themes.problems.clear();
    for file in files {
        let shown = file
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let result = fs::read_to_string(&file)
            .map_err(anyhow::Error::from)
            .and_then(|json| family(&json, &base, Some(file.clone())));
        match result {
            Ok(family) => {
                let taken = themes
                    .families
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case(&family.name));
                if taken {
                    themes.problems.push(format!(
                        "{shown}: there is already a theme named “{}”",
                        family.name
                    ));
                } else {
                    themes.families.push(family);
                }
            }
            Err(err) => themes.problems.push(format!("{shown}: {err:#}")),
        }
    }
    // The theme in use may have moved, or be gone.
    themes.active = themes
        .families
        .iter()
        .position(|f| f.name == active)
        .unwrap_or(0);
}

/// Every theme, built-in ones first.
pub fn families(cx: &App) -> &[Family] {
    &cx.global::<Themes>().families
}

/// Theme files of the user's that couldn't be used, with why.
pub fn problems(cx: &App) -> &[String] {
    &cx.global::<Themes>().problems
}

/// The name of the theme in use.
pub fn active_name(cx: &App) -> SharedString {
    let themes = cx.global::<Themes>();
    themes.families[themes.active].name.clone()
}

/// Puts the theme named `name` (letter case ignored) in use; call
/// [`apply`] after. Returns false, changing nothing, when there is none.
pub fn select(name: &str, cx: &mut App) -> bool {
    let themes = cx.global::<Themes>();
    let Some(ix) = themes
        .families
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case(name))
    else {
        return false;
    };
    let (light, dark) = {
        let family = &themes.families[ix];
        (family.light.config.clone(), family.dark.config.clone())
    };
    cx.global_mut::<Themes>().active = ix;
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    true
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
        themes.families[themes.active]
            .variant(mode.is_dark())
            .colors
    };
    cx.set_global(colors);
    Theme::change(mode, Some(window), cx);
    // A focused field shows a 1px border in the ring colour, and a button or
    // row a 1px line, never the 3px translucent band drawn outside the edge.
    let theme = Theme::global_mut(cx);
    theme.focus_ring = false;
    // Dialogs fade in and settle, and fade out, at Butter's pace.
    theme.motion.duration_normal = crate::ui::motion::DIALOG;
}

/// Butter's colours for the active variant.
pub fn colors(cx: &App) -> &Colors {
    cx.global::<Colors>()
}

/// How much of the ring's colour deepens the row the keyboard is on.
const KEYBOARD_ROW: f32 = 0.1;
/// How much of the selected colour a row has while its list isn't in use,
/// in light and dark, where less of it is hard to see.
const RESTING_ROW: (f32, f32) = (0.55, 0.8);

/// The fill of a selected row. It is pale while something else has the
/// focus, and deepest on the row the arrow keys act on, which needs no
/// outline then. `keyboard` is whether the list has keyboard focus, and
/// `here` whether the keys act on this row.
pub fn selected_row(here: bool, keyboard: bool, cx: &App) -> Hsla {
    let (selected, ring) = (colors(cx).selected, cx.theme().ring);
    match (keyboard, here) {
        (true, true) => selected.blend(ring.opacity(KEYBOARD_ROW)),
        (true, false) => selected,
        (false, _) if cx.theme().mode.is_dark() => selected.opacity(RESTING_ROW.1),
        (false, _) => selected.opacity(RESTING_ROW.0),
    }
}

/// Whether the list with this focus is being used with the keyboard.
pub fn in_use(focus: &FocusHandle, window: &Window) -> bool {
    window.last_input_was_keyboard() && focus.is_focused(window)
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

    fn butter_base() -> Value {
        serde_json::from_str(BUTTER_THEME).unwrap()
    }

    #[test]
    fn every_built_in_theme_loads_with_its_own_name() {
        let base = butter_base();
        let names: Vec<String> = BUILT_IN_THEMES
            .iter()
            .map(|json| family(json, &base, None).unwrap().name.to_string())
            .collect();
        assert_eq!(
            names,
            [
                "Butter",
                "Slate",
                "Sage",
                "Plum",
                "Clay",
                "Rose",
                "Tide",
                "Ink",
                "Nord",
                "Gruvbox",
                "Catppuccin",
                "Ilford"
            ]
        );
    }

    /// WCAG contrast ratio between two `#RRGGBB` colours.
    fn contrast(a: &str, b: &str) -> f32 {
        fn luminance(hex: &str) -> f32 {
            let c = Rgba::try_from(hex).unwrap();
            let linear = |v: f32| {
                if v <= 0.040_45 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn menu_highlight_stands_out_from_the_menu() {
        // Menus draw the hovered and keyboard-chosen item in `accent`.
        for json in BUILT_IN_THEMES {
            let theme: Value = serde_json::from_str(json).unwrap();
            for variant in theme["themes"].as_array().unwrap() {
                let colors = &variant["colors"];
                let menu = colors["popover.background"].as_str().unwrap();
                let item = colors["accent.background"].as_str().unwrap();
                let ratio = contrast(menu, item);
                assert!(
                    ratio >= 1.2,
                    "{} {}: menu highlight {item} on {menu} is {ratio:.2}:1",
                    theme["name"],
                    variant["mode"],
                );
            }
        }
    }

    #[test]
    fn the_row_the_keyboard_is_on_stands_out_and_stays_readable() {
        let rgb = |hex: &str| gpui::Rgba::try_from(hex).unwrap();
        let over = |top: gpui::Rgba, below: gpui::Rgba, part: f32| gpui::Rgba {
            r: top.r * part + below.r * (1.0 - part),
            g: top.g * part + below.g * (1.0 - part),
            b: top.b * part + below.b * (1.0 - part),
            a: 1.0,
        };
        let hex = |c: gpui::Rgba| {
            // gpui packs a color as 0xRRGGBBAA.
            format!("#{:06x}", u32::from(c) >> 8)
        };
        for json in BUILT_IN_THEMES {
            let theme: Value = serde_json::from_str(json).unwrap();
            for variant in theme["themes"].as_array().unwrap() {
                let name = format!("{} {}", theme["name"], variant["mode"]);
                let ours = &variant["butter"];
                let color = |value: &Value| rgb(value.as_str().unwrap());
                let row = over(
                    color(&variant["colors"]["ring"]),
                    color(&ours["selected"]),
                    KEYBOARD_ROW,
                );
                let panel = ours["panel"].as_str().unwrap();
                let ratio = contrast(&hex(row), panel);
                assert!(
                    ratio >= 1.25,
                    "{name}: the row is {ratio:.2}:1 on its panel"
                );
                // A method's badge, as `ui::badge` draws it.
                let tint = if variant["mode"] == "dark" {
                    0.16
                } else {
                    0.12
                };
                for method in ["get", "post", "put", "patch", "delete", "other"] {
                    let text = color(&ours[format!("method.{method}")]);
                    let ratio = contrast(&hex(text), &hex(over(text, row, tint)));
                    assert!(ratio >= 3.0, "{name}: {method} is {ratio:.2}:1 on the row");
                }
            }
        }
    }

    #[test]
    fn focus_border_is_solid_and_visible() {
        // Focus is a single 1px border in `ring`, so it can't lean on
        // transparency and has to stand out from the window on its own.
        for json in BUILT_IN_THEMES {
            let theme: Value = serde_json::from_str(json).unwrap();
            for variant in theme["themes"].as_array().unwrap() {
                let colors = &variant["colors"];
                let ring = colors["ring"].as_str().unwrap();
                let window = colors["background"].as_str().unwrap();
                assert_eq!(
                    ring.len(),
                    7,
                    "{} {}: ring {ring} has an alpha channel",
                    theme["name"],
                    variant["mode"],
                );
                let ratio = contrast(ring, window);
                assert!(
                    ratio >= 3.0,
                    "{} {}: focus border {ring} on {window} is {ratio:.2}:1",
                    theme["name"],
                    variant["mode"],
                );
            }
        }
    }

    #[gpui::test]
    fn applying_a_theme_drops_the_wide_focus_ring(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            init(cx).unwrap();
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            apply(Appearance::Dark, window, cx);
            gpui::Empty
        });
        cx.update(|_, cx| assert!(!gpui_component::ActiveTheme::theme(cx).focus_ring));
    }

    #[test]
    fn a_user_theme_needs_only_what_differs() {
        let json = r##"{
            "name": "Harbour",
            "themes": [{ "mode": "dark", "colors": { "primary.background": "#3FA9F5" } }]
        }"##;
        let base = butter_base();
        let theme = family(json, &base, Some(PathBuf::from("harbour.json"))).unwrap();
        let butter = family(BUTTER_THEME, &base, None).unwrap();
        let blue: Hsla = Rgba::try_from("#3FA9F5").unwrap().into();
        assert_eq!(theme.preview(true).accent, blue);
        // Everything else, the light variant included, is Butter's.
        assert_eq!(
            theme.preview(true).background,
            butter.preview(true).background
        );
        assert_eq!(theme.preview(false).accent, butter.preview(false).accent);
        assert_eq!(theme.dark.config.name.as_ref(), "Harbour Dark");
    }

    #[test]
    fn a_user_theme_without_a_name_is_refused() {
        let err = family(r#"{ "themes": [] }"#, &butter_base(), None)
            .err()
            .unwrap();
        assert!(err.to_string().contains("name"), "{err}");
        let err = family(
            r#"{ "name": "X", "themes": [{ "mode": "dark", "colors": { "border": "blue" } }] }"#,
            &butter_base(),
            None,
        );
        assert!(err.is_err());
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
