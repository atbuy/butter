//! Everything the app shows that isn't code: fonts, icons, the logo and the
//! themes, all compiled into the binary. Butter never loads fonts or assets
//! from the network, and doesn't depend on what the system has installed.

use std::borrow::Cow;

use anyhow::Result;
use gpui::{App, AssetSource, SharedString};

/// The Butter theme family, in gpui-component's theme format plus Butter's
/// own colours under `butter`.
pub const BUTTER_THEME: &str = include_str!("../assets/themes/butter.json");

/// The themes that come with Butter, Butter first.
pub const BUILT_IN_THEMES: &[&str] = &[
    BUTTER_THEME,
    include_str!("../assets/themes/slate.json"),
    include_str!("../assets/themes/sage.json"),
    include_str!("../assets/themes/plum.json"),
    include_str!("../assets/themes/clay.json"),
    include_str!("../assets/themes/rose.json"),
    include_str!("../assets/themes/tide.json"),
    include_str!("../assets/themes/ink.json"),
    include_str!("../assets/themes/nord.json"),
    include_str!("../assets/themes/gruvbox.json"),
    include_str!("../assets/themes/catppuccin.json"),
    include_str!("../assets/themes/ilford.json"),
];

/// The UI font and the code font.
const FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/inter/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/inter/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/inter/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/inter/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Medium.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Bold.ttf"),
];

/// The logo, which [`crate::ui::logo`] draws.
pub const LOGO: &[u8] = include_bytes!("../assets/logo.svg");

/// The logo while the Ilford theme is in use: a pug, tongue out.
pub const ILFORD_LOGO: &[u8] = include_bytes!("../assets/logo-ilford.svg");

/// The same pug with fewer lines and bigger eyes, for the header.
pub const ILFORD_LOGO_SMALL: &[u8] = include_bytes!("../assets/logo-ilford-small.svg");

/// Butter's own files, by the path the UI asks for.
const FILES: &[(&str, &[u8])] = &[
    ("logo.svg", LOGO),
    (
        "icons/chart-gantt.svg",
        include_bytes!("../assets/icons/chart-gantt.svg"),
    ),
    ("icons/ban.svg", include_bytes!("../assets/icons/ban.svg")),
    ("icons/bot.svg", include_bytes!("../assets/icons/bot.svg")),
    ("icons/diff.svg", include_bytes!("../assets/icons/diff.svg")),
    (
        "icons/git-branch.svg",
        include_bytes!("../assets/icons/git-branch.svg"),
    ),
    (
        "icons/git-commit-horizontal.svg",
        include_bytes!("../assets/icons/git-commit-horizontal.svg"),
    ),
    (
        "icons/sun-moon.svg",
        include_bytes!("../assets/icons/sun-moon.svg"),
    ),
    (
        "icons/folder-plus.svg",
        include_bytes!("../assets/icons/folder-plus.svg"),
    ),
    (
        "icons/bookmark.svg",
        include_bytes!("../assets/icons/bookmark.svg"),
    ),
    (
        "icons/pencil.svg",
        include_bytes!("../assets/icons/pencil.svg"),
    ),
    (
        "icons/trash.svg",
        include_bytes!("../assets/icons/trash.svg"),
    ),
    (
        "icons/environment.svg",
        include_bytes!("../assets/icons/environment.svg"),
    ),
    (
        "icons/environment-none.svg",
        include_bytes!("../assets/icons/environment-none.svg"),
    ),
    ("icons/play.svg", include_bytes!("../assets/icons/play.svg")),
    (
        "icons/square.svg",
        include_bytes!("../assets/icons/square.svg"),
    ),
    (
        "icons/circle-check.svg",
        include_bytes!("../assets/icons/circle-check.svg"),
    ),
    (
        "icons/circle-x.svg",
        include_bytes!("../assets/icons/circle-x.svg"),
    ),
    (
        "icons/circle-minus.svg",
        include_bytes!("../assets/icons/circle-minus.svg"),
    ),
    (
        "icons/circle-dashed.svg",
        include_bytes!("../assets/icons/circle-dashed.svg"),
    ),
    (
        "icons/loader-circle.svg",
        include_bytes!("../assets/icons/loader-circle.svg"),
    ),
    (
        "icons/file-spreadsheet.svg",
        include_bytes!("../assets/icons/file-spreadsheet.svg"),
    ),
    (
        "icons/list-restart.svg",
        include_bytes!("../assets/icons/list-restart.svg"),
    ),
    (
        "icons/history.svg",
        include_bytes!("../assets/icons/history.svg"),
    ),
    (
        "icons/download.svg",
        include_bytes!("../assets/icons/download.svg"),
    ),
    (
        "icons/upload.svg",
        include_bytes!("../assets/icons/upload.svg"),
    ),
    (
        "icons/file-code.svg",
        include_bytes!("../assets/icons/file-code.svg"),
    ),
    (
        "icons/unlink.svg",
        include_bytes!("../assets/icons/unlink.svg"),
    ),
    (
        "icons/arrow-left-right.svg",
        include_bytes!("../assets/icons/arrow-left-right.svg"),
    ),
    (
        "icons/external-link.svg",
        include_bytes!("../assets/icons/external-link.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../assets/icons/search.svg"),
    ),
    (
        "icons/chevron-up.svg",
        include_bytes!("../assets/icons/chevron-up.svg"),
    ),
    (
        "icons/chevron-down.svg",
        include_bytes!("../assets/icons/chevron-down.svg"),
    ),
    (
        "icons/palette.svg",
        include_bytes!("../assets/icons/palette.svg"),
    ),
    (
        "icons/panel-top.svg",
        include_bytes!("../assets/icons/panel-top.svg"),
    ),
    (
        "icons/keyboard.svg",
        include_bytes!("../assets/icons/keyboard.svg"),
    ),
    ("icons/code.svg", include_bytes!("../assets/icons/code.svg")),
    (
        "icons/refresh-cw.svg",
        include_bytes!("../assets/icons/refresh-cw.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
    (
        "icons/rotate-ccw.svg",
        include_bytes!("../assets/icons/rotate-ccw.svg"),
    ),
    ("icons/lock.svg", include_bytes!("../assets/icons/lock.svg")),
    (
        "icons/lock-open.svg",
        include_bytes!("../assets/icons/lock-open.svg"),
    ),
    (
        "icons/columns-3.svg",
        include_bytes!("../assets/icons/columns-3.svg"),
    ),
    (
        "icons/settings-2.svg",
        include_bytes!("../assets/icons/settings-2.svg"),
    ),
];

/// Butter's files first, then the icons gpui-component's widgets use.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match FILES.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(bytes))),
            None => gpui_kit_assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names: Vec<SharedString> = FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect();
        names.extend(gpui_kit_assets::Assets.list(path)?);
        Ok(names)
    }
}

/// Registers the bundled fonts, so the UI and code fonts the themes name
/// resolve to these files whatever the system has installed.
pub fn load_fonts(cx: &App) -> Result<()> {
    cx.text_system()
        .add_fonts(FONTS.iter().map(|font| Cow::Borrowed(*font)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_files_are_served() {
        for (name, _) in FILES {
            let bytes = Assets.load(name).unwrap().unwrap();
            assert!(
                bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml"),
                "{name}"
            );
        }
    }

    #[test]
    fn every_icon_file_is_served() {
        use std::path::Path;

        let icons = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons");
        for file in std::fs::read_dir(icons).unwrap() {
            let name = file.unwrap().file_name();
            let path = format!("icons/{}", name.to_str().unwrap());
            // Their licence is there too.
            let icon = Path::new(&path).extension().is_some_and(|e| e == "svg");
            assert!(
                !icon || FILES.iter().any(|(name, _)| *name == path),
                "{path}"
            );
        }
    }

    #[test]
    fn component_icons_come_from_the_icon_bundle() {
        assert!(Assets.load("icons/chevron-down.svg").unwrap().is_some());
    }

    #[test]
    fn fonts_are_truetype() {
        for font in FONTS {
            assert_eq!(&font[..4], &[0, 1, 0, 0]);
        }
    }
}
