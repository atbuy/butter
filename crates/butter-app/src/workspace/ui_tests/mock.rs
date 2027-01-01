//! The collection's mock server: its row, its tab, and the requests it got.

use std::net::TcpListener;

use super::*;
use crate::actions::{CloseTab, ShowMockServer};
use crate::mock_server::{MockServer, Problem};
use crate::mock_view::MockView;

fn port() -> u16 {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    taken.local_addr().unwrap().port()
}

/// The workspace with the mock server's tab open, to use `port`.
fn mock<'a>(
    f: &Fixture,
    port: u16,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<MockView>,
    &'a mut VisualTestContext,
) {
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();
    session(&w, cx).update(cx, |s, cx| {
        let mut settings = s.local().mock_server().clone();
        settings.port = port;
        s.change_local(|local| local.set_mock_server(settings), cx)
            .unwrap();
    });
    cx.dispatch_action(ShowMockServer);
    cx.run_until_parked();
    let view = shown_mock(&w, cx).expect("the mock server isn't shown");
    wait_until(cx, |cx| !answers(&view, cx).is_empty());
    (w, view, cx)
}

fn shown_mock(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<MockView>> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_mock().cloned(),
        _ => None,
    })
}

fn answers(view: &Entity<MockView>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.read_entity(view, MockView::answer_lines)
}

fn got(view: &Entity<MockView>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.read_entity(view, MockView::received_lines)
}

fn runs(view: &Entity<MockView>, cx: &mut VisualTestContext) -> bool {
    cx.read_entity(view, |v, cx| v.server().read(cx).is_running())
}

fn start(view: &Entity<MockView>, cx: &mut VisualTestContext) {
    click("mock-toggle", cx);
    wait_until(cx, |cx| runs(view, cx));
}

/// Asks the server on `port` for `path`, and gives the whole answer.
fn ask(port: u16, path: &str) -> std::io::Result<String> {
    use std::io::{Read as _, Write as _};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

/// Gives the collection a spec with two answers of `/health`.
fn with_spec(f: &Fixture) {
    let spec = "openapi: 3.0.3
info: { title: Shop, version: '1' }
paths:
  /health:
    get:
      responses:
        '200':
          description: OK
          content:
            application/json:
              example: { status: fine }
        '503':
          description: Down
          content:
            application/json:
              example: { status: down }
";
    fs::write(f.root.join("openapi.yaml"), spec).unwrap();
    let file = f.root.join("collection.butter");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("specification = \"openapi.yaml\"\n{text}")).unwrap();
}

/// The place in the list of what answers `route`, such as `GET /health`.
fn answer_of(view: &Entity<MockView>, route: &str, cx: &mut VisualTestContext) -> usize {
    let lines = answers(view, cx);
    let start = format!("{route}:");
    lines.iter().position(|l| l.starts_with(&start)).unwrap()
}

/// Opens the menu of what answers `route`, and presses `keys` in it.
fn pick(view: &Entity<MockView>, route: &str, keys: &str, cx: &mut VisualTestContext) {
    let selector = format!("mock-answer-{}", answer_of(view, route, cx));
    click(selector.leak(), cx);
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn dialog_open(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(gpui_component::WindowExt::has_active_dialog)
}

#[gpui::test]
fn it_starts_answers_and_stops(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (_w, view, cx) = mock(&f, port, cx);
    assert!(!runs(&view, cx), "it is off until it is started");
    assert!(ask(port, "/health").is_err());
    assert!(cx.debug_bounds("mock-running").is_none());

    start(&view, cx);
    assert!(cx.debug_bounds("mock-running").is_some());
    assert!(ask(port, "/nowhere").unwrap().starts_with("HTTP/1.1 404"));
    wait_until(cx, |cx| got(&view, cx).len() == 1);
    assert_eq!(got(&view, cx), ["GET /nowhere 404 No match"]);

    click("mock-toggle", cx);
    assert!(!runs(&view, cx));
    assert!(cx.debug_bounds("mock-running").is_none());
    wait_until(cx, |_| ask(port, "/health").is_err());
    assert_eq!(got(&view, cx).len(), 1, "what it got stays");
}

#[gpui::test]
fn a_request_received_shows_what_was_sent_back(cx: &mut TestAppContext) {
    let f = fixture(cx);
    with_spec(&f);
    let port = port();
    let (w, view, cx) = mock(&f, port, cx);
    assert!(answers(&view, cx).contains(&"GET /health: API spec".to_owned()));
    start(&view, cx);
    assert!(ask(port, "/health").unwrap().contains("fine"));
    ask(port, "/helth?full=1").unwrap();
    wait_until(cx, |cx| got(&view, cx).len() == 2);
    assert_eq!(
        got(&view, cx),
        ["GET /helth?full=1 404 No match", "GET /health 200 API spec"],
        "the newest is first"
    );

    // Nothing was sent back for the first.
    click("mock-request-0", cx);
    assert!(cx.debug_bounds("mock-shown").is_some());
    assert!(cx.debug_bounds("mock-open-request").is_none());
    assert!(cx.read_entity(&view, |v, _| v.shown_body().is_none()));
    // The keys go through the list.
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert!(cx.read_entity(&view, |v, _| v.shown_body().is_some()));
    // One more on top doesn't change which is shown.
    ask(port, "/nowhere").unwrap();
    wait_until(cx, |cx| got(&view, cx).len() == 3);
    assert!(cx.read_entity(&view, |v, _| v.shown_body().is_some()));

    click("mock-open-request", cx);
    let request = shown(&w, cx).expect("the request isn't shown");
    let path = cx.read_entity(&request, |v, _| v.path().to_owned());
    assert_eq!(path, Path::new("health.butter"));

    cx.dispatch_action(ShowMockServer);
    cx.run_until_parked();
    click("mock-clear", cx);
    assert_eq!(got(&view, cx), [""; 0]);
    assert!(cx.debug_bounds("mock-shown").is_none());
}

#[gpui::test]
fn a_port_in_use_offers_the_next(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = other.local_addr().unwrap().port();
    let (w, view, cx) = mock(&f, port, cx);
    click("mock-toggle", cx);
    wait_until(cx, |cx| cx.debug_bounds("mock-next-port").is_some());
    assert!(!runs(&view, cx));
    let problem = cx.read_entity(&view, |v, cx| v.server().read(cx).problem().cloned());
    let Some(Problem::Busy {
        port: busy,
        next: Some(next),
    }) = problem
    else {
        panic!("{problem:?}");
    };
    assert_eq!(busy, port);

    click("mock-next-port", cx);
    wait_until(cx, |cx| runs(&view, cx));
    assert!(cx.debug_bounds("mock-problem").is_none());
    assert!(ask(next, "/nowhere").unwrap().starts_with("HTTP/1.1 404"));
    let kept = session(&w, cx).read_with(cx, |s, _| s.local().mock_server().port);
    assert_eq!(kept, next);
    drop(other);
}

#[gpui::test]
fn settings_are_kept_and_used_at_once(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (first, second) = (port(), port());
    let (w, view, cx) = mock(&f, first, cx);
    start(&view, cx);
    click("mock-settings", cx);
    let (port_field, delay_field) = cx.read_entity(&view, |v, _| {
        (v.port_field().clone(), v.delay_field().clone())
    });
    // What isn't a port is put back.
    for (typed, port) in [("0", first), ("", first), (&*second.to_string(), second)] {
        port_field.update_in(cx, |f, window, cx| {
            f.set_value(typed.to_owned(), window, cx);
            f.focus(window, cx);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let shown = cx.read_entity(&port_field, |f, _| f.value().to_string());
        assert_eq!(shown, port.to_string(), "typed {typed:?}");
    }
    wait_until(cx, |cx| runs(&view, cx) && ask(second, "/nowhere").is_ok());
    assert!(ask(first, "/nowhere").is_err(), "it left the first port");

    delay_field.update_in(cx, |f, window, cx| {
        f.set_value("300", window, cx);
        f.focus(window, cx);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(runs(&view, cx), "a delay needs no new start");
    let before = std::time::Instant::now();
    ask(second, "/nowhere").unwrap();
    assert!(before.elapsed() >= Duration::from_millis(300));

    let kept = session(&w, cx).read_with(cx, |s, _| s.local().mock_server().clone());
    assert_eq!((kept.port, kept.delay, kept.lan), (second, 300, false));
    let file = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(file.contains("mockServer"), "{file}");
}

#[gpui::test]
fn the_row_opens_it_and_edits_are_answered_at_once(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    assert!(ask(port, "/fresh").unwrap().starts_with("HTTP/1.1 404"));
    cx.dispatch_action(CloseTab);
    cx.run_until_parked();
    assert!(shown_mock(&w, cx).is_none());
    assert!(ask(port, "/nowhere").is_ok(), "it runs without its tab");

    focus_tree(&w, cx);
    // Below the collection's API spec.
    cx.simulate_keystrokes("home down enter");
    cx.run_until_parked();
    let view = shown_mock(&w, cx).expect("the row opens it");
    assert!(runs(&view, cx));

    let health = fs::read_to_string(f.root.join("health.butter")).unwrap();
    fs::write(
        f.root.join("fresh.butter"),
        health.replace("/health", "/fresh"),
    )
    .unwrap();
    w.update_in(cx, Workspace::reload);
    wait_until(cx, |cx| {
        let lines = answers(&view, cx);
        lines.iter().any(|line| line.starts_with("GET /fresh"))
    });
    // It is there, without an example.
    let answer = ask(port, "/fresh").unwrap();
    assert!(answer.contains("Health check has no example"), "{answer}");
}

#[gpui::test]
fn closing_the_collection_stops_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    drop(view);
    w.update_in(cx, |w, window, cx| {
        w.screen = Screen::Start;
        window.refresh();
        cx.notify();
    });
    cx.run_until_parked();
    wait_until(cx, |_| ask(port, "/health").is_err());
}

#[gpui::test]
fn everything_in_the_tab_has_a_name(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (_w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    ask(port, "/nowhere").unwrap();
    wait_until(cx, |cx| got(&view, cx).len() == 1);
    click("mock-request-0", cx);
    click("mock-settings", cx);
    let tree = a11y_tree(cx);
    let text = tree.to_string();
    for name in [
        "Stop",
        "Copy address",
        "Mock server settings",
        "Open to other devices",
        "Received",
        "GET /nowhere",
        "Close",
    ] {
        assert!(text.contains(name), "{name}");
    }
}

#[gpui::test]
fn a_chosen_answer_is_given_until_reset(cx: &mut TestAppContext) {
    let f = fixture(cx);
    with_spec(&f);
    let port = port();
    let (w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    assert!(cx.debug_bounds("mock-reset").is_none());

    // Best match, 200, 503.
    pick(&view, "GET /health", "down down down enter", cx);
    assert!(answers(&view, cx).contains(&"GET /health: API spec, 503".to_owned()));
    assert!(ask(port, "/health").unwrap().starts_with("HTTP/1.1 503"));
    let file = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(file.contains("health.butter"), "{file}");

    // It stays when the files are read again, and when the port changes.
    w.update_in(cx, Workspace::reload);
    let server = cx.read_entity(&view, |v, _| v.server().clone());
    let other = self::port();
    server
        .update(cx, |s, cx| s.configure(|to| to.port = other, cx))
        .unwrap();
    wait_until(cx, |cx| runs(&view, cx) && ask(other, "/health").is_ok());
    assert!(ask(other, "/health").unwrap().starts_with("HTTP/1.1 503"));

    // It follows its request.
    session(&w, cx).update(cx, |s, cx| {
        s.request_moved(Path::new("health.butter"), Some(Path::new("up.butter")), cx);
    });
    let kept = session(&w, cx).read_with(cx, |s, _| s.local().mock_server().answers.clone());
    assert_eq!(kept.keys().collect::<Vec<_>>(), ["up.butter"]);
    session(&w, cx).update(cx, |s, cx| {
        s.request_moved(Path::new("up.butter"), Some(Path::new("health.butter")), cx);
    });

    click("mock-reset", cx);
    assert!(answers(&view, cx).contains(&"GET /health: API spec".to_owned()));
    assert!(ask(other, "/health").unwrap().starts_with("HTTP/1.1 200"));
    assert!(cx.debug_bounds("mock-reset").is_none());

    pick(&view, "GET /health", "down down down enter", cx);
    pick(&view, "GET /health", "down enter", cx);
    assert!(answers(&view, cx).contains(&"GET /health: API spec".to_owned()));
}

#[gpui::test]
fn a_request_without_an_answer_gets_an_example(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (_w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    assert!(ask(port, "/health").unwrap().starts_with("HTTP/1.1 404"));
    wait_until(cx, |cx| got(&view, cx).len() == 1);
    click("mock-request-0", cx);
    click("mock-add", cx);
    assert!(dialog_open(cx));
    // Without a name nothing is added.
    click("dialog-ok", cx);
    assert!(dialog_open(cx));
    cx.simulate_input("Fine");
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    wait_until(cx, |cx| {
        answers(&view, cx).contains(&"GET /health: Fine".to_owned())
    });
    let answer = ask(port, "/health").unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains("application/json"), "{answer}");
    wait_until(cx, |cx| got(&view, cx).len() == 2);
    assert_eq!(got(&view, cx)[0], "GET /health 200 Example, Fine");

    // From the menu, another; its name can't be the same.
    pick(&view, "GET /health", "up enter", cx);
    assert!(dialog_open(cx));
    cx.simulate_input("fine");
    cx.simulate_keystrokes("enter");
    assert!(dialog_open(cx));
    cx.simulate_input(" too");
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    wait_until(cx, |cx| {
        answers(&view, cx).contains(&"GET /health: 2 examples".to_owned())
    });
    pick(&view, "GET /health", "down down down enter", cx);
    assert!(answers(&view, cx).contains(&"GET /health: fine too".to_owned()));
}

#[gpui::test]
fn a_missing_request_is_added_with_its_answer(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let port = port();
    let (w, view, cx) = mock(&f, port, cx);
    start(&view, cx);
    ask(port, "/orders/7/refunds?full=1").unwrap();
    ask(port, "/returns").unwrap();
    wait_until(cx, |cx| got(&view, cx).len() == 2);
    click("mock-request-0", cx);
    click("mock-add", cx);
    assert!(dialog_open(cx));
    cx.simulate_keystrokes("enter");
    assert!(!dialog_open(cx));
    wait_until(cx, |cx| {
        answers(&view, cx).contains(&"GET /returns: 200 OK".to_owned())
    });
    assert!(ask(port, "/returns").unwrap().starts_with("HTTP/1.1 200"));
    let text = fs::read_to_string(f.root.join("Returns.butter"))
        .or_else(|_| fs::read_to_string(f.root.join("returns.butter")))
        .unwrap();
    assert!(text.contains("{{baseUrl}}/returns"), "{text}");
    // The mock server stays shown.
    assert!(shown_mock(&w, cx).is_some());

    // Beside the other requests of the orders.
    wait_until(cx, |cx| got(&view, cx).len() == 3);
    click("mock-request-2", cx);
    click("mock-add", cx);
    cx.simulate_input("Refunds");
    cx.simulate_keystrokes("enter");
    wait_until(cx, |cx| {
        let lines = answers(&view, cx);
        lines.contains(&"GET /orders/7/refunds: 200 OK".to_owned())
    });
    assert!(f.root.join("orders").read_dir().unwrap().any(|file| {
        let name = file.unwrap().file_name();
        name.to_string_lossy().to_lowercase() == "refunds.butter"
    }));
}

/// The workspace with `health.butter` shown, its requests going to `real`,
/// and the mock server to use `port`.
fn with_real_server<'a>(
    f: &Fixture,
    real: u16,
    port: u16,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<RequestView>,
    &'a mut VisualTestContext,
) {
    with_spec(f);
    let (w, cx) = open_with_server(f, real, cx);
    cx.executor().allow_parking();
    session(&w, cx).update(cx, |s, cx| {
        let mut settings = s.local().mock_server().clone();
        settings.port = port;
        s.change_local(|local| local.set_mock_server(settings), cx)
            .unwrap();
    });
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("the request isn't shown");
    (w, view, cx)
}

fn server_of(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<MockServer> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).mock_server().clone(),
        _ => panic!("no collection open"),
    })
}

fn is_mocked(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    session(w, cx).read_with(cx, |s, _| s.is_mocked())
}

fn toasts(cx: &mut VisualTestContext) -> Vec<String> {
    cx.run_until_parked();
    cx.update(|_, cx| {
        let shown = crate::toast::shown(cx);
        shown.iter().map(|t| t.title().to_owned()).collect()
    })
}

/// Sends the request of `view`, and says how its response begins.
fn send(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> String {
    view.update(cx, RequestView::send);
    wait_for_response(view, cx);
    let response = cx.read_entity(view, |v, _| v.response().clone());
    cx.read_entity(&response, |r, _| r.summary())
}

#[gpui::test]
fn requests_go_to_it_when_asked_and_back_when_it_stops(cx: &mut TestAppContext) {
    let real = serve(|_| Some(json_reply(r#"{"real":true}"#)));
    let sent = |n: usize| assert_eq!(real.requests.lock().unwrap().len(), n);
    let f = fixture(cx);
    let (w, request, cx) = with_real_server(&f, real.port, port(), cx);
    let server = server_of(&w, cx);
    server.update(cx, MockServer::start);
    wait_until(cx, |cx| server.read_with(cx, |s, _| s.is_running()));
    send(&request, cx);
    sent(1);
    assert!(
        cx.debug_bounds("answered-by").is_none(),
        "starting it changes nothing for Butter"
    );

    // The notification offers it.
    assert_eq!(toasts(cx), ["Mock server started"]);
    click("toast-action", cx);
    assert!(is_mocked(&w, cx));
    assert!(cx.debug_bounds("environment-mock").is_some());
    send(&request, cx);
    sent(1);
    wait_until(cx, |cx| {
        server.read_with(cx, |s, _| s.received().len() == 1)
    });
    click("answered-by", cx);
    let view = shown_mock(&w, cx).expect("what answered leads to the mock server");
    assert_eq!(got(&view, cx), ["GET /health 200 API spec"]);

    // The same switch is beside the address.
    click("mock-send-here", cx);
    assert!(!is_mocked(&w, cx));
    assert!(cx.debug_bounds("environment-mock").is_none());
    send(&request, cx);
    sent(2);
    click("mock-send-here", cx);
    assert!(is_mocked(&w, cx));

    click("mock-toggle", cx);
    assert!(!is_mocked(&w, cx));
    assert_eq!(toasts(cx), ["Requests go to local again"]);
    send(&request, cx);
    sent(3);

    // The offer goes once it is taken another way, or the server stops.
    cx.update(|_, cx| crate::toast::clear(cx));
    start(&view, cx);
    assert_eq!(toasts(cx), ["Mock server started"]);
    click("mock-send-here", cx);
    assert_eq!(toasts(cx), [""; 0]);
    click("mock-send-here", cx);
    click("mock-toggle", cx);
    start(&view, cx);
    click("mock-toggle", cx);
    assert_eq!(toasts(cx), [""; 0]);
}

#[gpui::test]
fn the_environment_menu_starts_it(cx: &mut TestAppContext) {
    let real = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, request, cx) = with_real_server(&f, real.port, port(), cx);
    let server = server_of(&w, cx);
    // After "No environment", "local" and "Staging".
    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    cx.simulate_keystrokes("down down down down enter");
    wait_until(cx, |cx| server.read_with(cx, |s, _| s.is_running()));
    assert!(is_mocked(&w, cx));
    assert_eq!(toasts(cx), [""; 0], "nothing is left to offer");
    send(&request, cx);
    assert!(real.requests.lock().unwrap().is_empty());

    // Another port doesn't send anything to the real server.
    let other = port();
    server
        .update(cx, |s, cx| s.configure(|to| to.port = other, cx))
        .unwrap();
    assert!(is_mocked(&w, cx), "not while it starts again either");
    wait_until(cx, |cx| server.read_with(cx, |s, _| s.is_running()));
    send(&request, cx);
    assert!(cx.debug_bounds("answered-by").is_some());
    assert!(real.requests.lock().unwrap().is_empty());

    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    cx.simulate_keystrokes("down down down down enter");
    cx.run_until_parked();
    assert!(!is_mocked(&w, cx));
    assert!(server.read_with(cx, |s, _| s.is_running()), "it still runs");
}

#[gpui::test]
fn it_says_why_requests_cant_go_to_it(cx: &mut TestAppContext) {
    let real = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let (w, _request, cx) = with_real_server(&f, real.port, port, cx);
    let server = server_of(&w, cx);
    server.update(cx, |s, cx| s.send_here(true, cx));
    wait_until(cx, |cx| cx.debug_bounds("mock-next-port").is_some());
    assert!(!is_mocked(&w, cx));
    assert_eq!(toasts(cx), ["Requests go to local again"]);
    drop(taken);
}

#[gpui::test]
fn made_up_values_are_forgotten_with_it(cx: &mut TestAppContext) {
    use butter_core::mock::{Answered, Detour};
    use butter_core::sending::Report;

    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let session = session(&w, cx);
    let set = |value: &str, mocked: bool, cx: &mut VisualTestContext| {
        let report = Report {
            captured: vec![("token".to_owned(), value.to_owned())],
            mocked: mocked.then_some(Answered::Specification),
            ..Report::default()
        };
        session.update(cx, |s, cx| s.remember(&report, Some("local"), cx));
    };
    let token = |cx: &mut VisualTestContext| {
        session.read_with(cx, |s, _| s.captured().get("token").cloned())
    };
    set("real", false, cx);
    session.update(cx, |s, cx| {
        s.set_detour(Some(Detour::new(Arc::default(), 4010)), cx);
    });
    assert_eq!(token(cx).as_deref(), Some("real"));
    set("made up", true, cx);
    assert_eq!(token(cx).as_deref(), Some("made up"));
    session.update(cx, |s, cx| s.set_detour(None, cx));
    assert_eq!(token(cx).as_deref(), Some("real"));
    // It was still on its way.
    set("late", true, cx);
    assert_eq!(token(cx).as_deref(), Some("real"));
}
