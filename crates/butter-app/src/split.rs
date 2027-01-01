//! Two panes with a divider that can be dragged: side by side where both
//! fit, otherwise the second below the first. Each pane scrolls by itself.
//! Where the divider was dragged to is kept, by the split's name: every
//! request has it in the same place, also after a restart. A double click
//! puts it back.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Axis, ClickEvent, DefiniteLength, DragMoveEvent, Entity, Global, Pixels, Size,
    Window, div, px, relative,
};
use gpui_base::InteractiveElementExt as _;
use gpui_component::resizable::resize_handle;

use crate::layout;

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
    Stacked([f32; 2]),
}

/// The least room the panes need.
#[derive(Debug, Clone, Copy)]
struct Least {
    widths: [f32; 2],
    /// The first pane's height, as far as the second keeps its own.
    first_height: f32,
}

impl Layout {
    fn within(size: Size<Pixels>, least: Least) -> Self {
        let (width, height) = (f32::from(size.width), f32::from(size.height));
        if width < least.widths[0] + least.widths[1] {
            let second = (height / 2.0).floor().min(LEAST_HEIGHT);
            let first = least.first_height.min(height - second).max(second);
            Self::Stacked([first, second])
        } else {
            Self::SideBySide
        }
    }
}

/// The room the last split had: a new one is laid out for the same, so
/// opening a request in a narrow window doesn't show it side by side first.
struct Last(Size<Pixels>);

impl Global for Last {}

/// What is dragged at a split's divider: the split's name, as one split can
/// be inside another.
struct Edge(&'static str);

#[derive(IntoElement)]
pub struct Split {
    id: &'static str,
    first: AnyElement,
    second: AnyElement,
    least: Least,
    first_width: Option<f32>,
}

impl Split {
    pub fn new(id: &'static str, first: impl IntoElement, second: impl IntoElement) -> Self {
        Self {
            id,
            first: first.into_any_element(),
            second: second.into_any_element(),
            least: Least {
                widths: LEAST,
                first_height: LEAST_HEIGHT,
            },
            first_width: None,
        }
    }

    /// The least width of each pane when they are side by side.
    pub fn least(mut self, first: f32, second: f32) -> Self {
        self.least.widths = [first, second];
        self
    }

    /// The least height of the first pane when the second is below it, in
    /// place of [`LEAST_HEIGHT`].
    pub fn least_first_height(mut self, height: f32) -> Self {
        self.least.first_height = height;
        self
    }

    /// How wide the first pane is until the divider is dragged, in place of
    /// half the room.
    pub fn first_width(mut self, width: f32) -> Self {
        self.first_width = Some(width);
        self
    }
}

/// Notices when the room fits another layout than the one drawn.
fn measure(state: Entity<Layout>, drawn: Layout, least: Least) -> impl IntoElement {
    gpui::canvas(
        move |bounds, window, cx| {
            let now = Layout::within(bounds.size, least);
            if now != drawn {
                // Drawing is under way: change it afterwards.
                window.defer(cx, move |_, cx| {
                    cx.set_global(Last(bounds.size));
                    state.update(cx, |state, cx| {
                        *state = now;
                        cx.notify();
                    });
                });
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .size_full()
}

impl RenderOnce for Split {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (id, needs) = (self.id, self.least);
        let state = window.use_keyed_state(id, cx, |_, cx| {
            cx.try_global::<Last>()
                .map_or_else(Layout::default, |last| Layout::within(last.0, needs))
        });
        let layout = *state.read(cx);
        let beside = layout == Layout::SideBySide;
        let least = match layout {
            Layout::SideBySide => needs.widths,
            Layout::Stacked(heights) => heights,
        };
        // A list keeps its width when the window changes, halves their share.
        let keeps_width = beside && self.first_width.is_some();
        let divider = layout::divider(id, cx);
        let size: DefiniteLength = match (beside, self.first_width) {
            (true, Some(usual)) => px(divider.beside.unwrap_or(usual)).into(),
            (true, None) => relative(divider.beside.unwrap_or(0.5)),
            (false, _) => relative(divider.above.unwrap_or(0.5)),
        };
        let shown = state.clone();
        let move_to = move |place: Option<f32>, cx: &mut App| {
            let mut divider = layout::divider(id, cx);
            if beside {
                divider.beside = place;
            } else {
                divider.above = place;
            }
            if layout::change(cx, |layout| layout.set_divider(id, divider)) {
                shown.update(cx, |_, cx| cx.notify());
            }
        };
        let move_back = move_to.clone();

        let axis = if beside {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        let edge = resize_handle("split-edge", axis)
            .debug_selector(|| "split-edge".to_owned())
            .on_drag(Edge(id), |_, _, _, cx| cx.new(|_| gpui::Empty))
            .on_double_click(move |_: &ClickEvent, _, cx| move_back(None, cx));
        // The second pane takes what the first leaves, and the first gives
        // way when that is less than the second's least.
        let pane = |content: AnyElement, least: f32, name: &'static str| {
            div()
                .debug_selector(move || name.to_owned())
                .relative()
                .map(|pane| {
                    if beside {
                        pane.h_full().min_w(px(least))
                    } else {
                        pane.w_full().min_h(px(least))
                    }
                })
                .child(div().size_full().overflow_hidden().child(content))
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .relative()
            .size_full()
            .flex()
            .when(!beside, gpui::Styled::flex_col)
            .on_drag_move(move |event: &DragMoveEvent<Edge>, _, cx| {
                if event.drag(cx).0 != id {
                    return;
                }
                let (position, bounds) = (event.event.position, event.bounds);
                let (at, room) = if beside {
                    (position.x - bounds.left(), bounds.size.width)
                } else {
                    (position.y - bounds.top(), bounds.size.height)
                };
                let (at, room) = (f32::from(at), f32::from(room));
                let at = at.min(room - least[1]).max(least[0]);
                let place = if keeps_width {
                    at.round()
                } else {
                    at / room.max(1.0)
                };
                move_to(Some(place), cx);
            })
            .child(measure(state, layout, needs))
            .child(
                pane(self.first, least[0], "split-first")
                    .flex_grow_0()
                    .flex_shrink(1.0)
                    .flex_basis(size),
            )
            .child(
                pane(self.second, least[1], "split-second")
                    .flex_1()
                    .child(edge),
            )
    }
}
