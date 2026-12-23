//! Collection runs: every request of a folder, round after round, against
//! a local server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
