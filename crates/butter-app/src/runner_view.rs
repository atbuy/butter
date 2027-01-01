//! The collection runner, in a tab: every request of a folder, or of the
//! whole collection, sent in the tree's order with its scripts and tests,
//! as many rounds as asked or once for each row of a data file. Results
//! come in as each request finishes; a click on one shows its response,
//! tests and logs.
//!
//! The same view shows a run kept in the history: its results as they
//! were, each response read back from the history when clicked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use butter_core::collection::{Collection, Node};
use butter_core::history::{Entry, Outcome as Kept, RunRecord, RunResult, RunSummary, Store};
use butter_core::http::format_duration;
use butter_core::model::Method;
use butter_core::runner::{self, Row, Settings, Stopped, Totals, Verdict};
use butter_core::sending::Spot;
use butter_core::specification::{Elsewhere, Fit};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::InputState;
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};

use crate::actions::{self, RunCollection};
use crate::also_check::{self, AlsoCheck, Item};
use crate::engine::{self, Outcome, RunHandle, RunUpdate, Sent};
use crate::response_panel::{
    ResponsePanel, ResponsePanelEvent, SentTo, View, environments_menu, status_color,
};
use crate::session::{Session, SessionEvent};
use crate::sidebar::{ROW_HEIGHT, method_label};
use crate::split::Split;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// Where runner tabs sit among the collection's files: a folder no request
/// can be in. A folder's runner is at `.butter/run/<folder>`, the
/// collection's at `.butter/run` itself.
pub const TAB_DIR: &str = ".butter/run";
/// Where the tabs of runs kept in the history sit: `.butter/runs/<id>`.
pub const PAST_DIR: &str = ".butter/runs";

/// The most rounds a run may have.
const MAX_ITERATIONS: usize = 100_000;
/// The longest delay between two requests, in milliseconds.
const MAX_DELAY_MS: u64 = 3_600_000;

/// The tab path of the runner of the folder at `start`.
pub fn tab_path(start: &Path) -> PathBuf {
    Path::new(TAB_DIR).join(start)
}

/// The tab path of a run kept in the history.
pub fn past_tab_path(id: &str) -> PathBuf {
    Path::new(PAST_DIR).join(id)
}

pub enum RunnerEvent {
    /// Show this script line or assertion.
    GoTo(Spot),
    /// Show what the API spec says of the operation this request was sent
    /// to.
    ShowOperation(PathBuf, SentTo),
    /// Something to tell, such as a link to a script that has gone.
    Notice(String),
    /// Run the folder at `start` again, set up as this run was.
    RunAgain { start: PathBuf, settings: Settings },
}

/// A request that finished, and what to show for it.
struct Done {
    /// Its place in its round.
    index: usize,
    result: RunResult,
    /// What the response panel shows: there from a live run, read from the
    /// history for a kept one.
    sent: Option<Arc<Sent>>,
    /// The folders from the run's start down to the request.
    folders: String,
    /// How it compares with other environments, when that was looked at
    /// again since it ended.
    elsewhere: Option<Vec<Elsewhere>>,
}

impl Done {
    /// How it compares with other environments, in short.
    fn fits(&self) -> Vec<Fit> {
        match &self.elsewhere {
            Some(elsewhere) => elsewhere.iter().map(Elsewhere::in_short).collect(),
            None => self.result.elsewhere.clone(),
        }
    }
}

/// A request a run will send, shown before it starts.
struct Planned {
    path: PathBuf,
    name: String,
    method: String,
    folders: String,
}

/// One line of the list.
enum Line {
    /// The start of a round, with its data row.
    Round(usize),
    Done(usize),
    Planned(usize),
    /// On its way: the request at this round and place.
    Sending(usize, usize),
    NotRun(usize),
}

/// A data file chosen for the run.
struct DataFile {
    name: String,
    rows: Vec<Row>,
}

pub struct RunnerView {
    session: Entity<Session>,
    /// The folder run, relative to the collection; empty for all of it.
    start: PathBuf,
    name: String,
    /// The id of a run kept in the history, when this shows one.
    past: Option<String>,
    store: Option<Store>,
    iterations: Entity<InputState>,
    delay: Entity<InputState>,
    at_once: Entity<InputState>,
    bail: bool,
    data: Option<DataFile>,
    /// A data file kept with a past run: only its name is known.
    past_data: Option<String>,
    /// Why the run can't start, or the data file can't be used.
    problem: Option<String>,
    /// Things about the run as a whole.
    warnings: Vec<String>,
    planned: Vec<Planned>,
    /// The requests of the run under way, in order: all of them, or the
    /// failed ones run again.
    run_items: Vec<Planned>,
    done: Vec<Done>,
    lines: Vec<Line>,
    /// The requests on their way, by round and place, and when each started.
    sending: BTreeMap<(usize, usize), Instant>,
    /// Whether the run under way, or last run, sends several at once: they
    /// finish in any order and are listed in the run's.
    several: bool,
    running: Option<RunHandle>,
    /// The environment the run under way was started with.
    environment: Option<String>,
    /// The collection as it was then.
    ran: Option<Arc<Collection>>,
    /// The environments the results can be compared with too.
    also: AlsoCheck,
    /// Those any result was compared with.
    compared: Vec<String>,
    started: Option<Instant>,
    /// How many rounds the run has, and requests a round.
    rounds: usize,
    per_round: usize,
    /// The data rows of the run under way or last run.
    rows: Vec<Row>,
    totals: Option<Totals>,
    /// For a kept run: what it was.
    kept: Option<RunSummary>,
    selected: Option<usize>,
    response: Entity<ResponsePanel>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    work: Task<()>,
    tick: Task<()>,
    load: Task<()>,
    _subscriptions: Vec<gpui::Subscription>,
}

impl EventEmitter<RunnerEvent> for RunnerView {}

impl RunnerView {
    /// The runner of the folder at `start` (empty for the collection),
    /// ready to start.
    pub fn new(
        session: Entity<Session>,
        start: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(session, start, window, cx);
        this.plan(cx);
        this.look_elsewhere(cx);
        this
    }

    /// A run kept in the history, read off the UI thread.
    pub fn past(
        session: Entity<Session>,
        summary: &RunSummary,
        store: Store,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(session, PathBuf::from(&summary.path), window, cx);
        this.name.clone_from(&summary.name);
        this.past = Some(summary.id.clone());
        this.rounds = summary.rounds;
        this.kept = Some(summary.clone());
        let id = summary.id.clone();
        let reader = store.clone();
        this.store = Some(store);
        this.load = cx.spawn_in(window, async move |this, cx| {
            let record = cx
                .background_spawn(async move { reader.load_run(&id) })
                .await;
            this.update_in(cx, |this, window, cx| match record {
                Ok(record) => this.show_record(record, window, cx),
                Err(err) => {
                    this.problem = Some(format!("This run can't be read from the history: {err}"));
                    cx.notify();
                }
            })
            .ok();
        });
        this
    }

    fn empty(
        session: Entity<Session>,
        start: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let iterations = cx.new(|cx| InputState::new(window, cx).default_value("1"));
        let delay = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        let at_once = cx.new(|cx| InputState::new(window, cx).default_value("1"));
        let response = cx.new(|_| ResponsePanel::new().read_only().leading_to_spec());
        let subscriptions = vec![
            cx.subscribe_in(&response, window, Self::on_response_event),
            // A new environment or collection: the plan may change.
            cx.observe(&session, |this, _, cx| {
                if this.past.is_none() && this.running.is_none() && this.done.is_empty() {
                    this.plan(cx);
                }
                this.look_elsewhere(cx);
            }),
            cx.subscribe(&session, |this, _, event, cx| {
                if matches!(event, SessionEvent::SpecsRead) {
                    this.also.forget();
                    this.look_elsewhere(cx);
                }
            }),
        ];
        let name = folder_name(session.read(cx).collection(), &start);
        Self {
            session,
            start,
            name,
            past: None,
            store: None,
            iterations,
            delay,
            at_once,
            bail: false,
            data: None,
            past_data: None,
            problem: None,
            warnings: Vec::new(),
            planned: Vec::new(),
            run_items: Vec::new(),
            done: Vec::new(),
            lines: Vec::new(),
            sending: BTreeMap::new(),
            several: false,
            running: None,
            environment: None,
            ran: None,
            also: AlsoCheck::new(),
            compared: Vec::new(),
            started: None,
            rounds: 1,
            per_round: 0,
            rows: Vec::new(),
            totals: None,
            kept: None,
            selected: None,
            response,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(true),
            work: Task::ready(()),
            tick: Task::ready(()),
            load: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    /// The requests the run will send, from the collection as it is now.
    fn plan(&mut self, cx: &mut Context<Self>) {
        let collection = Arc::clone(self.session.read(cx).collection());
        self.name = folder_name(&collection, &self.start);
        self.planned = runner::requests(&collection, &self.start, None)
            .into_iter()
            .map(|(folders, entry)| Planned {
                path: entry.path.clone(),
                name: entry.request.name.clone(),
                method: entry
                    .request
                    .method
                    .map_or("GET", Method::as_str)
                    .to_owned(),
                folders: below(&folders, &self.start),
            })
            .collect();
        self.per_round = self.planned.len();
        self.rebuild(cx);
    }

    pub fn start_path(&self) -> &Path {
        &self.start
    }

    pub fn past_id(&self) -> Option<&str> {
        self.past.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// The tab's path.
    pub fn path(&self) -> PathBuf {
        match &self.past {
            Some(id) => past_tab_path(id),
            None => tab_path(&self.start),
        }
    }

    /// The folder was renamed or moved.
    pub fn set_start(&mut self, start: PathBuf, cx: &mut Context<Self>) {
        self.start = start;
        self.plan(cx);
        self.also.forget();
        self.look_elsewhere(cx);
    }

    /// The collection was read again.
    pub fn collection_changed(&mut self, cx: &mut Context<Self>) {
        if self.past.is_none() && self.running.is_none() {
            let collection = Arc::clone(self.session.read(cx).collection());
            self.name = folder_name(&collection, &self.start);
            if self.done.is_empty() {
                self.plan(cx);
            }
        }
    }

    /// Takes the setup of another run: rounds, delay and stopping.
    pub fn use_settings(
        &mut self,
        settings: &Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.iterations.update(cx, |input, cx| {
            input.set_value(settings.iterations.to_string(), window, cx);
        });
        self.delay.update(cx, |input, cx| {
            input.set_value(settings.delay.as_millis().to_string(), window, cx);
        });
        self.at_once.update(cx, |input, cx| {
            input.set_value(settings.at_once.to_string(), window, cx);
        });
        self.bail = settings.bail;
        cx.notify();
    }

    fn show_record(&mut self, record: RunRecord, window: &mut Window, cx: &mut Context<Self>) {
        self.use_settings(
            &Settings {
                iterations: record.iterations,
                delay: Duration::from_millis(record.delay_ms),
                at_once: record.at_once,
                bail: record.bail,
                ..Settings::default()
            },
            window,
            cx,
        );
        self.past_data = record.data_file;
        let collection = Arc::clone(self.session.read(cx).collection());
        self.done = record
            .results
            .into_iter()
            .enumerate()
            .map(|(index, result)| {
                let folders = below(&collection.folders_of(Path::new(&result.path)), &self.start);
                Done {
                    index,
                    result,
                    sent: None,
                    folders,
                    elsewhere: None,
                }
            })
            .collect();
        self.rebuild(cx);
    }

    // ----- Running -----

    /// Starts the run, first asking when the chosen environment wants that.
    pub fn request_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_run(None, window, cx);
    }

    /// Runs again only the requests that didn't pass.
    pub fn request_run_failed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failed = self.failed_paths();
        if !failed.is_empty() {
            self.request_run(Some(failed), window, cx);
        }
    }

    fn request_run(
        &mut self,
        only: Option<Vec<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.running.is_some() {
            return;
        }
        let settings = match self.settings(only.clone(), cx) {
            Ok(settings) => settings,
            Err(problem) => {
                self.problem = Some(problem);
                cx.notify();
                return;
            }
        };
        if self.past.is_some() {
            cx.emit(RunnerEvent::RunAgain {
                start: self.start.clone(),
                settings,
            });
            return;
        }
        if self.session.read(cx).run_asks_about_python(&self.start) {
            let this = cx.entity().downgrade();
            crate::python_prompt::ask(&self.session, window, cx, move |window, cx| {
                this.update(cx, |this, cx| this.request_run(only.clone(), window, cx))
                    .ok();
            });
            return;
        }
        let session = self.session.read(cx);
        if let Some(environment) = session.environment().filter(|e| session.is_locked(e)) {
            let environment = environment.to_owned();
            let this = cx.entity().downgrade();
            crate::protect_dialog::unlock(&self.session, environment, window, cx, {
                move |window, cx| {
                    this.update(cx, |this, cx| this.request_run(only.clone(), window, cx))
                        .ok();
                }
            });
            return;
        }
        let sent = runner::requests(session.collection(), &self.start, settings.only.as_deref());
        let Some(environment) = session
            .environment()
            .filter(|e| session.asks_to_send(e, sent.iter().map(|(_, entry)| entry.request.method)))
            .map(str::to_owned)
        else {
            self.start_run(settings, cx);
            return;
        };
        let count = sent.len() * settings.rounds();
        let what = if count == 1 {
            "1 request".to_owned()
        } else {
            format!("{count} requests")
        };
        let name = self.name.clone();
        let this = cx.entity().downgrade();
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let this = this.clone();
            let settings = settings.clone();
            alert
                .title(format!("Run “{name}” with {environment}?"))
                .description(format!("This sends {what}."))
                .footer(ui::dialog::buttons(ui::dialog::ok("Run", focus), cx))
                .on_ok(move |_, _, cx| {
                    let settings = settings.clone();
                    this.update(cx, |this, cx| this.start_run(settings, cx))
                        .ok();
                    true
                })
        });
    }

    /// The run as set up in the bar, sending only `only` when given.
    fn settings(&self, only: Option<Vec<PathBuf>>, cx: &App) -> Result<Settings, String> {
        let iterations = parse_iterations(&self.iterations.read(cx).value())?;
        let delay = parse_delay(&self.delay.read(cx).value())?;
        let at_once = parse_at_once(&self.at_once.read(cx).value())?;
        Ok(Settings {
            iterations,
            delay,
            at_once,
            bail: self.bail,
            data: self.data.as_ref().map_or_default(|d| d.rows.clone()),
            only,
        })
    }

    /// Starts the run without asking.
    pub fn start_run(&mut self, settings: Settings, cx: &mut Context<Self>) {
        if self.running.is_some() || self.past.is_some() {
            return;
        }
        let session = self.session.read(cx);
        let collection = Arc::clone(session.collection());
        let run_items: Vec<Planned> =
            runner::requests(&collection, &self.start, settings.only.as_deref())
                .into_iter()
                .map(|(folders, entry)| Planned {
                    path: entry.path.clone(),
                    name: entry.request.name.clone(),
                    method: entry
                        .request
                        .method
                        .map_or("GET", Method::as_str)
                        .to_owned(),
                    folders: below(&folders, &self.start),
                })
                .collect();
        let per_round = run_items.len();
        if per_round == 0 {
            self.problem = Some(if self.start.as_os_str().is_empty() {
                "The collection holds no requests.".to_owned()
            } else {
                format!("“{}” holds no requests.", self.name)
            });
            cx.notify();
            return;
        }
        let data_file = self.data.as_ref().map(|d| d.name.clone());
        let job = session.run_job(&self.start, &self.name, settings.clone(), data_file);
        self.environment.clone_from(&job.environment);
        self.ran = Some(Arc::clone(&collection));
        self.also.forget();
        let (handle, updates) = engine::run(job);
        self.problem = None;
        self.warnings.clear();
        self.done.clear();
        self.selected = None;
        self.totals = None;
        self.sending.clear();
        self.several = settings.at_once > 1;
        self.rounds = settings.rounds();
        self.rows = settings.data;
        self.per_round = per_round;
        self.run_items = run_items;
        self.started = Some(Instant::now());
        self.running = Some(handle);
        self.response.update(cx, ResponsePanel::clear);
        self.rebuild(cx);
        // The elapsed time counts up while the run goes.
        self.tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let going = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.running.is_some()
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        });
        self.work = cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let finished = matches!(update, RunUpdate::Finished(_));
                if this.update(cx, |this, cx| this.apply(update, cx)).is_err() || finished {
                    break;
                }
            }
        });
    }

    /// Stops the run under way.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = &self.running {
            handle.stop();
            cx.notify();
        }
    }

    fn apply(&mut self, update: RunUpdate, cx: &mut Context<Self>) {
        match update {
            RunUpdate::Sending { iteration, index } => {
                self.sending.insert((iteration, index), Instant::now());
            }
            RunUpdate::Done {
                index,
                sent,
                result,
            } => {
                self.sending.remove(&(result.iteration, index));
                self.session.update(cx, |s, cx| {
                    s.remember(&sent.report, self.environment.as_deref(), cx);
                });
                let collection = Arc::clone(self.session.read(cx).collection());
                let folders = below(&collection.folders_of(Path::new(&result.path)), &self.start);
                let at = if self.several {
                    let place = (result.iteration, index);
                    self.done
                        .partition_point(|d| (d.result.iteration, d.index) < place)
                } else {
                    self.done.len()
                };
                self.done.insert(
                    at,
                    Done {
                        index,
                        result: *result,
                        sent: Some(sent),
                        folders,
                        elsewhere: None,
                    },
                );
                // The one selected stays selected.
                if let Some(selected) = &mut self.selected
                    && *selected >= at
                {
                    *selected += 1;
                }
            }
            RunUpdate::Warning(message) => self.warnings.push(message),
            RunUpdate::Finished(totals) => {
                self.sending.clear();
                self.running = None;
                self.totals = Some(totals);
                self.session.update(cx, Session::refresh_history);
                self.look_elsewhere(cx);
            }
        }
        let follow = self.selected.is_none();
        self.rebuild(cx);
        if follow && !self.lines.is_empty() {
            self.scroll
                .scroll_to_item(self.lines.len() - 1, ScrollStrategy::Nearest);
        }
    }

    /// The request files that didn't pass in the last run, in the order
    /// they ran.
    fn failed_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = Vec::new();
        for done in &self.done {
            let path = PathBuf::from(&done.result.path);
            if matches!(done.result.verdict, Verdict::Failed | Verdict::Unreachable)
                && !paths.contains(&path)
            {
                paths.push(path);
            }
        }
        paths
    }

    // ----- Other environments -----

    /// Finds out which other environments the requests can be compared
    /// with, and how those that ran compare with the ones chosen now. Not
    /// while they run, nor for a kept run. Nothing is sent.
    fn look_elsewhere(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if self.past.is_some() || self.running.is_some() || !self.also.is_due(session) {
            return;
        }
        let next = session.environment().map(str::to_owned);
        let done = self.done.iter().map(|done| {
            let path = PathBuf::from(&done.result.path);
            let entry = self.ran.as_ref().and_then(|ran| ran.find(&path));
            let request = match entry {
                Some(Node::Request(entry)) => Some(Arc::new(entry.request.clone())),
                _ => None,
            };
            Item {
                answered: request.zip(done.sent.clone()),
                environment: self.environment.clone(),
                path,
            }
        });
        // What can be chosen is also for the next run.
        let planned = self.planned.iter().map(|planned| Item {
            path: planned.path.clone(),
            environment: next.clone(),
            answered: None,
        });
        let items: Vec<Item> = done.chain(planned).collect();
        let (collection, local) = (Arc::clone(session.collection()), session.local().clone());
        self.also.work = cx.spawn(async move |this, cx| {
            let work = async move { also_check::look(&collection, &local, true, &items) };
            let found = cx.background_spawn(work).await;
            this.update(cx, |this, cx| {
                this.also.offered = found.offered;
                for (done, compared) in this.done.iter_mut().zip(found.compared) {
                    if compared.is_some() {
                        done.elsewhere = compared;
                    }
                }
                this.show_elsewhere(cx);
                this.rebuild(cx);
            })
            .ok();
        });
    }

    /// Has the response shown say how it compares now.
    fn show_elsewhere(&mut self, cx: &mut Context<Self>) {
        let done = self.selected.and_then(|ix| self.done.get(ix));
        let elsewhere = done.and_then(|done| done.elsewhere.clone());
        let colors = also_check::colors(self.session.read(cx).collection());
        self.response.update(cx, |response, cx| {
            response.set_environment_colors(colors);
            if let Some(elsewhere) = elsewhere {
                response.set_elsewhere(elsewhere, cx);
            }
        });
    }

    /// Compares every request with this environment too, or no longer.
    pub fn also_check(&mut self, environment: &str, check: bool, cx: &mut Context<Self>) {
        // What is shown follows the session.
        let kept = self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_several_also_check(environment, check), cx)
        });
        if let Err(message) = kept {
            cx.emit(RunnerEvent::Notice(message));
        }
    }

    /// The menu that chooses the environments; for a kept run, those it was
    /// compared with.
    fn render_also_check(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.past.is_some() {
            let names = &self.compared;
            return (!names.is_empty()).then(|| {
                div()
                    .text_size(px(12.5))
                    .child(names.join(", "))
                    .into_any_element()
            });
        }
        if self.also.offered.is_empty() {
            return None;
        }
        let this = cx.entity().downgrade();
        let choose = move |environment: &str, check: bool, cx: &mut App| {
            this.update(cx, |this, cx| this.also_check(environment, check, cx))
                .ok();
        };
        let (offered, going) = (&self.also.offered, self.running.is_some());
        let menu = environments_menu("Also check with", offered, going, choose, cx);
        Some(menu)
    }

    /// How request `ix` compares with other environments, when any does.
    fn render_fits(&self, ix: usize, cx: &Context<Self>) -> Option<AnyElement> {
        if self.compared.is_empty() {
            return None;
        }
        let fits = self.done[ix].fits();
        let differs = fits.iter().any(|fit| fit.differences > 0);
        let mark = also_check::mark(&fits, cx).id(("elsewhere", ix));
        let mark = mark.when(differs, |d| {
            d.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                window.focus(&this.focus, cx);
                this.select(ix, cx);
                this.response.update(cx, |r, cx| r.show(View::Tests, cx));
            }))
        });
        Some(mark.into_any_element())
    }

    // ----- Data file -----

    fn choose_data_file(window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| this.load_data_file(path, cx))
                .ok();
        })
        .detach();
    }

    /// Reads a data file off the UI thread and uses it.
    pub fn load_data_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        self.load = cx.spawn(async move |this, cx| {
            let rows = cx
                .background_spawn(async move { runner::read_data(&path) })
                .await;
            this.update(cx, |this, cx| {
                match rows {
                    Ok(rows) if rows.is_empty() => {
                        this.problem = Some(format!("{name} has no rows."));
                    }
                    Ok(rows) => {
                        this.problem = None;
                        this.data = Some(DataFile { name, rows });
                    }
                    Err(why) => this.problem = Some(format!("{name} {why}.")),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn clear_data_file(&mut self, cx: &mut Context<Self>) {
        self.data = None;
        cx.notify();
    }

    // ----- Selection -----

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(done) = self.done.get(ix) else {
            return;
        };
        self.selected = Some(ix);
        if let Some(sent) = &done.sent {
            let sent = Arc::clone(sent);
            self.response.update(cx, |r, cx| r.set_shared(sent, cx));
        } else if let (Some(id), Some(store)) = (done.result.entry.clone(), self.store.clone()) {
            self.load = cx.spawn(async move |this, cx| {
                let entry = cx.background_spawn(async move { store.load(&id) }).await;
                this.update(cx, |this, cx| this.entry_loaded(ix, entry, cx))
                    .ok();
            });
        } else {
            let message = match done.result.verdict {
                Verdict::Skipped => "A pre-request script skipped this request".to_owned(),
                _ => done
                    .result
                    .error
                    .clone()
                    .unwrap_or_else(|| "This request is no longer kept".to_owned()),
            };
            let sent = Arc::new(Sent::not_prepared(message));
            self.response.update(cx, |r, cx| r.set_shared(sent, cx));
        }
        self.show_elsewhere(cx);
        cx.notify();
    }

    fn entry_loaded(&mut self, ix: usize, entry: std::io::Result<Entry>, cx: &mut Context<Self>) {
        let sent = match entry {
            Ok(entry) => Sent {
                outcome: match entry.outcome {
                    Kept::Response(exchange) => Outcome::Response(exchange),
                    Kept::NotSent(err) => Outcome::NotSent(err),
                },
                // Masked when kept: nothing is left to hide.
                secrets: Vec::new(),
                warnings: entry.warnings,
                needs_environment: false,
                report: entry.scripts.unwrap_or_default(),
            },
            Err(_) => {
                Sent::not_prepared("This request is no longer kept in the history".to_owned())
            }
        };
        let sent = Arc::new(sent);
        if let Some(done) = self.done.get_mut(ix) {
            done.sent = Some(Arc::clone(&sent));
        }
        if self.selected == Some(ix) {
            self.response.update(cx, |r, cx| r.set_shared(sent, cx));
        }
        cx.notify();
    }

    fn on_response_event(
        &mut self,
        _: &Entity<ResponsePanel>,
        event: &ResponsePanelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let ResponsePanelEvent::ShowOperation(sent) = event {
            let selected = self.selected.and_then(|ix| self.done.get(ix));
            if let Some(done) = selected {
                let path = PathBuf::from(&done.result.path);
                cx.emit(RunnerEvent::ShowOperation(path, sent.clone()));
            }
        }
        if let ResponsePanelEvent::GoTo(location) = event {
            let root = self.session.read(cx).collection().root.clone();
            match butter_core::sending::locate(&root, location) {
                Some(spot) => cx.emit(RunnerEvent::GoTo(spot)),
                None => cx.emit(RunnerEvent::Notice(format!(
                    "{location} is no longer in a script"
                ))),
            }
        }
    }

    // ----- The list -----

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut lines = Vec::new();
        if self.done.is_empty() && self.running.is_none() && self.past.is_none() {
            lines.extend((0..self.planned.len()).map(Line::Planned));
        } else {
            let many = self.rounds > 1;
            let mut round = None;
            let mut placed: Vec<((usize, usize), Line)> = self
                .done
                .iter()
                .enumerate()
                .map(|(ix, done)| ((done.result.iteration, done.index), Line::Done(ix)))
                .collect();
            placed.extend(
                self.sending
                    .keys()
                    .map(|place| (*place, Line::Sending(place.0, place.1))),
            );
            if self.several {
                placed.sort_by_key(|(place, _)| *place);
            }
            for ((iteration, _), line) in placed {
                if many && round != Some(iteration) {
                    round = Some(iteration);
                    lines.push(Line::Round(iteration));
                }
                lines.push(line);
            }
            let not_run = self
                .totals
                .as_ref()
                .map(|t| t.not_run)
                .or_else(|| self.kept.as_ref().map(|k| k.not_run))
                .unwrap_or(0);
            if not_run > 0 && self.running.is_none() {
                lines.push(Line::NotRun(not_run));
            }
        }
        self.lines = lines;
        self.compared.clear();
        for fit in self.done.iter().flat_map(Done::fits) {
            if !self.compared.contains(&fit.environment) {
                self.compared.push(fit.environment);
            }
        }
        cx.notify();
    }

    fn render_lines(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let keyboard = theme::in_use(&self.focus, window);
        range.map(|ix| self.render_line(ix, keyboard, cx)).collect()
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each kind of line")]
    fn render_line(&self, ix: usize, keyboard: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        match &self.lines[ix] {
            Line::Round(round) => {
                let mut label = format!("Round {} of {}", round + 1, self.rounds);
                if let Some(row) = self.rows.get(*round) {
                    let values: Vec<String> =
                        row.iter().map(|(n, v)| format!("{n} = {v}")).collect();
                    if !values.is_empty() {
                        label.push_str(" · ");
                        label.push_str(&values.join(", "));
                    }
                }
                div()
                    .id(("round", ix))
                    .role(gpui::Role::Heading)
                    .h(px(ROW_HEIGHT))
                    .px(px(8.0))
                    .flex()
                    .items_end()
                    .pb_1()
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colors.text_secondary)
                    .child(div().truncate().child(label))
                    .into_any_element()
            }
            Line::Planned(i) => {
                let planned = &self.planned[*i];
                row_frame(("planned", ix), false, false, cx)
                    .text_color(colors.text_secondary)
                    .child(mark("icons/circle-dashed.svg", colors.text_secondary))
                    .child(method_cell(&planned.method, cx))
                    .child(name_cell(&planned.name, &planned.folders, cx))
                    .into_any_element()
            }
            Line::Sending(round, index) => {
                let started = self.sending.get(&(*round, *index));
                let time = started.map_or_default(|s| format_duration(s.elapsed()));
                let (name, method, folders) = self.run_items.get(*index).map_or_else(
                    || (String::new(), "GET".to_owned(), String::new()),
                    |p| (p.name.clone(), p.method.clone(), p.folders.clone()),
                );
                row_frame(("sending", ix), false, false, cx)
                    .aria_label(format!("{method} {name}"))
                    .aria_description("Sending")
                    .child(mark("icons/loader-circle.svg", colors.accent_text))
                    .child(method_cell(&method, cx))
                    .child(name_cell(&name, &folders, cx))
                    .child(mono(11.0, colors.text_secondary).child(time))
                    .into_any_element()
            }
            Line::NotRun(count) => {
                let text = if *count == 1 {
                    "1 request not run".to_owned()
                } else {
                    format!("{count} requests not run")
                };
                h_flex()
                    .id(("not-run", ix))
                    .h(px(ROW_HEIGHT))
                    .px(px(8.0))
                    .gap(px(8.0))
                    .text_color(colors.text_secondary)
                    .child(mark("icons/circle-minus.svg", colors.text_secondary))
                    .child(text)
                    .into_any_element()
            }
            Line::Done(i) => {
                let done = &self.done[*i];
                let result = &done.result;
                let selected = self.selected == Some(*i);
                let (icon, icon_color, word) = verdict_mark(result.verdict, cx);
                let status = match result.status {
                    Some(status) => (status.to_string(), status_color(status, cx)),
                    None if result.verdict == Verdict::Skipped => {
                        ("—".to_owned(), colors.text_secondary)
                    }
                    None => (String::new(), theme.danger),
                };
                let unanswered = result.status.is_none() && result.verdict != Verdict::Skipped;
                let checks = checks_text(result);
                let checks_color = if result.tests_failed + result.assertions_failed > 0 {
                    colors.status_server_error
                } else {
                    colors.status_success
                };
                let time = row_time(done);
                let mut description = vec![word.to_owned()];
                if result.status.is_some() {
                    description.push(status.0.clone());
                }
                if let Some(checks) = &checks {
                    description.push(format!("{checks} checks passed"));
                }
                let skipped = skipped_text(result.tests_skipped);
                description.extend(skipped.clone());
                let about = result.error.clone();
                let mut tooltip = vec![about.unwrap_or_else(|| result.path.clone())];
                let fits = also_check::in_words(&done.fits());
                description.extend(fits.iter().cloned());
                tooltip.extend(skipped);
                tooltip.extend(fits);
                let tooltip: SharedString = tooltip.join("\n").into();
                let item = *i;
                row_frame(("done", ix), selected, keyboard, cx)
                    .cursor_pointer()
                    .aria_label(format!("{} {}", result.method, result.name))
                    .aria_description(description.join(", "))
                    .aria_selected(selected)
                    .child(mark(icon, icon_color))
                    .child(method_cell(&result.method, cx))
                    .child(name_cell(&result.name, &done.folders, cx))
                    .children(self.render_fits(*i, cx))
                    .when_some(checks, |d, checks| {
                        d.child(mono(11.0, checks_color).child(checks))
                    })
                    .when(unanswered, |d| {
                        d.child(
                            div()
                                .w(px(88.0))
                                .flex()
                                .justify_end()
                                .text_size(px(12.0))
                                .text_color(status.1)
                                .child("No response"),
                        )
                    })
                    .when(!unanswered, |d| {
                        d.child(mono(11.0, status.1).w(px(30.0)).child(status.0))
                            .child(
                                mono(11.0, colors.text_secondary)
                                    .w(px(58.0))
                                    .flex()
                                    .justify_end()
                                    .child(time),
                            )
                    })
                    .tooltip(move |window, cx| ui::tooltip(tooltip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select(item, cx);
                    }))
                    .into_any_element()
            }
        }
    }

    // ----- For tests -----

    /// What each result says of other environments.
    #[cfg(test)]
    pub fn fits(&self) -> Vec<String> {
        let done = self.done.iter();
        done.map(|done| also_check::in_words(&done.fits()).join(", "))
            .collect()
    }

    /// The same as each was sent, which is what the history has.
    #[cfg(test)]
    pub fn fits_when_sent(&self) -> Vec<String> {
        let done = self.done.iter();
        done.map(|done| also_check::in_words(&done.result.elsewhere).join(", "))
            .collect()
    }

    /// What the menu of other environments offers.
    #[cfg(test)]
    pub fn offered(&self) -> Vec<String> {
        let offered = self.also.offered.iter();
        offered
            .map(crate::response_panel::OtherEnvironment::line)
            .collect()
    }

    #[cfg(test)]
    pub fn verdicts(&self) -> Vec<Verdict> {
        self.done.iter().map(|done| done.result.verdict).collect()
    }

    #[cfg(test)]
    pub fn response(&self) -> Entity<ResponsePanel> {
        self.response.clone()
    }

    #[cfg(test)]
    pub fn choose(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.select(ix, cx);
    }

    fn elapsed_text(&self) -> String {
        self.started
            .map_or_default(|s| format_duration(s.elapsed()))
    }

    // ----- Keyboard -----

    fn on_select_previous(
        &mut self,
        _: &actions::SelectPrevious,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ix = match self.selected {
            Some(ix) if ix > 0 => ix - 1,
            Some(ix) => ix,
            None => self.done.len().saturating_sub(1),
        };
        self.select_and_reveal(ix, cx);
    }

    fn on_select_next(&mut self, _: &actions::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        let ix = self
            .selected
            .map_or(0, |ix| (ix + 1).min(self.done.len().saturating_sub(1)));
        self.select_and_reveal(ix, cx);
    }

    fn on_select_first(
        &mut self,
        _: &actions::SelectFirst,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_and_reveal(0, cx);
    }

    fn on_select_last(&mut self, _: &actions::SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        self.select_and_reveal(self.done.len().saturating_sub(1), cx);
    }

    fn select_and_reveal(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.done.len() {
            return;
        }
        self.select(ix, cx);
        if let Some(line) = self
            .lines
            .iter()
            .position(|l| matches!(l, Line::Done(i) if *i == ix))
        {
            self.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
        }
    }

    // ----- Parts -----

    #[allow(clippy::too_many_lines, reason = "a builder chain")]
    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let running = self.running.is_some();
        let has_failed = !running
            && self
                .done
                .iter()
                .any(|d| matches!(d.result.verdict, Verdict::Failed | Verdict::Unreachable));
        let path = if self.start.as_os_str().is_empty() {
            "Collection".to_owned()
        } else {
            self.start.display().to_string()
        };
        let past = self.past.is_some();
        h_flex()
            .h(px(48.0))
            .flex_none()
            .px_3()
            .gap_2()
            .child(
                Icon::empty()
                    .path("icons/play.svg")
                    .small()
                    .text_color(colors.accent_text),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(path),
            )
            .when_some(self.kept.as_ref(), |d, kept| {
                let when = crate::history_list::local_millis(kept.time);
                let mut text = format!(
                    "{} {}",
                    crate::history_list::day_label(&when, &jiff::Zoned::now()),
                    when.strftime("%H:%M")
                );
                if let Some(env) = &kept.environment {
                    text.push_str(" · ");
                    text.push_str(env);
                }
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.5))
                        .text_color(colors.text_secondary)
                        .child(text),
                )
            })
            .child(div().flex_1())
            .when(has_failed && !past, |d| {
                d.child(
                    ui::button("run-failed")
                        .outline()
                        .icon(Icon::empty().path("icons/list-restart.svg"))
                        .label("Run failed")
                        .tooltip("Run only the requests that didn't pass")
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.request_run_failed(window, cx);
                        })),
                )
            })
            .map(|d| {
                if running {
                    d.child(
                        ui::button("stop-run")
                            .outline()
                            .w(px(96.0))
                            .icon(Icon::empty().path("icons/square.svg"))
                            .label("Stop")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx))),
                    )
                } else {
                    let label = if past || !self.done.is_empty() {
                        "Run again"
                    } else {
                        "Run"
                    };
                    d.child(
                        ui::button("start-run")
                            .primary()
                            .min_w(px(96.0))
                            .icon(Icon::empty().path("icons/play.svg"))
                            .label(label)
                            .tooltip_with_action(label, &RunCollection, Some(actions::WORKSPACE))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.request_start(window, cx);
                            })),
                    )
                }
            })
            .text_color(theme.foreground)
    }

    #[allow(clippy::too_many_lines, reason = "a builder chain")]
    fn render_options(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let locked = self.running.is_some() || self.past.is_some();
        let has_data = self.data.is_some() || self.past_data.is_some();
        let environment = self.kept.as_ref().map_or_else(
            || self.session.read(cx).environment().map(str::to_owned),
            |k| k.environment.clone(),
        );
        let label = |text: &'static str| {
            div()
                .flex_none()
                .text_size(px(12.5))
                .text_color(colors.text_secondary)
                .child(text)
        };
        let data_name = self
            .data
            .as_ref()
            .map(|d| {
                let rows = if d.rows.len() == 1 {
                    "1 row".to_owned()
                } else {
                    format!("{} rows", d.rows.len())
                };
                (d.name.clone(), Some(rows))
            })
            .or_else(|| self.past_data.clone().map(|n| (n, None)));
        h_flex()
            .flex_none()
            .flex_wrap()
            .px_3()
            .pb_2()
            .gap_x_4()
            .gap_y_2()
            .child(
                h_flex().gap_2().child(label("Iterations")).child(
                    div().w(px(72.0)).child(
                        ui::input(&self.iterations)
                            .small()
                            .number(1..=MAX_ITERATIONS as u64)
                            .error(parse_iterations(&self.iterations.read(cx).value()).is_err())
                            .inactive(locked || has_data),
                    ),
                ),
            )
            .child(
                h_flex().gap_2().child(label("Delay")).child(
                    div().w(px(96.0)).child(
                        ui::input(&self.delay)
                            .small()
                            .number(0..=MAX_DELAY_MS)
                            .unit("ms")
                            .error(parse_delay(&self.delay.read(cx).value()).is_err())
                            .inactive(locked),
                    ),
                ),
            )
            .child(
                h_flex().gap_2().child(label("At once")).child(
                    div().w(px(72.0)).child(
                        ui::input(&self.at_once)
                            .small()
                            .number(1..=u64::MAX)
                            .error(parse_at_once(&self.at_once.read(cx).value()).is_err())
                            .inactive(locked),
                    ),
                ),
            )
            .child(
                ui::checkbox("stop-on-failure")
                    .label("Stop on first failure")
                    .checked(self.bail)
                    .inactive(locked)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.bail = *checked;
                        cx.notify();
                    })),
            )
            .child(h_flex().gap_2().child(label("Data")).map(|d| {
                match data_name {
                    Some((name, rows)) => d
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Icon::empty()
                                        .path("icons/file-spreadsheet.svg")
                                        .xsmall()
                                        .text_color(colors.text_secondary),
                                )
                                .child(div().text_size(px(12.5)).child(name))
                                .when_some(rows, |d, rows| {
                                    d.child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(colors.text_secondary)
                                            .child(rows),
                                    )
                                }),
                        )
                        .when(!locked, |d| {
                            d.child(
                                ui::button("clear-data")
                                    .ghost()
                                    .xsmall()
                                    .icon(gpui_component::IconName::Close)
                                    .tooltip("Don't use a data file")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.clear_data_file(cx);
                                    })),
                            )
                        }),
                    None => d.child(
                        ui::button("choose-data")
                            .ghost()
                            .small()
                            .label("Choose…")
                            .inactive(locked)
                            .tooltip("A CSV or JSON file, one round for each row")
                            .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                                Self::choose_data_file(window, cx);
                            })),
                    ),
                }
            }))
            .child(
                h_flex().gap_2().child(label("Environment")).child(
                    div()
                        .text_size(px(12.5))
                        .child(environment.unwrap_or_else(|| "None".to_owned())),
                ),
            )
            .children(
                self.render_also_check(cx)
                    .map(|menu| h_flex().gap_2().child(label("Also check with")).child(menu)),
            )
    }

    /// Passed, failed, skipped, not run, and time, with a bar while running.
    #[allow(clippy::too_many_lines, reason = "a builder chain")]
    fn render_summary(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.done.is_empty() && self.running.is_none() && self.kept.is_none() {
            return None;
        }
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let count = |verdicts: &[Verdict]| {
            self.done
                .iter()
                .filter(|d| verdicts.contains(&d.result.verdict))
                .count()
        };
        let passed = count(&[Verdict::Passed]);
        let failed = count(&[Verdict::Failed, Verdict::Unreachable]);
        let skipped = count(&[Verdict::Skipped]);
        let not_run = self
            .totals
            .as_ref()
            .map(|t| t.not_run)
            .or_else(|| self.kept.as_ref().map(|k| k.not_run))
            .unwrap_or(0);
        let stopped = self
            .totals
            .as_ref()
            .and_then(|t| t.stopped)
            .or_else(|| self.kept.as_ref().and_then(|k| k.stopped));
        let elapsed = match (&self.totals, &self.kept) {
            (Some(totals), _) => format_duration(totals.elapsed),
            (None, Some(kept)) if self.running.is_none() => {
                format_duration(Duration::from_millis(kept.duration_ms))
            }
            _ => self.elapsed_text(),
        };
        let mut parts: Vec<(String, Hsla)> =
            vec![(format!("{passed} passed"), colors.status_success)];
        if failed > 0 {
            parts.push((format!("{failed} failed"), colors.status_server_error));
        }
        if skipped > 0 {
            parts.push((format!("{skipped} skipped"), colors.text_secondary));
        }
        if not_run > 0 {
            parts.push((format!("{not_run} not run"), colors.text_secondary));
        }
        let (checks_passed, checks_failed) = self.done.iter().fold((0, 0), |(p, f), d| {
            (
                p + d.result.tests_passed + d.result.assertions_passed,
                f + d.result.tests_failed + d.result.assertions_failed,
            )
        });
        let tests_skipped = self.done.iter().map(|d| d.result.tests_skipped).sum();
        let checks = (checks_passed + checks_failed > 0).then(|| {
            (
                format!("{checks_passed}/{} checks", checks_passed + checks_failed),
                if checks_failed > 0 {
                    colors.status_server_error
                } else {
                    colors.status_success
                },
            )
        });
        let stopped_text = stopped.map(|s| match s {
            Stopped::Failure => "Stopped at the first failure",
            Stopped::Script => "Stopped by a script",
            Stopped::Cancelled => "Stopped",
            Stopped::TooManySends => "Stopped: scripts kept choosing the next request",
        });
        let total = (self.per_round * self.rounds).max(1);
        #[allow(clippy::cast_precision_loss)]
        let progress = (self.done.len() as f32 / total as f32).min(1.0);
        let running = self.running.is_some();
        let summary_text = parts
            .iter()
            .map(|(t, _)| t.clone())
            .collect::<Vec<_>>()
            .join(", ");
        Some(
            v_flex()
                .flex_none()
                .child(
                    h_flex()
                        .id("run-summary")
                        .role(gpui::Role::Status)
                        .aria_label(summary_text)
                        .h(px(30.0))
                        .px_3()
                        .gap_3()
                        .text_size(px(12.5))
                        .children(
                            parts
                                .into_iter()
                                .map(|(text, color)| div().text_color(color).child(text)),
                        )
                        .when_some(checks, |d, (text, color)| {
                            d.child(div().text_color(color).child(text))
                        })
                        .when_some(skipped_text(tests_skipped), |d, text| {
                            d.child(div().text_color(colors.text_secondary).child(text))
                        })
                        .when_some(stopped_text, |d, text| {
                            d.child(div().text_color(theme.warning).child(text))
                        })
                        .child(div().flex_1())
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(colors.text_secondary)
                                .child(elapsed),
                        ),
                )
                .child(div().h(px(2.0)).w_full().when(running, |d| {
                    d.child(
                        div()
                            .h_full()
                            .w(gpui::relative(progress))
                            .bg(colors.accent_text),
                    )
                }))
                .into_any_element(),
        )
    }

    fn render_notes(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let mut notes: Vec<(String, Hsla)> = Vec::new();
        if let Some(problem) = &self.problem {
            notes.push((problem.clone(), theme.danger));
        }
        for warning in &self.warnings {
            notes.push((warning.clone(), theme.warning));
        }
        if notes.is_empty() {
            return None;
        }
        let radius = theme.radius;
        Some(
            v_flex()
                .flex_none()
                .px_3()
                .pb_2()
                .gap_1()
                .children(notes.into_iter().map(|(text, color)| {
                    div()
                        .px_3()
                        .py_1p5()
                        .rounded(radius)
                        .bg(color.opacity(0.15))
                        .child(text)
                }))
                .into_any_element(),
        )
    }
}

impl Focusable for RunnerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RunnerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let list = div()
            .id("run-results")
            .role(gpui::Role::List)
            .aria_label("Run results")
            .size_full()
            .py_1()
            .px(px(6.0))
            .child(
                uniform_list(
                    "run-lines",
                    self.lines.len(),
                    cx.processor(Self::render_lines),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            );
        let run = v_flex()
            .size_full()
            .children(self.render_summary(cx))
            .child(div().flex_1().min_h_0().child(list));
        v_flex()
            .id("runner-view")
            .key_context(actions::RUNNER)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_select_previous))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_select_first))
            .on_action(cx.listener(Self::on_select_last))
            .size_full()
            .child(self.render_bar(cx))
            .child(self.render_options(cx))
            .children(self.render_notes(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .child(Split::new("run-and-response", run, self.response.clone())),
            )
    }
}

/// A row of the list, selected or not.
fn row_frame(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    keyboard: bool,
    cx: &App,
) -> gpui::Stateful<Div> {
    let theme = cx.theme();
    let colors = theme::colors(cx);
    h_flex()
        .id(id)
        .role(gpui::Role::ListItem)
        .w_full()
        .h(px(ROW_HEIGHT))
        .px(px(8.0))
        .gap(px(8.0))
        .rounded(theme.radius)
        .text_color(if selected {
            theme.foreground
        } else {
            colors.text_secondary
        })
        .when(selected, |d| d.bg(theme::selected_row(true, keyboard, cx)))
        .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
}

fn mark(path: &'static str, color: Hsla) -> impl IntoElement {
    Icon::empty().path(path).xsmall().text_color(color)
}

fn mono(size: f32, color: Hsla) -> Div {
    div()
        .flex_none()
        .font_family("JetBrains Mono")
        .text_size(px(size))
        .text_color(color)
}

fn method_cell(method: &str, cx: &App) -> Div {
    let parsed = method.parse::<Method>().ok();
    let text: SharedString =
        parsed.map_or_else(|| method.to_owned().into(), |m| method_label(m).into());
    ui::method_badge(parsed, text, cx).w(px(ui::BADGE_COLUMN_WIDTH))
}

fn name_cell(name: &str, folders: &str, cx: &App) -> Div {
    let colors = theme::colors(cx);
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(
            div()
                .flex_none()
                .max_w_full()
                .truncate()
                .child(name.to_owned()),
        )
        .when(!folders.is_empty(), |d| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .child(folders.to_owned()),
            )
        })
}

fn verdict_mark(verdict: Verdict, cx: &App) -> (&'static str, Hsla, &'static str) {
    let colors = theme::colors(cx);
    match verdict {
        Verdict::Passed => ("icons/circle-check.svg", colors.status_success, "Passed"),
        Verdict::Failed => ("icons/circle-x.svg", colors.status_server_error, "Failed"),
        Verdict::Unreachable => (
            "icons/circle-x.svg",
            colors.status_server_error,
            "No response",
        ),
        Verdict::Skipped => ("icons/circle-minus.svg", colors.text_secondary, "Skipped"),
    }
}

/// How long the request took: from the response when it is at hand,
/// otherwise from the milliseconds kept.
fn row_time(done: &Done) -> String {
    if let Some(sent) = &done.sent
        && let Outcome::Response(exchange) = &sent.outcome
    {
        return format_duration(exchange.total_time());
    }
    match (done.result.status, done.result.duration_ms) {
        (None, _) => String::new(),
        (Some(_), 0) => "< 1 ms".to_owned(),
        (Some(_), ms) => format_duration(Duration::from_millis(ms)),
    }
}

/// Checks passed out of all, such as `3/4`, when the request has any.
fn checks_text(result: &RunResult) -> Option<String> {
    let passed = result.tests_passed + result.assertions_passed;
    let total = passed + result.tests_failed + result.assertions_failed;
    (total > 0).then(|| format!("{passed}/{total}"))
}

/// How many tests were skipped, when any were.
fn skipped_text(tests: usize) -> Option<String> {
    match tests {
        0 => None,
        1 => Some("1 test skipped".to_owned()),
        n => Some(format!("{n} tests skipped")),
    }
}

/// The names of the folders below `start`, joined with `/`.
fn below(folders: &[&butter_core::collection::Folder], start: &Path) -> String {
    folders
        .iter()
        .filter(|f| !start.starts_with(&f.path))
        .map(|f| f.name.as_str())
        .collect::<Vec<_>>()
        .join(" / ")
}

/// The name of the folder at `start`, or the collection's.
fn folder_name(collection: &Collection, start: &Path) -> String {
    if start.as_os_str().is_empty() {
        return collection.name.clone();
    }
    match collection.find(start) {
        Some(butter_core::collection::Node::Folder(folder)) => folder.name.clone(),
        _ => start
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
    }
}

/// The rounds typed: a whole number from 1; blank is 1.
fn parse_iterations(text: &str) -> Result<usize, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(1);
    }
    match text.parse::<usize>() {
        Ok(n) if (1..=MAX_ITERATIONS).contains(&n) => Ok(n),
        _ => Err(format!(
            "Iterations must be a whole number from 1 to {}.",
            group_digits(MAX_ITERATIONS)
        )),
    }
}

/// How many requests at once was typed: from 1; blank is 1.
fn parse_at_once(text: &str) -> Result<usize, String> {
    match text.trim() {
        "" => Ok(1),
        text => text
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| "At once must be a whole number, 1 or more.".to_owned()),
    }
}

/// The delay typed, in milliseconds; blank is none.
fn parse_delay(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Duration::ZERO);
    }
    match text.parse::<u64>() {
        Ok(ms) if ms <= MAX_DELAY_MS => Ok(Duration::from_millis(ms)),
        _ => Err(format!(
            "The delay must be a whole number of milliseconds, up to {}.",
            group_digits(usize::try_from(MAX_DELAY_MS).unwrap_or(usize::MAX))
        )),
    }
}

fn group_digits(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_typed_are_checked() {
        assert_eq!(parse_iterations(""), Ok(1));
        assert_eq!(parse_iterations(" 12 "), Ok(12));
        assert!(parse_iterations("0").is_err());
        assert_eq!(
            parse_iterations("1.5").unwrap_err(),
            "Iterations must be a whole number from 1 to 100,000."
        );
        assert_eq!(parse_delay(""), Ok(Duration::ZERO));
        assert_eq!(parse_delay("250"), Ok(Duration::from_millis(250)));
        assert_eq!(
            parse_delay("-1").unwrap_err(),
            "The delay must be a whole number of milliseconds, up to 3,600,000."
        );
    }

    #[test]
    fn tab_paths_name_the_folder_or_the_run() {
        assert_eq!(tab_path(Path::new("")), Path::new(".butter/run"));
        assert_eq!(
            tab_path(Path::new("shop/cart")),
            Path::new(".butter/run/shop/cart")
        );
        assert_eq!(past_tab_path("0001-ab"), Path::new(".butter/runs/0001-ab"));
    }
}

#[cfg(test)]
mod ui_tests;
