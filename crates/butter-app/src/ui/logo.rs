//! Butter's logo, rasterised at exactly the pixel size it is drawn at.
//!
//! gpui's `img()` rasterises an SVG once at twice its own size and lets the
//! GPU scale that bitmap to fit, which leaves the small header logo jagged,
//! most of all on a screen at 1x. This renders the SVG at the device size
//! instead, so each pixel is drawn once by the SVG renderer.
//!
//! A theme can bring a logo of its own, as Ilford does.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use gpui::{
    App, DevicePixels, Global, ImageSource, IntoElement, ParsedSvg, RenderImage, RenderOnce,
    Styled as _, SvgSize, Window, img, px, size,
};

use crate::assets;

/// The logo, `size` pixels square.
#[derive(IntoElement)]
pub struct Logo {
    size: f32,
}

/// The logo `size` pixels square.
pub fn logo(size: f32) -> Logo {
    Logo { size }
}

/// The largest size the simpler drawing of a detailed logo is used at.
const SMALL: f32 = 32.0;

/// Which drawing of the logo to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Drawing {
    Butter,
    Ilford,
    IlfordSmall,
}

impl Drawing {
    /// The drawing for the theme named `theme`, at `size` pixels.
    fn of(theme: &str, size: f32) -> Self {
        match theme {
            "Ilford" if size <= SMALL => Self::IlfordSmall,
            "Ilford" => Self::Ilford,
            _ => Self::Butter,
        }
    }

    const fn svg(self) -> &'static [u8] {
        match self {
            Self::Butter => assets::LOGO,
            Self::Ilford => assets::ILFORD_LOGO,
            Self::IlfordSmall => assets::ILFORD_LOGO_SMALL,
        }
    }
}

/// The parsed drawings, and their renderings by side length in device pixels.
#[derive(Default)]
struct Renderings {
    svgs: HashMap<Drawing, ParsedSvg>,
    images: HashMap<(Drawing, i32), Arc<RenderImage>>,
}

impl Global for Renderings {}

/// `drawing` rendered `side` device pixels square, made on first use.
fn rendering(drawing: Drawing, side: i32, cx: &mut App) -> Option<Arc<RenderImage>> {
    if let Some(image) = cx
        .try_global::<Renderings>()
        .and_then(|r| r.images.get(&(drawing, side)))
    {
        return Some(image.clone());
    }
    let renderer = cx.svg_renderer();
    let renderings = cx.default_global::<Renderings>();
    let svg = match renderings.svgs.entry(drawing) {
        Entry::Occupied(parsed) => parsed.into_mut(),
        Entry::Vacant(empty) => empty.insert(renderer.parse_svg(drawing.svg()).ok()?),
    };
    let device = size(DevicePixels(side), DevicePixels(side));
    let image = renderer
        .render_parsed(svg, SvgSize::ExactSize(device))
        .ok()?;
    renderings.images.insert((drawing, side), image.clone());
    Some(image)
}

impl RenderOnce for Logo {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Whole device pixels, so the image maps onto the screen one to one.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a logo is at most a few hundred pixels"
        )]
        let side = (self.size * window.scale_factor()).round() as i32;
        let drawing = Drawing::of(&crate::theme::active_name(cx), self.size);
        let source = match rendering(drawing, side, cx) {
            Some(image) => ImageSource::Render(image),
            // Unreachable with the bundled logos; the asset path still draws it.
            None => ImageSource::from("logo.svg"),
        };
        img(source).size(px(self.size)).flex_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ilford_brings_its_own_logo() {
        assert_eq!(Drawing::of("Butter", 28.0), Drawing::Butter);
        assert_eq!(Drawing::of("Nord", 96.0), Drawing::Butter);
        assert_eq!(Drawing::of("Ilford", 28.0), Drawing::IlfordSmall);
        assert_eq!(Drawing::of("Ilford", 44.0), Drawing::Ilford);
    }

    #[gpui::test]
    fn every_drawing_renders_and_is_kept_apart(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let drawings = [Drawing::Butter, Drawing::Ilford, Drawing::IlfordSmall];
            let images = drawings.map(|drawing| rendering(drawing, 28, cx).unwrap());
            assert!(!Arc::ptr_eq(&images[0], &images[1]));
            for (drawing, image) in drawings.into_iter().zip(images) {
                assert!(Arc::ptr_eq(&image, &rendering(drawing, 28, cx).unwrap()));
            }
        });
    }
}
