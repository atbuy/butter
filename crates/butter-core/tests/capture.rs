//! Reading values out of responses.

use butter_core::capture::{CaptureError, evaluate};
use butter_core::http::Response;

fn response(body: &str) -> Response {
    Response {
        version: "HTTP/1.1".into(),
        status: 201,
        reason: "Created".into(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("X-Request-Id".into(), "abc-123".into()),
        ],
        body: body.as_bytes().to_vec(),
        encoded_size: body.len(),
        decode_error: None,
    }
}

#[test]
fn reads_json_paths() {
    let r = response(
        r#"{"token":"t0k","user":{"id":7,"tags":["a","b"]},"odd key":{"x":true},"n":null}"#,
    );
    assert_eq!(evaluate("res.body.token", &r).unwrap(), "t0k");
    assert_eq!(evaluate("res.body.user.id", &r).unwrap(), "7");
    assert_eq!(evaluate("res.body.user.tags[1]", &r).unwrap(), "b");
    assert_eq!(evaluate("res.body.user.tags", &r).unwrap(), r#"["a","b"]"#);
    assert_eq!(evaluate(r#"res.body["odd key"].x"#, &r).unwrap(), "true");
    assert_eq!(evaluate("res.body['odd key']['x']", &r).unwrap(), "true");
    assert_eq!(evaluate("res.body.n", &r).unwrap(), "null");
    assert_eq!(
        evaluate(" res.body ", &r).unwrap(),
        r.body.iter().map(|&b| b as char).collect::<String>()
    );
}

#[test]
fn reads_status_and_headers() {
    let r = response("{}");
    assert_eq!(evaluate("res.status", &r).unwrap(), "201");
    assert_eq!(evaluate("res.headers.x-request-id", &r).unwrap(), "abc-123");
    assert_eq!(
        evaluate(r#"res.headers["Content-Type"]"#, &r).unwrap(),
        "application/json"
    );
}

#[test]
fn explains_what_it_cannot_read() {
    let r = response(r#"{"items":[]}"#);
    assert_eq!(
        evaluate("res.body.items[0]", &r),
        Err(CaptureError::NotFound("res.body.items[0]".into()))
    );
    assert_eq!(
        evaluate("res.headers.missing", &r),
        Err(CaptureError::NotFound("res.headers.missing".into()))
    );
    assert_eq!(
        evaluate("res.body.a", &response("plain text")),
        Err(CaptureError::NotJson)
    );
    for expr in [
        "res.body.items.length + 1",
        "res.getBody()",
        "bru.getVar('x')",
        "res.body[",
        "res.headers",
    ] {
        let err = evaluate(expr, &r).unwrap_err();
        assert_eq!(err, CaptureError::Unsupported(expr.into()));
        assert!(err.to_string().contains("can't be evaluated yet"), "{err}");
    }
}

#[test]
fn post_response_variables_come_from_every_level_in_order() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/collections/shop-butter");
    let collection = butter_core::collection::Collection::open(&root).unwrap();
    let requests = collection.requests();
    let (folders, entry) = requests
        .iter()
        .find(|(_, e)| e.request.name == "Log in")
        .unwrap();
    let mut request = entry.request.clone();
    for (name, from) in [
        ("missing", "res.body.nope"),
        ("", "res.status"),
        ("status", "res.status"),
    ] {
        request
            .vars_post_response
            .push(butter_core::model::KeyValue {
                name: name.into(),
                value: from.into(),
                enabled: true,
            });
    }
    request
        .vars_post_response
        .push(butter_core::model::KeyValue {
            name: "off".into(),
            value: "res.status".into(),
            enabled: false,
        });

    let captured = butter_core::capture::post_response(
        &collection,
        folders,
        &request,
        &response(r#"{"token":"t0k"}"#),
    );
    assert_eq!(
        captured.values,
        [
            ("token".to_owned(), "t0k".to_owned()),
            ("status".to_owned(), "201".to_owned())
        ]
    );
    assert_eq!(captured.warnings.len(), 1);
    assert!(
        captured.warnings[0].starts_with("`missing` was not set: "),
        "{:?}",
        captured.warnings
    );
}
