//! Printing a run: readable lines, or one JSON document.

use std::fmt::Write as _;
use std::time::Duration;

use anstream::{eprintln, println};
use butter_core::assertions::AssertionResult;
use butter_core::http::{ErrorKind, Exchange, Hop, format_duration, format_size};
use butter_core::script::{LogLevel, Phase, TestResult};
use butter_core::sending::Report;
use butter_core::vars::mask_secrets;
use serde_json::{Value, json};

use butter_core::runner::Stopped;

use crate::Format;
use crate::run::{Ran, RanResult, Summary};
use crate::style::{self, BOLD, DIM, ERROR, FAIL, PASS, SLOW, TITLE, WARN};

/// What hidden secrets are shown as.
const MASK: &str = "••••••";
/// The widest a request name is shown before being shortened.
const MAX_NAME: usize = 40;
/// Status text is padded to this width so timings line up.
const STATUS_WIDTH: usize = 16;

/// Prints an error about how Butter was asked to run.
pub fn usage_error(message: &str) {
    eprintln!("{ERROR}error:{ERROR:#} {message}");
}

/// Something the run goes on without.
pub fn warning(message: &str) {
    eprintln!("{WARN}warning:{WARN:#} {message}");
}

/// The details printed under each request.
#[derive(Clone, Copy, Default)]
pub struct Show {
    pub body: bool,
    pub raw: bool,
    pub timeline: bool,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "each is an independent switch"
)]
pub struct Reporter {
    /// Readable lines on standard output.
    lines: bool,
    /// Collect the JSON document.
    json: bool,
    quiet: bool,
    /// Print only requests that fail, and the summary.
    only_failures: bool,
    show: Show,
    name_width: usize,
    /// The folders of the last request printed, to print each heading once.
    folders: Vec<String>,
    /// More than one request: show folders and a summary.
    many: bool,
    // For JSON output.
    collection: String,
    environment: Option<String>,
    requests: Vec<Value>,
    broken: Vec<String>,
    /// A label for each round, such as `sku = TPS-001`, when there is more
    /// than one.
    rounds: Vec<String>,
    /// The round of the last request printed.
    round: Option<usize>,
    /// The requests that didn't pass, for the list at the end.
    failures: Vec<String>,
    /// Which specifications responses are compared with, to say at the start.
    compared_with: Vec<String>,
}

impl Reporter {
    /// Prints lines as `format` says: pretty lines as each request
    /// finishes, or one JSON document at the end.
    pub fn new(format: Format, quiet: bool, show: Show) -> Self {
        Self {
            lines: format == Format::Pretty,
            json: format == Format::Json,
            quiet,
            only_failures: false,
            show,
            name_width: 0,
            folders: Vec::new(),
            many: false,
            collection: String::new(),
            environment: None,
            requests: Vec::new(),
            broken: Vec::new(),
            rounds: Vec::new(),
            round: None,
            failures: Vec::new(),
            compared_with: Vec::new(),
        }
    }

    /// For `butter test`: pretty lines when `lines` (with `only_failures`,
    /// just the requests that fail), and the JSON document when `json`.
    pub fn for_test(lines: bool, only_failures: bool, json: bool) -> Self {
        let mut reporter = Self::new(Format::Pretty, false, Show::default());
        reporter.lines = lines;
        reporter.json = json;
        reporter.only_failures = only_failures;
        reporter
    }

    /// Lines for [`Reporter::start`] to add under the title.
    pub fn compared_with(&mut self, lines: Vec<String>) {
        self.compared_with = lines;
    }

    fn pretty(&self) -> bool {
        self.lines && !self.quiet
    }

    /// `rounds` labels each round when there is more than one.
    pub fn start(
        &mut self,
        collection: &str,
        environment: Option<&str>,
        names: &[&str],
        rounds: Vec<String>,
    ) {
        self.rounds = rounds;
        collection.clone_into(&mut self.collection);
        self.environment = environment.map(str::to_owned);
        self.many = names.len() > 1;
        self.name_width = names
            .iter()
            .map(|n| n.chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_NAME);
        if !self.pretty() {
            return;
        }
        let environment = environment.unwrap_or("no environment");
        let mut count = match names.len() {
            1 => String::new(),
            n => format!(" {DIM}· {n} requests{DIM:#}"),
        };
        if self.rounds.len() > 1 {
            let _ = write!(count, " {DIM}· {} rounds{DIM:#}", self.rounds.len());
        }
        println!("{TITLE}{collection}{TITLE:#} {DIM}·{DIM:#} {environment}{count}");
        for line in &self.compared_with {
            println!("{DIM}{line}{DIM:#}");
        }
        println!();
    }

    pub fn broken(&mut self, problem: &str) {
        self.broken.push(problem.to_owned());
        self.failures.push(problem.to_owned());
        if !self.lines {
            return;
        }
        if self.quiet {
            usage_error(problem);
        } else {
            println!("  {FAIL}✗{FAIL:#} {FAIL}{problem}{FAIL:#}");
        }
    }

    pub fn request(&mut self, ran: &Ran) {
        if crate::run::outcome(ran) != crate::Outcome::Passed {
            let mut place: Vec<&str> = ran.folders.iter().map(String::as_str).collect();
            place.push(&ran.name);
            let round = if self.rounds.len() > 1 {
                format!(" (round {})", ran.iteration + 1)
            } else {
                String::new()
            };
            self.failures.push(format!(
                "{}{round}: {}",
                place.join(" / "),
                failure_text(ran)
            ));
        }
        if self.json {
            let value = self.to_json(ran);
            self.requests.push(value);
        }
        if self.lines {
            self.print(ran);
        }
    }

    /// Prints the summary, and gives the JSON document when one is collected.
    pub fn finish(&self, summary: &Summary) -> Option<Value> {
        self.print_summary(summary);
        self.json.then(|| self.document(summary))
    }

    fn document(&self, summary: &Summary) -> Value {
        let mut document = json!({
            "collection": self.collection,
            "environment": self.environment,
            "requests": self.requests,
            "broken": self.broken,
            "summary": {
                "passed": summary.passed,
                "failed": summary.failed,
                "skipped": summary.skipped,
                "broken": summary.broken,
                "tests": {
                    "passed": summary.tests_passed,
                    "failed": summary.tests_failed,
                    "skipped": summary.tests_skipped,
                },
                "assertions": {
                    "passed": summary.assertions_passed,
                    "failed": summary.assertions_failed,
                },
                "duration_ms": millis(summary.elapsed),
            },
        });
        if self.rounds.len() > 1 {
            document["rounds"] = json!(self.rounds.len());
        }
        if let Some(stopped) = summary.stopped {
            document["summary"]["stopped"] = json!(stopped);
        }
        document
    }

    fn print_summary(&self, summary: &Summary) {
        if !self.lines {
            return;
        }
        let tests = summary.tests_passed + summary.tests_failed + summary.tests_skipped;
        let assertions = summary.assertions_passed + summary.assertions_failed;
        let checks = tests + assertions;
        if !self.pretty() || !(self.many || summary.skipped > 0 || summary.broken > 0 || checks > 0)
        {
            return;
        }
        let total = summary.passed + summary.failed;
        let mut parts = vec![format!("{PASS}{} passed{PASS:#}", summary.passed)];
        if summary.failed > 0 {
            parts.push(format!("{FAIL}{} failed{FAIL:#}", summary.failed));
        }
        if summary.skipped > 0 {
            parts.push(format!("{WARN}{} not run{WARN:#}", summary.skipped));
        }
        if summary.broken > 0 {
            let files = if summary.broken == 1 { "file" } else { "files" };
            parts.push(format!("{FAIL}{} broken {files}{FAIL:#}", summary.broken));
        }
        let requests = if total == 1 { "request" } else { "requests" };
        println!();
        println!(
            "{BOLD}{total} {requests}{BOLD:#}: {} {DIM}· {}{DIM:#}",
            parts.join(", "),
            format_duration(summary.elapsed)
        );
        for (count, passed, failed, skipped, one, many) in [
            (
                assertions,
                summary.assertions_passed,
                summary.assertions_failed,
                0,
                "assertion",
                "assertions",
            ),
            (
                tests,
                summary.tests_passed,
                summary.tests_failed,
                summary.tests_skipped,
                "test",
                "tests",
            ),
        ] {
            if count == 0 {
                continue;
            }
            let mut parts = vec![format!("{PASS}{passed} passed{PASS:#}")];
            if failed > 0 {
                parts.push(format!("{FAIL}{failed} failed{FAIL:#}"));
            }
            if skipped > 0 {
                parts.push(format!("{WARN}{skipped} skipped{WARN:#}"));
            }
            let noun = if count == 1 { one } else { many };
            println!("{BOLD}{count} {noun}{BOLD:#}: {}", parts.join(", "));
        }
        if let Some(stopped) = summary.stopped {
            println!("{WARN}{}{WARN:#}", stopped_text(stopped));
        }
        // With --quiet for `butter test`, the failures were just printed.
        if self.only_failures || self.failures.is_empty() || !self.many {
            return;
        }
        println!();
        println!("{FAIL}Failed{FAIL:#}");
        for failure in &self.failures {
            println!("  {FAIL}✗{FAIL:#} {failure}");
        }
    }

    fn print(&mut self, ran: &Ran) {
        let failed = crate::run::outcome(ran) != crate::Outcome::Passed;
        if self.only_failures && !failed {
            return;
        }
        if self.rounds.len() > 1 && self.round != Some(ran.iteration) && !self.quiet {
            self.round = Some(ran.iteration);
            self.folders.clear();
            let label = &self.rounds[ran.iteration.min(self.rounds.len() - 1)];
            let label = if label.is_empty() {
                String::new()
            } else {
                format!(" {DIM}· {label}{DIM:#}")
            };
            if ran.iteration > 0 || ran.index > 0 {
                println!();
            }
            println!(
                "{BOLD}Round {} of {}{BOLD:#}{label}",
                ran.iteration + 1,
                self.rounds.len()
            );
        }
        if self.quiet {
            if failed {
                usage_error(&format!("{}: {}", ran.name, failure_text(ran)));
                print_script_failures(ran);
            }
            self.print_details(ran, 0);
            return;
        }

        // Folder headings, once each.
        let depth = if self.many { ran.folders.len() } else { 0 };
        if self.many {
            let same = self
                .folders
                .iter()
                .zip(&ran.folders)
                .take_while(|(a, b)| a == b)
                .count();
            for (level, name) in ran.folders.iter().enumerate().skip(same) {
                println!("{}{BOLD}{name}{BOLD:#}", indent(level));
            }
            self.folders.clone_from(&ran.folders);
        }
        let pad = indent(depth);

        let mark = if failed {
            format!("{FAIL}✗{FAIL:#}")
        } else if matches!(ran.result, RanResult::Skipped) {
            format!("{WARN}–{WARN:#}")
        } else {
            format!("{PASS}✓{PASS:#}")
        };
        let method_style = style::method(&ran.method);
        let name = fit(&ran.name, self.name_width);
        let line = format!(
            "{pad}{mark} {method_style}{:<6}{method_style:#}  {name}",
            ran.method
        );
        match &ran.result {
            RanResult::Response(exchange) => {
                println!("{line}  {}", self.response_columns(exchange));
            }
            RanResult::Skipped => {
                println!("{line}  {DIM}skipped by its pre-request script{DIM:#}");
            }
            RanResult::NotPrepared(message) => {
                println!("{line}  {FAIL}{message}{FAIL:#}");
                println!("{pad}    {DIM}{}{DIM:#}", ran.file.display());
            }
            RanResult::NotSent(err) => {
                let message = mask_secrets(&err.message, &ran.secrets, MASK);
                println!("{line}  {FAIL}{message}{FAIL:#}");
                println!("{pad}    {DIM}{}{DIM:#}", ran.file.display());
                if err.certificate.is_some() {
                    println!(
                        "{pad}    {DIM}--cacert FILE trusts the certificate, -k skips the checks{DIM:#}"
                    );
                } else if err.client_certificate_wanted.is_some() {
                    println!(
                        "{pad}    {DIM}--cert FILE shows a client certificate (PEM or PKCS#12){DIM:#}"
                    );
                } else if let Some(proxy) = &err.proxy {
                    println!(
                        "{pad}    {DIM}through the proxy {}; --proxy URL sets another, --no-proxy '*' goes direct{DIM:#}",
                        mask_secrets(proxy, &ran.secrets, MASK)
                    );
                }
            }
        }
        for warning in &ran.warnings {
            println!("{pad}    {WARN}! {warning}{WARN:#}");
        }
        if ran.needs_environment {
            println!("{pad}    {DIM}--env NAME chooses an environment{DIM:#}");
        }
        print_report(
            &ran.report.masked(&ran.secrets, MASK),
            &format!("{pad}    "),
        );
        self.print_details(ran, depth + 2);
    }

    /// `301 → 200 OK      12 ms  1.2 kB`
    fn response_columns(&self, exchange: &Exchange) -> String {
        let mut status = String::new();
        let mut width = 0;
        for hop in &exchange.hops[..exchange.hops.len() - 1] {
            let s = style::status(hop.response.status);
            let _ = write!(status, "{s}{}{s:#} {DIM}→{DIM:#} ", hop.response.status);
            width += 6;
        }
        let last = exchange.response();
        let s = style::status(last.status);
        let text = if last.reason.is_empty() {
            last.status.to_string()
        } else {
            format!("{} {}", last.status, last.reason)
        };
        width += text.chars().count();
        let _ = write!(status, "{s}{text}{s:#}");
        let padding = " ".repeat(STATUS_WIDTH.saturating_sub(width));

        let time = exchange.total_time();
        let time_style = if time >= Duration::from_secs(1) {
            SLOW
        } else {
            DIM
        };
        let _ = self;
        format!(
            "{status}{padding}  {time_style}{:>7}{time_style:#}  {DIM}{:>8}{DIM:#}",
            format_duration(time),
            format_size(last.body.len())
        )
    }

    /// The body, raw messages and timeline, when asked for.
    fn print_details(&self, ran: &Ran, depth: usize) {
        let hops: &[Hop] = match &ran.result {
            RanResult::Response(exchange) => &exchange.hops,
            RanResult::NotSent(err) => &err.hops,
            RanResult::NotPrepared(_) | RanResult::Skipped => &[],
        };
        let mask = |text: &str| mask_secrets(text, &ran.secrets, MASK);
        if self.show.timeline && !self.quiet {
            for (i, hop) in hops.iter().enumerate() {
                print_hop(i + 1, hop, &indent(depth), &mask);
            }
            // The dynamic values the request was sent with.
            for (name, value) in &ran.report.generated {
                println!("{}  {DIM}{name}{DIM:#} {}", indent(depth), mask(value));
            }
        }
        if self.show.raw {
            for hop in hops {
                let note = if hop.raw.exact {
                    String::new()
                } else {
                    format!(
                        " {DIM}({}, rebuilt from frames){DIM:#}",
                        hop.response.version
                    )
                };
                println!();
                println!("{DIM}Request{DIM:#}{note}");
                println!("{}", mask(&printable(&hop.raw.request)));
                println!("{DIM}Response{DIM:#}{note}");
                println!("{}", mask(&printable(&hop.raw.response)));
                if hop.raw.truncated {
                    println!("{DIM}[cut off]{DIM:#}");
                }
            }
        }
        if self.show.body
            && let RanResult::Response(exchange) = &ran.result
        {
            let body = pretty_body(exchange);
            if !self.quiet {
                println!();
            }
            if body.ends_with('\n') {
                print!("{}", mask(&body));
            } else {
                println!("{}", mask(&body));
            }
            if !self.quiet && self.many {
                println!();
            }
        }
    }

    fn to_json(&self, ran: &Ran) -> Value {
        let mask = |text: &str| mask_secrets(text, &ran.secrets, MASK);
        let hops: &[Hop] = match &ran.result {
            RanResult::Response(exchange) => &exchange.hops,
            RanResult::NotSent(err) => &err.hops,
            RanResult::NotPrepared(_) | RanResult::Skipped => &[],
        };
        let error = match &ran.result {
            RanResult::Response(_) | RanResult::Skipped => Value::Null,
            RanResult::NotPrepared(message) => json!({"kind": "prepare", "message": message}),
            RanResult::NotSent(err) => {
                let mut value = json!({"kind": kind_name(err.kind), "message": mask(&err.message)});
                if let Some(proxy) = &err.proxy {
                    value["proxy"] = json!(mask(proxy));
                }
                value
            }
        };
        let response = match &ran.result {
            RanResult::Response(exchange) => {
                let r = exchange.response();
                let mut value = json!({
                    "status": r.status,
                    "reason": r.reason,
                    "version": r.version,
                    "headers": pairs(&r.headers, &mask),
                    "size": r.body.len(),
                    "duration_ms": millis(exchange.total_time()),
                });
                if self.show.body {
                    value["body"] = Value::String(mask(&String::from_utf8_lossy(&r.body)));
                }
                value
            }
            _ => Value::Null,
        };
        let mut value = json!({
            "name": ran.name,
            "file": ran.file,
            "folders": ran.folders,
            "method": ran.method,
            "url": ran.request.as_ref().map(|r| mask(&r.url)),
            "passed": crate::run::outcome(ran) == crate::Outcome::Passed,
            "skipped": matches!(ran.result, RanResult::Skipped),
            "response": response,
            "error": error,
            "warnings": ran.warnings,
            "generated": ran
                .report
                .generated
                .iter()
                .map(|(name, value)| json!({ "name": name, "value": mask(value) }))
                .collect::<Vec<_>>(),
            "scripts": scripts_json(&ran.report.masked(&ran.secrets, MASK)),
            "hops": hops.iter().map(|h| self.hop_json(h, &mask)).collect::<Vec<_>>(),
        });
        if self.rounds.len() > 1 {
            value["round"] = json!(ran.iteration + 1);
        }
        value
    }

    fn hop_json(&self, hop: &Hop, mask: &dyn Fn(&str) -> String) -> Value {
        let t = &hop.timing;
        let mut value = json!({
            "method": hop.request.method,
            "url": mask(&hop.request.url),
            "status": hop.response.status,
            "location": hop.response.header("location"),
            "version": hop.response.version,
            "timing_ms": {
                "dns": millis(t.dns),
                "connect": millis(t.connect),
                "tls": millis(t.tls),
                "send": millis(t.send),
                "wait": millis(t.wait),
                "download": millis(t.download),
                "total": millis(t.total),
            },
            "remote": hop.connection.remote.to_string(),
            "proxy": hop.connection.proxy.as_deref().map(mask),
            "tls": hop.connection.tls.as_ref().map(|tls| json!({
                "version": tls.version,
                "cipher": tls.cipher,
                "alpn": tls.alpn,
                "insecure": tls.insecure,
                "client_certificate_requested": tls.client_certificate_requested,
                "client_certificate": tls.client_certificate,
            })),
            "request_headers": pairs(&hop.request.headers, mask),
        });
        if self.show.raw {
            value["raw"] = json!({
                "request": mask(&String::from_utf8_lossy(&hop.raw.request)),
                "response": mask(&String::from_utf8_lossy(&hop.raw.response)),
                "exact": hop.raw.exact,
                "truncated": hop.raw.truncated,
            });
        }
        value
    }
}

/// What the scripts did, as JSON. The dynamic values are listed with the
/// request instead.
fn scripts_json(report: &Report) -> Value {
    let mut value = serde_json::to_value(report).expect("reports always serialize");
    if let Some(object) = value.as_object_mut() {
        object.remove("generated");
    }
    value
}

fn print_hop(number: usize, hop: &Hop, pad: &str, mask: &dyn Fn(&str) -> String) {
    let r = &hop.response;
    let s = style::status(r.status);
    let location = r
        .header("location")
        .map_or_default(|l| format!(" {DIM}→ {}{DIM:#}", mask(l)));
    println!(
        "{pad}{DIM}{number}{DIM:#} {} {}  {s}{} {}{s:#}{location}",
        hop.request.method,
        mask(&hop.request.url),
        r.status,
        r.reason
    );
    let t = &hop.timing;
    let mut phases = Vec::new();
    for (label, time) in [
        ("dns", t.dns),
        ("connect", t.connect),
        ("tls", t.tls),
        ("send", t.send),
        ("wait", t.wait),
        ("download", t.download),
    ] {
        if !time.is_zero() || matches!(label, "wait" | "download") {
            phases.push(format!("{label} {}", format_duration(time)));
        }
    }
    println!(
        "{pad}  {DIM}{} · total {}{DIM:#}",
        phases.join(" · "),
        format_duration(t.total)
    );
    let mut connection = vec![hop.connection.remote.to_string()];
    if let Some(proxy) = &hop.connection.proxy {
        connection[0] = format!("via {} ({})", mask(proxy), hop.connection.remote);
    }
    connection.push(r.version.clone());
    if let Some(tls) = &hop.connection.tls {
        connection.push(tls.version.clone());
        connection.push(tls.cipher.clone());
        if tls.insecure {
            connection.push("certificate not checked".to_owned());
        }
        match &tls.client_certificate {
            Some(name) => connection.push(format!("client certificate {}", mask(name))),
            None if tls.client_certificate_requested => {
                connection.push("client certificate asked for, none set".to_owned());
            }
            None => {}
        }
    }
    println!("{pad}  {DIM}{}{DIM:#}", connection.join(" · "));
}

/// The reason a request failed, in a few words.
pub fn failure_text(ran: &Ran) -> String {
    let report = &ran.report;
    match &ran.result {
        RanResult::Response(exchange) if report.checked() || exchange.response().status < 400 => {
            if let Some((phase, _)) = report.errors().next() {
                return format!("the {} script failed", phase_name(phase));
            }
            let assertions = report.assertions.iter().filter(|a| !a.passed).count();
            let tests = report.failed();
            let count = |n: usize, one: &str, many: &str| {
                format!("{n} {}", if n == 1 { one } else { many })
            };
            match (assertions, tests) {
                (0, t) => format!("{} failed", count(t, "test", "tests")),
                (a, 0) => format!("{} failed", count(a, "assertion", "assertions")),
                (a, t) => format!(
                    "{} and {} failed",
                    count(a, "assertion", "assertions"),
                    count(t, "test", "tests")
                ),
            }
        }
        RanResult::Response(exchange) => {
            let r = exchange.response();
            format!("{} {}", r.status, r.reason).trim_end().to_owned()
        }
        RanResult::Skipped => "skipped by its pre-request script".to_owned(),
        RanResult::NotPrepared(message) => message.clone(),
        RanResult::NotSent(err) => mask_secrets(&err.message, &ran.secrets, MASK),
    }
}

/// Why a run ended before its last request.
pub fn stopped_text(stopped: Stopped) -> &'static str {
    match stopped {
        Stopped::Failure => "Stopped at the first failure (--bail)",
        Stopped::Script => "Stopped by a script",
        Stopped::Cancelled => "Stopped",
        Stopped::TooManySends => {
            "Stopped: scripts chose the next request 10,000 times in one round"
        }
    }
}

pub fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::PreRequest => "pre-request",
        Phase::PostResponse => "post-response",
        Phase::Tests => "test",
    }
}

/// What a request's scripts did, under its line, in the order it happened:
/// each phase's logs, tests and failure, with the assertions before the
/// tests; then notes.
fn print_report(report: &Report, pad: &str) {
    for note in &report.notes {
        println!("{pad}{WARN}! {note}{WARN:#}");
    }
    let assertions_at = report
        .runs
        .iter()
        .position(|r| r.phase == Phase::Tests)
        .unwrap_or(report.runs.len());
    for (i, run) in report.runs.iter().enumerate() {
        if i == assertions_at {
            print_assertions(&report.assertions, pad);
        }
        for log in &run.logs {
            let style = match log.level {
                LogLevel::Warn => WARN,
                LogLevel::Error => FAIL,
                LogLevel::Log | LogLevel::Info | LogLevel::Debug => DIM,
            };
            for line in log.text.lines() {
                println!("{pad}{DIM}│{DIM:#} {style}{line}{style:#}");
            }
        }
        for test in &run.tests {
            print_test(test, pad);
        }
        if let Some(error) = &run.error {
            println!(
                "{pad}{FAIL}✗ the {} script failed: {}{FAIL:#}",
                phase_name(run.phase),
                error.message
            );
            if let Some(at) = &error.location {
                println!("{pad}  {DIM}{at}{DIM:#}");
            }
        }
    }
    if assertions_at == report.runs.len() {
        print_assertions(&report.assertions, pad);
    }
}

fn print_assertions(assertions: &[AssertionResult], pad: &str) {
    for assertion in assertions {
        if assertion.passed {
            println!("{pad}{PASS}✓{PASS:#} {}", assertion.label());
            continue;
        }
        println!("{pad}{FAIL}✗ {}{FAIL:#}", assertion.label());
        if let Some(message) = &assertion.message {
            println!("{pad}  {message}");
        }
        if let Some(at) = &assertion.location {
            println!("{pad}  {DIM}{at}{DIM:#}");
        }
    }
}

fn print_test(test: &TestResult, pad: &str) {
    if let Some(skipped) = test.skipped_text() {
        let skipped = skipped.replace('\n', " ");
        println!("{pad}{WARN}–{WARN:#} {} {DIM}({skipped}){DIM:#}", test.name);
        return;
    }
    let Some(failure) = &test.failure else {
        println!("{pad}{PASS}✓{PASS:#} {}", test.name);
        return;
    };
    println!("{pad}{FAIL}✗ {}{FAIL:#}", test.name);
    for line in failure.message.lines() {
        println!("{pad}  {line}");
    }
    if let Some(expected) = &failure.expected {
        println!("{pad}  {DIM}expected{DIM:#} {expected}");
    }
    if let Some(actual) = &failure.actual {
        println!("{pad}  {DIM}actual  {DIM:#} {actual}");
    }
    if let Some(at) = &failure.location {
        println!("{pad}  {DIM}{at}{DIM:#}");
    }
}

/// With `--quiet`: the failed tests and scripts of a request that failed,
/// on standard error.
fn print_script_failures(ran: &Ran) {
    let report = ran.report.masked(&ran.secrets, MASK);
    for assertion in report.assertions.iter().filter(|a| !a.passed) {
        let at = assertion
            .location
            .as_ref()
            .map_or_else(String::new, |at| format!(" ({at})"));
        eprintln!(
            "  {FAIL}✗ {}{FAIL:#}: {}{at}",
            assertion.label(),
            assertion.message.as_deref().unwrap_or("failed")
        );
    }
    for test in report.tests().filter(|t| t.failed()) {
        let failure = test.failure.as_ref().expect("a failed test has a failure");
        let at = failure
            .location
            .as_ref()
            .map_or_else(String::new, |at| format!(" ({at})"));
        eprintln!("  {FAIL}✗ {}{FAIL:#}: {}{at}", test.name, failure.message);
    }
    for (phase, error) in report.errors() {
        let at = error
            .location
            .as_ref()
            .map_or_else(String::new, |at| format!(" ({at})"));
        eprintln!(
            "  {FAIL}✗ the {} script failed{FAIL:#}: {}{at}",
            phase_name(phase),
            error.message
        );
    }
}

/// The body, indented when it is JSON.
fn pretty_body(exchange: &Exchange) -> String {
    let r = exchange.response();
    let is_json = r.header("content-type").is_some_and(|t| t.contains("json"));
    if is_json && let Ok(value) = serde_json::from_slice::<Value>(&r.body) {
        return serde_json::to_string_pretty(&value).expect("JSON values always serialize");
    }
    printable(&r.body)
}

/// Text as it is; binary data as a short note.
fn printable(bytes: &[u8]) -> String {
    let (head, body) = match bytes.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(i) => bytes.split_at(i + 4),
        None => (&b""[..], bytes),
    };
    let mut text = String::from_utf8_lossy(head).into_owned();
    if body.contains(&0) || std::str::from_utf8(body).is_err() {
        let _ = write!(text, "[{} of binary data]", format_size(body.len()));
    } else {
        text.push_str(&String::from_utf8_lossy(body));
    }
    text
}

fn pairs(headers: &[(String, String)], mask: &dyn Fn(&str) -> String) -> Vec<Value> {
    headers
        .iter()
        .map(|(n, v)| json!({"name": n, "value": mask(v)}))
        .collect()
}

pub fn kind_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::InvalidRequest => "invalid_request",
        ErrorKind::Dns => "dns",
        ErrorKind::Connect => "connect",
        ErrorKind::Tls => "tls",
        ErrorKind::Timeout => "timeout",
        ErrorKind::Protocol => "protocol",
        ErrorKind::Io => "io",
        ErrorKind::TooManyRedirects => "too_many_redirects",
        ErrorKind::NotAllowed => "not_allowed",
    }
}

fn millis(d: Duration) -> f64 {
    (d.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

fn indent(depth: usize) -> String {
    " ".repeat(2 + 2 * depth)
}

/// Pads or shortens a name to `width` characters.
fn fit(name: &str, width: usize) -> String {
    let count = name.chars().count();
    if count > width {
        let kept: String = name.chars().take(width.saturating_sub(1)).collect();
        format!("{kept}…")
    } else {
        format!("{name}{}", " ".repeat(width - count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1234), "1.2 kB");
        assert_eq!(format_size(3_400_000), "3.4 MB");
    }

    #[test]
    fn names_fit_their_column() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdefgh", 5), "abcd…");
        assert_eq!(fit("ünï", 3), "ünï");
    }

    #[test]
    fn binary_bodies_become_a_note() {
        assert_eq!(
            printable(b"HTTP/1.1 200 OK\r\n\r\n\x00\x01\x02"),
            "HTTP/1.1 200 OK\r\n\r\n[3 B of binary data]"
        );
        assert_eq!(printable(b"plain"), "plain");
    }
}
