//! Python scripts: run in a worker beside the JavaScript ones, with the same
//! request, variables and tests. Each test is skipped where no Python 3 is
//! on the `PATH`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use butter_core::collection::Collection;
use butter_core::http::Response;
use butter_core::python::{Choice, Setup, system_python};
use butter_core::script::{ErrorKind, Limits, Location, LogLevel, Phase};
use butter_core::secrets::MemoryStore;
use butter_core::sending::{Memory, NotReady, PythonAccess, Report, Send};

fn collection(extra: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("collection.butter", "format = 1\nname = \"Shop\"\n"),
        (
            "environments/local.butter",
            "vars = [\n  { name = \"base\", value = \"http://127.0.0.1:9\" },\n]\n",
        ),
        (
            "orders/list.butter",
            "name = \"List orders\"\nmethod = \"POST\"\nurl = \"{{base}}/orders\"\n\n[body]\ntype = \"json\"\ncontent = '{\"page\": 1}'\n",
        ),
    ];
    for (path, text) in files.iter().chain(extra) {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let collection = Collection::open(dir.path()).unwrap();
    (dir, collection)
}

fn system() -> Option<Setup> {
    system_python()?;
    Some(Setup {
        choice: Choice::System,
        venv: PathBuf::new(),
    })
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

/// Sends `orders/list.butter` with `python`, through the scripts on both
/// sides of a made-up response.
fn send_with(
    collection: &Collection,
    python: PythonAccess<'_>,
    limits: Limits,
    cancel: &Arc<AtomicBool>,
    memory: &mut Memory,
) -> (Result<butter_core::sending::Ready, NotReady>, Report) {
    let store = MemoryStore::new();
    let path = Path::new("orders/list.butter");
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
        secrets: &store,
        overrides: None,
        limits,
        cancel,
        iteration: None,
        python,
        reach: butter_core::prepare::Reach::Everything,
    };
    let scripts = send.scripts();
    let mut report = Report::default();
    let ready = send.before(&scripts, memory, &mut report);
    if let Ok(ready) = &ready {
        send.after(
            &scripts,
            &ready.request,
            &response(201, r#"{"items":[{"id":7}],"total":1}"#),
            Duration::from_millis(5),
            memory,
            &mut report,
        );
    }
    (ready, report)
}

#[test]
fn python_and_javascript_share_the_request_variables_and_tests() {
    let Some(setup) = system() else { return };
    let (_dir, collection) = collection(&[
        ("collection.pre.js", "vars.set('from_js', 41);\n"),
        (
            "orders/list.pre.py",
            "n = vars.get('from_js') + 1\nvars.set('answer', n)\nreq.set_header('X-Answer', str(n))\nreq.body['page'] = 2\nprint('pre', n)\nconsole.warn({'n': n})\n",
        ),
        (
            "orders/list.test.py",
            "@test('created')\ndef _():\n    expect(res.status).to.equal(201)\n    expect(res('items[0].id')).to.equal(7)\n\n@test('fails')\ndef _():\n    expect(res.body['total']).to.be.above(5)\n\ntest('plain assert', lambda: None)\n\n@test\ndef asserts_with_python():\n    assert res.status == 200\n",
        ),
        (
            "orders/list.test.js",
            "test('js sees python', () => expect(vars.get('answer')).to.equal(42));\n",
        ),
    ]);
    let cancel = Arc::default();
    let mut memory = Memory::new();
    let (ready, report) = send_with(
        &collection,
        PythonAccess::Allowed(&setup),
        Limits::default(),
        &cancel,
        &mut memory,
    );
    let ready = ready.unwrap();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let header = ready.request.headers.iter().find(|h| h.name == "X-Answer");
    assert_eq!(header.map(|h| h.value.as_str()), Some("42"));
    assert_eq!(
        ready.request.body,
        butter_core::model::Body::Json("{\n  \"page\": 2\n}".into())
    );
    assert_eq!(memory.runtime["answer"], serde_json::json!(42));

    let pre = &report.runs[0];
    assert_eq!(pre.phase, Phase::PreRequest);
    assert_eq!(pre.error, None);
    let logs: Vec<(LogLevel, &str)> = pre
        .logs
        .iter()
        .map(|l| (l.level, l.text.as_str()))
        .collect();
    assert_eq!(
        logs,
        [
            (LogLevel::Log, "pre 42"),
            (LogLevel::Warn, "{\n  \"n\": 42\n}")
        ]
    );

    let tests = &report.runs.last().unwrap().tests;
    let names: Vec<&str> = tests.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "js sees python",
            "created",
            "fails",
            "plain assert",
            "asserts with python"
        ]
    );
    assert!(tests[0].passed() && tests[1].passed() && tests[3].passed());
    let failure = tests[2].failure.as_ref().unwrap();
    assert_eq!(failure.message, "expected 1 to be above 5");
    assert_eq!(
        failure.location,
        Some(Location {
            file: "orders/list.test.py".into(),
            line: 8
        })
    );
    let failure = tests[4].failure.as_ref().unwrap();
    assert_eq!(failure.message, "assert res.status == 200 failed");
    assert_eq!(failure.location.as_ref().map(|l| l.line), Some(14));
}

#[test]
fn skip_leaves_a_python_test_with_a_reason() {
    let Some(setup) = system() else { return };
    let run = |source: &str| {
        let (_dir, collection) = collection(&[("orders/list.test.py", source)]);
        let cancel = Arc::default();
        let (_, report) = send_with(
            &collection,
            PythonAccess::Allowed(&setup),
            Limits::default(),
            &cancel,
            &mut Memory::new(),
        );
        report
    };
    let report = run(
        "import asyncio\n\n@test('why')\ndef _():\n    try:\n        skip('only on Staging')\n    except Exception:\n        pass\n\n@test('no reason')\ndef _():\n    skip()\n\n@test('waits')\nasync def _():\n    await asyncio.sleep(0)\n    skip('later')\n\n@test('inside a check')\ndef _():\n    expect(lambda: skip('here')).to.throw()\n\n@test('last')\ndef _():\n    assert res.status == 201\n",
    );
    assert_eq!(report.errors().count(), 0, "{report:?}");
    let skipped: Vec<(&str, Option<&str>)> = report
        .tests()
        .map(|t| (t.name.as_str(), t.skipped.as_deref()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("why", Some("only on Staging")),
            ("no reason", Some("")),
            ("waits", Some("later")),
            ("inside a check", Some("here")),
            ("last", None),
        ]
    );
    assert_eq!(
        (report.passed(), report.failed(), report.skipped()),
        (1, 0, 4)
    );

    let report = run("x = 1\nskip('everything')\n");
    let (_, error) = report.errors().next().unwrap();
    assert_eq!(error.message, "skip() only works inside a test");
    assert_eq!(error.location.as_ref().map(|l| l.line), Some(2));
}

#[test]
fn a_failing_script_is_located_and_stops_the_request() {
    let Some(setup) = system() else { return };
    let (_dir, collection) = collection(&[(
        "orders/list.pre.py",
        "x = 1\n\ndef check():\n    return {}['missing']\n\ncheck()\n",
    )]);
    let cancel = Arc::default();
    let (ready, _) = send_with(
        &collection,
        PythonAccess::Allowed(&setup),
        Limits::default(),
        &cancel,
        &mut Memory::new(),
    );
    let Err(NotReady::Script(error)) = ready else {
        panic!("the request was sent");
    };
    assert_eq!(error.kind, ErrorKind::Thrown);
    assert_eq!(error.message, "KeyError: 'missing'");
    assert_eq!(
        error.location,
        Some(Location {
            file: "orders/list.pre.py".into(),
            line: 4
        })
    );
}

#[test]
fn python_scripts_wait_until_they_are_allowed() {
    let (_dir, collection) = collection(&[("orders/list.pre.py", "raise SystemExit\n")]);
    let cancel = Arc::default();
    for (access, why) in [
        (PythonAccess::Undecided, "haven't been allowed to run"),
        (PythonAccess::Refused, "are set not to run"),
    ] {
        let (ready, report) = send_with(
            &collection,
            access,
            Limits::default(),
            &cancel,
            &mut Memory::new(),
        );
        assert!(ready.is_ok());
        assert_eq!(report.notes.len(), 1);
        assert!(report.notes[0].starts_with("`orders/list.pre.py` didn't run: "));
        assert!(report.notes[0].contains(why), "{}", report.notes[0]);
    }
}

#[test]
fn slow_scripts_time_out_and_can_be_stopped() {
    let Some(setup) = system() else { return };
    let (_dir, collection) = collection(&[("orders/list.pre.py", "import time\ntime.sleep(30)\n")]);
    let limits = Limits {
        time: Duration::from_millis(1500),
        ..Limits::default()
    };
    let started = Instant::now();
    let cancel = Arc::default();
    let (ready, _) = send_with(
        &collection,
        PythonAccess::Allowed(&setup),
        limits,
        &cancel,
        &mut Memory::new(),
    );
    let Err(NotReady::Script(error)) = ready else {
        panic!("the request was sent");
    };
    assert_eq!(error.kind, ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));

    let cancel = Arc::new(AtomicBool::new(false));
    let stopper = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(800));
        stopper.store(true, Ordering::Relaxed);
    });
    let (ready, _) = send_with(
        &collection,
        PythonAccess::Allowed(&setup),
        Limits::default(),
        &cancel,
        &mut Memory::new(),
    );
    let Err(NotReady::Script(error)) = ready else {
        panic!("the request was sent");
    };
    assert_eq!(error.kind, ErrorKind::Cancelled);
}

#[test]
fn a_crash_or_a_missing_interpreter_is_explained() {
    let Some(setup) = system() else { return };
    let (_dir, collection) = collection(&[(
        "orders/list.pre.py",
        "import os, sys\nsys.__stderr__.write('about to go\\n')\nsys.__stderr__.flush()\nos._exit(4)\n",
    )]);
    let cancel = Arc::default();
    let (ready, _) = send_with(
        &collection,
        PythonAccess::Allowed(&setup),
        Limits::default(),
        &cancel,
        &mut Memory::new(),
    );
    let Err(NotReady::Script(error)) = ready else {
        panic!("the request was sent");
    };
    assert_eq!(
        error.message,
        "Python stopped unexpectedly (exit code 4):\nabout to go"
    );

    let missing = Setup {
        choice: Choice::Path {
            path: "no/such/python".into(),
        },
        venv: PathBuf::new(),
    };
    let (ready, _) = send_with(
        &collection,
        PythonAccess::Allowed(&missing),
        Limits::default(),
        &cancel,
        &mut Memory::new(),
    );
    let Err(NotReady::Script(error)) = ready else {
        panic!("the request was sent");
    };
    assert!(
        error
            .message
            .starts_with("Python scripts can't run: there is no Python at "),
        "{}",
        error.message
    );
}
