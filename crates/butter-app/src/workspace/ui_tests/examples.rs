//! Saved examples: kept from a response, written by hand, changed in a tab
//! and opened as a request.

use butter_core::collection::RequestFile;
use gpui_component::WindowExt;

use super::*;
use crate::example_view::ExampleView;

const LOGIN: &str = "auth/login.butter";

fn names(f: &Fixture, request: &str) -> Vec<String> {
    let file = RequestFile::open(f.root.join(request)).unwrap();
    let all = file.examples().unwrap();
    all.into_iter().map(|e| e.name).collect()
}

fn example(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ExampleView> {
    cx.run_until_parked();
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_example().cloned(),
        _ => None,
    })
    .expect("no example shown")
}

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(WindowExt::has_active_dialog)
}

/// Opens "Log in" and sends it.
fn send_login(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<RequestView> {
    cx.simulate_keystrokes("home down down right enter");
    cx.run_until_parked();
    let view = shown(w, cx).expect("no request shown");
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    view
}

/// Writes an example of "Log in" by hand and opens it.
fn write_example(
    w: &Entity<Workspace>,
    name: &str,
    cx: &mut VisualTestContext,
) -> Entity<ExampleView> {
    cx.simulate_keystrokes("home down down right enter");
    cx.run_until_parked();
    cx.dispatch_action(crate::actions::NewExample);
    assert!(dialog_open(cx));
    cx.simulate_input(name);
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    example(w, cx)
}

#[gpui::test]
fn a_response_is_saved_as_an_example(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(r#"{"access_token":"abc123secret","ok":true}"#)));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    let view = send_login(&w, cx);

    click("save-as-example", cx);
    assert!(dialog_open(cx));
    assert_eq!(unnamed("save", &a11y_tree(cx)), Vec::<String>::new());
    assert_eq!(names(&f, LOGIN), Vec::<String>::new());
    cx.simulate_input("Logged in");
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    assert_eq!(names(&f, LOGIN), ["Logged in"]);
    let text = fs::read_to_string(f.root.join("auth/login.examples.toml")).unwrap();
    assert!(!text.contains("abc123secret"), "{text}");

    // The request stays shown, with its response.
    assert!(shown(&w, cx).is_some_and(|v| v == view));

    // The same name again replaces it.
    click("save-as-example", cx);
    cx.simulate_input("logged in");
    cx.run_until_parked();
    let tree = a11y_tree(cx);
    let buttons = labels(&tree, "Button");
    assert!(
        buttons.iter().any(|b| b == "Replace example"),
        "{buttons:?}"
    );
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    assert_eq!(names(&f, LOGIN), ["logged in"]);
}

#[gpui::test]
fn an_example_is_written_edited_and_saved(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    let view = write_example(&w, "Wrong password", cx);
    assert_eq!(names(&f, LOGIN), ["Wrong password"]);
    assert!(tab_names(&w, cx).contains(&format!("{LOGIN}/example:0")));
    assert_eq!(unnamed("example", &a11y_tree(cx)), Vec::<String>::new());

    let (body, name) = cx.read_entity(&view, |v, _| {
        (v.response_editor().clone(), v.name_input().clone())
    });
    body.update_in(cx, |b, window, cx| window.focus(&b.focus_handle(cx), cx));
    cx.simulate_input(r#"{"error":"no"}"#);
    name.update_in(cx, |n, window, cx| n.focus(window, cx));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Refused");
    cx.run_until_parked();
    assert!(cx.read_entity(&view, ExampleView::is_dirty));
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert!(!cx.read_entity(&view, ExampleView::is_dirty));
    assert_eq!(names(&f, LOGIN), ["Refused"]);
    let text = fs::read_to_string(f.root.join("auth/login.examples.toml")).unwrap();
    assert!(text.contains(r#"{"error":"no"}"#), "{text}");
}

#[gpui::test]
fn an_example_opens_as_a_request(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    write_example(&w, "Refused", cx);

    // Nothing to lose: it opens at once.
    cx.dispatch_action(crate::actions::OpenExampleAsRequest);
    assert!(!dialog_open(cx));
    let view = shown(&w, cx).expect("the request isn't shown");
    assert_eq!(
        cx.read_entity(&view, |v, _| v.path().to_owned()),
        Path::new(LOGIN)
    );

    // Edits are asked about, and cancelling keeps them.
    cx.simulate_keystrokes("ctrl-l end");
    cx.simulate_input("/edited");
    cx.run_until_parked();
    assert!(cx.read_entity(&view, |v, _| v.is_dirty()));
    w.update_in(cx, |w, window, cx| {
        let path = PathBuf::from(format!("{LOGIN}/example:0"));
        w.with_editor(cx, |editor, cx| {
            editor.open_example_as_request(&path, window, cx);
        });
    });
    assert!(dialog_open(cx));
    cx.simulate_keystrokes("escape");
    assert!(!dialog_open(cx));
    assert!(cx.read_entity(&view, |v, _| v.is_dirty()));
}

#[gpui::test]
fn open_examples_follow_the_list(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    write_example(&w, "First", cx);
    let sidebar = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.sidebar.clone(),
        _ => panic!("no collection open"),
    });
    let request = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => match open.collection.find(Path::new(LOGIN)) {
            Some(butter_core::collection::Node::Request(r)) => r.request.clone(),
            _ => panic!("no request"),
        },
        _ => panic!("no collection open"),
    });
    let json = butter_core::model::ContentKind::Json;
    let second = butter_core::example::by_hand(&request, "Second", (Some(401), ""), json);
    sidebar.update(cx, |s, cx| s.add_example(PathBuf::from(LOGIN), second, cx));
    let view = example(&w, cx);
    assert_eq!(cx.read_entity(&view, |v, _| v.name().to_owned()), "Second");

    // Without the first, the second is the first.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("up delete");
    assert!(dialog_open(cx));
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    assert_eq!(names(&f, LOGIN), ["Second"]);
    let shown: Vec<_> = tab_names(&w, cx)
        .into_iter()
        .filter(|p| p.contains("example:"))
        .collect();
    assert_eq!(shown, [format!("{LOGIN}/example:0")]);
    assert_eq!(
        cx.read_entity(&view, |v, _| v.path()),
        Path::new(LOGIN).join("example:0")
    );
    // The tab is still that example.
    cx.read_entity(&view, |v, _| assert_eq!(v.name(), "Second"));
}

#[gpui::test]
fn a_narrow_window_shows_one_side_at_a_time(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    let view = write_example(&w, "Refused", cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.), gpui::px(800.)));
    cx.run_until_parked();
    assert!(!cx.read_entity(&view, |v, _| v.is_narrow()));
    cx.simulate_resize(gpui::size(gpui::px(800.), gpui::px(600.)));
    cx.run_until_parked();
    assert!(cx.read_entity(&view, |v, _| v.is_narrow()));
    assert_eq!(unnamed("narrow", &a11y_tree(cx)), Vec::<String>::new());
}

/// Reads the collection again, as the watcher has it done.
fn reload(w: &Entity<Workspace>, cx: &mut VisualTestContext) {
    w.update_in(cx, Workspace::reload);
    cx.run_until_parked();
}

#[gpui::test]
fn a_change_on_disk_shows_unless_there_are_edits(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    let view = write_example(&w, "Refused", cx);
    let set_body = |body: &str| {
        crate::examples::edit(&f.root, Path::new(LOGIN), |file| {
            let mut example = file.examples()?.remove(0);
            example.response.body = body.to_owned();
            file.set_example(0, &example)
        })
        .unwrap();
    };
    set_body("{\"from\":\"disk\"}");
    reload(&w, cx);
    let body =
        |cx: &mut VisualTestContext| cx.read_entity(&view, |v, _| v.draft().response.body.clone());
    assert_eq!(body(cx), "{\"from\":\"disk\"}");
    assert!(!cx.read_entity(&view, ExampleView::is_dirty));

    // The status is typed; what isn't one can't be saved.
    let status = cx.read_entity(&view, |v, cx| v.status_field().read(cx).input());
    status.update_in(cx, |s, window, cx| s.focus(window, cx));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("404");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&view, |v, _| v.status()), Some(404));

    set_body("{\"again\":true}");
    reload(&w, cx);
    assert!(cx.read_entity(&view, |v, _| v.has_conflict()));
    assert_eq!(body(cx), "{\"from\":\"disk\"}");
}

#[gpui::test]
fn an_example_closes_with_its_request(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    write_example(&w, "Refused", cx);
    fs::remove_file(f.root.join(LOGIN)).unwrap();
    reload(&w, cx);
    assert_eq!(tab_names(&w, cx), Vec::<String>::new());
}
