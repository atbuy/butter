//! `butter run`, end to end: the real binary against a local server.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

/// A server answering by path, on its own thread, for the whole test.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut length = 0;
            let mut authorization = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if lower.starts_with("authorization:") {
                    line[14..].trim().clone_into(&mut authorization);
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let path = request_line.split(' ').nth(1).unwrap_or("/").to_owned();
            let (status, text) = match path.as_str() {
                "/login" => ("200 OK", r#"{"token":"abc"}"#.to_owned()),
                "/me" if authorization == "Bearer abc" => {
                    ("200 OK", r#"{"name":"Ada"}"#.to_owned())
                }
                "/me" => ("401 Unauthorized", r#"{"error":"no token"}"#.to_owned()),
                "/echo" => ("200 OK", format!(r#"{{"auth":"{authorization}"}}"#)),
                _ => ("404 Not Found", "{}".to_owned()),
            };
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

/// A collection with an environment pointing at `base`.
fn collection(base: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("bruno.json", r#"{"name": "Test API"}"#.to_owned()),
        (
            "environments/local.bru",
            format!("vars {{\n  base: {base}\n}}\nvars:secret [\n  apiToken\n]\n"),
        ),
        (
            "1-login.bru",
            "meta {\n  name: Log in\n  seq: 1\n}\n\npost {\n  url: {{base}}/login\n  body: json\n}\n\nbody:json {\n  {\"user\": \"ada\"}\n}\n\nvars:post-response {\n  token: res.body.token\n}\n".to_owned(),
        ),
        (
            "2-me.bru",
            "meta {\n  name: Who am I\n  seq: 2\n}\n\nget {\n  url: {{base}}/me\n  auth: bearer\n}\n\nauth:bearer {\n  token: {{token}}\n}\n".to_owned(),
        ),
        (
            "3-echo.bru",
            "meta {\n  name: Echo\n  seq: 3\n}\n\nget {\n  url: {{base}}/echo\n  auth: bearer\n}\n\nauth:bearer {\n  token: {{apiToken}}\n}\n".to_owned(),
        ),
    ];
    for (path, text) in files {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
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

#[test]
fn a_folder_runs_in_order_and_captured_values_carry_over() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &["run", ".", "--env", "local", "--env-var", "apiToken=s3cret"],
    );
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "Test API · local · 3 requests");
    assert!(
        lines[2].starts_with("  ✓ POST    Log in    200 OK"),
        "{out}"
    );
    assert!(
        lines[3].starts_with("  ✓ GET     Who am I  200 OK"),
        "{out}"
    );
    assert!(
        lines[4].starts_with("  ✓ GET     Echo      200 OK"),
        "{out}"
    );
    assert!(out.contains("3 requests: 3 passed · "), "{out}");
    // Not a terminal: no colour codes.
    assert!(!out.contains('\x1b'), "{out:?}");
}

#[test]
fn a_4xx_response_fails_the_run() {
    let base = server();
    let dir = collection(&base);
    let output = butter(dir.path(), &["run", "2-me.bru", "--env", "local"]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}");
    assert!(
        out.contains("✗ GET     Who am I  401 Unauthorized"),
        "{out}"
    );
    assert!(
        out.contains("! {{token}} has no value in the auth"),
        "{out}"
    );
    // A single request has no summary.
    assert!(!out.contains("requests:"), "{out}");
}

#[test]
fn no_response_exits_with_3() {
    let dir = collection("http://127.0.0.1:9");
    let output = butter(dir.path(), &["run", "1-login.bru", "--env", "local"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(stdout(&output).contains("the connection was refused"));
}

#[test]
fn usage_problems_exit_with_2_and_explain() {
    let base = server();
    let dir = collection(&base);
    let output = butter(dir.path(), &["run", ".", "--env", "prod"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        stderr(&output),
        "error: there is no environment `prod`: choose one of local\n"
    );
    let output = butter(dir.path(), &["run", "missing.bru"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stderr(&output), "error: `missing.bru` does not exist\n");
    let output = butter(dir.path(), &["run", ".", "--timeout", "soon"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn quiet_body_output_can_be_piped() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &["run", "1-login.bru", "--env", "local", "-q", "--body"],
    );
    assert_eq!(output.status.code(), Some(0));
    let body: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(body, serde_json::json!({"token": "abc"}));
}

#[test]
fn secrets_are_hidden_everywhere() {
    let base = server();
    let dir = collection(&base);
    let args = [
        "run",
        "3-echo.bru",
        "--env",
        "local",
        "--env-var",
        "apiToken=s3cret",
        "--raw",
        "--body",
        "--timeline",
    ];
    let output = butter(dir.path(), &args);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}");
    assert!(!out.contains("s3cret"), "{out}");
    assert!(out.contains("Authorization: Bearer ••••••"), "{out}");
    assert!(out.contains(r#""auth": "Bearer ••••••""#), "{out}");

    let mut json_args = args.to_vec();
    json_args.extend(["--output", "json"]);
    let output = butter(dir.path(), &json_args);
    let out = stdout(&output);
    assert!(!out.contains("s3cret"), "{out}");
    let document: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(document["summary"]["passed"], 1);
    assert_eq!(document["requests"][0]["response"]["status"], 200);
    assert_eq!(document["requests"][0]["passed"], true);
}

#[test]
fn colour_follows_the_flag_and_no_color() {
    let base = server();
    let dir = collection(&base);
    let output = butter(
        dir.path(),
        &["run", "1-login.bru", "--env", "local", "--color", "always"],
    );
    assert!(
        stdout(&output).contains("\x1b[32m✓"),
        "{:?}",
        stdout(&output)
    );
    let output = Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir.path())
        .args(["run", "1-login.bru", "--env", "local"])
        .env("NO_COLOR", "1")
        .env("CLICOLOR_FORCE", "1")
        .output()
        .unwrap();
    assert!(!stdout(&output).contains('\x1b'));
}

#[test]
fn bail_stops_at_the_first_failure() {
    let base = server();
    let dir = collection(&base);
    fs::write(
        dir.path().join("0-missing.bru"),
        "meta {\n  name: Missing\n  seq: 0\n}\n\nget {\n  url: {{base}}/nowhere\n}\n",
    )
    .unwrap();
    let output = butter(dir.path(), &["run", ".", "--env", "local", "--bail"]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{out}");
    assert!(out.contains("404 Not Found"), "{out}");
    assert!(!out.contains("Log in"), "{out}");
    assert!(
        out.contains("1 request: 0 passed, 1 failed, 3 not run"),
        "{out}"
    );
}

/// An HTTP proxy that answers plain requests itself, with the request
/// line and the `Proxy-Authorization` it was given.
fn proxy() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut authorization = "none".to_owned();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(value) = line.strip_prefix("Proxy-Authorization: ") {
                    value.trim().clone_into(&mut authorization);
                }
            }
            let text = format!(
                r#"{{"line":"{}","proxyAuthorization":"{authorization}"}}"#,
                request_line.trim()
            );
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    address.to_string()
}

#[test]
fn proxies_are_set_on_the_command_line_and_their_passwords_hidden() {
    let dir = collection("http://api.test");
    let proxy = proxy();
    let output = Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir.path())
        .args([
            "run",
            "3-echo.bru",
            "--env",
            "local",
            "--proxy",
            &format!("http://ada@{proxy}"),
            "--timeline",
            "--raw",
            "--color",
            "never",
        ])
        .env("BUTTER_PROXY_PASSWORD", "hunter2")
        .output()
        .unwrap();
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    assert!(out.contains("GET http://api.test/echo HTTP/1.1"), "{out}");
    assert!(
        out.contains(&format!("via http://ada@{proxy} ({proxy})")),
        "{out}"
    );
    // `ada:hunter2` in base64, never shown.
    assert!(!out.contains("YWRhOmh1bnRlcjI="), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
    assert!(out.contains("Proxy-Authorization: Basic •"), "{out}");

    // Left out: reached directly, so the made-up host isn't found.
    let output = butter(
        dir.path(),
        &[
            "run",
            "3-echo.bru",
            "--env",
            "local",
            "--proxy",
            &format!("http://{proxy}"),
            "--no-proxy",
            "api.test",
        ],
    );
    assert_eq!(output.status.code(), Some(3), "{}", stdout(&output));
    assert!(stdout(&output).contains("could not find the address of `api.test`"));

    let output = butter(dir.path(), &["run", "3-echo.bru", "--proxy", "ftp://proxy"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--proxy can't be used: `ftp://` isn't a kind of proxy"));
}

#[test]
fn a_proxy_that_cant_be_reached_is_named() {
    let dir = collection("http://api.test");
    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let output = butter(
        dir.path(),
        &[
            "run",
            "3-echo.bru",
            "--env",
            "local",
            "--proxy",
            &format!("http://{closed}"),
        ],
    );
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(3), "{out}");
    assert!(
        out.contains(&format!(
            "could not connect to the proxy `127.0.0.1` on port {}",
            closed.port()
        )),
        "{out}"
    );
    assert!(out.contains(&format!("through the proxy http://{closed}; --proxy URL sets another, --no-proxy '*' goes direct")), "{out}");
}

#[test]
fn without_an_environment_the_ones_that_set_the_variable_are_named() {
    let dir = collection("http://127.0.0.1:9");
    let output = butter(dir.path(), &["run", "1-login.bru"]);
    let out = stdout(&output);
    assert_ne!(output.status.code(), Some(0), "{out}");
    assert!(
        out.contains("because no environment is chosen. It is set in local."),
        "{out}"
    );
    assert!(out.contains("--env NAME chooses an environment"), "{out}");
    assert!(!out.contains("is not a full URL"), "{out}");
}

/// Marks environments as asking before a request is sent with them, as the
/// app does.
fn ask_before_sending(dir: &Path, environments: &[&str]) {
    fs::create_dir_all(dir.join(".butter")).unwrap();
    let settings = serde_json::json!({ "confirmBeforeSending": environments });
    fs::write(dir.join(".butter/local.json"), settings.to_string()).unwrap();
}

/// A port that is listened on, and whether anything has connected to it.
fn silent_server() -> (String, impl Fn() -> bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (base, move || listener.accept().is_ok())
}

#[test]
fn an_environment_that_asks_first_sends_nothing_when_no_one_can_answer() {
    let (base, reached) = silent_server();
    let dir = collection(&base);
    ask_before_sending(dir.path(), &["Local"]);
    for command in ["run", "test"] {
        let output = butter(
            dir.path(),
            &[command, ".", "--env", "local", "--timeout", "2s"],
        );
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{command}: {err}");
        assert_eq!(stdout(&output), "", "{command}");
        assert!(
            err.contains("the environment `local` asks before sending"),
            "{command}: {err}"
        );
        assert!(err.contains("--yes"), "{command}: {err}");
    }
    assert!(!reached());
}

#[test]
fn yes_sends_without_asking_and_other_environments_never_ask() {
    let base = server();
    let dir = collection(&base);
    let send = |more: &[&str]| {
        let mut args = vec!["run", "1-login.bru", "--env", "local"];
        args.extend(more);
        butter(dir.path(), &args)
    };
    ask_before_sending(dir.path(), &["local"]);
    let output = send(&["--yes"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    ask_before_sending(dir.path(), &["production"]);
    let output = send(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn printing_a_request_never_asks() {
    let dir = collection("http://localhost:1");
    ask_before_sending(dir.path(), &["local"]);
    let output = butter(
        dir.path(),
        &["run", "1-login.bru", "--env", "local", "--print", "curl"],
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("/login"));
}

#[test]
fn settings_that_cant_be_read_count_as_asking() {
    let (base, reached) = silent_server();
    let dir = collection(&base);
    fs::create_dir_all(dir.path().join(".butter")).unwrap();
    fs::write(dir.path().join(".butter/local.json"), "{ not json").unwrap();
    let output = butter(
        dir.path(),
        &["run", "1-login.bru", "--env", "local", "--timeout", "2s"],
    );
    let err = stderr(&output);
    assert_eq!(output.status.code(), Some(2), "{err}");
    assert!(err.contains("can't tell whether"), "{err}");
    assert!(err.contains("--yes"), "{err}");
    assert!(!reached());
}

/// Protects the environment of a [`collection`] whose only secret,
/// `apiToken`, is `s3cret`. Commands find it with [`butter_at`].
fn protect(dir: &Path, home: &Path) {
    let store = butter_core::secrets::MemoryStore::new();
    butter_core::secrets::SecretStore::set(&store, "local", "apiToken", "s3cret").unwrap();
    butter_core::protect::Protection::in_folder(dir, &home.join("butter/protected"))
        .protect(
            "local",
            "a password",
            &["apiToken".to_owned()],
            &[Box::new(store)],
        )
        .unwrap();
}

/// As [`butter`], with its data folder under `home`.
fn butter_at(home: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .current_dir(dir)
        .args(args)
        .env("XDG_DATA_HOME", home)
        .env_remove("NO_COLOR")
        .env_remove("CLICOLOR_FORCE")
        .env_remove("CI")
        .output()
        .unwrap()
}

#[test]
fn a_protected_environment_is_refused_before_anything_is_sent() {
    let (base, reached) = silent_server();
    let dir = collection(&base);
    let home = tempfile::tempdir().unwrap();
    protect(dir.path(), home.path());
    for args in [
        &["run", ".", "-e", "local", "--timeout", "2s"][..],
        &[
            "run",
            "3-echo.bru",
            "-e",
            "local",
            "--yes",
            "--timeout",
            "2s",
        ],
        &["test", ".", "-e", "LOCAL", "--yes", "--timeout", "2s"],
        &[
            "run",
            "3-echo.bru",
            "-e",
            "local",
            "--print",
            "curl",
            "--show-secrets",
        ],
    ] {
        let output = butter_at(home.path(), dir.path(), args);
        let err = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {err}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(err.contains("`local` is protected"), "{args:?}: {err}");
        assert!(err.contains("(missing: apiToken)"), "{args:?}: {err}");
        assert!(!err.contains("s3cret"), "{args:?}: {err}");
    }
    assert!(!reached());
}

#[test]
fn a_protected_environment_runs_with_its_secrets_given() {
    let base = server();
    let dir = collection(&base);
    let home = tempfile::tempdir().unwrap();
    protect(dir.path(), home.path());
    let run = |file: &str, more: &[&str]| {
        let mut args = vec![
            "run",
            file,
            "-e",
            "local",
            "--env-var",
            "apiToken=mine",
            "--body",
        ];
        args.extend(more);
        butter_at(home.path(), dir.path(), &args)
    };
    // Reading doesn't ask.
    let output = run("3-echo.bru", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    // Anything else does.
    let output = run("1-login.bru", &[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--yes"), "{}", stderr(&output));
    let output = run("1-login.bru", &["--yes"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn an_export_leaves_out_protected_secrets() {
    let dir = collection("http://localhost:1");
    let home = tempfile::tempdir().unwrap();
    protect(dir.path(), home.path());
    let out = dir.path().join("out.json");
    let output = butter_at(
        home.path(),
        dir.path(),
        &[
            "export",
            ".",
            "--to",
            "collection",
            "--include-secrets",
            "--out",
            out.to_str().unwrap(),
        ],
    );
    let text = fs::read_to_string(&out).unwrap_or_default();
    assert!(text.contains("Who am I"), "{}", stderr(&output));
    let all = format!("{}{}{text}", stdout(&output), stderr(&output));
    assert!(!all.contains("s3cret"), "{all}");
    assert!(all.contains("local is protected"), "{all}");
}
