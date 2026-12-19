//! The open requests: their tabs, which one is shown, and history.
//!
//! Three ways to work, from the `tabMode` setting:
//!
//! - **Tabs**: every request opened gets a tab.
//! - **Preview**: a single click shows a request in a preview tab, drawn in
//!   italics, that the next single click replaces. Editing it, a double click,
//!   or Enter keeps it.
//! - **None**: one request at a time, with Back and Forward. Requests with
//!   unsaved edits stay open out of sight, so nothing is lost by moving on.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::{Collection, Node};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, MouseButton, MouseUpEvent, ParentElement as _, Render, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, img, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
};

use crate::request_view::{RequestView, RequestViewEvent};
use crate::session::Session;
use crate::settings::TabMode;
use crate::sidebar::method_label;
use crate::theme;
use crate::var_scope::CollectionVars;

pub const TAB_BAR_HEIGHT: f32 = 36.0;
/// How many closed tabs Ctrl+Shift+T can bring back.
const CLOSED_LIMIT: usize = 20;
/// How far Back can go.
const HISTORY_LIMIT: usize = 100;

pub enum EditorEvent {
    /// Another request is shown, or none.
    Shown(Option<PathBuf>),
    Notice(String),
}

struct OpenTab {
    view: Entity<RequestView>,
    /// Replaced by the next request previewed.
    preview: bool,
    _subscription: Subscription,
}

pub struct Editor {
    collection: Arc<Collection>,
    /// What the collection gives every request's variables.
    vars: Arc<CollectionVars>,
    /// The chosen environment and captured values, for every request.
    session: Entity<Session>,
    mode: TabMode,
    tabs: Vec<OpenTab>,
    active: Option<usize>,
    /// Recently closed, newest last.
    closed: Vec<PathBuf>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    scroll: ScrollHandle,
}

impl EventEmitter<EditorEvent> for Editor {}

impl Editor {
    pub fn new(collection: Arc<Collection>, session: Entity<Session>, mode: TabMode) -> Self {
        Self {
            vars: Arc::new(CollectionVars::new(Arc::clone(&collection))),
            session,
            collection,
            mode,
            tabs: Vec::new(),
            active: None,
            closed: Vec::new(),
            back: Vec::new(),
            forward: Vec::new(),
            scroll: ScrollHandle::new(),
        }
    }

    fn position(&self, path: &Path, cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.view.read(cx).path() == path)
    }

    fn active_path(&self, cx: &App) -> Option<PathBuf> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| t.view.read(cx).path().to_owned())
    }

    /// The paths of the open requests, in tab order.
    #[cfg(test)]
    pub fn open_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .map(|t| t.view.read(cx).path().to_owned())
            .collect()
    }

    pub fn active_view(&self) -> Option<&Entity<RequestView>> {
        self.active
            .and_then(|ix| self.tabs.get(ix))
            .map(|t| &t.view)
    }

    /// Requests with unsaved edits.
    pub fn dirty(&self, cx: &App) -> Vec<Entity<RequestView>> {
        self.tabs
            .iter()
            .filter(|t| t.view.read(cx).is_dirty())
            .map(|t| t.view.clone())
            .collect()
    }

    // ----- Opening and showing -----

    /// Shows the request at `path`. `keep` is false for a single click in the
    /// tree, which previews it when previews are on.
    pub fn open(&mut self, path: &Path, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let keep = keep || self.mode != TabMode::Preview;
        if let Some(ix) = self.position(path, cx) {
            if keep {
                self.tabs[ix].preview = false;
            }
            self.activate(ix, true, cx);
            return;
        }
        let Some(Node::Request(entry)) = self.collection.find(path) else {
            return;
        };
        let request = entry.request.clone();
        let vars = Arc::clone(&self.vars);
        let session = self.session.clone();
        let view =
            cx.new(|cx| RequestView::new(vars, session, path.to_owned(), request, window, cx));
        let subscription = cx.subscribe_in(&view, window, Self::on_view_event);
        let tab = OpenTab {
            view,
            preview: !keep,
            _subscription: subscription,
        };

        // A new preview takes the place of the old one, unless that has
        // edits waiting to be saved.
        let replace = self
            .tabs
            .iter()
            .position(|t| t.preview && !t.view.read(cx).is_dirty())
            .filter(|_| !keep);
        let ix = if let Some(ix) = replace {
            self.tabs[ix] = tab;
            ix
        } else {
            let ix = self.active.map_or(self.tabs.len(), |a| a + 1);
            self.tabs.insert(ix, tab);
            ix
        };
        self.activate(ix, true, cx);
    }

    fn activate(&mut self, ix: usize, record: bool, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        if self.active != Some(ix)
            && record
            && let Some(previous) = self.active_path(cx)
        {
            self.back.push(previous);
            if self.back.len() > HISTORY_LIMIT {
                self.back.remove(0);
            }
            self.forward.clear();
        }
        self.active = Some(ix);
        if self.mode == TabMode::None {
            self.drop_hidden_clean(cx);
        }
        self.scroll.scroll_to_item(self.active.unwrap_or(0));
        cx.emit(EditorEvent::Shown(self.active_path(cx)));
        cx.notify();
    }

    /// Without tabs, only the request shown and those with unsaved edits
    /// stay open.
    fn drop_hidden_clean(&mut self, cx: &App) {
        let Some(active) = self.active else {
            return;
        };
        let shown = self.tabs[active].view.clone();
        self.tabs
            .retain(|t| t.view == shown || t.view.read(cx).is_dirty());
        self.active = self.tabs.iter().position(|t| t.view == shown);
    }

    pub fn next_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.activate((ix + 1) % self.tabs.len(), true, cx);
        }
    }

    pub fn previous_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            let len = self.tabs.len();
            self.activate((ix + len - 1) % len, true, cx);
        }
    }

    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(true, window, cx);
    }

    pub fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.travel(false, window, cx);
    }

    fn travel(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_path(cx);
        loop {
            let next = if back {
                self.back.pop()
            } else {
                self.forward.pop()
            };
            let Some(path) = next else {
                return;
            };
            // Skip requests that no longer exist.
            if self.position(&path, cx).is_none()
                && !matches!(self.collection.find(&path), Some(Node::Request(_)))
            {
                continue;
            }
            if let Some(current) = current {
                if back {
                    self.forward.push(current);
                } else {
                    self.back.push(current);
                }
            }
            let (back_stack, forward_stack) = (self.back.clone(), self.forward.clone());
            self.open(&path, true, window, cx);
            // Opening records history of its own; travel keeps its stacks.
            self.back = back_stack;
            self.forward = forward_stack;
            return;
        }
    }

    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(path) = self.closed.pop() {
            if matches!(self.collection.find(&path), Some(Node::Request(_))) {
                self.open(&path, true, window, cx);
                return;
            }
        }
    }

    // ----- Saving and closing -----

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view().cloned() {
            view.update(cx, super::request_view::RequestView::save)
                .detach();
        }
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.close(ix, window, cx);
        }
    }

    /// Closes tab `ix`, asking first when it has unsaved edits.
    fn close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let view = tab.view.clone();
        if !view.read(cx).is_dirty() {
            self.remove(&view, cx);
            return;
        }
        let name = view.read(cx).name().to_owned();
        let this = cx.entity().downgrade();
        confirm_unsaved(
            &format!("Save changes to “{name}”?"),
            vec![view.clone()],
            window,
            cx,
            move |saved, _, cx| {
                if saved {
                    this.update(cx, |this, cx| this.remove(&view, cx)).ok();
                }
            },
        );
    }

    fn remove(&mut self, view: &Entity<RequestView>, cx: &mut Context<Self>) {
        let Some(ix) = self.tabs.iter().position(|t| &t.view == view) else {
            return;
        };
        let tab = self.tabs.remove(ix);
        self.closed.push(tab.view.read(cx).path().to_owned());
        if self.closed.len() > CLOSED_LIMIT {
            self.closed.remove(0);
        }
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(active) if active > ix => Some(active - 1),
            // The closed tab was shown: show its right neighbour, or the
            // left one at the end.
            Some(active) if active == ix => Some(ix.min(self.tabs.len() - 1)),
            other => other,
        };
        cx.emit(EditorEvent::Shown(self.active_path(cx)));
        cx.notify();
    }

    // ----- Keeping up with the files -----

    /// The collection as read again from disk.
    pub fn set_collection(
        &mut self,
        collection: Arc<Collection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.vars = Arc::new(CollectionVars::new(Arc::clone(&collection)));
        self.collection = collection;
        let mut gone = Vec::new();
        for tab in &self.tabs {
            let vars = Arc::clone(&self.vars);
            tab.view
                .update(cx, |view, cx| view.set_collection_vars(vars, cx));
            let path = tab.view.read(cx).path().to_owned();
            match self.collection.find(&path) {
                Some(Node::Request(entry)) => {
                    let request = entry.request.clone();
                    tab.view
                        .update(cx, |view, cx| view.disk_changed(&request, window, cx));
                }
                _ if tab.view.read(cx).is_dirty() => {
                    tab.view
                        .update(cx, super::request_view::RequestView::set_missing);
                }
                _ => gone.push(tab.view.clone()),
            }
        }
        for view in gone {
            self.remove(&view, cx);
        }
        cx.notify();
    }

    /// A request or folder was renamed or moved in the tree.
    pub fn moved(&mut self, old: &Path, new: &Path, cx: &mut Context<Self>) {
        let remap = |p: &Path| p.strip_prefix(old).ok().map(|rest| new.join(rest));
        for tab in &self.tabs {
            let path = tab.view.read(cx).path().to_owned();
            if let Some(path) = remap(&path) {
                tab.view.update(cx, |view, cx| view.set_path(path, cx));
            }
        }
        for path in self
            .back
            .iter_mut()
            .chain(&mut self.forward)
            .chain(&mut self.closed)
        {
            if let Some(new) = remap(path) {
                *path = new;
            }
        }
        cx.emit(EditorEvent::Shown(self.active_path(cx)));
        cx.notify();
    }

    /// A request or folder was deleted from the tree: its tabs close, edits
    /// or not, since the person asked for it to go.
    pub fn deleted(&mut self, path: &Path, cx: &mut Context<Self>) {
        let doomed: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.view.read(cx).path().starts_with(path))
            .map(|t| t.view.clone())
            .collect();
        for view in doomed {
            self.remove(&view, cx);
        }
        self.closed.retain(|p| !p.starts_with(path));
    }

    fn on_view_event(
        &mut self,
        view: &Entity<RequestView>,
        event: &RequestViewEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RequestViewEvent::Changed => cx.notify(),
            RequestViewEvent::Engaged => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| &t.view == view)
                    && tab.preview
                {
                    tab.preview = false;
                    cx.notify();
                }
            }
            RequestViewEvent::Notice(message) => cx.emit(EditorEvent::Notice(message.clone())),
        }
    }

    // ----- Drawing -----

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let (border, background, selected_bg) = (theme.border, colors.panel, theme.background);
        let tabs: Vec<AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(ix, tab)| self.render_tab(ix, tab, selected_bg, cx))
            .collect();
        h_flex()
            .id("tabs")
            .h(px(TAB_BAR_HEIGHT))
            .flex_none()
            .bg(background)
            .border_b_1()
            .border_color(border)
            .overflow_x_scroll()
            .track_scroll(&self.scroll)
            .children(tabs)
    }

    fn render_tab(
        &self,
        ix: usize,
        tab: &OpenTab,
        selected_bg: gpui::Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme::colors(cx);
        let border = cx.theme().border;
        let view = tab.view.read(cx);
        let active = self.active == Some(ix);
        let dirty = view.is_dirty();
        let method = view.method();
        let group: gpui::SharedString = format!("tab-{ix}").into();
        h_flex()
            .id(("tab", ix))
            .group(group.clone())
            .h_full()
            .flex_none()
            .max_w(px(220.0))
            .pl_3()
            .pr_1()
            .gap_2()
            .border_r_1()
            .border_color(border)
            .cursor_pointer()
            .when(active, |d| d.bg(selected_bg))
            .when(!active, |d| d.text_color(colors.text_secondary))
            .child(
                div()
                    .flex_none()
                    .font_family("JetBrains Mono")
                    .font_bold()
                    .text_size(px(10.5))
                    .text_color(method.map_or(colors.method_other, |m| colors.method(m)))
                    .child(method.map_or("—", method_label)),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(tab.preview, gpui::Styled::italic)
                    .child(view.name().to_owned()),
            )
            .child(
                div()
                    .size(px(20.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(colors.accent_text)
                            .when(!dirty, gpui::Styled::invisible)
                            .group_hover(group.clone(), gpui::Styled::invisible),
                    )
                    .child(
                        div()
                            .absolute()
                            .invisible()
                            .group_hover(group, gpui::Styled::visible)
                            .child(
                                Button::new(("close-tab", ix))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            cx.stop_propagation();
                                            this.close(ix, window, cx);
                                        },
                                    )),
                            ),
                    ),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.click_count() > 1
                    && let Some(tab) = this.tabs.get_mut(ix)
                {
                    tab.preview = false;
                }
                this.activate(ix, true, cx);
            }))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseUpEvent, window, cx| this.close(ix, window, cx)),
            )
            .into_any_element()
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.active_view() {
            Some(view) => view.clone().into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(img("logo.svg").size(px(96.0)).opacity(0.12))
                .into_any_element(),
        };
        gpui_component::v_flex()
            .size_full()
            .when(self.mode != TabMode::None && !self.tabs.is_empty(), |d| {
                d.child(self.render_tabs(cx))
            })
            .child(div().flex_1().min_h_0().child(body))
    }
}

/// Asks whether to save `views` before going on. `done` runs with true when
/// the edits were saved or thrown away, and false when the person cancelled
/// or saving failed.
pub fn confirm_unsaved(
    title: &str,
    views: Vec<Entity<RequestView>>,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let title = title.to_owned();
    let done = std::rc::Rc::new(done);
    window.open_dialog(cx, move |dialog, _, _| {
        let (save_views, discard_views) = (views.clone(), views.clone());
        let (on_save, on_discard, on_cancel) = (done.clone(), done.clone(), done.clone());
        dialog
            .title(title.clone())
            .w(px(420.0))
            .child("Your edits will be lost if you don't save them.")
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .debug_selector(|| "cancel".to_owned())
                            .label("Cancel")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                on_cancel(false, window, cx);
                            }),
                    )
                    .child(
                        Button::new("discard")
                            .debug_selector(|| "discard".to_owned())
                            .label("Don't save")
                            .with_variant(ButtonVariant::Danger)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                for view in &discard_views {
                                    view.update(cx, |view, cx| view.revert(window, cx));
                                }
                                on_discard(true, window, cx);
                            }),
                    )
                    .child(
                        Button::new("save")
                            .debug_selector(|| "save".to_owned())
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                let saves: Vec<Task<bool>> = save_views
                                    .iter()
                                    .map(|v| v.update(cx, super::request_view::RequestView::save))
                                    .collect();
                                let on_save = on_save.clone();
                                window
                                    .spawn(cx, async move |cx| {
                                        let mut ok = true;
                                        for save in saves {
                                            ok &= save.await;
                                        }
                                        cx.update(|window, cx| on_save(ok, window, cx)).ok();
                                    })
                                    .detach();
                            }),
                    ),
            )
    });
}

#[cfg(test)]
mod ui_tests;
