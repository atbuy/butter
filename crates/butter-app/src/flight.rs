//! One request on its way, or how it went: what the results of requests sent
//! together keep about each, and its bar on the clock they share.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use butter_core::http::{Exchange, format_duration};
use butter_core::model::{Method, Request};
use butter_core::specification::{Elsewhere, Fit};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, Div, Entity, Hsla, ParentElement as _, SharedString, Styled as _, div, px,
    relative,
};
use gpui_component::{ActiveTheme as _, h_flex};
use tokio::task::AbortHandle;

use crate::engine::{self, Job, Moments, Outcome, Sending, Sent};
use crate::request_view::Started;
use crate::response_panel::status_text;
use crate::session::Session;
use crate::theme;

const BAR_HEIGHT: f32 = 10.0;
/// The parts the clock is divided into.
pub const DIVISIONS: u8 = 4;

/// The environment a request is sent with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Environment {
    /// Whichever is chosen when it is sent.
    #[default]
    Chosen,
    /// This one, or none.
    Fixed(Option<String>),
}

impl Environment {
    pub fn name<'a>(&'a self, session: &'a Session) -> Option<&'a str> {
        match self {
            Environment::Chosen => session.environment(),
            Environment::Fixed(name) => name.as_deref(),
        }
    }
}

/// A request to send together with others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    /// How many times to send it.
    pub times: usize,
    pub environment: Environment,
}

impl Target {
    pub fn new(path: PathBuf, times: usize) -> Self {
        Self {
            path,
            times,
            environment: Environment::Chosen,
        }
    }

    pub fn with(mut self, environment: Option<String>) -> Self {
        self.environment = Environment::Fixed(environment);
        self
    }
}

/// A send that ended earlier, to compare with another.
#[derive(Clone)]
pub struct Earlier {
    pub sent: Arc<Sent>,
    pub environment: Option<String>,
    pub started: SystemTime,
    /// Whether it was read from the history, its secrets masked.
    pub kept: bool,
    /// Whether the history kept only the start of its body.
    pub cut: bool,
}

pub enum State {
    /// Being prepared, or sent and not answered yet.
    Going,
    Done(Arc<Sent>),
    Cancelled {
        at: Instant,
    },
}

/// One of the requests, and how it went.
pub struct Flight {
    pub path: PathBuf,
    pub name: SharedString,
    /// Which one it is of those that send the same request, from 1.
    pub number: Option<usize>,
    pub method: Option<Method>,
    /// The environment to send it with again.
    pub choice: Environment,
    /// The one it was sent with.
    pub environment: Option<String>,
    /// When it was sent, for one that wasn't sent with the others here.
    pub earlier: Option<SystemTime>,
    pub kept: bool,
    pub cut: bool,
    /// What was sent, for one that was sent here.
    pub request: Option<Arc<Request>>,
    /// How it compares with other environments, when that was looked at
    /// again since it ended.
    pub elsewhere: Option<Vec<Elsewhere>>,
    moments: Arc<Moments>,
    abort: Option<AbortHandle>,
    stop: Arc<AtomicBool>,
    pub state: State,
}

impl Flight {
    /// Its name, and which one it is when there are several.
    pub fn title(&self) -> String {
        match self.number {
            Some(n) => format!("{} #{n}", self.name),
            None => self.name.to_string(),
        }
    }

    /// The moment it left, for one sent with the others here.
    pub fn left(&self) -> Option<Instant> {
        self.moments.left()
    }

    /// Stops it, unless it has ended.
    pub fn cancel(&mut self) -> bool {
        if !self.is_going() {
            return false;
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(abort) = &self.abort {
            abort.abort();
        }
        self.state = State::Cancelled { at: Instant::now() };
        true
    }

    /// Keeps it next to a new one that isn't sent with it.
    pub fn set_earlier(&mut self) {
        if self.earlier.is_none()
            && let Some(left) = self.left()
        {
            self.earlier = SystemTime::now().checked_sub(left.elapsed());
        }
    }

    /// Where its time went, in words.
    pub fn phases_in_words(&self) -> Option<String> {
        let [connect, wait, download] = times(self.exchange()?).map(format_duration);
        Some(format!(
            "Connecting {connect}, waiting {wait}, downloading {download}"
        ))
    }

    /// One that ended earlier.
    pub fn ended(
        path: PathBuf,
        name: SharedString,
        method: Option<Method>,
        earlier: Earlier,
    ) -> Self {
        Self {
            path,
            name,
            number: None,
            method,
            choice: Environment::Chosen,
            environment: earlier.environment,
            earlier: Some(earlier.started),
            kept: earlier.kept,
            cut: earlier.cut,
            request: None,
            elsewhere: None,
            moments: Arc::default(),
            abort: None,
            stop: Arc::default(),
            state: State::Done(earlier.sent),
        }
    }

    pub fn is_going(&self) -> bool {
        matches!(self.state, State::Going)
    }

    pub fn exchange(&self) -> Option<&Exchange> {
        match &self.state {
            State::Done(sent) => match &sent.outcome {
                Outcome::Response(exchange) => Some(exchange),
                Outcome::NotPrepared(_) | Outcome::NotSent(_) => None,
            },
            State::Going | State::Cancelled { .. } => None,
        }
    }

    /// How it compares with other environments, in short.
    pub fn fits(&self) -> Vec<Fit> {
        let all = match (&self.elsewhere, &self.state) {
            (Some(elsewhere), _) => elsewhere,
            (None, State::Done(sent)) => &sent.report.elsewhere,
            (None, _) => return Vec::new(),
        };
        all.iter().map(Elsewhere::in_short).collect()
    }

    /// Why there is no response, in words.
    pub fn problem(&self) -> Option<String> {
        match &self.state {
            State::Done(sent) => match &sent.outcome {
                Outcome::NotPrepared(why) => Some(why.clone()),
                Outcome::NotSent(err) => Some(engine::capitalized(&err.message)),
                Outcome::Response(_) => None,
            },
            State::Going | State::Cancelled { .. } => None,
        }
    }

    /// How long it has been on its way, or was.
    pub fn took(&self, now: Instant) -> Option<Duration> {
        if self.earlier.is_some() {
            return self.exchange().map(Exchange::total_time);
        }
        let left = self.moments.left()?;
        let end = match self.state {
            State::Going => self.moments.back().unwrap_or(now),
            State::Done(_) => self.moments.back()?,
            State::Cancelled { at } => at,
        };
        Some(
            self.exchange()
                .map_or_else(|| end.saturating_duration_since(left), Exchange::total_time),
        )
    }

    /// Where it begins on the clock that starts at `start`, and how long it
    /// is.
    pub fn span(&self, start: Instant, now: Instant) -> Option<(Duration, Duration)> {
        let offset = match self.earlier {
            // Each has a clock of its own then, and all start together.
            Some(_) => Duration::ZERO,
            None => self.moments.left()?.saturating_duration_since(start),
        };
        Some((offset, self.took(now)?))
    }

    pub fn status(&self) -> String {
        match &self.state {
            State::Going if self.moments.left().is_none() => "Preparing".to_owned(),
            State::Going => "Sending".to_owned(),
            State::Cancelled { .. } => "Canceled".to_owned(),
            State::Done(sent) => match &sent.outcome {
                Outcome::Response(exchange) => {
                    let r = exchange.response();
                    status_text(r.status, &r.reason)
                }
                Outcome::NotPrepared(_) => "Not sent".to_owned(),
                Outcome::NotSent(_) => "No response".to_owned(),
            },
        }
    }
}

/// What to call a request while it is sent: its name, and which one it is of
/// those that send the same.
pub struct Label {
    pub name: SharedString,
    pub number: Option<usize>,
    pub choice: Environment,
}

/// Sends `jobs` together. `finished` gets each one's place and how it went;
/// what was sent is kept in the history even when the view has gone.
pub fn launch<V: 'static>(
    jobs: Vec<(Label, Job)>,
    session: &Entity<Session>,
    cx: &mut Context<V>,
    finished: impl Fn(&mut V, usize, Arc<Sent>, &mut Context<V>) + Clone + 'static,
) -> Vec<Flight> {
    let (labels, jobs): (Vec<Label>, Vec<Job>) = jobs.into_iter().unzip();
    let about: Vec<_> = jobs
        .iter()
        .map(|job| {
            (
                Started::of(job),
                Arc::new(job.request.clone()),
                job.environment.clone(),
            )
        })
        .collect();
    engine::send_together(jobs)
        .into_iter()
        .zip(labels.into_iter().zip(about))
        .enumerate()
        .map(
            |(ix, (sending, (label, (started, request, environment))))| {
                let Sending { handle, moments } = sending;
                let flight = Flight {
                    path: started.path.clone(),
                    name: label.name,
                    number: label.number,
                    method: request.method,
                    choice: label.choice,
                    environment,
                    earlier: None,
                    kept: false,
                    cut: false,
                    request: Some(request),
                    elsewhere: None,
                    moments,
                    abort: Some(handle.abort_handle()),
                    stop: Arc::clone(&started.stop),
                    state: State::Going,
                };
                let (session, finished) = (session.clone(), finished.clone());
                // Not stopped with the view: what was sent is still kept.
                cx.spawn(async move |this, cx| {
                    let sent = match handle.await {
                        Ok(sent) => sent,
                        Err(err) if err.is_cancelled() => return,
                        Err(err) => {
                            Sent::not_prepared(format!("Sending stopped unexpectedly: {err}"))
                        }
                    };
                    let sent = Arc::new(sent);
                    session.update(cx, |session, cx| started.finish(&sent, session, cx));
                    this.update(cx, |this, cx| finished(this, ix, sent, cx))
                        .ok();
                })
                .detach();
                flight
            },
        )
        .collect()
}

/// The clock the bars are drawn on.
#[derive(Clone, Copy)]
pub struct Clock {
    pub start: Instant,
    pub now: Instant,
    pub length: Duration,
}

/// The row's bar on the shared clock: one colour until the response is
/// in, then where its time went.
pub fn render_track(row: &Flight, clock: Clock, cx: &App) -> Div {
    let colors = theme::colors(cx);
    let border = cx.theme().border;
    let track = div()
        .relative()
        .h(px(BAR_HEIGHT))
        .children((0..DIVISIONS).map(|n| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(f32::from(n) / f32::from(DIVISIONS)))
                .w(px(1.0))
                .bg(border)
        }));
    let Some((offset, took)) = row.span(clock.start, clock.now) else {
        return track;
    };
    let parts = match row.exchange() {
        Some(exchange) => phases(exchange, cx).to_vec(),
        None => vec![(took, colors.text_secondary)],
    };
    let parts: Vec<_> = parts.into_iter().filter(|(d, _)| !d.is_zero()).collect();
    let whole: Duration = parts.iter().map(|(part, _)| *part).sum();
    let last = parts.len().saturating_sub(1);
    track.child(
        h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .left(relative(share(offset, clock.length)))
            .w(relative(share(took, clock.length)))
            .min_w(px(2.0))
            .children(parts.into_iter().enumerate().map(|(ix, (part, color))| {
                div()
                    .h_full()
                    .w(relative(share(part, whole)))
                    .bg(color)
                    .when(ix == 0, |d| d.rounded_l(px(3.0)))
                    .when(ix == last, |d| d.rounded_r(px(3.0)))
            })),
    )
}

/// Where the exchange's time went, all its hops together: connecting,
/// waiting and downloading.
fn times(exchange: &Exchange) -> [Duration; 3] {
    let sum = |f: &dyn Fn(&butter_core::http::Timing) -> Duration| {
        exchange.hops.iter().map(|hop| f(&hop.timing)).sum()
    };
    [
        sum(&|t| t.dns + t.connect + t.tls),
        sum(&|t| t.send + t.wait),
        sum(&|t| t.download),
    ]
}

/// The same, each with its colour.
fn phases(exchange: &Exchange, cx: &App) -> [(Duration, Hsla); 3] {
    let [connect, wait, download] = times(exchange);
    let colors = phase_colors(cx);
    [
        (connect, colors[0]),
        (wait, colors[1]),
        (download, colors[2]),
    ]
}

pub fn phase_colors(cx: &App) -> [Hsla; 3] {
    let colors = theme::colors(cx);
    [
        colors.timing_connect,
        colors.timing_wait,
        colors.timing_download,
    ]
}

/// `part` of `whole`, from 0 to 1.
fn share(part: Duration, whole: Duration) -> f32 {
    if whole.is_zero() {
        return 0.0;
    }
    part.div_duration_f32(whole).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_stay_within_the_bar() {
        let ms = Duration::from_millis;
        assert!((share(ms(50), ms(200)) - 0.25).abs() < 1e-6);
        assert!((share(ms(300), ms(200)) - 1.0).abs() < 1e-6);
        assert!(share(ms(5), ms(0)).abs() < 1e-6);
    }
}
