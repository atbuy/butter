//! `butter mcp`, end to end: the real binary, spoken to over its pipes as an
//! agent does.

use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use butter_core::agent::live::Live;
use butter_core::agent::{Access, Agents, Rule};
use butter_core::secrets::{FileStore, SecretStore as _};
use serde_json::{Value, json};

/// `butter` with everything it keeps in `home`, and no keyring.
fn butter(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_butter"));
    command
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", "/nonexistent")
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("CLICOLOR_FORCE");
    command
}

fn run(home: &Path, args: &[&str]) -> Output {
    butter(home)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = vec![0; 8192];
            let n = stream.read(&mut head).unwrap_or(0);
            let head = text(&head[..n]);
            let key = head
                .lines()
                .find_map(|l| l.strip_prefix("X-Key: "))
                .unwrap_or("none");
            let body = format!(r#"{{"key":"{key}"}}"#);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    host
}

/// A home folder with a collection, whose environment agents may use when
/// `on`.
fn home(on: bool) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let host = server();
    let shop = home.path().join("shop");
    fs::create_dir_all(shop.join("environments")).unwrap();
    for (file, text) in [
        ("collection.butter", "format = 1\nname = \"Shop\"\n".to_owned()),
        (
            "environments/local.butter",
            format!("vars = [\n  {{ name = \"base\", value = \"http://{host}\" }},\n]\nsecrets = [\"key\"]\n"),
        ),
        (
            "send.butter",
            "name = \"Send\"\nmethod = \"GET\"\nurl = \"{{base}}/x\"\nheaders = [\n  { name = \"X-Key\", value = \"{{key}}\" },\n]\n".to_owned(),
        ),
    ] {
        fs::write(shop.join(file), text).unwrap();
    }
    FileStore::with_key_file(&shop, &home.path().join("data/butter/secrets.key"))
        .set("local", "key", "s3cret-value")
        .unwrap();
    Agents::change(&home.path().join("state/butter/agents.json"), |agents| {
        agents.enabled = on;
        let mut permissions = agents.permissions(&shop);
        permissions.set_rule(
            Some("local"),
            Rule {
                access: Access::Allow,
                hosts: vec![host],
            },
        );
        agents.set_permissions(&shop, permissions);
    })
    .unwrap();
    home
}

struct Agent {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    id: u64,
}

impl Agent {
    fn start(home: &Path) -> Self {
        let mut child = butter(home)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tell, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        Self {
            input: child.stdin.take(),
            child,
            lines,
            id: 0,
        }
    }

    fn tell(&mut self, message: &Value) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    }

    /// The next message; every line has to be one.
    fn hear(&self) -> Value {
        let line = self.lines.recv_timeout(Duration::from_secs(20)).unwrap();
        let message: Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(message["jsonrpc"], "2.0", "{line}");
        message
    }

    fn ask(&mut self, method: &str, params: &Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.tell(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.hear();
            if message["id"] == id {
                return message;
            }
        }
    }

    fn greet(&mut self, version: &str) -> Value {
        let answer = self.ask(
            "initialize",
            &json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            }),
        );
        self.tell(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        answer
    }

    fn call(&mut self, tool: &str, arguments: &Value) -> (String, bool) {
        let answer = self.ask("tools/call", &json!({"name": tool, "arguments": arguments}));
        let result = &answer["result"];
        (
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_else(|| panic!("{answer}"))
                .to_owned(),
            result["isError"] == true,
        )
    }

    /// Closes its input, as an agent that quits does.
    fn leave(mut self) -> (i32, String) {
        self.input = None;
        for _ in 0..200 {
            if let Some(status) = self.child.try_wait().unwrap() {
                let mut errors = String::new();
                self.child
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut errors)
                    .unwrap();
                return (status.code().unwrap(), errors);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        panic!("it stays after the agent has gone");
    }
}

#[test]
fn it_refuses_to_start_while_agents_are_off() {
    let home = home(false);
    let output = run(home.path(), &["mcp"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
    let errors = text(&output.stderr);
    assert!(errors.contains("AI agents are turned off"), "{errors}");
    assert!(errors.contains("Settings, Agents"), "{errors}");
}

#[test]
fn an_agent_sends_a_request_with_a_secret_it_never_sees() {
    let home = home(true);
    let mut agent = Agent::start(home.path());
    // What agents speak today, and the version before the newest.
    let hello = agent.greet("2025-06-18");
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(hello["result"]["serverInfo"]["name"], "butter");
    assert!(hello["result"]["instructions"].is_string());
    let tools = agent.ask("tools/list", &json!({}));
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_requests",
            "get_request",
            "list_environments",
            "send_request",
            "run_tests",
            "get_specification",
            "check_response",
            "check_tests",
            "list_untested",
            "test_guide",
            "set_tests",
            "write_request"
        ]
    );
    let (answer, failed) = agent.call(
        "send_request",
        &json!({"request": "send.butter", "environment": "local"}),
    );
    assert!(!failed, "{answer}");
    // The server gives the key back: it did arrive.
    assert!(
        answer.contains(r#"{"key":"[hidden by Butter]"}"#),
        "{answer}"
    );
    assert!(!answer.contains("s3cret"), "{answer}");

    // What the user turns off stops at once.
    Agents::change(&home.path().join("state/butter/agents.json"), |agents| {
        agents.enabled = false;
    })
    .unwrap();
    let (answer, failed) = agent.call("list_requests", &json!({}));
    assert!(failed && answer.contains("turned off"), "{answer}");
    let unknown = agent.ask("tools/call", &json!({"name": "nothing", "arguments": {}}));
    assert!(unknown["error"].is_object() || unknown["result"]["isError"] == true);
    assert_eq!(agent.leave(), (0, String::new()));
}

#[test]
fn it_speaks_every_version_of_the_protocol() {
    let home = home(true);
    for version in ["2024-11-05", "2025-03-26", "2025-11-25"] {
        let mut agent = Agent::start(home.path());
        let hello = agent.greet(version);
        assert_eq!(hello["result"]["protocolVersion"], version);
        assert!(!agent.call("list_requests", &json!({})).1);
        assert_eq!(agent.leave().0, 0);
    }
    // The newest has no greeting: each message says who it is from.
    let mut agent = Agent::start(home.path());
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let answer = agent.ask(
        "tools/call",
        &json!({"name": "list_requests", "arguments": {}, "_meta": meta}),
    );
    let shown = answer["result"]["content"][0]["text"].as_str();
    assert!(shown.is_some_and(|t| t.contains("send.butter")), "{answer}");
    assert_eq!(agent.leave().0, 0);
}

#[test]
fn a_run_tells_how_far_it_is() {
    let home = home(true);
    let mut agent = Agent::start(home.path());
    agent.greet("2025-11-25");
    agent.tell(&json!({
        "jsonrpc": "2.0", "id": "run", "method": "tools/call",
        "params": {
            "name": "run_tests",
            "arguments": {"environment": "local"},
            "_meta": {"progressToken": "p"},
        },
    }));
    let first = agent.hear();
    assert_eq!(first["method"], "notifications/progress", "{first}");
    assert_eq!(first["params"]["total"].as_f64(), Some(1.0), "{first}");
    assert_eq!(agent.hear()["id"], "run");
}

/// The names agents went by, the last one first.
fn names(home: &Path) -> Vec<String> {
    let live = Live::new(&home.join("state/butter/agents.json"), &home.join("shop"));
    live.activity().into_iter().map(|a| a.agent).collect()
}

#[test]
fn the_app_is_told_which_agent_it_is() {
    let home = home(true);
    let mut agent = Agent::start(home.path());
    agent.greet("2025-11-25");
    let send = json!({"request": "send.butter", "environment": "local"});
    agent.call("send_request", &send);
    assert_eq!(names(home.path()), ["test"]);
    agent.leave();

    let mut agent = Agent::start(home.path());
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "claude-code", "version": "2"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    agent.ask(
        "tools/call",
        &json!({"name": "send_request", "arguments": send, "_meta": meta}),
    );
    assert_eq!(names(home.path()), ["Claude Code", "test"]);
}

#[test]
fn an_agent_hears_that_the_user_is_asked_and_stops_when_told() {
    let home = home(true);
    let file = home.path().join("state/butter/agents.json");
    let shop = home.path().join("shop");
    Agents::change(&file, |agents| {
        let mut permissions = agents.permissions(&shop);
        let mut rule = permissions.rule(Some("local"));
        rule.access = Access::Ask;
        permissions.set_rule(Some("local"), rule);
        agents.set_permissions(&shop, permissions);
    })
    .unwrap();
    let live = Live::new(&file, &shop);
    let _open = live.open().unwrap();
    let mut agent = Agent::start(home.path());
    agent.greet("2025-11-25");
    agent.tell(&json!({
        "jsonrpc": "2.0", "id": "send", "method": "tools/call",
        "params": {
            "name": "send_request",
            "arguments": {"request": "send.butter", "environment": "local"},
            "_meta": {"progressToken": "p"},
        },
    }));
    let first = agent.hear();
    let said = first["params"]["message"].as_str().unwrap_or_default();
    assert!(said.contains("Waiting for the user"), "{first}");
    while live.asks().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }

    Agents::change(&file, |agents| agents.stopped = true).unwrap();
    let answer = agent.hear();
    assert_eq!(answer["id"], "send");
    assert_eq!(answer["result"]["isError"], true);
    let why = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(why.contains("the user stopped agents"), "{why}");
    assert_eq!(live.asks(), []);
}

#[test]
fn setup_adds_and_removes_butter() {
    let home = home(false);
    let opencode = home.path().join("config/opencode");
    fs::create_dir_all(&opencode).unwrap();
    let file = opencode.join("opencode.json");
    let before = "{\n  // mine\n  \"theme\": \"dark\"\n}\n";
    fs::write(&file, before).unwrap();

    let list = run(home.path(), &["mcp", "setup"]);
    let shown = text(&list.stdout);
    assert!(list.status.success(), "{shown}");
    assert!(shown.contains("opencode      not connected"), "{shown}");
    assert!(shown.contains("Codex         not found"), "{shown}");
    assert!(text(&list.stderr).contains("turned off"));
    // Nothing is changed without a yes.
    let asked = run(home.path(), &["mcp", "setup", "opencode"]);
    assert_eq!(asked.status.code(), Some(2));
    assert!(
        text(&asked.stdout).contains("+     \"butter\""),
        "{}",
        text(&asked.stdout)
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    let added = run(home.path(), &["mcp", "setup", "opencode", "--yes"]);
    assert!(added.status.success(), "{}", text(&added.stderr));
    let after = fs::read_to_string(&file).unwrap();
    assert!(
        after.contains("// mine") && after.contains("\"mcp\""),
        "{after}"
    );
    let again = run(home.path(), &["mcp", "setup", "opencode", "--yes"]);
    assert!(text(&again.stdout).contains("already connected"));

    let removed = run(
        home.path(),
        &["mcp", "setup", "opencode", "--remove", "--yes"],
    );
    assert!(removed.status.success());
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    let codex = run(home.path(), &["mcp", "setup", "codex"]);
    assert_eq!(codex.status.code(), Some(2));
    assert!(text(&codex.stderr).contains("wasn't found"));
}
