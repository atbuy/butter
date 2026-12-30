//! `butter test`: a collection's tests, for CI. The same runner as the app,
//! with reports in several formats at once, filters, rounds and data files.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

use butter_core::runner::{self, Event, Filter, Row, Runner, Settings, Verdict};
use butter_core::script::Limits;
use butter_core::sending::{Memory, Report};
use butter_core::vars::mask_secrets;

use crate::confirm;
use crate::report::{self, Reporter};
use crate::run::{self, Plan, Ran, RanResult, Summary};
use crate::spec;
use crate::{Outcome, ReportFormat, ReporterArg, TestArgs};

/// What hidden secrets are shown as.
const MASK: &str = "••••••";
/// The most of a response body an HTML report keeps.
const MAX_BODY: usize = 64 * 1024;
/// The widest a data value is shown in a round's heading.
const MAX_LABEL_VALUE: usize = 40;

/// One request of the run, as the `JUnit` and HTML reports show it, with
/// secrets already hidden.
pub struct Case {
    /// The round, counted from 0.
    pub round: usize,
    pub name: String,
    /// The request file, relative to the collection, with `/` between parts.
    pub file: String,
    pub folders: Vec<String>,
    pub method: String,
    pub url: Option<String>,
    pub verdict: Verdict,
    /// The status code and reason of the last response.
    pub status: Option<(u16, String)>,
    pub duration: Duration,
    /// Why it couldn't be sent or prepared: a kind, such as `connect`, and
    /// the message.
    pub error: Option<(String, String)>,
    pub warnings: Vec<String>,
    pub report: Report,
    pub response: Option<Response>,
}

/// The response kept for the HTML report.
pub struct Response {
    pub headers: Vec<(String, String)>,
    /// The body as text, for requests that didn't pass; at most
    /// [`MAX_BODY`] of it.
    pub body: Option<String>,
    pub size: usize,
    pub truncated: bool,
}

impl Case {
    fn new(ran: &Ran, keep_body: bool) -> Self {
        let mask = |text: &str| mask_secrets(text, &ran.secrets, MASK);
        let verdict = ran.verdict();
        let (status, duration, response) = match &ran.result {
            RanResult::Response(exchange) => {
                let r = exchange.response();
                let headers = r
                    .headers
                    .iter()
                    .map(|(name, value)| (name.clone(), mask(value)))
                    .collect();
                let failed = matches!(verdict, Verdict::Failed | Verdict::Unreachable);
                let body = (keep_body && failed).then(|| {
                    let end = r.body.len().min(MAX_BODY);
                    mask(&String::from_utf8_lossy(&r.body[..end]))
                });
                (
                    Some((r.status, r.reason.clone())),
                    exchange.total_time(),
                    Some(Response {
                        headers,
                        body,
                        size: r.body.len(),
                        truncated: r.body.len() > MAX_BODY,
                    }),
                )
            }
            _ => (None, Duration::ZERO, None),
        };
        let error = match &ran.result {
            RanResult::NotPrepared(message) => Some(("prepare".to_owned(), mask(message))),
            RanResult::NotSent(err) => {
                Some((report::kind_name(err.kind).to_owned(), mask(&err.message)))
            }
            RanResult::Response(_) | RanResult::Skipped => None,
        };
        Self {
            round: ran.iteration,
            name: ran.name.clone(),
            file: slash_path(&ran.file),
            folders: ran.folders.clone(),
            method: ran.method.clone(),
            url: ran.request.as_ref().map(|r| mask(&r.url)),
            verdict,
            status,
            duration,
            error,
            warnings: ran.warnings.iter().map(|w| mask(w)).collect(),
            report: ran.report.masked(&ran.secrets, MASK),
            response,
        }
    }

    /// Folders and name, such as `Orders / Create order`.
    pub fn title(&self) -> String {
        let mut parts: Vec<&str> = self.folders.iter().map(String::as_str).collect();
        parts.push(&self.name);
        parts.join(" / ")
    }
}

/// What the reports say about the run as a whole.
pub struct RunInfo {
    pub collection: String,
    pub environment: Option<String>,
    /// When the run started.
    pub started: SystemTime,
    /// A label for each round when there is more than one, as the pretty
    /// report shows them.
    pub rounds: Vec<String>,
    /// Broken request files, which weren't run.
    pub broken: Vec<String>,
}

pub async fn test(args: TestArgs) -> Outcome {
    let started = Instant::now();
    let started_at = SystemTime::now();
    let reporters = match reporters(&args.reporters) {
        Ok(reporters) => reporters,
        Err(message) => return usage(&message),
    };
    let allowed = |plan| confirm::refuse_protected(&plan).map(|()| plan);
    let plan = match Plan::load(&args.path, &args.send).and_then(allowed) {
        Ok(plan) => plan,
        Err(message) => return usage(&message),
    };
    let settings = match settings(&args, &plan) {
        Ok(settings) => settings,
        Err(message) => return usage(&message),
    };
    let client = match run::configured_client(&args.send, &plan.collection.root) {
        Ok(client) => client,
        Err(message) => return usage(&message),
    };
    let items = runner::requests(&plan.collection, &plan.start, settings.only.as_deref());
    let confirmed = confirm::before_sending(&plan, &args.send, &items, settings.rounds());
    let (python, specifications) = match confirmed.and_then(|()| run::checks(&plan, &args.send)) {
        Ok(checks) => checks,
        Err(message) => return usage(&message),
    };

    let collection = &plan.collection;
    let names: Vec<&str> = items.iter().map(|(_, e)| e.request.name.as_str()).collect();
    let rounds = round_labels(&settings);
    let pretty = reporters.iter().any(|r| r.format == ReportFormat::Pretty);
    let wants = |format| reporters.iter().any(|r: &ReporterArg| r.format == format);
    let mut reporter = Reporter::for_test(pretty, args.quiet, wants(ReportFormat::Json));
    reporter.compared_with(spec::compared_with(&args.send, &plan));
    reporter.start(
        &collection.name,
        plan.environment().map(|e| e.name.as_str()),
        &names,
        rounds.clone(),
    );
    let mut outcome = Outcome::Passed;
    for problem in &plan.broken {
        reporter.broken(problem);
        outcome = outcome.max(Outcome::Usage);
    }

    let keep_cases = wants(ReportFormat::Junit) || wants(ReportFormat::Html);
    let keep_bodies = wants(ReportFormat::Html);
    let mut cases = Vec::new();
    let secrets = plan.secret_store();
    let runner = Runner {
        collection,
        start: &plan.start,
        environment: plan.environment(),
        secrets: secrets.as_ref(),
        overrides: Some(&plan.overrides),
        client: &client,
        options: &run::send_options(&args.send),
        limits: Limits::default(),
        settings: &settings,
        cancel: &Arc::new(AtomicBool::new(false)),
        python: python.access(),
        reach: butter_core::prepare::Reach::Everything,
        specifications: specifications.as_ref(),
        check_tests: args.check_tests,
        before_each: None,
    };
    let mut memory = Memory::new();
    let mut done = |ran: &Ran| {
        outcome = outcome.max(run::outcome(ran));
        reporter.request(ran);
        if keep_cases {
            cases.push(Case::new(ran, keep_bodies));
        }
    };
    let mut in_order = InOrder::new(items.len());
    let totals = runner
        .run(&mut memory, |event| match event {
            Event::Sending { .. } => {}
            Event::Done(ran) if settings.at_once > 1 => in_order.add(ran, &mut done),
            Event::Done(ran) => done(&ran),
            Event::Warning(message) => report::warning(&message),
        })
        .await;
    in_order.rest(&mut done);
    let summary = Summary::new(&totals, plan.broken.len(), started.elapsed());
    let document = reporter.finish(&summary);

    let info = RunInfo {
        collection: collection.name.clone(),
        environment: plan.environment().map(|e| e.name.clone()),
        started: started_at,
        rounds,
        broken: plan.broken.clone(),
    };
    outcome.max(write_reports(
        &reporters,
        &info,
        &cases,
        &summary,
        document.as_ref(),
    ))
}

/// Requests sent at once finish in any order: holds each back until those
/// before it are reported, so a report always reads the same way.
struct InOrder {
    /// How many requests a round has.
    per_round: usize,
    /// The round and place reported next.
    next: (usize, usize),
    waiting: BTreeMap<(usize, usize), Box<Ran>>,
}

impl InOrder {
    fn new(per_round: usize) -> Self {
        Self {
            per_round,
            next: (0, 0),
            waiting: BTreeMap::new(),
        }
    }

    fn add(&mut self, ran: Box<Ran>, report: &mut impl FnMut(&Ran)) {
        self.waiting.insert((ran.iteration, ran.index), ran);
        while let Some(ran) = self.waiting.remove(&self.next) {
            report(&ran);
            let (round, index) = self.next;
            self.next = if index + 1 < self.per_round {
                (round, index + 1)
            } else {
                (round + 1, 0)
            };
        }
    }

    /// Reports what finished after a request that never did, in a run that
    /// stopped early.
    fn rest(self, report: &mut impl FnMut(&Ran)) {
        for ran in self.waiting.values() {
            report(ran);
        }
    }
}

/// How the run goes: the requests the filters take, the rounds and the
/// data file's rows.
fn settings(args: &TestArgs, plan: &Plan) -> Result<Settings, String> {
    let filter = Filter {
        include: args.include.clone(),
        exclude: args.exclude.clone(),
        tags: clean(&args.tags),
        exclude_tags: clean(&args.exclude_tags),
    };
    let only = if filter.is_empty() {
        None
    } else {
        let chosen = filter.select(&plan.collection, &plan.start);
        if chosen.is_empty() {
            return Err(format!(
                "no request in `{}` matches {}",
                args.path.display(),
                describe(&filter)
            ));
        }
        Some(chosen)
    };
    let data = match &args.data {
        None => Vec::new(),
        Some(path) => {
            let rows = runner::read_data(path)
                .map_err(|why| format!("the data file {} {why}", path.display()))?;
            if rows.is_empty() {
                return Err(format!(
                    "the data file {} has no rows: each row is one round",
                    path.display()
                ));
            }
            rows
        }
    };
    Ok(Settings {
        iterations: args.iterations as usize,
        delay: args.delay.unwrap_or_default(),
        at_once: args.at_once as usize,
        bail: args.bail,
        data,
        only,
    })
}

/// Writes the reports other than the pretty lines, printed as the run went.
fn write_reports(
    reporters: &[ReporterArg],
    info: &RunInfo,
    cases: &[Case],
    summary: &Summary,
    document: Option<&serde_json::Value>,
) -> Outcome {
    let mut outcome = Outcome::Passed;
    for reporter in reporters {
        let text = match reporter.format {
            ReportFormat::Pretty => continue,
            ReportFormat::Json => {
                let document = document.expect("a JSON report collects its document");
                let mut text =
                    serde_json::to_string_pretty(document).expect("JSON values always serialize");
                text.push('\n');
                text
            }
            ReportFormat::Junit => crate::junit::write(info, cases, summary),
            ReportFormat::Html => crate::html::write(info, cases, summary),
        };
        match &reporter.file {
            None => print!("{text}"),
            Some(path) => {
                if let Err(why) = write_report(path, &text) {
                    report::usage_error(&why);
                    outcome = Outcome::Usage;
                }
            }
        }
    }
    outcome
}

fn usage(message: &str) -> Outcome {
    report::usage_error(message);
    Outcome::Usage
}

/// The reports to write. Pretty lines go to standard output unless another
/// report does.
fn reporters(asked: &[ReporterArg]) -> Result<Vec<ReporterArg>, String> {
    let mut reporters = asked.to_vec();
    if let Some(pretty) = reporters
        .iter()
        .find(|r| r.format == ReportFormat::Pretty && r.file.is_some())
    {
        return Err(format!(
            "the pretty report only goes to standard output: give `--reporter pretty`, not `pretty={}`",
            pretty.file.as_deref().unwrap_or(Path::new("")).display()
        ));
    }
    let to_output: Vec<&ReporterArg> = reporters.iter().filter(|r| r.file.is_none()).collect();
    if to_output.len() > 1 {
        let names: Vec<&str> = to_output.iter().map(|r| format_name(r.format)).collect();
        return Err(format!(
            "only one report can go to standard output, but {} would: give the others a file, such as `--reporter junit=results.xml`",
            names.join(" and ")
        ));
    }
    if to_output.is_empty() {
        reporters.insert(
            0,
            ReporterArg {
                format: ReportFormat::Pretty,
                file: None,
            },
        );
    }
    let mut files: Vec<&PathBuf> = Vec::new();
    for file in reporters.iter().filter_map(|r| r.file.as_ref()) {
        if files.contains(&file) {
            return Err(format!(
                "two reports would be written to {}",
                file.display()
            ));
        }
        files.push(file);
    }
    Ok(reporters)
}

fn format_name(format: ReportFormat) -> &'static str {
    match format {
        ReportFormat::Pretty => "pretty",
        ReportFormat::Json => "json",
        ReportFormat::Junit => "junit",
        ReportFormat::Html => "html",
    }
}

/// Writes a report, making its folder when needed.
fn write_report(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| format!("can't make the folder {}: {err}", parent.display()))?;
    }
    fs::write(path, text).map_err(|err| format!("can't write {}: {err}", path.display()))
}

/// Tags as given, without empty ones.
fn clean(tags: &[String]) -> Vec<String> {
    tags.iter()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

/// The filter as options, for when it takes nothing.
fn describe(filter: &Filter) -> String {
    let mut parts = Vec::new();
    for (flag, items) in [
        ("--include", &filter.include),
        ("--exclude", &filter.exclude),
        ("--tag", &filter.tags),
        ("--exclude-tag", &filter.exclude_tags),
    ] {
        if !items.is_empty() {
            parts.push(format!("{flag} {}", items.join(",")));
        }
    }
    parts.join(" ")
}

/// A label for each round when there is more than one: a data row's
/// values, or nothing for plain iterations.
fn round_labels(settings: &Settings) -> Vec<String> {
    let rounds = settings.rounds();
    if rounds <= 1 {
        return Vec::new();
    }
    if settings.data.is_empty() {
        return vec![String::new(); rounds];
    }
    settings.data.iter().map(row_label).collect()
}

/// `sku = TPS-001, qty = 4`, long values shortened.
fn row_label(row: &Row) -> String {
    row.iter()
        .map(|(name, value)| {
            let value = value.replace(['\n', '\r'], " ");
            let shown = if value.chars().count() > MAX_LABEL_VALUE {
                let kept: String = value.chars().take(MAX_LABEL_VALUE - 1).collect();
                format!("{kept}…")
            } else {
                value
            };
            format!("{name} = {shown}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arg(format: ReportFormat, file: Option<&str>) -> ReporterArg {
        ReporterArg {
            format,
            file: file.map(PathBuf::from),
        }
    }

    #[test]
    fn pretty_lines_go_out_unless_another_report_does() {
        let chosen = reporters(&[]).unwrap();
        assert_eq!(chosen, [arg(ReportFormat::Pretty, None)]);

        let chosen = reporters(&[arg(ReportFormat::Junit, Some("r.xml"))]).unwrap();
        assert_eq!(
            chosen,
            [
                arg(ReportFormat::Pretty, None),
                arg(ReportFormat::Junit, Some("r.xml"))
            ]
        );

        let chosen = reporters(&[arg(ReportFormat::Json, None)]).unwrap();
        assert_eq!(chosen, [arg(ReportFormat::Json, None)]);

        let err =
            reporters(&[arg(ReportFormat::Json, None), arg(ReportFormat::Html, None)]).unwrap_err();
        assert!(err.contains("json and html would"), "{err}");
        let err = reporters(&[arg(ReportFormat::Pretty, Some("out.txt"))]).unwrap_err();
        assert!(err.contains("only goes to standard output"), "{err}");
        let err = reporters(&[
            arg(ReportFormat::Json, Some("a")),
            arg(ReportFormat::Html, Some("a")),
        ])
        .unwrap_err();
        assert_eq!(err, "two reports would be written to a");
    }

    #[test]
    fn rounds_are_labelled_by_their_row() {
        let settings = Settings {
            data: vec![
                vec![("sku".into(), "TPS-001".into()), ("qty".into(), "1".into())],
                vec![
                    ("sku".into(), "x".repeat(50)),
                    ("qty".into(), "a\nb".into()),
                ],
            ],
            ..Settings::default()
        };
        let labels = round_labels(&settings);
        assert_eq!(labels[0], "sku = TPS-001, qty = 1");
        assert_eq!(labels[1], format!("sku = {}…, qty = a b", "x".repeat(39)));

        let settings = Settings {
            iterations: 3,
            ..Settings::default()
        };
        assert_eq!(round_labels(&settings), ["", "", ""]);
        assert_eq!(round_labels(&Settings::default()), Vec::<String>::new());
    }

    #[test]
    fn filters_read_as_words() {
        let filter = Filter {
            include: vec!["orders/**".into()],
            tags: vec!["smoke".into(), "auth".into()],
            ..Filter::default()
        };
        assert_eq!(describe(&filter), "--include orders/** --tag smoke,auth");
    }
}
