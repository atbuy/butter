//! Toasts: short messages at the top centre of the window, just below the
//! header, about something that just happened. One that would cover what it
//! is about there goes to the bottom right.
//!
//! - Four kinds, each with a tinted icon: success, info, warning, error.
//! - A title and an optional detail line, at most three lines of it shown.
//!   An error whose detail doesn't fit offers "Show error", which opens the
//!   whole text.
//! - They close themselves after four seconds, ten with something to press
//!   such as "Undo", except errors, which stay until closed. The pointer over any toast pauses every timer.
//! - At most three at a time: a fourth takes the place of the oldest. New
//!   ones join at the bottom, so nothing moves when one arrives.
//! - A toast fades in sliding down a few pixels, and fades out when it
//!   closes, the ones below sliding up into its place.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, Context, Entity, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, deferred, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};

use crate::ui::{self, motion};

/// How long a toast stays, pointer away, unless it is an error.
pub const LIFE: Duration = Duration::from_secs(4);

/// How long one with something to press stays.
pub const LIFE_WITH_ACTION: Duration = Duration::from_secs(10);

/// How often the timers move on.
const TICK: Duration = Duration::from_millis(100);

/// The most toasts shown at once.
const MOST: usize = 3;

/// Below the header, with room to breathe.
const TOP: f32 = 46.0 + 10.0;

/// Above the status bar, and from the window's side.
const BOTTOM: f32 = 28.0 + 14.0;
const SIDE: f32 = 14.0;

const WIDTH: f32 = 392.0;
const GAP: f32 = 8.0;

/// How far a toast slides as it arrives.
const TRAVEL: f32 = 8.0;

/// A detail longer than this, or over three lines, may not show whole.
const LONG_DETAIL: usize = 140;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Success,
    Info,
    Warning,
    Error,
}

type Action = Rc<dyn Fn(&mut Window, &mut App)>;

/// A message to show.
#[derive(Clone)]
pub struct Toast {
    kind: Kind,
    title: SharedString,
    detail: Option<SharedString>,
    action: Option<(SharedString, Action)>,
    at_bottom: bool,
    /// See [`close_offer`].
    offer: Option<&'static str>,
}

impl Toast {
    fn new(kind: Kind, title: impl Into<SharedString>) -> Self {
        Self {
            kind,
            title: title.into(),
            detail: None,
            action: None,
            at_bottom: false,
            offer: None,
        }
    }

    pub fn success(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Success, title)
    }

    pub fn info(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Info, title)
    }

    pub fn warning(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Warning, title)
    }

    pub fn error(title: impl Into<SharedString>) -> Self {
        Self::new(Kind::Error, title)
    }

    /// An error from a message such as "Couldn't save the settings: disk
    /// full": what failed is the title, and why is the detail.
    pub fn error_message(message: impl AsRef<str>) -> Self {
        Self::error_or(message, "Something went wrong")
    }

    /// As [`Toast::error_message`], titled `fallback` when the message has no
    /// short "what failed" to lead with.
    pub fn error_or(message: impl AsRef<str>, fallback: &str) -> Self {
        let (title, detail) = split(message.as_ref(), fallback);
        let toast = Self::error(title);
        match detail {
            Some(detail) => toast.detail(detail),
            None => toast,
        }
    }

    /// A line under the title.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail: SharedString = detail.into();
        self.detail =
            Some(detail.trim().to_owned().into()).filter(|d: &SharedString| !d.is_empty());
        self
    }

    /// A button beside the text, which closes the toast too. It stays for
    /// longer, to leave time to press it.
    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some((label.into(), Rc::new(run)));
        self
    }

    /// At the bottom right, not over what is at the top.
    pub fn at_bottom(mut self) -> Self {
        self.at_bottom = true;
        self
    }

    /// Names what it offers, to close it with [`close_offer`].
    pub fn offering(mut self, offer: &'static str) -> Self {
        self.offer = Some(offer);
        self
    }

    fn life(&self) -> Duration {
        if self.action.is_some() {
            LIFE_WITH_ACTION
        } else {
            LIFE
        }
    }

    #[cfg(test)]
    pub fn kind(&self) -> Kind {
        self.kind
    }

    #[cfg(test)]
    pub fn title(&self) -> &str {
        &self.title
    }

    #[cfg(test)]
    pub fn detail_text(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Whether the detail may be cut short in the toast.
    fn long(&self) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|d| d.len() > LONG_DETAIL || d.lines().count() > 3)
    }
}

/// "What failed: why" as its two parts. A message with no such prefix is
/// all title when short, or else the detail under `fallback`. A one-word
/// prefix, such as Git's "fatal", says nothing of what failed.
fn split(message: &str, fallback: &str) -> (String, Option<String>) {
    let message = message.trim();
    if let Some((title, detail)) = message.split_once(": ")
        && title.len() <= 60
        && title.contains(' ')
        && !title.contains('\n')
    {
        return (title.to_owned(), Some(detail.to_owned()));
    }
    if message.len() <= 80 && !message.contains('\n') {
        return (message.trim_end_matches('.').to_owned(), None);
    }
    // "error: …" or "fatal: …" from Git: the kind of toast already says so.
    let message = match message.split_once(": ") {
        Some((word, rest)) if !word.contains(char::is_whitespace) && word.len() <= 8 => rest,
        _ => message,
    };
    (fallback.to_owned(), Some(message.to_owned()))
}

/// `detail` run together on one line, for the toast to wrap and cut short.
fn one_line(detail: &str) -> String {
    detail.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Shows `toast` in the window.
pub fn show(toast: Toast, cx: &mut App) {
    let stack = stack(cx);
    stack.update(cx, |s, cx| s.push(toast, cx));
}

/// Closes the toasts that offer this, as there is nothing left to offer.
pub fn close_offer(offer: &'static str, cx: &mut App) {
    let stack = stack(cx);
    stack.update(cx, |s, cx| {
        let over = s.entries.iter().filter(|e| e.toast.offer == Some(offer));
        let over: Vec<u64> = over.map(|e| e.id).collect();
        for id in over {
            s.close(id, cx);
        }
    });
}

/// The toasts, for the window to draw over everything else.
pub fn layer(cx: &mut App) -> Entity<ToastStack> {
    stack(cx)
}

struct Toasts(Entity<ToastStack>);

impl Global for Toasts {}

fn stack(cx: &mut App) -> Entity<ToastStack> {
    if let Some(toasts) = cx.try_global::<Toasts>() {
        return toasts.0.clone();
    }
    let stack = cx.new(|_| ToastStack::default());
    cx.set_global(Toasts(stack.clone()));
    stack
}

/// Takes every toast away at once.
#[cfg(test)]
pub fn clear(cx: &mut App) {
    let stack = stack(cx);
    stack.update(cx, |s, cx| {
        s.entries.clear();
        cx.notify();
    });
}

/// The toasts shown, oldest first.
#[cfg(test)]
pub fn shown(cx: &App) -> Vec<Toast> {
    cx.try_global::<Toasts>().map_or_else(Vec::new, |t| {
        t.0.read(cx)
            .entries
            .iter()
            .filter(|e| !e.closing)
            .map(|e| e.toast.clone())
            .collect()
    })
}

struct Entry {
    id: u64,
    toast: Toast,
    /// How long it has shown, pointer away.
    shown: Duration,
    closing: bool,
    hovered: bool,
}

/// Toasts on their way up into the place of one that closed: how far they
/// start below where they settle, and which move this is.
#[derive(Clone, Copy)]
struct Shift {
    distance: f32,
    generation: u64,
}

#[derive(Default)]
pub struct ToastStack {
    entries: Vec<Entry>,
    next_id: u64,
    ticking: bool,
    /// Each toast's height as last drawn.
    heights: HashMap<u64, Pixels>,
    shifts: HashMap<u64, Shift>,
    generation: u64,
}

impl ToastStack {
    fn push(&mut self, toast: Toast, cx: &mut Context<Self>) {
        let open: Vec<u64> = self
            .entries
            .iter()
            .filter(|e| !e.closing)
            .map(|e| e.id)
            .collect();
        if open.len() >= MOST {
            // The oldest makes way at once.
            self.remove(open[0], cx);
        }
        self.next_id += 1;
        self.entries.push(Entry {
            id: self.next_id,
            toast,
            shown: Duration::ZERO,
            closing: false,
            hovered: false,
        });
        self.tick_soon(cx);
        cx.notify();
    }

    /// Starts the timers when some toast should close by itself.
    fn tick_soon(&mut self, cx: &mut Context<Self>) {
        if self.ticking || !self.entries.iter().any(Self::times_out) {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this.update(cx, Self::tick).unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    fn times_out(entry: &Entry) -> bool {
        !entry.closing && entry.toast.kind != Kind::Error
    }

    /// Moves the timers on; false once none are left running.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.entries.iter().any(|e| e.hovered) {
            let due: Vec<u64> = self
                .entries
                .iter_mut()
                .filter(|e| Self::times_out(e))
                .filter_map(|e| {
                    e.shown += TICK;
                    (e.shown >= e.toast.life()).then_some(e.id)
                })
                .collect();
            for id in due {
                self.close(id, cx);
            }
        }
        let more = self.entries.iter().any(Self::times_out);
        self.ticking = more;
        more
    }

    /// Fades the toast out, then takes it away.
    fn close(&mut self, id: u64, cx: &mut Context<Self>) {
        if cx.reduce_motion() {
            self.remove(id, cx);
            return;
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else {
            return;
        };
        if entry.closing {
            return;
        }
        entry.closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(motion::FAST).await;
            this.update(cx, |s, cx| s.remove(id, cx)).ok();
        })
        .detach();
    }

    /// Takes the toast away; the ones below slide up into its place.
    fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.entries.iter().position(|e| e.id == id) else {
            return;
        };
        let at_bottom = self.entries.remove(at).toast.at_bottom;
        if let Some(height) = self.heights.remove(&id) {
            self.generation += 1;
            let distance = f32::from(height) + GAP;
            // Those below move up; at the bottom, those above move down.
            let (moving, distance) = if at_bottom {
                (&self.entries[..at], -distance)
            } else {
                (&self.entries[at..], distance)
            };
            for entry in moving.iter().filter(|e| e.toast.at_bottom == at_bottom) {
                self.shifts.insert(
                    entry.id,
                    Shift {
                        distance,
                        generation: self.generation,
                    },
                );
            }
        }
        cx.notify();
    }

    fn set_hovered(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id)
            && entry.hovered != hovered
        {
            entry.hovered = hovered;
            cx.notify();
        }
    }

    fn render_toast(&self, entry: &Entry, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = entry.id;
        let toast = &entry.toast;
        let theme = cx.theme();
        let colors = crate::theme::colors(cx);
        let (color, icon) = match toast.kind {
            Kind::Success => (theme.success, Icon::empty().path("icons/circle-check.svg")),
            Kind::Info => (theme.info, Icon::new(IconName::Info)),
            Kind::Warning => (theme.warning, Icon::new(IconName::TriangleAlert)),
            Kind::Error => (theme.danger, Icon::empty().path("icons/circle-x.svg")),
        };
        let tint = if theme.mode.is_dark() { 0.16 } else { 0.12 };
        // A long error offers its whole text.
        let whole = (toast.kind == Kind::Error && toast.long()).then(|| {
            let title = toast.title.clone();
            let detail = toast.detail.clone().unwrap_or_default();
            let show: Action = Rc::new(move |window, cx| {
                show_whole(title.clone(), detail.clone(), window, cx);
            });
            (SharedString::from("Show error"), show)
        });
        let action = toast.action.clone().or(whole);
        let card = h_flex()
            .id(("toast", id))
            .occlude()
            .w(px(WIDTH))
            .items_start()
            .gap(px(10.0))
            .pl(px(12.0))
            .pr(px(8.0))
            .py(px(10.0))
            .rounded(px(8.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                this.set_hovered(id, *hovered, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(22.0))
                    .rounded(px(6.0))
                    .bg(color.opacity(tint))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon.size(px(14.0)).text_color(color)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .pt(px(2.0))
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(toast.title.clone()),
                    )
                    .when_some(toast.detail.clone(), |d, detail| {
                        d.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(colors.text_secondary)
                                .line_clamp(3)
                                .text_ellipsis()
                                .child(one_line(&detail)),
                        )
                    }),
            )
            .when_some(action, |d, (label, run)| {
                d.child(
                    ui::button(("toast-action", id))
                        .debug_selector(|| "toast-action".to_owned())
                        .ghost()
                        .xsmall()
                        .label(label)
                        .text_color(colors.accent_text)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close(id, cx);
                            // After this, as it may show or close toasts.
                            let run = Rc::clone(&run);
                            window.defer(cx, move |window, cx| run(window, cx));
                        })),
                )
            })
            .child(
                ui::button(("toast-close", id))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .accessibility_label("Close")
                    .text_color(theme.muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| this.close(id, cx))),
            );

        self.animate(entry, card)
    }

    /// `card` arriving, down into place; leaving, fading; or making way for
    /// one that left, up.
    fn animate(&self, entry: &Entry, card: gpui::Stateful<gpui::Div>) -> gpui::AnyElement {
        let id = entry.id;
        let from = if entry.toast.at_bottom {
            TRAVEL
        } else {
            -TRAVEL
        };
        let card = if entry.closing {
            card.with_animation(
                ("toast-out", id),
                Animation::new(motion::FAST).with_easing(motion::ease_out),
                |card, t| card.opacity(1.0 - t),
            )
            .into_any_element()
        } else {
            card.with_animation(
                ("toast-in", id),
                Animation::new(motion::DIALOG).with_easing(motion::ease_out),
                move |card, t| card.top(px(from * (1.0 - t))).opacity(t),
            )
            .into_any_element()
        };
        let slot = div().relative().child(card);
        match self.shifts.get(&id).copied() {
            Some(shift) => slot
                .with_animation(
                    ("toast-shift", id * 1_000_000 + shift.generation),
                    Animation::new(motion::DIALOG).with_easing(motion::ease_out),
                    move |slot, t| slot.top(px(shift.distance * (1.0 - t))),
                )
                .into_any_element(),
            None => slot.into_any_element(),
        }
    }
}

impl ToastStack {
    /// The toasts at the bottom, or the others, one below another.
    fn render_column(&self, at_bottom: bool, cx: &mut Context<Self>) -> gpui::Div {
        let entries = || {
            let entries = self.entries.iter();
            entries.filter(move |e| e.toast.at_bottom == at_bottom)
        };
        let ids: Vec<u64> = entries().map(|e| e.id).collect();
        let toasts: Vec<gpui::AnyElement> = entries()
            .map(|entry| self.render_toast(entry, cx))
            .collect();
        let this = cx.entity().downgrade();
        v_flex()
            .absolute()
            .gap(px(GAP))
            .children(toasts)
            .on_children_prepainted(move |bounds, _, cx| {
                this.update(cx, |s, _| {
                    for (id, b) in ids.iter().zip(bounds) {
                        s.heights.insert(*id, b.size.height);
                    }
                })
                .ok();
            })
    }
}

impl Render for ToastStack {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let top = self.render_column(false, cx);
        let bottom = self.render_column(true, cx);
        // Over everything, dialogs included; only the toasts take the pointer.
        deferred(
            div()
                .absolute()
                .inset_0()
                .child(top.top(px(TOP)).left_0().right_0().items_center())
                .child(bottom.bottom(px(BOTTOM)).right(px(SIDE))),
        )
        .with_priority(gpui_base::POPUP_PRIORITY + 1)
    }
}

/// The whole of an error too long for its toast.
fn show_whole(title: SharedString, detail: SharedString, window: &mut Window, cx: &mut App) {
    ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
        let mono = cx.theme().mono_font_family.clone();
        alert
            .title(title.clone())
            .width(ui::dialog::WIDE)
            .description(
                div()
                    .font_family(mono)
                    .text_size(px(12.0))
                    .whitespace_normal()
                    .child(detail.clone()),
            )
            .footer(ui::dialog::close(focus, cx))
    });
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn a_message_splits_into_what_failed_and_why() {
        assert_eq!(
            split("Couldn't save the settings: disk full", "Failed"),
            (
                "Couldn't save the settings".to_owned(),
                Some("disk full".to_owned())
            )
        );
        assert_eq!(
            split("This collection isn't in a Git repository.", "Failed"),
            ("This collection isn't in a Git repository".to_owned(), None)
        );
        let long = "error: Your local changes to the following files would be overwritten by merge:\n\torders.json\nPlease commit your changes or stash them before you merge.";
        let (title, detail) = split(long, "Couldn't pull");
        assert_eq!(title, "Couldn't pull");
        assert!(detail.unwrap().starts_with("Your local changes"));
    }

    #[gpui::test]
    fn toasts_close_after_a_while_but_errors_stay(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.set_reduce_motion(true);
            show(Toast::success("Saved"), cx);
            show(Toast::error("Couldn't pull"), cx);
        });
        cx.executor().advance_clock(LIFE.saturating_sub(TICK));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| shown(cx).len()), 2);
        cx.executor().advance_clock(TICK * 2);
        cx.run_until_parked();
        let titles: Vec<String> =
            cx.update(|cx| shown(cx).iter().map(|t| t.title().to_owned()).collect());
        assert_eq!(titles, ["Couldn't pull"]);
    }

    #[gpui::test]
    fn one_with_something_to_press_stays_longer(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.set_reduce_motion(true);
            show(Toast::success("Updated").action("Undo", |_, _| {}), cx);
        });
        cx.executor().advance_clock(LIFE * 2);
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| shown(cx).len()), 1);
        cx.executor().advance_clock(LIFE);
        cx.run_until_parked();
        assert!(cx.update(|cx| shown(cx).is_empty()));
    }

    #[gpui::test]
    fn the_pointer_over_a_toast_pauses_the_timers(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            cx.set_reduce_motion(true);
            show(Toast::info("Copied as cURL"), cx);
        });
        let stack = cx.update(stack);
        let id = cx.read_entity(&stack, |s, _| s.entries[0].id);
        stack.update(cx, |s, cx| s.set_hovered(id, true, cx));
        cx.executor().advance_clock(LIFE * 2);
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| shown(cx).len()), 1, "kept while hovered");
        stack.update(cx, |s, cx| s.set_hovered(id, false, cx));
        cx.executor().advance_clock(LIFE);
        cx.run_until_parked();
        assert!(cx.update(|cx| shown(cx).is_empty()));
    }

    #[gpui::test]
    fn a_fourth_toast_replaces_the_oldest(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx).unwrap();
            for title in ["One", "Two", "Three", "Four"] {
                show(Toast::error(title), cx);
            }
        });
        let titles: Vec<String> =
            cx.update(|cx| shown(cx).iter().map(|t| t.title().to_owned()).collect());
        assert_eq!(titles, ["Two", "Three", "Four"]);
    }
}
