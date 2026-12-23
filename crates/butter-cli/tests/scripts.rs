//! `butter run` with scripts: the real binary against a local server.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

/// A server that answers every request with what it received: the method,
/// the path and the headers, as JSON.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0;
            let mut headers = serde_json::Map::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    let name = name.trim().to_ascii_lowercase();
                    if name == "content-length" {
                        length = value.trim().parse().unwrap();
                    }
                    headers.insert(name, value.trim().into());
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut parts = request_line.split(' ');
            let method = parts.next().unwrap_or("GET").to_owned();
            let path = parts.next().unwrap_or("/").to_owned();
            let status = if path.starts_with("/missing") {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let text = serde_json::json!({
                "method": method,
                "path": path,
                "headers": headers,
                "body": String::from_utf8_lossy(&body),
            })
            .to_string();
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{text}",
                text.len()
            );
        }
    });
    format!("http://{address}")
}

fn write_files(dir: &Path, files: &[(&str, String)]) {
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

fn butter(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir)
        .args(args)
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A `.bru` collection whose scripts sit at every level.
fn bru_collection(base: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            ("bruno.json", r#"{"name": "Scripted"}"#.to_owned()),
            (
                "environments/local.bru",
                format!("vars {{\n  base: {base}\n}}\n"),
            ),
            (
                "collection.bru",
                "headers {\n  X-Team: core\n}\n\nscript:pre-request {\n  bru.setVar(\"order\", \"collection\");\n  console.log(\"team\", req.getHeader(\"x-team\"));\n}\n\nscript:post-response {\n  bru.setVar(\"order\", bru.getVar(\"order\") + \",collection-post\");\n}\n".to_owned(),
            ),
            (
                "orders/folder.bru",
                "meta {\n  name: Orders\n}\n\nscript:pre-request {\n  bru.setVar(\"order\", bru.getVar(\"order\") + \",folder\");\n}\n\nscript:post-response {\n  bru.setVar(\"order\", bru.getVar(\"order\") + \",folder-post\");\n}\n".to_owned(),
            ),
            (
                "orders/1-create.bru",
                "meta {\n  name: Create order\n  seq: 1\n}\n\npost {\n  url: {{base}}/orders\n  body: json\n}\n\nbody:json {\n  {\"item\": \"tea\"}\n}\n\nscript:pre-request {\n  bru.setVar(\"order\", bru.getVar(\"order\") + \",request\");\n  req.setHeader(\"X-Trace\", bru.getVar(\"order\"));\n  req.deleteHeader(\"X-Team\");\n}\n\nscript:post-response {\n  bru.setVar(\"order\", bru.getVar(\"order\") + \",request-post\");\n  bru.setVar(\"echoed\", res.body.method);\n}\n\ntests {\n  test(\"the trace went out\", function () {\n    expect(res.body.headers[\"x-trace\"]).to.equal(\"collection,folder,request\");\n  });\n  test(\"the team header was taken off\", function () {\n    expect(res.body.headers).to.not.have.property(\"x-team\");\n  });\n  test(\"post scripts ran from the request out\", function () {\n    expect(bru.getVar(\"order\")).to.equal(\"collection,folder,request,request-post,folder-post,collection-post\");\n  });\n}\n".to_owned(),
            ),
            (
                "orders/2-check.bru",
                "meta {\n  name: Check order\n  seq: 2\n}\n\nget {\n  url: {{base}}/check/{{echoed}}\n}\n\ntests {\n  test(\"the value set before came through\", function () {\n    expect(res.body.path).to.equal(\"/check/POST\");\n  });\n  test(\"this one fails\", function () {\n    expect(res.status).to.equal(201);\n  });\n}\n".to_owned(),
            ),
        ],
    );
    dir
}

#[test]
fn scripts_run_in_order_around_each_send_and_tests_decide_the_exit_code() {
    let base = server();
    let dir = bru_collection(&base);
    let output = butter(
        dir.path(),
        &["run", ".", "--env", "local", "--color", "never"],
    );
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    assert!(out.contains("│ team core"), "{out}");
    assert!(out.contains("✓ the trace went out"), "{out}");
    assert!(out.contains("✓ the team header was taken off"), "{out}");
    assert!(
        out.contains("✓ post scripts ran from the request out"),
        "{out}"
    );
    assert!(out.contains("✓ the value set before came through"), "{out}");
    assert!(out.contains("✗ this one fails"), "{out}");
    assert!(out.contains("expected 201"), "{out}");
    assert!(out.contains("actual   200"), "{out}");
    assert!(out.contains("orders/2-check.bru:"), "{out}");
    assert!(out.contains("5 tests: 4 passed, 1 failed"), "{out}");
}

#[test]
fn json_output_has_each_request_s_scripts() {
    let base = server();
    let dir = bru_collection(&base);
    let output = butter(
        dir.path(),
        &["run", ".", "--env", "local", "--output", "json"],
    );
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["summary"]["tests"]["passed"], 4);
    assert_eq!(json["summary"]["tests"]["failed"], 1);
    let first = &json["requests"][0];
    assert_eq!(first["passed"], true);
    let runs = first["scripts"]["runs"].as_array().unwrap();
    let phases: Vec<&str> = runs.iter().map(|r| r["phase"].as_str().unwrap()).collect();
    assert_eq!(phases, ["pre-request", "post-response", "tests"]);
    assert_eq!(runs[0]["logs"][0]["text"], "team core");
    assert_eq!(runs[0]["logs"][0]["level"], "log");
    let second = &json["requests"][1];
    assert_eq!(second["passed"], false);
    let tests = second["scripts"]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["phase"] == "tests")
        .unwrap();
    let failed = &tests["tests"][1];
    assert_eq!(failed["name"], "this one fails");
    assert_eq!(failed["failure"]["expected"], "201");
    assert_eq!(failed["failure"]["location"]["file"], "orders/2-check.bru");
}

#[test]
fn a_failed_pre_request_script_stops_the_send_and_says_where() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "collection.butter",
                "format = 1\nname = \"Broken\"\n".to_owned(),
            ),
            (
                "ping.butter",
                format!("name = \"Ping\"\nmethod = \"GET\"\nurl = \"{base}/ping\"\n"),
            ),
            (
                "ping.pre.js",
                "const ok = true;\nthrow new Error(\"no token yet\");\n".to_owned(),
            ),
        ],
    );
    let output = butter(dir.path(), &["run", "ping.butter", "--color", "never"]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    assert!(out.contains("the pre-request script failed"), "{out}");
    assert!(out.contains("no token yet"), "{out}");
    assert!(out.contains("ping.pre.js:2"), "{out}");

    // With --quiet, the reason goes to standard error.
    let output = butter(
        dir.path(),
        &["run", "ping.butter", "--quiet", "--color", "never"],
    );
    let err = stderr(&output);
    assert!(err.contains("Ping: the pre-request script failed"), "{err}");
    assert!(err.contains("no token yet (ping.pre.js:2)"), "{err}");
}

#[test]
fn sidecar_scripts_run_and_refused_python_ones_are_noted() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            ("collection.butter", "format = 1\nname = \"Sidecars\"\n".to_owned()),
            (
                "collection.pre.js",
                "vars.set(\"stamp\", 42);\n".to_owned(),
            ),
            (
                "users/folder.butter",
                "name = \"Users\"\n".to_owned(),
            ),
            (
                "users/folder.test.js",
                "test(\"the folder's tests run too\", () => expect(res.status).to.equal(200));\n"
                    .to_owned(),
            ),
            (
                "users/list.butter",
                format!("name = \"List users\"\nmethod = \"GET\"\nurl = \"{base}/users/{{{{stamp}}}}\"\n"),
            ),
            (
                "users/list.test.js",
                "test(\"runtime values keep their type\", () => {\n  expect(vars.get(\"stamp\")).to.equal(42);\n  expect(res.body.path).to.equal(\"/users/42\");\n});\n".to_owned(),
            ),
            ("users/list.post.py", "print('later')\n".to_owned()),
        ],
    );
    // Running this collection's Python scripts was refused on this machine.
    let state = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(state.path().join("butter")).unwrap();
    fs::write(
        state.path().join("butter/python-trust.json"),
        serde_json::json!({ "collections": { root.to_string_lossy(): false } }).to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir.path())
        .args(["run", ".", "--color", "never"])
        .env("XDG_STATE_HOME", state.path())
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .output()
        .unwrap();
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    assert!(out.contains("✓ the folder's tests run too"), "{out}");
    assert!(out.contains("✓ runtime values keep their type"), "{out}");
    assert!(
        out.contains("! `users/list.post.py` didn't run: this collection's Python scripts are set not to run on this machine"),
        "{out}"
    );
    // Folder tests run before the request's.
    let folder = out.find("the folder's tests").unwrap();
    let own = out.find("runtime values keep").unwrap();
    assert!(folder < own, "{out}");
}

#[test]
fn scripts_can_skip_a_request_stop_the_run_and_save_to_the_environment() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            ("bruno.json", r#"{"name": "Runner"}"#.to_owned()),
            (
                "environments/local.bru",
                format!("vars {{\n  base: {base}\n}}\n"),
            ),
            (
                "1-skip.bru",
                "meta {\n  name: Skip me\n  seq: 1\n}\n\nget {\n  url: {{base}}/skip\n}\n\nscript:pre-request {\n  bru.runner.skipRequest();\n}\n".to_owned(),
            ),
            (
                "2-save.bru",
                "meta {\n  name: Save\n  seq: 2\n}\n\nget {\n  url: {{base}}/save\n}\n\nscript:post-response {\n  bru.setEnvVar(\"lastPath\", res.body.path, { persist: true });\n  bru.runner.stopExecution();\n}\n".to_owned(),
            ),
            (
                "3-never.bru",
                "meta {\n  name: Never\n  seq: 3\n}\n\nget {\n  url: {{base}}/never\n}\n".to_owned(),
            ),
        ],
    );
    let output = butter(
        dir.path(),
        &["run", ".", "--env", "local", "--color", "never"],
    );
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    assert!(
        out.contains("Skip me  skipped by its pre-request script"),
        "{out}"
    );
    assert!(!out.contains("Never  "), "{out}");
    assert!(out.contains("1 passed, 2 not run"), "{out}");
    let env = fs::read_to_string(dir.path().join("environments/local.bru")).unwrap();
    assert!(env.contains("lastPath: /save"), "{env}");
    assert!(env.contains(&format!("base: {base}")), "{env}");
}

#[test]
fn secret_values_are_hidden_in_logs_and_test_results() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            ("collection.butter", "format = 1\nname = \"Secrets\"\n".to_owned()),
            (
                "environments/local.butter",
                format!("vars = [\n  {{ name = \"base\", value = \"{base}\" }},\n]\nsecrets = [\"apiKey\"]\n"),
            ),
            (
                "ping.butter",
                "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping\"\n".to_owned(),
            ),
            (
                "ping.test.js",
                "console.log(\"key is\", vars.get(\"apiKey\"));\ntest(\"key\", () => expect(vars.get(\"apiKey\")).to.equal(\"other\"));\n".to_owned(),
            ),
        ],
    );
    let output = Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir.path())
        .args(["run", "ping.butter", "--env", "local", "--color", "never"])
        .args(["--env-var", "apiKey=s3cr3t-value"])
        .output()
        .unwrap();
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    assert!(!out.contains("s3cr3t-value"), "{out}");
    assert!(out.contains("key is ••••••"), "{out}");
}

#[test]
fn assertions_decide_whether_a_request_passed_even_for_a_404() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            ("bruno.json", r#"{"name": "Checks"}"#.to_owned()),
            (
                "1-gone.bru",
                format!(
                    "meta {{\n  name: Gone\n  seq: 1\n}}\n\nget {{\n  url: {base}/missing\n}}\n\nassert {{\n  res.status: eq 404\n  res.body.path: startsWith /missing\n  res.headers.content-type: contains json\n}}\n"
                ),
            ),
            (
                "2-wrong.bru",
                format!(
                    "meta {{\n  name: Wrong\n  seq: 2\n}}\n\nget {{\n  url: {base}/here\n}}\n\nassert {{\n  res.status: eq 200\n  res.body.method: eq POST\n}}\n"
                ),
            ),
        ],
    );
    let output = butter(dir.path(), &["run", ".", "--color", "never"]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    assert!(out.contains("✓ GET     Gone"), "{out}");
    assert!(out.contains("✓ res.status eq 404"), "{out}");
    assert!(
        out.contains("✓ res.headers.content-type contains json"),
        "{out}"
    );
    assert!(out.contains("✗ GET     Wrong"), "{out}");
    assert!(out.contains("✗ res.body.method eq POST"), "{out}");
    assert!(out.contains("expected \"GET\" to equal \"POST\""), "{out}");
    assert!(out.contains("2-wrong.bru:12"), "{out}");
    assert!(out.contains("5 assertions: 4 passed, 1 failed"), "{out}");

    let output = butter(dir.path(), &["run", "1-gone.bru", "--output", "json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let assertions = &json["requests"][0]["scripts"]["assertions"];
    assert_eq!(assertions[0]["target"], "res.status");
    assert_eq!(assertions[0]["operator"], "eq");
    assert_eq!(assertions[0]["expected"], "404");
    assert_eq!(assertions[0]["passed"], true);
    assert_eq!(json["summary"]["assertions"]["passed"], 3);
}

#[test]
fn dynamic_values_are_sent_and_listed() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "collection.butter",
                "format = 1\nname = \"Dynamic\"\n".to_owned(),
            ),
            (
                "make.butter",
                format!(
                    "name = \"Make\"\nmethod = \"GET\"\nurl = \"{base}/items/{{{{$randomInt}}}}\"\nheaders = [\n  {{ name = \"X-Id\", value = \"{{{{$uuid}}}}\" }},\n]\nassertions = [\n  {{ check = \"res.body.headers.x-id\", expect = \"matches ^[0-9a-f-]{{36}}$\" }},\n]\n"
                ),
            ),
        ],
    );
    let output = butter(dir.path(), &["run", "make.butter", "--output", "json"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let request = &json["requests"][0];
    let generated = request["generated"].as_array().unwrap();
    assert_eq!(generated[0]["name"], "$randomInt");
    assert_eq!(generated[1]["name"], "$uuid");
    let id = generated[1]["value"].as_str().unwrap();
    assert_eq!(request["response"]["status"], 200);
    assert!(request["scripts"].get("generated").is_none());
    // The server echoed the header: the value listed is the one sent.
    assert_eq!(
        request["scripts"]["assertions"][0]["actual"],
        format!("\"{id}\"")
    );
    let url = request["url"].as_str().unwrap();
    assert!(
        url.ends_with(&format!(
            "/items/{}",
            generated[0]["value"].as_str().unwrap()
        )),
        "{url}"
    );

    let output = butter(
        dir.path(),
        &["run", "make.butter", "--timeline", "--color", "never"],
    );
    let out = stdout(&output);
    assert!(out.contains("  $uuid "), "{out}");
    assert!(out.contains("  $randomInt "), "{out}");
}
