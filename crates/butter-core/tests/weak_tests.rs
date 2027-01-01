//! Finding tests that can't fail, by running them on changed responses.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::http::Response;
use butter_core::model::Request;
use butter_core::prepare::Reach;
use butter_core::script::Limits;
use butter_core::secrets::{MemoryStore, SecretStore as _};
use butter_core::sending::{Memory, PythonAccess, Send};
use butter_core::weak_tests::{BUDGET, Examined, examine};

const ORDER: &str = r#"{
  "id": 1043, "status": "open", "total": 29, "paid": false, "note": null,
  "created": "2026-01-02", "updated": "2026-01-03",
  "items": [{"sku": "a", "price": 12.5, "quantity": 2}, {"sku": "b", "price": 4, "quantity": 1}],
  "customer": {"name": "Ada", "home address": "x"}
}"#;

struct Shop {
    dir: tempfile::TempDir,
    status: u16,
    body: String,
}

impl Shop {
    /// A request with these assertions, as `check` and `expect`, and script.
    fn new(body: &str, assertions: &[(&str, &str)], tests: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let shop = Self {
            dir,
            status: 201,
            body: body.to_owned(),
        };
        shop.write("collection.butter", "format = 1\nname = \"Shop\"\n");
        shop.write(
            "environments/local.butter",
            "vars = [\n  { name = \"limit\", value = \"100\" },\n]\nsecrets = [\"key\"]\n",
        );
        let list: Vec<String> = assertions
            .iter()
            .map(|(check, expect)| format!("  {{ check = {check:?}, expect = {expect:?} }},\n"))
            .collect();
        let list = list.concat();
        shop.write(
            "a.butter",
            &format!("method = \"GET\"\nurl = \"http://x.test\"\nassertions = [\n{list}]\n"),
        );
        if !tests.is_empty() {
            shop.write("a.test.js", tests);
        }
        shop
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn examine(&self) -> Examined {
        self.examine_within(BUDGET)
    }

    fn examine_within(&self, budget: Duration) -> Examined {
        let collection = Collection::open(self.dir.path()).unwrap();
        assert!(collection.problems.is_empty(), "{:?}", collection.problems);
        let (folders, entry) = collection.requests().remove(0);
        let secrets = MemoryStore::new();
        secrets.set("local", "key", "s3cret").unwrap();
        let response = Response {
            version: "HTTP/1.1".into(),
            status: self.status,
            reason: String::new(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Total".into(), "2".into()),
            ],
            body: self.body.clone().into(),
            encoded_size: self.body.len(),
            decode_error: None,
        };
        examine(
            &Send {
                collection: &collection,
                folders: &folders,
                path: Path::new("a.butter"),
                request: &entry.request,
                environment: collection.environment("local"),
                secrets: &secrets,
                overrides: None,
                limits: Limits::default(),
                cancel: &Arc::new(AtomicBool::new(false)),
                iteration: None,
                python: PythonAccess::Undecided,
                reach: Reach::Everything,
            },
            &Request::default(),
            &response,
            Duration::from_millis(80),
            &Memory::new(),
            budget,
        )
    }
}

fn weak(examined: &Examined) -> Vec<&str> {
    examined.weak.iter().map(|w| w.name.as_str()).collect()
}

#[test]
fn good_checks_are_never_called_weak() {
    let assertions = [
        ("res.status", "eq 201"),
        ("res.status", "neq 500"),
        ("res.status", "lt 400"),
        ("res.status", "in [200, 201]"),
        ("res.status", "between 200, 299"),
        ("res.responseTime", "lt 500"),
        ("res.headers.content-type", "startsWith application/json"),
        ("res.headers.content-type", "contains json"),
        ("res.headers.x-total", "eq 2"),
        ("res.headers.x-total", "isDefined"),
        ("res.headers.x-powered-by", "isUndefined"),
        ("res.body", "isJson"),
        ("res.body.id", "isNumber"),
        ("res.body.id", "isDefined"),
        ("res.body.id", "gt 0"),
        ("res.body.id", "neq 0"),
        ("res.body.total", "eq 29"),
        ("res.body.total", "lte {{limit}}"),
        ("res.body.total", "between 1, 1000000"),
        ("res.body.status", "in [\"open\", \"paid\"]"),
        ("res.body.status", "notIn [\"failed\"]"),
        ("res.body.status", "matches ^[a-z]+$"),
        ("res.body.status", "isString"),
        ("res.body.status", "isNotEmpty"),
        ("res.body.status", "length 4"),
        ("res.body.paid", "isBoolean"),
        ("res.body.paid", "isFalsy"),
        ("res.body.note", "isNull"),
        ("res.body.password", "isUndefined"),
        ("res.body.customer.password", "isUndefined"),
        ("res.body.items", "isArray"),
        ("res.body.items", "isNotEmpty"),
        ("res.body.items.length", "between 1, 20"),
        ("res.body.items.length", "lte 20"),
        ("res.body.items[0].price", "gt 0"),
        ("res.body.items[1].sku", "eq b"),
        ("res.body.customer[\"home address\"]", "eq x"),
    ];
    // Some that hold may still fail here only for one kind of value.
    let tests = r#"
test("the total is the sum of the items", () => {
  const sum = res.body.items.reduce((all, item) => all + item.price * item.quantity, 0);
  expect(res.body.total).to.be.closeTo(sum, 0.001);
});
test("every item has a price", () => {
  expect(res.body.items).to.be.an("array").that.is.not.empty;
  for (const item of res.body.items) expect(item.price).to.be.above(0);
});
test("the id is a whole number", () => expect(res.body.id % 1).to.equal(0));
test("it was created before it was changed", () => expect(res.body.created <= res.body.updated).to.equal(true));
test("no private fields", () => {
  expect(res.body).to.not.have.property("password_hash");
  expect(JSON.stringify(res.body)).to.not.include("secret_token");
});
test("no more than asked for", () => expect(res.body.items.length).to.be.at.most(100));
test("every item is there once", () => {
  const all = res.body.items.map(i => i.sku);
  expect(new Set(all).size).to.equal(all.length);
});
test("items are in order", () => {
  const all = res.body.items.map(i => i.sku);
  expect(all).to.eql([...all].sort());
});
test("it is quick", () => expect(res.responseTime).to.be.below(1000));
if (res.status === 201) test("only for a new one", () => expect(res.body.status).to.equal("open"));
for (const item of res.body.items) test(`${item.sku} has a price`, () => expect(item.price).to.be.a("number"));
"#;
    let examined = Shop::new(ORDER, &assertions, tests).examine();
    assert_eq!(examined.failing, 0, "{examined:?}");
    assert_eq!(examined.checks, assertions.len() + 12);
    assert_eq!(weak(&examined), [""; 0]);
    assert!(examined.notes.is_empty(), "{:?}", examined.notes);
    assert_eq!(examined.assertions().len(), 1);
    assert!(examined.assertions()[0].passed);
}

#[test]
fn checks_that_cannot_fail_are_found() {
    let assertions = [
        ("res.status", "eq 201"),
        ("res.status", "gt 0"),
        ("res.status", "isDefined"),
        ("res.responseTime", "gte 0"),
    ];
    let tests = r#"
test("nothing in it", () => {});
test("a constant", () => expect(1).to.equal(1));
test("the response is there", () => expect(res).to.exist);
test("caught", () => { try { expect(res.body.id).to.equal(1043); } catch (e) {} });
test("not awaited", () => { [].forEach(() => expect(res.body.id).to.equal(5)); });
test("good", () => expect(res.body.id).to.equal(1043));
"#;
    let shop = Shop::new(ORDER, &assertions, tests);
    let examined = shop.examine();
    assert_eq!(
        weak(&examined),
        [
            "res.status gt 0",
            "res.status isDefined",
            "res.responseTime gte 0",
            "nothing in it",
            "a constant",
            "the response is there",
            "caught",
            "not awaited",
        ]
    );
    let location = examined.weak[0].location.as_ref().unwrap();
    assert_eq!(
        (location.file.to_str(), location.line),
        (Some("a.butter"), 5)
    );
    let results = examined.assertions();
    assert_eq!(results[0].label(), "“res.status gt 0” can fail");
    assert!(results.iter().all(|r| !r.passed));
}

#[test]
fn changes_nothing_notices_are_listed() {
    let shop = Shop::new(
        r#"{"id": 7, "total": 5, "tags": ["a"], "odd key": 1}"#,
        &[
            ("res.status", "lt 300"),
            ("res.body.id", "isDefined"),
            ("res.body.total", "gt 0"),
        ],
        "",
    );
    let examined = shop.examine();
    // Fields come in the order of the body, or of their names.
    let mut found = examined.unnoticed.clone();
    found[1..].sort();
    assert_eq!(
        found,
        [
            "the status is 204",
            "res.body.id has another type",
            "res.body.tags is missing",
            "res.body.tags[*] has another type",
            "res.body.total has another type",
            "res.body[\"odd key\"] is missing",
        ]
    );
    let gaps = examined.gaps().unwrap();
    assert!(gaps.starts_with("no test notices when the status is 204, or res.body.id has"));
    let blind = Shop::new("{}", &[("res.body", "isJson")], "").examine();
    assert_eq!(blind.unnoticed, ["the status is 500"]);
}

#[test]
fn failing_and_missing_checks_are_not_judged() {
    let failing = Shop::new(
        ORDER,
        &[("res.status", "eq 200")],
        "test('x', () => { throw 1 })",
    );
    let examined = failing.examine();
    assert_eq!((examined.checks, examined.failing), (0, 2));
    assert_eq!(examined.assertions(), []);
    let half = Shop::new(
        ORDER,
        &[("res.status", "eq 200"), ("res.body.id", "gt 0")],
        "",
    );
    let examined = half.examine();
    assert_eq!((examined.checks, examined.failing), (1, 1));
    assert!(examined.weak.is_empty() && examined.unnoticed.is_empty());
    // A skipped test is neither: the others are still judged.
    let skipped = Shop::new(
        ORDER,
        &[("res.status", "eq 201")],
        "test('x', () => skip('later'))",
    );
    let examined = skipped.examine();
    assert_eq!((examined.checks, examined.failing), (1, 0));
    assert_ne!(examined.unnoticed, [""; 0]);
    let none = Shop::new(ORDER, &[], "");
    assert_eq!(none.examine(), Examined::default());
    let python = Shop::new(ORDER, &[("res.status", "eq 201")], "");
    python.write("a.test.py", "def test_x(): pass\n");
    assert!(python.examine().notes[0].contains("Python"));
}

#[test]
fn text_and_empty_bodies_are_changed_too() {
    let text = Shop::new(
        "all is well",
        &[
            ("res.body", "contains well"),
            ("res.body", "notContains error"),
            ("res.body", "isNotEmpty"),
        ],
        "",
    );
    assert_eq!(weak(&text.examine()), [""; 0]);
    let mut empty = Shop::new("", &[("res.body", "isEmpty"), ("res.status", "eq 204")], "");
    empty.status = 204;
    assert_eq!(weak(&empty.examine()), [""; 0]);
}

#[test]
fn nothing_scripts_save_is_kept() {
    let shop = Shop::new(ORDER, &[("res.status", "eq 201")], "");
    shop.write(
        "a.post.js",
        "bru.setEnvVar('limit', String(res.body?.id), { persist: true });\nbru.setEnvVar('key', 'x', { persist: true });\n",
    );
    let before = fs::read_to_string(shop.dir.path().join("environments/local.butter")).unwrap();
    assert!(shop.examine().tried > 20);
    let after = fs::read_to_string(shop.dir.path().join("environments/local.butter")).unwrap();
    assert_eq!(before, after);
}

#[test]
fn slow_tests_are_left_unjudged_in_time() {
    // Passes as it is, and loops on anything else.
    let shop = Shop::new(
        ORDER,
        &[("res.status", "gt 0")],
        "test('stuck', () => { while (res.status !== 201 || res.body?.id !== 1043) {} });",
    );
    let started = std::time::Instant::now();
    let examined = shop.examine_within(Duration::from_millis(500));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(examined.weak.is_empty(), "{examined:?}");
    assert!(examined.notes[0].contains("too long"));
}

#[test]
fn a_large_response_is_done_in_time() {
    let item = r#"{"id": 1, "name": "some name", "price": 2.5, "tags": ["a", "b"]}"#;
    let body = format!("[{}]", vec![item; 1_000].join(","));
    let shop = Shop::new(
        &body,
        &[("res.body.length", "eq 1000")],
        "test('prices', () => { for (const i of res.body) expect(i.price).to.be.above(0); });",
    );
    let started = std::time::Instant::now();
    let examined = shop.examine();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(examined.notes.is_empty(), "{:?}", examined.notes);
    assert_eq!(examined.weak, []);
}
