//! Sending with scripts: finding them, running them around a send, and
//! what they leave for the next send.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use butter_core::collection::Collection;
use butter_core::http::Response;
use butter_core::script::{ErrorKind, Limits, Phase};
use butter_core::secrets::{MemoryStore, SecretStore as _};
use butter_core::sending::{Memory, NotReady, PythonAccess, Report, Send, VarScope};

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// A `.butter` collection with one environment and a request at `api/ping.butter`.
fn collection(extra: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        &[
            (
                "collection.butter",
                "format = 1\nname = \"Ping API\"\nheaders = [\n  { name = \"X-Team\", value = \"core\" },\n]\n",
            ),
            (
                "environments/local.butter",
                "vars = [\n  { name = \"base\", value = \"http://127.0.0.1:9\" },\n  { name = \"mode\", value = \"file\" },\n]\nsecrets = [\"key\"]\n",
            ),
            ("api/folder.butter", "name = \"API\"\n"),
            (
                "api/ping.butter",
                "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping/{{mode}}\"\n",
            ),
        ],
    );
    write(dir.path(), extra);
    let collection = Collection::open(dir.path()).unwrap();
    (dir, collection)
}

fn response(status: u16, body: &str) -> Response {
    Response {
        version: "HTTP/1.1".into(),
        status,
        reason: "OK".into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: body.as_bytes().to_vec(),
        encoded_size: 0,
        decode_error: None,
    }
}

/// Runs `f` with a send of `api/ping.butter` in the `local` environment.
fn with_send<T>(
    collection: &Collection,
    store: &MemoryStore,
    cancel: &Arc<AtomicBool>,
    f: impl FnOnce(&Send<'_>) -> T,
) -> T {
    let path = Path::new("api/ping.butter");
    let (folders, entry) = collection
        .requests()
        .into_iter()
        .find(|(_, e)| e.path == path)
        .unwrap();
    let send = Send {
        collection,
        folders: &folders,
        path: &entry.path,
        request: &entry.request,
        environment: collection.environment("local"),
        secrets: store,
        overrides: None,
        limits: Limits::default(),
        cancel,
        iteration: None,
        python: PythonAccess::Undecided,
        reach: butter_core::prepare::Reach::Everything,
    };
    f(&send)
}

#[test]
fn scripts_are_found_at_every_level_in_the_order_they_run() {
    let (_dir, collection) = collection(&[
        ("collection.pre.js", "1;"),
        ("collection.post.js", "1;"),
        ("collection.test.js", "1;"),
        ("api/folder.pre.js", "1;"),
        ("api/folder.post.js", "1;"),
        ("api/ping.pre.js", "1;"),
        ("api/ping.post.js", "1;"),
        ("api/ping.test.js", "1;"),
        ("api/ping.pre.py", "1"),
        // Blank scripts don't count.
        ("api/folder.test.js", "\n  \n"),
    ]);
    let store = MemoryStore::new();
    let cancel = Arc::default();
    // The method itself can't be passed: its lifetimes are too specific.
    #[allow(clippy::redundant_closure_for_method_calls)]
    let scripts = with_send(&collection, &store, &cancel, |send| send.scripts());
    let files = |list: &[butter_core::script::Script]| -> Vec<String> {
        list.iter().map(|s| s.file.display().to_string()).collect()
    };
    assert_eq!(
        files(&scripts.pre_request),
        ["collection.pre.js", "api/folder.pre.js", "api/ping.pre.js"]
    );
    assert_eq!(
        files(&scripts.post_response),
        [
            "api/ping.post.js",
            "api/folder.post.js",
            "collection.post.js"
        ]
    );
    assert_eq!(
        files(&scripts.tests),
        ["collection.test.js", "api/ping.test.js"]
    );
    assert_eq!(scripts.not_run, [Path::new("api/ping.pre.py")]);
}

#[test]
fn what_scripts_set_lasts_into_the_next_send() {
    let (dir, collection) = collection(&[
        (
            "api/ping.pre.js",
            "env.set(\"mode\", \"script\");\nvars.set(\"count\", (vars.get(\"count\") || 0) + 1);\n",
        ),
        (
            "api/ping.post.js",
            "env.set(\"saved\", \"yes\", { persist: true });\nvars.set(\"seen\", res.body);\n",
        ),
    ]);
    let store = MemoryStore::new();
    let cancel = Arc::default();
    let mut memory = Memory::new();

    for round in 1..=2 {
        let mut report = Report::default();
        let ready = with_send(&collection, &store, &cancel, |send| {
            let scripts = send.scripts();
            let ready = send.before(&scripts, &mut memory, &mut report).unwrap();
            send.after(
                &scripts,
                &ready.request,
                &response(200, r#"{"n":1}"#),
                Duration::from_millis(3),
                &mut memory,
                &mut report,
            );
            ready
        });
        // The environment value the script set is used in this send.
        assert!(ready.prepared.request.url.ends_with("/ping/script"));
        assert_eq!(memory.runtime["count"], serde_json::json!(round));
        let phases: Vec<Phase> = report.runs.iter().map(|r| r.phase).collect();
        assert_eq!(phases, [Phase::PreRequest, Phase::PostResponse]);
        let saved = report.runs[1]
            .set
            .iter()
            .find(|s| s.name == "saved")
            .unwrap();
        assert_eq!(
            (saved.scope, saved.name.as_str(), saved.saved),
            (VarScope::Environment, "saved", true)
        );
    }
    // Typed runtime values stay typed.
    assert_eq!(memory.runtime["seen"], serde_json::json!({"n": 1}));
    // Only the value asked to be saved reached the file.
    let env = fs::read_to_string(dir.path().join("environments/local.butter")).unwrap();
    assert!(
        env.contains(r#"{ name = "saved", value = "yes" }"#),
        "{env}"
    );
    assert!(
        env.contains(r#"{ name = "mode", value = "file" }"#),
        "{env}"
    );
    assert_eq!(
        memory.environment("local")["mode"].as_deref(),
        Some("script")
    );

    // A report taken in later gives the same memory.
    let mut again = Memory::new();
    let mut report = Report::default();
    with_send(&collection, &store, &cancel, |send| {
        let scripts = send.scripts();
        send.before(&scripts, &mut Memory::new(), &mut report)
            .unwrap();
    });
    again.record(&report, Some("local"));
    assert_eq!(again.runtime["count"], serde_json::json!(1));
    assert_eq!(
        again.environment("local")["mode"].as_deref(),
        Some("script")
    );
}

#[test]
fn scripts_see_inherited_headers_and_can_take_them_off() {
    let (_dir, collection) = collection(&[(
        "api/ping.pre.js",
        "console.log(req.getHeader(\"x-team\"));\nreq.deleteHeader(\"X-Team\");\nreq.setHeader(\"X-Id\", \"7\");\nreq.setTimeout(1500);\n",
    )]);
    let store = MemoryStore::new();
    let cancel = Arc::default();
    let mut report = Report::default();
    let ready = with_send(&collection, &store, &cancel, |send| {
        let scripts = send.scripts();
        send.before(&scripts, &mut Memory::new(), &mut report)
            .unwrap()
    });
    assert_eq!(report.runs[0].logs[0].text, "core");
    let headers = &ready.prepared.request.headers;
    assert!(!headers.iter().any(|(n, _)| n == "X-Team"), "{headers:?}");
    assert!(
        headers.contains(&("X-Id".into(), "7".into())),
        "{headers:?}"
    );
    let options = ready.options(&butter_core::http::Options::default());
    assert_eq!(options.timeout, Some(Duration::from_millis(1500)));

    // Without scripts, the request is what it always was.
    let (_dir, plain) = self::collection(&[]);
    let ready = with_send(&plain, &store, &cancel, |send| {
        send.before(&send.scripts(), &mut Memory::new(), &mut Report::default())
            .unwrap()
    });
    assert!(
        ready
            .prepared
            .request
            .headers
            .contains(&("X-Team".into(), "core".into()))
    );
}

#[test]
fn a_running_script_stops_when_cancelled() {
    let (_dir, collection) = collection(&[("api/ping.pre.js", "while (true) {}\n")]);
    let store = MemoryStore::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        flag.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let result = with_send(&collection, &store, &cancel, |send| {
        let scripts = send.scripts();
        send.before(&scripts, &mut Memory::new(), &mut Report::default())
    });
    assert!(started.elapsed() < Duration::from_secs(5));
    match result {
        Err(NotReady::Script(error)) => assert_eq!(error.kind, ErrorKind::Cancelled),
        other => panic!("expected a cancelled script, got {other:?}"),
    }
}

#[test]
fn skipping_and_secrets_in_the_report() {
    let (_dir, collection) = collection(&[(
        "api/ping.pre.js",
        "console.log(\"key=\" + env.get(\"key\"));\nbru.runner.skipRequest();\n",
    )]);
    let store = MemoryStore::new();
    store.set("local", "key", "hunter22").unwrap();
    let cancel = Arc::default();
    let mut report = Report::default();
    let result = with_send(&collection, &store, &cancel, |send| {
        send.before(&send.scripts(), &mut Memory::new(), &mut report)
    });
    assert!(matches!(result, Err(NotReady::Skipped)));
    assert_eq!(report.runs[0].logs[0].text, "key=hunter22");
    let masked = report.masked(&["hunter22".to_owned()], "••••••");
    assert_eq!(masked.runs[0].logs[0].text, "key=••••••");
    // Kept as JSON and read back the same.
    let json = serde_json::to_string(&masked).unwrap();
    let back: Report = serde_json::from_str(&json).unwrap();
    assert_eq!(back.runs, masked.runs);
}

#[test]
fn assertions_run_after_post_response_scripts_and_before_tests() {
    let (_dir, collection) = collection(&[
        (
            "api/ping.butter",
            "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping\"\nassertions = [\n  { check = \"res.status\", expect = \"eq 200\" },\n  { check = \"res.body.n\", expect = \"eq {{doubled}}\" },\n  { check = \"res.body.n\", expect = \"gt 5\", enabled = false },\n  { check = \"res.body.missing\", expect = \"isDefined\" },\n]\n",
        ),
        (
            "api/ping.post.js",
            "vars.set(\"doubled\", res.body.n * 2);\n",
        ),
        ("api/ping.test.js", "test(\"runs last\", () => {});\n"),
    ]);
    let store = MemoryStore::new();
    let cancel = Arc::default();
    let mut report = Report::default();
    with_send(&collection, &store, &cancel, |send| {
        let scripts = send.scripts();
        let mut memory = Memory::new();
        let ready = send.before(&scripts, &mut memory, &mut report).unwrap();
        send.after(
            &scripts,
            &ready.request,
            &response(200, r#"{"n":2}"#),
            Duration::ZERO,
            &mut memory,
            &mut report,
        );
    });
    let results: Vec<(String, bool)> = report
        .assertions
        .iter()
        .map(|a| (a.label(), a.passed))
        .collect();
    assert_eq!(
        results,
        [
            ("res.status eq 200".to_owned(), true),
            // The post-response script set the value it compares with.
            ("res.body.n eq 4".to_owned(), false),
            ("res.body.missing isDefined".to_owned(), false),
        ]
    );
    let lines: Vec<u32> = report
        .assertions
        .iter()
        .map(|a| a.location.as_ref().unwrap().line)
        .collect();
    assert_eq!(lines, [5, 6, 8]);
    assert_eq!(
        report.assertions[1].location.as_ref().unwrap().file,
        Path::new("api/ping.butter")
    );
    assert!(!report.ok());
    assert!(report.checked());
}

#[test]
fn unsaved_script_edits_run_and_saving_writes_them_beside_the_file() {
    use butter_core::collection::{RequestFile, SettingsFile};

    let (dir, collection) = collection(&[
        ("api/ping.pre.js", "console.log(\"saved\");\n"),
        ("api/ping.test.js", "test(\"old\", () => {});\n"),
    ]);
    let file = dir.path().join("api/ping.butter");
    let mut opened = RequestFile::open(&file).unwrap();
    let mut request = opened.request();
    assert_eq!(
        request.script_pre_request.as_deref(),
        Some("console.log(\"saved\");\n")
    );

    // A send uses the edited script, saved or not.
    request.script_pre_request = Some("console.log(\"edited\");\n".into());
    let store = MemoryStore::new();
    let cancel = Arc::default();
    let mut report = Report::default();
    let path = Path::new("api/ping.butter");
    let folders = collection.folders_of(path);
    let send = Send {
        collection: &collection,
        folders: &folders,
        path,
        request: &request,
        environment: collection.environment("local"),
        secrets: &store,
        overrides: None,
        limits: Limits::default(),
        cancel: &cancel,
        iteration: None,
        python: PythonAccess::Undecided,
        reach: butter_core::prepare::Reach::Everything,
    };
    send.before(&send.scripts(), &mut Memory::new(), &mut report)
        .unwrap();
    assert_eq!(report.runs[0].logs[0].text, "edited");

    // Saving writes the changed script, adds a new one and removes an
    // emptied one, and leaves the request file as it was.
    let before = fs::read_to_string(&file).unwrap();
    request.script_post_response = Some("vars.set(\"x\", 1);\n".into());
    request.tests = Some("  \n".into());
    opened.set_request(&request);
    opened.save().unwrap();
    let read = |name: &str| fs::read_to_string(dir.path().join("api").join(name)).ok();
    assert_eq!(
        read("ping.pre.js").as_deref(),
        Some("console.log(\"edited\");\n")
    );
    assert_eq!(
        read("ping.post.js").as_deref(),
        Some("vars.set(\"x\", 1);\n")
    );
    assert_eq!(read("ping.test.js"), None);
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    // Reading the file back gives the scripts too.
    let reread = RequestFile::open(&file).unwrap().request();
    assert_eq!(reread.script_post_response, request.script_post_response);
    assert_eq!(reread.tests, None);

    // A folder's scripts are saved the same way.
    let collection = Collection::open(dir.path()).unwrap();
    let mut settings = SettingsFile::open(&collection, Path::new("api")).unwrap();
    let mut defaults = settings.defaults();
    defaults.tests = Some("test(\"folder\", () => {});\n".into());
    settings.set_defaults(&defaults);
    settings.save().unwrap();
    assert_eq!(
        read("folder.test.js").as_deref(),
        Some("test(\"folder\", () => {});\n")
    );
    let collection = Collection::open(dir.path()).unwrap();
    let folder = &collection.folders_of(Path::new("api/ping.butter"))[0];
    assert_eq!(folder.defaults.tests, defaults.tests);
}

#[test]
fn a_location_leads_back_to_its_script_or_assertion() {
    use butter_core::script::Location;
    use butter_core::sending::{Owner, Part, Spot, locate};

    let (dir, _) = collection(&[(
        "api/ping.butter",
        "name = \"Ping\"\nmethod = \"GET\"\nurl = \"/\"\nassertions = [\n  { check = \"res.status\", expect = \"eq 200\" },\n  { check = \"res.body\", expect = \"isJson\" },\n]\n",
    )]);
    let at = |file: &str, line| Location {
        file: PathBuf::from(file),
        line,
    };
    let root = dir.path();
    assert_eq!(
        locate(root, &at("api/ping.test.js", 4)),
        Some(Spot {
            owner: Owner::Request("api/ping.butter".into()),
            part: Part::Tests,
            line: 4,
            python: false,
        })
    );
    assert_eq!(
        locate(root, &at("api/folder.pre.js", 2)).map(|s| (s.owner, s.part)),
        Some((Owner::Folder("api".into()), Part::PreRequest))
    );
    assert_eq!(
        locate(root, &at("collection.post.js", 1)).map(|s| s.owner),
        Some(Owner::Folder(PathBuf::new()))
    );
    assert_eq!(
        locate(root, &at("api/ping.butter", 6)).map(|s| (s.part, s.line)),
        Some((Part::Assertions, 2))
    );
    assert_eq!(locate(root, &at("api/ping.butter", 2)), None);

    fs::write(
        root.join("api/thing.bru"),
        "meta {\n  name: Thing\n}\n\nget {\n  url: /\n}\n\nassert {\n  res.status: eq 200\n  res.body: isJson\n}\n\nscript:post-response {\n  let a = 1;\n  oops();\n}\n\ntests {\n  test(\"x\", () => {});\n}\n",
    )
    .unwrap();
    assert_eq!(
        locate(root, &at("api/thing.bru", 16)).map(|s| (s.part, s.line)),
        Some((Part::PostResponse, 2))
    );
    assert_eq!(
        locate(root, &at("api/thing.bru", 11)).map(|s| (s.part, s.line)),
        Some((Part::Assertions, 2))
    );
    assert_eq!(
        locate(root, &at("api/thing.bru", 20)).map(|s| (s.owner, s.part, s.line)),
        Some((Owner::Request("api/thing.bru".into()), Part::Tests, 1))
    );
    assert_eq!(locate(root, &at("api/thing.bru", 2)), None);
}

#[test]
fn a_send_keeps_the_dynamic_values_it_made() {
    let (_dir, collection) = collection(&[(
        "api/ping.butter",
        "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping/{{$randomInt}}\"\nheaders = [\n  { name = \"X-Request-Id\", value = \"{{$uuid}}\" },\n]\n",
    )]);
    let store = MemoryStore::new();
    let cancel = Arc::default();
    let mut report = Report::default();
    let ready = with_send(&collection, &store, &cancel, |send| {
        send.before(&send.scripts(), &mut Memory::new(), &mut report)
            .unwrap()
    });
    let names: Vec<&str> = report.generated.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["$randomInt", "$uuid"]);
    let request = &ready.prepared.request;
    assert!(
        request
            .url
            .ends_with(&format!("/ping/{}", report.generated[0].1))
    );
    assert!(
        request
            .headers
            .iter()
            .any(|(n, v)| n == "X-Request-Id" && *v == report.generated[1].1)
    );
}
