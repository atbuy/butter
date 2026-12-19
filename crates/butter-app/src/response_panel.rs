//! The response to the shown request: status, time and size, then the body,
//! the raw messages or the headers. Why nothing came back when the request
//! failed. Bodies are drawn a line at a time, only the lines in view, so
//! large responses stay quick.

use std::sync::Arc;
use std::time::{Duration, Instant};

use butter_core::http::{ErrorKind, format_duration, format_size};
use butter_core::vars::mask_secrets;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, Hsla, InteractiveElement as _, IntoElement,
    ListHorizontalSizingBehavior, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledText, Task, UniformListScrollHandle,
    Window, div, px, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::kbd::Kbd;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::engine::{Outcome, Sent};
use crate::response_text::{self, Doc};
use crate::theme;
use crate::var_scope::MASK;

const LINE_HEIGHT: f32 = 19.0;
const CODE_SIZE: f32 = 12.5;

/// The views of a response, each on its own tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Pretty,
    Raw,
    Headers,
}

impl View {
    const ALL: [View; 3] = [View::Pretty, View::Raw, View::Headers];
}

enum State {
    /// Nothing sent yet.
    Idle,
    Sending {
        started: Instant,
    },
    Cancelled {
        after: Duration,
    },
    Sent(Box<Shown>),
}

/// A finished send and its views, built off the UI thread.
struct Shown {
    sent: Arc<Sent>,
    /// The body as shown; `None` for binary data.
    pretty: Option<Arc<Doc>>,
    raw: Arc<Doc>,
    /// The views are still being built.
    building: bool,
}

pub struct ResponsePanel {
    state: State,
    view: View,
    /// Show secret values instead of hiding them.
    reveal: bool,
    scroll: UniformListScrollHandle,
    /// Builds the views, or updates the time while sending.
    work: Task<()>,
}

impl ResponsePanel {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            view: View::Pretty,
            reveal: false,
            scroll: UniformListScrollHandle::new(),
            work: Task::ready(()),
        }
    }

    pub fn set_sending(&mut self, cx: &mut Context<Self>) {
        self.state = State::Sending {
            started: Instant::now(),
        };
        // Count the time up while waiting.
        self.work = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        cx.notify();
    }

    pub fn set_cancelled(&mut self, cx: &mut Context<Self>) {
        if let State::Sending { started } = self.state {
            self.state = State::Cancelled {
                after: started.elapsed(),
            };
            self.work = Task::ready(());
            cx.notify();
        }
    }

    pub fn set_sent(&mut self, sent: Sent, cx: &mut Context<Self>) {
        self.state = State::Sent(Box::new(Shown {
            sent: Arc::new(sent),
            pretty: None,
            raw: Arc::default(),
            building: true,
        }));
        self.scroll = UniformListScrollHandle::new();
        self.build(cx);
    }

    /// Builds the views of the shown response, hiding secrets unless
    /// they are revealed.
    fn build(&mut self, cx: &mut Context<Self>) {
        let State::Sent(shown) = &mut self.state else {
            return;
        };
        shown.building = true;
        let sent = Arc::clone(&shown.sent);
        let secrets = if self.reveal {
            Vec::new()
        } else {
            sent.secrets.clone()
        };
        self.work = cx.spawn(async move |this, cx| {
            let views = cx
                .background_spawn(async move {
                    let Outcome::Response(exchange) = &sent.outcome else {
                        return (None, Doc::default());
                    };
                    let last = exchange.last();
                    let response = &last.response;
                    let pretty = response_text::pretty(
                        &response.body,
                        response.header("content-type"),
                        &secrets,
                    );
                    let raw = response_text::raw(&last.raw.request, &last.raw.response, &secrets);
                    (pretty, raw)
                })
                .await;
            this.update(cx, |this, cx| {
                if let State::Sent(shown) = &mut this.state {
                    shown.pretty = views.0.map(Arc::new);
                    shown.raw = Arc::new(views.1);
                    shown.building = false;
                    cx.notify();
                }
            })
            .ok();
        });
        cx.notify();
    }

    fn set_reveal(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.reveal = reveal;
        self.build(cx);
    }

    /// The summary line as text, such as `200 OK · 12 ms · 1.2 kB`.
    #[cfg(test)]
    pub fn summary(&self) -> String {
        match &self.state {
            State::Idle => String::new(),
            State::Sending { .. } => "Sending".to_owned(),
            State::Cancelled { .. } => "Cancelled".to_owned(),
            State::Sent(shown) => match &shown.sent.outcome {
                Outcome::Response(exchange) => {
                    let r = exchange.response();
                    format!(
                        "{} · {}",
                        status_text(r.status, &r.reason),
                        format_size(r.body.len())
                    )
                }
                Outcome::NotPrepared(message) => format!("Not sent · {message}"),
                Outcome::NotSent(err) => format!("{} · {}", error_title(err.kind), err.message),
            },
        }
    }

    /// The lines a view shows.
    #[cfg(test)]
    pub fn lines(&self, view: View) -> Vec<String> {
        let State::Sent(shown) = &self.state else {
            return Vec::new();
        };
        let doc = match view {
            View::Pretty => shown.pretty.clone().unwrap_or_default(),
            View::Raw => shown.raw.clone(),
            View::Headers => {
                return self
                    .headers()
                    .into_iter()
                    .map(|(n, v)| format!("{n}: {v}"))
                    .collect();
            }
        };
        (0..doc.len()).map(|ix| doc.line(ix).to_owned()).collect()
    }

    #[cfg(test)]
    pub fn warnings(&self) -> Vec<String> {
        match &self.state {
            State::Sent(shown) => shown.sent.warnings.clone(),
            _ => Vec::new(),
        }
    }

    /// The response's headers, secrets hidden unless revealed.
    fn headers(&self) -> Vec<(String, String)> {
        let State::Sent(shown) = &self.state else {
            return Vec::new();
        };
        let Outcome::Response(exchange) = &shown.sent.outcome else {
            return Vec::new();
        };
        exchange
            .response()
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), self.mask(&shown.sent, value)))
            .collect()
    }

    fn mask(&self, sent: &Sent, text: &str) -> String {
        if self.reveal {
            text.to_owned()
        } else {
            mask_secrets(text, &sent.secrets, MASK)
        }
    }

    // ----- Drawing -----

    fn render_idle(cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(
                h_flex()
                    .gap_2()
                    .text_color(colors.text_secondary)
                    .child("Send")
                    .child(Kbd::new(
                        gpui::Keystroke::parse("ctrl-enter").expect("a valid keystroke"),
                    )),
            )
            .into_any_element()
    }

    fn render_summary(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let mut row = h_flex()
            .flex_none()
            .h(px(40.0))
            .px_3()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(12.5));
        match &shown.sent.outcome {
            Outcome::Response(exchange) => {
                let mut status = h_flex().gap_1p5();
                for hop in &exchange.hops[..exchange.hops.len() - 1] {
                    status = status
                        .child(
                            div()
                                .text_color(status_color(hop.response.status, cx))
                                .child(hop.response.status.to_string()),
                        )
                        .child(div().text_color(colors.text_secondary).child("→"));
                }
                let last = exchange.response();
                row = row
                    .child(
                        status.child(
                            div()
                                .font_semibold()
                                .text_color(status_color(last.status, cx))
                                .child(status_text(last.status, &last.reason)),
                        ),
                    )
                    .child(
                        div()
                            .text_color(colors.text_secondary)
                            .child(format_duration(exchange.total_time())),
                    )
                    .child(
                        div()
                            .text_color(colors.text_secondary)
                            .child(format_size(last.body.len())),
                    );
            }
            Outcome::NotPrepared(_) | Outcome::NotSent(_) => {
                row = row.child(
                    div()
                        .font_semibold()
                        .text_color(colors.status_server_error)
                        .child("No response"),
                );
            }
        }
        row.child(div().flex_1())
            .when(!shown.sent.secrets.is_empty(), |row| {
                let reveal = self.reveal;
                row.child(
                    Button::new("reveal-secrets")
                        .ghost()
                        .xsmall()
                        .label(if reveal {
                            "Hide secrets"
                        } else {
                            "Show secrets"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_reveal(!reveal, cx))),
                )
            })
            .into_any_element()
    }

    fn render_warnings(shown: &Shown, cx: &App) -> Option<AnyElement> {
        if shown.sent.warnings.is_empty() {
            return None;
        }
        let theme = cx.theme();
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .py_1p5()
                .gap_0p5()
                .text_size(px(12.0))
                .text_color(theme.warning)
                .border_b_1()
                .border_color(theme.border)
                .children(
                    shown
                        .sent
                        .warnings
                        .iter()
                        .map(|w| div().child(response_text_warning(w))),
                )
                .into_any_element(),
        )
    }

    fn render_failure(&self, shown: &Shown, cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        let (title, message, redirects) = match &shown.sent.outcome {
            Outcome::NotPrepared(message) => ("Not sent", message.clone(), 0),
            Outcome::NotSent(err) => (
                error_title(err.kind),
                self.mask(&shown.sent, &crate::engine::capitalized(&err.message)),
                err.hops.len(),
            ),
            Outcome::Response(_) => unreachable!("only failures are drawn here"),
        };
        v_flex()
            .p_4()
            .gap_2()
            .child(div().text_size(px(15.0)).font_semibold().child(title))
            .child(
                div()
                    .font_family("JetBrains Mono")
                    .text_size(px(CODE_SIZE))
                    .child(message),
            )
            .when(redirects > 0, |d| {
                d.child(div().text_color(colors.text_secondary).child(format!(
                    "After {}",
                    crate::workspace::plural(redirects, "redirect", "redirects")
                )))
            })
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
        let headers = self.headers().len();
        TabBar::new("response-views")
            .underline()
            .px_3()
            .selected_index(selected)
            .children(View::ALL.map(|view| {
                let label: SharedString = match view {
                    View::Pretty => "Pretty".into(),
                    View::Raw => "Raw".into(),
                    View::Headers if headers > 0 => format!("Headers {headers}").into(),
                    View::Headers => "Headers".into(),
                };
                Tab::new().label(label)
            }))
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.view = View::ALL[*ix];
                cx.notify();
            }))
    }

    fn render_view(&self, shown: &Shown, cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        let note = |text: String| {
            div()
                .p_4()
                .text_color(colors.text_secondary)
                .child(text)
                .into_any_element()
        };
        if shown.building {
            return div().into_any_element();
        }
        let Outcome::Response(exchange) = &shown.sent.outcome else {
            return div().into_any_element();
        };
        let response = exchange.response();
        match self.view {
            View::Pretty => match &shown.pretty {
                Some(doc) if doc.is_empty() => note("No body".to_owned()),
                Some(doc) => self.render_doc(Arc::clone(doc), true),
                None => note(format!(
                    "{} of {}",
                    format_size(response.body.len()),
                    response.header("content-type").unwrap_or("binary data")
                )),
            },
            View::Raw => self.render_doc(Arc::clone(&shown.raw), false),
            View::Headers => self.render_headers(cx),
        }
    }

    /// Lines in a list that draws only those in view.
    fn render_doc(&self, doc: Arc<Doc>, numbered: bool) -> AnyElement {
        #[allow(clippy::cast_precision_loss)]
        let gutter = if numbered {
            px(doc.len().to_string().len() as f32 * 7.6 + 20.0)
        } else {
            px(12.0)
        };
        let widest = doc.widest;
        let count = doc.len();
        uniform_list("response-lines", count, move |range, _, cx| {
            let theme = cx.theme();
            let colors = theme::colors(cx);
            range
                .map(|ix| {
                    let line: SharedString = doc.line(ix).to_owned().into();
                    let row = h_flex()
                        .h(px(LINE_HEIGHT))
                        .flex_none()
                        .whitespace_nowrap()
                        .child(
                            div()
                                .w(gutter)
                                .flex_none()
                                .pr_3()
                                .text_right()
                                .text_color(colors.text_secondary.opacity(0.7))
                                .when(numbered, |d| d.child((ix + 1).to_string())),
                        );
                    if doc.is_heading(ix) {
                        return row
                            .child(
                                div()
                                    .font_family(theme.font_family.clone())
                                    .text_size(px(12.0))
                                    .font_semibold()
                                    .text_color(colors.text_secondary)
                                    .child(line),
                            )
                            .into_any_element();
                    }
                    let text = if doc.json {
                        let highlights = response_text::json_spans(&line).into_iter().filter_map(
                            |(range, kind)| {
                                Some((range, theme.highlight_theme.style(kind.style_name())?))
                            },
                        );
                        StyledText::new(line.clone()).with_highlights(highlights)
                    } else {
                        StyledText::new(line)
                    };
                    row.child(div().pr_4().child(text)).into_any_element()
                })
                .collect()
        })
        .with_width_from_item(Some(widest))
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .size_full()
        .py_1()
        .font_family("JetBrains Mono")
        .text_size(px(CODE_SIZE))
        .into_any_element()
    }

    fn render_headers(&self, cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        div()
            .id("response-headers")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .font_family("JetBrains Mono")
                    .text_size(px(CODE_SIZE))
                    .children(self.headers().into_iter().map(|(name, value)| {
                        h_flex()
                            .items_start()
                            .gap_4()
                            .child(
                                div()
                                    .w(px(200.0))
                                    .flex_none()
                                    .truncate()
                                    .text_color(colors.text_secondary)
                                    .child(name),
                            )
                            .child(div().flex_1().min_w_0().child(value))
                    })),
            )
            .into_any_element()
    }
}

impl Default for ResponsePanel {
    fn default() -> Self {
        Self::new()
    }
}

/// Warnings come from the engine in lower case.
fn response_text_warning(warning: &str) -> String {
    crate::engine::capitalized(warning)
}

/// `200 OK`, or `200` in HTTP/2, which has no reason phrases.
fn status_text(status: u16, reason: &str) -> String {
    if reason.is_empty() {
        status.to_string()
    } else {
        format!("{status} {reason}")
    }
}

fn status_color(status: u16, cx: &App) -> Hsla {
    let colors = theme::colors(cx);
    match status {
        200..=299 => colors.status_success,
        300..=399 => colors.status_redirect,
        400..=499 => colors.status_client_error,
        500..=599 => colors.status_server_error,
        _ => colors.text_secondary,
    }
}

/// What went wrong, in a few words; the engine's message says the rest.
fn error_title(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "Invalid request",
        ErrorKind::Dns => "Host not found",
        ErrorKind::Connect => "Couldn't connect",
        ErrorKind::Tls => "Secure connection failed",
        ErrorKind::Timeout => "Timed out",
        ErrorKind::Protocol => "Not a valid HTTP response",
        ErrorKind::Io => "Connection lost",
        ErrorKind::TooManyRedirects => "Too many redirects",
    }
}

impl Render for ResponsePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let panel = v_flex().id("response").size_full().min_w_0();
        let shown = match &self.state {
            State::Idle => return panel.child(Self::render_idle(cx)),
            State::Sending { started } => {
                let elapsed = started.elapsed();
                return panel.child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .text_color(colors.text_secondary)
                        .child(format!("Sending… {}", format_seconds(elapsed))),
                );
            }
            State::Cancelled { after } => {
                return panel.child(
                    v_flex()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .text_color(colors.text_secondary)
                        .child(format!("Cancelled after {}", format_duration(*after))),
                );
            }
            State::Sent(shown) => shown,
        };
        let failed = !matches!(shown.sent.outcome, Outcome::Response(_));
        let summary = self.render_summary(shown, cx);
        let warnings = Self::render_warnings(shown, cx);
        if failed {
            let failure = self.render_failure(shown, cx);
            return panel.child(summary).children(warnings).child(failure);
        }
        let view = self.render_view(shown, cx);
        panel
            .child(summary)
            .children(warnings)
            .child(self.render_tabs(cx))
            .child(div().flex_1().min_h_0().pt_1().child(view))
    }
}

/// Such as `0.4 s`, for a count that ticks up.
fn format_seconds(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}
