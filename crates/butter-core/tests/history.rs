//! Keeping sent requests on this machine.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use butter_core::history::{
    Limits, MASK, Outcome, Record, RunRecord, RunResult, RunSummary, Store,
};
use butter_core::http::{
    Connection, ErrorKind, Exchange, Hop, Raw, Response, SendError, SentRequest, Timing,
};
use butter_core::model::{KeyValue, Method, Request};
use butter_core::runner::Verdict;

fn hop(
    url: &str,
    request_headers: &[(&str, &str)],
    status: u16,
    body: &[u8],
    raw_body: &[u8],
) -> Hop {
    let address: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    let headers: Vec<(String, String)> = request_headers
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    let mut raw_request = format!("GET {url} HTTP/1.1\r\n");
    for (n, v) in &headers {
        write!(raw_request, "{n}: {v}\r\n").unwrap();
    }
    raw_request.push_str("\r\n");
    let mut raw_response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n\r\n",
        raw_body.len()
    )
    .into_bytes();
    raw_response.extend_from_slice(raw_body);
    Hop {
        request: SentRequest {
            method: "GET".into(),
            url: url.into(),
            version: "HTTP/1.1",
            headers,
            body: Vec::new(),
        },
        response: Response {
            version: "HTTP/1.1".into(),
            status,
            reason: "OK".into(),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_vec(),
            encoded_size: raw_body.len(),
            decode_error: None,
        },
        raw: Raw {
            request: raw_request.into_bytes(),
            response: raw_response,
            exact: true,
            truncated: false,
        },
        timing: Timing {
            total: Duration::from_millis(12),
            ..Timing::default()
        },
        connection: Connection {
            remote: address,
            local: address,
            tls: None,
            proxy: None,
        },
    }
}

fn request(url: &str) -> Request {
    Request {
        name: "Get order".into(),
        method: Some(Method::Get),
        url: url.into(),
        headers: vec![KeyValue::new("Authorization", "Bearer {{token}}")],
        ..Request::default()
    }
}

struct Setup {
    _dir: tempfile::TempDir,
    base: PathBuf,
    root: PathBuf,
}

fn setup() -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("history");
    let root = dir.path().join("shop");
    fs::create_dir_all(&root).unwrap();
    Setup {
        base,
        root,
        _dir: dir,
    }
}

fn add(store: &Store, root: &Path, outcome: &Result<Exchange, SendError>, secrets: &[String]) {
    let request = request("{{host}}/orders/1");
    store
        .add(
            &Record {
                path: Path::new("orders/get.bru"),
                request: &request,
                environment: Some("prod"),
                outcome: outcome.as_ref(),
                secrets,
                warnings: &[],
                scripts: None,
                run: None,
                agent: None,
            },
            root,
        )
        .unwrap();
}

#[test]
fn many_sends_are_kept_in_one_go() {
    let s = setup();
    let limits = Limits {
        entries: 3,
        ..Limits::default()
    };
    let store = Store::for_collection(&s.base, &s.root, limits);
    let request = request("{{host}}/orders/1");
    let exchanges: Vec<_> = (200..205)
        .map(|status| Exchange {
            hops: vec![hop("http://h/", &[], status, b"", b"")],
        })
        .collect();
    let records = exchanges.iter().map(|exchange| Record {
        path: Path::new("orders/get.bru"),
        request: &request,
        environment: None,
        outcome: Ok(exchange),
        secrets: &[],
        warnings: &[],
        scripts: None,
        run: None,
        agent: None,
    });
    store.add_all(records, &s.root).unwrap();
    let list = store.list();
    let statuses: Vec<_> = list.iter().map(|s| s.status.unwrap()).collect();
    assert_eq!(statuses, [204, 203, 202]);
    assert!(list.iter().all(|s| store.load(&s.id).is_ok()));
    let files = fs::read_dir(store.dir().join("entries")).unwrap().count();
    assert_eq!(files, 3);
}

/// Every byte under `dir`, file by file.
fn everything(dir: &Path) -> Vec<u8> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(everything(&path));
        } else {
            all.extend(fs::read(&path).unwrap());
        }
    }
    all
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[test]
fn a_send_is_kept_and_read_back() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    assert_eq!(store.list(), []);
    let exchange = Exchange {
        hops: vec![
            hop("http://h/orders/1", &[], 301, b"", b""),
            hop(
                "http://h/orders/1/",
                &[("Accept", "*/*")],
                200,
                br#"{"id":1}"#,
                br#"{"id":1}"#,
            ),
        ],
    };
    add(&store, &s.root, &Ok(exchange.clone()), &[]);

    let list = store.list();
    assert_eq!(list.len(), 1);
    let summary = &list[0];
    assert_eq!(
        (
            summary.path.as_str(),
            summary.name.as_str(),
            summary.method.as_str(),
            summary.url.as_str(),
            summary.status,
            summary.duration_ms,
            summary.size,
            summary.environment.as_deref(),
        ),
        (
            "orders/get.bru",
            "Get order",
            "GET",
            "http://h/orders/1",
            Some(200),
            24,
            8,
            Some("prod"),
        )
    );
    let file = store
        .dir()
        .join("entries")
        .join(format!("{}.json", summary.id));
    assert_eq!(summary.bytes, fs::metadata(&file).unwrap().len());
    assert_eq!(
        fs::read_to_string(store.dir().join("collection"))
            .unwrap()
            .trim(),
        s.root.display().to_string()
    );

    let entry = store.load(&summary.id).unwrap();
    let Outcome::Response(kept) = &entry.outcome else {
        panic!("a response was kept");
    };
    assert_eq!(kept.hops.len(), 2);
    assert_eq!(kept.hops[1].request, exchange.hops[1].request);
    assert_eq!(kept.hops[1].response, exchange.hops[1].response);
    assert_eq!(kept.hops[1].raw, exchange.hops[1].raw);
    assert_eq!(kept.hops[1].connection, exchange.hops[1].connection);
    // The request as edited, variables and all.
    let request = entry.request().unwrap();
    assert_eq!(request.url, "{{host}}/orders/1");
    assert_eq!(request.headers[0].value, "Bearer {{token}}");
    assert!(!entry.shortened);
}

#[test]
fn secrets_never_reach_the_disk() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let secret = "hunter2-very-secret".to_owned();
    let body = format!(r#"{{"echo":"{secret}"}}"#);
    let mut exchange = Exchange {
        hops: vec![hop(
            &format!("http://h/a?key={secret}"),
            &[("Authorization", &format!("Bearer {secret}"))],
            200,
            body.as_bytes(),
            body.as_bytes(),
        )],
    };
    exchange.hops[0].request.body = format!("password={secret}").into_bytes();
    exchange.hops[0]
        .response
        .headers
        .push(("Set-Cookie".into(), format!("s={secret}")));
    add(
        &store,
        &s.root,
        &Ok(exchange),
        std::slice::from_ref(&secret),
    );

    let all = everything(store.dir());
    assert!(!contains(&all, &secret));
    assert!(!contains(&all, "hunter2"));
    let entry = store.load(&store.list()[0].id).unwrap();
    let Outcome::Response(kept) = &entry.outcome else {
        panic!()
    };
    let hop = &kept.hops[0];
    assert_eq!(hop.request.url, format!("http://h/a?key={MASK}"));
    assert_eq!(
        hop.response.body,
        format!(r#"{{"echo":"{MASK}"}}"#).into_bytes()
    );
    // An uncompressed raw body is masked like the decoded one.
    assert!(contains(
        &hop.raw.response,
        &format!(r#"{{"echo":"{MASK}"}}"#)
    ));
    assert!(!entry.shortened);
}

#[test]
fn script_results_are_kept_with_secrets_masked() {
    use butter_core::script::{Failure, Log, LogLevel, Phase, TestResult};
    use butter_core::sending::{PhaseRun, Report};

    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let secret = "hunter2-very-secret".to_owned();
    let report = Report {
        runs: vec![PhaseRun {
            phase: Phase::Tests,
            logs: vec![Log {
                level: LogLevel::Log,
                text: format!("token {secret}"),
            }],
            tests: vec![TestResult {
                name: "token".into(),
                failure: Some(Failure {
                    message: format!("expected '{secret}' to equal 'x'"),
                    expected: Some("'x'".into()),
                    actual: Some(format!("'{secret}'")),
                    location: None,
                }),
                skipped: Some(format!("without {secret}")),
            }],
            set: Vec::new(),
            error: None,
        }],
        ..Report::default()
    };
    let exchange = Exchange {
        hops: vec![hop("http://h/a", &[], 200, b"{}", b"{}")],
    };
    let request = request("http://h/a");
    store
        .add(
            &Record {
                path: Path::new("a.butter"),
                request: &request,
                environment: None,
                outcome: Ok(&exchange),
                secrets: std::slice::from_ref(&secret),
                warnings: &[],
                scripts: Some(&report),
                run: None,
                agent: None,
            },
            &s.root,
        )
        .unwrap();

    assert!(!contains(&everything(store.dir()), &secret));
    let entry = store.load(&store.list()[0].id).unwrap();
    let kept = entry.scripts.expect("the scripts' results are kept");
    assert_eq!(kept.runs[0].logs[0].text, format!("token {MASK}"));
    let test = &kept.runs[0].tests[0];
    assert_eq!(
        test.skipped.as_deref(),
        Some(format!("without {MASK}").as_str())
    );
    let failure = test.failure.as_ref().unwrap();
    assert_eq!(
        failure.actual.as_deref(),
        Some(format!("'{MASK}'").as_str())
    );

    // A send without scripts keeps nothing for them.
    add(&store, &s.root, &Ok(exchange), &[]);
    let entry = store.load(&store.list()[0].id).unwrap();
    assert!(entry.scripts.is_none());
}

#[test]
fn raw_bodies_that_hide_a_secret_are_left_out() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let secret = "s3cr3t-token".to_owned();
    let body = format!("token={secret}");
    // Chunked, the secret split across two chunks: masking the raw bytes
    // wouldn't find it.
    let chunked = b"8\r\ntoken=s3\r\n a\r\ncr3t-token\r\n0\r\n\r\n";
    let exchange = Exchange {
        hops: vec![hop("http://h/", &[], 200, body.as_bytes(), chunked)],
    };
    add(
        &store,
        &s.root,
        &Ok(exchange),
        std::slice::from_ref(&secret),
    );
    let all = everything(store.dir());
    assert!(!contains(&all, "s3\r\n"));
    let entry = store.load(&store.list()[0].id).unwrap();
    let Outcome::Response(kept) = &entry.outcome else {
        panic!()
    };
    // The head is kept, the body isn't.
    assert!(kept.hops[0].raw.response.ends_with(b"\r\n\r\n"));
    assert!(contains(&kept.hops[0].raw.response, "HTTP/1.1 200 OK"));
    assert!(entry.shortened);

    // Without a secret in it, a chunked body is kept as it came.
    let exchange = Exchange {
        hops: vec![hop("http://h/", &[], 200, b"token=s3cr3t-token", chunked)],
    };
    add(&store, &s.root, &Ok(exchange), &[]);
    let entry = store.load(&store.list()[0].id).unwrap();
    let Outcome::Response(kept) = &entry.outcome else {
        panic!()
    };
    assert!(kept.hops[0].raw.response.ends_with(chunked));
}

#[test]
fn bodies_are_cut_short_at_the_limit() {
    let s = setup();
    let limits = Limits {
        body: 100,
        ..Limits::default()
    };
    let store = Store::for_collection(&s.base, &s.root, limits);
    let big = vec![b'x'; 1000];
    let exchange = Exchange {
        hops: vec![hop("http://h/", &[], 200, &big, &big)],
    };
    add(&store, &s.root, &Ok(exchange), &[]);
    let summary = &store.list()[0];
    // The summary says how big the body really was.
    assert_eq!(summary.size, 1000);
    let entry = store.load(&summary.id).unwrap();
    let Outcome::Response(kept) = &entry.outcome else {
        panic!()
    };
    assert_eq!(kept.hops[0].response.body.len(), 100);
    assert!(kept.hops[0].raw.response.len() <= 100);
    assert!(entry.shortened);
}

#[test]
fn failed_sends_are_kept_with_their_reason() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let err = SendError {
        kind: ErrorKind::Timeout,
        message: "secret.example did not respond within 30 s".into(),
        hops: Vec::new(),
        certificate: None,
        client_certificate_wanted: None,
        missing_variable: false,
        proxy: None,
    };
    add(&store, &s.root, &Err(err), &["secret.example".to_owned()]);
    let summary = &store.list()[0];
    assert_eq!(
        (summary.status, summary.error),
        (None, Some(ErrorKind::Timeout))
    );
    // Without a hop, the URL is the request's own.
    assert_eq!(summary.url, "{{host}}/orders/1");
    let Outcome::NotSent(kept) = store.load(&summary.id).unwrap().outcome else {
        panic!()
    };
    assert_eq!(kept.message, format!("{MASK} did not respond within 30 s"));
}

#[test]
fn the_oldest_entries_go_over_the_limits() {
    let s = setup();
    let limits = Limits {
        entries: 3,
        ..Limits::default()
    };
    let store = Store::for_collection(&s.base, &s.root, limits);
    for n in 0..5u16 {
        let exchange = Exchange {
            hops: vec![hop("http://h/", &[], 200 + n, b"", b"")],
        };
        add(&store, &s.root, &Ok(exchange), &[]);
    }
    let statuses: Vec<_> = store.list().iter().map(|s| s.status.unwrap()).collect();
    assert_eq!(statuses, [204, 203, 202]);
    assert_eq!(
        fs::read_dir(store.dir().join("entries")).unwrap().count(),
        3
    );

    // By size: one more entry than fits pushes the oldest out, but the
    // newest stays even alone over the limit.
    let one = store.list()[0].bytes;
    let store = Store::for_collection(
        &s.base,
        &s.root,
        Limits {
            bytes: one * 2,
            ..Limits::default()
        },
    );
    add(
        &store,
        &s.root,
        &Ok(Exchange {
            hops: vec![hop("http://h/", &[], 299, b"", b"")],
        }),
        &[],
    );
    assert_eq!(store.list().len(), 2);
    let tiny = Store::for_collection(
        &s.base,
        &s.root,
        Limits {
            bytes: 1,
            ..Limits::default()
        },
    );
    add(
        &tiny,
        &s.root,
        &Ok(Exchange {
            hops: vec![hop("http://h/", &[], 298, b"", b"")],
        }),
        &[],
    );
    assert_eq!(tiny.list().len(), 1);
    assert_eq!(tiny.list()[0].status, Some(298));
}

#[test]
fn entries_can_be_removed_or_cleared() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    for status in [200, 201] {
        let exchange = Exchange {
            hops: vec![hop("http://h/", &[], status, b"", b"")],
        };
        add(&store, &s.root, &Ok(exchange), &[]);
    }
    let newest = store.list()[0].id.clone();
    store.remove(&newest).unwrap();
    assert_eq!(store.list().len(), 1);
    assert!(store.load(&newest).is_err());
    store.clear().unwrap();
    assert_eq!(store.list(), []);
    assert!(!store.dir().exists());
    // Clearing what isn't there is fine.
    store.clear().unwrap();
}

#[test]
fn a_damaged_index_line_is_skipped() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let exchange = Exchange {
        hops: vec![hop("http://h/", &[], 200, b"", b"")],
    };
    add(&store, &s.root, &Ok(exchange.clone()), &[]);
    fs::OpenOptions::new()
        .append(true)
        .open(store.dir().join("index.jsonl"))
        .unwrap()
        .write_all(b"{\"id\": \"half a line")
        .unwrap();
    add(&store, &s.root, &Ok(exchange), &[]);
    assert_eq!(store.list().len(), 2);
}

#[test]
fn each_collection_has_its_own_history() {
    let s = setup();
    let other = s.root.parent().unwrap().join("other");
    fs::create_dir_all(&other).unwrap();
    let a = Store::for_collection(&s.base, &s.root, Limits::default());
    let b = Store::for_collection(&s.base, &other, Limits::default());
    assert_ne!(a.dir(), b.dir());
    // The same folder however it's written.
    let again = Store::for_collection(&s.base, &s.root.join("."), Limits::default());
    assert_eq!(a.dir(), again.dir());
}

fn run_record(id: &str, time: u64, entries: &[&str]) -> RunRecord {
    RunRecord {
        summary: RunSummary {
            id: id.to_owned(),
            time,
            path: "orders".into(),
            name: "Orders".into(),
            environment: Some("prod".into()),
            rounds: 1,
            passed: entries.len(),
            failed: 0,
            skipped: 0,
            not_run: 0,
            tests_passed: 0,
            tests_failed: 0,
            tests_skipped: 0,
            assertions_passed: 0,
            assertions_failed: 0,
            duration_ms: 30,
            stopped: None,
        },
        iterations: 1,
        delay_ms: 0,
        at_once: 1,
        bail: false,
        data_file: None,
        partial: false,
        results: entries
            .iter()
            .map(|id| RunResult {
                iteration: 0,
                path: "orders/get.bru".into(),
                name: "Get order".into(),
                method: "GET".into(),
                verdict: Verdict::Passed,
                status: Some(200),
                error: None,
                duration_ms: 12,
                tests_passed: 0,
                tests_failed: 0,
                tests_skipped: 0,
                assertions_passed: 0,
                assertions_failed: 0,
                elsewhere: Vec::new(),
                entry: Some((*id).to_owned()),
            })
            .collect(),
    }
}

fn add_in_run(store: &Store, root: &Path, run: Option<&str>) -> String {
    let request = request("https://shop.example.test/orders/1");
    let exchange = Exchange {
        hops: vec![hop(
            "https://shop.example.test/orders/1",
            &[],
            200,
            b"{}",
            b"{}",
        )],
    };
    store
        .add(
            &Record {
                path: Path::new("orders/get.bru"),
                request: &request,
                environment: Some("prod"),
                outcome: Ok(&exchange),
                secrets: &[],
                warnings: &[],
                scripts: None,
                run,
                agent: None,
            },
            root,
        )
        .unwrap()
        .id
}

#[test]
fn a_run_is_kept_as_one_with_its_sends() {
    let s = setup();
    let store = Store::for_collection(&s.base, &s.root, Limits::default());
    let alone = add_in_run(&store, &s.root, None);
    let run = Store::new_run_id();
    let first = add_in_run(&store, &s.root, Some(&run));
    let second = add_in_run(&store, &s.root, Some(&run));
    let record = run_record(&run, 1, &[&first, &second]);
    store.add_run(&record, &s.root).unwrap();

    // The sends name their run; the run lists them.
    let list = store.list();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].run.as_deref(), Some(run.as_str()));
    assert_eq!(list[2].run, None);
    assert_eq!(store.runs(), vec![record.summary.clone()]);
    assert_eq!(store.load_run(&run).unwrap(), record);

    // Removing the run takes its sends with it, and only them.
    store.remove_run(&run).unwrap();
    assert_eq!(store.runs(), Vec::new());
    assert!(store.load_run(&run).is_err());
    let left: Vec<String> = store.list().into_iter().map(|s| s.id).collect();
    assert_eq!(left, [alone]);
}

#[test]
fn runs_go_with_the_oldest_sends() {
    let s = setup();
    let limits = Limits {
        entries: 2,
        ..Limits::default()
    };
    let store = Store::for_collection(&s.base, &s.root, limits);
    let old = Store::new_run_id();
    let first = add_in_run(&store, &s.root, Some(&old));
    let started = store.list()[0].time;
    store
        .add_run(&run_record(&old, started, &[&first]), &s.root)
        .unwrap();
    std::thread::sleep(Duration::from_millis(5));
    add_in_run(&store, &s.root, None);
    assert_eq!(store.runs().len(), 1);
    // A third send pushes out the run's only send, and the run with it.
    std::thread::sleep(Duration::from_millis(5));
    add_in_run(&store, &s.root, None);
    assert_eq!(store.runs(), Vec::new());
    assert!(store.load_run(&old).is_err());
}
