//! Two panes with a divider that can be dragged: side by side where both
//! fit, otherwise the second below the first. Each pane scrolls by itself.

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, Global, Pixels, Size, Window, div, px};
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};

/// The least width of each pane when they are side by side, unless
/// [`Split::least`] says otherwise.
const LEAST: [f32; 2] = [320.0, 280.0];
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
    fn within(size: Size<Pixels>, least: [f32; 2]) -> Self {
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        if width < least[0] + least[1] {
            Self::Stacked((height / 2.0).floor().min(LEAST_HEIGHT))
        } else {
            Self::SideBySide
        }
    }
}

/// The room the last split had: a new one is laid out for the same, so
/// opening a request in a narrow window doesn't show it side by side first.
struct Last(Size<Pixels>);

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
    least: [f32; 2],
    first_width: Option<f32>,
}

impl Split {
    pub fn new(id: &'static str, first: impl IntoElement, second: impl IntoElement) -> Self {
        Self {
            id,
            first: first.into_any_element(),
            second: second.into_any_element(),
            least: LEAST,
            first_width: None,
        }
    }

    /// The least width of each pane when they are side by side.
    pub fn least(mut self, first: f32, second: f32) -> Self {
        self.least = [first, second];
        self
    }

    /// How wide the first pane is until the divider is dragged, in place of
    /// half the room.
    pub fn first_width(mut self, width: f32) -> Self {
        self.first_width = Some(width);
        self
    }
}

impl RenderOnce for Split {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let least_widths = self.least;
        let state = window.use_keyed_state(self.id, cx, |_, cx| State {
            layout: cx
                .try_global::<Last>()
                .map_or_else(Layout::default, |last| Layout::within(last.0, least_widths)),
            side_by_side: cx.new(|_| ResizableState::default()),
            stacked: cx.new(|_| ResizableState::default()),
        });
        let shown = state.read(cx);
        let layout = shown.layout;
        let (panes, least) = match layout {
            Layout::SideBySide => (
                h_resizable("side-by-side").with_state(&shown.side_by_side),
                least_widths,
            ),
            Layout::Stacked(least) => (
                v_resizable("stacked").with_state(&shown.stacked),
                [least; 2],
            ),
        };
        let measure = gpui::canvas(
            move |bounds, window, cx| {
                let now = Layout::within(bounds.size, least_widths);
                if now != layout {
                    // Drawing is under way: change it afterwards.
                    window.defer(cx, move |_, cx| {
                        cx.set_global(Last(bounds.size));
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
        let mut first = pane(self.first, least[0], "split-first");
        if let (Layout::SideBySide, Some(width)) = (layout, self.first_width) {
            first = first.size(px(width));
        }
        div()
            .id(self.id)
            .relative()
            .size_full()
            .child(measure)
            .child(
                panes
                    .child(first)
                    .child(pane(self.second, least[1], "split-second")),
            )
    }
}
