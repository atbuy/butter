//! What the collection and workspace readers share: tidying a request once
//! it is built, and the notes every reader writes the same way.

use std::str::FromStr;

use super::curl::{content_type, remove_header};
use super::{Level, Report};
use crate::model::{About, Auth, Body, Defaults, KeyValue, Method, Request, RequestKind};
use crate::url_params;

/// `parent / name`, the place a note names.
pub(crate) fn place(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent} / {name}")
    }
}

/// The method, or GET with a note when Butter can't send it.
pub(super) fn method(text: &str, report: &mut Report, at: &str) -> Method {
    let text = text.trim();
    if text.is_empty() {
        return Method::Get;
    }
    Method::from_str(&text.to_ascii_uppercase()).unwrap_or_else(|_| {
        report.add(
            Level::Lost,
            format!("The method {text} can't be sent by Butter; the request was imported as GET."),
            at,
        );
        Method::Get
    })
}

/// The URL with its query written from `query`, and the query list.
/// Disabled parameters stay in the list only.
pub(super) fn url_and_query(url: &str, query: Vec<KeyValue>) -> (String, Vec<KeyValue>) {
    let url = url.trim();
    if query.is_empty() {
        return (url.to_owned(), url_params::query_from_url(&[], url));
    }
    (url_params::url_with_query(url, &query), query)
}

/// The values of the URL's `:name` segments, from those the source gave.
pub(super) fn path_params(url: &str, given: &[KeyValue]) -> Vec<KeyValue> {
    url_params::path_params_from_url(given, url)
}

/// Drops a `Content-Type` header that says what Butter sends for the body
/// anyway, so the request reads cleanly. A multipart one always goes:
/// Butter writes it with the form's boundary.
pub(super) fn tidy_content_type(
    body: &Body,
    headers: &mut Vec<KeyValue>,
    report: &mut Report,
    at: &str,
) {
    let Some((media, params)) = content_type(headers) else {
        return;
    };
    let sent = match body {
        Body::Json(_) | Body::GraphQl { .. } => "application/json",
        Body::Text(_) => "text/plain",
        Body::Xml(_) => "application/xml",
        Body::Form(_) => "application/x-www-form-urlencoded",
        Body::Multipart(_) => {
            if media == "multipart/form-data" {
                remove_header(headers, "content-type");
                if params {
                    report.add(
                        Level::Changed,
                        "The multipart Content-Type header is written by Butter, with the boundary of the form it sends.",
                        at,
                    );
                }
            }
            return;
        }
        _ => return,
    };
    if media == sent && !params {
        remove_header(headers, "content-type");
    }
}

/// Makes the request consistent once its parts are in: GraphQL bodies make
/// a GraphQL request, and built-in values Butter doesn't make are pointed
/// out.
pub(super) fn finish(request: &mut Request, report: &mut Report, at: &str) {
    if matches!(request.body, Body::GraphQl { .. }) {
        request.kind = RequestKind::GraphQl;
    }
    tidy_content_type(&request.body, &mut request.headers, report, at);
    note_dynamic(&request_strings(request), report, at);
}

/// Notes built-in values written as `{{$name}}` that aren't among Butter's
/// [dynamic values](crate::dynamic), so stay as written.
pub(super) fn note_dynamic(texts: &[&str], report: &mut Report, at: &str) {
    let mut found: Vec<String> = Vec::new();
    for placeholder in texts.iter().flat_map(|t| crate::vars::placeholders(t)) {
        let name = placeholder.name;
        if name.starts_with('$') && crate::dynamic::find(&name).is_none() && !found.contains(&name)
        {
            found.push(name);
        }
    }
    for name in found {
        report.add(
            Level::Lost,
            format!(
                "{{{{{name}}}}} is a built-in value Butter doesn't fill in; it is kept as written."
            ),
            at,
        );
    }
}

/// The texts of a request that variables can appear in.
fn request_strings(request: &Request) -> Vec<&str> {
    let mut out = vec![request.url.as_str()];
    for pair in request.headers.iter().chain(&request.path_params) {
        out.push(&pair.name);
        out.push(&pair.value);
    }
    match &request.body {
        Body::Json(t) | Body::Text(t) | Body::Xml(t) | Body::Sparql(t) => out.push(t),
        Body::Form(pairs) => out.extend(pairs.iter().map(|p| p.value.as_str())),
        Body::GraphQl { query, variables } => {
            out.push(query);
            out.push(variables);
        }
        _ => {}
    }
    out
}

/// OAuth 2.0 settings, kept under Butter's names. Butter doesn't fetch
/// tokens yet, so the note says they aren't used.
pub(super) fn oauth2(fields: Vec<KeyValue>, report: &mut Report, at: &str) -> Auth {
    report.add(
        Level::Inactive,
        "OAuth 2.0 settings are kept, but Butter doesn't fetch OAuth 2.0 tokens yet: these requests are sent without one.",
        at,
    );
    Auth::OAuth2 { fields }
}

/// An auth type Butter doesn't have: kept, so nothing is lost on the way,
/// with a note that the request won't send until it can.
pub(super) fn unsupported_auth(
    mode: &str,
    label: &str,
    fields: Vec<KeyValue>,
    report: &mut Report,
    at: &str,
) -> Auth {
    report.add(
        Level::Lost,
        format!("{label} auth isn't supported: its settings are kept, but requests using it won't send until it is."),
        at,
    );
    Auth::Unknown {
        mode: mode.to_owned(),
        fields,
    }
}

/// Notes what the scripts of a request, folder or collection use that
/// Butter's scripts can't do.
pub(super) fn note_scripts(scripts: [Option<&String>; 3], report: &mut Report, at: &str) {
    let mut unsupported: Vec<String> = Vec::new();
    for name in scripts
        .iter()
        .flatten()
        .flat_map(|s| crate::script::unsupported(s))
    {
        if !unsupported.contains(&name) {
            unsupported.push(name);
        }
    }
    if !unsupported.is_empty() {
        let names: Vec<String> = unsupported.iter().map(|n| format!("`{n}`")).collect();
        report.add(
            Level::Lost,
            format!(
                "Scripts use {}, which Butter's scripts don't support: they stop with an error there.",
                list(&names)
            ),
            at,
        );
    }
}

/// Names joined as in a sentence: `a`, `a and b`, `a, b and c`.
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A script's text, or `None` when it is blank.
pub(super) fn script(text: String) -> Option<String> {
    if text.trim().is_empty() {
        None
    } else if text.ends_with('\n') {
        Some(text)
    } else {
        Some(text + "\n")
    }
}

/// A pair, enabled unless `disabled`.
pub(super) fn pair(name: impl Into<String>, value: impl Into<String>, disabled: bool) -> KeyValue {
    KeyValue {
        enabled: !disabled,
        ..KeyValue::new(name, value)
    }
}

/// What a parameter is for, from its description. Files made from an API
/// description often start it with `(Required)`.
pub(super) fn about(description: &str) -> About {
    let text = description.trim();
    match text.strip_prefix("(Required)") {
        Some(rest) => About {
            required: true,
            ..About::from_text(rest.trim_start())
        },
        None => About::from_text(text),
    }
}

/// Settings a folder passes down: inherit unless told otherwise.
pub(super) fn folder_defaults() -> Defaults {
    Defaults {
        auth: Auth::Inherit,
        ..Defaults::default()
    }
}

/// A description as docs: `None` when blank.
pub(super) fn docs(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| format!("{text}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_built_in_values_are_noted_once_each() {
        let mut report = Report::default();
        note_dynamic(
            &[
                "{{$guid}}-{{$timestamp}}",
                "{{$randomBankAccount}} {{ $randomJobTitle }}",
                "{{ $randomBankAccount }}",
                "{{plain}}",
            ],
            &mut report,
            "R",
        );
        let messages: Vec<&str> = report.notes().iter().map(|n| n.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "{{$randomBankAccount}} is a built-in value Butter doesn't fill in; it is kept as written.",
                "{{$randomJobTitle}} is a built-in value Butter doesn't fill in; it is kept as written."
            ]
        );
    }

    #[test]
    fn descriptions_say_what_is_required() {
        let of = |description: &str, kind: &str, required| About {
            description: description.to_owned(),
            kind: kind.to_owned(),
            required,
        };
        assert_eq!(about(" The size.\n"), of("The size.", "", false));
        assert_eq!(about("(Required) The size."), of("The size.", "", true));
        assert_eq!(about("(Required)"), of("", "", true));
        assert_eq!(
            about("Integer, required. The size."),
            of("The size.", "integer", true)
        );
        assert_eq!(about(""), About::default());
    }

    #[test]
    fn a_content_type_butter_sends_anyway_goes() {
        let mut report = Report::default();
        let mut headers = vec![pair("Content-Type", "application/json", false)];
        tidy_content_type(&Body::Json("{}".into()), &mut headers, &mut report, "");
        assert!(headers.is_empty(), "{headers:?}");
        let mut headers = vec![pair(
            "content-type",
            "application/json; charset=utf-8",
            false,
        )];
        tidy_content_type(&Body::Json("{}".into()), &mut headers, &mut report, "");
        assert_eq!(headers.len(), 1, "a charset is kept");
        let mut headers = vec![pair(
            "Content-Type",
            "multipart/form-data; boundary=x",
            false,
        )];
        tidy_content_type(&Body::Multipart(vec![]), &mut headers, &mut report, "R");
        assert!(headers.is_empty(), "{headers:?}");
        assert_eq!(report.notes()[0].level, Level::Changed);
    }
}
