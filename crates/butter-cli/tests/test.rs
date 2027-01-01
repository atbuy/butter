//! `butter test`: the real binary against a local server, with its reports,
//! filters, rounds and secrets from the environment.

mod support;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;

/// A server that answers with the method and path it got, as JSON; paths
/// starting `/missing` get a 404.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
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
            let text = serde_json::json!({ "method": method, "path": path }).to_string();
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
    support::command()
        .current_dir(dir)
        .args(args)
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .env_remove("token")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A `.butter` collection: a tagged health check, two orders requests (one
/// that gets a 404 with nothing to expect it), and an item looked up by a
/// data file's `sku`.
fn collection(base: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_files(
        dir.path(),
        &[
            (
                "collection.butter",
                "format = 1\nname = \"Shop\"\n".to_owned(),
            ),
            (
                "environments/ci.butter",
                format!(
                    "vars = [\n  {{ name = \"base\", value = \"{base}\" }},\n]\n\nsecrets = [\"token\"]\n"
                ),
            ),
            (
                "health.butter",
                "name = \"Health\"\norder = 1\ntags = [\"smoke\"]\nmethod = \"GET\"\nurl = \"{{base}}/health?key={{token}}\"\n\nassertions = [\n  { check = \"res.status\", expect = \"eq 200\" },\n]\n".to_owned(),
            ),
            (
                "orders/folder.butter",
                "name = \"Orders\"\norder = 2\n".to_owned(),
            ),
            (
                "orders/list.butter",
                "name = \"List orders\"\norder = 1\ntags = [\"orders\"]\nmethod = \"GET\"\nurl = \"{{base}}/orders\"\n".to_owned(),
            ),
            (
                "orders/list.test.js",
                "test(\"the path came back\", () => {\n  expect(res.body.path).to.equal(\"/orders\");\n});\ntest(\"this one fails\", () => {\n  expect(res.status).to.equal(201);\n});\n".to_owned(),
            ),
            (
                "orders/missing.butter",
                "name = \"Missing <order>\"\norder = 2\nmethod = \"GET\"\nurl = \"{{base}}/missing\"\n".to_owned(),
            ),
            (
                "items/folder.butter",
                "name = \"Items\"\norder = 3\n".to_owned(),
            ),
            (
                "items/get.butter",
                "name = \"Get item\"\ntags = [\"data\"]\nmethod = \"GET\"\nurl = \"{{base}}/items/{{sku}}\"\n".to_owned(),
            ),
            (
                "items/get.test.js",
                "test(\"the sku went out\", () => {\n  const row = pm.iterationData.has(\"sku\") ? pm.iterationData.get(\"sku\") : bru.getEnvVar(\"sku\") ?? \"\";\n  expect(res.body.path.startsWith(\"/items/\" + row)).to.equal(true);\n});\n".to_owned(),
            ),
            ("rows.csv", "sku,qty\nTPS-001,1\nTPS-002,4\n".to_owned()),
            ("vars.env", "# for CI\nsku=FROM-FILE\nexport extra=\"quoted value\"\n".to_owned()),
        ],
    );
    dir
}

#[test]
fn every_report_is_written_and_failures_set_the_exit_code() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &[
            "test",
            "--env",
            "ci",
            "--env-var",
            "token=s3cr3t",
            "--env-file",
            "vars.env",
            "--color",
            "never",
            "-r",
            "junit=reports/junit.xml",
            "-r",
            "html=reports/report.html",
            "-r",
            "json=reports/report.json",
        ],
    );
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    // Pretty lines still go to the terminal, with the failures again at the end.
    assert!(out.contains("Shop · ci · 4 requests"), "{out}");
    assert!(out.contains("4 requests: 2 passed, 2 failed"), "{out}");
    assert!(out.contains("Failed\n  ✗ Orders / List orders: 1 test failed\n  ✗ Orders / Missing <order>: 404 Not Found"), "{out}");
    assert!(!out.contains("s3cr3t"), "{out}");

    let junit = fs::read_to_string(dir.path().join("reports/junit.xml")).unwrap();
    assert!(junit.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"Shop\" tests=\"5\" failures=\"2\" errors=\"0\" skipped=\"0\""), "{junit}");
    assert!(
        junit.contains("<testsuite name=\"Health\" tests=\"1\" failures=\"0\""),
        "{junit}"
    );
    assert!(
        junit.contains("<testcase name=\"res.status eq 200\" classname=\"Health\""),
        "{junit}"
    );
    assert!(junit.contains("<testcase name=\"this one fails\" classname=\"Orders / List orders\" time=\"0.000\">\n      <failure message=\"expected 200 to equal 201\" type=\"assertion\">expected 200 to equal 201\nexpected: 201\nactual: 200\nat orders/list.test.js:5</failure>"), "{junit}");
    assert!(
        junit.contains("<testsuite name=\"Orders / Missing &lt;order&gt;\""),
        "{junit}"
    );
    assert!(
        junit.contains("<failure message=\"404 Not Found\""),
        "{junit}"
    );
    // The secret is masked, and the env file's value filled the URL.
    assert!(junit.contains("/health?key=••••••\""), "{junit}");
    assert!(junit.contains("/items/FROM-FILE\""), "{junit}");
    assert!(!junit.contains("s3cr3t"), "{junit}");

    let html = fs::read_to_string(dir.path().join("reports/report.html")).unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("<h1>Shop</h1>"), "{html}");
    assert!(html.contains("Failed only (2)"), "{html}");
    assert!(html.contains("Missing &lt;order&gt;"), "{html}");
    assert!(!html.contains("<script"), "no scripts in the report");
    assert!(!html.contains("s3cr3t"));

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("reports/report.json")).unwrap())
            .unwrap();
    assert_eq!(json["summary"]["passed"], 2);
    assert_eq!(json["summary"]["failed"], 2);
    assert_eq!(json["summary"]["tests"]["failed"], 1);
    assert_eq!(json["requests"].as_array().unwrap().len(), 4);
    assert!(!json.to_string().contains("s3cr3t"));
}

#[test]
fn tags_and_patterns_choose_the_requests() {
    let base = server();
    let dir = collection(&base);
    let run = |extra: &[&str]| {
        let mut args = vec![
            "test",
            ".",
            "--env",
            "ci",
            "--env-var",
            "sku=X",
            "--color",
            "never",
        ];
        args.extend_from_slice(extra);
        butter(dir.path(), &args)
    };

    let output = run(&["--tag", "smoke"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("Shop · ci\n"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("Health"));

    let output = run(&["--tag", "SMOKE,data"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(
        stdout(&output).contains("2 requests: 2 passed"),
        "{}",
        stdout(&output)
    );

    let output = run(&["--exclude", "orders"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(!stdout(&output).contains("List orders"));

    let output = run(&["--include", "orders/**", "--exclude-tag", "orders"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).contains("Missing <order>"));
    assert!(!stdout(&output).contains("List orders"));

    let output = run(&["--include", "**/l*.butter"]);
    assert!(
        stdout(&output).contains("List orders"),
        "{}",
        stdout(&output)
    );
    assert!(!stdout(&output).contains("Health"));

    let output = run(&["--tag", "nightly", "--include", "orders"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "error: no request in `.` matches --include orders --tag nightly\n"
    );
}

#[test]
fn a_data_file_runs_a_round_for_each_row() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &[
            "test", "items", "--env", "ci", "--data", "rows.csv", "--delay", "10ms", "--color",
            "never", "-r", "json",
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}{}",
        stdout(&output),
        stderr(&output)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["rounds"], 2);
    let requests = json["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["round"], 1);
    assert_eq!(requests[1]["round"], 2);
    assert!(
        requests[1]["url"]
            .as_str()
            .unwrap()
            .ends_with("/items/TPS-002")
    );

    let output = butter(
        dir.path(),
        &[
            "test", "items", "--env", "ci", "--data", "rows.csv", "--color", "never",
        ],
    );
    let out = stdout(&output);
    assert!(out.starts_with("Shop · ci · 2 rounds\n"), "{out}");
    assert!(
        out.contains("Round 1 of 2 · sku = TPS-001, qty = 1"),
        "{out}"
    );
    assert!(
        out.contains("Round 2 of 2 · sku = TPS-002, qty = 4"),
        "{out}"
    );

    // Iterations repeat the run.
    let output = butter(
        dir.path(),
        &[
            "test",
            "health.butter",
            "--env",
            "ci",
            "-n",
            "3",
            "--env-var",
            "token=x",
            "-r",
            "json",
        ],
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["summary"]["passed"], 3);

    // A data file that can't be used.
    fs::write(dir.path().join("bad.csv"), "sku,qty\nA\"B,1\n\"open\n").unwrap();
    let output = butter(
        dir.path(),
        &["test", "items", "--env", "ci", "--data", "bad.csv"],
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "error: the data file bad.csv opens a quote on line 3 that never closes\n"
    );
}

#[test]
fn secrets_come_from_the_environment_and_stay_hidden() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &[
            "test",
            "health.butter",
            "--env",
            "ci",
            "--env-var",
            "token",
            "-r",
            "json",
        ],
    );
    // `--env-var token` with no value reads the variable `token`, which
    // isn't set.
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output)
            .contains("the environment variable token isn't set: set it, or give token=VALUE"),
        "{}",
        stderr(&output)
    );

    let output = support::command()
        .current_dir(dir.path())
        .args([
            "test",
            "health.butter",
            "--env",
            "ci",
            "--env-var",
            "token",
            "-r",
            "json",
        ])
        .env("token", "s3cr3t-from-ci")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("/health?key=••••••"), "{text}");
    assert!(!text.contains("s3cr3t"), "{text}");
}

#[test]
fn reports_are_checked_before_anything_is_sent() {
    let dir = collection("http://127.0.0.1:9");
    let output = butter(dir.path(), &["test", "-r", "json", "-r", "html"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output)
            .contains("only one report can go to standard output, but json and html would")
    );

    let output = butter(dir.path(), &["test", "-r", "tap"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output)
            .contains("`tap` is not a report format: choose pretty, json, junit or html")
    );

    let output = butter(dir.path(), &["test", "--data", "rows.csv", "-n", "2"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("cannot be used with"),
        "{}",
        stderr(&output)
    );
}

/// `butter` with its settings and state in `home`, so answers it keeps
/// stay there.
fn butter_at_home(dir: &Path, home: &Path, args: &[&str]) -> Output {
    support::command()
        .current_dir(dir)
        .args(args)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env_remove("BUTTER_PYTHON")
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .output()
        .unwrap()
}

#[test]
fn python_scripts_run_once_they_are_allowed() {
    if butter_core::python::system_python().is_none() {
        return;
    }
    let base = server();
    let dir = collection(&base);
    write_files(
        dir.path(),
        &[(
            "orders/list.test.py",
            "@test(\"python sees the path\")\ndef _():\n    expect(res(\"path\")).to.equal(\"/orders\")\n\n@test(\"python fails too\")\ndef _():\n    assert res.status == 201\n".to_owned(),
        )],
    );
    let home = tempfile::tempdir().unwrap();
    let args = [
        "test",
        "orders/list.butter",
        "--env",
        "ci",
        "--color",
        "never",
    ];

    // No one to ask, and no flag: nothing is sent.
    let output = butter_at_home(dir.path(), home.path(), &args);
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    let err = stderr(&output);
    assert!(err.contains("has Python scripts"), "{err}");
    assert!(err.contains("--allow-python"), "{err}");

    let mut allowed = args.to_vec();
    allowed.extend(["--allow-python", "--python", "system", "-r", "json"]);
    let output = butter_at_home(dir.path(), home.path(), &allowed);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&out).unwrap();
    let runs = json["requests"][0]["scripts"].to_string();
    assert!(runs.contains("python sees the path"), "{runs}");
    assert!(runs.contains("assert res.status == 201 failed"), "{runs}");
    assert!(runs.contains("orders/list.test.py"), "{runs}");
    assert_eq!(json["summary"]["tests"]["failed"], 2);

    // A path that isn't a Python is explained.
    let mut missing = args.to_vec();
    missing.extend(["--allow-python", "--python", "/no/such/python"]);
    let output = butter_at_home(dir.path(), home.path(), &missing);
    let out = stdout(&output);
    assert!(
        out.contains("there is no Python at /no/such/python"),
        "{out}"
    );
}

#[test]
fn several_at_once_are_reported_in_the_usual_order() {
    // Answers the four requests in the opposite order: none before all four
    // are there.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        loop {
            let mut group = Vec::new();
            while group.len() < 4 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let first = line.clone();
                while line.trim() != "" {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                group.push((first, reader.into_inner()));
            }
            // The first of the run last.
            group.sort_by_key(|(line, _)| line.contains("/orders"));
            for (_, mut stream) in group {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
    });
    let dir = collection(&base);
    fs::remove_file(dir.path().join("orders/list.test.js")).unwrap();
    fs::remove_file(dir.path().join("items/get.test.js")).unwrap();
    let args = [
        "test",
        ".",
        "--env",
        "ci",
        "--env-var",
        "token=t",
        "--env-var",
        "sku=1",
        "-n",
        "2",
        "--at-once",
        "4",
        "--color",
        "never",
        "-r",
        "json",
        "-r",
        "junit=out.xml",
    ];
    let output = butter(dir.path(), &args);
    let text = format!("{}{}", stdout(&output), stderr(&output));
    assert_eq!(output.status.code(), Some(0), "{text}");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let ran: Vec<String> = json["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r["round"], r["name"].as_str().unwrap()))
        .collect();
    let names = ["List orders", "Missing <order>", "Get item", "Health"];
    let expected: Vec<String> = [1, 2]
        .iter()
        .flat_map(|round| names.map(|name| format!("{round} {name}")))
        .collect();
    assert_eq!(ran, expected);

    let output = butter(dir.path(), &["test", ".", "--at-once", "0"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn tests_that_cannot_fail_fail_the_run_when_asked() {
    let base = server();
    let dir = collection(&base);
    write_files(
        dir.path(),
        &[(
            "health.test.js",
            "test(\"it answers\", () => { expect(res).to.exist; });\n".to_owned(),
        )],
    );
    let run = |more: &[&str]| {
        let mut args = vec![
            "test",
            "health.butter",
            "--env",
            "ci",
            "--env-var",
            "token=t0ps3cret",
        ];
        args.extend(more);
        butter(dir.path(), &args)
    };
    assert_eq!(run(&[]).status.code(), Some(0));
    let output = run(&["--check-tests", "-r", "pretty", "-r", "junit=j.xml"]);
    let text = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{text}{}", stderr(&output));
    assert!(text.contains("✗ “it answers” can fail"), "{text}");
    assert!(
        text.contains("changed responses, so it can't notice"),
        "{text}"
    );
    assert!(!text.contains("res.status eq 200” can fail"), "{text}");
    assert!(
        text.contains("no test notices when res.body.method is missing"),
        "{text}"
    );
    let junit = fs::read_to_string(dir.path().join("j.xml")).unwrap();
    assert!(junit.contains("it answers” can fail"), "{junit}");
    for more in [["--at-once", "4"], ["--iterations", "2"]] {
        let output = run(&[&["--check-tests"][..], &more[..]].concat());
        assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    }

    fs::remove_file(dir.path().join("health.test.js")).unwrap();
    let output = run(&["--check-tests"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(stdout(&output).contains("✓ every test can fail"));
}

#[test]
fn skipped_tests_are_in_every_report() {
    let base = server();
    let dir = tempfile::tempdir().unwrap();
    let request = |name: &str, path: &str| {
        format!("name = \"{name}\"\nmethod = \"GET\"\nurl = \"{base}/{path}\"\n")
    };
    let skips =
        "test(\"later\", () => skip(\"not <built> yet\"));\ntest(\"no reason\", () => skip());\n";
    write_files(
        dir.path(),
        &[
            (
                "collection.butter",
                "format = 1\nname = \"Shop\"\n".to_owned(),
            ),
            ("a.butter", request("Some", "a")),
            (
                "a.test.js",
                format!("{skips}test(\"runs\", () => expect(res.status).to.equal(200));\n"),
            ),
            // With every test skipped, the status decides.
            ("b.butter", request("All", "b")),
            ("b.test.js", skips.to_owned()),
        ],
    );
    let run = || {
        butter(
            dir.path(),
            &[
                "test",
                "--color",
                "never",
                "-r",
                "pretty",
                "-r",
                "junit=junit.xml",
                "-r",
                "html=report.html",
                "-r",
                "json=report.json",
            ],
        )
    };
    let output = run();
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    for part in [
        "– later (skipped: not <built> yet)\n",
        "– no reason (skipped)\n",
        "✓ runs\n",
        "2 requests: 2 passed",
        "5 tests: 1 passed, 4 skipped\n",
    ] {
        assert!(out.contains(part), "{part}: {out}");
    }
    let read = |file: &str| fs::read_to_string(dir.path().join(file)).unwrap();
    let junit = read("junit.xml");
    for part in [
        "<testsuites name=\"Shop\" tests=\"6\" failures=\"0\" errors=\"0\" skipped=\"4\"",
        "<skipped message=\"not &lt;built&gt; yet\"/>",
        "<skipped/>",
        "<testcase name=\"response\" classname=\"All\"",
    ] {
        assert!(junit.contains(part), "{part}: {junit}");
    }
    let html = read("report.html");
    for part in [
        "– later (skipped: not &lt;built&gt; yet)",
        "<span class=\"warn\">4 skipped</span>",
        "<span class=\"skip\">2 skipped</span><span class=\"pass\">1/1</span>",
    ] {
        assert!(html.contains(part), "{part}: {html}");
    }
    let json: serde_json::Value = serde_json::from_str(&read("report.json")).unwrap();
    assert_eq!(
        json["summary"]["tests"],
        serde_json::json!({ "passed": 1, "failed": 0, "skipped": 4 })
    );
    assert!(json.to_string().contains("\"skipped\":\"not <built> yet\""));

    write_files(dir.path(), &[("b.butter", request("All", "missing"))]);
    let output = run();
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}");
    assert!(out.contains("✗ All: 404 Not Found"), "{out}");
    assert!(read("junit.xml").contains("<failure message=\"404 Not Found\""));
}
