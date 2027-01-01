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
use gpui_component::input::InputState;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::settings::Appearance;
use crate::ui::{self, Inactive as _};

mod docs;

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
                    .child(div().w(px(320.0)).child(ui::input(&self.url)))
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
            .child(gpui::img("logo.svg").size(px(28.0)))
            .child(ui::logo(28.0))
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

/// Fields as `ui::input` and `ui::textarea` draw them, beside buttons of
/// the same size, in each state they take.
struct Fields {
    fields: Vec<gpui::Entity<InputState>>,
    commit: gpui::Entity<gpui_component::input::TextareaState>,
}

impl Render for Fields {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fields[4].update(cx, |s, cx| s.focus(window, cx));
        let theme = cx.theme().clone();
        let f = &self.fields;
        let row = |name: &'static str, field: gpui::AnyElement| {
            h_flex()
                .items_start()
                .gap_4()
                .child(
                    div()
                        .w(px(96.0))
                        .mt(px(6.0))
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(theme.muted_foreground)
                        .child(name),
                )
                .child(div().w(px(360.0)).flex_none().child(field))
        };
        let with_button = |field: gpui::AnyElement, button: ui::Button| {
            h_flex()
                .gap_2()
                .child(div().flex_1().child(field))
                .child(button)
                .into_any_element()
        };
        v_flex()
            .size_full()
            .p_5()
            .gap(px(10.0))
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(row(
                "Medium",
                with_button(
                    ui::input(&f[0]).mono().into_any_element(),
                    ui::button("send").label("Send").primary(),
                ),
            ))
            .child(row(
                "Small",
                with_button(
                    ui::input(&f[1]).small().into_any_element(),
                    ui::button("add-s").label("Add").small().outline(),
                ),
            ))
            .child(row(
                "XSmall",
                with_button(
                    ui::input(&f[2]).xsmall().into_any_element(),
                    ui::button("add-x").label("Add").xsmall().outline(),
                ),
            ))
            .child(row("Placeholder", ui::input(&f[3]).into_any_element()))
            .child(row("Focused", ui::input(&f[4]).into_any_element()))
            .child(row(
                "Disabled",
                ui::input(&f[5]).inactive(true).into_any_element(),
            ))
            .child(row(
                "Error",
                v_flex()
                    .gap(px(5.0))
                    .child(ui::input(&f[6]).error(true))
                    .child(ui::field_error(
                        "A folder with this name already exists.",
                        cx,
                    ))
                    .into_any_element(),
            ))
            .child(row(
                "Password",
                ui::input(&f[7]).mask_toggle().into_any_element(),
            ))
            .child(row(
                "Search",
                ui::input(&f[8])
                    .small()
                    .cleanable(true)
                    .prefix(
                        gpui_component::Icon::new(IconName::Search)
                            .size(px(13.0))
                            .text_color(theme.muted_foreground),
                    )
                    .into_any_element(),
            ))
            .child(row(
                "Number",
                div()
                    .w(px(96.0))
                    .child(ui::input(&f[9]).small().number(0..=3_600_000).unit("ms"))
                    .into_any_element(),
            ))
            .child(row(
                "Text area",
                ui::textarea(&self.commit).into_any_element(),
            ))
    }
}

/// Renders `Fields` in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn fields() {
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
    let values: [(&str, &str); 10] = [
        ("{{baseUrl}}/orders/1042?expand=items", ""),
        ("Authorization", ""),
        ("orders", ""),
        ("", "Collection name"),
        ("My API", ""),
        ("3", ""),
        ("orders", ""),
        ("hunter2", ""),
        ("orders", ""),
        ("250", ""),
    ];
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let window = cx
            .open_window(size(px(520.0), px(640.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                let fields = values
                    .iter()
                    .enumerate()
                    .map(|(ix, (value, placeholder))| {
                        cx.new(|cx| {
                            let s = InputState::new(window, cx)
                                .default_value(*value)
                                .placeholder(*placeholder);
                            if ix == 7 { s.masked(true) } else { s }
                        })
                    })
                    .collect();
                let commit = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(3, 10)
                        .default_value("Add order search\n\nSearches by customer and date.")
                });
                cx.new(|_| Fields { fields, commit })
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

/// A plain Butter window, with the toast layer drawn over it as the
/// workspace does.
struct ToastWindow;

impl Render for ToastWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = crate::theme::colors(cx);
        let line = |w: f32| div().h(px(8.0)).w(px(w)).rounded(px(4.0)).bg(theme.border);
        div()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .h(px(46.0))
                            .px_3()
                            .gap_2()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(colors.panel)
                            .child(ui::logo(28.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Shop API"),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_1()
                            .items_start()
                            .child(
                                v_flex()
                                    .w(px(220.0))
                                    .h_full()
                                    .p_3()
                                    .gap_3()
                                    .bg(colors.panel)
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .children([120.0, 150.0, 96.0, 140.0, 110.0].map(line)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .p_3()
                                    .gap_3()
                                    .children([300.0, 220.0, 260.0].map(line)),
                            ),
                    ),
            )
            .child(crate::toast::layer(cx))
    }
}

/// Renders real toasts over a Butter window, in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn toasts() {
    use crate::toast::{self, Toast};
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
            .open_window(size(px(880.0), px(440.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                cx.new(|_| ToastWindow)
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        cx.update(|cx| {
            toast::clear(cx);
            toast::show(Toast::success("Pushed to origin/main").detail("3 commits"), cx);
            toast::show(
                Toast::warning("Exported with 2 warnings")
                    .detail("Scripts in Auth weren't converted."),
                cx,
            );
            toast::show(
                Toast::error_or(
                    "error: Your local changes to the following files would be overwritten by merge:\n\torders/list.json\n\torders/create.json\nPlease commit your changes or stash them before you merge.\nAborting",
                    "Couldn't pull",
                ),
                cx,
            );
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(400));
        }
        cx.run_until_parked();
        let image = cx.capture_screenshot(window.into()).unwrap();
        let path = dir.join(format!("toasts-{name}.png"));
        image.save(&path).unwrap();
        println!("{}", path.display());
    }
}

/// The new collection form's fields, as a dialog body.
fn collection_form(name: &gpui::Entity<InputState>, cx: &gpui::App) -> gpui::AnyElement {
    let colors = crate::theme::colors(cx);
    let label = |text: &'static str| {
        div()
            .text_size(px(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(colors.text_secondary)
            .child(text)
    };
    v_flex()
        .gap_4()
        .child(
            v_flex()
                .gap_1p5()
                .child(label("Name"))
                .child(ui::input(name)),
        )
        .child(
            v_flex().gap_1p5().child(label("Folder")).child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child("~/Projects/shop-api"),
                    )
                    .child(ui::button("change").small().label("Change…")),
            ),
        )
        .into_any_element()
}

/// Renders a question, a question with its own answers, and a form, in
/// dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn dialogs() {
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
    let settle = |cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle| {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update_window(window, |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(300));
        }
        cx.run_until_parked();
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for what in ["confirm", "question", "form", "settings"] {
            let window = cx
                .open_window(size(px(880.0), px(440.0)), |window, cx| {
                    crate::theme::apply(appearance, window, cx);
                    let view = cx.new(|_| ToastWindow);
                    cx.new(|cx| gpui_component::Root::new(view, window, cx))
                })
                .unwrap();
            cx.simulate_window_scale_factor_change(window.into(), 2.0);
            cx.update_window(window.into(), |_, window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx).default_value("Shop API"));
                match what {
                    "settings" => {
                        crate::settings_dialog::open_dialog(
                            &crate::settings::Settings::default(),
                            crate::settings_dialog::Section::Appearance,
                            window,
                            cx,
                        );
                    }
                    "form" => {
                        ui::open_dialog(window, cx, move |dialog, _, cx| {
                            dialog
                                .title("New collection")
                                .child(collection_form(&input, cx))
                                .footer(
                                    ui::dialog::footer(cx)
                                        .child(ui::button("cancel").label("Cancel"))
                                        .child(
                                            ui::button("create")
                                                .primary()
                                                .label("Create collection"),
                                        ),
                                )
                        });
                    }
                    "question" => {
                        ui::open_alert_dialog(window, cx, |alert, focus, cx| {
                            alert
                                .title("Run the Python scripts of “Shop API”?")
                                .description(
                                    "Python scripts aren't sandboxed: they can do anything you \
                                     can on this computer.",
                                )
                                .width(ui::dialog::FORM)
                                .footer(
                                    ui::dialog::footer(cx)
                                        .child(ui::dialog::cancel("Don't run them"))
                                        .child(ui::dialog::ok("Run Python scripts", focus)),
                                )
                        });
                    }
                    _ => {
                        ui::open_alert_dialog(window, cx, |alert, focus, cx| {
                            alert
                                .title("Delete “Create order”?")
                                .footer(ui::dialog::buttons(
                                    ui::dialog::ok("Delete request", focus).danger(),
                                    cx,
                                ))
                        });
                    }
                }
            })
            .unwrap();
            settle(&mut cx, window.into());
            let image = cx.capture_screenshot(window.into()).unwrap();
            let path = dir.join(format!("dialog-{what}-{name}.png"));
            image.save(&path).unwrap();
            println!("{}", path.display());
        }
    }
}

/// Renders the window with a coloured environment chosen and its menu open,
/// and the Environments dialog's contents with the colour picker open, in
/// dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn environment_colors() {
    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&home.path().join("home"));
    let root = home.path().join("shop");
    crate::sidebar::ui_tests::copy_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    let collection = butter_core::collection::Collection::open(&root).unwrap();
    for (name, color) in [
        ("Production", Some("#CE4F3B")),
        ("Sandbox", None),
        ("Staging", Some("#C77A0F")),
        ("local", Some("#2E8A54")),
    ] {
        if collection.environment(name).is_none() {
            collection.create_environment(name).unwrap();
        }
        collection.set_environment_color(name, color).unwrap();
    }
    let collection = Arc::new(butter_core::collection::Collection::open(&root).unwrap());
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
        crate::vim_mode::init(false, cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let shoot = |cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle, name: String| {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update_window(window, |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(300));
        }
        cx.run_until_parked();
        let path = dir.join(name);
        cx.capture_screenshot(window).unwrap().save(&path).unwrap();
        println!("{}", path.display());
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut workspace = None;
        let window = cx
            .open_window(size(px(1100.0), px(420.0)), |window, cx| {
                let mut settings = crate::settings::Settings::default();
                settings.appearance = appearance;
                let view = cx.new(|cx| {
                    crate::workspace::Workspace::new(settings, None, Some(root.clone()), window, cx)
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            let session = workspace.unwrap().read(cx).session().unwrap();
            session.update(cx, |s, cx| s.set_environment(Some("Production"), cx));
            window.dispatch_action(Box::new(crate::actions::ChooseEnvironment), cx);
        })
        .unwrap();
        shoot(&mut cx, window.into(), format!("environment-{name}.png"));

        let mut editor = None;
        let window = cx
            .open_window(size(px(960.0), px(460.0)), |window, cx| {
                crate::theme::apply(appearance, window, cx);
                let session = cx.new(|_| {
                    crate::session::Session::new(Arc::clone(&collection), Some("Staging"))
                });
                let store: Arc<dyn butter_core::secrets::SecretStore> =
                    Arc::new(butter_core::secrets::MemoryStore::new());
                let view = cx.new(|cx| {
                    crate::env_editor::EnvEditor::new(session, None, Some(store), window, cx)
                });
                editor = Some(view.clone());
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            editor
                .unwrap()
                .update(cx, |e, cx| e.set_picker_open(true, window, cx));
        })
        .unwrap();
        shoot(
            &mut cx,
            window.into(),
            format!("environment-picker-{name}.png"),
        );
    }
}

/// Renders the Environments dialog's contents around a protected environment
/// and the dialogs about its password, and the header while it is unlocked,
/// in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
#[allow(clippy::too_many_lines, reason = "one screen after another")]
fn protected_environments() {
    use butter_core::secrets::SecretStore;

    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&home.path().join("home"));
    let root = home.path().join("shop");
    crate::sidebar::ui_tests::copy_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    std::fs::write(
        root.join("environments/Production.butter"),
        "color = \"#CE4F3B\"\nvars = [\n  { name = \"baseUrl\", value = \"https://api.shop.example\" },\n  \
         { name = \"apiKey\", value = \"sk_live_9f2c81d4\" },\n  { name = \"username\", value = \"ada\" },\n]\nsecrets = [\"password\"]\n",
    )
    .unwrap();
    let collection = Arc::new(butter_core::collection::Collection::open(&root).unwrap());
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
        crate::vim_mode::init(false, cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let shoot = |cx: &mut HeadlessAppContext, window: gpui::AnyWindowHandle, name: String| {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update_window(window, |_, window, _| window.refresh())
                .unwrap();
            cx.advance_clock(std::time::Duration::from_millis(300));
        }
        cx.run_until_parked();
        let path = dir.join(name);
        cx.capture_screenshot(window).unwrap().save(&path).unwrap();
        println!("{}", path.display());
    };
    let store = || -> Arc<dyn SecretStore> {
        let store = butter_core::secrets::MemoryStore::new();
        store.set("Production", "password", "hunter2").unwrap();
        Arc::new(store)
    };
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for what in ["protect", "locked", "unlock", "compare", "change"] {
            let mut parts = None;
            let window = cx
                .open_window(size(px(960.0), px(560.0)), |window, cx| {
                    crate::theme::apply(appearance, window, cx);
                    let session = cx.new(|_| {
                        crate::session::Session::new(Arc::clone(&collection), Some("Production"))
                    });
                    let view = cx.new(|cx| {
                        let session = session.clone();
                        crate::env_editor::EnvEditor::new(session, None, Some(store()), window, cx)
                    });
                    parts = Some((view.clone(), session));
                    cx.new(|cx| gpui_component::Root::new(view, window, cx))
                })
                .unwrap();
            cx.simulate_window_scale_factor_change(window.into(), 2.0);
            cx.run_until_parked();
            let (editor, session) = parts.unwrap();
            cx.update_window(window.into(), |_, window, cx| {
                if what == "protect" {
                    editor.update(cx, |e, cx| e.protect("Production", window, cx));
                    return;
                }
                session.update(cx, |s, cx| {
                    let names = ["password".to_owned()];
                    let protection = s.protection();
                    protection
                        .protect("Production", "butter", &names, &s.open_places()())
                        .unwrap();
                    s.protection_changed(cx);
                });
                match what {
                    "unlock" => crate::protect_dialog::unlock(
                        &session,
                        "Production".into(),
                        window,
                        cx,
                        |_, _| {},
                    ),
                    "change" => crate::protect_dialog::change_password(
                        &session,
                        "Production".into(),
                        window,
                        cx,
                    ),
                    "compare" => editor.update(cx, |e, cx| e.show_comparison(window, cx)),
                    _ => {}
                }
            })
            .unwrap();
            shoot(&mut cx, window.into(), format!("protect-{what}-{name}.png"));
            session.read_with(&cx, |s, _| s.protection().forget("Production").unwrap());
        }

        let mut workspace = None;
        let window = cx
            .open_window(size(px(1100.0), px(420.0)), |window, cx| {
                let mut settings = crate::settings::Settings::default();
                settings.appearance = appearance;
                let view = cx.new(|cx| {
                    crate::workspace::Workspace::new(settings, None, Some(root.clone()), window, cx)
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })
            .unwrap();
        cx.simulate_window_scale_factor_change(window.into(), 2.0);
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            let session = workspace.unwrap().read(cx).session().unwrap();
            session.update(cx, |s, cx| {
                let protection = s.protection();
                for name in ["Production", "Staging"] {
                    protection.protect(name, "butter", &[], &[]).unwrap();
                }
                protection
                    .unlock("Production", "butter", crate::session::UNLOCKED_FOR)
                    .unwrap();
                s.protection_changed(cx);
                s.set_environment(Some("Production"), cx);
            });
            window.dispatch_action(Box::new(crate::actions::ChooseEnvironment), cx);
        })
        .unwrap();
        shoot(&mut cx, window.into(), format!("protect-header-{name}.png"));
        butter_core::protect::Protection::in_folder(&root, &root.join(".butter/protected"))
            .forget("Production")
            .unwrap();
        butter_core::protect::Protection::in_folder(&root, &root.join(".butter/protected"))
            .forget("Staging")
            .unwrap();
    }
}

/// Renders the Agents page of the settings, connecting an agent, and the
/// collection's Agents tab, in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
#[allow(clippy::too_many_lines, reason = "one screen after another")]
fn agents() {
    use butter_core::agent::{Access, Rule};

    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&home.path().join("home"));
    let root = home.path().join("shop");
    crate::sidebar::ui_tests::copy_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    std::fs::write(
        root.join("environments/Production.butter"),
        "color = \"#CE4F3B\"\nvars = []\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".butter")).unwrap();
    std::fs::write(
        root.join(".butter/local.json"),
        r#"{"proxy": {"mode": "custom", "url": "http://127.0.0.1:9090"}}"#,
    )
    .unwrap();
    let codex = home.path().join("home/.codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(
        codex.join("config.toml"),
        "[mcp_servers.butter]\ncommand = \"butter\"\nargs = [\"mcp\"]\n",
    )
    .unwrap();
    std::fs::write(
        home.path().join("home/.claude.json"),
        "{\n  \"mcpServers\": {\n    \"files\": {\n      \"command\": \"files\"\n    }\n  }\n}\n",
    )
    .unwrap();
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
        crate::vim_mode::init(false, cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for what in [
            "page", "connect", "tab", "waiting", "ask", "change", "refused",
        ] {
            let mut workspace = None;
            let window = cx
                .open_window(size(px(1180.0), px(900.0)), |window, cx| {
                    let mut settings = crate::settings::Settings::default();
                    settings.appearance = appearance;
                    let view = cx.new(|cx| {
                        let root = Some(root.clone());
                        crate::workspace::Workspace::new(settings, None, root, window, cx)
                    });
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_component::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = workspace.unwrap();
            cx.simulate_window_scale_factor_change(window.into(), 2.0);
            cx.run_until_parked();
            cx.update(|cx| {
                crate::agents::enable(true, cx).unwrap();
                crate::agents::change_permissions(&root, cx, |p| {
                    let rule = |access, host: &str| Rule {
                        access,
                        hosts: vec![host.to_owned()],
                    };
                    p.set_rule(Some("local"), rule(Access::Allow, "localhost:8080"));
                    p.set_rule(
                        Some("Staging"),
                        rule(Access::Read, "api.staging.example.com"),
                    );
                    p.hidden = vec!["sessionId".to_owned()];
                })
                .unwrap();
            });
            cx.update_window(window.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    if what == "tab" {
                        let session = w.session().unwrap();
                        session.update(cx, |s, cx| {
                            let _ = s.protection().protect("Production", "butter", &[], &[]);
                            s.protection_changed(cx);
                        });
                        w.show_agent_permissions(window, cx);
                        return;
                    }
                    if matches!(what, "waiting" | "ask" | "change" | "refused") {
                        w.agents_bar().update(cx, |bar, cx| {
                            bar.pretend(what == "waiting" || what == "ask", cx);
                            if what != "waiting" {
                                bar.toggle(cx);
                            }
                            if what == "change" || what == "refused" {
                                bar.show(usize::from(what == "refused"), cx);
                            }
                        });
                        return;
                    }
                    let page = crate::settings_dialog::Section::Agents;
                    w.open_settings(page, window, cx);
                    if what == "connect" {
                        let page = w.settings_dialog().unwrap().read(cx).agents();
                        page.update(cx, |page, cx| {
                            let program = butter_core::agent::connect::Program::ClaudeCode;
                            page.show_connecting(program, window, cx);
                        });
                    }
                });
            })
            .unwrap();
            for _ in 0..4 {
                cx.run_until_parked();
                cx.update_window(window.into(), |_, window, _| window.refresh())
                    .unwrap();
                cx.advance_clock(std::time::Duration::from_millis(300));
            }
            cx.run_until_parked();
            let path = dir.join(format!("agents-{what}-{name}.png"));
            let image = cx.capture_screenshot(window.into()).unwrap();
            image.save(&path).unwrap();
            println!("{}", path.display());
        }
    }
}

/// Renders the window with its collections menu open, and with the pointer
/// over a folder, in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
fn collection_switcher() {
    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&home.path().join("home"));
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/collections");
    let root = home.path().join("shop");
    crate::sidebar::ui_tests::copy_dir(&fixtures.join("shop-butter"), &root);
    let bank = home.path().join("bank");
    std::fs::create_dir(&bank).unwrap();
    std::fs::write(bank.join("collection.butter"), "name = \"Bank API\"\n").unwrap();
    let mut recent = crate::recent::Recent::load();
    recent.add(&bank, "Bank API");
    recent.add(&root, "Shop API");
    recent.save().unwrap();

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
        crate::vim_mode::init(false, cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for what in ["menu", "hover", "right-click", "settings", "remove"] {
            let window = cx
                .open_window(size(px(900.0), px(420.0)), |window, cx| {
                    let mut settings = crate::settings::Settings::default();
                    settings.appearance = appearance;
                    // No path: the collection used last opens.
                    let view = cx.new(|cx| {
                        crate::workspace::Workspace::new(settings, None, None, window, cx)
                    });
                    cx.new(|cx| gpui_component::Root::new(view, window, cx))
                })
                .unwrap();
            cx.simulate_window_scale_factor_change(window.into(), 2.0);
            cx.run_until_parked();
            cx.update_window(window.into(), |_, window, cx| {
                if what == "menu" {
                    window.dispatch_action(Box::new(crate::actions::SwitchCollection), cx);
                } else if what == "right-click" {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button: gpui::MouseButton::Right,
                            position: gpui::point(px(80.0), px(24.0)),
                            modifiers: gpui::Modifiers::none(),
                            click_count: 1,
                            first_mouse: false,
                        }),
                        cx,
                    );
                } else if what == "settings" {
                    window.dispatch_action(Box::new(crate::actions::CollectionSettings), cx);
                } else if what == "remove" {
                    window.dispatch_action(Box::new(crate::actions::RemoveCollection), cx);
                } else {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position: gpui::point(px(120.0), px(155.0)),
                            pressed_button: None,
                            modifiers: gpui::Modifiers::none(),
                        }),
                        cx,
                    );
                }
            })
            .unwrap();
            for _ in 0..4 {
                cx.run_until_parked();
                cx.update_window(window.into(), |_, window, _| window.refresh())
                    .unwrap();
                cx.advance_clock(std::time::Duration::from_millis(300));
            }
            let path = dir.join(format!("collection-{what}-{name}.png"));
            cx.capture_screenshot(window.into())
                .unwrap()
                .save(&path)
                .unwrap();
            println!("{}", path.display());
        }
    }
}

/// Renders the version in the status bar and on the start screen, and each
/// state of the About page, in dark and light.
#[test]
#[ignore = "renders PNGs for review; run with --ignored"]
#[allow(clippy::too_many_lines, reason = "one screen after another")]
fn about() {
    use butter_core::update::Release;

    use crate::updates::{Available, Status, pretend};

    let home = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&home.path().join("home"));
    let root = home.path().join("shop");
    crate::sidebar::ui_tests::copy_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    let release = Release::named("0.3.0").unwrap();
    let available = |refusal: Option<&str>, failure: Option<&str>| {
        Status::Available(Available {
            release: release.clone(),
            refusal: refusal.map(str::to_owned),
            failure: failure.map(str::to_owned),
        })
    };
    let own = "0.2.1-3-gabc1234";
    let states = [
        ("start", "0.2.1", available(None, None)),
        ("bar", "0.2.1", available(None, None)),
        ("unknown", "0.2.1", Status::Unknown),
        ("checking", "0.2.1", Status::Checking),
        ("latest", "0.2.1", Status::Latest),
        ("newer", own, Status::Newer(release.clone())),
        ("dev", "dev", Status::NoVersion(release.clone())),
        (
            "unreachable",
            "0.2.1",
            Status::NoResponse("the connection was refused".to_owned()),
        ),
        ("available", "0.2.1", available(None, None)),
        (
            "refused",
            "0.2.1",
            available(
                Some("you can't write to /usr/local/bin: run `sudo /usr/local/bin/butter update`"),
                None,
            ),
        ),
        (
            "failed",
            "0.2.1",
            available(None, Some("the download doesn't match its hash")),
        ),
        (
            "downloading",
            "0.2.1",
            Status::Downloading {
                release: release.clone(),
                received: 9_000_000,
                total: Some(21_000_000),
            },
        ),
        ("installing", "0.2.1", Status::Installing(release.clone())),
        ("installed", "0.2.1", Status::Installed(release.clone())),
    ];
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
        crate::vim_mode::init(true, cx);
    });
    let dir = out_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        for (what, current, status) in &states {
            cx.update(|cx| pretend(current, status.clone(), cx));
            // The start screen shows only when no collection was open.
            let _ = std::fs::remove_file(home.path().join("home/.local/state/butter/recent.json"));
            let mut workspace = None;
            let window = cx
                .open_window(size(px(1000.0), px(640.0)), |window, cx| {
                    let mut settings = crate::settings::Settings::default();
                    settings.appearance = appearance;
                    settings.vim_mode = true;
                    settings.check_for_updates = *what == "installed" || *what == "latest";
                    settings.install_updates = *what == "installed";
                    let open = (*what != "start").then(|| root.clone());
                    let view = cx.new(|cx| {
                        crate::workspace::Workspace::new(settings, None, open, window, cx)
                    });
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_component::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = workspace.unwrap();
            cx.simulate_window_scale_factor_change(window.into(), 2.0);
            cx.run_until_parked();
            if !matches!(*what, "start" | "bar") {
                cx.update_window(window.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        w.open_settings(crate::settings_dialog::Section::About, window, cx);
                    });
                })
                .unwrap();
            }
            cx.update(|cx| {
                let vim = (*what == "bar").then(|| butter_vim::Status {
                    mode: butter_vim::Mode::Normal,
                    one_command: false,
                    keys: String::new(),
                    command_line: None,
                    recording: None,
                    message: None,
                });
                crate::vim_mode::show(workspace.entity_id(), vim, cx);
            });
            for _ in 0..2 {
                cx.run_until_parked();
                cx.update_window(window.into(), |_, window, _| window.refresh())
                    .unwrap();
                cx.advance_clock(std::time::Duration::from_millis(250));
            }
            cx.run_until_parked();
            let path = dir.join(format!("about-{what}-{name}.png"));
            let image = cx.capture_screenshot(window.into()).unwrap();
            image.save(&path).unwrap();
            println!("{}", path.display());
        }
    }
}
