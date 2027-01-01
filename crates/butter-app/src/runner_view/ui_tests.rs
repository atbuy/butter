//! The runner driven in a headless window, against a local server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use butter_core::collection::Collection;
use butter_core::history::{Limits, Store};
use butter_core::runner::{Stopped, Verdict};
use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_component::Root;

use super::{Line, RunnerView};
use crate::editor::Editor;
use crate::editor::ui_tests::{TestServer, json_reply, serve};
use crate::response_panel::View;
use crate::session::Session;
use crate::settings::{Appearance, TabMode};

struct Harness {
    editor: Entity<Editor>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.editor.clone())
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    editor: Entity<Editor>,
    session: Entity<Session>,
    server: TestServer,
}

/// A collection whose `shop` folder holds List, Buy (which fails with a
/// 500) and Check (with a test), in that order, plus `ping` outside it.
fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let server = serve(|head| {
        let path = head.split(' ').nth(1).unwrap_or_default();
        if path.starts_with("/slow") {
            return None;
        }
        if path.starts_with("/fail") {
            return Some(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\nno"
                    .to_vec(),
            );
        }
        Some(json_reply(&format!("{{\"path\":\"{path}\"}}")))
    });
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
        crate::actions::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop-api");
    let files = [
        (
            "collection.butter",
            "format = 1\nname = \"Shop\"\n".to_owned(),
        ),
        (
            "environments/local.butter",
            format!(
                "vars = [\n  {{ name = \"base\", value = \"http://127.0.0.1:{}\" }},\n  {{ name = \"fruit\", value = \"none\" }},\n]\n",
                server.port
            ),
        ),
        ("shop/folder.butter", "name = \"Shop\"\n".to_owned()),
        (
            "shop/list.butter",
            "name = \"List\"\norder = 1\nmethod = \"GET\"\nurl = \"{{base}}/list/{{fruit}}\"\n"
                .to_owned(),
        ),
        (
            "shop/buy.butter",
            "name = \"Buy\"\norder = 2\nmethod = \"POST\"\nurl = \"{{base}}/fail\"\n".to_owned(),
        ),
        (
            "shop/check.butter",
            "name = \"Check\"\norder = 3\nmethod = \"GET\"\nurl = \"{{base}}/check\"\n".to_owned(),
        ),
        (
            "shop/check.test.js",
            "test('answers', () => expect(res.status).to.equal(200));\ntest('later', () => skip('not built yet'));\nconsole.log('checked');\n"
                .to_owned(),
        ),
        (
            "ping.butter",
            "name = \"Ping\"\nmethod = \"GET\"\nurl = \"{{base}}/ping\"\n".to_owned(),
        ),
    ];
    for (path, text) in &files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let collection = Arc::new(Collection::open(&root).unwrap());
    let history = dir.path().join("history");
    let mut editor = None;
    let mut session = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(Appearance::Dark, window, cx);
        let s = cx.new(|cx| {
            let mut s = Session::new(Arc::clone(&collection), Some("local"));
            s.keep_history(
                Store::for_collection(&history, &collection.root, Limits::default()),
                cx,
            );
            s
        });
        let e = cx.new(|cx| Editor::new(collection, s.clone(), TabMode::Tabs, cx));
        editor = Some(e.clone());
        session = Some(s);
        let harness = cx.new(|_| Harness { editor: e });
        Root::new(harness, window, cx)
    });
    cx.simulate_resize(size(px(1100.), px(700.)));
    // Runs answer from a thread of their own.
    cx.executor().allow_parking();
    cx.run_until_parked();
    let fixture = Fixture {
        _dir: dir,
        root,
        editor: editor.unwrap(),
        session: session.unwrap(),
        server,
    };
    (fixture, cx)
}

impl Fixture {
    fn runner(&self, start: &str, cx: &mut VisualTestContext) -> Entity<RunnerView> {
        let editor = self.editor.clone();
        let view = cx.update(|window, cx| {
            editor.update(cx, |e, cx| e.open_runner(Path::new(start), window, cx))
        });
        cx.run_until_parked();
        view
    }

    fn wait(view: &Entity<RunnerView>, cx: &mut VisualTestContext) {
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.read_entity(view, |v, _| v.is_running()) {
                cx.run_until_parked();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the run didn't finish within 5 seconds");
    }

    fn start(view: &Entity<RunnerView>, cx: &mut VisualTestContext) {
        view.update_in(cx, RunnerView::request_start);
        Self::wait(view, cx);
    }

    fn paths(&self) -> Vec<String> {
        self.server
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|head| head.split(' ').nth(1).unwrap_or_default().to_owned())
            .collect()
    }
}

/// Each result as `round:name verdict`.
fn results(view: &Entity<RunnerView>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.read_entity(view, |v, _| {
        v.done
            .iter()
            .map(|d| {
                format!(
                    "{}:{} {:?}",
                    d.result.iteration, d.result.name, d.result.verdict
                )
            })
            .collect()
    })
}

#[gpui::test]
fn a_folder_runs_in_order_and_each_result_opens(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let view = f.runner("shop", cx);
    // Before the run: the requests it will send.
    cx.read_entity(&view, |v, _| {
        let names: Vec<&str> = v.planned.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["List", "Buy", "Check"]);
        assert_eq!(v.lines.len(), 3);
        assert_eq!(v.path(), Path::new(".butter/run/shop"));
    });

    Fixture::start(&view, cx);
    assert_eq!(
        results(&view, cx),
        ["0:List Passed", "0:Buy Failed", "0:Check Passed"]
    );
    assert_eq!(f.paths(), ["/list/none", "/fail", "/check"]);
    cx.read_entity(&view, |v, _| {
        let check = &v.done[2].result;
        assert_eq!((check.tests_passed, check.tests_failed), (1, 0));
        assert_eq!(check.tests_skipped, 1);
        assert_eq!(check.status, Some(200));
        let totals = v.totals.as_ref().unwrap();
        assert_eq!((totals.passed, totals.failed), (2, 1));
    });

    // A click shows the response, with its tests and logs.
    view.update(cx, |v, cx| v.select(1, cx));
    let response = cx.read_entity(&view, |v, _| v.response.clone());
    assert_eq!(
        cx.read_entity(&response, |r, _| r.summary()),
        "500 Internal Server Error · 2 B"
    );
    view.update(cx, |v, cx| v.select(2, cx));
    assert_eq!(
        cx.read_entity(&response, |r, cx| r.lines(View::Tests, cx)),
        ["✓ answers", "– later", "  Skipped: not built yet"]
    );
    let report = cx.read_entity(&view, |v, _| {
        v.done[2].sent.as_ref().unwrap().report.clone()
    });
    let logs: Vec<String> = report.logs().map(|(_, l)| l.text.clone()).collect();
    assert_eq!(logs, ["checked"]);

    // The arrow keys move through the results.
    cx.update(|window, cx| {
        let focus = gpui::Focusable::focus_handle(view.read(cx), cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("up up");
    assert_eq!(cx.read_entity(&view, |v, _| v.selected), Some(0));
    cx.simulate_keystrokes("end");
    assert_eq!(cx.read_entity(&view, |v, _| v.selected), Some(2));

    // The history keeps the run as one, with its three sends.
    cx.run_until_parked();
    let (runs, sent) = cx.read_entity(&f.session, |s, _| (s.runs().to_vec(), s.history().to_vec()));
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (
            runs[0].name.as_str(),
            runs[0].path.as_str(),
            runs[0].passed,
            runs[0].failed
        ),
        ("Shop", "shop", 2, 1)
    );
    assert_eq!(sent.len(), 3);
    assert!(
        sent.iter()
            .all(|s| s.run.as_deref() == Some(runs[0].id.as_str()))
    );

    // Only the failed request, again.
    view.update_in(cx, RunnerView::request_run_failed);
    Fixture::wait(&view, cx);
    assert_eq!(results(&view, cx), ["0:Buy Failed"]);
    assert_eq!(f.paths().last().unwrap(), "/fail");
    assert_eq!(cx.read_entity(&f.session, |s, _| s.runs().len()), 2);
}

#[gpui::test]
fn a_data_file_runs_one_round_for_each_row(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let rows = f.root.join("rows.csv");
    fs::write(&rows, "fruit,note\napple,first\npear,second\n").unwrap();
    let view = f.runner("shop", cx);
    view.update(cx, |v, cx| v.load_data_file(rows, cx));
    // Read off the UI thread.
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| v.data.is_some()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.read_entity(&view, |v, _| {
        let data = v.data.as_ref().unwrap();
        assert_eq!((data.name.as_str(), data.rows.len()), ("rows.csv", 2));
    });
    Fixture::start(&view, cx);
    assert_eq!(
        results(&view, cx),
        [
            "0:List Passed",
            "0:Buy Failed",
            "0:Check Passed",
            "1:List Passed",
            "1:Buy Failed",
            "1:Check Passed"
        ]
    );
    let lists: Vec<String> = f
        .paths()
        .into_iter()
        .filter(|p| p.starts_with("/list"))
        .collect();
    assert_eq!(lists, ["/list/apple", "/list/pear"]);
    // Each round starts with its heading and row.
    cx.read_entity(&view, |v, _| {
        let rounds: Vec<usize> = v
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Round(r) => Some(*r),
                _ => None,
            })
            .collect();
        assert_eq!(rounds, [0, 1]);
        assert_eq!(v.rows[1][0], ("fruit".to_owned(), "pear".to_owned()));
    });

    // A file that isn't a list of rows says why.
    let broken = f.root.join("broken.json");
    fs::write(&broken, "{\"fruit\": \"apple\"}").unwrap();
    view.update(cx, |v, cx| v.load_data_file(broken, cx));
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| v.problem.is_some()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        cx.read_entity(&view, |v, _| v.problem.clone()).unwrap(),
        "broken.json must hold a list of objects, one for each round."
    );
}

#[gpui::test]
fn stopping_ends_the_run_and_settings_are_checked(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    fs::write(
        f.root.join("shop/buy.butter"),
        "name = \"Buy\"\norder = 2\nmethod = \"POST\"\nurl = \"{{base}}/slow\"\n",
    )
    .unwrap();
    let collection = Arc::new(Collection::open(&f.root).unwrap());
    let editor = f.editor.clone();
    let session = f.session.clone();
    cx.update(|window, cx| {
        session.update(cx, |s, cx| s.set_collection(Arc::clone(&collection), cx));
        editor.update(cx, |e, cx| e.set_collection(collection, window, cx));
    });
    let view = f.runner("shop", cx);

    // Iterations must be a whole number.
    let iterations = cx.read_entity(&view, |v, _| v.iterations.clone());
    iterations.update_in(cx, |input, window, cx| input.set_value("0", window, cx));
    view.update_in(cx, RunnerView::request_start);
    assert_eq!(
        cx.read_entity(&view, |v, _| v.problem.clone()).unwrap(),
        "Iterations must be a whole number from 1 to 100,000."
    );
    iterations.update_in(cx, |input, window, cx| input.set_value("2", window, cx));

    view.update_in(cx, RunnerView::request_start);
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| v.sending.contains_key(&(0, 1))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    view.update(cx, RunnerView::stop);
    Fixture::wait(&view, cx);
    assert_eq!(results(&view, cx), ["0:List Passed"]);
    cx.read_entity(&view, |v, _| {
        let totals = v.totals.as_ref().unwrap();
        assert_eq!(totals.stopped, Some(Stopped::Cancelled));
        // Buy and Check in the first round, all three in the second.
        assert_eq!(totals.not_run, 5);
        assert!(matches!(v.lines.last(), Some(Line::NotRun(5))));
    });
}

#[gpui::test]
fn a_kept_run_opens_from_the_history(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let view = f.runner("", cx);
    assert_eq!(cx.read_entity(&view, |v, _| v.name().to_owned()), "Shop");
    Fixture::start(&view, cx);
    assert_eq!(
        results(&view, cx),
        [
            "0:List Passed",
            "0:Buy Failed",
            "0:Check Passed",
            "0:Ping Passed"
        ]
    );
    cx.run_until_parked();
    let run = cx.read_entity(&f.session, |s, _| s.runs()[0].clone());
    assert_eq!((run.path.as_str(), run.passed), ("", 3));

    let editor = f.editor.clone();
    cx.update(|window, cx| editor.update(cx, |e, cx| e.open_past_run(&run.id, window, cx)));
    let past = cx.read_entity(&f.editor, |e, _| e.active_runner().unwrap().clone());
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.read_entity(&past, |v, _| v.done.len()) == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(results(&past, cx), results(&view, cx));
    cx.read_entity(&past, |v, _| {
        assert!(v.done.iter().all(|d| d.sent.is_none()));
        assert_eq!(v.done[1].result.verdict, Verdict::Failed);
    });
    // A click reads the send back from the history.
    past.update(cx, |v, cx| v.select(0, cx));
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.read_entity(&past, |v, _| v.done[0].sent.is_some()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let response = cx.read_entity(&past, |v, _| v.response.clone());
    assert!(
        cx.read_entity(&response, |r, _| r.summary())
            .starts_with("200 OK")
    );

    // Removing the run from the history closes its tab.
    let id = run.id.clone();
    f.session.update(cx, |s, cx| s.forget_run(&id, cx));
    cx.run_until_parked();
    let open: Vec<PathBuf> = cx.read_entity(&f.editor, Editor::open_paths);
    assert_eq!(open, [PathBuf::from(".butter/run")]);
}

#[gpui::test]
fn several_at_once_are_listed_in_the_runs_order(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // List is never answered; Buy and Check are, in both rounds.
    fs::write(
        f.root.join("shop/list.butter"),
        "name = \"List\"\norder = 1\nmethod = \"GET\"\nurl = \"{{base}}/slow\"\n",
    )
    .unwrap();
    let collection = Arc::new(Collection::open(&f.root).unwrap());
    let (editor, session) = (f.editor.clone(), f.session.clone());
    cx.update(|window, cx| {
        session.update(cx, |s, cx| s.set_collection(Arc::clone(&collection), cx));
        editor.update(cx, |e, cx| e.set_collection(collection, window, cx));
    });
    let view = f.runner("shop", cx);
    let (iterations, at_once) =
        cx.read_entity(&view, |v, _| (v.iterations.clone(), v.at_once.clone()));
    at_once.update_in(cx, |input, window, cx| input.set_value("0", window, cx));
    view.update_in(cx, RunnerView::request_start);
    assert_eq!(
        cx.read_entity(&view, |v, _| v.problem.clone()).unwrap(),
        "At once must be a whole number, 1 or more."
    );
    at_once.update_in(cx, |input, window, cx| input.set_value("3", window, cx));
    iterations.update_in(cx, |input, window, cx| input.set_value("2", window, cx));
    view.update_in(cx, RunnerView::request_start);
    let lines = |v: &RunnerView| -> Vec<String> {
        v.lines
            .iter()
            .map(|line| match line {
                Line::Round(n) => format!("round {n}"),
                Line::Done(ix) => v.done[*ix].result.name.clone(),
                Line::Sending(_, ix) => format!("{}…", v.run_items[*ix].name),
                Line::NotRun(n) => format!("{n} not run"),
                Line::Planned(_) => "planned".to_owned(),
            })
            .collect()
    };
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| v.done.len()) == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        cx.read_entity(&view, |v, _| lines(v)),
        [
            "round 0", "List…", "Buy", "Check", "round 1", "List…", "Buy", "Check"
        ]
    );
    view.update(cx, RunnerView::stop);
    Fixture::wait(&view, cx);
    assert_eq!(
        cx.read_entity(&view, |v, _| lines(v)),
        [
            "round 0",
            "Buy",
            "Check",
            "round 1",
            "Buy",
            "Check",
            "2 not run"
        ]
    );

    // The kept run has the setting, and the same order.
    let run = cx.read_entity(&f.session, |s, _| s.runs()[0].clone());
    let editor = f.editor.clone();
    cx.update(|window, cx| editor.update(cx, |e, cx| e.open_past_run(&run.id, window, cx)));
    let past = cx.read_entity(&f.editor, |e, _| e.active_runner().unwrap().clone());
    for _ in 0..100 {
        cx.run_until_parked();
        if cx.read_entity(&past, |v, _| v.done.len()) == 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(results(&past, cx), results(&view, cx));
    let kept = cx.read_entity(&past, |v, cx| v.at_once.read(cx).value().to_string());
    assert_eq!(kept, "3");
}

#[gpui::test]
fn a_protected_environment_is_unlocked_then_asks_about_changes(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.session.update(cx, |s, cx| {
        s.protection().protect("local", "butter", &[], &[]).unwrap();
        s.protection_changed(cx);
    });
    let dialog =
        |cx: &mut VisualTestContext| cx.update(gpui_component::WindowExt::has_active_dialog);
    let view = f.runner("shop", cx);
    view.update_in(cx, RunnerView::request_start);
    cx.run_until_parked();
    assert!(dialog(cx));
    cx.simulate_input("butter");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Buy is a POST, so the run is asked about too.
    assert!(dialog(cx));
    assert!(!cx.read_entity(&view, |v, _| v.is_running()));
    assert_eq!(f.paths(), Vec::<String>::new());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!dialog(cx));
    Fixture::wait(&view, cx);
    assert_eq!(f.paths().len(), 3);
}
