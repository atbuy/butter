//! The table of operators in `docs/assertions.md`, with an example
//! of each that is checked against a response.

use std::time::Duration;

use super::{Operator, check, split};
use crate::docs_page;
use crate::http::Response;
use crate::vars::Variables;

/// The response the page shows above the table.
const BODY: &str = r#"{
  "id": 1043,
  "status": "open",
  "total": 73.5,
  "paid": false,
  "note": "",
  "coupon": null,
  "items": ["TPS-001", "TPS-002"]
}"#;

/// What the target must be, and an assertion that passes for `BODY`.
fn describe(operator: Operator) -> (&'static str, &'static str, &'static str) {
    match operator {
        Operator::Eq => ("Equal to the value", "res.status", "eq 200"),
        Operator::Neq => ("Not equal to the value", "res.body.status", "neq closed"),
        Operator::Gt => ("Greater than the number", "res.body.total", "gt 50"),
        Operator::Gte => ("The number or greater", "res.body.items.length", "gte 2"),
        Operator::Lt => ("Less than the number", "res.responseTime", "lt 500"),
        Operator::Lte => ("The number or less", "res.body.total", "lte 73.5"),
        Operator::In => ("One of a list", "res.status", "in [200, 201]"),
        Operator::NotIn => (
            "None of a list",
            "res.body.status",
            "notIn [\"closed\", \"lost\"]",
        ),
        Operator::Contains => (
            "Text that holds the value, or a list that has it",
            "res.body.items",
            "contains TPS-001",
        ),
        Operator::NotContains => (
            "Text or a list without the value",
            "res.body.items",
            "notContains TPS-009",
        ),
        Operator::Length => ("This long, as text or a list", "res.body.items", "length 2"),
        Operator::Matches => (
            "Text that matches a regular expression",
            "res.body.items[0]",
            "matches ^TPS-\\d+$",
        ),
        Operator::NotMatches => (
            "Text that doesn't match a regular expression",
            "res.body.status",
            "notMatches \\d",
        ),
        Operator::StartsWith => (
            "Text that starts with the value",
            "res.headers.content-type",
            "startsWith application/json",
        ),
        Operator::EndsWith => (
            "Text that ends with the value",
            "res.body.items[1]",
            "endsWith 002",
        ),
        Operator::Between => (
            "From the first number to the second, both included",
            "res.status",
            "between 200, 299",
        ),
        Operator::IsEmpty => (
            "Text, a list or an object with nothing in it",
            "res.body.note",
            "isEmpty",
        ),
        Operator::IsNotEmpty => (
            "Text, a list or an object with something in it",
            "res.body.items",
            "isNotEmpty",
        ),
        Operator::IsNull => ("`null`", "res.body.coupon", "isNull"),
        Operator::IsUndefined => ("Not in the response", "res.body.error", "isUndefined"),
        Operator::IsDefined => ("In the response", "res.body.id", "isDefined"),
        Operator::IsTruthy => (
            "Anything but `false`, `0`, `null`, empty text or nothing",
            "res.body.id",
            "isTruthy",
        ),
        Operator::IsFalsy => (
            "`false`, `0`, `null`, empty text or nothing",
            "res.body.paid",
            "isFalsy",
        ),
        Operator::IsJson => ("A JSON object or list", "res.body", "isJson"),
        Operator::IsNumber => ("A number", "res.body.total", "isNumber"),
        Operator::IsString => ("Text", "res.body.status", "isString"),
        Operator::IsBoolean => ("`true` or `false`", "res.body.paid", "isBoolean"),
        Operator::IsArray => ("A list", "res.body.items", "isArray"),
    }
}

#[test]
fn docs_list_every_operator() {
    let response = Response {
        version: "HTTP/1.1".into(),
        status: 200,
        reason: "OK".into(),
        headers: vec![(
            "Content-Type".into(),
            "application/json; charset=utf-8".into(),
        )],
        body: BODY.as_bytes().to_vec(),
        encoded_size: 0,
        decode_error: None,
    };
    let mut rows = Vec::new();
    for operator in Operator::ALL {
        let (passes, target, value) = describe(operator);
        assert_eq!(split(value).0, operator, "{value}");
        let result = check(
            target,
            value,
            &response,
            Duration::from_millis(120),
            &Variables::new(),
        );
        assert!(result.passed, "{}: {:?}", result.label(), result.message);
        rows.push(vec![
            format!("`{operator}`"),
            passes.to_owned(),
            format!("`{target}`"),
            format!("`{value}`"),
        ]);
    }
    let table = docs_page::table(
        &[
            "Operator",
            "Passes when the target is",
            "Example `check`",
            "Example `expect`",
        ],
        &rows,
    );
    docs_page::check(
        "assertions.md",
        &format!(
            "The examples all pass for this response, with status 200 and a `Content-Type` of `application/json; charset=utf-8`:\n\n```json\n{BODY}\n```\n\n{table}"
        ),
    );
}
