//! Butter's logo, rasterised at exactly the pixel size it is drawn at.
//!
//! gpui's `img()` rasterises an SVG once at twice its own size and lets the
//! GPU scale that bitmap to fit, which leaves the small header logo jagged,
//! most of all on a screen at 1x. This renders the SVG at the device size
//! instead, so each pixel is drawn once by the SVG renderer.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, DevicePixels, Global, ImageSource, IntoElement, ParsedSvg, RenderImage, RenderOnce,
    Styled as _, SvgSize, Window, img, px, size,
};

/// The logo, `size` pixels square.
#[derive(IntoElement)]
pub struct Logo {
    size: f32,
}

/// The logo `size` pixels square.
pub fn logo(size: f32) -> Logo {
    Logo { size }
}

/// The parsed logo and its renderings, by side length in device pixels.
#[derive(Default)]
struct Renderings {
    svg: Option<ParsedSvg>,
    images: HashMap<i32, Arc<RenderImage>>,
}

impl Global for Renderings {}

/// The logo rendered `side` device pixels square, made on first use.
fn rendering(side: i32, cx: &mut App) -> Option<Arc<RenderImage>> {
    if let Some(image) = cx
        .try_global::<Renderings>()
        .and_then(|r| r.images.get(&side))
    {
        return Some(image.clone());
    }
    let renderer = cx.svg_renderer();
    let renderings = cx.default_global::<Renderings>();
    if renderings.svg.is_none() {
        renderings.svg = renderer.parse_svg(crate::assets::LOGO).ok();
    }
    let svg = renderings.svg.as_ref()?;
    let device = size(DevicePixels(side), DevicePixels(side));
    let image = renderer
        .render_parsed(svg, SvgSize::ExactSize(device))
        .ok()?;
    renderings.images.insert(side, image.clone());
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
        let source = match rendering(side, cx) {
            Some(image) => ImageSource::Render(image),
            // Unreachable with the bundled logo; the asset path still draws it.
            None => ImageSource::from("logo.svg"),
        };
        img(source).size(px(self.size)).flex_none()
    }
}
