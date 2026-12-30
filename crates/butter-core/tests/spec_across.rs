//! What differs between two versions of an API description, and what of it
//! breaks those who call the first.

use std::fmt::Write as _;
use std::fs;

use butter_core::specification::Specification;
use butter_core::specification::across::Across;

fn read(text: &str) -> Specification {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("api.yaml");
    fs::write(&file, text).unwrap();
    Specification::read(&file).unwrap()
}

fn across(from: &str, to: &str) -> Across {
    Across::of(&read(from), &read(to))
}

/// Every difference on a line, those that break callers with a `!`.
fn told(across: &Across) -> String {
    let mut out = String::new();
    for pair in &across.different {
        let _ = writeln!(out, "{}", pair.operation);
        for one in &pair.differences {
            let side = |side: &Option<String>| side.clone().unwrap_or_else(|| "-".to_owned());
            let _ = writeln!(
                out,
                "{} {} {}: {} > {}",
                if one.breaks { "!" } else { " " },
                one.place,
                one.name,
                side(&one.from),
                side(&one.to)
            );
        }
    }
    for gone in &across.only_from {
        let _ = writeln!(out, "gone {}", gone.operation);
    }
    for new in &across.only_to {
        let _ = writeln!(out, "new {}", new.operation);
    }
    out
}

fn api(paths: &str) -> String {
    format!("openapi: 3.1.0\ninfo: {{title: Shop, version: '1'}}\npaths:\n{paths}")
}

/// `GET /a` with these parameters.
fn sent(parameters: &str) -> String {
    api(&format!(
        "  /a: {{get: {{parameters: [{parameters}], responses: {{'200': {{description: x}}}}}}}}\n"
    ))
}

/// A `q` in the query with this schema.
fn q(schema: &str) -> String {
    sent(&format!("{{name: q, in: query, schema: {schema}}}"))
}

/// `POST /a` with this schema for its body.
fn body(schema: &str) -> String {
    api(&format!(
        "  /a: {{post: {{requestBody: {{content: {{application/json: {{schema: {schema}}}}}}}, responses: {{'200': {{description: x}}}}}}}}\n"
    ))
}

/// `GET /a` that answers with this schema.
fn answer(schema: &str) -> String {
    api(&format!(
        "  /a: {{get: {{responses: {{'200': {{description: x, content: {{application/json: {{schema: {schema}}}}}}}}}}}}}\n"
    ))
}

#[track_caller]
fn check(from: &str, to: &str, lines: &[&str]) {
    let told = told(&across(from, to));
    let found: Vec<&str> = told.lines().skip(1).collect();
    assert_eq!(found, lines);
}

#[test]
fn the_same_description_has_no_differences() {
    let text = body("{type: object, required: [a], properties: {a: {type: string}}}");
    let across = across(&text, &text);
    assert_eq!(told(&across), "");
    assert_eq!((across.same, across.count(), across.breaking()), (1, 0, 0));
}

#[test]
fn operations_that_are_gone_break_callers_and_new_ones_do_not() {
    let op = "{get: {responses: {'200': {description: x}}}}";
    let across = across(
        &api(&format!("  /a: {op}\n  /old: {op}\n")),
        &api(&format!("  /a: {op}\n  /new: {op}\n")),
    );
    assert_eq!(told(&across), "gone GET /old\nnew GET /new\n");
    assert_eq!((across.same, across.count(), across.breaking()), (1, 2, 1));
}

#[test]
fn an_operation_that_moved_is_found_by_its_id() {
    let op = |path: &str, id: &str| {
        api(&format!(
            "  {path}: {{patch: {{operationId: {id}, parameters: [{{name: id, in: path, required: true, schema: {{type: string}}}}], responses: {{'200': {{description: x}}}}}}}}\n"
        ))
    };
    let found = across(&op("'/a/{id}'", "ship"), &op("'/a/{id}/ship'", "ship"));
    assert_eq!(
        told(&found),
        "PATCH /a/{id}/ship\n! path : /a/{id} > /a/{id}/ship\n"
    );
    assert_eq!(
        found.different[0].moved_from.as_deref(),
        Some("PATCH /a/{id}")
    );
    let found = across(&op("'/a/{id}'", "ship"), &op("'/a/{id}/ship'", "send"));
    assert_eq!(told(&found), "gone PATCH /a/{id}\nnew PATCH /a/{id}/ship\n");
}

#[test]
fn an_operation_whose_id_moved_too_is_found_by_its_name() {
    // As frameworks make the id from the path.
    let op = |path: &str, id: &str| {
        format!(
            "  {path}: {{get: {{summary: Me, operationId: {id}, responses: {{'200': {{description: x}}}}}}}}\n"
        )
    };
    let found = across(&api(&op("/me", "me_get")), &api(&op("/v2/me", "v2_me_get")));
    assert_eq!(told(&found), "GET /v2/me\n! path : /me > /v2/me\n");
    // Not when it could be either.
    let found = across(
        &api(&op("/me", "me_get")),
        &api(&(op("/v2/me", "v2") + &op("/v3/me", "v3"))),
    );
    assert_eq!(
        told(&found),
        "gone GET /me\nnew GET /v2/me\nnew GET /v3/me\n"
    );
}

#[test]
fn an_id_used_twice_moves_nothing() {
    let op = "{get: {operationId: same, responses: {'200': {description: x}}}}";
    let found = across(
        &api(&format!("  /a: {op}\n  /b: {op}\n")),
        &api(&format!("  /c: {op}\n")),
    );
    assert_eq!(told(&found), "gone GET /a\ngone GET /b\nnew GET /c\n");
}

#[test]
fn an_operation_that_stays_did_not_move_with_its_id() {
    let op = |path: &str, id: &str| {
        format!(
            "  {path}: {{get: {{operationId: {id}, responses: {{'200': {{description: x}}}}}}}}\n"
        )
    };
    let found = across(
        &api(&op("/a", "list")),
        &api(&(op("/a", "all") + &op("/b", "list"))),
    );
    assert_eq!(told(&found), "new GET /b\n");
    assert_eq!(found.same, 1);
}

#[test]
fn the_name_of_a_path_parameter_does_not_matter() {
    let op = |name: &str| {
        api(&format!(
            "  '/a/{{{name}}}': {{get: {{parameters: [{{name: {name}, in: path, required: true, schema: {{type: string}}}}], responses: {{'200': {{description: x}}}}}}}}\n"
        ))
    };
    assert_eq!(told(&across(&op("id"), &op("key"))), "");
}

#[test]
fn parameters_break_callers_when_they_are_needed() {
    let old = sent(
        "{name: a, in: query, schema: {type: string}}, {name: b, in: query, schema: {type: string}}",
    );
    let new = sent(
        "{name: a, in: query, required: true, schema: {type: string}}, {name: c, in: query, schema: {type: string}}, {name: X-D, in: header, required: true, schema: {type: string}}",
    );
    check(
        &old,
        &new,
        &[
            "! query a: optional > required",
            "  query b: string, optional > -",
            "  query c: - > string, optional",
            "! header X-D: - > string, required",
        ],
    );
}

#[test]
fn what_is_accepted_may_grow_but_not_shrink() {
    check(
        &q("{type: number}"),
        &q("{type: integer}"),
        &["! query q: number > integer"],
    );
    check(
        &q("{type: integer}"),
        &q("{type: number}"),
        &["  query q: integer > number"],
    );
    check(
        &q("{type: string, enum: [a, b]}"),
        &q("{type: string, enum: [b, c]}"),
        &["! query q: a or b > b or c"],
    );
    check(
        &q("{type: string, enum: [a]}"),
        &q("{type: string, enum: [a, b]}"),
        &["  query q: a > a or b"],
    );
    check(
        &q("{type: string}"),
        &q("{type: string, enum: [a, b]}"),
        &["! query q: any value > a or b"],
    );
    check(
        &q("{type: [string, 'null']}"),
        &q("{type: string}"),
        &["! query q: string or null > string"],
    );
}

#[test]
fn a_tighter_limit_breaks_callers() {
    check(
        &q("{type: integer, maximum: 100}"),
        &q("{type: integer, maximum: 50}"),
        &["! query q: at most 100 > at most 50"],
    );
    check(
        &q("{type: integer, maximum: 50}"),
        &q("{type: integer, maximum: 100}"),
        &["  query q: at most 50 > at most 100"],
    );
    check(
        &q("{type: integer, minimum: 1}"),
        &q("{type: integer, exclusiveMinimum: 1}"),
        &["! query q: 1 or more > more than 1"],
    );
    check(
        &q("{type: string}"),
        &q("{type: string, pattern: '^a'}"),
        &["! query q: no limits > matches ^a"],
    );
    // Written differently, and the same.
    assert_eq!(
        told(&across(
            &q("{type: integer, maximum: 10}"),
            &q("{type: integer, maximum: 10.0}")
        )),
        ""
    );
}

#[test]
fn a_limit_beside_null_counts_too() {
    check(
        &q("{anyOf: [{type: integer, maximum: 100}, {type: 'null'}]}"),
        &q("{anyOf: [{type: integer, maximum: 50}, {type: 'null'}]}"),
        &["! query q: at most 100 > at most 50"],
    );
}

#[test]
fn another_default_is_only_listed() {
    check(
        &q("{type: integer, default: 20}"),
        &q("{type: integer, default: 50}"),
        &["  query q: 20 if left out > 50 if left out"],
    );
    check(
        &q("{type: integer}"),
        &q("{type: integer, default: 50}"),
        &["  query q: no default > 50 if left out"],
    );
}

#[test]
fn fields_that_are_sent_follow_the_same_rules_inside_each_other() {
    check(
        &body(
            "{type: object, properties: {lines: {type: array, items: {type: object, properties: {sku: {type: string}}}}, note: {type: string}}}",
        ),
        &body(
            "{type: object, required: [currency], properties: {currency: {type: string}, lines: {type: array, items: {type: object, required: [sku], properties: {sku: {type: string}}}}}}",
        ),
        &[
            "! body lines[].sku: optional > required",
            "  body note: string, optional > -",
            "! body currency: - > string, required",
        ],
    );
}

#[test]
fn a_body_that_is_needed_breaks_callers() {
    let with = |body: &str| {
        api(&format!(
            "  /a: {{post: {{{body} responses: {{'200': {{description: x}}}}}}}}\n"
        ))
    };
    let content = "content: {application/json: {schema: {type: object}}}";
    check(
        &with(""),
        &with(&format!("requestBody: {{required: true, {content}}},")),
        &["! body : - > object, required"],
    );
    check(
        &with(""),
        &with(&format!("requestBody: {{{content}}},")),
        &["  body : - > object, optional"],
    );
    check(
        &with(&format!("requestBody: {{{content}}},")),
        &with("requestBody: {content: {application/xml: {schema: {type: object}}}},"),
        &["! body : application/json > application/xml"],
    );
}

#[test]
fn answers_must_keep_what_callers_read() {
    check(
        &answer(
            "{type: object, required: [id, total, state, at], properties: {id: {type: integer}, total: {type: string}, state: {type: string, enum: [open]}, at: {type: string}, gone: {type: string}}}",
        ),
        &answer(
            "{type: object, required: [id, total, state], properties: {id: {type: integer}, total: {type: number}, state: {type: string, enum: [open, shipped]}, at: {type: [string, 'null']}, new: {type: string}}}",
        ),
        &[
            "! 200 total: string > number",
            "  200 state: open > open or shipped",
            "! 200 at: string, always there > string or null, not always there",
            "! 200 gone: string, not always there > -",
            "  200 new: - > string, not always there",
        ],
    );
    check(
        &answer("{type: number}"),
        &answer("{type: integer}"),
        &["  200 : number > integer"],
    );
}

#[test]
fn an_answer_may_promise_more_but_not_less() {
    let sure = answer("{type: object, required: [id], properties: {id: {type: string}}}");
    let unsure = answer("{type: object, properties: {id: {type: string}}}");
    check(
        &sure,
        &unsure,
        &["! 200 id: always there > not always there"],
    );
    check(
        &unsure,
        &sure,
        &["  200 id: not always there > always there"],
    );
}

#[test]
fn a_list_is_named_in_what_it_answers() {
    check(
        &answer(
            "{type: object, properties: {orders: {type: array, items: {type: object, properties: {total: {type: string}}}}}}",
        ),
        &answer(
            "{type: object, properties: {orders: {type: array, items: {type: object, properties: {total: {type: number}}}}}}",
        ),
        &["! 200 orders[].total: string > number"],
    );
    check(
        &answer("{type: array, items: {type: object, properties: {id: {type: string}}}}"),
        &answer("{type: array, items: {type: object, properties: {id: {type: integer}}}}"),
        &["! 200 [].id: string > integer"],
    );
}

#[test]
fn a_success_that_is_gone_breaks_callers() {
    let with = |codes: &[&str]| {
        let codes: Vec<String> = codes
            .iter()
            .map(|code| format!("'{code}': {{description: x}}"))
            .collect();
        api(&format!(
            "  /a: {{get: {{responses: {{{}}}}}}}\n",
            codes.join(", ")
        ))
    };
    check(
        &with(&["200", "404"]),
        &with(&["201", "409"]),
        &[
            "! 200 : documented > -",
            "  404 : documented > -",
            "  201 : - > documented",
            "  409 : - > documented",
        ],
    );
}

#[test]
fn auth_breaks_callers_when_their_way_is_gone() {
    let with = |name: &str, security: &str| {
        format!(
            "{}components: {{securitySchemes: {{{name}: {{type: http, scheme: bearer}}, key: {{type: apiKey, in: header, name: X-Key}}}}}}\nsecurity: {security}\n",
            api("  /a: {get: {responses: {'200': {description: x}}}}\n")
        )
    };
    check(
        &with("b", "[]"),
        &with("b", "[{b: []}]"),
        &["! auth : none > bearer"],
    );
    check(
        &with("b", "[{b: []}]"),
        &with("b", "[{b: []}, {key: []}]"),
        &["  auth : bearer > bearer or API key X-Key in header"],
    );
    // What a scheme is called says nothing about it.
    assert_eq!(
        told(&across(
            &with("b", "[{b: []}]"),
            &with("other", "[{other: []}]")
        )),
        ""
    );
}

#[test]
fn a_deprecated_operation_is_listed() {
    check(
        &api("  /a: {get: {responses: {'200': {description: x}}}}\n"),
        &api("  /a: {get: {deprecated: true, responses: {'200': {description: x}}}}\n"),
        &["  operation : - > deprecated"],
    );
}

#[test]
fn order_words_and_references_are_no_differences() {
    let written = answer(
        "{type: object, description: One, properties: {a: {type: string, description: First}, b: {type: integer}}}",
    );
    let referred = format!(
        "{}components: {{schemas: {{T: {{type: object, properties: {{b: {{type: integer}}, a: {{type: string}}}}}}}}}}\n",
        answer("{$ref: '#/components/schemas/T'}")
    );
    assert_eq!(told(&across(&written, &referred)), "");
}

#[test]
fn a_schema_that_holds_itself_ends() {
    let tree = |kind: &str| {
        format!(
            "{}components: {{schemas: {{T: {{type: object, properties: {{next: {{$ref: '#/components/schemas/T'}}, id: {{type: {kind}}}}}}}}}}}\n",
            answer("{$ref: '#/components/schemas/T'}")
        )
    };
    check(
        &tree("string"),
        &tree("integer"),
        &["! 200 id: string > integer"],
    );
}

#[test]
fn schemas_that_all_lead_to_each_other_hide_nothing_near_the_top() {
    let api = |kind: &str| {
        let mut text = answer(&format!(
            "{{type: object, properties: {{first: {{$ref: '#/components/schemas/S0'}}, last: {{type: {kind}}}}}}}"
        ));
        text.push_str("components:\n  schemas:\n");
        for i in 0..40 {
            let _ = write!(text, "    S{i}: {{type: object, properties: {{");
            for j in 1..12 {
                let _ = write!(
                    text,
                    "p{j}: {{$ref: '#/components/schemas/S{}'}}, ",
                    (i * 7 + j * 13) % 40
                );
            }
            text.push_str("id: {type: string}}}\n");
        }
        text
    };
    check(
        &api("string"),
        &api("integer"),
        &["! 200 last: string > integer"],
    );
}

#[test]
fn a_shape_is_the_same_whatever_it_is_called() {
    let with = |names: [&str; 2], sent: bool| {
        let schema = format!(
            "{{oneOf: [{{$ref: '#/components/schemas/{}'}}, {{$ref: '#/components/schemas/{}'}}]}}",
            names[0], names[1]
        );
        let api = if sent { body(&schema) } else { answer(&schema) };
        format!(
            "{api}components: {{schemas: {{Card: {{type: object, properties: {{number: {{type: string}}}}}}, Paper: {{type: object, properties: {{number: {{type: string}}}}}}, Bank: {{type: object, properties: {{iban: {{type: string}}}}}}, Cash: {{type: object, properties: {{coins: {{type: integer}}}}}}}}}}\n"
        )
    };
    assert_eq!(
        told(&across(
            &with(["Card", "Bank"], true),
            &with(["Bank", "Paper"], true)
        )),
        ""
    );
    check(
        &with(["Card", "Bank"], true),
        &with(["Card", "Cash"], true),
        &["! body Bank: object > -", "  body Cash: - > object"],
    );
    check(
        &with(["Card", "Bank"], false),
        &with(["Card", "Cash"], false),
        &["  200 Bank: object > -", "! 200 Cash: - > object"],
    );
}

#[test]
fn swagger_is_compared_with_openapi() {
    let old = "swagger: '2.0'\ninfo: {title: Shop, version: '1'}\nconsumes: [application/json]\nproduces: [application/json]\npaths:\n  /a:\n    post:\n      parameters: [{name: b, in: body, required: true, schema: {type: object, properties: {n: {type: integer, maximum: 9}}}}]\n      responses: {'200': {description: x, schema: {type: object, properties: {id: {type: integer}}}}}\n";
    let new = api(
        "  /a: {post: {requestBody: {required: true, content: {application/json: {schema: {type: object, properties: {n: {type: integer, maximum: 9}}}}}}, responses: {'200': {description: x, content: {application/json: {schema: {type: object, properties: {id: {type: string}}}}}}}}}\n",
    );
    check(old, &new, &["! 200 id: integer > string"]);
}
