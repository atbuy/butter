//! Screenshots of Butter's controls, rendered headless with the real GPU
//! renderer and fonts, for reviewing visual changes side by side.
//!
//! Not part of the normal test run. Render them with
//! `cargo test -p butter-app screenshots -- --ignored`; the PNGs land in
//! `target/screenshots`, or in `BUTTER_SCREENSHOTS` when that is set.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AppContext as _, Context, HeadlessAppContext, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, size,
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

/// The method badges where requests are listed and chosen.
struct Badges;

impl Badges {
    #[allow(
        clippy::too_many_lines,
        reason = "one mock for each place a method shows"
    )]
    fn panel(cx: &gpui::App) -> gpui::Div {
        use butter_core::model::Method;
        let theme = cx.theme();
        let colors = crate::theme::colors(cx);
        let badge = |m: Method, w: Option<f32>| {
            ui::method_badge(Some(m), crate::sidebar::method_label(m), cx)
                .when_some(w, |d, w| d.w(px(w)))
        };
        let tree_row = |m: Method, name: &'static str, selected: bool| {
            h_flex()
                .h(px(28.0))
                .pl(px(26.0))
                .pr_2()
                .gap(px(8.0))
                .rounded(theme.radius)
                .when(selected, |d| d.bg(colors.selected))
                .child(badge(m, Some(ui::BADGE_COLUMN_WIDTH)))
                .child(name)
        };
        let sidebar = v_flex()
            .w(px(230.0))
            .p_1()
            .gap_px()
            .bg(colors.panel)
            .border_r_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .h(px(28.0))
                    .px_2()
                    .gap_2()
                    .child(gpui_component::Icon::new(IconName::Folder).small())
                    .child("Orders"),
            )
            .child(tree_row(Method::Get, "List orders", false))
            .child(tree_row(Method::Post, "Create order", true))
            .child(tree_row(Method::Put, "Replace order", false))
            .child(tree_row(Method::Patch, "Update status", false))
            .child(tree_row(Method::Delete, "Cancel order", false))
            .child(tree_row(Method::Options, "Allowed methods", false));
        let tab = |m: Method, name: &'static str, active: bool| {
            h_flex()
                .h_full()
                .px_3()
                .gap_2()
                .border_r_1()
                .border_color(theme.border)
                .when(active, |d| d.bg(theme.background))
                .when(!active, |d| d.text_color(colors.text_secondary))
                .child(badge(m, None))
                .child(name)
        };
        let tabs = h_flex()
            .h(px(36.0))
            .bg(colors.panel)
            .border_b_1()
            .border_color(theme.border)
            .child(tab(Method::Post, "Create order", true))
            .child(tab(Method::Get, "List orders", false))
            .child(tab(Method::Delete, "Cancel order", false));
        let bar = h_flex().p_3().gap_2().child(
            ui::button("method")
                .outline()
                .w(px(104.0))
                .child(ui::method_badge(Some(Method::Post), "POST", cx))
                .dropdown_caret(true),
        );
        let menu = v_flex()
            .ml_3()
            .w(px(150.0))
            .p_1()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_md()
            .children(Method::ALL.into_iter().map(|m| {
                h_flex()
                    .h(px(28.0))
                    .px_2()
                    .gap_2()
                    .rounded(theme.radius)
                    .when(m == Method::Post, |d| d.bg(theme.accent))
                    .child(ui::method_badge(Some(m), m.as_str(), cx))
                    .when(m == Method::Post, |d| {
                        d.child(gpui_component::Icon::new(IconName::Check).small().ml_auto())
                    })
            }));
        let history_row = |m: Method, name: &'static str, time: &'static str| {
            h_flex()
                .h(px(28.0))
                .px_2()
                .gap_2()
                .child(badge(m, Some(ui::BADGE_COLUMN_WIDTH)))
                .child(div().flex_1().child(name))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(colors.text_secondary)
                        .child(time),
                )
        };
        let history = v_flex()
            .w(px(260.0))
            .child(history_row(Method::Post, "Create order", "12:04"))
            .child(history_row(Method::Get, "List orders", "12:01"))
            .child(history_row(Method::Delete, "Cancel order", "11:52"));
        h_flex()
            .flex_1()
            .h_full()
            .border_1()
            .border_color(theme.border)
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .child(tabs)
                    .child(bar)
                    .child(h_flex().items_start().gap_4().child(menu).child(history)),
            )
    }
}

impl Render for Badges {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .size_full()
            .p_4()
            .gap_4()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .text_size(px(13.0))
            .child(Self::panel(cx))
    }
}

#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn method_badges() {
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
            .open_window(size(px(700.0), px(420.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                cx.new(|_| Badges)
            })
            .unwrap();
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("method-badges-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}

/// A toolbar with a tooltip and a menu to open, for checking popup spacing.
struct Popups;

impl Render for Popups {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .size_full()
            .items_start()
            .p_5()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(
                ui::button("body")
                    .outline()
                    .small()
                    .label("JSON")
                    .dropdown_menu(|menu, _, _| {
                        menu.item(gpui_component::menu::PopupMenuItem::new("JSON"))
                            .item(gpui_component::menu::PopupMenuItem::new("GraphQL"))
                            .item(gpui_component::menu::PopupMenuItem::new("Form"))
                    }),
            )
            .child(
                ui::button("copy")
                    .ghost()
                    .icon(IconName::Copy)
                    .tooltip("Copy as"),
            )
            .child(
                div()
                    .id("row")
                    .w(px(120.0))
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(theme.radius)
                    .bg(crate::theme::colors(cx).raised)
                    .child("Create order")
                    .tooltip(|window, cx| ui::tooltip("POST /orders").build(window, cx)),
            )
    }
}

/// One step of a screenshot: something done to the window.
type Act<'a> = &'a dyn Fn(&mut Window, &mut gpui::App);

/// Renders `Popups` with the menu open and with the tooltip showing.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn popups() {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, point};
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
        crate::actions::init(cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    // Runs each step on its own frame, so a step sees what the last one drew.
    let shoot = |cx: &mut HeadlessAppContext, name: &str, steps: &[Act]| {
        let window = cx
            .open_window(size(px(360.0), px(200.0)), |window, cx| {
                crate::theme::apply(Appearance::Dark, window, cx);
                let view = cx.new(|_| Popups);
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .unwrap();
        for step in steps {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| {
                step(window, cx);
                window.refresh();
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| window.draw(cx))
                .ok();
        }
        cx.run_until_parked();
        cx.advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, _| window.refresh())
            .unwrap();
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("popups-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    };
    // The JSON trigger sits at the top left, the copy button right of it.
    let open_menu = |window: &mut Window, cx: &mut gpui::App| {
        let at = point(px(40.0), px(34.0));
        window.simulate_mouse_move(at, cx);
        for event in [
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            window.dispatch_event(event, cx);
        }
    };
    let press_j = |window: &mut Window, cx: &mut gpui::App| {
        window.dispatch_keystroke(gpui::Keystroke::parse("j").unwrap(), cx);
    };
    shoot(&mut cx, "menu", &[&open_menu]);
    shoot(&mut cx, "menu-jj", &[&open_menu, &press_j, &press_j]);
    shoot(
        &mut cx,
        "tooltip",
        &[&|window, cx| {
            window.simulate_mouse_move(point(px(118.0), px(36.0)), cx);
        }],
    );
    // The pointer rests on the row, at (190, 30).
    shoot(
        &mut cx,
        "row-tooltip",
        &[&|window, cx| {
            window.simulate_mouse_move(point(px(190.0), px(30.0)), cx);
        }],
    );
}

/// The logo as gpui's `img()` draws it, beside `ui::logo`, at header size.
struct Logos;

impl Render for Logos {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = crate::theme::colors(cx);
        h_flex()
            .size_full()
            .p_3()
            .gap_4()
            .bg(colors.panel)
            .child(gpui::img("logo.svg").size(px(22.0)))
            .child(ui::logo(22.0))
            .child(gpui::img("logo.svg").size(px(44.0)))
            .child(ui::logo(44.0))
    }
}

/// Renders `Logos` at 1x and 2x: the old way on the left of each pair.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn logo() {
    let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for scale in [1.0, 2.0] {
        let window = cx
            .open_window(size(px(200.0), px(70.0)), |window, cx| {
                crate::theme::apply(Appearance::Dark, window, cx);
                cx.new(|_| Logos)
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), scale);
        cx.allow_parking();
        for _ in 0..20 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("logo-{scale}x.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}

/// A request bar mid-send above a bordered panel, as the request view lays
/// them out.
struct Sending;

impl Render for Sending {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .relative()
                    .h(px(48.0))
                    .px_3()
                    .child("GET  https://api.example.com/orders")
                    .child(ui::motion::sending_bar("sending", cx)),
            )
            .child(
                div()
                    .flex_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(crate::theme::colors(cx).panel),
            )
    }
}

/// Renders `Sending` mid-sweep, then with motion reduced.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn sending_bar() {
    let text = Arc::new(gpui_renderer_wgpu::CosmicTextSystem::new("Inter"));
    let mut cx = HeadlessAppContext::with_platform(
        text,
        Arc::new(crate::assets::Assets),
        gpui_platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for reduce in [false, true] {
        cx.update(|cx| cx.set_reduce_motion(reduce));
        let window = cx
            .open_window(size(px(420.0), px(110.0)), |window, cx| {
                crate::theme::apply(Appearance::Dark, window, cx);
                cx.new(|_| Sending)
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        cx.allow_parking();
        // Part way into the sweep, on the test clock.
        for _ in 0..30 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(15));
        }
        let image = cx.capture_screenshot(window.into()).unwrap();
        let name = if reduce { "reduced" } else { "full" };
        let path = dir.join(format!("sending-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}

/// Inputs beside buttons of each size, and in each state they take.
struct Inputs {
    fields: Vec<gpui::Entity<InputState>>,
}

impl Render for Inputs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.fields.len() > 4 {
            self.fields[4].update(cx, |s, cx| s.focus(window, cx));
        }
        let theme = cx.theme();
        let f = &self.fields;
        let row = |label: &'static str| {
            h_flex().gap_2().child(
                div()
                    .w(px(90.0))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            )
        };
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                row("medium")
                    .child(div().w(px(260.0)).child(Input::new(&f[0])))
                    .child(ui::button("m").label("Send").primary()),
            )
            .child(
                row("small")
                    .child(div().w(px(260.0)).child(Input::new(&f[1]).small()))
                    .child(ui::button("s").label("Add").small().outline()),
            )
            .child(
                row("xsmall")
                    .child(div().w(px(260.0)).child(Input::new(&f[2]).xsmall()))
                    .child(ui::button("x").label("Add").xsmall().outline()),
            )
            .child(row("placeholder").child(div().w(px(260.0)).child(Input::new(&f[3]))))
            .child(row("focused").child(div().w(px(260.0)).child(Input::new(&f[4]))))
            .child(
                row("disabled").child(div().w(px(260.0)).child(Input::new(&f[5]).disabled(true))),
            )
            .child(row("password").child(div().w(px(260.0)).child(Input::new(&f[6]).mask_toggle())))
            .child(
                row("search").child(
                    div().w(px(260.0)).child(
                        Input::new(&f[7])
                            .small()
                            .cleanable(true)
                            .prefix(gpui_component::Icon::new(IconName::Search).small()),
                    ),
                ),
            )
    }
}

#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn inputs() {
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
            .open_window(size(px(520.0), px(420.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                let values = [
                    ("https://api.example.com/orders", ""),
                    ("Authorization", ""),
                    ("orders", ""),
                    ("", "Collection name"),
                    ("My API", ""),
                    ("3", ""),
                    ("hunter2", ""),
                    ("orders", ""),
                ];
                let fields = values
                    .iter()
                    .enumerate()
                    .map(|(ix, (value, placeholder))| {
                        cx.new(|cx| {
                            let s = InputState::new(window, cx)
                                .default_value(*value)
                                .placeholder(*placeholder);
                            if ix == 6 { s.masked(true) } else { s }
                        })
                    })
                    .collect();
                cx.new(|_| Inputs { fields })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(400));
        }
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("inputs-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}

/// Field sizes proposed to match the buttons: height, text and padding.
fn proposed_metrics(size: gpui_component::Size) -> (f32, f32, f32) {
    match size {
        gpui_component::Size::XSmall => (24.0, 12.0, 8.0),
        gpui_component::Size::Small => (28.0, 12.5, 9.0),
        _ => (32.0, 13.0, 10.0),
    }
}

/// An input dressed as proposed: matched height and text, a filled well.
fn proposed(input: Input, size: gpui_component::Size, cx: &gpui::App) -> Input {
    let (height, text, pad) = proposed_metrics(size);
    let colors = crate::theme::colors(cx);
    gpui::Styled::h(input.with_size(size), px(height))
        .text_size(px(text))
        .px(px(pad))
        .py_0()
        .bg(colors.field)
}

/// Today's fields beside the proposed ones, state by state.
struct FieldProposal {
    now: Vec<gpui::Entity<InputState>>,
    new: Vec<gpui::Entity<InputState>>,
    current_commit: gpui::Entity<gpui_component::input::TextareaState>,
    proposed_commit: gpui::Entity<gpui_component::input::TextareaState>,
}

impl Render for FieldProposal {
    #[allow(clippy::too_many_lines, reason = "one mock row per state")]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_component::Size;
        use gpui_component::input::Textarea;
        self.now[4].update(cx, |s, cx| s.focus(window, cx));
        self.new[4].update(cx, |s, cx| s.focus(window, cx));
        let theme = cx.theme().clone();
        let colors = *crate::theme::colors(cx);
        let (n, p) = (&self.now, &self.new);
        let label = |text: &'static str| {
            div()
                .w(px(96.0))
                .flex_none()
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let cell = |el: gpui::AnyElement| div().w(px(330.0)).flex_none().child(el);
        let row = |name: &'static str, now: gpui::AnyElement, new: gpui::AnyElement| {
            h_flex()
                .items_start()
                .gap_4()
                .child(label(name).mt(px(6.0)))
                .child(cell(now))
                .child(cell(new))
        };
        let with_button = |input: Input, button: ui::Button| {
            h_flex()
                .gap_2()
                .child(div().flex_1().child(input))
                .child(button)
                .into_any_element()
        };
        let hover_border = theme.input.blend(theme.foreground.opacity(0.14));
        let unit = |text: &'static str| {
            div()
                .text_size(px(12.0))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let error = |text: &'static str| {
            div()
                .mt(px(5.0))
                .text_size(px(12.0))
                .text_color(theme.danger)
                .child(text)
        };
        v_flex()
            .size_full()
            .p_5()
            .gap(px(10.0))
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .gap_4()
                    .pb_1()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(div().w(px(96.0)))
                    .child(div().w(px(330.0)).child("Now"))
                    .child(div().w(px(330.0)).child("Proposed")),
            )
            .child(row(
                "Medium",
                with_button(Input::new(&n[0]), ui::button("a").label("Send").primary()),
                with_button(
                    proposed(Input::new(&p[0]), Size::Medium, cx),
                    ui::button("b").label("Send").primary(),
                ),
            ))
            .child(row(
                "Small",
                with_button(
                    Input::new(&n[1]).small(),
                    ui::button("c").label("Add").small().outline(),
                ),
                with_button(
                    proposed(Input::new(&p[1]), Size::Small, cx),
                    ui::button("d").label("Add").small().outline(),
                ),
            ))
            .child(row(
                "XSmall",
                with_button(
                    Input::new(&n[2]).xsmall(),
                    ui::button("e").label("Add").xsmall().outline(),
                ),
                with_button(
                    proposed(Input::new(&p[2]), Size::XSmall, cx),
                    ui::button("f").label("Add").xsmall().outline(),
                ),
            ))
            .child(row(
                "Placeholder",
                Input::new(&n[3]).into_any_element(),
                proposed(Input::new(&p[3]), Size::Medium, cx).into_any_element(),
            ))
            .child(row(
                "Focused",
                Input::new(&n[4]).into_any_element(),
                proposed(Input::new(&p[4]), Size::Medium, cx).into_any_element(),
            ))
            .child(row(
                "Hover",
                Input::new(&n[5]).into_any_element(),
                proposed(Input::new(&p[5]), Size::Medium, cx)
                    .border_color(hover_border)
                    .into_any_element(),
            ))
            .child(row(
                "Disabled",
                Input::new(&n[6]).disabled(true).into_any_element(),
                proposed(Input::new(&p[6]).disabled(true), Size::Medium, cx)
                    .bg(theme.background)
                    .border_color(theme.input.opacity(0.6))
                    .text_color(theme.muted_foreground)
                    .into_any_element(),
            ))
            .child(row(
                "Error",
                v_flex()
                    .child(Input::new(&n[7]))
                    .child(
                        div()
                            .mt_2()
                            .text_size(px(12.0))
                            .text_color(theme.danger)
                            .child(
                                "Couldn't create the collection: a folder named \"orders\" exists.",
                            ),
                    )
                    .into_any_element(),
                v_flex()
                    .child(proposed(Input::new(&p[7]), Size::Medium, cx).border_color(theme.danger))
                    .child(error("A folder with this name already exists."))
                    .into_any_element(),
            ))
            .child(row(
                "Password",
                Input::new(&n[8]).mask_toggle().into_any_element(),
                proposed(Input::new(&p[8]).mask_toggle(), Size::Medium, cx).into_any_element(),
            ))
            .child(row(
                "Search",
                Input::new(&n[9])
                    .small()
                    .cleanable(true)
                    .prefix(gpui_component::Icon::new(IconName::Search).small())
                    .into_any_element(),
                proposed(
                    Input::new(&p[9]).cleanable(true).prefix(
                        gpui_component::Icon::new(IconName::Search)
                            .size(px(13.0))
                            .text_color(theme.muted_foreground),
                    ),
                    Size::Small,
                    cx,
                )
                .into_any_element(),
            ))
            .child(row(
                "Number",
                Input::new(&n[10]).small().into_any_element(),
                h_flex()
                    .gap_2()
                    .child(
                        proposed(Input::new(&p[10]).suffix(unit("ms")), Size::Small, cx)
                            .w(px(120.0)),
                    )
                    .into_any_element(),
            ))
            .child(row(
                "Mono value",
                Input::new(&n[11]).into_any_element(),
                proposed(Input::new(&p[11]), Size::Medium, cx)
                    .font_family("JetBrains Mono")
                    .text_size(px(12.5))
                    .into_any_element(),
            ))
            .child(row(
                "Text area",
                Textarea::new(&self.current_commit).into_any_element(),
                Textarea::new(&self.proposed_commit)
                    .bg(colors.field)
                    .text_size(px(13.0))
                    .into_any_element(),
            ))
    }
}

/// Renders `FieldProposal` in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn field_proposal() {
    use gpui_component::input::TextareaState;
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
    let values: [(&str, &str); 12] = [
        ("https://api.example.com/orders", ""),
        ("Authorization", ""),
        ("orders", ""),
        ("", "Collection name"),
        ("My API", ""),
        ("Bearer {{token}}", ""),
        ("3", ""),
        ("orders", ""),
        ("hunter2", ""),
        ("orders", ""),
        ("250", ""),
        ("{{baseUrl}}/orders/1042?expand=items", ""),
    ];
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let window = cx
            .open_window(size(px(860.0), px(760.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                let mut fields = |cx: &mut gpui::App| -> Vec<gpui::Entity<InputState>> {
                    values
                        .iter()
                        .enumerate()
                        .map(|(ix, (value, placeholder))| {
                            cx.new(|cx| {
                                let s = InputState::new(window, cx)
                                    .default_value(*value)
                                    .placeholder(*placeholder);
                                if ix == 8 { s.masked(true) } else { s }
                            })
                        })
                        .collect()
                };
                let now = fields(cx);
                let new = fields(cx);
                let mut commit = |cx: &mut gpui::App| {
                    cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .auto_grow(3, 10)
                            .default_value("Add order search\n\nSearches by customer and date.")
                    })
                };
                let current_commit = commit(cx);
                let proposed_commit = commit(cx);
                cx.new(|_| FieldProposal {
                    now,
                    new,
                    current_commit,
                    proposed_commit,
                })
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(400));
        }
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("fields-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}
