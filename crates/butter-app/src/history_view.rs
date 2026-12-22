//! A sent request from the history, in a tab of its own: what was sent and
//! what came back, as the response panel shows a fresh send, and a way to
//! put the request back in its editor as it was then.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::history::{Entry, Outcome as Kept, Store, Summary};
use butter_core::model::{Method, Request};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use jiff::Zoned;

use crate::engine::{Outcome, Sent};
use crate::history_list::{day_label, local};
use crate::response_panel::ResponsePanel;
use crate::theme;

/// Where history tabs sit among the collection's files: a folder no
/// request can be in, since `.butter` is the collection's own.
pub const TAB_DIR: &str = ".butter/history";

/// The tab path of a history entry.
pub fn tab_path(id: &str) -> PathBuf {
    Path::new(TAB_DIR).join(id)
}

/// The history entry a tab path stands for.
pub fn entry_id(path: &Path) -> Option<&str> {
    path.strip_prefix(TAB_DIR).ok()?.to_str()
}

pub enum HistoryViewEvent {
    /// Put this request back in the editor of the file at `path`.
    Restore { path: PathBuf, request: Request },
}

pub struct HistoryView {
    summary: Summary,
    /// The request as edited when it was sent, once read.
    request: Option<Request>,
    /// Why the entry couldn't be read.
    error: Option<String>,
    shortened: bool,
    response: Entity<ResponsePanel>,
    focus: FocusHandle,
}

impl EventEmitter<HistoryViewEvent> for HistoryView {}

impl HistoryView {
    /// Shows the entry `summary` stands for, read from `store` off the UI
    /// thread.
    pub fn new(summary: Summary, store: Store, cx: &mut Context<Self>) -> Self {
        let id = summary.id.clone();
        cx.spawn(async move |this, cx| {
            let entry = cx.background_spawn(async move { store.load(&id) }).await;
            this.update(cx, |this, cx| this.loaded(entry, cx)).ok();
        })
        .detach();
        Self {
            summary,
            request: None,
            error: None,
            shortened: false,
            response: cx.new(|_| ResponsePanel::new().read_only()),
            focus: cx.focus_handle(),
        }
    }

    fn loaded(&mut self, entry: std::io::Result<Entry>, cx: &mut Context<Self>) {
        match entry {
            Ok(entry) => {
                self.request = entry.request().ok();
                self.shortened = entry.shortened;
                let outcome = match entry.outcome {
                    Kept::Response(exchange) => Outcome::Response(exchange),
                    Kept::NotSent(err) => Outcome::NotSent(err),
                };
                let sent = Sent {
                    outcome,
                    request: None,
                    // Masked when kept: nothing is left to hide.
                    secrets: Vec::new(),
                    warnings: entry.warnings,
                    report: entry.scripts.unwrap_or_default(),
                };
                self.response
                    .update(cx, |r, cx| r.set_shared(Arc::new(sent), cx));
            }
            Err(err) => {
                self.error = Some(format!(
                    "This request can't be read from the history: {err}"
                ));
            }
        }
        cx.notify();
    }

    pub fn id(&self) -> &str {
        &self.summary.id
    }

    pub fn name(&self) -> &str {
        &self.summary.name
    }

    pub fn method(&self) -> Option<Method> {
        self.summary.method.parse().ok()
    }

    /// The request's file, relative to the collection.
    pub fn request_path(&self) -> PathBuf {
        PathBuf::from(&self.summary.path)
    }

    #[cfg(test)]
    pub fn response(&self) -> Entity<ResponsePanel> {
        self.response.clone()
    }

    pub fn restore(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.request.clone() {
            cx.emit(HistoryViewEvent::Restore {
                path: self.request_path(),
                request,
            });
        }
    }

    /// "Today 14:32 · staging"
    fn when(&self) -> String {
        let when = local(&self.summary);
        let mut text = format!(
            "{} {}",
            day_label(&when, &Zoned::now()),
            when.strftime("%H:%M")
        );
        if let Some(env) = &self.summary.environment {
            text.push_str(" · ");
            text.push_str(env);
        }
        text
    }

    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let method = self.method();
        let color = method.map_or(colors.method_other, |m| colors.method(m));
        let field = || {
            h_flex()
                .h(px(32.0))
                .px_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
        };
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .child(
                field()
                    .w(px(96.0))
                    .flex_none()
                    .justify_center()
                    .font_family("JetBrains Mono")
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_size(px(12.5))
                    .text_color(color)
                    .child(self.summary.method.clone()),
            )
            .child(
                field()
                    .id("history-url")
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .child(div().min_w_0().truncate().child(self.summary.url.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .px_1()
                    .text_size(px(12.5))
                    .text_color(colors.text_secondary)
                    .child(self.when()),
            )
            .child(
                Button::new("restore")
                    .outline()
                    .w(px(84.0))
                    .label("Restore")
                    .tooltip("Open the request as it was sent")
                    .disabled(self.request.is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restore(cx))),
            )
    }
}

impl Focusable for HistoryView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for HistoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (radius, border, warning) = {
            let theme = cx.theme();
            (theme.radius, theme.border, theme.warning)
        };
        let notice = self.error.clone().or_else(|| {
            self.shortened.then(|| {
                "Some bodies were too large or held a secret, so only part of them was kept."
                    .to_owned()
            })
        });
        v_flex()
            .id("history-view")
            .track_focus(&self.focus)
            .size_full()
            .child(self.render_bar(cx))
            .when_some(notice, |d, notice| {
                d.child(
                    div()
                        .mx_3()
                        .mb_2()
                        .px_3()
                        .py_1p5()
                        .rounded(radius)
                        .bg(warning.opacity(0.15))
                        .child(notice),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(self.response.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_paths_name_their_entry() {
        let path = tab_path("0001766300000000-a1b2c3");
        assert_eq!(entry_id(&path), Some("0001766300000000-a1b2c3"));
        assert_eq!(entry_id(Path::new("orders/get.bru")), None);
    }
}
