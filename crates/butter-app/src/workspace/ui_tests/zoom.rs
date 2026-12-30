//! Zooming the window. Pointer events come from the platform window, which
//! knows nothing of the zoom, so a click has to land where a thing is seen.

use gpui::{Modifiers, Pixels, Point, ScrollDelta, ScrollEvent};

use super::*;
use crate::zoom::Zoom;

/// The zoom in percent, and the width that leaves for the content.
fn zoomed(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> (u16, i32) {
    cx.run_until_parked();
    let kept = cx.read_entity(w, |w, _| u16::from(w.settings.zoom));
    let (factor, width) = cx.update(|window, _| (window.zoom(), window.viewport_size().width));
    assert!((factor - f32::from(kept) / 100.0).abs() < 0.001);
    #[allow(clippy::cast_possible_truncation, reason = "a window's width")]
    (kept, f32::from(width).round() as i32)
}

/// Where the middle of `name` is seen, in the platform window's pixels.
fn seen(name: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let zoom = cx.update(|window, _| window.zoom());
    let bounds = cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"));
    bounds.center().map(|at| at * zoom)
}

#[gpui::test]
fn keys_zoom_the_window_and_reset_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    assert_eq!(zoomed(&w, cx), (100, 1280));
    assert!(cx.debug_bounds("zoom").is_none());
    cx.simulate_keystrokes("ctrl-+");
    assert_eq!(zoomed(&w, cx), (110, 1164));
    // Without Shift, and on the keypad.
    cx.simulate_keystrokes("ctrl-= ctrl-add");
    assert_eq!(zoomed(&w, cx), (150, 853));
    cx.simulate_keystrokes("ctrl-- ctrl-subtract ctrl-- ctrl--");
    assert_eq!(zoomed(&w, cx), (90, 1422));
    cx.simulate_keystrokes("ctrl-alt-0");
    assert_eq!(zoomed(&w, cx), (100, 1280));
    // It stops at the ends.
    for _ in 0..12 {
        cx.simulate_keystrokes("ctrl-+");
    }
    assert_eq!(zoomed(&w, cx), (200, 640));
    for _ in 0..12 {
        cx.simulate_keystrokes("ctrl--");
    }
    assert_eq!(zoomed(&w, cx), (50, 2560));
}

#[gpui::test]
fn it_works_while_a_dialog_is_open(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.simulate_keystrokes("ctrl-, ctrl-+");
    assert_eq!(zoomed(&w, cx).0, 110);
    let at = seen("zoom-in", cx);
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(zoomed(&w, cx).0, 125);
    let at = seen("zoom-reset", cx);
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(zoomed(&w, cx).0, 100);
    assert!(cx.debug_bounds("zoom-reset").is_none());
}

#[gpui::test]
fn the_pointer_and_resizing_follow_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    for (keys, percent) in [("ctrl-+ ctrl-+ ctrl-+", 150), ("ctrl-- ctrl--", 80)] {
        cx.simulate_keystrokes(keys);
        assert_eq!(zoomed(&w, cx).0, percent);
        let at = seen("zoom", cx);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        let there = cx.update(|window, _| window.mouse_position());
        let bounds = cx.debug_bounds("zoom").unwrap();
        assert!(bounds.contains(&there), "{there:?} isn't in {bounds:?}");
        cx.simulate_click(at, Modifiers::default());
        assert_eq!(zoomed(&w, cx).0, 100, "a click on {percent}% resets it");
    }
    // Resizing or moving the window keeps it.
    cx.simulate_keystrokes("ctrl-+ ctrl-+ ctrl-+");
    cx.simulate_resize(size(px(900.), px(600.)));
    assert_eq!(zoomed(&w, cx), (150, 600));
}

#[gpui::test]
fn scrolling_moves_the_content_with_the_fingers(cx: &mut TestAppContext) {
    let seen = LastScroll::default();
    let (_, cx) = cx.add_window_view(|_, _| Scrolled(seen.clone()));
    cx.update(|window, cx| window.set_zoom(2.0, cx));
    cx.run_until_parked();
    cx.simulate_event(ScrollEvent {
        position: gpui::point(px(100.), px(60.)),
        delta: ScrollDelta::Pixels(gpui::point(px(0.), px(-30.))),
        ..ScrollEvent::default()
    });
    assert_eq!(
        *seen.borrow(),
        Some((gpui::point(px(50.), px(30.)), px(-15.)))
    );
}

/// Where the last scroll was and how far it went.
type LastScroll = std::rc::Rc<std::cell::RefCell<Option<(Point<Pixels>, Pixels)>>>;

struct Scrolled(LastScroll);

impl gpui::Render for Scrolled {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, Styled as _};
        let seen = self.0.clone();
        gpui::div().size_full().on_scroll(move |event, _, _| {
            let by = event.delta.pixel_delta(px(10.)).y;
            *seen.borrow_mut() = Some((event.position, by));
        })
    }
}

#[gpui::test]
fn a_window_opens_with_the_zoom_kept(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let mut settings = Settings::default();
        settings.zoom = Zoom::try_from(125).unwrap();
        let w = cx.new(|cx| Workspace::new(settings, None, Some(f.root.clone()), window, cx));
        workspace = Some(w.clone());
        Root::new(w, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    assert_eq!(zoomed(&workspace.unwrap(), cx), (125, 800));
}
