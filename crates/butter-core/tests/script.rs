//! Running scripts: the API, the sandbox and limits, and scripts written for
//! other script APIs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use butter_core::bru::Document;
use butter_core::collection::read_request;
use butter_core::http::Response;
use butter_core::model::{Body, KeyValue, Method, Request};
use butter_core::script::{
    ErrorKind, Info, Input, Limits, LogLevel, Outcome, Phase, Scope, Script, ScriptRequest,
    TestResult, run, unsupported,
};
use butter_core::vars::{Layer, Source, Variables};
use serde_json::json;

fn request() -> Request {
    Request {
        name: "Create user".into(),
        method: Some(Method::Post),
        url: "{{host}}/users".into(),
        headers: vec![
            KeyValue::new("Accept", "application/json"),
            KeyValue {
                enabled: false,
                ..KeyValue::new("X-Debug", "1")
            },
        ],
        body: Body::Json("{\n  \"name\": \"Ada\",\n  \"age\": 36.0\n}".into()),
        ..Request::default()
    }
}

fn response(status: u16, body: &str) -> Response {
    Response {
        version: "HTTP/1.1".into(),
        status,
        reason: if status == 201 {
            "Created"
        } else {
            "Not Found"
        }
        .into(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Set-Cookie".into(), "a=1".into()),
            ("Set-Cookie".into(), "b=2".into()),
        ],
        body: body.as_bytes().to_vec(),
        encoded_size: body.len(),
        decode_error: None,
    }
}

fn variables() -> Variables {
    let mut vars = Variables::new();
    vars.push(
        Layer::new(Source::Collection)
            .with("host", "https://api.example.test")
            .with("shared", "collection"),
    );
    let mut env = Layer::new(Source::Environment("local".into())).with("shared", "environment");
    env.set("token", "s3cret", true);
    vars.push(env);
    vars.push(Layer::new(Source::Folder(PathBuf::from("users"))).with("area", "users"));
    vars.push(Layer::new(Source::Request).with("page", "1"));
    vars.push(Layer::new(Source::Runtime));
    vars.set_process_env(std::collections::HashMap::from([(
        "CI".to_owned(),
        "true".to_owned(),
    )]));
    vars
}

fn script(source: &str) -> Script {
    Script {
        source: source.into(),
        file: PathBuf::from("/c/create-user.pre.js"),
        line: 1,
    }
}

fn input(phase: Phase, response: Option<&Response>) -> Input<'_> {
    Input {
        phase,
        request: ScriptRequest::new(&request()),
        response: response.map(|r| (r, Duration::from_millis(42))),
        variables: variables(),
        runtime: BTreeMap::new(),
        info: Info {
            collection_name: "Shop".into(),
            collection_dir: PathBuf::from("/c"),
            environment: Some("local".into()),
            iteration: None,
        },
    }
}

fn run_with(scripts: &[Script], input: &Input<'_>) -> Outcome {
    run(
        scripts,
        input,
        Limits::default(),
        &Arc::new(AtomicBool::new(false)),
    )
}

fn pre(source: &str) -> Outcome {
    run_with(&[script(source)], &input(Phase::PreRequest, None))
}

fn post(source: &str) -> Outcome {
    let response = response(201, r#"{"id":7,"items":[{"sku":"a-1"}],"name":"Ada"}"#);
    run_with(
        &[script(source)],
        &input(Phase::PostResponse, Some(&response)),
    )
}

/// Runs a script that must not fail, and its tests must all pass.
fn passes(outcome: &Outcome) {
    assert_eq!(outcome.error, None);
    for test in &outcome.tests {
        assert!(test.passed(), "{}: {:?}", test.name, test.failure);
    }
}

fn logs(outcome: &Outcome) -> Vec<&str> {
    outcome.logs.iter().map(|l| l.text.as_str()).collect()
}

#[test]
fn a_script_that_changes_nothing_leaves_the_request_alone() {
    let outcome = pre("req.getUrl(); req.getBody(); req.getHeaders();");
    passes(&outcome);
    let mut changed = request();
    outcome.request.apply(&mut changed).unwrap();
    assert_eq!(changed, request());
}

#[test]
fn changes_the_request() {
    let outcome = pre(r#"
        req.setUrl(req.getUrl() + "?page=2");
        req.setMethod("put");
        req.setHeader("accept", "text/plain");
        req.setHeader("X-Trace", 1);
        req.body.age = 37;
        req.setTimeout(5000);
        req.setMaxRedirects(2);
    "#);
    passes(&outcome);
    let mut changed = request();
    outcome.request.apply(&mut changed).unwrap();
    assert_eq!(changed.url, "{{host}}/users?page=2");
    assert_eq!(changed.method, Some(Method::Put));
    assert_eq!(
        changed.headers,
        vec![
            KeyValue::new("Accept", "text/plain"),
            KeyValue {
                enabled: false,
                ..KeyValue::new("X-Debug", "1")
            },
            KeyValue::new("X-Trace", "1"),
        ]
    );
    assert_eq!(
        changed.body,
        Body::Json("{\n  \"name\": \"Ada\",\n  \"age\": 37\n}".into())
    );
    assert_eq!(outcome.request.timeout_ms, Some(5000));
    assert_eq!(outcome.request.max_redirects, Some(2));
}

#[test]
fn removes_headers_and_keeps_disabled_ones() {
    let outcome = pre(r#"req.deleteHeader("ACCEPT"); req.setHeader("X-Debug", "2");"#);
    passes(&outcome);
    let mut changed = request();
    outcome.request.apply(&mut changed).unwrap();
    assert_eq!(
        changed.headers,
        vec![
            KeyValue {
                enabled: false,
                ..KeyValue::new("X-Debug", "1")
            },
            KeyValue::new("X-Debug", "2"),
        ]
    );
}

#[test]
fn changes_form_text_and_graphql_bodies() {
    let mut form = request();
    form.body = Body::Form(vec![KeyValue::new("a", "1"), KeyValue::new("b", "2")]);
    let mut input = input(Phase::PreRequest, None);
    input.request = ScriptRequest::new(&form);
    let outcome = run_with(
        &[script(
            "req.body.a = 'x'; delete req.body.b; req.body.c = 3;",
        )],
        &input,
    );
    passes(&outcome);
    outcome.request.apply(&mut form).unwrap();
    assert_eq!(
        form.body,
        Body::Form(vec![KeyValue::new("a", "x"), KeyValue::new("c", "3")])
    );

    let mut text = request();
    text.body = Body::Text("hello".into());
    input.request = ScriptRequest::new(&text);
    let outcome = run_with(&[script("req.setBody(req.getBody() + ' world');")], &input);
    outcome.request.apply(&mut text).unwrap();
    assert_eq!(text.body, Body::Text("hello world".into()));

    let mut graphql = request();
    graphql.body = Body::GraphQl {
        query: "{ me { id } }".into(),
        variables: "{\"a\": 1}".into(),
    };
    input.request = ScriptRequest::new(&graphql);
    let outcome = run_with(&[script("req.body.variables.a = 2;")], &input);
    outcome.request.apply(&mut graphql).unwrap();
    assert_eq!(
        graphql.body,
        Body::GraphQl {
            query: "{ me { id } }".into(),
            variables: "{\n  \"a\": 2\n}".into()
        }
    );

    input.request = ScriptRequest::new(&form);
    let outcome = run_with(&[script("req.setBody('a=1');")], &input);
    let error = outcome.error.unwrap();
    assert_eq!(
        error.message,
        "TypeError: req.body: a form body must be an object of fields"
    );
    assert_eq!(error.location.unwrap().line, 1);
}

#[test]
fn multipart_bodies_cant_be_changed() {
    let mut multipart = request();
    multipart.body = Body::Multipart(vec![]);
    let mut input = input(Phase::PreRequest, None);
    input.request = ScriptRequest::new(&multipart);
    let outcome = run_with(&[script("\nreq.setBody({});")], &input);
    let error = outcome.error.unwrap();
    assert_eq!(
        error.message,
        "TypeError: req.body: a multipart body can't be changed from a script"
    );
    assert_eq!(error.location.unwrap().line, 2);
}

#[test]
fn reads_the_response() {
    let outcome = post(
        r#"
        test("api", () => {
            expect(res.status).to.equal(201);
            expect(res.statusText).to.equal("Created");
            expect(res.headers["content-type"]).to.equal("application/json");
            expect(res.getHeader("Set-Cookie")).to.eql(["a=1", "b=2"]);
            expect(res.body.items[0].sku).to.equal("a-1");
            expect(res.json().id).to.equal(7);
            expect(res.text()).to.include('"id":7');
            expect(res.time).to.equal(42);
            expect(res("items[0].sku")).to.equal("a-1");
            expect(res("missing.path")).to.be.undefined;
            expect(res.getStatus()).to.equal(201);
            expect(res.getBody().name).to.equal("Ada");
            expect(res.getResponseTime()).to.equal(42);
            expect(res.getSize().body).to.equal(res.text().length);
            expect(res).to.have.status(201);
            expect(res).to.have.header("content-type", "application/json");
            expect(res).to.be.success;
            expect(res).to.have.jsonBody("items[0].sku", "a-1");
        });
    "#,
    );
    passes(&outcome);
    assert_eq!(outcome.tests.len(), 1);
}

#[test]
fn there_is_no_response_before_sending() {
    let outcome = pre("res.status");
    assert_eq!(
        outcome.error.unwrap().message,
        "ReferenceError: res is not defined"
    );
}

#[test]
fn reads_and_sets_variables() {
    let outcome = pre(r#"
        test("reads", () => {
            expect(vars.get("shared")).to.equal("environment");
            expect(vars.get("page")).to.equal("1");
            expect(env.get("token")).to.equal("s3cret");
            expect(env.name).to.equal("local");
            expect(bru.getCollectionVar("shared")).to.equal("collection");
            expect(bru.getFolderVar("area")).to.equal("users");
            expect(bru.getRequestVar("page")).to.equal("1");
            expect(vars.has("nothing")).to.be.false;
        });
        vars.set("user", { id: 7, tags: ["a"] });
        vars.set("count", 3);
        test("runtime values keep their type", () => {
            expect(vars.get("user")).to.eql({ id: 7, tags: ["a"] });
            expect(vars.interpolate("{{host}}/users/{{count}}")).to.equal("https://api.example.test/users/3");
            expect(vars.interpolate({ path: "{{user}}" })).to.eql({ path: '{"id":7,"tags":["a"]}' });
        });
        env.set("token", "new");
        env.set("region", "eu", { persist: true });
        pm.collectionVariables.set("shared", "changed");
        vars.unset("count");
    "#);
    passes(&outcome);
    assert_eq!(
        outcome.runtime,
        BTreeMap::from([("user".to_owned(), json!({"id": 7, "tags": ["a"]}))])
    );
    let changes: Vec<_> = outcome
        .changes
        .iter()
        .map(|c| (c.scope, c.name.as_str(), c.value.as_deref(), c.persist))
        .collect();
    assert_eq!(
        changes,
        [
            (Scope::Environment, "token", Some("new"), false),
            (Scope::Environment, "region", Some("eu"), true),
            (Scope::Collection, "shared", Some("changed"), false),
        ]
    );
}

#[test]
fn runtime_variables_carry_over_between_runs() {
    let mut input = input(Phase::PreRequest, None);
    input.runtime.insert("token".into(), json!("abc"));
    let outcome = run_with(
        &[script(
            "vars.set('seen', vars.interpolate('{{token}}')); bru.deleteVar('token');",
        )],
        &input,
    );
    passes(&outcome);
    assert_eq!(
        outcome.runtime,
        BTreeMap::from([("seen".to_owned(), json!("abc"))])
    );
}

#[test]
fn environment_changes_need_an_environment() {
    let mut input = input(Phase::PreRequest, None);
    input.variables = Variables::new();
    input.info.environment = None;
    let outcome = run_with(&[script("bru.setEnvVar('a', 'b');")], &input);
    assert_eq!(
        outcome.error.unwrap().message,
        "can't set `a`: no environment is selected"
    );
}

#[test]
fn logs_with_levels() {
    let outcome = pre(r#"
        console.log("text", 1, true, null, undefined);
        console.warn({ a: [1, 2] });
        console.error(new TypeError("bad"));
        console.info([1, "x"]);
        console.debug(new Map([["k", 1]]));
    "#);
    passes(&outcome);
    let levels: Vec<_> = outcome.logs.iter().map(|l| l.level).collect();
    assert_eq!(
        levels,
        [
            LogLevel::Log,
            LogLevel::Warn,
            LogLevel::Error,
            LogLevel::Info,
            LogLevel::Debug
        ]
    );
    assert_eq!(
        logs(&outcome),
        [
            "text 1 true null undefined",
            "{\n  \"a\": [\n    1,\n    2\n  ]\n}",
            "TypeError: bad",
            "[\n  1,\n  \"x\"\n]",
            "Map(1) { 'k' => 1 }",
        ]
    );
}

#[test]
fn keeps_a_bounded_number_of_logs() {
    let outcome = pre("for (let i = 0; i < 5000; i++) console.log(i);");
    assert_eq!(outcome.logs.len(), 1001);
    assert!(outcome.logs[1000].text.contains("left out"));
}

#[test]
fn reports_tests_in_order_with_failures() {
    let outcome = post(
        "test('first', () => {});\n\
         test('second', () => {\n\
           expect(res.status).to.equal(200);\n\
         });\n\
         test('third', async () => { await null; expect(1).to.be.above(2); });\n\
         test('fourth', (done) => setTimeout(done, 5));\n\
         test('fifth', () => { throw new RangeError('nope'); });",
    );
    assert_eq!(outcome.error, None);
    let names: Vec<_> = outcome.tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["first", "second", "third", "fourth", "fifth"]);
    let passed: Vec<_> = outcome.tests.iter().map(TestResult::passed).collect();
    assert_eq!(passed, [true, false, false, true, false]);

    let second = outcome.tests[1].failure.as_ref().unwrap();
    assert_eq!(second.message, "expected 201 to equal 200");
    assert_eq!(second.expected.as_deref(), Some("200"));
    assert_eq!(second.actual.as_deref(), Some("201"));
    assert_eq!(second.location.as_ref().unwrap().line, 3);
    assert_eq!(
        second.location.as_ref().unwrap().file,
        Path::new("/c/create-user.pre.js")
    );

    let third = outcome.tests[2].failure.as_ref().unwrap();
    assert_eq!(third.message, "expected 1 to be above 2");
    assert_eq!(third.location.as_ref().unwrap().line, 5);
    assert_eq!(
        outcome.tests[4].failure.as_ref().unwrap().message,
        "RangeError: nope"
    );
}

#[test]
fn skip_leaves_a_test_with_a_reason() {
    let outcome = post(
        "test('runs', () => {});\n\
         test('why', () => { skip('only on Staging'); throw new Error('not reached'); });\n\
         test('no reason', () => skip());\n\
         test('waits', async () => { await null; skip(42); });\n\
         test('calls back', (done) => { skip('later'); done(); });\n\
         test.skip('left out', () => { throw 1; });\n\
         pm.test.skip('left out too', () => { throw 1; });\n\
         test('fails first', () => { expect(1).to.equal(2); skip('too late'); });\n\
         test('last', () => {});",
    );
    assert_eq!(outcome.error, None);
    let skipped: Vec<(&str, Option<&str>)> = outcome
        .tests
        .iter()
        .map(|t| (t.name.as_str(), t.skipped.as_deref()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("runs", None),
            ("why", Some("only on Staging")),
            ("no reason", Some("")),
            ("waits", Some("42")),
            ("calls back", Some("later")),
            ("left out", Some("")),
            ("left out too", Some("")),
            ("fails first", None),
            ("last", None),
        ]
    );
    for test in outcome.tests.iter().filter(|t| t.skipped()) {
        assert!(!test.passed() && !test.failed(), "{}", test.name);
    }
    assert!(outcome.tests[7].failed());
    assert_eq!(
        outcome.tests[1].skipped_text().unwrap(),
        "skipped: only on Staging"
    );
    assert_eq!(outcome.tests[2].skipped_text().unwrap(), "skipped");
}

#[test]
fn skip_outside_a_test_is_an_error() {
    let outcome = pre("skip('everything');");
    let error = outcome.error.unwrap();
    assert_eq!(error.message, "skip() only works inside a test");
    assert_eq!(error.location.unwrap().line, 1);
    // A script's own `skip` still works.
    passes(&pre(
        "const skip = (n) => n + 1; if (skip(1) !== 2) throw 1;",
    ));
}

#[test]
fn a_test_that_never_finishes_fails() {
    let outcome = pre("test('waits', () => new Promise(() => {}));");
    assert_eq!(outcome.error, None);
    assert_eq!(
        outcome.tests[0].failure.as_ref().unwrap().message,
        "the test waits for a promise that never settles"
    );
}

#[test]
fn expect_checks_that_pass() {
    let outcome = pre(r#"
        const checks = [
          () => expect(1).to.equal(1),
          () => expect(NaN).to.equal(NaN),
          () => expect({ a: [1, { b: 2 }] }).to.eql({ a: [1, { b: 2 }] }),
          () => expect({ a: 1 }).to.deep.equal({ a: 1 }),
          () => expect(1).to.not.equal(2),
          () => expect("abc").to.include("b"),
          () => expect([1, 2]).to.include(2),
          () => expect([{ a: 1 }]).to.deep.include({ a: 1 }),
          () => expect({ a: 1, b: 2 }).to.include({ a: 1 }),
          () => expect("abc").to.match(/^a/),
          () => expect("abc").to.have.string("bc"),
          () => expect("x").to.be.a("string"),
          () => expect([]).to.be.an("array").that.is.empty,
          () => expect(null).to.be.null,
          () => expect(undefined).to.be.undefined,
          () => expect(true).to.be.true,
          () => expect(1).to.be.ok,
          () => expect(0).to.exist,
          () => expect(3).to.be.above(2).and.below(4),
          () => expect(3).to.be.at.least(3).and.at.most(3),
          () => expect(3).to.be.within(1, 5),
          () => expect(1.001).to.be.closeTo(1, 0.01),
          () => expect([1, 2, 3]).to.have.lengthOf(3),
          () => expect([1, 2, 3]).to.have.length(3),
          () => expect("abcd").to.have.length.above(3),
          () => expect({ a: { b: 1 } }).to.have.property("a").that.has.property("b", 1),
          () => expect({ a: { b: [1] } }).to.have.nested.property("a.b[0]", 1),
          () => expect({ a: [1] }).to.have.deep.property("a", [1]),
          () => expect({ a: 1 }).to.have.own.property("a"),
          () => expect({ a: 1, b: 2 }).to.have.keys("a", "b"),
          () => expect({ a: 1, b: 2 }).to.have.any.keys("a", "z"),
          () => expect({ a: 1, b: 2 }).to.include.keys("a"),
          () => expect([1, 2]).to.have.members([2, 1]),
          () => expect([1, 2, 3]).to.include.members([3]),
          () => expect(2).to.be.oneOf([1, 2]),
          () => expect(new Date(0)).to.be.instanceOf(Date),
          () => expect(4).to.satisfy((n) => n % 2 === 0),
          () => expect(() => { throw new TypeError("bad thing"); }).to.throw(TypeError, "bad"),
          () => expect(() => {}).to.not.throw(),
          () => expect(new Set([1])).to.include(1),
        ];
        checks.forEach((check, i) => test(String(i), check));
    "#);
    passes(&outcome);
    assert_eq!(outcome.tests.len(), 40);
}

#[test]
fn expect_checks_that_fail_say_why() {
    let outcome = post(
        r#"
        const checks = [
          () => expect({ a: 1 }).to.eql({ a: 2 }),
          () => expect("abc").to.include("z"),
          () => expect([1, 2]).to.have.lengthOf(3),
          () => expect({}).to.have.property("id"),
          () => expect(1).to.not.equal(1),
          () => expect(1, "status check").to.equal(2),
          () => expect(1).to.be.a("string"),
          () => expect(res).to.have.status(404),
          () => expect(1).to.be.tru,
          () => expect("abc").to.have.length.below(2),
          () => expect.fail("no"),
        ];
        checks.forEach((check, i) => test(String(i), check));
    "#,
    );
    assert_eq!(outcome.error, None);
    let messages: Vec<_> = outcome
        .tests
        .iter()
        .map(|t| t.failure.as_ref().expect("fails").message.as_str())
        .collect();
    assert_eq!(
        messages,
        [
            "expected { a: 1 } to deeply equal { a: 2 }",
            "expected 'abc' to include 'z'",
            "expected [ 1, 2 ] to have a length of 3 (it is 2)",
            "expected {} to have property 'id'",
            "expected 1 to not equal 1",
            "status check: expected 1 to equal 2",
            "expected 1 to be a string",
            "expected response 201 Created to have status 404",
            "TypeError: expect(…).tru isn't a check Butter knows",
            "expected 'abc' to have a length below 2 (it is 3)",
            "no",
        ]
    );
    let first = outcome.tests[0].failure.as_ref().unwrap();
    assert_eq!(first.expected.as_deref(), Some("{ a: 2 }"));
    assert_eq!(first.actual.as_deref(), Some("{ a: 1 }"));
}

#[test]
fn errors_point_at_the_line() {
    let outcome = pre("const a = 1;\n\nundefinedFunction();");
    let error = outcome.error.unwrap();
    assert_eq!(error.kind, ErrorKind::Thrown);
    assert_eq!(
        error.message,
        "ReferenceError: undefinedFunction is not defined"
    );
    assert_eq!(error.location.as_ref().unwrap().line, 3);
    assert_eq!(
        error.to_string(),
        "/c/create-user.pre.js:3: ReferenceError: undefinedFunction is not defined"
    );

    let outcome = pre("const a = 1;\nconst b = ;");
    let error = outcome.error.unwrap();
    assert!(
        error.message.starts_with("SyntaxError: "),
        "{}",
        error.message
    );
    assert_eq!(error.location.unwrap().line, 2);

    let outcome = pre("throw { code: 1 };");
    assert_eq!(
        outcome.error.unwrap().message,
        r#"the script threw {"code":1}"#
    );
}

#[test]
fn scripts_run_in_order_and_stop_at_a_failure() {
    let scripts = [
        Script {
            source: "vars.set('order', ['collection']);".into(),
            file: PathBuf::from("/c/collection.pre.js"),
            line: 1,
        },
        Script {
            source:
                "vars.set('order', [...vars.get('order'), 'folder']);\nthrow new Error('stop');"
                    .into(),
            file: PathBuf::from("/c/users/folder.pre.js"),
            line: 1,
        },
        Script {
            source: "vars.set('order', [...vars.get('order'), 'request']);".into(),
            file: PathBuf::from("/c/users/create-user.pre.js"),
            line: 1,
        },
    ];
    let outcome = run_with(&scripts, &input(Phase::PreRequest, None));
    assert_eq!(outcome.runtime["order"], json!(["collection", "folder"]));
    let error = outcome.error.unwrap();
    assert_eq!(error.message, "stop");
    assert_eq!(
        error.location.unwrap(),
        butter_core::script::Location {
            file: PathBuf::from("/c/users/folder.pre.js"),
            line: 2
        }
    );
}

#[test]
fn awaits_promises_and_timers() {
    let outcome = pre(r#"
        const order = [];
        setTimeout(() => order.push("late"), 20);
        const id = setTimeout(() => order.push("never"), 1);
        clearTimeout(id);
        setTimeout(() => order.push("early"), 1);
        await bru.sleep(30);
        order.push(await Promise.resolve("awaited"));
        let ticks = 0;
        const interval = setInterval(() => { if (++ticks === 3) clearInterval(interval); }, 1);
        vars.set("order", order);
        vars.set("encoded", btoa("user:pässword"));
        vars.set("decoded", atob("dXNlcjpwYXNz"));
    "#);
    passes(&outcome);
    assert_eq!(
        outcome.runtime["order"],
        json!(["early", "late", "awaited"])
    );
    assert_eq!(outcome.runtime["encoded"], json!("dXNlcjpw5HNzd29yZA=="));
    assert_eq!(outcome.runtime["decoded"], json!("user:pass"));
}

#[test]
fn a_promise_that_never_settles_is_an_error() {
    let outcome = pre("await new Promise(() => {});");
    assert_eq!(
        outcome.error.unwrap().message,
        "the script waits for a promise that never settles"
    );
}

#[test]
fn the_sandbox_has_no_files_network_or_modules() {
    for (source, message) in [
        (
            "require('fs')",
            "require('fs') isn't supported: Butter scripts can't load modules",
        ),
        (
            "fetch('https://example.test')",
            "ReferenceError: fetch is not defined",
        ),
        (
            "std.open('/etc/passwd')",
            "ReferenceError: std is not defined",
        ),
        ("os.exec(['ls'])", "ReferenceError: os is not defined"),
        (
            "XMLHttpRequest",
            "ReferenceError: XMLHttpRequest is not defined",
        ),
    ] {
        assert_eq!(pre(source).error.unwrap().message, message, "{source}");
    }
    let error = pre("await import('fs');").error.unwrap();
    assert!(error.message.contains("fs"), "{}", error.message);
}

#[test]
fn a_runaway_loop_is_stopped() {
    let limits = Limits {
        time: Duration::from_millis(200),
        ..Limits::default()
    };
    let started = Instant::now();
    let outcome = run(
        &[script("while (true) {}")],
        &input(Phase::PreRequest, None),
        limits,
        &Arc::new(AtomicBool::new(false)),
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    let error = outcome.error.unwrap();
    assert_eq!(error.kind, ErrorKind::TimedOut);
    assert_eq!(
        error.message,
        "the script took longer than 0.2 s and was stopped"
    );

    // Catching the interruption doesn't keep a script going, nor does waiting.
    for source in [
        "try { while (true) {} } catch (e) {} while (true) {}",
        "await bru.sleep(60000);",
    ] {
        let outcome = run(
            &[script(source)],
            &input(Phase::PreRequest, None),
            limits,
            &Arc::new(AtomicBool::new(false)),
        );
        assert_eq!(outcome.error.unwrap().kind, ErrorKind::TimedOut, "{source}");
    }
}

#[test]
fn a_run_can_be_cancelled() {
    let cancelled_after = |delay: Duration| {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let stopped = std::thread::spawn(move || {
            std::thread::sleep(delay);
            flag.store(true, Ordering::Relaxed);
            Instant::now()
        });
        let outcome = run(
            &[script("console.log('started'); await bru.sleep(60000);")],
            &input(Phase::PreRequest, None),
            Limits::default(),
            &cancel,
        );
        let took = stopped.join().unwrap().elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert_eq!(outcome.error.as_ref().unwrap().kind, ErrorKind::Cancelled);
        logs(&outcome) == ["started"]
    };
    // On a busy computer the script may not have started when it is cancelled:
    // it then gets longer.
    let started = [50, 500, 5000]
        .into_iter()
        .any(|delay| cancelled_after(Duration::from_millis(delay)));
    assert!(started);
}

#[test]
fn memory_and_recursion_are_capped() {
    let limits = Limits {
        memory: 32 << 20,
        ..Limits::default()
    };
    for source in [
        "const big = 'x'.repeat(64 << 20);",
        "const a = [];\nwhile (true) a.push(new Array(4096).fill(a.length));",
    ] {
        let outcome = run(
            &[script(source)],
            &input(Phase::PreRequest, None),
            limits,
            &Arc::new(AtomicBool::new(false)),
        );
        let error = outcome.error.unwrap();
        assert!(
            error.kind == ErrorKind::OutOfMemory
                || error.message.contains("more than 32 MiB of memory"),
            "{source}: {error}"
        );
    }
    let error = run(
        &[script("const big = 'x'.repeat(64 << 20);")],
        &input(Phase::PreRequest, None),
        limits,
        &Arc::new(AtomicBool::new(false)),
    )
    .error
    .unwrap();
    assert_eq!(error.kind, ErrorKind::OutOfMemory);
    assert_eq!(
        error.message,
        "the script used more than 32 MiB of memory and was stopped"
    );
    assert_eq!(error.location.unwrap().line, 1);
    assert_eq!(
        pre("throw null;").error.unwrap().message,
        "the script stopped with null instead of an error; this also happens when a script uses more than 256 MiB of memory"
    );

    let error = pre("function f() { return f(); }\nf();").error.unwrap();
    assert_eq!(
        error.message,
        "RangeError: Maximum call stack size exceeded"
    );
}

#[test]
fn runs_bru_scripts_unchanged() {
    let path = Path::new("tests/fixtures/scripts/create-order.bru");
    let text = std::fs::read_to_string(path).unwrap();
    let request = read_request(path, &text).unwrap();
    let document = Document::parse(&text).unwrap();
    let block = |name: &str, source: &Option<String>| Script {
        source: source.clone().unwrap(),
        file: path.to_owned(),
        line: document.block_line(name).unwrap(),
    };

    let mut vars = variables();
    vars.layer_mut(&Source::Environment("local".into()))
        .unwrap()
        .set("defaultQuantity", "3", false);
    let mut input = Input {
        phase: Phase::PreRequest,
        request: ScriptRequest::new(&request),
        response: None,
        variables: vars,
        runtime: BTreeMap::new(),
        info: Info::default(),
    };
    let outcome = run_with(
        &[block("script:pre-request", &request.script_pre_request)],
        &input,
    );
    passes(&outcome);
    let mut sent = request.clone();
    outcome.request.apply(&mut sent).unwrap();
    assert_eq!(
        sent.body,
        Body::Json("{\n  \"item\": \"tea\",\n  \"quantity\": 3\n}".into())
    );
    assert_eq!(
        sent.headers.last().unwrap(),
        &KeyValue::new("X-Request-Id", "first")
    );

    let created = response(201, r#"{"id":"o-1","quantity":3}"#);
    input.phase = Phase::PostResponse;
    input.response = Some((&created, Duration::from_millis(5)));
    let outcome = run_with(
        &[block("script:post-response", &request.script_post_response)],
        &input,
    );
    passes(&outcome);
    assert_eq!(outcome.runtime["orderId"], json!("o-1"));

    input.phase = Phase::Tests;
    let outcome = run_with(&[block("tests", &request.tests)], &input);
    passes(&outcome);
    assert_eq!(outcome.tests.len(), 2);

    // A failure points at the line in the .bru file.
    let missing = response(404, r#"{"error":"no"}"#);
    input.phase = Phase::PostResponse;
    input.response = Some((&missing, Duration::from_millis(5)));
    let outcome = run_with(
        &[block("script:post-response", &request.script_post_response)],
        &input,
    );
    let error = outcome.error.unwrap();
    assert_eq!(error.message, "order not created");
    assert_eq!(error.location.unwrap().line, 34);
    assert_eq!(
        text.lines().nth(33).unwrap().trim(),
        r#"throw new Error("order not created");"#
    );

    input.phase = Phase::Tests;
    let outcome = run_with(&[block("tests", &request.tests)], &input);
    let failure = outcome.tests[0].failure.as_ref().unwrap();
    assert_eq!(failure.message, "expected 404 to equal 201");
    assert_eq!(failure.location.as_ref().unwrap().line, 40);
    assert_eq!(
        text.lines().nth(39).unwrap().trim(),
        "expect(res.getStatus()).to.equal(201);"
    );
}

#[test]
fn bru_runner_controls_and_names() {
    let outcome = pre(r#"
        test("names", () => {
            expect(bru.cwd()).to.equal("/c");
            expect(bru.getCollectionName()).to.equal("Shop");
            expect(bru.getEnvName()).to.equal("local");
            expect(req.getName()).to.equal("Create user");
            expect(bru.interpolate("{{host}}")).to.equal("https://api.example.test");
            expect(bru.getProcessEnv("CI")).to.equal("true");
        });
        bru.runner.skipRequest();
        bru.setNextRequest("List orders");
    "#);
    passes(&outcome);
    assert!(outcome.control.skip_request);
    assert_eq!(outcome.control.next_request.as_deref(), Some("List orders"));
    assert!(!outcome.control.stop);
    assert!(pre("bru.runner.stopExecution();").control.stop);
    assert!(pre("pm.execution.setNextRequest(null);").control.stop);
}

#[test]
fn what_butter_cant_do_is_said() {
    for (source, message) in [
        (
            "await bru.sendRequest({ url: 'x' });",
            "bru.sendRequest isn't supported in Butter scripts",
        ),
        (
            "pm.sendRequest('x', () => {});",
            "pm.sendRequest isn't supported in Butter scripts",
        ),
        (
            "pm.request.url.query.get('a');",
            "pm.request.url.query isn't supported in Butter scripts",
        ),
        (
            "bru.notAThing();",
            "TypeError: bru.notAThing isn't available in Butter scripts",
        ),
        (
            "req.getExecutionMode();",
            "TypeError: req.getExecutionMode isn't available in Butter scripts",
        ),
        ("res('..items');", "ReferenceError: res is not defined"),
    ] {
        assert_eq!(pre(source).error.unwrap().message, message, "{source}");
    }
    assert_eq!(
        post("res('..items');").error.unwrap().message,
        r#""..items" uses query syntax Butter doesn't support; use a path such as "items[0].id""#
    );
}

#[test]
fn runs_scripts_kept_from_imported_collections() {
    let outcome = post(
        r#"
        pm.test("status", function () {
            pm.response.to.have.status(201);
            pm.response.to.be.success;
            pm.response.to.not.be.error;
            pm.expect(pm.response.code).to.eql(201);
            pm.expect(pm.response.json().id).to.equal(7);
            pm.expect(pm.response.headers.get("content-type")).to.include("json");
            pm.expect(pm.response.responseTime).to.be.below(1000);
            pm.expect(pm.info.requestName).to.equal("Create user");
            pm.expect(pm.info.eventName).to.equal("test");
            pm.expect(pm.request.url.toString()).to.equal("{{host}}/users");
            pm.expect(pm.request.url.getPath()).to.equal("/users");
            pm.expect(pm.request.method).to.equal("POST");
            pm.expect(pm.request.body.mode).to.equal("raw");
            pm.expect(pm.environment.get("token")).to.equal("s3cret");
            pm.expect(pm.variables.replaceIn("{{page}}")).to.equal("1");
        });
        pm.environment.set("lastId", pm.response.json().id);
        pm.globals.set("seen", true);
        insomnia.test("workspace script names", () => {
            insomnia.expect(insomnia.response.code).to.equal(201);
            insomnia.expect(insomnia.baseEnvironment.get("host")).to.equal("https://api.example.test");
        });
        tests["legacy check"] = responseCode.code === 201;
        tests["legacy failure"] = responseBody.includes("missing");
        postman.setEnvironmentVariable("legacy", "yes");
    "#,
    );
    assert_eq!(outcome.error, None);
    let results: Vec<_> = outcome
        .tests
        .iter()
        .map(|t| (t.name.as_str(), t.passed()))
        .collect();
    assert_eq!(
        results,
        [
            ("status", true),
            ("workspace script names", true),
            ("legacy check", true),
            ("legacy failure", false)
        ]
    );
    assert_eq!(outcome.runtime["seen"], json!(true));
    let changes: Vec<_> = outcome
        .changes
        .iter()
        .map(|c| (c.name.as_str(), c.value.as_deref()))
        .collect();
    assert_eq!(changes, [("lastId", Some("7")), ("legacy", Some("yes"))]);

    let outcome = pre(r#"
        pm.request.headers.add({ key: "X-Signature", value: "abc" });
        pm.request.headers.upsert("Accept: text/plain");
        pm.request.headers.remove("X-Missing");
        pm.request.body.update('{"name":"Grace"}');
    "#);
    passes(&outcome);
    let mut sent = request();
    outcome.request.apply(&mut sent).unwrap();
    assert_eq!(sent.headers[0], KeyValue::new("Accept", "text/plain"));
    assert_eq!(sent.headers[2], KeyValue::new("X-Signature", "abc"));
    assert_eq!(sent.body, Body::Json(r#"{"name":"Grace"}"#.into()));
}

#[test]
fn finds_what_scripts_use_that_butter_cant_do() {
    let source = r#"
        const lodash = require("lodash");
        pm.sendRequest("https://example.test", () => {});
        insomnia.sendRequest("x");
        bru.sendRequestLater();
        my.pm.cookies;
        pm.vault.get("x");
    "#;
    assert_eq!(
        unsupported(source),
        [
            "pm.sendRequest",
            "insomnia.sendRequest",
            "pm.vault",
            "require"
        ]
    );
    assert_eq!(
        unsupported("pm.test('a', () => pm.expect(1).to.equal(1));"),
        Vec::<String>::new()
    );
}
