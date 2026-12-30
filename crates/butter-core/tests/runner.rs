//! Collection runs: every request of a folder, round after round, against
//! a local server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::http::{Client, Options};
use butter_core::runner::{
    self, Event, Ran, RanResult, Runner, Settings, Stopped, Totals, Verdict,
};
use butter_core::script::Limits;
use butter_core::secrets::MemoryStore;
use butter_core::sending::{Memory, PythonAccess};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// A server that answers with the request's path, 500 for paths with
/// `/fail` in them, and only after 5 s for `/slow`. It keeps the paths.
async fn serve() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let paths: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = paths.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let log = log.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut chunk = [0u8; 4096];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&chunk[..n]);
                }
                let text = String::from_utf8_lossy(&data);
                let path = text.split(' ').nth(1).unwrap_or_default().to_owned();
                log.lock().unwrap().push(path.clone());
                if path.contains("/slow") {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                let status = if path.contains("/fail") {
                    "500 Internal Server Error"
                } else {
                    "200 OK"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{path}",
                    path.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    (format!("http://{address}"), paths)
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// A collection with a `shop` folder of three requests, in this order:
/// list (with a test on the data row), buy, then check; and `other/ping`.
fn collection(base: &str, extra: &[(&str, &str)]) -> (tempfile::TempDir, Collection) {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        &[
            ("collection.butter", "format = 1\nname = \"Shop\"\n"),
            (
                "environments/local.butter",
                &format!(
                    "vars = [\n  {{ name = \"base\", value = \"{base}\" }},\n  {{ name = \"fruit\", value = \"none\" }},\n]\n"
                ),
            ),
            ("shop/folder.butter", "name = \"Shop\"\n"),
            (
                "shop/list.butter",
                "name = \"List\"\norder = 1\nmethod = \"GET\"\nurl = \"{{base}}/list/{{fruit}}\"\n",
            ),
            (
                "shop/list.test.js",
                "test('row', () => {\n  expect(res.body).to.equal(`/list/${pm.iterationData.get('fruit') ?? 'none'}`);\n  console.log(`${pm.info.iteration + 1} of ${pm.info.iterationCount}`);\n});\n",
            ),
            (
                "shop/buy.butter",
                "name = \"Buy\"\norder = 2\nmethod = \"POST\"\nurl = \"{{base}}/{{buy}}\"\nvars = [\n  { name = \"buy\", value = \"buy\" },\n]\n",
            ),
            (
                "shop/check.butter",
                "name = \"Check\"\norder = 3\nmethod = \"GET\"\nurl = \"{{base}}/check\"\n",
            ),
            (
                "other/ping.butter",
                "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping\"\n",
            ),
        ],
    );
    write(dir.path(), extra);
    let collection = Collection::open(dir.path()).unwrap();
    (dir, collection)
}

struct Outcome {
    totals: Totals,
    ran: Vec<Ran>,
    sending: Vec<(usize, usize)>,
    warnings: Vec<String>,
}

async fn run(
    collection: &Collection,
    start: &str,
    settings: &Settings,
    cancel: &Arc<AtomicBool>,
) -> Outcome {
    let store = MemoryStore::new();
    let client = Client::new();
    let runner = Runner {
        collection,
        start: Path::new(start),
        environment: collection.environment("local"),
        secrets: &store,
        overrides: None,
        client: &client,
        options: &Options::default(),
        limits: Limits::default(),
        settings,
        cancel,
        python: PythonAccess::Undecided,
        reach: butter_core::prepare::Reach::Everything,
        specifications: None,
        others: None,
        compared_with: None,
        check_tests: false,
        before_each: None,
    };
    let mut ran = Vec::new();
    let mut sending = Vec::new();
    let mut warnings = Vec::new();
    let totals = runner
        .run(&mut Memory::new(), |event| match event {
            Event::Sending { iteration, index } => sending.push((iteration, index)),
            Event::Done(done) => ran.push(*done),
            Event::Warning(message) => warnings.push(message),
        })
        .await;
    Outcome {
        totals,
        ran,
        sending,
        warnings,
    }
}

fn names(ran: &[Ran]) -> Vec<String> {
    ran.iter()
        .map(|r| format!("{}:{}", r.iteration, r.name))
        .collect()
}

#[tokio::test]
async fn a_folder_runs_in_tree_order_once_for_each_data_row() {
    let (base, paths) = serve().await;
    let (_dir, collection) = collection(&base, &[]);
    let rows = runner::parse_csv("fruit,buy\napple,buy/apple\npear,buy/pear\n").unwrap();
    let settings = Settings {
        data: rows,
        // A data file decides the rounds.
        iterations: 5,
        ..Settings::default()
    };
    let out = run(&collection, "shop", &settings, &Arc::default()).await;

    assert_eq!(
        names(&out.ran),
        ["0:List", "0:Buy", "0:Check", "1:List", "1:Buy", "1:Check"]
    );
    assert_eq!(
        out.sending,
        [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]
    );
    // The row's values win over the environment's and the request's own.
    assert_eq!(
        *paths.lock().unwrap(),
        [
            "/list/apple",
            "/buy/apple",
            "/check",
            "/list/pear",
            "/buy/pear",
            "/check"
        ]
    );
    // Scripts see the row and the round.
    let list = &out.ran[3];
    assert!(list.report.ok(), "{:?}", list.report);
    let logs: Vec<&str> = list.report.logs().map(|(_, l)| l.text.as_str()).collect();
    assert_eq!(logs, ["2 of 2"]);
    assert_eq!(out.totals.passed, 6);
    assert_eq!(out.totals.tests_passed, 2);
    assert_eq!(out.totals.stopped, None);
    assert_eq!(out.ran[1].folders, Vec::<String>::new());
}

#[tokio::test]
async fn iterations_repeat_the_run_with_a_delay_between_requests() {
    let (base, paths) = serve().await;
    let (_dir, collection) = collection(&base, &[]);
    let settings = Settings {
        iterations: 2,
        delay: Duration::from_millis(60),
        ..Settings::default()
    };
    let started = std::time::Instant::now();
    let out = run(&collection, "", &settings, &Arc::default()).await;
    // Four requests a round, so seven waits between eight sends.
    assert!(started.elapsed() >= Duration::from_millis(7 * 60));
    assert_eq!(paths.lock().unwrap().len(), 8);
    // Folders in the tree's order, named from the run's start.
    assert_eq!(out.ran[0].folders, ["other"]);
    assert_eq!(out.ran[1].folders, ["Shop"]);
    // Without a data row, the environment's value is used.
    assert_eq!(paths.lock().unwrap()[1], "/list/none");
    assert_eq!(out.totals.passed, 8);
}

#[tokio::test]
async fn stopping_on_the_first_failure_leaves_the_rest_not_run() {
    let (base, _paths) = serve().await;
    let (_dir, collection) = collection(
        &base,
        &[(
            "shop/buy.butter",
            "name = \"Buy\"\norder = 2\nmethod = \"POST\"\nurl = \"{{base}}/fail\"\n",
        )],
    );
    let mut settings = Settings {
        iterations: 2,
        bail: true,
        ..Settings::default()
    };
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert_eq!(names(&out.ran), ["0:List", "0:Buy"]);
    assert_eq!(out.ran[1].verdict(), Verdict::Failed);
    assert_eq!(out.totals.stopped, Some(Stopped::Failure));
    // Check in the first round, and all three of the second.
    assert_eq!(out.totals.not_run, 4);

    // Without it the run goes on.
    settings.bail = false;
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert_eq!(out.ran.len(), 6);
    assert_eq!((out.totals.passed, out.totals.failed), (4, 2));

    // Running only the failed request again.
    settings.only = Some(vec![PathBuf::from("shop/buy.butter")]);
    settings.iterations = 1;
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert_eq!(names(&out.ran), ["0:Buy"]);
    assert_eq!(out.ran[0].index, 0);
}

#[tokio::test]
async fn scripts_skip_stop_and_choose_the_next_request() {
    let (base, paths) = serve().await;
    let (_dir, collection) = collection(
        &base,
        &[
            ("shop/list.pre.js", "bru.runner.skipRequest();\n"),
            ("shop/buy.post.js", "bru.setNextRequest('Nowhere');\n"),
            ("shop/check.post.js", "bru.runner.stopExecution();\n"),
        ],
    );
    let settings = Settings {
        iterations: 3,
        ..Settings::default()
    };
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert_eq!(names(&out.ran), ["0:List", "0:Buy", "0:Check"]);
    assert!(matches!(out.ran[0].result, RanResult::Skipped));
    assert_eq!(*paths.lock().unwrap(), ["/buy", "/check"]);
    assert_eq!(out.warnings.len(), 1);
    assert!(out.warnings[0].contains("`Nowhere`"), "{:?}", out.warnings);
    assert_eq!(out.totals.skipped, 1);
    assert_eq!(out.totals.stopped, Some(Stopped::Script));
    assert_eq!(out.totals.not_run, 6);
}

#[tokio::test]
async fn cancelling_stops_a_request_on_its_way() {
    let (base, _paths) = serve().await;
    let (_dir, collection) = collection(
        &base,
        &[(
            "shop/buy.butter",
            "name = \"Buy\"\norder = 2\nmethod = \"POST\"\nurl = \"{{base}}/slow\"\n",
        )],
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        flag.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let out = run(&collection, "shop", &Settings::default(), &cancel).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(names(&out.ran), ["0:List"]);
    assert_eq!(out.sending.len(), 2);
    assert_eq!(out.totals.stopped, Some(Stopped::Cancelled));
    assert_eq!(out.totals.not_run, 2);
}

// Several requests at once. The run blocks its thread, so the server needs
// others: `multi_thread`.

/// A server that answers `/meet` only once `group` such requests are there
/// together, and everything else at once. It keeps the most it had at one
/// time.
async fn serve_groups(group: usize) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let most = Arc::new(AtomicUsize::new(0));
    let (peak, here) = (most.clone(), Arc::new(AtomicUsize::new(0)));
    let barrier = Arc::new(tokio::sync::Barrier::new(group));
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (peak, here, barrier) = (peak.clone(), here.clone(), barrier.clone());
            tokio::spawn(async move {
                let mut data = vec![0u8; 4096];
                let n = socket.read(&mut data).await.unwrap();
                peak.fetch_max(here.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                let text = String::from_utf8_lossy(&data[..n]).into_owned();
                if text.contains("/meet") {
                    barrier.wait().await;
                    // Long enough for one too many to show.
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
                here.fetch_sub(1, Ordering::SeqCst);
                let status = if text.contains("/fail") {
                    "500 No"
                } else {
                    "200 OK"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{address}"), most)
}

/// Gives the three requests of `shop` these paths.
fn with_paths(
    base: &str,
    paths: [&str; 3],
    extra: &[(&str, &str)],
) -> (tempfile::TempDir, Collection) {
    let texts: Vec<(String, String)> = [("list", "List"), ("buy", "Buy"), ("check", "Check")]
        .iter()
        .zip(paths)
        .enumerate()
        .map(|(i, ((file, name), path))| {
            (
                format!("shop/{file}.butter"),
                format!(
                    "name = \"{name}\"\norder = {}\nmethod = \"GET\"\nurl = \"{{{{base}}}}{path}\"\n",
                    i + 1
                ),
            )
        })
        .collect();
    let mut files: Vec<(&str, &str)> = texts
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    files.push(("shop/list.test.js", ""));
    files.extend(extra);
    collection(base, &files)
}

fn at_once(at_once: usize, iterations: usize) -> Settings {
    Settings {
        at_once,
        iterations,
        ..Settings::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn as_many_as_asked_are_on_their_way_across_rounds() {
    // Answered only four at a time, and a round has three.
    let (base, most) = serve_groups(4).await;
    let (_dir, collection) = with_paths(&base, ["/meet"; 3], &[]);
    let out = run(&collection, "shop", &at_once(4, 4), &Arc::default()).await;
    assert_eq!(most.load(Ordering::SeqCst), 4);
    assert_eq!((out.totals.passed, out.totals.not_run), (12, 0));
    assert_eq!(out.totals.stopped, None);
    // Started in order, and each finished once.
    let places: Vec<_> = (0..4).flat_map(|r| (0..3).map(move |i| (r, i))).collect();
    assert_eq!(out.sending, places);
    let mut done: Vec<_> = out.ran.iter().map(|r| (r.iteration, r.index)).collect();
    done.sort_unstable();
    assert_eq!(done, places);
}

#[tokio::test(flavor = "multi_thread")]
async fn each_of_several_starts_from_what_was_known_at_the_start() {
    let (base, _) = serve_groups(1).await;
    let (_dir, collection) = with_paths(
        &base,
        ["/list", "/buy", "/check"],
        &[
            ("shop/list.pre.js", "bru.setVar('seen', 'yes');\n"),
            (
                "shop/check.test.js",
                "test('unseen', () => expect(bru.getVar('seen')).to.equal(undefined));\n",
            ),
        ],
    );
    // Check of the second round starts well after List of the first ended.
    let settings = Settings {
        delay: Duration::from_millis(60),
        ..at_once(2, 2)
    };
    let started = std::time::Instant::now();
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert!(started.elapsed() >= Duration::from_millis(5 * 60));
    assert_eq!((out.totals.passed, out.totals.tests_passed), (6, 2));
    // One after another, the value is there.
    let out = run(&collection, "shop", &at_once(1, 1), &Arc::default()).await;
    assert_eq!(out.totals.tests_failed, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_failure_those_on_their_way_finish() {
    let (base, _) = serve_groups(1).await;
    let (_dir, collection) = with_paths(&base, ["/fail", "/meet", "/check"], &[]);
    let settings = Settings {
        bail: true,
        ..at_once(2, 5)
    };
    let out = run(&collection, "shop", &settings, &Arc::default()).await;
    assert_eq!(names(&out.ran), ["0:List", "0:Buy"]);
    assert_eq!((out.totals.passed, out.totals.failed), (1, 1));
    assert_eq!(out.totals.stopped, Some(Stopped::Failure));
    assert_eq!(out.totals.not_run, 13);
}

#[tokio::test(flavor = "multi_thread")]
async fn among_several_scripts_stop_the_run_but_do_not_choose_the_next() {
    let (base, _) = serve_groups(1).await;
    let (_dir, collection) = with_paths(
        &base,
        ["/list", "/buy", "/check"],
        &[("shop/list.post.js", "bru.setNextRequest('Check');\n")],
    );
    let out = run(&collection, "shop", &at_once(2, 2), &Arc::default()).await;
    assert_eq!(out.ran.len(), 6);
    assert_eq!(out.warnings.len(), 1, "{:?}", out.warnings);
    assert!(out.warnings[0].contains("`Check`"), "{:?}", out.warnings);

    let (_dir, collection) = with_paths(
        &base,
        ["/list", "/meet", "/check"],
        &[("shop/list.post.js", "bru.runner.stopExecution();\n")],
    );
    let out = run(&collection, "shop", &at_once(2, 50), &Arc::default()).await;
    assert_eq!(out.totals.stopped, Some(Stopped::Script));
    assert_eq!(out.totals.not_run + out.ran.len(), 150);
    assert!(out.ran.len() < 10, "{:?}", names(&out.ran));
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_stops_all_on_their_way() {
    // Nobody is ever answered: the server waits for a tenth.
    let (base, _) = serve_groups(10).await;
    let (_dir, collection) = with_paths(&base, ["/meet"; 3], &[]);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        flag.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let out = run(&collection, "shop", &at_once(5, 3), &cancel).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!((out.sending.len(), out.ran.len()), (5, 0));
    assert_eq!(out.totals.stopped, Some(Stopped::Cancelled));
    assert_eq!(out.totals.not_run, 9);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_script_does_not_slow_the_others() {
    let (base, _) = serve_groups(1).await;
    let (_dir, collection) = with_paths(
        &base,
        ["/list", "/buy", "/check"],
        &[(
            "shop/list.pre.js",
            "const end = Date.now() + 400;\nwhile (Date.now() < end) {}\n",
        )],
    );
    let out = run(&collection, "shop", &at_once(3, 1), &Arc::default()).await;
    assert_eq!(out.totals.passed, 3);
    // List finished last, and the others' times don't have its script's.
    assert_eq!(out.ran[2].name, "List");
    for ran in &out.ran {
        let RanResult::Response(exchange) = &ran.result else {
            panic!("no response");
        };
        assert!(exchange.total_time() < Duration::from_millis(300));
    }
}
