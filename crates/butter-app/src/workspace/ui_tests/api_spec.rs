//! Responses compared with the API spec the requests come from.

use butter_core::specification;

use super::*;
use crate::settings_view::{self, SettingsView};

const SPEC: &str = r"openapi: 3.0.3
info: { title: Shop, version: '1' }
paths:
  /health:
    get:
      responses:
        '200':
          description: OK
          content:
            application/json:
              schema:
                type: object
                required: [status, since]
                properties:
                  status: { type: string }
                  since: { type: string }
";

/// A server whose `/health` says `status` is a number, and a collection
/// with a spec that says it is text.
fn differing<'a>(
    f: &Fixture,
    cx: &'a mut TestAppContext,
) -> (TestServer, Entity<Workspace>, &'a mut VisualTestContext) {
    fs::write(f.root.join("openapi.yaml"), SPEC).unwrap();
    let file = f.root.join("collection.butter");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("specification = \"openapi.yaml\"\n{text}")).unwrap();
    let server = serve(|_| Some(json_reply(r#"{"status":1}"#)));
    let (w, cx) = open_with_server(f, server.port, cx);
    (server, w, cx)
}

/// Sends the request that is open, and gives its Tests view as text.
fn send(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(view, cx);
    let panel = cx.read_entity(view, |v, _| v.response().clone());
    cx.read_entity(&panel, |p, cx| p.lines(View::Tests, cx))
}

fn open_health(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<RequestView> {
    focus_tree(w, cx);
    cx.simulate_keystrokes("end enter");
    cx.run_until_parked();
    shown(w, cx).expect("no request shown")
}

#[gpui::test]
fn a_response_that_differs_is_a_failed_test_and_marked(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_server, w, cx) = differing(&f, cx);
    let view = open_health(&w, cx);
    let rows = send(&view, cx);
    let differences = [
        "✗ API spec: res.body.since",
        "  is missing",
        "✗ API spec: res.body.status",
        "  expected text, got 1",
    ];
    let mut found = rows.clone();
    found.retain(|r| differences.contains(&r.as_str()));
    assert_eq!(found.len(), rows.len(), "{rows:?}");
    assert_eq!(rows.len(), differences.len(), "{rows:?}");

    let panel = cx.read_entity(&view, |v, _| v.response().clone());
    let text = cx.read_entity(&panel, |p, _| p.text_view().unwrap());
    let marked: Vec<(String, String)> = cx.read_entity(&text, |t, _| {
        t.marks()
            .iter()
            .map(|m| (t.doc().slice(m.range.clone()).to_owned(), m.text.clone()))
            .collect()
    });
    assert_eq!(
        marked,
        [
            ("{".to_owned(), "res.body.since is missing".to_owned()),
            ("1".to_owned(), "expected text, got 1".to_owned()),
        ]
    );
    assert_eq!(cx.read_entity(&panel, |p, _| p.warnings()), [""; 0]);

    // The spec is read again once it changes.
    let spec = SPEC
        .replace("[status, since]", "[status]")
        .replace("status: { type: string }", "status: { type: integer }");
    fs::write(f.root.join("openapi.yaml"), spec).unwrap();
    assert_eq!(send(&view, cx), ["✓ API spec: The response matches"]);

    // Without it, the request works as before.
    fs::remove_file(f.root.join("openapi.yaml")).unwrap();
    assert_eq!(send(&view, cx), [""; 0]);
    assert_eq!(cx.read_entity(&panel, |p, _| p.warnings()), [""; 0]);
}

/// The collection's settings, at their Tests section.
fn collection_tests(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    let editor = cx.read_entity(w, |w, _| match &w.screen {
        Screen::Collection(open) => open.editor.clone(),
        _ => panic!("no collection open"),
    });
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.open_settings(Path::new(""), window, cx));
    });
    cx.run_until_parked();
    let settings = cx.read_entity(&editor, |e, _| e.active_settings().cloned().unwrap());
    settings.update(cx, |s, cx| {
        s.show_section(settings_view::Section::Tests, cx);
    });
    cx.run_until_parked();
    settings
}

#[gpui::test]
fn the_check_is_switched_off_for_the_collection(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_server, w, cx) = differing(&f, cx);
    let settings = collection_tests(&w, cx);
    assert!(settings.read_with(cx, |s, _| s.has_spec()));
    click("check-responses", cx);
    assert!(!session(&w, cx).read_with(cx, |s, _| s.local().checks_responses()));
    let kept = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(kept.contains("\"skipResponseChecks\": true"), "{kept}");

    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx), [""; 0]);

    collection_tests(&w, cx);
    click("check-responses", cx);
    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx).len(), 4);
}

#[gpui::test]
fn a_collection_without_a_spec_has_no_switch(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let server = serve(|_| Some(json_reply("{}")));
    let (w, cx) = open_with_server(&f, server.port, cx);
    let settings = collection_tests(&w, cx);
    let collection = session(&w, cx).read_with(cx, |s, _| Arc::clone(s.collection()));
    assert_eq!(specification::files(&collection), []);
    assert!(!settings.read_with(cx, |s, _| s.has_spec()));
    assert!(cx.debug_bounds("check-responses").is_none());
}
