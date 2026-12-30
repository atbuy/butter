//! Two panes with a divider that can be dragged: side by side where both
//! fit, otherwise the second below the first. Each pane scrolls by itself.

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, Global, Window, div, px};
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};

const LEAST_FIRST: f32 = 320.0;
const LEAST_SECOND: f32 = 280.0;
/// The least height of each pane when one is below the other, where there is
/// room for two of them.
const LEAST_HEIGHT: f32 = 100.0;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Layout {
    #[default]
    SideBySide,
    /// One below the other, each at least this high.
    Stacked(f32),
}

impl Layout {
    fn within(width: f32, height: f32) -> Self {
        if width < LEAST_FIRST + LEAST_SECOND {
            Self::Stacked((height / 2.0).floor().min(LEAST_HEIGHT))
        } else {
            Self::SideBySide
        }
    }
}

/// How the last split drawn was laid out: a new one starts the same way, so
/// opening a request in a narrow window doesn't show it side by side first.
#[derive(Default)]
struct Last(Layout);

impl Global for Last {}

/// What a split remembers while it is on screen.
struct State {
    layout: Layout,
    /// Where the divider is, in each layout.
    side_by_side: Entity<ResizableState>,
    stacked: Entity<ResizableState>,
}

#[derive(IntoElement)]
pub struct Split {
    id: &'static str,
    first: AnyElement,
    second: AnyElement,
}

impl Split {
    pub fn new(id: &'static str, first: impl IntoElement, second: impl IntoElement) -> Self {
        Self {
            id,
            first: first.into_any_element(),
            second: second.into_any_element(),
        }
    }
}

impl RenderOnce for Split {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, cx| State {
            layout: cx.default_global::<Last>().0,
            side_by_side: cx.new(|_| ResizableState::default()),
            stacked: cx.new(|_| ResizableState::default()),
        });
        let shown = state.read(cx);
        let layout = shown.layout;
        let (panes, least) = match layout {
            Layout::SideBySide => (
                h_resizable("side-by-side").with_state(&shown.side_by_side),
                [LEAST_FIRST, LEAST_SECOND],
            ),
            Layout::Stacked(least) => (
                v_resizable("stacked").with_state(&shown.stacked),
                [least; 2],
            ),
        };
        let measure = gpui::canvas(
            move |bounds, window, cx| {
                let now = Layout::within(bounds.size.width.into(), bounds.size.height.into());
                if now != layout {
                    // Drawing is under way: change it afterwards.
                    window.defer(cx, move |_, cx| {
                        cx.set_global(Last(now));
                        state.update(cx, |state, cx| {
                            state.layout = now;
                            cx.notify();
                        });
                    });
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        let pane = |content: AnyElement, least: f32, name: &'static str| {
            resizable_panel().size_range(px(least)..px(f32::MAX)).child(
                div()
                    .debug_selector(move || name.to_owned())
                    .size_full()
                    .child(content),
            )
        };
        div()
            .id(self.id)
            .relative()
            .size_full()
            .child(measure)
            .child(
                panes
                    .child(pane(self.first, least[0], "split-first"))
                    .child(pane(self.second, least[1], "split-second")),
            )
    }
}
