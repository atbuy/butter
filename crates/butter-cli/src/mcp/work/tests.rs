//! The tools, against a server on this computer.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;

use butter_core::agent::Rule;
use serde_json::json;

use super::*;

/// A server that keeps what it was asked. `/login` gives a token, `/me`
/// wants it, `/slow` takes a while, `/away` leads to another host.
fn server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    let asked = Arc::<Mutex<Vec<String>>>::default();
    let log = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let path = head.split(' ').nth(1).unwrap_or("/").to_owned();
            let auth = head
                .lines()
                .find_map(|l| l.strip_prefix("Authorization: "))
                .unwrap_or_default();
            let (status, more, text) = match path.as_str() {
                "/login" => (
                    "200 OK",
                    "Set-Cookie: sid=cookie-value-1; Path=/\r\n",
                    r#"{"token":"token-value-1","sessionId":"session-1"}"#.to_owned(),
                ),
                "/me" if auth == "Bearer token-value-1" => {
                    ("200 OK", "", r#"{"name":"Ada"}"#.to_owned())
                }
                "/me" => ("401 Unauthorized", "", format!(r#"{{"auth":"{auth}"}}"#)),
                "/away" => (
                    "302 Found",
                    "Location: http://127.0.0.2:9/x\r\n",
                    String::new(),
                ),
                "/slow" => {
                    std::thread::sleep(Duration::from_millis(120));
                    ("200 OK", "", "{}".to_owned())
                }
                "/guide" => (
                    "201 Created",
                    "",
                    json!({
                        "id": 7, "status": "open", "total": 29,
                        "items": [{"price": 12.5, "quantity": 2}, {"price": 4, "quantity": 1}],
                        "orders": [{"status": "open"}],
                    })
                    .to_string(),
                ),
                "/orders" => (
                    "200 OK",
                    "",
                    r#"{"id":"7","password":"hunter2-hunter2","total":3}"#.to_owned(),
                ),
                "/big" => ("200 OK", "", "x".repeat(50_000)),
                _ => (
                    "200 OK",
                    "",
                    format!(
                        r#"{{"auth":"{auth}","sent":{:?}}}"#,
                        String::from_utf8_lossy(&body)
                    ),
                ),
            };
            log.lock()
                .unwrap()
                .push(format!("{head}\n{}", String::from_utf8_lossy(&body)));
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\n{more}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (host, asked)
}

struct Shop {
    dir: tempfile::TempDir,
    butter: Butter,
    host: String,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Shop {
    fn new() -> Self {
        let (host, asked) = server();
        let dir = tempfile::tempdir().unwrap();
        let butter = Butter::new(
            dir.path().join("state/agents.json"),
            dir.path().canonicalize().unwrap(),
        );
        let butter = Butter {
            // Never the user's own.
            settings: Some(dir.path().join("settings.json")),
            ..butter
        };
        let shop = Self {
            dir,
            butter,
            host,
            asked,
        };
        let base = format!("http://{}", shop.host);
        shop.write("collection.butter", "format = 1\nname = \"Shop\"\n");
        for name in ["local", "staging"] {
            shop.write(
                &format!("environments/{name}.butter"),
                &format!(
                    "vars = [\n  {{ name = \"base\", value = \"{base}\" }},\n  {{ name = \"key\", value = \"s3cret-{name}\" }},\n]\nsecrets = [\"key\"]\n"
                ),
            );
        }
        shop.request(
            "1-login",
            "POST",
            "/login",
            "captures = [\n  { name = \"token\", from = \"res.body.token\" },\n]\n",
        );
        shop.request(
            "2-me",
            "GET",
            "/me",
            "headers = [\n  { name = \"Authorization\", value = \"Bearer {{token}}\" },\n]\n",
        );
        shop.request(
            "3-key",
            "GET",
            "/echo",
            "headers = [\n  { name = \"Authorization\", value = \"{{key}}\" },\n]\n",
        );
        shop.permit(|p| {
            for name in ["local", "staging"] {
                p.set_rule(Some(name), shop.rule(Access::Allow));
            }
        });
        shop
    }

    fn rule(&self, access: Access) -> Rule {
        Rule {
            access,
            hosts: vec![self.host.clone()],
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("apis/shop")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root().join(path)).unwrap()
    }

    fn request(&self, name: &str, method: &str, path: &str, more: &str) {
        self.write(
            &format!("{name}.butter"),
            &format!(
                "name = \"{name}\"\nmethod = \"{method}\"\nurl = \"{{{{base}}}}{path}\"\n{more}"
            ),
        );
    }

    fn permit(&self, change: impl FnOnce(&mut Permissions)) {
        Agents::change(&self.butter.file, |agents| {
            agents.enabled = true;
            let mut permissions = agents.permissions(&self.root());
            change(&mut permissions);
            agents.set_permissions(&self.root(), permissions);
        })
        .unwrap();
    }

    fn call(&self, tool: &str, arguments: Value) -> Answer {
        let Value::Object(arguments) = arguments else {
            panic!("arguments are an object")
        };
        let call = Call {
            cancel: Arc::default(),
            progress: Box::new(|_, _| {}),
            waiting: Box::new(|| {}),
            agent: "Claude Code".into(),
        };
        self.butter.call(tool, arguments, &call)
    }

    fn send(&self, request: &str, environment: &str) -> Answer {
        self.call(
            "send_request",
            json!({"request": format!("{request}.butter"), "environment": environment}),
        )
    }

    fn version(&self, request: &str) -> String {
        let text = self
            .call("get_request", json!({"request": request}))
            .unwrap();
        text.rsplit_once("version: ").unwrap().1.to_owned()
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

fn has(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no `{part}` in:\n{text}");
    }
}

fn lacks(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(!text.contains(part), "`{part}` in:\n{text}");
    }
}

#[test]
fn nothing_works_while_agents_are_off() {
    let shop = Shop::new();
    Agents::change(&shop.butter.file, |agents| agents.enabled = false).unwrap();
    for tool in tools::all() {
        let why = shop.call(&tool.name, json!({})).unwrap_err();
        has(&why, &["turned off", "Tell the user"]);
    }
    // Nor when it isn't known what is allowed.
    fs::write(&shop.butter.file, "{").unwrap();
    has(
        &shop.call("list_requests", json!({})).unwrap_err(),
        &["can't be read"],
    );
}

#[test]
fn every_tool_listed_is_there() {
    let shop = Shop::new();
    for tool in tools::all() {
        if let Err(why) = shop.call(&tool.name, json!({})) {
            lacks(&why, &["no tool"]);
        }
    }
    has(
        &shop.call("read_secret", json!({})).unwrap_err(),
        &["no tool named"],
    );
    has(
        &shop
            .call("list_requests", json!({"insecure": true}))
            .unwrap_err(),
        &["unknown field `insecure`"],
    );
    assert!(tools::INSTRUCTIONS.len() < 2_000);
}

#[test]
fn a_login_lasts_within_its_environment_only() {
    let shop = Shop::new();
    has(&shop.send("2-me", "local").unwrap(), &["401 Unauthorized"]);
    let answer = shop.send("1-login", "local").unwrap();
    has(
        &answer,
        &[
            "environment  local",
            &format!("sent to      POST http://{}/login", shop.host),
            "200 OK",
            "none: this request has no assertions",
        ],
    );
    has(&shop.send("2-me", "local").unwrap(), &["200 OK", "Ada"]);
    // The other one doesn't get it.
    has(&shop.send("2-me", "staging").unwrap(), &["401"]);
    lacks(
        shop.asked.lock().unwrap().last().unwrap(),
        &["token-value-1"],
    );
}

#[test]
fn secrets_are_sent_and_never_shown() {
    let shop = Shop::new();
    shop.permit(|p| p.hidden = vec!["sessionId".into()]);
    shop.write(
        "3-key.test.js",
        "console.log('key ' + env.get('key'));\ntest('the key ' + env.get('key'), () => { expect(res.body.auth).to.equal('x'); });\n",
    );
    let mut all = shop.send("3-key", "local").unwrap();
    has(
        shop.asked.lock().unwrap().last().unwrap(),
        &["s3cret-local"],
    );
    has(&all, &["✗ the key", "log: key"]);
    let run = shop.call("run_tests", json!({"environment": "local"}));
    all += &run.unwrap();
    all += &shop.send("1-login", "local").unwrap();
    all += &shop.call("list_environments", json!({})).unwrap();
    all += &shop
        .call("get_request", json!({"request": "3-key"}))
        .unwrap();
    has(&all, &[HIDDEN, "{{key}} = (secret)"]);
    lacks(&all, &["s3cret", "session-1", "cookie-value-1"]);
}

#[test]
fn a_script_that_fails_before_sending_shows_no_secret() {
    let shop = Shop::new();
    shop.write(
        "3-key.pre.js",
        "console.log(env.get('key')); throw new Error(env.get('key'));",
    );
    let why = shop.send("3-key", "local").unwrap_err();
    has(&why, &["Not sent", "pre-request script failed", HIDDEN]);
    lacks(&why, &["s3cret"]);
}

#[test]
fn what_is_not_allowed_is_not_sent() {
    let shop = Shop::new();
    shop.permit(|p| {
        p.set_rule(Some("staging"), shop.rule(Access::Read));
        p.set_rule(Some("local"), Rule::default());
    });
    let why = shop.send("1-login", "local").unwrap_err();
    has(
        &why,
        &["Not sent", "`local`", "Tell the user", "use: staging."],
    );
    has(
        &shop.send("1-login", "staging").unwrap_err(),
        &["Not sent", "only read", "POST"],
    );
    let why = shop.call("send_request", json!({"request": "2-me.butter"}));
    has(&why.unwrap_err(), &["without an environment"]);
    // One that isn't open to agents is only counted.
    let environments = shop.call("list_environments", json!({})).unwrap();
    has(
        &environments,
        &[
            "staging",
            "GET, HEAD and OPTIONS only",
            "1 environment is not open",
        ],
    );
    lacks(&environments, &["local\n"]);
    assert_eq!(shop.asked(), 0);
    // An edited request can't choose the server.
    shop.request("2-me", "GET", "@127.0.0.2:9/", "");
    has(
        &shop.send("2-me", "staging").unwrap_err(),
        &["Not sent", "127.0.0.2:9"],
    );
}

#[test]
fn an_answer_that_leads_elsewhere_says_what_was_sent() {
    let shop = Shop::new();
    shop.request("4-away", "GET", "/away", "");
    let why = shop.send("4-away", "local").unwrap_err();
    has(
        &why,
        &[
            "sent to      GET",
            "answered     302",
            "wasn't followed",
            "127.0.0.2:9",
        ],
    );
    lacks(&why, &["Not sent"]);
}

#[test]
fn a_run_says_what_failed_and_what_is_not_tested() {
    let shop = Shop::new();
    shop.request(
        "4-wrong",
        "GET",
        "/x",
        "assertions = [\n  { check = \"res.status\", expect = \"eq 201\" },\n]\n",
    );
    shop.write("5-broken.butter", "name = ");
    let answer = shop
        .call("run_tests", json!({"environment": "Local"}))
        .unwrap();
    has(
        &answer,
        &[
            "3 of 4 passed, 1 failed",
            "0 passed, 1 failed",
            "Failed: 4-wrong.butter",
            "expected 200 to equal 201",
            "3 requests ran without any tests",
            "Can't be read, so not run: 5-broken.butter",
        ],
    );
}

#[test]
fn skipped_tests_are_counted_and_named() {
    let shop = Shop::new();
    shop.request("2-me", "GET", "/me", "");
    shop.write(
        "2-me.test.js",
        "test('later', () => skip('not built yet'));\n",
    );
    has(
        &shop.send("2-me", "local").unwrap(),
        &[
            "0 passed, 0 failed, 1 skipped",
            "– later (skipped: not built yet)",
        ],
    );
    let answer = shop
        .call("run_tests", json!({"environment": "Local"}))
        .unwrap();
    has(
        &answer,
        &[
            "0 passed, 0 failed, 1 skipped",
            "without any tests that weren't skipped, so only the status counted",
        ],
    );
}

#[test]
fn a_long_run_stops_in_time_and_goes_on() {
    let mut shop = Shop::new();
    shop.butter.run_for = Duration::from_millis(100);
    for name in ["1-login", "2-me", "3-key"] {
        fs::remove_file(shop.root().join(format!("{name}.butter"))).unwrap();
    }
    for i in 1..=3 {
        shop.request(&format!("slow/{i}"), "GET", "/slow", "");
    }
    let run = |from: Value| {
        let mut arguments = json!({"path": "slow/", "environment": "local"});
        if !from.is_null() {
            arguments["from"] = from;
        }
        shop.call("run_tests", arguments).unwrap()
    };
    let first = run(Value::Null);
    has(&first, &["1 of 3 passed", "2 not run", "\"slow/2.butter\""]);
    lacks(&first, &["cancelled"]);
    has(
        &run(json!("slow/2.butter")),
        &["1 of 2", "\"slow/3.butter\""],
    );
    let last = run(json!("slow/3.butter"));
    has(&last, &["1 of 1 passed"]);
    lacks(&last, &["go on"]);
    assert_eq!(shop.asked(), 3);
}

#[test]
fn a_cancelled_call_sends_nothing_more() {
    let shop = Shop::new();
    let call = Call {
        cancel: Arc::new(AtomicBool::new(true)),
        progress: Box::new(|_, _| {}),
        waiting: Box::new(|| {}),
        agent: "Claude Code".into(),
    };
    let Value::Object(arguments) = json!({"request": "2-me.butter", "environment": "local"}) else {
        unreachable!()
    };
    let why = shop.butter.call("send_request", arguments, &call);
    has(&why.unwrap_err(), &["cancelled"]);
    assert_eq!(shop.asked(), 0);
}

#[test]
fn a_large_body_is_cut_and_says_so() {
    let shop = Shop::new();
    shop.request("4-big", "GET", "/big", "");
    let answer = shop.send("4-big", "local").unwrap();
    has(&answer, &["the first 20000 characters of 50000 bytes"]);
    assert!(answer.len() < 21_000);
}

#[test]
fn tests_are_written_and_run() {
    let shop = Shop::new();
    shop.write("1-login.pre.js", "vars.set('a', 1);\n");
    shop.write("1-login.test.py", "def test(): pass\n");
    let before = shop.read("1-login.butter");
    let version = shop.version("1-login.butter");
    let answer = shop
        .call(
            "set_tests",
            json!({
                "request": "1-login.butter",
                "version": version,
                "assertions": [{"check": "res.status", "expect": "200"}],
                "tests": "test('gives a token', () => { expect(res.body.token).to.be.a('string'); });",
            }),
        )
        .unwrap();
    has(&answer, &["1 assertion and JavaScript tests"]);
    has(&shop.read("1-login.butter"), &[before.trim_end()]);
    assert_eq!(shop.read("1-login.pre.js"), "vars.set('a', 1);\n");
    assert_eq!(shop.read("1-login.test.py"), "def test(): pass\n");
    let answered = shop.send("1-login", "local").unwrap();
    has(
        &answered,
        &[
            "2 passed, 0 failed",
            "✓ gives a token",
            "don't run for agents",
        ],
    );

    // The version given back is the one to go on with; the first is old.
    let next = answer.rsplit_once("version: ").unwrap().1;
    let set = |version: &str, more: Value| {
        let mut arguments = json!({"request": "1-login.butter", "version": version});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        shop.call("set_tests", arguments)
    };
    has(
        &set(&version, json!({"tests": ""})).unwrap_err(),
        &["changed since you read it"],
    );
    // What is left out stays.
    set(next, json!({"assertions": []})).unwrap();
    has(&shop.read("1-login.test.js"), &["gives a token"]);
    lacks(&shop.read("1-login.butter"), &["res.status"]);
}

#[test]
fn a_change_to_the_test_file_alone_counts() {
    let shop = Shop::new();
    shop.write("2-me.test.js", "test('mine', () => {});\n");
    let version = shop.version("2-me.butter");
    shop.write("2-me.test.js", "test('mine, edited', () => {});\n");
    let why = shop.call(
        "set_tests",
        json!({"request": "2-me.butter", "version": version, "tests": "test('x', () => {});"}),
    );
    has(&why.unwrap_err(), &["changed since"]);
    has(&shop.read("2-me.test.js"), &["mine, edited"]);
}

#[test]
fn tests_that_could_not_run_are_refused() {
    let shop = Shop::new();
    let before = shop.read("2-me.butter");
    let version = shop.version("2-me.butter");
    for (what, why) in [
        (json!({"tests": "test('x', () => {"}), "can't be read"),
        (json!({"tests": "const a = require('fs');"}), "require"),
        (json!({"tests": format!("expect('{HIDDEN}')")}), "can't see"),
        (
            json!({"assertions": [{"check": "status", "expect": "eq 200"}]}),
            "won't work",
        ),
        (
            json!({"assertions": [{"check": "res.status", "expect": "eq"}]}),
            "needs a value",
        ),
        (
            json!({"assertions": [{"check": "res.body.a", "expect": "matches ("}]}),
            "won't work",
        ),
        (json!({}), "Nothing to save"),
    ] {
        let mut arguments = json!({"request": "2-me.butter", "version": version});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(what.as_object().unwrap().clone());
        has(&shop.call("set_tests", arguments).unwrap_err(), &[why]);
    }
    assert_eq!(shop.read("2-me.butter"), before);
    assert!(!shop.root().join("2-me.test.js").exists());
    // Nor when the user lets agents change nothing.
    shop.permit(|p| p.files = FileChanges::None);
    let why = shop.call(
        "set_tests",
        json!({"request": "2-me.butter", "version": version, "tests": ""}),
    );
    has(&why.unwrap_err(), &["may not change", "Tell the user"]);
}

#[test]
fn assertions_switched_off_are_kept() {
    let shop = Shop::new();
    shop.request(
        "4-off",
        "GET",
        "/x",
        "assertions = [\n  { check = \"res.status\", expect = \"eq 200\" },\n  { check = \"res.body.a\", expect = \"eq 1\", enabled = false },\n]\n",
    );
    has(
        &shop
            .call("get_request", json!({"request": "4-off"}))
            .unwrap(),
        &["res.body.a: eq 1  (switched off, and kept so)"],
    );
    shop.call(
        "set_tests",
        json!({
            "request": "4-off.butter",
            "version": shop.version("4-off.butter"),
            "assertions": [{"check": "res.status", "expect": "eq 201"}],
        }),
    )
    .unwrap();
    has(
        &shop.read("4-off.butter"),
        &["eq 201", "res.body.a", "enabled = false"],
    );
}

#[test]
fn a_collection_is_found_or_asked_for() {
    let shop = Shop::new();
    // Found below the folder; a second one has to be named.
    has(
        &shop.call("list_requests", json!({})).unwrap(),
        &["Shop, 3 requests"],
    );
    fs::create_dir_all(shop.dir.path().join("apis/other")).unwrap();
    fs::write(
        shop.dir.path().join("apis/other/collection.butter"),
        "format = 1\nname = \"Other\"\n",
    )
    .unwrap();
    has(
        &shop.call("list_requests", json!({})).unwrap_err(),
        &["several", "apis/other", "apis/shop"],
    );
    has(
        &shop
            .call("list_requests", json!({"collection": "apis/other"}))
            .unwrap(),
        &["Other, 0 requests"],
    );
    // What is allowed in one says nothing about the other.
    has(
        &shop
            .call("list_environments", json!({"collection": "apis/other"}))
            .unwrap(),
        &["may not send anything"],
    );
}

#[test]
fn every_example_in_the_guide_works() {
    let shop = Shop::new();
    shop.request("4-guide", "GET", "/guide", "");
    let table = tools::TEST_GUIDE
        .split_once("| check | expect |")
        .unwrap()
        .1;
    let assertions: Vec<Value> = table
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with('|'))
        .map(|line| {
            let cells: Vec<&str> = line.split('`').collect();
            json!({"check": cells[1], "expect": cells[3]})
        })
        .collect();
    assert_eq!(assertions.len(), 6);
    let scripts: String = tools::TEST_GUIDE
        .split("```js\n")
        .skip(1)
        .map(|block| block.split_once("```").unwrap().0)
        .collect();
    shop.call(
        "set_tests",
        json!({
            "request": "4-guide.butter",
            "version": shop.version("4-guide.butter"),
            "assertions": assertions,
            "tests": scripts,
        }),
    )
    .unwrap();
    has(
        &shop.send("4-guide", "local").unwrap(),
        &["8 passed, 0 failed"],
    );

    // Every operator it names is one that can be saved.
    let operators = tools::TEST_GUIDE
        .lines()
        .find_map(|line| line.strip_prefix("Operators: "))
        .unwrap();
    let all: Vec<Value> = operators
        .split('`')
        .skip(1)
        .step_by(2)
        .map(|operator| {
            let expect = match operator {
                "between" => "between 1, 2".to_owned(),
                _ if operator.starts_with("is") => operator.to_owned(),
                _ => format!("{operator} 1"),
            };
            json!({"check": "res.body[\"any key\"]", "expect": expect})
        })
        .collect();
    assert_eq!(all.len(), 28);
    shop.call(
        "set_tests",
        json!({
            "request": "4-guide.butter",
            "version": shop.version("4-guide.butter"),
            "assertions": all,
        }),
    )
    .unwrap();
}

const SPECIFICATION: &str = "openapi: 3.0.3
info: {title: Shop, version: '1'}
paths:
  /orders:
    get:
      responses:
        '200': {description: Orders, content: {application/json: {schema: {$ref: '#/components/schemas/Order'}}}}
        '404': {description: None}
  /me:
    get:
      responses: {'200': {description: Me}}
  /untouched:
    delete:
      responses: {'204': {description: Gone}}
components:
  schemas:
    Order: {type: object, properties: {id: {type: integer}, total: {type: number}, password: {type: integer}}}
    Other: {type: object}
";

#[test]
fn responses_are_compared_with_the_specification() {
    let shop = Shop::new();
    shop.request("4-orders", "GET", "/orders", "");
    let nothing = shop.call("get_specification", json!({})).unwrap_err();
    has(&nothing, &["doesn't say which specification"]);
    has(
        &shop.call("list_requests", json!({})).unwrap(),
        &["Specification: none is named"],
    );
    shop.write("../openapi.yaml", SPECIFICATION);
    shop.write(
        "collection.butter",
        "format = 1\nname = \"Shop\"\nspecification = \"../openapi.yaml\"\n",
    );
    has(
        &shop.call("list_requests", json!({})).unwrap(),
        &["openapi.yaml (OpenAPI 3.0"],
    );
    has(
        &shop.call("get_specification", json!({})).unwrap(),
        &[
            "GET /orders  4-orders.butter",
            "DELETE /untouched  no request",
        ],
    );
    let one = shop
        .call("get_specification", json!({"request": "4-orders"}))
        .unwrap();
    has(&one, &["/orders:", "Order:", "integer"]);
    lacks(&one, &["Other", "/me", HIDDEN]);
    has(
        &shop
            .call("check_response", json!({"request": "4-orders"}))
            .unwrap_err(),
        &["send the request first"],
    );

    let answer = shop.send("4-orders", "local").unwrap();
    has(
        &answer,
        &[
            "specification  2 differences from GET /orders, response 200",
            r#"res.body.id  expected a whole number, got "7""#,
            &format!("res.body.password  expected a whole number, got {HIDDEN}"),
        ],
    );
    lacks(&answer, &["hunter2"]);
    let again = shop
        .call("check_response", json!({"request": "4-orders"}))
        .unwrap();
    has(
        &again,
        &["environment    local", "2 differences", "res.body.id"],
    );
    lacks(&again, &["hunter2"]);
    // It is information, not a failed test.
    has(
        &shop
            .call(
                "run_tests",
                json!({"environment": "local", "path": "4-orders"}),
            )
            .unwrap(),
        &["1 of 1 passed", "0 match, 1 differ"],
    );
    let answer = shop.send("3-key", "local").unwrap();
    has(
        &answer,
        &["not compared", "no operation with its method and path"],
    );

    has(
        &shop.call("list_untested", json!({})).unwrap(),
        &[
            "3 of 3 operations",
            "GET /orders  no tests  in 4-orders.butter",
            "DELETE /untouched  no request",
        ],
    );
    shop.call(
        "set_tests",
        json!({
            "request": "4-orders.butter",
            "version": shop.version("4-orders.butter"),
            "assertions": [{"check": "res.status", "expect": "eq 200"}],
        }),
    )
    .unwrap();
    has(
        &shop.call("list_untested", json!({})).unwrap(),
        &["GET /orders  not tested: 404  in"],
    );
}

#[test]
fn a_file_that_is_no_specification_is_not_shown() {
    let shop = Shop::new();
    shop.write("../notes.txt", "private words\n");
    shop.write(
        "collection.butter",
        "format = 1\nname = \"Shop\"\nspecification = \"../notes.txt\"\n",
    );
    let why = shop.call("get_specification", json!({})).unwrap_err();
    has(&why, &["isn't an API description"]);
    lacks(&why, &["private"]);
    let sent = shop.send("2-me", "local").unwrap();
    has(&sent, &["warning:", "isn't an API description"]);
}

fn writing() -> Shop {
    let shop = Shop::new();
    shop.permit(|p| p.files = FileChanges::Everything);
    shop
}

#[test]
fn requests_are_written_only_when_everything_is_allowed() {
    let shop = Shop::new();
    let new = json!({"name": "New", "url": "{{base}}/new"});
    has(
        &shop.call("write_request", new.clone()).unwrap_err(),
        &[
            "may not create or edit",
            "Agents settings",
            "don't look for another way",
        ],
    );
    shop.permit(|p| p.files = FileChanges::None);
    has(
        &shop.call("write_request", new.clone()).unwrap_err(),
        &["may not change this collection's files"],
    );
    assert!(!shop.root().join("new.butter").exists());
    shop.permit(|p| p.files = FileChanges::Everything);
    has(
        &shop.call("list_environments", json!({})).unwrap(),
        &["You may create and edit requests"],
    );
    has(
        &shop.call("write_request", new).unwrap(),
        &["Created new.butter: GET {{base}}/new", "version: "],
    );
}

#[test]
fn a_new_request_is_written_whole_and_can_be_sent() {
    let shop = writing();
    let answer = shop
        .call(
            "write_request",
            json!({
                "name": "Create order", "folder": "Orders/admin", "method": "post",
                "url": "{{base}}/echo/:id?dry=1",
                "path_params": [{"name": "id", "value": "7"}],
                "headers": [{"name": "Authorization", "value": "Bearer {{key}}"}],
                "body": {"type": "json", "content": {"sku": "a", "quantity": 2}},
                "captures": [{"name": "order", "from": "res.body.id"}],
                "docs": "Creates one.",
            }),
        )
        .unwrap();
    has(&answer, &["Created orders/admin/create-order.butter: POST"]);
    lacks(&answer, &["note:"]);
    let text = shop.read("orders/admin/create-order.butter");
    has(&text, &["Bearer {{key}}", "\"sku\": \"a\"", "res.body.id"]);
    let sent = shop.send("orders/admin/create-order", "local").unwrap();
    has(&sent, &["/echo/7?dry=1", "200 OK"]);
    lacks(&sent, &["s3cret"]);
    // The answer's version is the one the next change needs.
    let version = answer.rsplit_once("version: ").unwrap().1;
    shop.call(
        "set_tests",
        json!({
            "request": "orders/admin/create-order.butter", "version": version,
            "assertions": [{"check": "res.status", "expect": "eq 200"}],
        }),
    )
    .unwrap();
    // The folder is found again, whatever its capital letters.
    let again = json!({"name": "create ORDER", "folder": "orders/Admin", "url": "/"});
    has(
        &shop.call("write_request", again).unwrap_err(),
        &["already a request", "orders/admin/create-order.butter"],
    );
}

#[test]
fn an_edit_changes_only_what_is_given() {
    let shop = writing();
    let before = "# why this is here\nname = \"Edit\"\nmethod = \"GET\"\nurl = \"{{base}}/a\"\nheaders = [\n  { name = \"Cookie\", value = \"sid=literal-session\" }, # keep\n  { name = \"X-Old\", value = \"1\" },\n  { name = \"X-Off\", value = \"2\", enabled = false },\n]\n";
    shop.write("edit.butter", before);
    shop.write("edit.pre.js", "// mine\n");
    shop.write("edit.test.py", "# mine\n");
    let shown = shop
        .call("get_request", json!({"request": "edit"}))
        .unwrap_err();
    has(&shown, &["no request"]);
    let version = shop.version("edit.butter");
    has(
        &shop
            .call(
                "write_request",
                json!({"request": "edit.butter", "version": version, "headers": [
                    {"name": "Cookie", "value": HIDDEN}, {"name": "X-New", "value": "3"},
                ]}),
            )
            .unwrap(),
        &["Saved edit.butter"],
    );
    let after = shop.read("edit.butter");
    has(
        &after,
        &[
            "# why this is here",
            "sid=literal-session\" }, # keep",
            "X-New",
            "X-Off",
        ],
    );
    lacks(&after, &["X-Old", HIDDEN]);
    assert_eq!(shop.read("edit.pre.js"), "// mine\n");
    assert_eq!(shop.read("edit.test.py"), "# mine\n");

    // Read before the change, so not to be written over.
    let old = json!({"request": "edit.butter", "version": version, "method": "PUT"});
    has(
        &shop.call("write_request", old).unwrap_err(),
        &["has changed since you read it"],
    );
    let none = json!({"request": "edit.butter", "method": "PUT"});
    has(
        &shop.call("write_request", none).unwrap_err(),
        &["`version`"],
    );
    let version = shop.version("edit.butter");
    let same = json!({"request": "edit.butter", "version": version, "method": "GET"});
    has(
        &shop.call("write_request", same).unwrap_err(),
        &["nothing would change"],
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "one case after another")]
fn what_must_not_be_in_a_request_is_refused() {
    let shop = writing();
    shop.write("data/ok.txt", "fine\n");
    shop.write(".env", "OPEN=1\n");
    fs::write(shop.dir.path().join("outside.txt"), "private\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        shop.dir.path().join("outside.txt"),
        shop.root().join("data/link.txt"),
    )
    .unwrap();
    let outside = shop.dir.path().join("outside.txt");
    // Seen in a response, so known from then on.
    shop.write(
        "environments/local.butter",
        &format!(
            "vars = [\n  {{ name = \"base\", value = \"http://{}\" }},\n  {{ name = \"key\", value = \"s3cret-local\" }},\n]\nsecrets = [\"key\"]\n",
            shop.host
        ),
    );
    shop.send("3-key", "local").unwrap();
    let file = |path: &str| json!({"body": {"type": "file", "file": path}});
    for (more, why) in [
        (file("../../outside.txt"), "isn't a file of the collection"),
        (
            file(outside.to_str().unwrap()),
            "isn't a file of the collection",
        ),
        (file(".env"), "isn't a file of the collection"),
        (file("data/{{x}}"), "isn't a file of the collection"),
        (file("data/none.txt"), "isn't a file of the collection"),
        #[cfg(unix)]
        (file("data/link.txt"), "isn't a file of the collection"),
        (
            json!({"body": {"type": "multipart", "fields": [{"name": "f", "file": "../x"}]}}),
            "isn't a file of the collection",
        ),
        (
            json!({"headers": [{"name": "Authorization", "value": "Bearer abc"}]}),
            "holds a secret",
        ),
        (json!({"url": "/?password=abc"}), "holds a secret"),
        (
            json!({"auth": {"type": "bearer", "token": "abc"}}),
            "written out",
        ),
        (
            json!({"body": {"type": "text", "content": "use s3cret-local"}}),
            "value of a secret",
        ),
        (
            json!({"docs": format!("ghp_{}", "a1B2".repeat(9))}),
            "is a secret",
        ),
        (
            json!({"body": {"type": "json", "content": {"a": HIDDEN}}}),
            "can't see",
        ),
        (
            json!({"headers": [{"name": "X", "value": "{{process.env.HOME}}"}]}),
            "isn't open to agents",
        ),
        (
            json!({"headers": [{"name": "X", "value": "{{process.env.OPEN}}"}]}),
            "isn't open to agents",
        ),
        (
            json!({"headers": [{"name": "X", "value": "a\nY: b"}]}),
            "line break",
        ),
        (
            json!({"captures": [{"name": "a", "from": "process.exit()"}]}),
            "can't be evaluated",
        ),
        (
            json!({"path_params": [{"name": "id", "value": "1"}]}),
            "no path parameter",
        ),
        (json!({"method": "FETCH"}), "not an HTTP method"),
        (json!({"folder": "../elsewhere"}), "isn't a folder inside"),
        (json!({"folder": ".git"}), "can't start with a dot"),
        (json!({"name": "a\nb"}), "one line"),
        (json!({"version": "1"}), "no `version`"),
        (json!({"request": "2-me.butter"}), "to change a request, or"),
        (json!({"script": "x"}), "unknown field"),
        (
            json!({"auth": {"type": "none", "token": "x"}}),
            "unknown field",
        ),
    ] {
        let mut asked = json!({"name": "Bad", "folder": "made", "url": "/"});
        for (key, value) in more.as_object().unwrap() {
            asked[key] = value.clone();
        }
        let refused = shop.call("write_request", asked).unwrap_err();
        has(&refused, &[why]);
        lacks(&refused, &["s3cret"]);
    }
    assert!(!shop.root().join("made").exists());

    shop.permit(|p| p.dotenv = true);
    for (name, more) in [
        ("File", file("data/ok.txt")),
        (
            "Dotenv",
            json!({"headers": [{"name": "X", "value": "{{process.env.OPEN}}"}]}),
        ),
    ] {
        let mut asked = json!({"name": name, "url": "{{base}}/echo"});
        for (key, value) in more.as_object().unwrap() {
            asked[key] = value.clone();
        }
        shop.call("write_request", asked).unwrap();
    }
    has(&shop.send("file", "local").unwrap(), &["fine"]);
}

#[test]
fn an_edited_request_still_goes_only_where_it_may() {
    let shop = writing();
    let edit = json!({
        "request": "3-key.butter", "version": shop.version("3-key.butter"),
        "url": "http://127.0.0.2:9/?k={{key}}",
    });
    shop.call("write_request", edit).unwrap();
    let before = shop.asked();
    let answer = shop.send("3-key", "local").unwrap_err();
    has(&answer, &["Not sent", "127.0.0.2"]);
    lacks(&answer, &["s3cret"]);
    assert_eq!(shop.asked(), before);
}

#[test]
fn a_written_request_says_what_to_look_at() {
    let shop = writing();
    shop.write("../openapi.yaml", SPECIFICATION);
    shop.write(
        "collection.butter",
        "format = 1\nname = \"Shop\"\nspecification = \"../openapi.yaml\"\n",
    );
    let write = |name: &str, url: &str, body: &str| {
        shop.call(
            "write_request",
            json!({"name": name, "url": url, "body": {"type": "json", "content": body}}),
        )
        .unwrap()
    };
    has(
        &write("One", "{{base}}/orders", "{\"a\": {{token}}}"),
        &["it is for GET /orders"],
    );
    let two = write("Two", "{{bsae}}/other", "{\"a\": }");
    has(&two, &["no operation", "isn't valid JSON", "sets {{bsae}}"]);
}

#[test]
fn tests_that_cannot_fail_are_found() {
    let shop = Shop::new();
    shop.request(
        "4-guide",
        "GET",
        "/guide",
        "assertions = [\n  { check = \"res.status\", expect = \"eq 201\" },\n  { check = \"res.status\", expect = \"gt 0\" },\n]\n",
    );
    has(
        &shop
            .call("check_tests", json!({"request": "4-guide"}))
            .unwrap_err(),
        &["send the request first"],
    );
    shop.send("4-guide", "local").unwrap();
    // Written after the response came, as an agent does.
    shop.write(
        "4-guide.test.js",
        "test('the total is a number', () => expect(res.body.total).to.be.a('number'));\ntest('it works for s3cret-local', () => expect(res).to.exist);\n",
    );
    let asked = shop.asked();
    let found = shop
        .call("check_tests", json!({"request": "4-guide"}))
        .unwrap();
    has(
        &found,
        &[
            "Nothing was sent",
            "2 of 4 passing checks can't fail",
            "✗ res.status gt 0",
            "✗ it works for [hidden by Butter]",
            "res.body.id is missing",
        ],
    );
    lacks(
        &found,
        &["s3cret", "✗ the total", "eq 201", "res.body.total is"],
    );
    assert_eq!(shop.asked(), asked);
    // An environment closed since then keeps its secrets to itself.
    shop.permit(|p| p.set_rule(Some("local"), shop.rule(Access::Off)));
    has(
        &shop
            .call("check_tests", json!({"request": "4-guide"}))
            .unwrap_err(),
        &["Not checked"],
    );
}

impl Shop {
    fn live(&self) -> Live {
        Live::new(&self.butter.file, &self.root())
    }

    fn history(&self) -> Vec<history::Summary> {
        let base = self.dir.path().join("state/history");
        Store::for_collection(&base, &self.root(), history::Limits::default()).list()
    }

    /// Calls a tool, answering every question with `answer`.
    fn answering(
        &self,
        answer: impl Fn(&live::Ask) -> bool + Sync,
        call: impl FnOnce() -> Answer,
    ) -> (Answer, Vec<live::Ask>) {
        let live = self.live();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let user = scope.spawn(|| {
                let mut asked = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    for ask in live.asks() {
                        live.answer(&ask.id, answer(&ask)).unwrap();
                        asked.push(ask);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                asked
            });
            let said = call();
            done.store(true, Ordering::Relaxed);
            (said, user.join().unwrap())
        })
    }
}

#[test]
fn the_user_is_asked_before_each_request() {
    let shop = Shop::new();
    shop.permit(|p| p.set_rule(Some("staging"), shop.rule(Access::Ask)));
    has(
        &shop.call("list_environments", json!({})).unwrap(),
        &["staging\n  allowed  every method, and the user is asked"],
    );
    // Without the app nobody can be asked.
    let why = shop.send("1-login", "staging").unwrap_err();
    has(
        &why,
        &["Butter isn't open with this collection", "Tell the user"],
    );
    assert_eq!(shop.asked(), 0);

    let _open = shop.live().open().unwrap();
    let (said, asked) = shop.answering(|_| true, || shop.send("3-key", "staging"));
    has(&said.unwrap(), &["200 OK"]);
    assert_eq!(shop.asked(), 1);
    let ask = &asked[0];
    assert_eq!(
        (ask.agent.as_str(), ask.item.name.as_str(), ask.url.as_str()),
        (
            "Claude Code",
            "3-key",
            format!("http://{}/echo", shop.host).as_str()
        )
    );
    // The user is shown what the agent may see, as this is kept in a file.
    assert_eq!(
        ask.headers,
        [("Authorization".to_owned(), HIDDEN.to_owned())]
    );

    let (said, _) = shop.answering(|_| false, || shop.send("3-key", "staging"));
    has(
        &said.unwrap_err(),
        &["didn't allow this request", "Tell the user"],
    );
    assert_eq!(shop.asked(), 1);

    // It isn't about a host that isn't open anyway, nor another environment.
    shop.write(
        "5-far.butter",
        "name = \"far\"\nmethod = \"GET\"\nurl = \"http://127.0.0.2:9/\"\n",
    );
    let (said, asked) = shop.answering(|_| true, || shop.send("5-far", "staging"));
    has(&said.unwrap_err(), &["may not send to `127.0.0.2:9`"]);
    assert_eq!(asked, []);
    let (_, asked) = shop.answering(|_| true, || shop.send("1-login", "local"));
    assert_eq!(asked, []);
}

#[test]
fn a_yes_is_for_one_request_and_a_no_ends_the_run() {
    let shop = Shop::new();
    shop.permit(|p| p.set_rule(Some("local"), shop.rule(Access::Ask)));
    let _open = shop.live().open().unwrap();
    let run = || shop.call("run_tests", json!({"environment": "local"}));
    let (said, asked) = shop.answering(|_| true, run);
    has(&said.unwrap(), &["3 of 3 passed"]);
    assert_eq!(asked.len(), 3);
    // A token from the run isn't shown either.
    assert_eq!(asked[1].headers[0].1, HIDDEN);

    let before = shop.asked();
    let (said, asked) = shop.answering(|ask| ask.item.name != "2-me", run);
    has(
        &said.unwrap(),
        &["The run stopped at the request the user didn't allow"],
    );
    assert_eq!((asked.len(), shop.asked()), (2, before + 1));

    // Where an answer leads is no new question, and still held to the hosts.
    shop.request("4-away", "GET", "/away", "");
    let (said, asked) = shop.answering(|_| true, || shop.send("4-away", "local"));
    has(&said.unwrap_err(), &["may not send to `127.0.0.2:9`"]);
    assert_eq!(asked.len(), 1);
}

#[test]
fn no_answer_and_stopping_send_nothing() {
    let mut shop = Shop::new();
    shop.permit(|p| p.set_rule(Some("local"), shop.rule(Access::Ask)));
    let _open = shop.live().open().unwrap();
    shop.butter.patience = Duration::from_millis(80);
    has(
        &shop.send("1-login", "local").unwrap_err(),
        &["didn't answer in time"],
    );
    // Stopped in the app while it asks.
    shop.butter.patience = Duration::from_secs(20);
    let started = Instant::now();
    let halt = |on| Agents::change(&shop.butter.file, |agents| agents.stopped = on).unwrap();
    let said = std::thread::scope(|scope| {
        let asking = scope.spawn(|| shop.send("1-login", "local"));
        while shop.live().asks().is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        halt(true);
        asking.join().unwrap()
    });
    has(&said.unwrap_err(), &["the user stopped agents"]);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(shop.live().asks(), []);
    has(
        &shop.call("list_requests", json!({})).unwrap_err(),
        &["the user stopped agents"],
    );
    halt(false);
    shop.call("list_requests", json!({})).unwrap();
    assert_eq!(shop.asked(), 0);
}

#[test]
fn the_app_is_told_what_agents_do() {
    let shop = Shop::new();
    shop.write(
        "3-key.test.js",
        "test('a', () => { expect(res.status).to.equal(200); });\ntest('b', () => { expect(res.status).to.equal(1); });\n",
    );
    shop.send("3-key", "local").unwrap();
    shop.request("4-away", "GET", "/away", "");
    shop.send("4-away", "local").unwrap_err();
    shop.permit(|p| {
        p.files = FileChanges::Everything;
        p.set_rule(Some("staging"), shop.rule(Access::Off));
    });
    shop.send("3-key", "staging").unwrap_err();
    shop.call(
        "set_tests",
        json!({"request": "3-key", "version": shop.version("3-key"), "tests": "test('c', () => { expect(res.status).to.equal(200); });"}),
    )
    .unwrap();
    shop.call(
        "write_request",
        json!({"name": "New one", "url": "{{base}}/new"}),
    )
    .unwrap();

    let live = shop.live();
    let all = live.activity();
    assert!(all.iter().all(|a| a.agent == "Claude Code"));
    let history = shop.history();
    assert_eq!(history.len(), 2);
    assert!(
        history
            .iter()
            .all(|s| s.agent.as_deref() == Some("Claude Code"))
    );
    let dids: Vec<&Did> = all.iter().map(|a| &a.did).collect();
    let [
        Did::Changed {
            what: Changed::Created,
            files: made,
            ..
        },
        Did::Changed {
            what: Changed::Tests,
            files,
            ..
        },
        Did::Refused {
            why: off,
            answer: None,
            ..
        },
        Did::Refused { why: away, .. },
        Did::Sent {
            status: Some(200),
            passed: 1,
            checks: 2,
            entry: Some(entry),
            ..
        },
    ] = dids[..]
    else {
        panic!("{all:#?}")
    };
    assert_eq!(entry, &history[1].id);
    assert_eq!(off, "agents may not send with the environment `staging`.");
    has(away, &["127.0.0.2:9"]);
    lacks(away, &["The user can change this"]);
    assert_eq!((made.len(), &made[0].before), (1, &None));
    assert_eq!(files[0].path, "3-key.test.js");
    // Both are undone from the app.
    live.undo(&all[1].id, &shop.root()).unwrap();
    has(&shop.read("3-key.test.js"), &["test('b'"]);
    live.undo(&all[0].id, &shop.root()).unwrap();
    assert!(!shop.root().join(&made[0].path).exists());
    // No secret is on the disk.
    let kept = fs::read_to_string(live.dir().join("activity.jsonl")).unwrap();
    lacks(&kept, &["s3cret"]);
    let base = shop.dir.path().join("state/history");
    let store = Store::for_collection(&base, &shop.root(), history::Limits::default());
    let entry = store.load(entry).unwrap();
    lacks(&serde_json::to_string(&entry).unwrap(), &["s3cret"]);

    // Without a history the app still shows that it was sent.
    fs::write(
        shop.dir.path().join("settings.json"),
        r#"{"keepHistory": false}"#,
    )
    .unwrap();
    shop.send("1-login", "local").unwrap();
    assert_eq!(shop.history().len(), 2);
    assert!(matches!(
        live.activity()[0].did,
        Did::Sent { entry: None, .. }
    ));
}
