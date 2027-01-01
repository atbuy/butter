//! The response to the shown request: status, time and size, then the body,
//! the raw messages, the headers and cookies, the assertions and tests, or
//! the timeline with the scripts' logs. Why nothing came back when the
//! request failed.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use butter_core::assertions::AssertionResult;
use butter_core::cookies::{self, SetCookie};
use butter_core::http::{
    CertificateInfo, ErrorKind, Exchange, Hop, ServerCertificate, format_duration, format_size,
};
use butter_core::mock::Answered;
use butter_core::script::{Location, LogLevel, Phase, TestResult};
use butter_core::sending::Report;
use butter_core::specification::{self, Elsewhere};
use butter_core::vars::mask_secrets;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, Hsla, Image,
    ImageFormat, ImageSource, InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _,
    Render, Resource, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    Task, Window, div, img, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::kbd::Kbd;
use gpui_component::menu::PopupMenuItem;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::text::TextView;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use url::Url;

mod elsewhere;

pub use elsewhere::{OtherEnvironment, environments_menu};

use crate::actions::{
    ChooseEnvironment, CompareWithLast, FindInText, RESPONSE_TEXT, SaveAsExample, ShowMockServer,
    WORKSPACE,
};
use crate::doc_view::{CODE_SIZE, DocView};
use crate::engine::{Outcome, Sent, capitalized};
use crate::env_color;
use crate::html_preview;
use crate::response_text::{self, Body, Doc, Format};
use crate::theme;
use crate::ui;
use crate::var_scope::MASK;

/// The icons above the body, which have no label.
const TOOL_ICON: f32 = 17.0;

/// The text of a previewed page, which is read rather than scanned.
const PREVIEW_SIZE: f32 = 15.0;

/// The views of a response, each on its own tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Pretty,
    Raw,
    Headers,
    Tests,
    Timeline,
}

impl View {
    const ALL: [View; 5] = [
        View::Pretty,
        View::Raw,
        View::Headers,
        View::Tests,
        View::Timeline,
    ];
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
    /// The body as text; `None` for binary data.
    pretty: Option<Entity<DocView>>,
    raw: Option<Entity<DocView>>,
    /// The body as simple markup, when it is previewed.
    preview: Option<SharedString>,
    /// What Auto shows the body as.
    found: Format,
    /// What to know about the body as it is shown.
    body_note: Option<&'static str>,
    /// The body, when it is a picture.
    image: Option<Arc<Image>>,
    /// How it compares with other environments.
    elsewhere: Vec<Elsewhere>,
    /// The views are still being built.
    building: bool,
}

impl Shown {
    /// Whether the warnings already say why nothing was sent: a variable in
    /// the URL has no value.
    fn explained(&self) -> bool {
        !self.sent.warnings.is_empty()
            && matches!(&self.sent.outcome, Outcome::NotSent(err) if err.missing_variable)
    }
}

/// What the user chose to do about a server's certificate.
pub enum ResponsePanelEvent {
    /// Trust this certificate as it is, for its server.
    TrustCertificate(ServerCertificate),
    /// Stop checking certificates for this server (`host:port`).
    SkipChecks(String),
    /// Set a client certificate for this server (`host:port`), which asked
    /// for one.
    AddClientCertificate(String),
    /// Show the collection's proxy setting, the proxy having failed.
    ShowProxySettings,
    /// Show the script line or assertion a result points to.
    GoTo(Location),
    /// Show what the API spec says of the operation the response is of.
    ShowOperation(SentTo),
    /// Compare the request's responses with the API spec of this environment
    /// too, or no longer.
    CheckElsewhere { environment: String, check: bool },
    /// Compare the response with the one of the send before.
    CompareWithLast,
    /// Keep the response as an example of its request.
    SaveAsExample,
    /// Show this request's responses in this format from now on.
    FormatChosen(Format),
}

/// Where a request was sent, to find its operation by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentTo {
    pub method: String,
    pub url: String,
}

#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct ResponsePanel {
    state: State,
    /// Whether a refused certificate offers to trust it or skip checks:
    /// only where the request can be sent again.
    certificate_actions: bool,
    /// Whether the comparison with the API spec leads to it: only where
    /// something answers [`ResponsePanelEvent::ShowOperation`].
    leads_to_spec: bool,
    /// Whether there is a send before this one to compare it with.
    has_last: bool,
    /// The environments to offer comparing with.
    others: Vec<OtherEnvironment>,
    environment_colors: Vec<(String, Hsla)>,
    view: View,
    /// What the Pretty view shows the body as.
    format: Format,
    /// Show secret values instead of hiding them.
    reveal: bool,
    /// A short note after Copy or Save, such as "Copied".
    note: Option<SharedString>,
    /// Builds the views, or updates the time while sending.
    work: Task<()>,
    clear_note: Task<()>,
}

impl EventEmitter<ResponsePanelEvent> for ResponsePanel {}

impl ResponsePanel {
    pub fn new() -> Self {
        Self {
            certificate_actions: true,
            leads_to_spec: false,
            state: State::Idle,
            has_last: false,
            others: Vec::new(),
            environment_colors: Vec::new(),
            view: View::Pretty,
            format: Format::Auto,
            reveal: false,
            note: None,
            work: Task::ready(()),
            clear_note: Task::ready(()),
        }
    }

    /// A panel that only shows: a refused certificate offers nothing.
    pub fn read_only(mut self) -> Self {
        self.certificate_actions = false;
        self
    }

    /// A panel whose comparison with the API spec leads to it.
    pub fn leading_to_spec(mut self) -> Self {
        self.leads_to_spec = true;
        self
    }

    /// Whether to offer comparing the response with the one before.
    pub fn set_has_last(&mut self, has_last: bool, cx: &mut Context<Self>) {
        if self.has_last != has_last {
            self.has_last = has_last;
            cx.notify();
        }
    }

    pub fn set_sending(&mut self, cx: &mut Context<Self>) {
        self.set_sending_since(Instant::now(), cx);
    }

    /// Shows a send that started earlier.
    pub fn set_sending_since(&mut self, started: Instant, cx: &mut Context<Self>) {
        self.state = State::Sending { started };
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

    /// Shows nothing, as before a first send.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.state = State::Idle;
        self.work = Task::ready(());
        cx.notify();
    }

    pub fn set_cancelled(&mut self, cx: &mut Context<Self>) {
        if let State::Sending { started } = self.state {
            self.set_cancelled_after(started.elapsed(), cx);
        }
    }

    /// Shows a send cancelled after this long.
    pub fn set_cancelled_after(&mut self, after: Duration, cx: &mut Context<Self>) {
        self.state = State::Cancelled { after };
        self.work = Task::ready(());
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_sent(&mut self, sent: Sent, cx: &mut Context<Self>) {
        self.set_shared(Arc::new(sent), cx);
    }

    /// Shows a finished send that is kept elsewhere too.
    pub fn set_shared(&mut self, sent: Arc<Sent>, cx: &mut Context<Self>) {
        let image = match &sent.outcome {
            Outcome::Response(exchange) => image_of(exchange),
            _ => None,
        };
        self.state = State::Sent(Box::new(Shown {
            elsewhere: sent.report.elsewhere.clone(),
            sent,
            pretty: None,
            raw: None,
            preview: None,
            found: Format::Auto,
            body_note: None,
            image,
            building: true,
        }));
        self.note = None;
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
        let secrets = self.hidden(&sent);
        let format = self.format;
        let problems = self.spec_problems();
        // A picture is shown as one, unless a format is chosen.
        let picture = self.shows_picture();
        self.work = cx.spawn(async move |this, cx| {
            let (found, body, raw, marks) = cx
                .background_spawn(async move {
                    let Outcome::Response(exchange) = &sent.outcome else {
                        return (Format::Auto, Body::default(), Doc::default(), Vec::new());
                    };
                    let last = exchange.last();
                    let response = &last.response;
                    let kind = response.header("content-type");
                    let found = response_text::detect(&response.body, kind);
                    let body = if picture {
                        Body::default()
                    } else {
                        let url = Url::parse(&last.request.url).ok();
                        response_text::body(&response.body, kind, &secrets, format, url.as_ref())
                    };
                    let raw = response_text::raw(&last.raw.request, &last.raw.response, &secrets);
                    let marks = body
                        .doc
                        .as_ref()
                        .map_or_default(|doc| response_text::marks(doc, &problems));
                    (found, body, raw, marks)
                })
                .await;
            this.update(cx, |this, cx| {
                let pretty = body.doc.map(|doc| {
                    cx.new(|cx| DocView::new("Response", Arc::new(doc), true, cx).with_marks(marks))
                });
                let raw = cx.new(|cx| DocView::new("Raw exchange", Arc::new(raw), false, cx));
                if let State::Sent(shown) = &mut this.state {
                    shown.pretty = pretty;
                    shown.raw = Some(raw);
                    shown.preview = body.preview.map(Into::into);
                    shown.body_note = body.note;
                    shown.found = found;
                    shown.building = false;
                    cx.notify();
                }
            })
            .ok();
        });
        cx.notify();
    }

    /// The secrets to hide: none once revealed.
    fn hidden(&self, sent: &Sent) -> Vec<String> {
        if self.reveal {
            Vec::new()
        } else {
            sent.secrets.clone()
        }
    }

    fn set_reveal(&mut self, reveal: bool, cx: &mut Context<Self>) {
        self.reveal = reveal;
        self.build(cx);
    }

    /// Whether the Pretty view shows the body as the picture it is.
    fn shows_picture(&self) -> bool {
        self.format == Format::Auto && self.shown().is_some_and(|s| s.image.is_some())
    }

    /// Shows the body as `format`, from this response on.
    pub fn set_format(&mut self, format: Format, cx: &mut Context<Self>) {
        if self.format != format {
            self.format = format;
            self.build(cx);
        }
    }

    pub(crate) fn choose_format(&mut self, format: Format, cx: &mut Context<Self>) {
        self.set_format(format, cx);
        cx.emit(ResponsePanelEvent::FormatChosen(format));
    }

    fn shown(&self) -> Option<&Shown> {
        match &self.state {
            State::Sent(shown) => Some(shown),
            _ => None,
        }
    }

    pub(crate) fn exchange(&self) -> Option<&Exchange> {
        match &self.shown()?.sent.outcome {
            Outcome::Response(exchange) => Some(exchange),
            _ => None,
        }
    }

    /// Whether the response can be compared with the one of the send before.
    pub fn can_compare_with_last(&self) -> bool {
        self.has_last && self.exchange().is_some()
    }

    /// Whether there is a response to keep as an example: only where the
    /// request itself is shown.
    pub fn can_save_example(&self) -> bool {
        self.certificate_actions && self.exchange().is_some()
    }

    pub fn can_find(&self) -> bool {
        self.doc_view().is_some()
    }

    /// Opens the search of the text shown.
    pub fn open_find(&self, window: &mut Window, cx: &mut App) {
        if let Some(view) = self.doc_view() {
            view.update(cx, |view, cx| view.open_find(&FindInText, window, cx));
        }
    }

    /// The text view on the current tab.
    fn doc_view(&self) -> Option<Entity<DocView>> {
        let shown = self.shown()?;
        match self.view {
            View::Pretty => shown.pretty.clone(),
            View::Raw => shown.raw.clone(),
            View::Headers | View::Tests | View::Timeline => None,
        }
    }

    /// What the scripts did, secrets hidden unless revealed.
    fn report(&self) -> Option<Report> {
        let sent = &self.shown()?.sent;
        Some(sent.report.masked(&self.hidden(sent), MASK))
    }

    /// Where the response differs from the API spec, and how.
    fn spec_problems(&self) -> Vec<(String, String)> {
        let report = self.report().unwrap_or_default();
        let (checks, _) = split_checks(report.assertions);
        checks
            .into_iter()
            .filter(|c| !c.passed)
            .map(|c| (c.target, c.message.unwrap_or_default()))
            .collect()
    }

    fn mask(&self, sent: &Sent, text: &str) -> String {
        mask_secrets(text, &self.hidden(sent), MASK)
    }

    /// The response's headers, secrets hidden unless revealed.
    fn headers(&self) -> Vec<(String, String)> {
        let (Some(shown), Some(exchange)) = (self.shown(), self.exchange()) else {
            return Vec::new();
        };
        exchange
            .response()
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), self.mask(&shown.sent, value)))
            .collect()
    }

    /// The headers the last request went with, auth included, secrets
    /// hidden unless revealed.
    fn sent_headers(&self) -> Vec<(String, String)> {
        let (Some(shown), Some(exchange)) = (self.shown(), self.exchange()) else {
            return Vec::new();
        };
        exchange
            .last()
            .request
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), self.mask(&shown.sent, value)))
            .collect()
    }

    fn cookies(&self) -> Vec<SetCookie> {
        let (Some(shown), Some(exchange)) = (self.shown(), self.exchange()) else {
            return Vec::new();
        };
        cookies::set_by(exchange)
            .into_iter()
            .map(|mut c| {
                c.value = self.mask(&shown.sent, &c.value);
                c
            })
            .collect()
    }

    // ----- Copy, save, open -----

    /// What Copy puts on the clipboard for the current tab: the whole body
    /// (not cut where long lines are cut on screen), the raw messages or
    /// the headers.
    /// Whether the current tab has text to copy.
    fn can_copy(&self) -> bool {
        let Some(shown) = self.shown() else {
            return false;
        };
        match self.view {
            View::Pretty => shown.pretty.is_some() || shown.preview.is_some(),
            View::Raw => shown.raw.is_some(),
            View::Headers => true,
            View::Tests => !self.check_rows().is_empty(),
            View::Timeline => false,
        }
    }

    pub fn copy_text(&self, cx: &App) -> Option<String> {
        let shown = self.shown()?;
        let exchange = self.exchange()?;
        let response = exchange.response();
        match self.view {
            View::Pretty if self.shows_picture() => None,
            View::Pretty => {
                let (text, ..) = response_text::body_text(
                    &response.body,
                    response.header("content-type"),
                    &self.hidden(&shown.sent),
                    self.format,
                );
                Some(text)
            }
            View::Raw => shown
                .raw
                .as_ref()
                .map(|v| v.read(cx).doc().text().to_owned()),
            View::Headers => Some(self.headers().into_iter().fold(
                String::new(),
                |mut text, (n, v)| {
                    let _ = writeln!(text, "{n}: {v}");
                    text
                },
            )),
            View::Tests => Some(self.check_rows().join("\n") + "\n"),
            View::Timeline => None,
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.copy_text(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.show_note("Copied", cx);
        }
    }

    /// Asks where to save the body, as received (decoded, secrets and all).
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchange() else {
            return;
        };
        let response = exchange.response();
        let body = response.body.clone();
        let name = file_name(
            &exchange.last().request.url,
            response.header("content-type"),
        );
        let folder = downloads_folder();
        let chosen = cx.prompt_for_new_path(&folder, Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let written = cx
                .background_spawn({
                    let path = path.clone();
                    async move { std::fs::write(&path, body) }
                })
                .await;
            this.update(cx, |this, cx| match written {
                Ok(()) => this.show_note(
                    &format!("Saved to {}", crate::paths::display_path(&path)),
                    cx,
                ),
                Err(err) => this.show_note(&format!("Couldn't save: {err}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Writes an HTML body to a file of Butter's and opens it in the
    /// browser, which finds the page's styles and images at the address it
    /// came from. The page may load what it links to, so this only happens
    /// when asked.
    fn open_in_browser(&mut self, cx: &mut Context<Self>) {
        let Some(exchange) = self.exchange() else {
            return;
        };
        let response = exchange.response();
        let url = Url::parse(&exchange.last().request.url).ok();
        let body = html_preview::for_browser(
            &response.body,
            url.as_ref(),
            response.header("content-type"),
        );
        let Some(folder) = crate::paths::state_dir().map(|d| d.join("responses")) else {
            return;
        };
        let written = (|| {
            std::fs::create_dir_all(&folder)?;
            remove_old_pages(&folder);
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let path = folder.join(format!("response-{stamp}.html"));
            std::fs::write(&path, body)?;
            Ok::<PathBuf, std::io::Error>(path)
        })();
        match written {
            Ok(path) => cx.open_with_system(&path),
            Err(err) => self.show_note(&format!("Couldn't open it: {err}"), cx),
        }
    }

    pub fn show_note(&mut self, note: &str, cx: &mut Context<Self>) {
        self.note = Some(note.to_owned().into());
        self.clear_note = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |this, cx| {
                this.note = None;
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// The certificate the last send was refused for, if it was.
    #[cfg(test)]
    pub fn refused_certificate(&self) -> Option<ServerCertificate> {
        match &self.state {
            State::Sent(shown) => match &shown.sent.outcome {
                Outcome::NotSent(err) => err.certificate.as_deref().cloned(),
                _ => None,
            },
            _ => None,
        }
    }

    /// The summary line as text, such as `200 OK · 1.2 kB`.
    pub fn summary(&self) -> String {
        match &self.state {
            State::Idle => String::new(),
            State::Sending { .. } => "Sending".to_owned(),
            State::Cancelled { .. } => "Canceled".to_owned(),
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

    // ----- For tests -----

    /// The lines a view shows.
    #[cfg(test)]
    pub fn lines(&self, view: View, cx: &App) -> Vec<String> {
        let Some(shown) = self.shown() else {
            return Vec::new();
        };
        let doc = match view {
            View::Pretty => shown.pretty.as_ref(),
            View::Raw => shown.raw.as_ref(),
            View::Headers => {
                let line = |(n, v): (String, String)| format!("{n}: {v}");
                let mut lines: Vec<String> = self.headers().into_iter().map(line).collect();
                lines.push("Request".to_owned());
                lines.extend(self.sent_headers().into_iter().map(line));
                return lines;
            }
            View::Timeline => return self.timeline_rows(),
            View::Tests => return self.check_rows(),
        };
        let Some(doc) = doc else {
            return Vec::new();
        };
        let doc = doc.read(cx).doc();
        (0..doc.len()).map(|ix| doc.line(ix).to_owned()).collect()
    }

    #[cfg(test)]
    pub fn warnings(&self) -> Vec<String> {
        self.shown()
            .map_or_else(Vec::new, |s| s.sent.warnings.clone())
    }

    #[cfg(test)]
    pub fn cookie_names(&self) -> Vec<String> {
        self.cookies()
            .into_iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect()
    }

    #[cfg(test)]
    pub fn format(&self) -> Format {
        self.format
    }

    #[cfg(test)]
    pub fn preview_html(&self) -> Option<String> {
        self.shown()?.preview.as_ref().map(ToString::to_string)
    }

    #[cfg(test)]
    pub fn shown_view(&self) -> View {
        self.view
    }

    pub fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    #[cfg(test)]
    pub fn text_view(&self) -> Option<Entity<DocView>> {
        self.doc_view()
    }

    #[cfg(test)]
    pub fn has_image(&self) -> bool {
        self.shows_picture()
    }

    /// The Tests view as text: a mark, then the assertion or test, then
    /// why it failed.
    fn check_rows(&self) -> Vec<String> {
        let Some(report) = self.report() else {
            return Vec::new();
        };
        let mark = |passed: bool| if passed { "✓" } else { "✗" };
        let mut rows = Vec::new();
        for (phase, error) in report.errors() {
            rows.push(format!("✗ {} failed: {error}", phase_title(phase)));
        }
        let (checks, assertions) = split_checks(report.assertions.clone());
        for a in &assertions {
            rows.push(format!("{} {}", mark(a.passed), a.label()));
            rows.extend(a.message.as_ref().map(|m| format!("  {m}")));
        }
        for t in report.tests() {
            let mark = if t.skipped() { "–" } else { mark(t.passed()) };
            rows.push(format!("{mark} {}", t.name));
            rows.extend(skipped_message(t).map(|m| format!("  {m}")));
            rows.extend(t.failure.as_ref().map(|f| format!("  {}", f.message)));
        }
        for c in &checks {
            rows.push(format!("{} API spec: {}", mark(c.passed), check_name(c)));
            rows.extend(c.message.as_ref().map(|m| format!("  {m}")));
        }
        rows.extend(self.elsewhere_rows());
        rows
    }

    /// The timeline as text: one row per hop, then each phase of the last,
    /// then the logs.
    #[cfg(test)]
    fn timeline_rows(&self) -> Vec<String> {
        let Some(exchange) = self.exchange() else {
            return Vec::new();
        };
        let report = self.report().unwrap_or_default();
        let generated = report
            .generated
            .iter()
            .map(|(name, value)| format!("{name} {value}"));
        let logs: Vec<String> = generated
            .chain(report.logs().map(|(_, log)| log.text.clone()))
            .collect();
        let mut rows: Vec<String> = exchange
            .hops
            .iter()
            .map(|hop| {
                format!(
                    "{} {} {}",
                    hop.request.method, hop.request.url, hop.response.status
                )
            })
            .collect();
        rows.extend(
            phases(exchange.last())
                .into_iter()
                .map(|(name, d)| format!("{name} {}", format_duration(d))),
        );
        rows.extend(logs);
        rows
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
            // The buttons go below the status where both don't fit.
            .flex_wrap()
            .min_h(px(ui::HEADER_HEIGHT))
            .py(px(5.0))
            .px_3()
            .gap_x_3()
            .gap_y_1()
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(13.5));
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
                    )
                    .children(
                        shown.sent.report.mocked.as_ref().map(|answered| {
                            answered_by(answered).text_color(colors.text_secondary)
                        }),
                    );
            }
            Outcome::NotPrepared(_) => {
                row = row.child(
                    div()
                        .font_semibold()
                        .text_color(colors.status_server_error)
                        .child("Not sent"),
                );
            }
            Outcome::NotSent(err) => {
                row = row.child(
                    div()
                        .font_semibold()
                        .text_color(colors.status_server_error)
                        .child(error_title(err.kind)),
                );
            }
        }
        let buttons = h_flex()
            .ml_auto()
            .gap_1()
            .when(!shown.sent.secrets.is_empty(), |row| {
                let reveal = self.reveal;
                row.child(
                    ui::button("reveal-secrets")
                        .ghost()
                        .label(if reveal {
                            "Hide secrets"
                        } else {
                            "Show secrets"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.set_reveal(!reveal, cx))),
                )
            })
            .children(self.render_open_in_browser(cx))
            .children(self.render_format(cx));
        row.child(buttons).into_any_element()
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
                        .map(|w| div().child(capitalized(w))),
                )
                .when(shown.sent.needs_environment, |d| {
                    d.child(
                        h_flex().py_1().child(
                            ui::button("choose-environment")
                                .outline()
                                .small()
                                .label("Choose environment")
                                .debug_selector(|| "choose-environment".to_owned())
                                .on_click(|_: &ClickEvent, window, cx| {
                                    window.dispatch_action(Box::new(ChooseEnvironment), cx);
                                }),
                        ),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_failure(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let (refused, wanted, proxy) = match &shown.sent.outcome {
            Outcome::NotSent(err) if self.certificate_actions => (
                err.certificate.as_deref().cloned(),
                err.client_certificate_wanted.clone(),
                err.proxy.is_some(),
            ),
            _ => (None, None, false),
        };
        // The summary above names the failure; this explains it.
        let (message, earlier) = match &shown.sent.outcome {
            Outcome::NotPrepared(message) => (message.clone(), None),
            Outcome::NotSent(err) => (
                self.mask(&shown.sent, &capitalized(&err.message)),
                (!err.hops.is_empty()).then(|| {
                    let n = err.hops.len();
                    if err.hops.iter().all(|h| h.response.is_redirect()) {
                        crate::workspace::plural(n, "redirect", "redirects")
                    } else {
                        crate::workspace::plural(n, "earlier request", "earlier requests")
                    }
                }),
            ),
            Outcome::Response(_) => unreachable!("only failures are drawn here"),
        };
        v_flex()
            .p_4()
            .gap_2()
            .child(div().max_w(px(640.0)).child(message))
            .when_some(earlier, |d, earlier| {
                d.child(
                    div()
                        .text_color(colors.text_secondary)
                        .child(format!("After {earlier}")),
                )
            })
            .when_some(refused, |d, refused| {
                d.child(Self::render_certificate_actions(refused, cx))
            })
            .when_some(wanted, |d, server| {
                d.child(
                    h_flex().pt_2().child(
                        ui::button("add-client-certificate")
                            .outline()
                            .small()
                            .label("Add client certificate…")
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(ResponsePanelEvent::AddClientCertificate(server.clone()));
                            })),
                    ),
                )
            })
            .when(proxy, |d| {
                d.child(
                    h_flex().pt_2().child(
                        ui::button("proxy-settings")
                            .outline()
                            .small()
                            .label("Proxy settings…")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(ResponsePanelEvent::ShowProxySettings);
                            })),
                    ),
                )
            })
            .into_any_element()
    }

    /// Trust the refused certificate, or skip checks for its server, each
    /// asked first.
    fn render_certificate_actions(
        refused: ServerCertificate,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let server = refused.authority.clone();
        h_flex()
            .pt_2()
            .gap_2()
            .child(
                ui::button("trust-certificate")
                    .outline()
                    .small()
                    .label("Trust certificate…")
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        confirm_trust(refused.clone(), window, cx);
                    })),
            )
            .child(
                ui::button("skip-checks")
                    .ghost()
                    .small()
                    .label("Skip checks…")
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        confirm_skip(server.clone(), window, cx);
                    })),
            )
    }

    /// Compares the response with the one before, when there is one.
    fn render_compare(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.has_last || self.exchange().is_none() {
            return None;
        }
        Some(
            ui::button("compare-with-last")
                .debug_selector(|| "compare-with-last".to_owned())
                .ghost()
                .small()
                .icon_size(TOOL_ICON)
                .icon(Icon::empty().path("icons/diff.svg"))
                .tooltip_with_action("Compare with last send", &CompareWithLast, Some(WORKSPACE))
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.emit(ResponsePanelEvent::CompareWithLast);
                })),
        )
    }

    fn render_save_example(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.can_save_example().then(|| {
            ui::button("save-as-example")
                .debug_selector(|| "save-as-example".to_owned())
                .ghost()
                .small()
                .icon_size(TOOL_ICON)
                .icon(Icon::empty().path("icons/bookmark.svg"))
                .tooltip_with_action("Save as example", &SaveAsExample, Some(WORKSPACE))
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.emit(ResponsePanelEvent::SaveAsExample);
                }))
        })
    }

    /// Opens a web page as it really looks. It has a label, as it is the way
    /// to see the page and easy to miss among the icons.
    fn render_open_in_browser(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let response = self.exchange()?.response();
        let page = response_text::is_html(response.header("content-type"));
        (page && !response.body.is_empty()).then(|| {
            ui::button("open-in-browser")
                .debug_selector(|| "open-in-browser".to_owned())
                .outline()
                .icon(Icon::empty().path("icons/external-link.svg"))
                .label("Open in browser")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_in_browser(cx)))
        })
    }

    /// The menu of formats, on the Pretty view of a body.
    fn render_format(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let shown = self.shown()?;
        let empty = self.exchange()?.response().body.is_empty();
        if self.view != View::Pretty || shown.building || empty {
            return None;
        }
        let found = if shown.image.is_some() {
            "Picture"
        } else {
            shown.found.label()
        };
        let format = self.format;
        let label = match format {
            Format::Auto => found,
            chosen => chosen.label(),
        };
        let this = cx.entity().downgrade();
        Some(
            ui::button("response-format")
                .debug_selector(|| "response-format".to_owned())
                .ghost()
                .label(label)
                .accessibility_label(format!("Show the body as: {label}"))
                .dropdown_menu(move |menu, _, _| {
                    Format::ALL.into_iter().fold(menu, |menu, one| {
                        let this = this.clone();
                        let label = match one {
                            Format::Auto => format!("Auto ({found})"),
                            other => other.label().to_owned(),
                        };
                        menu.item(PopupMenuItem::new(label).checked(one == format).on_click(
                            move |_, _, cx| {
                                this.update(cx, |this, cx| this.choose_format(one, cx)).ok();
                            },
                        ))
                    })
                }),
        )
    }

    /// The page of a response, as text that can be selected. It loads
    /// nothing: pictures are left out before it gets here, and again below.
    fn render_preview(html: &SharedString, cx: &App) -> AnyElement {
        div()
            .id("response-preview")
            .size_full()
            .px_4()
            .py_3()
            .text_color(cx.theme().foreground)
            .text_size(px(PREVIEW_SIZE))
            .child(
                TextView::html("preview", html.clone())
                    .image_source(|_| {
                        ImageSource::Resource(Resource::Path(Arc::from(Path::new(""))))
                    })
                    .selectable(true)
                    .scrollable(true),
            )
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = View::ALL.iter().position(|v| *v == self.view).unwrap_or(0);
        let headers = self.headers().len();
        let text_view = self.doc_view();
        let colors = theme::colors(cx);
        // Close together, as the buttons have room around their icons and the
        // tabs need the width.
        let tools = h_flex()
            .children(self.note.clone().map(|note| {
                div()
                    .ml_3()
                    .mr_1()
                    .max_w(px(260.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(note)
            }))
            .when_some(text_view, |tools, view| {
                tools.child(
                    ui::button("find")
                        .ghost()
                        .small()
                        .icon_size(TOOL_ICON)
                        .icon(Icon::empty().path("icons/search.svg"))
                        .tooltip_with_action("Find", &FindInText, Some(RESPONSE_TEXT))
                        .on_click(move |_: &ClickEvent, window, cx| {
                            view.update(cx, |v, cx| v.open_find(&FindInText, window, cx));
                        }),
                )
            })
            .children(self.render_compare(cx))
            .children(self.render_save_example(cx))
            .when(self.can_copy(), |tools| {
                tools.child(
                    ui::button("copy-response")
                        .ghost()
                        .small()
                        .icon_size(TOOL_ICON)
                        .icon(IconName::Copy)
                        .tooltip("Copy")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.copy(cx))),
                )
            })
            .child(
                ui::button("save-response")
                    .ghost()
                    .small()
                    .icon_size(TOOL_ICON)
                    .icon(Icon::empty().path("icons/download.svg"))
                    .tooltip("Save body to a file")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save(cx))),
            );
        let checks = self.shown().map(|s| checks(&s.sent.report));
        let (differing, only) = self.count_elsewhere();
        let color = only.map_or(Some(theme::colors(cx).status_client_error), |only| {
            self.color_of(only)
        });
        TabBar::new("response-views")
            .underline()
            .large()
            .px_3()
            .selected_index(selected)
            .children(View::ALL.map(|view| {
                let label: SharedString = match view {
                    View::Pretty => "Pretty".into(),
                    View::Raw => "Raw".into(),
                    View::Headers if headers > 0 => format!("Headers {headers}").into(),
                    View::Headers => "Headers".into(),
                    View::Tests => "Tests".into(),
                    View::Timeline => "Timeline".into(),
                };
                let tab = ui::tab().label(label);
                match checks {
                    Some(counts) if view == View::Tests => {
                        tests_tab(tab, counts, (differing, color), cx)
                    }
                    _ => tab,
                }
            }))
            .suffix(tools)
            .on_click(cx.listener(|this, ix: &usize, _, cx| {
                this.view = View::ALL[*ix];
                cx.notify();
            }))
    }

    fn render_view(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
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
        let Some(exchange) = self.exchange() else {
            return div().into_any_element();
        };
        match self.view {
            View::Pretty => match (&shown.pretty, &shown.image) {
                (_, Some(image)) if self.shows_picture() => div()
                    .size_full()
                    .p_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(Arc::clone(image))
                            .max_w_full()
                            .max_h_full()
                            .object_fit(ObjectFit::ScaleDown),
                    )
                    .into_any_element(),
                (Some(view), _) if view.read(cx).doc().is_empty() => note("No body".to_owned()),
                (view, _) => {
                    let body = match (view, &shown.preview) {
                        (Some(view), _) => view.clone().into_any_element(),
                        (None, Some(html)) => Self::render_preview(html, cx),
                        (None, None) => div().into_any_element(),
                    };
                    v_flex()
                        .size_full()
                        .children(shown.body_note.map(|text| {
                            div()
                                .flex_none()
                                .px_4()
                                .py_1p5()
                                .border_b_1()
                                .border_color(cx.theme().border)
                                .text_size(px(12.5))
                                .text_color(colors.text_secondary)
                                .child(text)
                        }))
                        .child(div().flex_1().min_h_0().child(body))
                        .into_any_element()
                }
            },
            View::Raw => shown
                .raw
                .clone()
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            View::Headers => self.render_headers(cx),
            View::Tests => self.render_tests(cx),
            View::Timeline => self.render_timeline(exchange, cx),
        }
    }

    fn render_headers(&self, cx: &App) -> AnyElement {
        let colors = theme::colors(cx);
        let row = |name: String, value: String| {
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
        };
        let cookies = self.cookies();
        let sent = self.sent_headers();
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
                    .child(section_title("Response", cx))
                    .children(self.headers().into_iter().map(|(n, v)| row(n, v)))
                    .when(!cookies.is_empty(), |list| {
                        list.child(section_title("Cookies", cx))
                            .children(cookies.into_iter().map(|c| {
                                v_flex()
                                    .gap_0p5()
                                    .pb_1()
                                    .child(row(c.name.clone(), c.value.clone()))
                                    .child(
                                        div()
                                            .pl(px(216.0))
                                            .text_size(px(11.5))
                                            .text_color(colors.text_secondary)
                                            .child(cookie_attributes(&c)),
                                    )
                            }))
                    })
                    .when(!sent.is_empty(), |list| {
                        list.child(section_title("Request", cx))
                            .children(sent.into_iter().map(|(n, v)| row(n, v)))
                    }),
            )
            .into_any_element()
    }

    /// Every assertion and test, passed or failed, with why and where; and
    /// a script that failed.
    fn render_tests(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = theme::colors(cx);
        let report = self.report().unwrap_or_default();
        let errors: Vec<_> = report.errors().map(|(p, e)| (p, e.clone())).collect();
        let tests: Vec<TestResult> = report.tests().cloned().collect();
        let nothing = errors.is_empty() && report.assertions.is_empty() && tests.is_empty();
        if nothing && !self.has_elsewhere() {
            return div()
                .p_4()
                .text_color(colors.text_secondary)
                .child("No assertions or tests")
                .into_any_element();
        }
        let mut list = v_flex().px_3().py_2().gap_1().text_size(px(12.5));
        for (ix, (phase, error)) in errors.into_iter().enumerate() {
            list = list.child(Self::check_row(
                ("script-error", ix),
                Mark::Failed,
                format!("{} failed", phase_title(phase)),
                Some(error.message),
                None,
                error.location,
                cx,
            ));
        }
        let (checks, assertions) = split_checks(report.assertions);
        if !assertions.is_empty() {
            list = list.child(section_title("Assertions", cx));
            for (ix, a) in assertions.iter().enumerate() {
                list = list.child(Self::assertion_row(ix, a, cx));
            }
        }
        if !tests.is_empty() {
            list = list.child(section_title("Tests", cx));
            for (ix, test) in tests.into_iter().enumerate() {
                let mark = Mark::of(&test);
                let skipped = skipped_message(&test);
                let (message, values, location) = match test.failure {
                    Some(f) => (
                        Some(f.message),
                        f.expected.map(|e| (e, f.actual.unwrap_or_default())),
                        f.location,
                    ),
                    None => (skipped, None, None),
                };
                list = list.child(Self::check_row(
                    ("test", ix),
                    mark,
                    test.name,
                    message,
                    values,
                    location,
                    cx,
                ));
            }
        }
        if !checks.is_empty() {
            list = list.child(
                h_flex()
                    .justify_between()
                    .items_end()
                    .child(section_title("API spec", cx))
                    .children(self.render_spec_link(cx)),
            );
            for (ix, c) in checks.into_iter().enumerate() {
                let name = check_name(&c);
                let id = ("spec-check", ix);
                list = list.child(Self::check_row(
                    id,
                    Mark::passed(c.passed),
                    name,
                    c.message,
                    None,
                    None,
                    cx,
                ));
            }
        }
        let list = list.children(self.render_elsewhere(cx));
        div()
            .id("response-tests")
            .size_full()
            .overflow_y_scroll()
            .child(list)
            .into_any_element()
    }

    fn render_spec_link(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let sent = &self.exchange()?.hops.first()?.request;
        let to = SentTo {
            method: sent.method.clone(),
            url: sent.url.clone(),
        };
        self.leads_to_spec.then(|| {
            ui::button("show-operation")
                .debug_selector(|| "show-operation".to_owned())
                .link()
                .xsmall()
                .label("Show operation")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(ResponsePanelEvent::ShowOperation(to.clone()));
                }))
        })
    }

    fn assertion_row(ix: usize, a: &AssertionResult, cx: &mut Context<Self>) -> AnyElement {
        let values = (!a.passed && a.actual.is_some())
            .then(|| (a.expected.clone(), a.actual.clone().unwrap_or_default()));
        Self::check_row(
            ("assertion", ix),
            Mark::passed(a.passed),
            a.label(),
            if a.passed { None } else { a.message.clone() },
            values,
            a.location.clone(),
            cx,
        )
    }

    /// A row of the Tests view: a mark, the name, and for a failure why,
    /// the expected and actual values, and a link to where it is.
    #[allow(clippy::too_many_arguments)]
    fn check_row(
        id: (&'static str, usize),
        mark: Mark,
        name: String,
        message: Option<String>,
        values: Option<(String, String)>,
        location: Option<Location>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = theme::colors(cx);
        let (mark, color) = match mark {
            Mark::Passed => ("✓", colors.status_success),
            Mark::Failed => ("✗", colors.status_server_error),
            Mark::Skipped => ("–", colors.text_secondary),
        };
        let value_row = |label: &'static str, value: String| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .w(px(64.0))
                        .flex_none()
                        .text_color(colors.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("JetBrains Mono")
                        .text_size(px(CODE_SIZE))
                        .child(value),
                )
        };
        let link = location.map(|at| {
            let text = at.to_string();
            ui::button(SharedString::from(format!("{}-at-{}", id.0, id.1)))
                .link()
                .xsmall()
                .label(text.clone())
                .accessibility_label(format!("Show {text}"))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(ResponsePanelEvent::GoTo(at.clone()));
                }))
        });
        v_flex()
            .py_0p5()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().w(px(14.0)).flex_none().text_color(color).child(mark))
                    .child(div().flex_1().min_w_0().child(name))
                    .children(link),
            )
            .when(message.is_some() || values.is_some(), |row| {
                row.child(
                    v_flex()
                        .pl(px(22.0))
                        .gap_0p5()
                        .children(message.map(|m| div().text_color(colors.text_secondary).child(m)))
                        .when_some(values, |d, (expected, actual)| {
                            d.child(value_row("Expected", expected))
                                .child(value_row("Actual", actual))
                        }),
                )
            })
            .into_any_element()
    }

    fn render_timeline(&self, exchange: &Exchange, cx: &App) -> AnyElement {
        let generated = self.report().map_or_else(Vec::new, |r| r.generated);
        let logs: Vec<(Phase, butter_core::script::Log)> =
            self.report().map_or_else(Vec::new, |r| {
                r.logs().map(|(p, l)| (p, l.clone())).collect()
            });
        div()
            .id("response-timeline")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .text_size(px(12.5))
                    .when(exchange.hops.len() > 1, |list| {
                        list.child(section_title(
                            if only_redirects(&exchange.hops) {
                                "Redirects"
                            } else {
                                "Requests"
                            },
                            cx,
                        ))
                        .children(timeline_redirects(exchange, cx))
                    })
                    .child(section_title("Timing", cx))
                    .children(timeline_timing(exchange.last(), cx))
                    .child(section_title("Connection", cx))
                    .children(timeline_connection(exchange.last(), cx))
                    .when(!generated.is_empty(), |list| {
                        list.child(section_title("Dynamic values", cx)).children(
                            generated.into_iter().map(|(name, value)| {
                                timeline_row(
                                    None,
                                    &name,
                                    div().font_family("JetBrains Mono").child(value),
                                    cx,
                                )
                            }),
                        )
                    })
                    .when(!logs.is_empty(), |list| {
                        list.child(section_title("Logs", cx))
                            .children(timeline_logs(&logs, cx))
                    }),
            )
            .into_any_element()
    }
}

impl Default for ResponsePanel {
    fn default() -> Self {
        Self::new()
    }
}

/// The Tests tab with how many passed, of how many: green when all did,
/// else red. After it, how many differences there are with other
/// environments, and the colour to mark them with.
/// What the mock server answered with, which leads to it.
fn answered_by(answered: &Answered) -> ui::Button {
    ui::button("answered-by")
        .debug_selector(|| "answered-by".to_owned())
        .ghost()
        .icon_size(14.0)
        .icon(Icon::empty().path("icons/server.svg"))
        .label(crate::mock_view::in_words(answered))
        .tooltip_with_action(
            "Open the mock server",
            &ShowMockServer,
            Some(crate::actions::WORKSPACE),
        )
        .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowMockServer), cx))
}

fn tests_tab(
    tab: Tab,
    (passed, total): (usize, usize),
    (differing, marker): (usize, Option<Hsla>),
    cx: &App,
) -> Tab {
    if total == 0 && differing == 0 {
        return tab;
    }
    let colors = theme::colors(cx);
    let color = if passed == total {
        colors.status_success
    } else {
        colors.status_server_error
    };
    let failed = total - passed;
    let mut spoken = match (total, failed) {
        (0, _) => "Tests".to_owned(),
        (_, 0) => format!("Tests, all {total} passed"),
        _ => format!("Tests, {failed} of {total} failed"),
    };
    match differing {
        0 => {}
        1 => spoken.push_str(", 1 difference with other environments"),
        n => {
            let _ = write!(spoken, ", {n} differences with other environments");
        }
    }
    tab.aria_label(spoken).suffix(
        h_flex()
            .ml_1()
            .gap_2()
            .when(total > 0, |row| {
                row.child(div().text_color(color).child(format!("{passed}/{total}")))
            })
            .when(differing > 0, |row| {
                row.child(
                    h_flex()
                        .gap_0p5()
                        .text_color(colors.status_client_error)
                        .child(env_color::marker(marker, cx).size(px(13.0)))
                        .child(differing.to_string()),
                )
            }),
    )
}

/// The comparisons with the API spec, and the request's own assertions.
fn split_checks(results: Vec<AssertionResult>) -> (Vec<AssertionResult>, Vec<AssertionResult>) {
    results.into_iter().partition(specification::is_check)
}

/// What a comparison with the API spec is about: the place that differs.
fn check_name(check: &AssertionResult) -> String {
    if check.passed {
        "The response matches".to_owned()
    } else {
        check.target.clone()
    }
}

/// How a check in the Tests view went.
#[derive(Clone, Copy)]
enum Mark {
    Passed,
    Failed,
    Skipped,
}

impl Mark {
    fn passed(passed: bool) -> Self {
        if passed { Self::Passed } else { Self::Failed }
    }

    fn of(test: &TestResult) -> Self {
        if test.skipped() {
            Self::Skipped
        } else {
            Self::passed(test.passed())
        }
    }
}

/// What a skipped test says under its name.
fn skipped_message(test: &TestResult) -> Option<String> {
    test.skipped_text()
        .map(|text| text.replacen("skipped", "Skipped", 1))
}

/// How many assertions and tests passed, of how many that weren't skipped.
fn checks(report: &Report) -> (usize, usize) {
    let assertions = report.assertions.iter().filter(|a| a.passed).count();
    (
        assertions + report.passed(),
        report.assertions.len() + report.passed() + report.failed(),
    )
}

fn phase_title(phase: Phase) -> &'static str {
    match phase {
        Phase::PreRequest => "The pre-request script",
        Phase::PostResponse => "The post-response script",
        Phase::Tests => "The test script",
    }
}

/// The scripts' logs, in the order written: the phase, then the text,
/// coloured by level.
fn timeline_logs(logs: &[(Phase, butter_core::script::Log)], cx: &App) -> Vec<AnyElement> {
    let colors = theme::colors(cx);
    let theme = cx.theme();
    logs.iter()
        .map(|(phase, log)| {
            let color = match log.level {
                LogLevel::Error => theme.danger,
                LogLevel::Warn => theme.warning,
                LogLevel::Debug => colors.text_secondary,
                LogLevel::Log | LogLevel::Info => theme.foreground,
            };
            let phase = match phase {
                Phase::PreRequest => "pre-request",
                Phase::PostResponse => "post-response",
                Phase::Tests => "tests",
            };
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(128.0))
                        .flex_none()
                        .text_color(colors.text_secondary)
                        .child(phase),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family("JetBrains Mono")
                        .text_size(px(CODE_SIZE))
                        .text_color(color)
                        .child(log.text.clone()),
                )
                .into_any_element()
        })
        .collect()
}

/// Whether every hop before the last was a redirect, rather than a challenge
/// answered by sending again.
fn only_redirects(hops: &[butter_core::http::Hop]) -> bool {
    hops[..hops.len().saturating_sub(1)]
        .iter()
        .all(|h| h.response.is_redirect())
}

/// One row per hop: its status, request and time.
fn timeline_redirects(exchange: &Exchange, cx: &App) -> Vec<AnyElement> {
    let colors = theme::colors(cx);
    exchange
        .hops
        .iter()
        .enumerate()
        .map(|(n, hop)| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(px(16.0))
                        .text_color(colors.text_secondary)
                        .child((n + 1).to_string()),
                )
                .child(
                    div()
                        .w(px(56.0))
                        .flex_none()
                        .font_family("JetBrains Mono")
                        .text_color(status_color(hop.response.status, cx))
                        .child(hop.response.status.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family("JetBrains Mono")
                        .child(format!("{} {}", hop.request.method, hop.request.url)),
                )
                .child(
                    div()
                        .text_color(colors.text_secondary)
                        .child(format_duration(hop.timing.total)),
                )
                .into_any_element()
        })
        .collect()
}

/// A row of the timeline: a dot, a name and a value.
fn timeline_row(dot: Option<Hsla>, name: &str, value: impl IntoElement, cx: &App) -> AnyElement {
    h_flex()
        .gap_2()
        .child(
            div()
                .size(px(8.0))
                .rounded_full()
                .when_some(dot, gpui::Styled::bg),
        )
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(theme::colors(cx).text_secondary)
                .child(name.to_owned()),
        )
        .child(value)
        .into_any_element()
}

/// A bar of where the time went, then each phase and the total.
fn timeline_timing(hop: &Hop, cx: &App) -> Vec<AnyElement> {
    let colors = theme::colors(cx);
    let phases: Vec<(&str, Duration, Hsla)> = phases(hop)
        .into_iter()
        .zip(phase_colors(cx))
        .map(|((name, d), color)| (name, d, color))
        .collect();
    // The bar shares out the measured phases; the total also holds time
    // between them, such as reading headers.
    let measured: f32 = phases.iter().map(|(_, d, _)| d.as_secs_f32()).sum();
    let measured = measured.max(f32::EPSILON);
    let bar = h_flex()
        .h(px(8.0))
        .w_full()
        .rounded(px(3.0))
        .overflow_hidden()
        .bg(colors.raised)
        .children(
            phases
                .iter()
                .filter(|(_, d, _)| !too_short(*d))
                .map(|(_, d, color)| {
                    div()
                        .h_full()
                        .w(gpui::relative(d.as_secs_f32() / measured))
                        .bg(*color)
                }),
        )
        .into_any_element();
    let mut rows = vec![bar];
    for (name, duration, color) in &phases {
        let value = div()
            .font_family("JetBrains Mono")
            .when(too_short(*duration), |d| {
                d.text_color(colors.text_secondary)
            })
            .child(if too_short(*duration) {
                "—".to_owned()
            } else {
                format_duration(*duration)
            });
        rows.push(timeline_row(Some(*color), name, value, cx));
    }
    let total = div()
        .font_family("JetBrains Mono")
        .font_semibold()
        .child(format_duration(hop.timing.total));
    rows.push(timeline_row(None, "Total", total, cx));
    rows
}

/// The protocol, the addresses and, over TLS, what was agreed.
fn timeline_connection(hop: &Hop, cx: &App) -> Vec<AnyElement> {
    let mut facts: Vec<(&str, String)> = vec![
        ("Protocol", hop.response.version.clone()),
        ("Remote address", hop.connection.remote.to_string()),
        ("Local address", hop.connection.local.to_string()),
    ];
    if let Some(proxy) = &hop.connection.proxy {
        facts.insert(1, ("Proxy", proxy.clone()));
    }
    if let Some(tls) = &hop.connection.tls {
        facts.push(("TLS", tls.version.clone()));
        facts.push(("Cipher", tls.cipher.clone()));
        if let Some(alpn) = &tls.alpn {
            facts.push(("ALPN", alpn.clone()));
        }
        facts.push((
            "Certificates",
            if tls.insecure {
                "Not checked".to_owned()
            } else {
                crate::workspace::plural(tls.certificates.len(), "certificate", "certificates")
            },
        ));
        match &tls.client_certificate {
            Some(name) => facts.push(("Client certificate", name.clone())),
            None if tls.client_certificate_requested => {
                facts.push(("Client certificate", "Asked for, none set".to_owned()));
            }
            None => {}
        }
    }
    facts
        .into_iter()
        .map(|(name, value)| {
            timeline_row(
                None,
                name,
                div().font_family("JetBrains Mono").child(value),
                cx,
            )
        })
        .collect()
}

/// Under a microsecond: a phase that didn't happen, such as looking up
/// an IP address.
fn too_short(d: Duration) -> bool {
    d < Duration::from_micros(1)
}

/// Where one hop's time went.
fn phases(hop: &Hop) -> [(&'static str, Duration); 6] {
    let t = &hop.timing;
    [
        ("DNS lookup", t.dns),
        ("Connect", t.connect),
        ("TLS handshake", t.tls),
        ("Send", t.send),
        ("Wait", t.wait),
        ("Download", t.download),
    ]
}

/// The colours of the phases, in the same order.
fn phase_colors(cx: &App) -> [Hsla; 6] {
    let c = theme::colors(cx);
    [
        c.timing_dns,
        c.timing_connect,
        c.timing_tls,
        c.text_secondary,
        c.timing_wait,
        c.timing_download,
    ]
}

fn section_title(title: &str, cx: &App) -> impl IntoElement {
    div()
        .pt_3()
        .pb_1()
        .font_family(cx.theme().font_family.clone())
        .text_size(px(12.0))
        .font_semibold()
        .text_color(theme::colors(cx).text_secondary)
        .child(title.to_owned())
}

/// `Domain .example.com · Path / · Max-Age 3600 · Secure · HttpOnly`
fn cookie_attributes(c: &SetCookie) -> String {
    let mut parts = Vec::new();
    for (name, value) in [
        ("Domain", &c.domain),
        ("Path", &c.path),
        ("Expires", &c.expires),
        ("Max-Age", &c.max_age),
        ("SameSite", &c.same_site),
    ] {
        if let Some(value) = value {
            parts.push(format!("{name} {value}"));
        }
    }
    if c.secure {
        parts.push("Secure".to_owned());
    }
    if c.http_only {
        parts.push("HttpOnly".to_owned());
    }
    if parts.is_empty() {
        "Session cookie".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// The body as a picture, when its content type says it is one gpui draws.
fn image_of(exchange: &Exchange) -> Option<Arc<Image>> {
    let response = exchange.response();
    let content_type = response.header("content-type")?.to_ascii_lowercase();
    let format = match content_type.split(';').next()?.trim() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        "image/svg+xml" => ImageFormat::Svg,
        "image/bmp" => ImageFormat::Bmp,
        "image/tiff" => ImageFormat::Tiff,
        _ => return None,
    };
    (!response.body.is_empty()).then(|| Arc::new(Image::from_bytes(format, response.body.clone())))
}

/// A name to save a body as: the URL's last part, with an extension that
/// fits the content type when it has none.
fn file_name(url: &str, content_type: Option<&str>) -> String {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let path = path.split_once("://").map_or(path, |(_, rest)| rest);
    let last = path
        .split_once('/')
        .and_then(|(_, p)| p.rsplit('/').find(|s| !s.is_empty()))
        .unwrap_or("response");
    let last: String = last
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if last.contains('.') {
        return last;
    }
    let mime = content_type
        .and_then(|t| t.split(';').next())
        .map_or_else(String::new, |t| t.trim().to_ascii_lowercase());
    let extension = match mime.as_str() {
        m if m.ends_with("json") => "json",
        "text/html" => "html",
        m if m.ends_with("xml") => "xml",
        "text/plain" => "txt",
        "text/csv" => "csv",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "application/pdf" => "pdf",
        _ => "bin",
    };
    format!("{last}.{extension}")
}

/// `~/Downloads` when there is one, else the home folder.
fn downloads_folder() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let downloads = home.join("Downloads");
    if downloads.is_dir() { downloads } else { home }
}

/// Pages opened in the browser before today are no longer needed.
fn remove_old_pages(folder: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let day = Duration::from_hours(24);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > day));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `200 OK`, or `200` in HTTP/2, which has no reason phrases.
pub(crate) fn status_text(status: u16, reason: &str) -> String {
    if reason.is_empty() {
        status.to_string()
    } else {
        format!("{status} {reason}")
    }
}

pub(crate) fn status_color(status: u16, cx: &App) -> Hsla {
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
pub(crate) fn error_title(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "Invalid request",
        ErrorKind::Dns => "Host not found",
        ErrorKind::Connect => "Couldn't connect",
        ErrorKind::Tls => "Secure connection failed",
        ErrorKind::Timeout => "Timed out",
        ErrorKind::Protocol => "Not a valid HTTP response",
        ErrorKind::Io => "Connection lost",
        ErrorKind::TooManyRedirects => "Too many redirects",
        ErrorKind::NotAllowed => "Not allowed",
    }
}

impl Render for ResponsePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        // Screen readers announce how a send ends, wherever the reader is.
        let announcement = self.summary().replace(" · ", ", ");
        let panel = v_flex()
            .id("response")
            .relative()
            .size_full()
            .min_w_0()
            .child(
                gpui_component::live_region::LiveRegion::new("response-status", announcement)
                    .absolute()
                    .size_0()
                    .overflow_hidden(),
            );
        let shown = match &self.state {
            // A panel that only shows has nothing to offer before then.
            State::Idle if !self.certificate_actions => return panel,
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
                        .child(format!("Canceled after {}", format_duration(*after))),
                );
            }
            State::Sent(shown) => shown,
        };
        let failed = !matches!(shown.sent.outcome, Outcome::Response(_));
        let summary = self.render_summary(shown, cx);
        let warnings = Self::render_warnings(shown, cx);
        if shown.explained() {
            return panel.child(summary).children(warnings);
        }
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

/// Asks before trusting `refused`, showing what it is.
fn confirm_trust(refused: ServerCertificate, window: &mut Window, cx: &mut Context<ResponsePanel>) {
    let this = cx.entity().downgrade();
    let info = refused.info();
    ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
        let this = this.clone();
        let refused = refused.clone();
        let alert = alert
            .title(format!("Trust this certificate for {}?", refused.authority))
            .width(ui::dialog::FORM)
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Trust certificate", focus),
                cx,
            ))
            .on_ok(move |_, _, cx| {
                this.update(cx, |_, cx| {
                    cx.emit(ResponsePanelEvent::TrustCertificate(refused.clone()));
                })
                .ok();
                true
            });
        match &info {
            Some(info) => alert.description(certificate_details(info, cx)),
            None => alert,
        }
    });
}

/// Asks before skipping certificate checks for `server`.
fn confirm_skip(server: String, window: &mut Window, cx: &mut Context<ResponsePanel>) {
    let this = cx.entity().downgrade();
    ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
        let this = this.clone();
        let server = server.clone();
        alert
            .title(format!("Skip certificate checks for {server}?"))
            .description("Butter will accept any certificate this server presents.")
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Skip checks", focus).danger(),
                cx,
            ))
            .on_ok(move |_, _, cx| {
                this.update(cx, |_, cx| {
                    cx.emit(ResponsePanelEvent::SkipChecks(server.clone()));
                })
                .ok();
                true
            })
    });
}

/// Who a certificate is for and from, how long it is good for, and its
/// fingerprint.
pub(crate) fn certificate_details(info: &CertificateInfo, cx: &App) -> AnyElement {
    let colors = theme::colors(cx);
    let issued_to = info
        .common_name
        .clone()
        .unwrap_or_else(|| info.subject.clone());
    let issued_by = if info.self_signed {
        "Itself".to_owned()
    } else {
        info.issuer_common_name
            .clone()
            .unwrap_or_else(|| info.issuer.clone())
    };
    let hosts = if info.names.is_empty() {
        "None".to_owned()
    } else {
        info.names.join(", ")
    };
    let expired = jiff::Timestamp::now().as_second() > info.not_after;
    let until = local_date(info.not_after);
    let row = |label: &'static str, value: AnyElement| {
        h_flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .w(px(84.0))
                    .flex_none()
                    .text_color(colors.text_secondary)
                    .child(label),
            )
            .child(div().flex_1().min_w_0().child(value))
    };
    let text = |value: String| div().child(value).into_any_element();
    v_flex()
        .gap_1p5()
        .text_size(px(12.5))
        .child(row("Issued to", text(issued_to)))
        .child(row("Issued by", text(issued_by)))
        .child(row("Hosts", text(hosts)))
        .child(row(
            if expired { "Expired" } else { "Valid until" },
            text(until),
        ))
        .child(row(
            "SHA-256",
            // Four lines of 8 bytes, never broken inside a byte.
            v_flex()
                .font_family("JetBrains Mono")
                .text_size(px(11.5))
                .children(
                    info.sha256
                        .split(':')
                        .collect::<Vec<_>>()
                        .chunks(8)
                        .map(|bytes| div().child(bytes.join(":"))),
                )
                .into_any_element(),
        ))
        .into_any_element()
}

/// Such as `3 Dec 2026`, in this machine's time zone.
pub(crate) fn local_date(secs: i64) -> String {
    jiff::Timestamp::from_second(secs).map_or_else(
        |_| "—".to_owned(),
        |t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%-d %b %Y")
                .to_string()
        },
    )
}

/// Such as `0.4 s`, for a count that ticks up.
fn format_seconds(d: Duration) -> String {
    format!("{:.1} s", d.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_files_are_named_after_the_url() {
        assert_eq!(
            file_name("https://x.io/api/orders?page=2", Some("application/json")),
            "orders.json"
        );
        assert_eq!(
            file_name("https://x.io/files/report.pdf", Some("application/pdf")),
            "report.pdf"
        );
        assert_eq!(
            file_name("https://x.io/", Some("text/html; charset=utf-8")),
            "response.html"
        );
        assert_eq!(file_name("https://x.io", None), "response.bin");
        assert_eq!(
            file_name("https://x.io/a b:c", Some("text/plain")),
            "a-b-c.txt"
        );
    }

    #[test]
    fn cookie_attributes_read_as_a_line() {
        let c = cookies::parse_set_cookie("sid=1; Path=/; Max-Age=60; Secure; HttpOnly").unwrap();
        assert_eq!(
            cookie_attributes(&c),
            "Path / · Max-Age 60 · Secure · HttpOnly"
        );
        let c = cookies::parse_set_cookie("pref=x").unwrap();
        assert_eq!(cookie_attributes(&c), "Session cookie");
    }
    #[gpui::test]
    fn sent_headers_show_what_auth_added_with_secrets_hidden(cx: &mut gpui::TestAppContext) {
        use butter_core::http::{Hop, Raw, Response, SentRequest, Timing};
        let address = "127.0.0.1:80".parse().unwrap();
        let hop = Hop {
            request: SentRequest {
                method: "GET".into(),
                url: "http://h/".into(),
                version: "HTTP/1.1",
                headers: vec![
                    ("Host".into(), "h".into()),
                    ("Authorization".into(), "Bearer t0ps3cret".into()),
                ],
                body: Vec::new(),
            },
            response: Response {
                version: "HTTP/1.1".into(),
                status: 200,
                reason: "OK".into(),
                headers: vec![("Content-Length".into(), "0".into())],
                body: Vec::new(),
                encoded_size: 0,
                decode_error: None,
            },
            raw: Raw::default(),
            timing: Timing::default(),
            connection: butter_core::http::Connection {
                remote: address,
                local: address,
                tls: None,
                proxy: None,
            },
        };
        let sent = Sent {
            outcome: Outcome::Response(Exchange { hops: vec![hop] }),
            secrets: vec!["t0ps3cret".into()],
            warnings: Vec::new(),
            needs_environment: false,
            report: butter_core::sending::Report::default(),
        };
        let panel = cx.new(|_| ResponsePanel::new());
        panel.update(cx, |p, cx| p.set_sent(sent, cx));
        let lines = cx.read(|cx| panel.read(cx).lines(View::Headers, cx));
        assert_eq!(
            lines,
            [
                "Content-Length: 0".to_owned(),
                "Request".into(),
                "Host: h".into(),
                format!("Authorization: Bearer {MASK}"),
            ]
        );
        panel.update(cx, |p, cx| p.set_reveal(true, cx));
        let lines = cx.read(|cx| panel.read(cx).lines(View::Headers, cx));
        assert_eq!(lines[3], "Authorization: Bearer t0ps3cret");
    }
}
