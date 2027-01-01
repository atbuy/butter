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

fn divider(cx: &mut VisualTestContext) -> gpui::Point<Pixels> {
    cx.debug_bounds("split-edge").unwrap().center()
}

/// Drags the divider to `x`.
fn drag_to(x: f32, cx: &mut VisualTestContext) {
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    let from = divider(cx);
    let to = gpui::point(px(x), from.y);
    cx.simulate_mouse_down(from, left, none);
    cx.simulate_mouse_move(from + gpui::point(px(10.), px(0.)), left, none);
    cx.simulate_mouse_move(to, left, none);
    cx.simulate_mouse_up(to, left, none);
}

fn double_click_divider(cx: &mut VisualTestContext) {
    let position = divider(cx);
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            position,
            modifiers,
            button,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position,
            modifiers,
            button,
            click_count,
        });
    }
}

/// Lets the sizes be saved.
fn wait_for_save(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

#[gpui::test]
fn the_response_keeps_its_size_for_every_request_and_after_a_restart(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let near = |a: Pixels, b: f32| assert!((f32::from(a) - b).abs() < 2., "{a:?} is not {b}");
    let usual = {
        let (_w, cx) = window(Some(f.root.clone()), cx);
        cx.simulate_keystrokes("end enter");
        let usual = resized(1200., 800., cx)[0];
        near(usual.right(), 730.);
        drag_to(850., cx);
        near(panes(cx)[0].right(), 850.);
        // Another request has it there too.
        cx.dispatch_action(crate::actions::FocusSidebar);
        cx.simulate_keystrokes("up enter");
        near(panes(cx)[0].right(), 850.);
        // It is a share of the room, and neither pane gets too small.
        near(
            resized(1500., 800., cx)[0].right(),
            260. + 1240. * 590. / 940.,
        );
        resized(1200., 800., cx);
        drag_to(1190., cx);
        near(panes(cx)[1].size.width, 280.);
        drag_to(850., cx);
        wait_for_save(cx);
        usual
    };
    let (_w, cx) = window(Some(f.root.clone()), cx);
    cx.simulate_keystrokes("end enter");
    near(resized(1200., 800., cx)[0].right(), 850.);
    double_click_divider(cx);
    assert_eq!(panes(cx)[0], usual);
}

/// Shows the last request's Git history, or the Git panel, once the
/// repository was read.
fn show_git(history: bool, cx: &mut VisualTestContext) {
    if history {
        cx.simulate_keystrokes("end enter");
    }
    for _ in 0..500 {
        if history {
            cx.dispatch_action(crate::actions::GitHistory);
        } else {
            cx.dispatch_action(crate::actions::ShowGitPanel);
        }
        cx.run_until_parked();
        let name = if history {
            "git-commits-and-file"
        } else {
            "git-changes-and-diff"
        };
        if cx.debug_bounds(name).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("nothing of Git shown within 5 seconds");
}

#[gpui::test]
fn the_git_lists_are_dragged_and_stay_so(cx: &mut TestAppContext) {
    let f = fixture(cx);
    for args in [
        "init -q -b main",
        "add -A",
        "-c user.name=Ada -c user.email=ada@example.test commit -q -m Start",
    ] {
        let done = std::process::Command::new("git")
            .args(args.split(' '))
            .current_dir(&f.root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args}: {done:?}");
    }
    let width = |cx: &mut VisualTestContext| f32::from(panes(cx)[0].size.width);
    for (history, usual) in [(false, 320.), (true, 260.)] {
        {
            let (_w, cx) = window(Some(f.root.clone()), cx);
            cx.simulate_resize(size(px(1200.), px(800.)));
            show_git(history, cx);
            assert_eq!(width(cx), usual);
            drag_to(260. + 400., cx);
            assert_eq!(width(cx), 400.);
            // It keeps its width in a larger window.
            assert_eq!(f32::from(resized(1500., 800., cx)[0].size.width), 400.);
            wait_for_save(cx);
        }
        let (_w, cx) = window(Some(f.root.clone()), cx);
        cx.simulate_resize(size(px(1200.), px(800.)));
        show_git(history, cx);
        assert_eq!(width(cx), 400.);
        double_click_divider(cx);
        assert_eq!(width(cx), usual);
        assert!(is_stacked(resized(640., 620., cx)));
        if !history {
            // The smallest window still has room for a change below the
            // commit message.
            let [list, diff] = resized(640., 420., cx);
            assert!(list.size.height >= px(170.), "{list:?}");
            assert!(diff.size.height >= px(90.), "{diff:?}");
        }
    }
}
