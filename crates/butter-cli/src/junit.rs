//! The `JUnit` XML report of `butter test`, which most CI systems show as
//! test results.
//!
//! Each request is a test suite, named after its folders and name (and its
//! round, when there are several). Its assertions and tests are its test
//! cases, those skipped with their reason; a failed script is an error. A
//! request with no checks, or only skipped ones, has a test case `response`,
//! which fails on a 4xx or 5xx status as the exit code does. A request that got no response, or couldn't be prepared, is one
//! test case with an error; one a script skipped is skipped.

use std::fmt::Write as _;
use std::time::Duration;

use butter_core::assertions::AssertionResult;
use butter_core::auth::Utc;
use butter_core::runner::Verdict;
use butter_core::script::TestResult;

use crate::report::phase_name;
use crate::run::Summary;
use crate::test::{Case, RunInfo};

/// One `<testcase>`.
struct TestCase {
    name: String,
    time: Duration,
    result: CaseResult,
}

enum CaseResult {
    Passed,
    /// A check that didn't hold: its message and details.
    Failure {
        message: String,
        details: String,
    },
    /// Something that kept the check from running.
    Error {
        kind: String,
        message: String,
        details: String,
    },
    Skipped(String),
}

pub fn write(info: &RunInfo, cases: &[Case], summary: &Summary) -> String {
    let suites: Vec<(&Case, Vec<TestCase>)> = cases.iter().map(|c| (c, test_cases(c))).collect();
    let count = |pick: fn(&CaseResult) -> bool| {
        suites
            .iter()
            .map(|(_, tests)| tests.iter().filter(|t| pick(&t.result)).count())
            .sum::<usize>()
    };
    let tests: usize = suites.iter().map(|(_, t)| t.len()).sum();
    let failures = count(|r| matches!(r, CaseResult::Failure { .. }));
    let mut errors = count(|r| matches!(r, CaseResult::Error { .. }));
    let skipped = count(|r| matches!(r, CaseResult::Skipped(_)));
    errors += info.broken.len();

    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        out,
        "<testsuites name=\"{}\" tests=\"{}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{}\" timestamp=\"{}\">",
        attr(&info.collection),
        tests + info.broken.len(),
        seconds(summary.elapsed),
        Utc::of(info.started).iso_seconds()
    );
    for (case, tests) in &suites {
        write_suite(&mut out, info, case, tests);
    }
    // Broken files can't be run: each is a suite with one error, so a CI
    // system shows them with the rest.
    for problem in &info.broken {
        let (file, message) = problem.split_once(": ").unwrap_or((problem, ""));
        let _ = writeln!(
            out,
            "  <testsuite name=\"{}\" tests=\"1\" failures=\"0\" errors=\"1\" skipped=\"0\" time=\"0.000\">",
            attr(file)
        );
        let _ = writeln!(
            out,
            "    <testcase name=\"file\" classname=\"{}\" time=\"0.000\">\n      <error message=\"{}\" type=\"broken_file\">{}</error>\n    </testcase>",
            attr(file),
            attr(message),
            text(problem)
        );
        out.push_str("  </testsuite>\n");
    }
    out.push_str("</testsuites>\n");
    out
}

fn write_suite(out: &mut String, info: &RunInfo, case: &Case, tests: &[TestCase]) {
    let name = suite_name(info, case);
    let failures = tests
        .iter()
        .filter(|t| matches!(t.result, CaseResult::Failure { .. }))
        .count();
    let errors = tests
        .iter()
        .filter(|t| matches!(t.result, CaseResult::Error { .. }))
        .count();
    let skipped = tests
        .iter()
        .filter(|t| matches!(t.result, CaseResult::Skipped(_)))
        .count();
    let _ = writeln!(
        out,
        "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{}\" file=\"{}\">",
        attr(&name),
        tests.len(),
        seconds(case.duration),
        attr(&case.file)
    );
    out.push_str("    <properties>\n");
    let mut properties = vec![("method", case.method.clone())];
    if let Some(url) = &case.url {
        properties.push(("url", url.clone()));
    }
    if let Some((status, _)) = case.status {
        properties.push(("status", status.to_string()));
    }
    if info.rounds.len() > 1 {
        properties.push(("round", (case.round + 1).to_string()));
        if let Some(label) = info.rounds.get(case.round).filter(|l| !l.is_empty()) {
            properties.push(("data", label.clone()));
        }
    }
    for (name, value) in properties {
        let _ = writeln!(
            out,
            "      <property name=\"{name}\" value=\"{}\"/>",
            attr(&value)
        );
    }
    out.push_str("    </properties>\n");
    for test in tests {
        let head = format!(
            "    <testcase name=\"{}\" classname=\"{}\" time=\"{}\"",
            attr(&test.name),
            attr(&name),
            seconds(test.time)
        );
        match &test.result {
            CaseResult::Passed => {
                let _ = writeln!(out, "{head}/>");
            }
            CaseResult::Failure { message, details } => {
                let _ = writeln!(
                    out,
                    "{head}>\n      <failure message=\"{}\" type=\"assertion\">{}</failure>\n    </testcase>",
                    attr(message),
                    text(details)
                );
            }
            CaseResult::Error {
                kind,
                message,
                details,
            } => {
                let _ = writeln!(
                    out,
                    "{head}>\n      <error message=\"{}\" type=\"{}\">{}</error>\n    </testcase>",
                    attr(message),
                    attr(kind),
                    text(details)
                );
            }
            CaseResult::Skipped(message) if message.is_empty() => {
                let _ = writeln!(out, "{head}>\n      <skipped/>\n    </testcase>");
            }
            CaseResult::Skipped(message) => {
                let _ = writeln!(
                    out,
                    "{head}>\n      <skipped message=\"{}\"/>\n    </testcase>",
                    attr(message)
                );
            }
        }
    }
    let logs = output(case);
    if !logs.is_empty() {
        let _ = writeln!(out, "    <system-out>{}</system-out>", text(&logs));
    }
    out.push_str("  </testsuite>\n");
}

/// Folders and name, and the round when there are several.
fn suite_name(info: &RunInfo, case: &Case) -> String {
    if info.rounds.len() > 1 {
        format!("{} (round {})", case.title(), case.round + 1)
    } else {
        case.title()
    }
}

/// The test cases of one request, in the order they ran.
fn test_cases(case: &Case) -> Vec<TestCase> {
    let one = |name: &str, result| {
        vec![TestCase {
            name: name.to_owned(),
            time: case.duration,
            result,
        }]
    };
    if case.verdict == Verdict::Skipped {
        return one(
            "request",
            CaseResult::Skipped("skipped by its pre-request script".to_owned()),
        );
    }
    if let Some((kind, message)) = &case.error {
        let name = if kind == "prepare" {
            "request"
        } else {
            "response"
        };
        return one(
            name,
            CaseResult::Error {
                kind: kind.clone(),
                message: message.clone(),
                details: message.clone(),
            },
        );
    }

    let report = &case.report;
    let mut tests = Vec::new();
    tests.extend(report.assertions.iter().map(assertion_case));
    for run in &report.runs {
        tests.extend(run.tests.iter().map(test_case));
        if let Some(error) = &run.error {
            tests.push(TestCase {
                name: format!("{} script", phase_name(run.phase)),
                time: Duration::ZERO,
                result: CaseResult::Error {
                    kind: "script".to_owned(),
                    message: error.message.clone(),
                    details: error.to_string(),
                },
            });
        }
    }
    if tests
        .iter()
        .all(|t| matches!(t.result, CaseResult::Skipped(_)))
    {
        // No checks: the status decides, as for the exit code.
        let result = match &case.status {
            Some((status, reason)) if *status >= 400 => CaseResult::Failure {
                message: format!("{status} {reason}").trim_end().to_owned(),
                details: format!("the response was {status} {reason}, and the request has no assertions or tests to expect it").replace("  ", " "),
            },
            _ => CaseResult::Passed,
        };
        tests.splice(0..0, one("response", result));
    }
    // The request's own time goes to its first check, so the suite adds up.
    tests[0].time = case.duration;
    tests
}

fn assertion_case(assertion: &AssertionResult) -> TestCase {
    let result = if assertion.passed {
        CaseResult::Passed
    } else {
        let message = assertion
            .message
            .clone()
            .unwrap_or_else(|| "failed".to_owned());
        let mut details = message.clone();
        if let Some(actual) = &assertion.actual {
            let _ = write!(details, "\nactual: {actual}");
        }
        if let Some(at) = &assertion.location {
            let _ = write!(details, "\nat {at}");
        }
        CaseResult::Failure { message, details }
    };
    TestCase {
        name: assertion.label(),
        time: Duration::ZERO,
        result,
    }
}

fn test_case(test: &TestResult) -> TestCase {
    let result = match (&test.skipped, &test.failure) {
        (Some(reason), _) => CaseResult::Skipped(reason.trim().to_owned()),
        (None, None) => CaseResult::Passed,
        (None, Some(failure)) => {
            let mut details = failure.message.clone();
            if let Some(expected) = &failure.expected {
                let _ = write!(details, "\nexpected: {expected}");
            }
            if let Some(actual) = &failure.actual {
                let _ = write!(details, "\nactual: {actual}");
            }
            if let Some(at) = &failure.location {
                let _ = write!(details, "\nat {at}");
            }
            CaseResult::Failure {
                message: failure.message.clone(),
                details,
            }
        }
    };
    TestCase {
        name: test.name.clone(),
        time: Duration::ZERO,
        result,
    }
}

/// The request's console output and notes, for `<system-out>`.
fn output(case: &Case) -> String {
    let mut out = String::new();
    for warning in &case.warnings {
        let _ = writeln!(out, "warning: {warning}");
    }
    for note in &case.report.notes {
        let _ = writeln!(out, "note: {note}");
    }
    for run in &case.report.runs {
        for log in &run.logs {
            for line in log.text.lines() {
                let _ = writeln!(out, "[{}] {line}", phase_name(run.phase));
            }
        }
    }
    out
}

fn seconds(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// Text for an attribute value.
fn attr(value: &str) -> String {
    escape(value, true)
}

/// Text for element content.
fn text(value: &str) -> String {
    escape(value, false)
}

/// Escapes XML's special characters, and leaves out characters XML 1.0
/// can't hold at all, such as most control characters. In attributes, line
/// breaks and tabs are kept as references, or a parser would turn them into
/// spaces.
fn escape(value: &str, attribute: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\n' if attribute => out.push_str("&#10;"),
            '\r' if attribute => out.push_str("&#13;"),
            '\t' if attribute => out.push_str("&#9;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_what_xml_needs() {
        assert_eq!(
            attr("a \"b\" <c> & d\ne"),
            "a &quot;b&quot; &lt;c&gt; &amp; d&#10;e"
        );
        assert_eq!(text("x < y\n\u{1}z"), "x &lt; y\nz");
    }
}
