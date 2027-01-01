//! The HTML report of `butter test`: one file with nothing to load, to keep
//! as a CI artifact and open in any browser.
//!
//! A summary, then every request in the order it ran, grouped by round when
//! there are several. Requests that didn't pass are open, with their checks,
//! script output and response; the rest open with a click. A switch at the
//! top hides the requests that passed. It needs no script: the switch is a
//! pair of radio buttons and CSS.

use std::fmt::Write as _;

use butter_core::auth::Utc;
use butter_core::http::{format_duration, format_size};
use butter_core::runner::Verdict;
use butter_core::script::LogLevel;
use butter_core::sending::Report;

use crate::report::{phase_name, stopped_text};
use crate::run::Summary;
use crate::test::{Case, RunInfo};

const STYLE: &str = r#"
:root {
  color-scheme: light dark;
  --bg: #fbfaf7; --panel: #ffffff; --line: #e6e2d8; --text: #23211c; --dim: #77726a;
  --pass: #2f8a4c; --fail: #c8382e; --warn: #b7791f; --skip: #77726a; --accent: #e0a91b;
  --code: #f4f1ea;
  --get: #2f8a4c; --post: #b7791f; --put: #2f6fb7; --patch: #7b4fb7; --delete: #c8382e;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #17161a; --panel: #1f1e23; --line: #2f2d33; --text: #e9e6df; --dim: #9a958c;
    --pass: #5cc27c; --fail: #f0675c; --warn: #e5b04a; --skip: #9a958c; --accent: #f2c64b;
    --code: #26252b;
    --get: #5cc27c; --post: #e5b04a; --put: #6aa6f0; --patch: #b48cf0; --delete: #f0675c;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--text);
  font: 14px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
code, pre, .mono { font-family: ui-monospace, "SF Mono", "JetBrains Mono", Menlo, Consolas, monospace; font-size: 12.5px; }
header { padding: 28px 32px 20px; border-bottom: 1px solid var(--line); background: var(--panel); }
header h1 { margin: 0 0 4px; font-size: 22px; font-weight: 650; }
header .kind { color: var(--accent); font-size: 12px; font-weight: 650; text-transform: uppercase; letter-spacing: .06em; margin-bottom: 2px; }
.meta { color: var(--dim); }
.cards { display: flex; flex-wrap: wrap; gap: 12px; margin-top: 18px; }
.card { min-width: 150px; padding: 10px 14px; border: 1px solid var(--line); border-radius: 8px; background: var(--bg); }
.card .n { font-size: 20px; font-weight: 650; }
.card .l { color: var(--dim); font-size: 12px; text-transform: uppercase; letter-spacing: .04em; }
.card .parts { font-size: 13px; }
.pass { color: var(--pass); } .fail { color: var(--fail); } .warn { color: var(--warn); } .skip { color: var(--skip); } .dim { color: var(--dim); }
.notice { margin-top: 14px; padding: 8px 12px; border-radius: 6px; border: 1px solid var(--warn); color: var(--warn); }
.broken { margin-top: 14px; padding: 8px 12px; border-radius: 6px; border: 1px solid var(--fail); }
.broken div { color: var(--fail); }
.switch { display: flex; gap: 6px; margin: 18px 32px 0; }
input[name=show] { position: absolute; opacity: 0; pointer-events: none; }
.switch label { padding: 4px 12px; border: 1px solid var(--line); border-radius: 999px; cursor: pointer; color: var(--dim); }
#show-all:checked ~ .switch label[for=show-all], #show-failed:checked ~ .switch label[for=show-failed] {
  color: var(--text); border-color: var(--accent); }
#show-failed:checked ~ main .case.passed, #show-failed:checked ~ main .case.skipped { display: none; }
main { padding: 12px 32px 40px; }
h2 { font-size: 15px; margin: 22px 0 8px; }
h2 .dim { font-weight: 400; }
.case { border: 1px solid var(--line); border-radius: 8px; background: var(--panel); margin: 6px 0; }
.case > summary { display: flex; align-items: center; gap: 10px; padding: 8px 12px; cursor: pointer; list-style: none; }
.case > summary::-webkit-details-marker { display: none; }
.case > summary .icon { width: 16px; text-align: center; font-weight: 700; }
.case > summary .method { width: 56px; font-weight: 700; font-size: 11.5px; }
.case > summary .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.case > summary .title .folders { color: var(--dim); }
.case > summary .right { display: flex; gap: 14px; color: var(--dim); white-space: nowrap; }
.case.failed { border-color: color-mix(in srgb, var(--fail) 45%, var(--line)); }
.body { padding: 4px 14px 14px 40px; border-top: 1px solid var(--line); }
.row { margin-top: 8px; }
.label { color: var(--dim); font-size: 12px; text-transform: uppercase; letter-spacing: .04em; margin: 12px 0 4px; }
ul.checks { list-style: none; margin: 0; padding: 0; }
ul.checks li { padding: 2px 0; }
ul.checks .detail { margin: 2px 0 4px 22px; color: var(--dim); white-space: pre-wrap; }
pre { margin: 0; padding: 8px 10px; background: var(--code); border-radius: 6px; overflow: auto; max-height: 420px; white-space: pre-wrap; word-break: break-word; }
table { border-collapse: collapse; }
td { padding: 1px 14px 1px 0; vertical-align: top; }
td:first-child { color: var(--dim); white-space: nowrap; }
.GET { color: var(--get); } .POST { color: var(--post); } .PUT { color: var(--put); }
.PATCH { color: var(--patch); } .DELETE { color: var(--delete); } .other { color: var(--dim); }
footer { padding: 0 32px 28px; color: var(--dim); font-size: 12px; }
"#;

pub fn write(info: &RunInfo, cases: &[Case], summary: &Summary) -> String {
    let mut out = String::new();
    let title = format!("{} · Butter test report", info.collection);
    let _ = write!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n",
        html(&title)
    );
    write_header(&mut out, info, summary);
    let failed = summary.failed + summary.broken;
    let (all, only) = if failed > 0 {
        ("", " checked")
    } else {
        (" checked", "")
    };
    let _ = write!(
        out,
        "<input type=\"radio\" name=\"show\" id=\"show-all\"{all}>\n<input type=\"radio\" name=\"show\" id=\"show-failed\"{only}>\n<div class=\"switch\"><label for=\"show-all\">All requests</label><label for=\"show-failed\">Failed only ({failed})</label></div>\n<main>\n"
    );
    let mut round = None;
    for case in cases {
        if info.rounds.len() > 1 && round != Some(case.round) {
            round = Some(case.round);
            let label = info
                .rounds
                .get(case.round)
                .filter(|l| !l.is_empty())
                .map_or_else(String::new, |l| {
                    format!(" <span class=\"dim\">· {}</span>", html(l))
                });
            let _ = writeln!(
                out,
                "<h2>Round {} of {}{label}</h2>",
                case.round + 1,
                info.rounds.len()
            );
        }
        write_case(&mut out, case);
    }
    if cases.is_empty() {
        out.push_str("<p class=\"dim\">No request was run.</p>\n");
    }
    let _ = write!(
        out,
        "</main>\n<footer>Made by Butter {}</footer>\n</body>\n</html>\n",
        butter_core::VERSION
    );
    out
}

fn write_header(out: &mut String, info: &RunInfo, summary: &Summary) {
    let environment = info.environment.as_deref().unwrap_or("no environment");
    let rounds = if info.rounds.len() > 1 {
        format!(" · {} rounds", info.rounds.len())
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<header>\n<div class=\"kind\">Test report</div>\n<h1>{}</h1>\n<div class=\"meta\">{} · {} UTC · {}{rounds}</div>\n<div class=\"cards\">\n",
        html(&info.collection),
        html(environment),
        html(&Utc::of(info.started).iso_seconds().replace('T', " ")),
        format_duration(summary.elapsed)
    );
    let requests = summary.passed + summary.failed;
    let mut parts = vec![format!(
        "<span class=\"pass\">{} passed</span>",
        summary.passed
    )];
    if summary.failed > 0 {
        parts.push(format!(
            "<span class=\"fail\">{} failed</span>",
            summary.failed
        ));
    }
    if summary.skipped > 0 {
        parts.push(format!(
            "<span class=\"warn\">{} not run</span>",
            summary.skipped
        ));
    }
    card(out, requests, "requests", &parts);
    for (passed, failed, skipped, label) in [
        (
            summary.assertions_passed,
            summary.assertions_failed,
            0,
            "assertions",
        ),
        (
            summary.tests_passed,
            summary.tests_failed,
            summary.tests_skipped,
            "tests",
        ),
    ] {
        let all = passed + failed + skipped;
        if all == 0 {
            continue;
        }
        let mut parts = vec![format!("<span class=\"pass\">{passed} passed</span>")];
        if failed > 0 {
            parts.push(format!("<span class=\"fail\">{failed} failed</span>"));
        }
        if skipped > 0 {
            parts.push(format!("<span class=\"warn\">{skipped} skipped</span>"));
        }
        card(out, all, label, &parts);
    }
    out.push_str("</div>\n");
    if let Some(stopped) = summary.stopped {
        let _ = writeln!(
            out,
            "<div class=\"notice\">{}</div>",
            html(stopped_text(stopped))
        );
    }
    if !info.broken.is_empty() {
        out.push_str("<div class=\"broken\"><strong>Files that couldn't be read</strong>\n");
        for problem in &info.broken {
            let _ = writeln!(out, "<div class=\"mono\">{}</div>", html(problem));
        }
        out.push_str("</div>\n");
    }
    out.push_str("</header>\n");
}

fn card(out: &mut String, count: usize, label: &str, parts: &[String]) {
    let _ = writeln!(
        out,
        "<div class=\"card\"><div class=\"l\">{label}</div><div class=\"n\">{count}</div><div class=\"parts\">{}</div></div>",
        parts.join(" · ")
    );
}

fn write_case(out: &mut String, case: &Case) {
    let (class, icon, open) = match case.verdict {
        Verdict::Passed => ("passed", "<span class=\"pass\">✓</span>", ""),
        Verdict::Skipped => ("skipped", "<span class=\"skip\">–</span>", ""),
        Verdict::Failed | Verdict::Unreachable => {
            ("failed", "<span class=\"fail\">✗</span>", " open")
        }
    };
    let method_class = match case.method.as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" => case.method.as_str(),
        _ => "other",
    };
    let folders = if case.folders.is_empty() {
        String::new()
    } else {
        format!(
            "<span class=\"folders\">{} / </span>",
            html(&case.folders.join(" / "))
        )
    };
    let (passed, total) = checks(case);
    let mut checks = String::new();
    if case.report.skipped() > 0 {
        let _ = write!(
            checks,
            "<span class=\"skip\">{} skipped</span>",
            case.report.skipped()
        );
    }
    if total > 0 {
        let style = if passed == total { "pass" } else { "fail" };
        let _ = write!(checks, "<span class=\"{style}\">{passed}/{total}</span>");
    }
    let status = match (&case.status, &case.error) {
        (Some((code, reason)), _) => {
            let style = if *code >= 400 { "fail" } else { "pass" };
            format!(
                "<span class=\"{style} mono\">{}</span>",
                html(format!("{code} {reason}").trim_end())
            )
        }
        (None, Some((kind, _))) => {
            let kind = if kind == "prepare" { "not sent" } else { kind };
            format!("<span class=\"fail mono\">{}</span>", html(kind))
        }
        (None, None) if case.verdict == Verdict::Skipped => {
            "<span class=\"skip\">skipped</span>".to_owned()
        }
        (None, None) => String::new(),
    };
    let time = if case.status.is_some() {
        format!(
            "<span class=\"mono\">{}</span>",
            format_duration(case.duration)
        )
    } else {
        String::new()
    };
    let _ = write!(
        out,
        "<details class=\"case {class}\"{open}>\n<summary><span class=\"icon\">{icon}</span><span class=\"method mono {method_class}\">{}</span><span class=\"title\">{folders}{}</span><span class=\"right\">{checks}{status}{time}</span></summary>\n<div class=\"body\">\n",
        html(&case.method),
        html(&case.name)
    );
    write_case_body(out, case);
    out.push_str("</div>\n</details>\n");
}

/// Checks passed and checks in all: assertions, and tests not skipped.
fn checks(case: &Case) -> (usize, usize) {
    let report = &case.report;
    let assertions = report.assertions.len();
    let assertions_passed = report.assertions.iter().filter(|a| a.passed).count();
    (
        assertions_passed + report.passed(),
        assertions + report.passed() + report.failed(),
    )
}

fn write_case_body(out: &mut String, case: &Case) {
    out.push_str("<table class=\"row\">\n");
    if let Some(url) = &case.url {
        let _ = writeln!(
            out,
            "<tr><td>URL</td><td class=\"mono\">{}</td></tr>",
            html(url)
        );
    }
    let _ = writeln!(
        out,
        "<tr><td>File</td><td class=\"mono\">{}</td></tr>",
        html(&case.file)
    );
    if let Some(response) = &case.response {
        let _ = writeln!(
            out,
            "<tr><td>Response</td><td>{} · {}</td></tr>",
            format_duration(case.duration),
            format_size(response.size)
        );
    }
    out.push_str("</table>\n");

    if let Some((_, message)) = &case.error {
        let _ = writeln!(
            out,
            "<div class=\"label\">Error</div><div class=\"fail\">{}</div>",
            html(message)
        );
    }
    if case.verdict == Verdict::Skipped {
        out.push_str("<div class=\"row skip\">Skipped by its pre-request script.</div>\n");
    }
    let report = &case.report;
    let notes: Vec<&String> = case.warnings.iter().chain(&report.notes).collect();
    if !notes.is_empty() {
        out.push_str("<div class=\"label\">Notes</div><ul class=\"checks\">\n");
        for note in notes {
            let _ = writeln!(out, "<li class=\"warn\">! {}</li>", html(note));
        }
        out.push_str("</ul>\n");
    }
    write_checks(out, report);
    for run in &report.runs {
        if let Some(error) = &run.error {
            let _ = writeln!(
                out,
                "<div class=\"label\">The {} script failed</div><div class=\"fail\">{}</div>",
                phase_name(run.phase),
                html(&error.to_string())
            );
        }
    }
    let logs: Vec<(&str, LogLevel, &str)> = report
        .runs
        .iter()
        .flat_map(|run| {
            run.logs
                .iter()
                .map(move |log| (phase_name(run.phase), log.level, log.text.as_str()))
        })
        .collect();
    if !logs.is_empty() {
        out.push_str("<div class=\"label\">Console</div><pre>");
        for (phase, level, text) in logs {
            let class = match level {
                LogLevel::Warn => "warn",
                LogLevel::Error => "fail",
                LogLevel::Log | LogLevel::Info | LogLevel::Debug => "",
            };
            let _ = writeln!(
                out,
                "<span class=\"dim\">[{phase}]</span> <span class=\"{class}\">{}</span>",
                html(text)
            );
        }
        out.push_str("</pre>\n");
    }
    write_response(out, case);
}

/// The assertions and tests, with why each failed.
fn write_checks(out: &mut String, report: &Report) {
    if !report.assertions.is_empty() {
        out.push_str("<div class=\"label\">Assertions</div><ul class=\"checks\">\n");
        for assertion in &report.assertions {
            if assertion.passed {
                let _ = writeln!(
                    out,
                    "<li><span class=\"pass\">✓</span> <code>{}</code></li>",
                    html(&assertion.label())
                );
                continue;
            }
            let mut detail = assertion.message.clone().unwrap_or_default();
            if let Some(actual) = &assertion.actual {
                let _ = write!(detail, "\nactual: {actual}");
            }
            if let Some(at) = &assertion.location {
                let _ = write!(detail, "\n{at}");
            }
            let _ = writeln!(
                out,
                "<li><span class=\"fail\">✗ <code>{}</code></span><div class=\"detail\">{}</div></li>",
                html(&assertion.label()),
                html(detail.trim())
            );
        }
        out.push_str("</ul>\n");
    }
    let tests: Vec<_> = report.runs.iter().flat_map(|r| &r.tests).collect();
    if !tests.is_empty() {
        out.push_str("<div class=\"label\">Tests</div><ul class=\"checks\">\n");
        for test in tests {
            if let Some(skipped) = test.skipped_text() {
                let _ = writeln!(
                    out,
                    "<li class=\"skip\">– {} ({})</li>",
                    html(&test.name),
                    html(&skipped)
                );
                continue;
            }
            let Some(failure) = &test.failure else {
                let _ = writeln!(
                    out,
                    "<li><span class=\"pass\">✓</span> {}</li>",
                    html(&test.name)
                );
                continue;
            };
            let mut detail = failure.message.clone();
            if let Some(expected) = &failure.expected {
                let _ = write!(detail, "\nexpected: {expected}");
            }
            if let Some(actual) = &failure.actual {
                let _ = write!(detail, "\nactual: {actual}");
            }
            if let Some(at) = &failure.location {
                let _ = write!(detail, "\n{at}");
            }
            let _ = writeln!(
                out,
                "<li><span class=\"fail\">✗ {}</span><div class=\"detail\">{}</div></li>",
                html(&test.name),
                html(&detail)
            );
        }
        out.push_str("</ul>\n");
    }
}

/// The headers and body of a response that didn't pass.
fn write_response(out: &mut String, case: &Case) {
    if let Some(response) = &case.response
        && response.body.is_some()
    {
        out.push_str("<div class=\"label\">Response headers</div><table class=\"mono\">\n");
        for (name, value) in &response.headers {
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td></tr>",
                html(name),
                html(value)
            );
        }
        out.push_str("</table>\n");
        if let Some(body) = response.body.as_deref().filter(|b| !b.is_empty()) {
            let cut = if response.truncated {
                format!(
                    " <span class=\"dim\">(the first {} of {})</span>",
                    format_size(body.len()),
                    format_size(response.size)
                )
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "<div class=\"label\">Response body{cut}</div><pre>{}</pre>",
                html(&pretty_json(body))
            );
        }
    }
}

/// JSON indented, other text as it is.
fn pretty_json(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| body.to_owned())
}

/// Escapes text for HTML.
fn html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_html() {
        assert_eq!(
            html("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }
}
