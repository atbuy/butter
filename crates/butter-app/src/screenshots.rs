//! Screenshots of Butter's controls, rendered headless with the real GPU
//! renderer and fonts, for reviewing visual changes side by side.
//!
//! Not part of the normal test run. Render them with
//! `cargo test -p butter-app screenshots -- --ignored`; the PNGs land in
//! `target/screenshots`, or in `BUTTER_SCREENSHOTS` when that is set.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AppContext as _, Context, HeadlessAppContext, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, px, size,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::settings::Appearance;
use crate::ui::{self, Inactive as _};

/// Every kind of button and dropdown trigger the app uses, in a row each.
struct Gallery {
    url: gpui::Entity<InputState>,
}

impl Render for Gallery {
    #[allow(clippy::too_many_lines, reason = "one row for each kind of control")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let row = |name: &'static str| {
            h_flex().gap_3().child(
                div()
                    .w(px(150.0))
                    .text_size(px(12.0))
                    .text_color(theme.muted_foreground)
                    .child(name),
            )
        };
        v_flex()
            .size_full()
            .p_5()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(13.0))
            .child(
                row("URL bar")
                    .child(
                        ui::button("method")
                            .outline()
                            .w(px(96.0))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .font_bold()
                                    .text_size(px(12.5))
                                    .text_color(crate::theme::colors(cx).method_get)
                                    .child("GET"),
                            )
                            .dropdown_caret(true),
                    )
                    .child(div().w(px(320.0)).child(Input::new(&self.url)))
                    .child(
                        ui::button("copy")
                            .ghost()
                            .icon(IconName::Copy)
                            .dropdown_caret(true),
                    )
                    .child(ui::button("send").primary().w(px(84.0)).label("Send")),
            )
            .child(
                row("Small triggers")
                    .child(
                        ui::button("body")
                            .outline()
                            .small()
                            .label("JSON")
                            .dropdown_caret(true),
                    )
                    .child(
                        ui::button("auth")
                            .outline()
                            .small()
                            .label("Bearer token")
                            .dropdown_caret(true),
                    )
                    .child(
                        ui::button("operator")
                            .ghost()
                            .small()
                            .w(px(110.0))
                            .child(
                                div()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.5))
                                    .child("equals"),
                            )
                            .dropdown_caret(true),
                    )
                    .child(
                        ui::button("environment")
                            .ghost()
                            .small()
                            .child("Staging")
                            .dropdown_caret(true),
                    ),
            )
            .child(
                row("Medium")
                    .child(ui::button("m-default").label("Cancel"))
                    .child(ui::button("m-primary").primary().label("Save"))
                    .child(ui::button("m-outline").outline().label("Compare"))
                    .child(ui::button("m-ghost").ghost().label("Discard"))
                    .child(ui::button("m-danger").danger().label("Delete")),
            )
            .child(
                row("Disabled")
                    .child(
                        ui::button("d-primary")
                            .primary()
                            .label("Save")
                            .inactive(true),
                    )
                    .child(
                        ui::button("d-outline")
                            .outline()
                            .label("Compare")
                            .inactive(true),
                    )
                    .child(ui::button("d-default").label("Cancel").inactive(true))
                    .child(
                        ui::button("d-ghost")
                            .ghost()
                            .label("Discard")
                            .inactive(true),
                    ),
            )
            .child(
                row("Small")
                    .child(ui::button("s-default").small().label("Format"))
                    .child(ui::button("s-primary").small().primary().label("Commit"))
                    .child(ui::button("s-outline").small().outline().label("Pull"))
                    .child(ui::button("s-ghost").small().ghost().label("Add header")),
            )
            .child(
                row("Icon buttons")
                    .child(ui::button("i-m").ghost().icon(IconName::Copy))
                    .child(ui::button("i-s").ghost().small().icon(IconName::Copy))
                    .child(ui::button("i-xs").ghost().xsmall().icon(IconName::Copy))
                    .child(ui::button("i-xs-label").ghost().xsmall().label("Clear")),
            )
    }
}

fn out_dir() -> PathBuf {
    std::env::var_os("BUTTER_SCREENSHOTS").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/screenshots"),
        PathBuf::from,
    )
}

#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn controls() {
    let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::assets::load_fonts(cx).unwrap();
        crate::theme::init(cx).unwrap();
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let window = cx
            .open_window(size(px(820.0), px(380.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                let url = cx.new(|cx| {
                    InputState::new(window, cx).default_value("https://api.example.com/orders")
                });
                cx.new(|_| Gallery { url })
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, _| window.refresh())
            .unwrap();
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("controls-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}
