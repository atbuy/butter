//! A one-line field that knows about `{{variables}}`: it colours them, marks
//! the unknown ones, completes names after `{{`, and shows where a variable
//! is set when the pointer rests on it. It can also suggest whole values,
//! such as header names.
//!
//! The field itself is the toolkit's input; this wraps it. Its owner keeps
//! the [`InputState`] for reading and setting the text and for its events.

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use butter_core::vars::{open_placeholder, placeholders};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Bounds, Context, Entity, EntityInputHandler as _, InteractiveElement as _, IntoElement,
    MouseButton, MouseMoveEvent, ParentElement as _, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, anchored, deferred,
    div, px,
};
use gpui_component::input::{
    Enter, Escape, IndentInline, InputEvent, InputState, MoveDown, MoveUp,
};
use gpui_component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::theme;
use crate::ui;
use crate::var_scope::{self, VarScope, short_value};

/// How long the pointer rests on a variable before its card shows.
const HOVER_DELAY: Duration = Duration::from_millis(350);
/// Rows a menu shows at once.
const MENU_ROWS: usize = 8;

/// One entry of a suggestion menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: SharedString,
    /// The text the chosen entry puts in place of what was typed.
    pub insert: String,
    /// Shown beside the label: a variable's value.
    pub detail: Option<SharedString>,
    /// Shown under the menu for the selected entry: where a variable is set.
    pub note: Option<SharedString>,
}

impl Suggestion {
    pub fn plain(text: &str) -> Self {
        Self {
            label: text.to_owned().into(),
            insert: text.to_owned(),
            detail: None,
            note: None,
        }
    }
}

/// Suggestions for the whole field, from its text.
pub type Suggest = Rc<dyn Fn(&str, &App) -> Vec<Suggestion>>;

struct Menu {
    items: Vec<Suggestion>,
    selected: usize,
    /// What the chosen entry replaces.
    replace: Range<usize>,
    /// Where the menu hangs from: the `{{`, or the whole field.
    anchor: Option<Range<usize>>,
}

struct Hovered {
    range: Range<usize>,
    name: String,
}

pub struct VarInput {
    state: Entity<InputState>,
    scope: Option<Entity<VarScope>>,
    suggest: Option<Suggest>,
    menu: Option<Menu>,
    /// Escape just put back the earlier text: the change it reports isn't
    /// typing, and opens no menu.
    restored: bool,
    hovered: Option<Hovered>,
    hover_task: Task<()>,
    /// The text the colours were last worked out for.
    decorated: Option<SharedString>,
    look: Look,
    /// Sees a paste first, and takes it by returning true.
    paste: Option<PasteHandler>,
    _subscriptions: Vec<Subscription>,
}

type PasteHandler = std::rc::Rc<dyn Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool>;

/// How the field is drawn.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent switches")]
struct Look {
    /// Without a border, as in a table.
    plain: bool,
    small: bool,
    /// A button to show a masked field's text.
    mask_toggle: bool,
    readonly: bool,
}

impl VarInput {
    /// Wraps `state`. Without a scope, variables are left alone.
    pub fn new(
        state: Entity<InputState>,
        scope: Option<Entity<VarScope>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut subscriptions =
            vec![
                cx.subscribe_in(&state, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Change => {
                            this.decorate(cx);
                            if !std::mem::take(&mut this.restored) {
                                this.update_menu(window, cx);
                            }
                        }
                        InputEvent::Blur => this.close_menu(cx),
                        _ => {}
                    }
                }),
                // Text set from elsewhere (reloads, the URL and its params
                // following each other) is coloured too.
                cx.observe(&state, |this, _, cx| this.decorate(cx)),
                cx.observe_global::<theme::Colors>(|this, cx| {
                    this.decorated = None;
                    this.decorate(cx);
                }),
            ];
        if let Some(scope) = &scope {
            subscriptions.push(cx.observe(scope, |this, _, cx| {
                this.decorated = None;
                this.decorate(cx);
            }));
        }
        let mut this = Self {
            state,
            scope,
            suggest: None,
            menu: None,
            restored: false,
            hovered: None,
            hover_task: Task::ready(()),
            decorated: None,
            look: Look::default(),
            paste: None,
            _subscriptions: subscriptions,
        };
        this.decorate(cx);
        this
    }

    /// Lets `handler` see a paste first; when it returns true the text
    /// isn't pasted.
    #[must_use]
    pub fn on_paste(
        mut self,
        handler: impl Fn(&gpui::ClipboardItem, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.paste = Some(std::rc::Rc::new(handler));
        self
    }

    /// Drawn without a border, as in a table.
    #[must_use]
    pub fn plain(mut self) -> Self {
        self.look.plain = true;
        self
    }

    #[must_use]
    pub fn small(mut self) -> Self {
        self.look.small = true;
        self
    }

    /// For a masked field: a button to show the text.
    #[must_use]
    pub fn mask_toggle(mut self) -> Self {
        self.look.mask_toggle = true;
        self
    }

    #[must_use]
    pub fn suggest(mut self, suggest: Suggest) -> Self {
        self.suggest = Some(suggest);
        self
    }

    /// Shows or hides the button that reveals a masked field's text.
    pub fn set_mask_toggle(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.look.mask_toggle != show {
            self.look.mask_toggle = show;
            cx.notify();
        }
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        self.look.readonly = readonly;
    }

    fn decorate(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = &self.scope else {
            return;
        };
        let text = self.state.read(cx).value();
        if self.decorated.as_ref() == Some(&text) {
            return;
        }
        let decorations = var_scope::decorations(&text, scope.read(cx), cx);
        self.decorated = Some(text);
        self.state
            .update(cx, |state, cx| state.set_decorations(decorations, cx));
    }

    // ----- The menu -----

    /// Opens, refreshes or closes the menu for the text and caret.
    fn update_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        if self.look.readonly || !gpui::Focusable::focus_handle(state, cx).is_focused(window) {
            self.close_menu(cx);
            return;
        }
        let text = state.value();
        let cursor = state.cursor();
        let menu = self
            .variable_menu(&text, cursor, cx)
            .or_else(|| self.value_menu(&text, cx));
        let selected = match (&self.menu, &menu) {
            // Keep the selection on the same entry while typing narrows the list.
            (Some(old), Some(new)) => old
                .items
                .get(old.selected)
                .and_then(|item| new.items.iter().position(|i| i.label == item.label))
                .unwrap_or(0),
            _ => 0,
        };
        self.menu = menu.map(|m| Menu { selected, ..m });
        cx.notify();
    }

    fn variable_menu(&self, text: &str, cursor: usize, cx: &App) -> Option<Menu> {
        let scope = self.scope.as_ref()?.read(cx);
        let open = open_placeholder(text, cursor)?;
        let items: Vec<Suggestion> = scope
            .complete(&text[open.typed.clone()])
            .into_iter()
            .map(|(name, def)| Suggestion {
                insert: format!("{name}}}}}"),
                label: name.into(),
                detail: Some(def.shown_value().into()),
                note: Some(def.source),
            })
            .collect();
        (!items.is_empty()).then(|| Menu {
            items,
            selected: 0,
            replace: open.replace,
            anchor: Some(open.typed.start - 2..open.typed.start),
        })
    }

    fn value_menu(&self, text: &str, cx: &App) -> Option<Menu> {
        let suggest = self.suggest.as_ref()?;
        if text.trim().is_empty() {
            return None;
        }
        let items = suggest(text, cx);
        (!items.is_empty()).then_some(Menu {
            items,
            selected: 0,
            replace: 0..text.len(),
            anchor: None,
        })
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn move_selection(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu {
            let len = menu.items.len().cast_signed();
            menu.selected = (menu.selected.cast_signed() + by)
                .rem_euclid(len)
                .cast_unsigned();
            cx.notify();
        }
    }

    /// Puts the entry `ix` in place of what was typed.
    fn accept(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else {
            return;
        };
        let Some(item) = menu.items.get(ix) else {
            return;
        };
        let insert = item.insert.clone();
        self.state.update(cx, |state, cx| {
            let text = state.value();
            let utf16 = |byte: usize| text[..byte.min(text.len())].encode_utf16().count();
            let range = utf16(menu.replace.start)..utf16(menu.replace.end);
            state.replace_text_in_range(Some(range), &insert, window, cx);
        });
        // Inserting reports a change, which may open the menu again; what
        // was just chosen is complete.
        self.menu = None;
        cx.notify();
    }

    /// Runs `f` with the open menu and stops the key there; without a menu
    /// the key goes on to the field.
    fn with_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        if self.menu.is_some() {
            cx.stop_propagation();
            f(self, window, cx);
        }
    }

    // ----- Hover -----

    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.scope.is_none() {
            return;
        }
        let state = self.state.read(cx);
        let found = state
            .input_bounds()
            .contains(&event.position)
            .then(|| {
                let (offset, _) = state.index_for_mouse_position(event.position);
                let text = state.value();
                placeholders(&text)
                    .into_iter()
                    .find(|p| p.range.start <= offset && offset < p.range.end)
            })
            .flatten();
        match found {
            Some(p) if self.hovered.as_ref().is_some_and(|h| h.range == p.range) => {}
            Some(p) => {
                self.hovered = None;
                let hovered = Hovered {
                    range: p.range,
                    name: p.name,
                };
                self.hover_task = cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(HOVER_DELAY).await;
                    this.update(cx, |this, cx| {
                        this.hovered = Some(hovered);
                        cx.notify();
                    })
                    .ok();
                });
                cx.notify();
            }
            None => self.clear_hover(cx),
        }
    }

    fn clear_hover(&mut self, cx: &mut Context<Self>) {
        self.hover_task = Task::ready(());
        if self.hovered.take().is_some() {
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn menu_labels(&self) -> Vec<String> {
        self.menu.as_ref().map_or_else(Vec::new, |m| {
            m.items.iter().map(|i| i.label.to_string()).collect()
        })
    }

    #[cfg(test)]
    pub fn hovered_name(&self) -> Option<&str> {
        self.hovered.as_ref().map(|h| h.name.as_str())
    }

    // ----- Drawing -----

    /// Where a popup under `range` of the text goes, in window coordinates.
    fn below(&self, range: Option<&Range<usize>>, cx: &App) -> Point<Pixels> {
        let state = self.state.read(cx);
        let field = state.input_bounds();
        let bounds: Bounds<Pixels> = range
            .and_then(|r| state.range_to_bounds(r))
            .unwrap_or(field);
        Point::new(bounds.left(), field.bottom() + px(2.0))
    }

    fn render_menu(menu: &Menu, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let first = menu
            .selected
            .saturating_sub(MENU_ROWS - 1)
            .min(menu.items.len().saturating_sub(MENU_ROWS));
        let rows = menu
            .items
            .iter()
            .enumerate()
            .skip(first)
            .take(MENU_ROWS)
            .map(|(ix, item)| {
                h_flex()
                    .id(ix)
                    .h(px(26.0))
                    .px_2()
                    .gap_3()
                    .rounded(theme.radius)
                    .when(ix == menu.selected, |d| d.bg(colors.selected))
                    .hover(|d| d.bg(colors.raised))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.accept(ix, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(item.label.clone()),
                    )
                    .child(div().flex_1())
                    .children(item.detail.clone().map(|detail| {
                        div()
                            .min_w_0()
                            .max_w(px(240.0))
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(colors.text_secondary)
                            .child(detail)
                    }))
            });
        let note = menu.items.get(menu.selected).and_then(|i| i.note.clone());
        v_flex()
            .min_w(px(220.0))
            .max_w(px(520.0))
            .p_1()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_md()
            .children(rows)
            .children(note.map(|note| {
                div()
                    .mt_1()
                    .pt_1()
                    .px_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(px(11.5))
                    .text_color(colors.text_secondary)
                    .child(note)
            }))
    }

    fn render_card(hovered: &Hovered, scope: &VarScope, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let defs = scope.definitions(&hovered.name);
        let winner = defs.iter().position(|d| d.active && d.value.is_some());
        let undefined = !defs.iter().any(|d| d.active);
        v_flex()
            .max_w(px(480.0))
            .p_2()
            .gap_1()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_md()
            .text_size(px(12.0))
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.5))
                    .font_semibold()
                    .text_color(colors.variable)
                    .child(hovered.name.clone()),
            )
            .when(undefined, |d| {
                d.child(div().text_color(theme.warning).child("Not defined"))
            })
            .children(defs.iter().enumerate().map(|(ix, def)| {
                let overridden =
                    def.active && def.value.is_some() && winner.is_some_and(|w| w < ix);
                h_flex()
                    .gap_3()
                    .when(overridden || !def.active, |d| d.opacity(0.55))
                    .child(
                        div()
                            .w(px(190.0))
                            .flex_none()
                            .truncate()
                            .text_color(colors.text_secondary)
                            .child(def.source.clone()),
                    )
                    .child(match &def.value {
                        Some(value) => div()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .when(overridden, gpui::Styled::line_through)
                            .child(short_value(value)),
                        None => div()
                            .text_color(colors.text_secondary)
                            .child(def.shown_value()),
                    })
            }))
    }
}

impl Render for VarInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Variables, URLs and headers are typed exactly: monospaced.
        let mut input = ui::input(&self.state).mono();
        if self.look.plain {
            input = input.plain();
        }
        if self.look.small {
            input = input.small();
        }
        if self.look.mask_toggle {
            input = input.mask_toggle();
        }
        let this = cx.weak_entity();
        input = input.readonly(self.look.readonly).on_restore(move |cx| {
            this.update(cx, |this, _| this.restored = true).ok();
        });
        if let Some(paste) = self.paste.clone() {
            input = input.on_paste(move |item, window, cx| paste(item, window, cx));
        }
        let menu = self.menu.as_ref().map(|menu| {
            let at = self.below(menu.anchor.as_ref(), cx);
            deferred(
                anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.0))
                    .child(Self::render_menu(menu, cx)),
            )
            // Over a dialog the field may be in.
            .with_priority(gpui_base::POPUP_PRIORITY)
        });
        let card = self
            .hovered
            .as_ref()
            .zip(self.scope.as_ref())
            .filter(|_| self.menu.is_none())
            .map(|(hovered, scope)| {
                let at = self.below(Some(&hovered.range), cx);
                deferred(
                    anchored()
                        .position(at)
                        .snap_to_window_with_margin(px(8.0))
                        .child(Self::render_card(hovered, scope.read(cx), cx)),
                )
                .with_priority(gpui_base::POPUP_PRIORITY)
            });
        div()
            .id("var-input")
            .w_full()
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                this.with_menu(window, cx, |this, _, cx| this.move_selection(-1, cx));
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                this.with_menu(window, cx, |this, _, cx| this.move_selection(1, cx));
            }))
            .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                this.with_menu(window, cx, |this, window, cx| {
                    let ix = this.menu.as_ref().map_or(0, |m| m.selected);
                    this.accept(ix, window, cx);
                });
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                this.with_menu(window, cx, |this, window, cx| {
                    let ix = this.menu.as_ref().map_or(0, |m| m.selected);
                    this.accept(ix, window, cx);
                });
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                this.with_menu(window, cx, |this, _, cx| this.close_menu(cx));
            }))
            .on_mouse_move(cx.listener(Self::mouse_moved))
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.clear_hover(cx);
                }
            }))
            .child(input)
            .children(menu)
            .children(card)
    }
}
