//! Assertions: targets, operators and values, checked without scripts.

use std::time::Duration;

use butter_core::assertions::{Operator, check, join, split};
use butter_core::http::Response;
use butter_core::vars::{Layer, Source, Variables};

fn response() -> Response {
    Response {
        version: "HTTP/1.1".into(),
        status: 201,
        reason: "Created".into(),
        headers: vec![
            ("Content-Type".into(), "application/json; charset=utf-8".into()),
            ("X-Count".into(), "5".into()),
        ],
        body: br#"{"id":7,"name":"Ada Lovelace","tags":["a","b"],"owner":null,"active":true,"price":9.5,"meta":{}}"#
            .to_vec(),
        encoded_size: 0,
        decode_error: None,
    }
}

fn vars() -> Variables {
    let mut vars = Variables::new();
    vars.push(Layer::new(Source::Environment("local".into())).with("wanted", "201"));
    vars
}

/// Whether `target` passes `value`, and the failure message when not.
fn passes(target: &str, value: &str) -> (bool, Option<String>) {
    let result = check(
        target,
        value,
        &response(),
        Duration::from_millis(42),
        &vars(),
    );
    (result.passed, result.message)
}

#[test]
fn every_operator_passes_and_fails_as_it_should() {
    let cases: &[(&str, &str, bool)] = &[
        ("res.status", "eq 201", true),
        ("res.status", "201", true),
        ("res.status", "eq {{wanted}}", true),
        ("res.status", "eq 200", false),
        ("res.status", "neq 200", true),
        ("res.status", "gt 200", true),
        ("res.status", "gte 201", true),
        ("res.status", "lt 201", false),
        ("res.status", "lte 201", true),
        ("res.status", "in 200, 201, 204", true),
        ("res.status", "notIn 200, 204", true),
        ("res.status", "between 200, 299", true),
        ("res.status", "between 300, 399", false),
        ("res.responseTime", "lt 1000", true),
        ("res.body.name", "eq Ada Lovelace", true),
        ("res.body.name", "eq \"Ada Lovelace\"", true),
        ("res.body.name", "contains Love", true),
        ("res.body.name", "notContains Byron", true),
        ("res.body.name", "startsWith Ada", true),
        ("res.body.name", "endsWith Lovelace", true),
        ("res.body.name", "matches ^Ada \\w+$", true),
        ("res.body.name", "matches /^ada/", false),
        ("res.body.name", "notMatches ^Byron", true),
        ("res.body.name", "length 12", true),
        ("res.body.name.length", "eq 12", true),
        ("res.body.tags", "contains a", true),
        ("res.body.tags", "length 2", true),
        ("res.body.tags.length", "gt 1", true),
        ("res.body.tags", "eq [\"a\", \"b\"]", true),
        ("res.body.tags[1]", "eq b", true),
        ("res.body.owner", "isNull", true),
        ("res.body.owner", "isDefined", true),
        ("res.body.missing", "isUndefined", true),
        ("res.body.missing", "isDefined", false),
        ("res.body.active", "isBoolean", true),
        ("res.body.active", "isTruthy", true),
        ("res.body.active", "eq true", true),
        ("res.body.owner", "isFalsy", true),
        ("res.body.price", "isNumber", true),
        ("res.body.price", "eq 9.50", true),
        ("res.body.name", "isString", true),
        ("res.body.tags", "isArray", true),
        ("res.body.meta", "isEmpty", true),
        ("res.body.tags", "isNotEmpty", true),
        ("res.body", "isJson", true),
        (
            "res.headers.content-type",
            "contains application/json",
            true,
        ),
        ("res.headers[\"X-COUNT\"]", "eq 5", true),
        ("res.headers.x-count", "gt 4", true),
        ("res.headers.x-missing", "isUndefined", true),
    ];
    for (target, value, expected) in cases {
        let (passed, message) = passes(target, value);
        assert_eq!(passed, *expected, "{target}: {value} ({message:?})");
    }
}

#[test]
fn failures_say_what_was_found() {
    let result = check("res.status", "eq 200", &response(), Duration::ZERO, &vars());
    assert_eq!(result.message.as_deref(), Some("expected 201 to equal 200"));
    assert_eq!(result.actual.as_deref(), Some("201"));
    assert_eq!(result.expected, "200");
    assert_eq!(result.label(), "res.status eq 200");

    let (_, message) = passes("res.body.missing", "isDefined");
    assert_eq!(message.as_deref(), Some("expected undefined to be defined"));
    let (_, message) = passes("res.body.name", "gt 3");
    assert_eq!(message.as_deref(), Some("\"Ada Lovelace\" is not a number"));
    let (_, message) = passes("res.body.name", "matches (");
    assert!(message.unwrap().starts_with("`(` is not a valid pattern"));
    let (_, message) = passes("res.body.name", "between 1");
    assert_eq!(
        message.as_deref(),
        Some("`1` isn't two numbers, such as `1, 10`")
    );
    let (passed, message) = passes("req.url", "eq x");
    assert!(!passed);
    assert!(message.unwrap().starts_with("`req.url` can't be checked"));
}

#[test]
fn values_split_into_operator_and_value_and_back() {
    assert_eq!(split("gt 0"), (Operator::Gt, "0"));
    assert_eq!(split("  isDefined "), (Operator::IsDefined, ""));
    assert_eq!(split("200"), (Operator::Eq, "200"));
    assert_eq!(split("Ada Lovelace"), (Operator::Eq, "Ada Lovelace"));
    assert_eq!(join(Operator::Gt, "0"), "gt 0");
    assert_eq!(join(Operator::IsDefined, "ignored"), "isDefined");
    assert_eq!(join(Operator::Eq, ""), "eq");
    for op in Operator::ALL {
        assert_eq!(Operator::parse(op.as_str()), Some(op));
    }
}

#[test]
fn a_body_that_isn_t_json_can_still_be_checked_whole() {
    let mut response = response();
    response.body = b"plain text".to_vec();
    let result = check(
        "res.body",
        "contains plain",
        &response,
        Duration::ZERO,
        &vars(),
    );
    assert!(result.passed, "{result:?}");
    let result = check("res.body.id", "eq 1", &response, Duration::ZERO, &vars());
    assert_eq!(
        result.message.as_deref(),
        Some("the response body is not JSON")
    );
}
