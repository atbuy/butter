//! Comparing two responses, however the comparison is opened.

use std::sync::atomic::{AtomicUsize, Ordering};

use butter_core::local::ResponsePart::Body;
use butter_core::model::Request;

use super::*;
use crate::compare_view::CompareView;
use crate::together_view::TogetherView;

/// The comparison shown, once it is worked out.
fn comparison(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<CompareView> {
    for _ in 0..500 {
        cx.run_until_parked();
        let view = results(w, cx).read_with(cx, |v, _| v.comparison());
        let view = view.expect("nothing is compared");
        if view.read_with(cx, |v, _| v.is_ready()) {
            cx.run_until_parked();
            return view;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("not compared within 5 seconds");
}

fn active_results(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    matches!(active_tab(w, cx), Some(crate::editor::TabView::Together(_)))
}

fn changes(view: &Entity<CompareView>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.run_until_parked();
    let lines = view.read_with(cx, |v, _| v.lines());
    lines
        .into_iter()
        .filter(|l| ["- ", "+ ", "~"].iter().any(|mark| l.starts_with(mark)))
        .collect()
}

/// Answers each request with the next number in `n`, and the path it was
/// sent to.
fn counting() -> TestServer {
    let count = AtomicUsize::new(0);
    serve(move |head| {
        let n = count.fetch_add(1, Ordering::Relaxed);
        let path = head.split(' ').nth(1).unwrap_or_default();
        let path = path.split('?').next().unwrap_or_default();
        Some(json_reply(&format!(
            r#"{{"same":[1,2],"n":{n},"path":"{path}"}}"#
        )))
    })
}

#[gpui::test]
fn two_requests_sent_together_are_compared_at_once(cx: &mut TestAppContext) {
    let server = serve(|head| {
        Some(json_reply(if head.starts_with("POST") {
            r#"{"id":1,"status":"open"}"#
        } else {
            r#"{"status":"shipped","id":1,"new":true}"#
        }))
    });
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    assert_eq!(
        finished(&w, cx),
        ["Create order: 200 OK", "Health check: 200 OK"]
    );
    let view = comparison(&w, cx);
    let differences = [
        "+ \"new\": true,",
        "- \"status\": \"open\"",
        "+ \"status\": \"shipped\"",
    ];
    assert_eq!(changes(&view, cx), differences);
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 2);
    let results = results(&w, cx);
    let name = results.read_with(cx, |v, _| v.name());
    assert_eq!(name, "Compare 2 requests");
    let missing = unnamed("comparison", &a11y_tree(cx));
    assert_eq!(missing, Vec::<String>::new());

    // Either one's response is a click away, and so is the way back.
    results.update_in(cx, |v, window, cx| window.focus(&v.rows_focus(), cx));
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let summary = results.read_with(cx, |v, cx| {
        assert!(v.comparison().is_none());
        v.response().read(cx).summary()
    });
    assert_eq!(summary, "200 OK · 38 B");
    click("compare", cx);
    assert_eq!(changes(&comparison(&w, cx), cx), differences);

    cx.simulate_keystrokes("ctrl-enter");
    finished(&w, cx);
    assert_eq!(changes(&comparison(&w, cx), cx), differences);
    assert_eq!(received(&server).len(), 4);
    assert_eq!(tab_names(&w, cx), [".butter/together/1"]);
}

#[gpui::test]
fn two_of_many_results_are_compared_when_both_are_selected(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    finished(&w, cx);
    let results = results(&w, cx);
    assert!(results.read_with(cx, |v, _| v.comparison().is_none()));
    // The first and the last.
    cx.simulate_keystrokes("shift-down shift-down");
    let view = comparison(&w, cx);
    let lines = changes(&view, cx);
    assert_eq!(
        lines[lines.len() - 2..],
        ["- \"path\": \"/orders\"", "+ \"path\": \"/health\""]
    );
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert!(results.read_with(cx, |v, _| v.comparison().is_none()));
}

#[gpui::test]
fn a_field_is_ignored_from_its_row_and_stays_ignored(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end ctrl-alt-enter");
    cx.run_until_parked();
    cx.simulate_input("2");
    cx.simulate_keystrokes("enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 1);

    // The keys go through the differences.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    // Enter is the button's there: it doesn't open the request.
    assert_eq!(tab_names(&w, cx), [".butter/together/1"]);
    click("ignore-field", cx);
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 0);
    let lines = changes(&view, cx);
    assert!(lines.iter().all(|l| l.starts_with('~')), "{lines:?}");
    assert_eq!(lines.len(), 2);
    let kept = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(kept.contains("health.butter"), "{kept}");
    assert!(
        fs::read_to_string(f.root.join(".butter/.gitignore")).is_ok(),
        "kept out of Git"
    );

    // Still so for the next two.
    cx.simulate_keystrokes("ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 0);
    // Until it is counted again.
    click("ignored-fields", cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 1);
}

#[gpui::test]
fn a_request_is_compared_in_two_environments(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let staging = f.root.join("environments/staging.butter");
    let staging = if staging.is_file() {
        staging
    } else {
        f.root.join("environments/Staging.butter")
    };
    let text = fs::read_to_string(&staging).unwrap();
    let url = format!("http://127.0.0.1:{}/staging", server.port);
    let changed = text.replace("https://api.staging.example.com", &url);
    assert_ne!(changed, text);
    fs::write(&staging, changed).unwrap();
    fs::write(
        f.root.join("health.post.js"),
        "env.set(\"seen\", res.body.path);\n",
    )
    .unwrap();
    let (w, cx) = open_with_server(&f, server.port, cx);
    session(&w, cx).update(cx, |s, cx| s.set_confirms("Staging", true, cx).unwrap());

    cx.simulate_keystrokes("end ctrl-alt-e");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    let missing = unnamed("the question", &a11y_tree(cx));
    assert_eq!(missing, Vec::<String>::new());
    // The one chosen and the other. Staging asks before anything is sent.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(received(&server), Vec::<String>::new());
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    cx.simulate_keystrokes("enter");
    finished(&w, cx);
    assert_eq!(
        received(&server),
        ["GET /health HTTP/1.1", "GET /staging/health HTTP/1.1"]
    );
    let view = comparison(&w, cx);
    let lines = changes(&view, cx);
    assert_eq!(
        lines[lines.len() - 2..],
        ["- \"path\": \"/health\"", "+ \"path\": \"/staging/health\""]
    );
    let origins = results(&w, cx).read_with(cx, TogetherView::origins);
    assert_eq!(origins, ["local", "Staging"]);
    // What each one's script set is kept for its own environment.
    let memory = session(&w, cx).read_with(cx, |s, _| {
        s.job(Path::new("health.butter"), Request::default()).memory
    });
    for (name, path) in [("local", "/health"), ("Staging", "/staging/health")] {
        let seen = memory.environment(name).get("seen").cloned().flatten();
        assert_eq!(seen.as_deref(), Some(path), "{name}");
    }
    // The one chosen is still local, and sending again keeps to the two.
    let chosen = session(&w, cx).read_with(cx, |s, _| s.environment().map(str::to_owned));
    assert_eq!(chosen.as_deref(), Some("local"));
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    finished(&w, cx);
    let origins = results(&w, cx).read_with(cx, TogetherView::origins);
    assert_eq!(origins, ["local", "Staging"]);
    assert_eq!(received(&server).len(), 4);
}

#[gpui::test]
fn the_same_environment_twice_is_not_compared(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end ctrl-alt-e");
    cx.run_until_parked();
    // The second becomes the first of the list, local.
    click("compared-environment-1", cx);
    cx.simulate_keystrokes("home down enter");
    cx.run_until_parked();
    let shown = labels(&a11y_tree(cx), "Button");
    assert!(shown.contains(&"First: local".to_owned()), "{shown:?}");
    if shown.contains(&"Second: local".to_owned()) {
        click("dialog-ok", cx);
        assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
        assert_eq!(received(&server), Vec::<String>::new());
    } else {
        panic!("another was chosen: {shown:?}");
    }
    assert_eq!(tab_names(&w, cx), Vec::<String>::new());
}

#[gpui::test]
fn a_response_is_compared_with_the_last_one(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    let send = |w: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("ctrl-enter");
        let view = shown(w, cx).unwrap();
        wait_for_response(&view, cx);
    };
    cx.simulate_keystrokes("end enter");
    send(&w, cx);
    wait_for_history(&w, 1, cx);
    // Nothing to compare the first one with.
    assert!(cx.debug_bounds("compare-with-last").is_none());
    cx.simulate_keystrokes("ctrl-alt-6");
    cx.run_until_parked();
    assert_eq!(tab_names(&w, cx), ["health.butter"]);
    send(&w, cx);
    click("compare-with-last", cx);
    let view = comparison(&w, cx);
    assert_eq!(changes(&view, cx), ["- \"n\": 0,", "+ \"n\": 1,"]);
    let results_view = results(&w, cx);
    assert_eq!(
        results_view.read_with(cx, |v, _| v.name()),
        "Compare Health check"
    );
    // Again: only one is sent, and compared with the latest.
    cx.simulate_keystrokes("ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    assert_eq!(changes(&view, cx), ["- \"n\": 1,", "+ \"n\": 2,"]);
    cx.simulate_keystrokes("ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    assert_eq!(changes(&view, cx), ["- \"n\": 2,", "+ \"n\": 3,"]);
    assert_eq!(received(&server).len(), 4);
    wait_for_history(&w, 4, cx);
}

#[gpui::test]
fn the_last_response_comes_from_the_history(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    {
        let (w, cx) = open_with_server(&f, server.port, cx);
        cx.simulate_keystrokes("end enter ctrl-enter");
        let view = shown(&w, cx).unwrap();
        wait_for_response(&view, cx);
        wait_for_history(&w, 1, cx);
    }
    // Butter was closed since.
    let (w, cx) = window(Some(f.root.clone()), cx);
    wait_for_history(&w, 1, cx);
    session(&w, cx).update(cx, |s, cx| s.set_environment(Some("local"), cx));
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-enter");
    let view = shown(&w, cx).unwrap();
    wait_for_response(&view, cx);
    wait_for_history(&w, 2, cx);
    cx.simulate_keystrokes("ctrl-alt-6");
    for _ in 0..500 {
        cx.run_until_parked();
        if tab_names(&w, cx).len() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let view = comparison(&w, cx);
    assert_eq!(changes(&view, cx), ["- \"n\": 0,", "+ \"n\": 1,"]);
}

#[gpui::test]
fn a_body_kept_in_part_is_not_compared(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(&format!("\"{}\"", "a".repeat(3 << 20)))));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    // Sent from a results tab, so the request's own tab has to read it from
    // the history.
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    finished(&w, cx);
    wait_for_history(&w, 2, cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-enter");
    let view = shown(&w, cx).unwrap();
    wait_for_response(&view, cx);
    wait_for_history(&w, 3, cx);
    cx.simulate_keystrokes("ctrl-alt-6");
    let mut told = None;
    for _ in 0..500 {
        cx.run_until_parked();
        if active_results(&w, cx) {
            told = comparison(&w, cx).read_with(cx, |v, _| v.told_text());
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        told.as_deref(),
        Some("The history kept only the first 2.1 MB of this body, so it can't be compared.")
    );
}

#[gpui::test]
fn ignored_fields_follow_a_renamed_request(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let session = session(&w, cx);
    session.update(cx, |s, cx| {
        s.change_local(
            |local| local.ignore_difference(Path::new("health.butter"), Body, "at", true),
            cx,
        )
        .unwrap();
    });
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end f2");
    cx.simulate_input("Status");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(f.root.join("status.butter").is_file());
    let ignored = |path: &str, cx: &mut VisualTestContext| {
        session.read_with(cx, |s, _| {
            s.local()
                .ignored_differences(Path::new(path))
                .of(Body)
                .to_vec()
        })
    };
    assert_eq!(ignored("status.butter", cx), ["at"]);
    assert_eq!(ignored("health.butter", cx), Vec::<String>::new());
}

#[gpui::test]
fn secrets_stay_hidden_in_a_comparison(cx: &mut TestAppContext) {
    let server = serve(|head| {
        // Both echo the secret; one also changes something else.
        Some(json_reply(if head.starts_with("POST") {
            r#"{"key":"s3cret-token","n":1}"#
        } else {
            r#"{"key":"s3cret-token","n":2}"#
        }))
    });
    let f = fixture(cx);
    let file = f.root.join("environments/local.butter");
    let text = fs::read_to_string(&file).unwrap();
    let text = text.replace("  { name = \"password\", value = \"dev-pass\" },\n", "");
    fs::write(&file, text + "\nsecrets = [\"password\"]\n").unwrap();
    for file in ["health.butter", "orders/create-order.butter"] {
        let file = f.root.join(file);
        let text = fs::read_to_string(&file).unwrap();
        let line = text.lines().find(|l| l.starts_with("url = ")).unwrap();
        let secret = format!("{}?k={{{{password}}}}\"", line.trim_end_matches('"'));
        fs::write(&file, text.replace(line, &secret)).unwrap();
    }
    let (w, cx) = open_with_server(&f, server.port, cx);
    let store = butter_core::secrets::MemoryStore::new();
    butter_core::secrets::SecretStore::set(&store, "local", "password", "s3cret-token").unwrap();
    session(&w, cx).update(cx, |s, _| s.use_secret_store(Arc::new(store)));
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    let lines = view.read_with(cx, |v, _| v.lines());
    assert!(
        lines.contains(&"\"key\": \"••••••\",".to_owned()),
        "{lines:?}"
    );
    assert!(!a11y_tree(cx).to_string().contains("s3cret-token"));
    assert_eq!(view.read_with(cx, |v, _| v.counts().0), 1);
}

#[gpui::test]
fn one_without_a_response_leaves_nothing_to_compare(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let file = f.root.join("health.butter");
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("\n[body]\ntype = \"file\"\nfiles = [{ path = \"missing.bin\" }]\n");
    fs::write(&file, text).unwrap();
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    assert_eq!(
        view.read_with(cx, |v, _| v.told_text()).as_deref(),
        Some("“Health check” has no response to compare.")
    );
}

#[gpui::test]
fn a_narrow_window_uses_one_column(cx: &mut TestAppContext) {
    let server = counting();
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    finished(&w, cx);
    let view = comparison(&w, cx);
    let columns = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            cx.update(gpui::Window::simulate_next_frame);
        }
        cx.run_until_parked();
        view.read_with(cx, |v, _| v.has_two_columns())
    };
    assert!(columns(cx));
    cx.simulate_resize(size(px(800.), px(600.)));
    assert!(!columns(cx));
    cx.simulate_resize(size(px(1280.), px(820.)));
    assert!(columns(cx));
}
