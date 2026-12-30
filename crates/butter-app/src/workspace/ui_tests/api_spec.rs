//! Responses compared with the API spec the requests come from.

use super::*;
use crate::api_spec_view::ApiSpecView;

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

#[gpui::test]
fn the_check_is_switched_off_for_the_collection(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_server, w, cx) = differing(&f, cx);
    open_spec(&w, cx);
    click("check-responses", cx);
    assert!(!session(&w, cx).read_with(cx, |s, _| s.local().checks_responses()));
    let kept = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(kept.contains("\"skipResponseChecks\": true"), "{kept}");

    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx), [""; 0]);

    open_spec(&w, cx);
    click("check-responses", cx);
    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx).len(), 4);
}

// ----- The tab -----

const ORDERS: &str = r"openapi: 3.0.3
info: { title: Orders API, version: '2.4' }
paths:
  /orders:
    get:
      tags: [Orders]
      summary: List orders
      description: Newest first.
      parameters:
        - { name: status, in: query, schema: { type: string } }
      responses:
        '200':
          description: OK
          content:
            application/json:
              schema:
                type: array
                items:
                  type: object
                  properties:
                    customer:
                      type: object
                      properties: { name: { type: string } }
        '404': { description: No such customer }
    post:
      tags: [Orders]
      summary: Create order
      responses: { '201': { description: Created } }
  /orders/{id}:
    delete:
      tags: [Orders]
      summary: Cancel order
      parameters:
        - { name: id, in: path, required: true, schema: { type: string } }
      responses: { '204': { description: Cancelled } }
  /health:
    get:
      summary: Health
      responses: { '200': { description: OK } }
";

fn link(root: &Path, file: &str, to: &str) {
    let file = root.join(file);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("specification = \"{to}\"\n{text}")).unwrap();
}

/// A collection whose requests come from [`ORDERS`].
fn with_orders<'a>(
    f: &Fixture,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    fs::write(f.root.join("openapi.yaml"), ORDERS).unwrap();
    link(&f.root, "collection.butter", "openapi.yaml");
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();
    cx.run_until_parked();
    (w, cx)
}

fn active_spec(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<ApiSpecView>> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_spec().cloned(),
        _ => None,
    })
}

fn open_spec(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ApiSpecView> {
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowApiSpec), cx);
    });
    cx.run_until_parked();
    active_spec(w, cx).expect("no API spec shown")
}

fn name(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.shown_name().unwrap_or_default().to_owned())
}

fn lines(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.lines())
}

fn toasts(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        let shown = crate::toast::shown(cx);
        shown.iter().map(|t| t.title().to_owned()).collect()
    })
}

#[gpui::test]
fn the_spec_opens_from_its_row_above_the_requests(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    let view = active_spec(&w, cx).expect("no API spec shown");
    assert_eq!(
        view.read_with(cx, |v, _| v.title()).as_deref(),
        Some("Orders API 2.4")
    );
    let all = lines(&view, cx);
    assert_eq!(all[0], "# Orders", "{all:?}");
    assert!(
        all.contains(&"Cancel order: No request".to_owned()),
        "{all:?}"
    );
    assert!(all.contains(&"# Not in the spec".to_owned()), "{all:?}");
    let others = all.iter().position(|l| l == "# Not in the spec").unwrap();
    assert!(all[others..].contains(&"Log in".to_owned()), "{all:?}");
    assert_eq!(name(&view, cx), "GET /orders");
}

#[gpui::test]
fn the_operations_are_walked_and_opened_with_the_keys(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    cx.simulate_keystrokes("down");
    assert_eq!(name(&view, cx), "POST /orders");
    // Past the headings, and not onto requests the spec doesn't have.
    cx.simulate_keystrokes("end");
    assert_eq!(name(&view, cx), "GET /health");
    cx.simulate_keystrokes("down");
    assert_eq!(name(&view, cx), "GET /health");
    cx.simulate_keystrokes("up");
    assert_eq!(name(&view, cx), "DELETE /orders/{id}");
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    let request = shown(&w, cx).expect("no request shown");
    let path = request.read_with(cx, |v, _| v.path().to_owned());
    assert_eq!(path, Path::new("orders/list-orders.butter"));
}

#[gpui::test]
fn operations_are_filtered_and_searched(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    click("spec-filter-No request", cx);
    assert_eq!(lines(&view, cx), ["# Orders", "Cancel order: No request"]);
    assert_eq!(name(&view, cx), "DELETE /orders/{id}");

    click("spec-filter-All", cx);
    let field = view.read_with(cx, |v, _| v.search_field().clone());
    field.update_in(cx, |field, window, cx| field.focus(window, cx));
    cx.simulate_input("post orders");
    cx.run_until_parked();
    let found = lines(&view, cx);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[1].starts_with("Create order: "), "{found:?}");
    // What was found is what Enter opens.
    assert_eq!(name(&view, cx), "POST /orders");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let request = shown(&w, cx).expect("no request shown");
    let path = request.read_with(cx, |v, _| v.path().to_owned());
    assert_eq!(path, Path::new("orders/create-order.butter"));
}

#[gpui::test]
fn a_missing_request_is_added_as_the_spec_has_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    click("spec-filter-No request", cx);
    click("spec-filter-All", cx);
    assert_eq!(name(&view, cx), "DELETE /orders/{id}");
    click("add-request", cx);
    wait_until(cx, |cx| {
        lines(&view, cx).contains(&"Cancel order: No tests".to_owned())
    });
    assert!(lines(&view, cx).contains(&"Cancel order: No tests".to_owned()));
    assert_eq!(toasts(cx), ["Added “Cancel order”"]);
    // Still in the tab, at the same operation, which now opens it.
    assert_eq!(name(&view, cx), "DELETE /orders/{id}");
    assert!(cx.debug_bounds("add-request").is_none());
    click("open-request", cx);
    let request = shown(&w, cx).expect("no request shown");
    assert!(
        request.read_with(cx, |v, _| v.url().ends_with("/orders/{{id}}")
            || v.url().ends_with("/orders/:id"))
    );
}

#[gpui::test]
fn responses_and_nested_fields_are_shown(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    click("shut-answer0.customer", cx);
    click("spec-answer-Example", cx);
    assert!(cx.debug_bounds("spec-answer-example").is_some());
    click("spec-code-1", cx);
    let code = view.read_with(cx, |v, _| v.shown_code().map(str::to_owned));
    assert_eq!(code.as_deref(), Some("404"));
    assert!(cx.debug_bounds("spec-answer-example").is_none());
}

#[gpui::test]
fn a_missing_file_can_be_chosen_again_or_its_link_removed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    let moved = f.root.join("moved.yaml");
    fs::rename(f.root.join("openapi.yaml"), &moved).unwrap();
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    let missing = view.read_with(cx, |v, _| v.failure()).expect("still shown");
    assert!(missing.0, "{missing:?}");

    // One that isn't a spec changes nothing.
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    let other = f.root.join("README.txt");
    view.update(cx, |v, cx| v.use_file_for_test(other, cx));
    cx.run_until_parked();
    assert_eq!(
        fs::read_to_string(f.root.join("collection.butter")).unwrap(),
        settings
    );
    view.update(cx, |v, cx| v.use_file_for_test(moved, cx));
    wait_until(cx, |cx| view.read_with(cx, |v, _| v.title().is_some()));
    assert!(view.read_with(cx, |v, _| v.title().is_some()));
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    assert!(
        settings.contains("specification = \"moved.yaml\""),
        "{settings}"
    );

    fs::remove_file(f.root.join("moved.yaml")).unwrap();
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    click("remove-spec", cx);
    wait_until(cx, |cx| active_spec(&w, cx).is_none());
    assert!(active_spec(&w, cx).is_none(), "its tab is still open");
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    assert!(!settings.contains("specification"), "{settings}");
    // Nor is there a row for it.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    assert!(active_spec(&w, cx).is_none());
}

#[gpui::test]
fn the_spec_is_read_again_when_its_file_changed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    cx.simulate_keystrokes("down");
    let spec = ORDERS.replace("Orders API", "Newer API");
    fs::write(f.root.join("openapi.yaml"), spec).unwrap();
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, _| v.title()).as_deref(),
        Some("Newer API 2.4")
    );
    assert_eq!(name(&view, cx), "POST /orders");

    fs::write(f.root.join("openapi.yaml"), "openapi: 3.0.3\npaths: [").unwrap();
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    let failure = view.read_with(cx, |v, _| v.failure()).expect("still shown");
    assert!(!failure.0 && !failure.1.is_empty(), "{failure:?}");
}

#[gpui::test]
fn a_folder_with_its_own_spec_has_its_own_tab(cx: &mut TestAppContext) {
    let f = fixture(cx);
    fs::write(
        f.root.join("orders.yaml"),
        ORDERS.replace("Orders API", "Only orders"),
    )
    .unwrap();
    link(&f.root, "orders/folder.butter", "orders.yaml");
    let (w, cx) = with_orders(&f, cx);
    let whole = open_spec(&w, cx);
    // Its requests belong to the folder's.
    let all = lines(&whole, cx);
    assert!(
        all.contains(&"List orders: No request".to_owned()),
        "{all:?}"
    );

    let editor = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.editor.clone(),
        _ => panic!("no collection open"),
    });
    editor.update_in(cx, |e, window, cx| {
        e.open(Path::new("orders/list-orders.butter"), true, window, cx);
    });
    cx.run_until_parked();
    let own = open_spec(&w, cx);
    assert_eq!(
        own.read_with(cx, |v, _| v.title()).as_deref(),
        Some("Only orders 2.4")
    );
    assert_eq!(own.read_with(cx, |v, _| v.name()), "API spec · Orders");
    let names = tab_names(&w, cx);
    assert!(names.contains(&".butter/api-spec".to_owned()), "{names:?}");
    assert!(
        names.contains(&".butter/api-spec/orders".to_owned()),
        "{names:?}"
    );
    // The tab stays with its folder when that is renamed.
    fs::rename(f.root.join("orders"), f.root.join("sales")).unwrap();
    editor.update(cx, |e, cx| {
        e.moved(Path::new("orders"), Path::new("sales"), cx);
    });
    w.update_in(cx, Workspace::reload);
    cx.run_until_parked();
    assert_eq!(active_spec(&w, cx).as_ref(), Some(&own));
    assert_eq!(
        own.read_with(cx, |v, _| v.dir().to_owned()),
        Path::new("sales")
    );
    assert!(own.read_with(cx, |v, _| v.title()).is_some());

    focus_tree(&w, cx);
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    assert_eq!(active_spec(&w, cx), Some(whole));
}

#[gpui::test]
fn a_failed_check_leads_to_its_operation(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let spec = SPEC.replace(
        "paths:\n",
        "paths:\n  /a:\n    get: { responses: { '200': { description: OK } } }\n",
    );
    let (_server, w, cx) = differing(&f, cx);
    fs::write(f.root.join("openapi.yaml"), spec).unwrap();
    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx).len(), 4);
    // Even when the list was narrowed to others.
    let spec = open_spec(&w, cx);
    let field = spec.read_with(cx, |v, _| v.search_field().clone());
    field.update_in(cx, |field, window, cx| field.focus(window, cx));
    cx.simulate_input("/a");
    cx.run_until_parked();
    assert_eq!(name(&spec, cx), "GET /a");
    open_health(&w, cx);
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowTestResults), cx);
    });
    cx.run_until_parked();
    click("show-operation", cx);
    assert_eq!(active_spec(&w, cx).as_ref(), Some(&spec));
    assert_eq!(name(&spec, cx), "GET /health");
    assert_eq!(lines(&spec, cx).len(), 9);
    assert_eq!(field.read_with(cx, |f, _| f.value().to_string()), "");
}

#[gpui::test]
fn the_tab_has_names_for_screen_readers(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    let view = open_spec(&w, cx);
    let tree = a11y_tree(cx);
    let mut missing = unnamed("API spec", &tree);
    assert!(labels(&tree, "Heading").contains(&"List orders".to_owned()));
    fs::remove_file(f.root.join("openapi.yaml")).unwrap();
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    missing.extend(unnamed("missing API spec", &a11y_tree(cx)));
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[gpui::test]
fn without_a_spec_there_is_no_row_and_the_command_says_so(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.run_until_parked();
    let session = session(&w, cx);
    assert!(session.read_with(cx, |s, _| s.specs().is_some_and(<[_]>::is_empty)));
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowApiSpec), cx);
    });
    cx.run_until_parked();
    assert!(active_spec(&w, cx).is_none());
    assert_eq!(toasts(cx), ["This collection has no API spec"]);
}
