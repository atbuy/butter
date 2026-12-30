//! The request and its response, and a run and its responses, in windows too
//! narrow to have them side by side. The API spec tab is in `api_spec`.

use gpui::{Bounds, Pixels};

use super::*;

fn panes(cx: &mut VisualTestContext) -> [Bounds<Pixels>; 2] {
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    ["split-first", "split-second"].map(|name| {
        cx.debug_bounds(name)
            .unwrap_or_else(|| panic!("nothing drawn for {name}"))
    })
}

pub(super) fn is_stacked([first, second]: [Bounds<Pixels>; 2]) -> bool {
    second.top() >= first.bottom() && second.left() == first.left()
}

/// Resizes the window, and checks that both panes are inside it.
pub(super) fn resized(width: f32, height: f32, cx: &mut VisualTestContext) -> [Bounds<Pixels>; 2] {
    cx.simulate_resize(size(px(width), px(height)));
    let panes = panes(cx);
    for pane in panes {
        assert!(pane.right() <= px(width), "{pane:?} in {width}x{height}");
        assert!(pane.bottom() <= px(height), "{pane:?} in {width}x{height}");
        assert!(pane.size.height >= px(70.), "{pane:?} in {width}x{height}");
    }
    panes
}

fn follow_the_window(cx: &mut VisualTestContext) {
    assert!(!is_stacked(resized(1280., 820., cx)));
    assert!(is_stacked(resized(700., 820., cx)));
    // The smallest the window can be.
    assert!(is_stacked(resized(640., 420., cx)));
    // Hiding the sidebar makes room.
    cx.dispatch_action(crate::actions::ToggleSidebar);
    assert!(!is_stacked(resized(640., 420., cx)));
    cx.dispatch_action(crate::actions::ToggleSidebar);
    assert!(is_stacked(resized(640., 420., cx)));
    assert!(!is_stacked(resized(1280., 820., cx)));
}

#[gpui::test]
fn the_response_goes_below_the_request_in_a_narrow_window(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let server = serve(all_but_health);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end enter");
    assert!(shown(&w, cx).is_some());
    follow_the_window(cx);
}

#[gpui::test]
fn a_runs_response_goes_below_its_requests_in_a_narrow_window(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let server = serve(all_but_health);
    let (_w, cx) = open_with_server(&f, server.port, cx);
    cx.dispatch_action(crate::actions::RunCollection);
    follow_the_window(cx);
}

#[gpui::test]
fn each_layout_keeps_its_own_divider(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let server = serve(all_but_health);
    let (_w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end enter");
    let wide = resized(1280., 820., cx);
    let [first, _] = resized(700., 820., cx);

    let from = gpui::point(first.center().x, first.bottom());
    let to = from + gpui::point(px(0.), px(120.));
    let none = gpui::Modifiers::none();
    cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
    let nudged = from + gpui::point(px(0.), px(10.));
    cx.simulate_mouse_move(nudged, gpui::MouseButton::Left, none);
    cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    let dragged = panes(cx);
    let moved = dragged[0].bottom() - first.bottom();
    assert!((moved - px(120.)).abs() < px(6.), "moved by {moved:?}");

    assert_eq!(resized(1280., 820., cx), wide);
    assert_eq!(resized(700., 820., cx), dragged);
}
