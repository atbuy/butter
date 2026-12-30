//! Responses compared with the API spec the requests come from.

use super::split::{is_stacked, resized};
use super::*;
use crate::api_spec_view::ApiSpecView;
use crate::runner_view::RunnerView;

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
    // Its tab stays, to add another.
    wait_until(cx, |cx| view.read_with(cx, |v, _| v.is_unlinked()));
    assert!(view.read_with(cx, |v, _| v.is_unlinked()));
    assert_eq!(active_spec(&w, cx).as_ref(), Some(&view));
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    assert!(!settings.contains("specification"), "{settings}");
    // So does its row.
    open_health(&w, cx);
    assert!(active_spec(&w, cx).is_none());
    focus_tree(&w, cx);
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    assert_eq!(active_spec(&w, cx), Some(view));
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

/// Opens the row at the top of the tree, of a collection without a spec.
fn open_to_add(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ApiSpecView> {
    cx.run_until_parked();
    focus_tree(w, cx);
    cx.simulate_keystrokes("home enter");
    cx.run_until_parked();
    let view = active_spec(w, cx).expect("a row to add a spec from");
    assert!(view.read_with(cx, |v, _| v.is_unlinked()));
    view
}

#[gpui::test]
fn without_a_spec_the_row_and_the_command_lead_to_adding_one(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let view = open_to_add(&w, cx);
    let missing = unnamed("no API spec", &a11y_tree(cx));
    assert!(missing.is_empty(), "{}", missing.join("\n"));
    open_health(&w, cx);
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::ShowApiSpec), cx);
    });
    cx.run_until_parked();
    assert_eq!(active_spec(&w, cx).as_ref(), Some(&view));

    // Not from a file that isn't one.
    let other = f.root.join("README.txt");
    view.update(cx, |v, cx| v.use_file_for_test(other, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.is_unlinked()));

    let file = f.root.join("openapi.yaml");
    fs::write(&file, SPEC).unwrap();
    let before = fs::read(f.root.join("health.butter")).ok();
    view.update(cx, |v, cx| v.use_file_for_test(file, cx));
    wait_until(cx, |cx| spec_title(&view, cx).is_some());
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 1"));
    // The requests stay as they are.
    assert_eq!(fs::read(f.root.join("health.butter")).ok(), before);
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    assert!(
        settings.contains("specification = \"openapi.yaml\""),
        "{settings}"
    );
}

#[gpui::test]
fn an_opencollection_gets_a_spec_from_an_address(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let root = f.root.with_file_name("open");
    fs::create_dir(&root).unwrap();
    let text = "opencollection: 1.0.0\n\ninfo:\n  name: test\n";
    fs::write(root.join("opencollection.yml"), text).unwrap();
    let server = described_by(Some(served("2", "integer")));
    let (w, cx) = window(Some(root.clone()), cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    let view = open_to_add(&w, cx);
    let url = format!("http://127.0.0.1:{}/openapi.json", server.port);
    view.update_in(cx, |v, window, cx| v.type_address(&url, window, cx));
    click("use-address", cx);
    wait_until(cx, |cx| !view.read_with(cx, |v, _| v.is_unlinked()));
    // Nothing is fetched before it is asked for.
    assert!(server.requests.lock().unwrap().is_empty());
    sync(&view, cx);
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 2"));
    let link = fs::read_to_string(root.join("spec-sync.json")).unwrap();
    assert!(link.contains("/openapi.json"), "{link}");
    let kept = fs::read_to_string(root.join("opencollection.yml")).unwrap();
    assert_eq!(kept, text);
}

// ----- From an address -----

/// The spec at an address, where `/health` answers with `status` as `kind`.
fn served(version: &str, kind: &str) -> String {
    serde_json::json!({
        "openapi": "3.1.0",
        "info": {"title": "Shop", "version": version},
        "paths": {"/health": {"get": {
            "summary": "Health",
            "responses": {"200": {"description": "OK", "content": {"application/json": {
                "schema": {"type": "object", "properties": {"status": {"type": kind}}},
            }}}},
        }}},
    })
    .to_string()
}

/// A server that has `spec` at `/openapi.json`, when it has one, and whose
/// `/health` says `status` is 1.
fn described_by(spec: Option<String>) -> TestServer {
    serve(move |head| {
        if !head.starts_with("GET /openapi.json ") {
            return Some(json_reply(r#"{"status":1}"#));
        }
        Some(spec.as_ref().map_or_else(
            || b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            |spec| json_reply(spec),
        ))
    })
}

/// The collection with a spec at `{{baseUrl}}/openapi.json`, and an
/// environment for each server: `local` and `Staging`.
fn addressed<'a>(
    f: &Fixture,
    local: &TestServer,
    staging: &TestServer,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let file = f.root.join("collection.butter");
    let text = fs::read_to_string(&file).unwrap();
    let link = "specification = \"{{baseUrl}}/openapi.json\"";
    fs::write(&file, format!("{link}\n{text}")).unwrap();
    let file = f.root.join("environments/Staging.butter");
    let text = fs::read_to_string(&file).unwrap();
    let url = format!("http://127.0.0.1:{}", staging.port);
    fs::write(
        file,
        text.replace("https://api.staging.example.com", &url)
            .replace("secrets = [\"password\"]", ""),
    )
    .unwrap();
    open_with_server(f, local.port, cx)
}

fn sync(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) {
    click("sync-spec", cx);
    wait_until(cx, |cx| !view.read_with(cx, |v, _| v.is_syncing()));
    cx.run_until_parked();
}

fn choose(environment: &str, w: &Entity<Workspace>, cx: &mut VisualTestContext) {
    session(w, cx).update(cx, |s, cx| s.set_environment(Some(environment), cx));
    cx.run_until_parked();
}

fn spec_title(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.title().map(|t| t.to_string()))
}

#[gpui::test]
fn each_environment_has_the_spec_synced_from_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let local = described_by(Some(served("2", "integer")));
    let staging = described_by(Some(served("1", "string")));
    let (w, cx) = addressed(&f, &local, &staging, cx);
    let view = open_spec(&w, cx);
    // Nothing is fetched before it is asked for.
    assert_eq!(spec_title(&view, cx), None);
    assert!(local.requests.lock().unwrap().is_empty());

    sync(&view, cx);
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 2"));
    assert!(f.root.join("spec-copy.local.json").is_file());
    let sent = local.requests.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(
        !sent[0].to_lowercase().contains("authorization"),
        "{sent:?}"
    );

    // Until it has its own, an environment uses the one that is there.
    choose("Staging", &w, cx);
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 2"));
    sync(&view, cx);
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 1"));
    let said = toasts(cx);
    assert!(said.contains(&"Synced Staging".to_owned()), "{said:?}");
    let at = |server: &TestServer| format!("http://127.0.0.1:{}/openapi.json", server.port);
    assert_eq!(
        view.read_with(cx, |v, _| v.places()),
        [
            format!("local {} 2 followed", at(&local)),
            format!("Staging {} 1", at(&staging)),
        ]
    );

    // The same answer fits one and not the other.
    let request = open_health(&w, cx);
    assert_eq!(
        send(&request, cx),
        ["✗ API spec: res.body.status", "  expected text, got 1"]
    );
    choose("local", &w, cx);
    assert_eq!(send(&request, cx), ["✓ API spec: The response matches"]);

    // The requests can follow the other one.
    let view = open_spec(&w, cx);
    view.update_in(cx, ApiSpecView::show_source);
    cx.run_until_parked();
    click("follow-1", cx);
    wait_until(cx, |cx| {
        view.read_with(cx, |v, _| v.places()[1].ends_with("followed"))
    });
    let settings = fs::read_to_string(f.root.join("collection.butter")).unwrap();
    assert!(
        settings.contains("specification_environment = \"Staging\""),
        "{settings}"
    );
}

#[gpui::test]
fn a_sync_that_gets_nothing_says_what_is_used(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let local = described_by(Some(served("2", "integer")));
    let staging = described_by(None);
    let (w, cx) = addressed(&f, &local, &staging, cx);
    let view = open_spec(&w, cx);
    sync(&view, cx);
    choose("Staging", &w, cx);
    sync(&view, cx);
    let problem = view.read_with(cx, |v, _| v.problem_shown()).unwrap();
    assert_eq!(
        problem,
        format!(
            "http://127.0.0.1:{}/openapi.json answered 404 Not Found. The spec of local is used.",
            staging.port
        )
    );
    assert!(cx.debug_bounds("sync-problem").is_some());
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 2"));
    // It is about that environment.
    choose("local", &w, cx);
    assert_eq!(view.read_with(cx, |v, _| v.problem_shown()), None);
}

#[gpui::test]
fn an_environment_that_asks_before_sending_asks_before_syncing(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let local = described_by(Some(served("2", "integer")));
    let staging = described_by(None);
    let (w, cx) = addressed(&f, &local, &staging, cx);
    session(&w, cx).update(cx, |s, cx| s.set_confirms("local", true, cx).unwrap());
    let view = open_spec(&w, cx);
    click("sync-spec", cx);
    assert!(local.requests.lock().unwrap().is_empty());
    cx.simulate_keystrokes("enter");
    wait_until(cx, |cx| spec_title(&view, cx).is_some());
    assert_eq!(spec_title(&view, cx).as_deref(), Some("Shop 2"));
}

#[gpui::test]
fn a_file_is_exchanged_for_an_address(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (server, w, cx) = differing(&f, cx);
    let view = open_spec(&w, cx);
    view.update_in(cx, ApiSpecView::show_source);
    let url = format!("http://127.0.0.1:{}/openapi.json", server.port);
    view.update_in(cx, |v, window, cx| v.type_address(&url, window, cx));
    click("use-address", cx);
    let settings = || fs::read_to_string(f.root.join("collection.butter")).unwrap();
    wait_until(cx, |_| settings().contains("{{baseUrl}}"));
    // Written with the variable, so that every environment has its own.
    assert!(
        settings().contains("specification = \"{{baseUrl}}/openapi.json\""),
        "{}",
        settings()
    );
    wait_until(cx, |cx| view.read_with(cx, |v, _| v.places().len() == 2));
    assert_eq!(view.read_with(cx, |v, _| v.places().len()), 2);
    // The field has it as it is written, so there is nothing left to use.
    cx.run_until_parked();
    assert!(cx.debug_bounds("use-address").is_none());

    click("remove-spec", cx);
    wait_until(cx, |_| !settings().contains("specification"));
    assert!(!settings().contains("specification"), "{}", settings());
}

#[gpui::test]
fn requests_are_imported_from_an_address(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let server = described_by(Some(served("2", "integer")));
    let (w, cx) = open_with_server(&f, server.port, cx);
    let form = w.update_in(cx, Workspace::ask_what_to_import);
    let address = format!("127.0.0.1:{}/gone.json", server.port);
    form.update_in(cx, |form, window, cx| {
        form.type_address(&address, window, cx);
        form.fetch_now(cx);
    });
    let error =
        |cx: &mut VisualTestContext| form.read_with(cx, |form, _| form.error().map(str::to_owned));
    wait_until(cx, |cx| error(cx).is_some());
    let why = error(cx).unwrap();
    assert!(why.contains("isn't an API description"), "{why}");

    form.update_in(cx, |form, window, cx| {
        form.type_address(&address.replace("gone", "openapi"), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(error(cx), None);
    click("import-next", cx);
    wait_until(cx, |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("import").is_some()
    });
    assert_eq!(error(cx), None);
    click("import", cx);
    // In the folder the import made, or for all of the collection.
    let remembered = || {
        let made = fs::read_dir(&f.root).unwrap().flatten();
        let mut files = made.map(|entry| entry.path().join("folder.butter"));
        let is_there = |file: PathBuf| {
            fs::read_to_string(file).is_ok_and(|t| t.contains("{{baseUrl}}/openapi.json"))
        };
        is_there(f.root.join("collection.butter")) || files.any(is_there)
    };
    wait_until(cx, |_| remembered());
    assert!(remembered());
}

// ----- What changed -----

const BEFORE: &str = r"openapi: 3.0.3
info: { title: Parcels, version: '1' }
servers: [{ url: 'https://parcels.test' }]
paths:
  /parcels:
    get:
      tags: [Parcels]
      summary: List parcels
      parameters:
        - { name: limit, in: query, required: true, schema: { type: integer, default: 20 } }
        - { name: sort, in: query, required: true, schema: { type: string, default: newest } }
      responses: { '200': { description: OK } }
  /parcels/{id}/label:
    put:
      tags: [Parcels]
      summary: Print label
      parameters:
        - { name: id, in: path, required: true, schema: { type: string } }
      responses: { '200': { description: OK } }
";

const AFTER: &str = r"openapi: 3.0.3
info: { title: Parcels, version: '2' }
servers: [{ url: 'https://parcels.test' }]
paths:
  /parcels:
    get:
      tags: [Parcels]
      summary: List parcels
      parameters:
        - { name: limit, in: query, required: true, schema: { type: integer, default: 50 } }
        - { name: sort, in: query, required: true, schema: { type: string, default: oldest } }
      responses: { '200': { description: OK } }
    post:
      tags: [Parcels]
      summary: Send parcel
      responses: { '201': { description: Sent } }
";

/// A folder with the requests of [`BEFORE`], in which the user edited
/// `limit`, and a spec that says [`AFTER`] since.
fn outdated<'a>(
    f: &Fixture,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    use butter_core::collection::{Collection, ImportSettings};
    use butter_core::import::{Options, read};

    let dir = f.root.join("parcels");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("folder.butter"), "name = \"Parcels\"\n").unwrap();
    let spec = f.root.join("parcels.yaml");
    fs::write(&spec, BEFORE).unwrap();
    let import = read(BEFORE, &Options::default()).unwrap();
    let store = butter_core::secrets::MemoryStore::default();
    Collection::open(&f.root)
        .unwrap()
        .add_import(
            Path::new("parcels"),
            &import,
            ImportSettings::Collection,
            &store,
        )
        .unwrap();
    let collection = Collection::open(&f.root).unwrap();
    butter_core::specification::remember(&collection, Path::new("parcels"), &spec).unwrap();
    let list = parcel(&f.root, "List parcels");
    let text = fs::read_to_string(&list).unwrap();
    assert!(text.contains("20"), "{text}");
    fs::write(&list, text.replace("20", "3")).unwrap();
    fs::write(&spec, AFTER).unwrap();

    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();
    cx.run_until_parked();
    (w, cx)
}

/// The file of a request in the `parcels` folder.
fn parcel(root: &Path, name: &str) -> PathBuf {
    let collection = butter_core::collection::Collection::open(root).unwrap();
    let requests = collection.requests();
    let found = requests.iter().find(|(_, e)| e.request.name == name);
    root.join(&found.unwrap_or_else(|| panic!("no {name}")).1.path)
}

fn changes(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.changes_shown())
}

fn button(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.changes_button())
}

fn open_changes(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ApiSpecView> {
    let view = open_spec(w, cx);
    view.update_in(cx, ApiSpecView::show_changes);
    cx.run_until_parked();
    view
}

#[gpui::test]
fn a_changed_spec_is_reviewed_then_updates_the_requests(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = outdated(&f, cx);
    let counted = session(&w, cx).read_with(cx, |s, _| s.specs().unwrap()[0].changes);
    assert_eq!(counted, 3);
    let view = open_changes(&w, cx);
    // An edit stays, and nothing is deleted, unless it is asked for.
    assert_eq!(
        changes(&view, cx),
        [
            "# New",
            "+ POST /parcels",
            "# Changed",
            "+ GET /parcels limit=yours sort=spec",
            "# Removed",
            "- PUT /parcels/{id}/label",
        ]
    );
    assert_eq!(
        button(&view, cx).as_deref(),
        Some("Add 1, update 1, keep 1")
    );

    let list = parcel(&f.root, "List parcels");
    let label = parcel(&f.root, "Print label");
    let before = fs::read_to_string(&list).unwrap();
    click("apply-changes", cx);
    wait_until(cx, |cx| {
        view.read_with(cx, |v, _| v.changes_shown().is_empty())
    });
    assert!(toasts(cx).contains(&"Added 1, updated 1, kept 1".to_owned()));
    let after = fs::read_to_string(&list).unwrap();
    assert!(after.contains("oldest") && !after.contains("50"), "{after}");
    assert!(label.is_file());
    let added = parcel(&f.root, "Send parcel");
    assert_eq!(
        session(&w, cx).read_with(cx, |s, _| s.specs().unwrap()[0].changes),
        0
    );

    // Undo works without the tab too.
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(active_spec(&w, cx).is_none());
    click("toast-action", cx);
    wait_until(cx, |cx| toasts(cx).contains(&"Update undone".to_owned()));
    assert_eq!(fs::read_to_string(&list).unwrap(), before);
    assert!(!added.exists());
    let view = open_changes(&w, cx);
    assert_eq!(changes(&view, cx).len(), 6);
}

#[gpui::test]
fn what_is_picked_is_what_is_done(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = outdated(&f, cx);
    let view = open_changes(&w, cx);
    let label = parcel(&f.root, "Print label");
    let list = parcel(&f.root, "List parcels");

    // With the keyboard: leave the new one, take the spec's limit, delete
    // the one that is gone.
    let focus = view.read_with(cx, |v, _| v.change_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("space down");
    assert_eq!(
        view.read_with(cx, |v, _| v.shown_change_name()).as_deref(),
        Some("GET /parcels")
    );
    cx.run_until_parked();
    click("side-0-1", cx);
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("end space");
    cx.run_until_parked();
    assert_eq!(button(&view, cx).as_deref(), Some("Update 1, delete 1"));
    // What was picked stays when the files are read again.
    view.update(cx, ApiSpecView::refresh);
    cx.run_until_parked();
    assert_eq!(button(&view, cx).as_deref(), Some("Update 1, delete 1"));

    click("apply-changes", cx);
    wait_until(cx, |cx| changes(&view, cx).len() == 2);
    assert!(!label.exists());
    assert!(fs::read_to_string(&list).unwrap().contains("50"));
    // What wasn't ticked is asked about again.
    assert_eq!(changes(&view, cx), ["# New", "- POST /parcels"]);
    assert_eq!(button(&view, cx), None);
}

#[gpui::test]
fn nothing_is_written_when_it_isnt_what_was_reviewed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = outdated(&f, cx);
    let view = open_changes(&w, cx);
    let list = parcel(&f.root, "List parcels");
    let text = fs::read_to_string(&list).unwrap().replace("newest", "mine");
    fs::write(&list, &text).unwrap();
    click("apply-changes", cx);
    wait_until(cx, |cx| !toasts(cx).is_empty());
    assert_eq!(fs::read_to_string(&list).unwrap(), text);
    let said = toasts(cx);
    assert!(!said.iter().any(|t| t.starts_with("Added")), "{said:?}");
    // Once its file is read again the edit is seen, and stays by default.
    w.update_in(cx, Workspace::reload);
    wait_until(cx, |cx| {
        changes(&view, cx).contains(&"+ GET /parcels limit=yours sort=yours".to_owned())
    });
}

#[gpui::test]
fn a_sync_with_changes_shows_them(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let local = described_by(Some(served("2", "integer")));
    let staging = described_by(Some(served("1", "string")));
    let (w, cx) = addressed(&f, &local, &staging, cx);
    let view = open_spec(&w, cx);
    sync(&view, cx);
    let any = !changes(&view, cx).is_empty();
    assert_eq!(view.read_with(cx, |v, _| v.is_showing_changes()), any);
    // Another environment's spec changes nothing for the requests.
    view.update_in(cx, ApiSpecView::show_source);
    choose("Staging", &w, cx);
    sync(&view, cx);
    assert!(!view.read_with(cx, |v, _| v.is_showing_changes()));
}

// ----- Comparing two environments -----

/// A spec with `/health`, which answers with `status` as `kind`, and `more`,
/// each a path that is there only in this one.
fn with_paths(version: &str, kind: &str, more: &[&str]) -> String {
    let mut spec: serde_json::Value = serde_json::from_str(&served(version, kind)).unwrap();
    for path in more {
        spec["paths"][path] = serde_json::json!({"get": {
            "summary": format!("Get {path}"),
            "responses": {"200": {"description": "OK"}},
        }});
    }
    spec.to_string()
}

/// The collection with a copy of the spec for `local` and, when there is
/// one, for `Staging`, at the section that compares them.
fn comparing<'a>(
    f: &Fixture,
    local: &str,
    staging: Option<&str>,
    servers: [&TestServer; 2],
    cx: &'a mut TestAppContext,
) -> (
    Entity<ApiSpecView>,
    Entity<Workspace>,
    &'a mut VisualTestContext,
) {
    fs::write(f.root.join("spec-copy.local.json"), local).unwrap();
    if let Some(staging) = staging {
        fs::write(f.root.join("spec-copy.Staging.json"), staging).unwrap();
    }
    let (w, cx) = addressed(f, servers[0], servers[1], cx);
    let view = open_spec(&w, cx);
    view.update_in(cx, ApiSpecView::show_compare);
    cx.run_until_parked();
    (view, w, cx)
}

fn compared(view: &Entity<ApiSpecView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.compared())
}

#[gpui::test]
fn the_specs_of_two_environments_are_compared(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let local = with_paths("2", "integer", &["/new"]);
    let staging = with_paths("1", "string", &["/old"]);
    let (view, _w, cx) = comparing(&f, &local, Some(&staging), [&one, &two], cx);
    // From the other one to the one the requests follow.
    assert_eq!(
        compared(&view, cx),
        [
            "Staging 1 > local 2",
            "# Different",
            "* Health: breaks",
            "# Only in Staging",
            "Get /old: breaks",
            "# Only in local",
            "Get /new",
            "200 status: string > integer, breaks",
        ]
    );
    click("compare-filter-Breaks callers", cx);
    let shown = compared(&view, cx);
    assert!(!shown.iter().any(|l| l == "Get /new"), "{shown:?}");
    assert!(shown.contains(&"Get /old: breaks".to_owned()), "{shown:?}");

    click("compare-filter-All", cx);
    click("swap-compared", cx);
    let shown = compared(&view, cx);
    assert_eq!(shown[0], "local 2 > Staging 1");
    assert!(shown.contains(&"Get /new: breaks".to_owned()), "{shown:?}");
    assert!(shown.contains(&"Get /old".to_owned()), "{shown:?}");
    // Nothing was fetched for it.
    assert!(one.requests.lock().unwrap().is_empty());
    assert!(two.requests.lock().unwrap().is_empty());
}

#[gpui::test]
fn the_comparison_is_walked_with_the_keys(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let local = with_paths("2", "integer", &["/new"]);
    let staging = with_paths("1", "string", &["/old"]);
    let (view, _w, cx) = comparing(&f, &local, Some(&staging), [&one, &two], cx);
    let focus = view.read_with(cx, |v, _| v.compare_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    let marked = |cx: &mut VisualTestContext| {
        let shown = compared(&view, cx);
        shown.into_iter().find(|l| l.starts_with("* ")).unwrap()
    };
    cx.simulate_keystrokes("down");
    assert_eq!(marked(cx), "* Get /old: breaks");
    cx.simulate_keystrokes("end");
    assert_eq!(marked(cx), "* Get /new");
    cx.simulate_keystrokes("home");
    assert_eq!(marked(cx), "* Health: breaks");
}

#[gpui::test]
fn choosing_the_other_one_swaps_them(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let local = served("2", "integer");
    let staging = served("1", "string");
    let (view, _w, cx) = comparing(&f, &local, Some(&staging), [&one, &two], cx);
    view.update(cx, |v, cx| v.choose_compared(0, "local", cx));
    cx.run_until_parked();
    assert_eq!(compared(&view, cx)[0], "local 2 > Staging 1");
}

#[gpui::test]
fn specs_that_say_the_same_have_nothing_to_list(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let text = served("2", "integer");
    let (view, _w, cx) = comparing(&f, &text, Some(&text), [&one, &two], cx);
    assert_eq!(compared(&view, cx), ["Staging 2 > local 2", "the same"]);
}

#[gpui::test]
fn an_environment_without_a_spec_is_synced_from_the_comparison(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let local = described_by(None);
    let staging = described_by(Some(served("1", "string")));
    let (view, _w, cx) = comparing(&f, &served("2", "integer"), None, [&local, &staging], cx);
    // The one the requests follow isn't used in its place.
    assert_eq!(
        compared(&view, cx),
        ["Staging > local 2", "Staging isn't synced"]
    );
    assert!(staging.requests.lock().unwrap().is_empty());
    click("sync-compared", cx);
    wait_until(cx, |cx| compared(&view, cx).len() > 2);
    let shown = compared(&view, cx);
    assert_eq!(shown[0], "Staging 1 > local 2");
    assert!(shown.contains(&"* Health: breaks".to_owned()), "{shown:?}");
    assert!(local.requests.lock().unwrap().is_empty());
}

#[gpui::test]
fn a_file_has_nothing_to_compare(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_server, w, cx) = differing(&f, cx);
    let view = open_spec(&w, cx);
    assert!(!view.read_with(cx, |v, _| v.can_compare()));

    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let text = served("2", "integer");
    let (view, w, cx) = comparing(&f, &text, Some(&text), [&one, &two], cx);
    assert!(view.read_with(cx, |v, _| v.can_compare()));
    // Once it is a file, the tab goes back to its operations.
    fs::write(f.root.join("openapi.yaml"), SPEC).unwrap();
    view.update(cx, |v, cx| {
        v.use_file_for_test(f.root.join("openapi.yaml"), cx);
    });
    wait_until(cx, |cx| !view.read_with(cx, |v, _| v.can_compare()));
    assert_eq!(compared(&view, cx), [""; 0]);
    drop(w);
}

// ----- Other environments -----

/// The Tests view as text, once what is compared was.
fn tests_view(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> Vec<String> {
    let panel = cx.read_entity(view, |v, _| v.response().clone());
    cx.read_entity(&panel, |p, cx| p.lines(View::Tests, cx))
}

/// Waits for a line of the Tests view.
#[track_caller]
fn wait_for_line(line: &str, view: &Entity<RequestView>, cx: &mut VisualTestContext) {
    wait_until(cx, |cx| tests_view(view, cx).iter().any(|l| l == line));
}

/// What the menu of other environments offers.
fn offered(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> Vec<String> {
    let panel = cx.read_entity(view, |v, _| v.response().clone());
    cx.read_entity(&panel, |p, _| p.offered())
}

fn check_elsewhere(
    view: &Entity<RequestView>,
    environment: &str,
    check: bool,
    cx: &mut VisualTestContext,
) {
    let panel = cx.read_entity(view, |v, _| v.response().clone());
    panel.update(cx, |_, cx| {
        cx.emit(crate::response_panel::ResponsePanelEvent::CheckElsewhere {
            environment: environment.to_owned(),
            check,
        });
    });
    cx.run_until_parked();
}

/// The collection with a copy of the spec for `local`, which `/health` fits,
/// and `staging` for `Staging`, with the request for `/health` sent.
fn sent_to_local<'a>(
    f: &Fixture,
    staging: Option<&str>,
    servers: [&TestServer; 2],
    cx: &'a mut TestAppContext,
) -> (
    Entity<RequestView>,
    Entity<Workspace>,
    &'a mut VisualTestContext,
) {
    fs::write(f.root.join("spec-copy.local.json"), served("2", "integer")).unwrap();
    if let Some(staging) = staging {
        fs::write(f.root.join("spec-copy.Staging.json"), staging).unwrap();
    }
    let (w, cx) = addressed(f, servers[0], servers[1], cx);
    let view = open_health(&w, cx);
    assert_eq!(send(&view, cx), ["✓ API spec: The response matches"]);
    wait_until(cx, |cx| !offered(&view, cx).is_empty());
    (view, w, cx)
}

const DIFFERS: [&str; 3] = [
    "✓ API spec: The response matches",
    "≠ Staging: status (Response)",
    "  expected text, got 1",
];

#[gpui::test]
fn ticking_an_environment_checks_the_response_that_is_there(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let staging = served("1", "string");
    let (view, w, cx) = sent_to_local(&f, Some(&staging), [&one, &two], cx);
    assert_eq!(offered(&view, cx), ["Staging 1"]);

    // From its menu, with the keys.
    let panel = cx.read_entity(&view, |v, _| v.response().clone());
    panel.update(cx, |p, cx| p.show(View::Tests, cx));
    cx.run_until_parked();
    click("other-environments", cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    wait_for_line(DIFFERS[1], &view, cx);
    assert_eq!(tests_view(&view, cx), DIFFERS);
    assert_eq!(offered(&view, cx), ["Staging 1 chosen"]);
    // Nothing was sent again, and nothing to the other one.
    assert_eq!(received(&one).len(), 1);
    assert_eq!(received(&two), [""; 0]);
    let kept = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(kept.contains("alsoCheck"), "{kept}");

    // The next send says it too, and its tests still pass.
    assert_eq!(send(&view, cx), DIFFERS);
    let (elsewhere, passed) = cx.read_entity(&view, |v, _| {
        let sent = &v.latest().unwrap().sent;
        (sent.report.elsewhere.len(), sent.report.ok())
    });
    assert_eq!((elsewhere, passed), (1, true));

    // Left out again, and off with the rest of the checks.
    check_elsewhere(&view, "Staging", false, cx);
    wait_until(cx, |cx| tests_view(&view, cx).len() == 1);
    check_elsewhere(&view, "Staging", true, cx);
    wait_for_line(DIFFERS[1], &view, cx);
    session(&w, cx).update(cx, |s, cx| {
        s.change_local(|local| local.set_checks_responses(false), cx)
            .unwrap();
    });
    wait_until(cx, |cx| offered(&view, cx).is_empty());
    assert_eq!(send(&view, cx), [""; 0]);
}

#[gpui::test]
fn an_environment_without_a_spec_cant_be_ticked_until_it_is_synced(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (
        described_by(None),
        described_by(Some(served("1", "string"))),
    );
    let (view, w, cx) = sent_to_local(&f, None, [&one, &two], cx);
    assert_eq!(offered(&view, cx), ["Staging No spec"]);
    // The spec that is there isn't used in its place.
    check_elsewhere(&view, "Staging", true, cx);
    wait_for_line("· Staging: No spec", &view, cx);

    choose("Staging", &w, cx);
    let spec = open_spec(&w, cx);
    sync(&spec, cx);
    wait_for_line(DIFFERS[1], &view, cx);
    assert_eq!(tests_view(&view, cx), DIFFERS);

    // It changes, without another version.
    let copy = f.root.join("spec-copy.Staging.json");
    fs::write(copy, served("1", "integer")).unwrap();
    session(&w, cx).update(cx, Session::look_for_specs);
    wait_for_line("✓ Staging: The request and response match", &view, cx);
}

#[gpui::test]
fn the_choice_follows_an_environment_that_is_renamed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let staging = served("1", "string");
    let (view, w, cx) = sent_to_local(&f, Some(&staging), [&one, &two], cx);
    check_elsewhere(&view, "Staging", true, cx);
    wait_for_line(DIFFERS[1], &view, cx);

    let session = session(&w, cx);
    let collection = session.read_with(cx, |s, _| Arc::clone(s.collection()));
    collection.rename_environment("Staging", "Test").unwrap();
    session.update(cx, |s, cx| {
        s.environment_renamed("Staging", "Test", cx);
        let collection = butter_core::collection::Collection::open(&f.root).unwrap();
        s.set_collection(Arc::new(collection), cx);
    });
    wait_for_line("≠ Test: status (Response)", &view, cx);
    assert_eq!(offered(&view, cx), ["Test 1 chosen"]);
}

#[gpui::test]
fn a_spec_for_all_environments_offers_no_others(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_server, w, cx) = differing(&f, cx);
    let view = open_health(&w, cx);
    send(&view, cx);
    cx.run_until_parked();
    assert_eq!(offered(&view, cx), [""; 0]);
}

// ----- Other environments, for several at once -----

/// The collection with a spec for `local` that `/health` fits and one for
/// `Staging` that it doesn't.
fn with_staging<'a>(
    f: &Fixture,
    servers: [&TestServer; 2],
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let copy = |name: &str| f.root.join(format!("spec-copy.{name}.json"));
    fs::write(copy("local"), served("2", "integer")).unwrap();
    fs::write(copy("Staging"), served("1", "string")).unwrap();
    addressed(f, servers[0], servers[1], cx)
}

/// The Tests view of a panel as text.
fn panel_lines(
    panel: &Entity<crate::response_panel::ResponsePanel>,
    cx: &mut VisualTestContext,
) -> Vec<String> {
    cx.read_entity(panel, |p, cx| p.lines(View::Tests, cx))
}

/// The two requests for orders, which no spec has, and `/health`.
const FITS: [&str; 3] = [
    "Staging: not fully compared",
    "Staging: not fully compared",
    "Staging: 1 difference",
];

#[gpui::test]
fn several_are_checked_with_an_environment_chosen_once(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let (w, cx) = with_staging(&f, [&one, &two], cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    let rows = finished(&w, cx);
    let view = results(&w, cx);
    let fits = |cx: &mut VisualTestContext| cx.read_entity(&view, |v, _| v.fits());
    wait_until(cx, |cx| {
        cx.read_entity(&view, |v, _| v.offered()) == ["Staging 1"]
    });
    assert_eq!(fits(cx), ["", "", ""]);

    // From the menu, with the keys: those that are there are compared.
    click("other-environments", cx);
    cx.simulate_keystrokes("down enter");
    wait_until(cx, |cx| fits(cx) == FITS);
    assert_eq!(
        cx.read_entity(&view, |v, _| v.offered()),
        ["Staging 1 chosen"]
    );
    assert_eq!(cx.read_entity(&view, |v, _| v.lines()), rows);
    assert_eq!(received(&one).len(), 3);
    assert_eq!(received(&two), [""; 0]);

    // A click on how many shows them.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    click("differences", cx);
    let panel = cx.read_entity(&view, |v, _| v.response());
    assert_eq!(panel_lines(&panel, cx), DIFFERS);
    assert!(cx.read_entity(&panel, |p, _| p.shows(View::Tests)));

    // Those sent next are too.
    cx.simulate_keystrokes("ctrl-enter");
    finished(&w, cx);
    assert_eq!(fits(cx), FITS);
    assert_eq!(cx.read_entity(&view, |v, _| v.fits_when_sent()), FITS);
    assert_eq!(received(&two), [""; 0]);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    click("differences", cx);

    // Its spec changes, without another version.
    let copy = f.root.join("spec-copy.Staging.json");
    fs::write(&copy, served("1", "integer")).unwrap();
    session(&w, cx).update(cx, Session::look_for_specs);
    wait_until(cx, |cx| fits(cx)[2] == "Staging: matches");
    assert_eq!(
        panel_lines(&panel, cx)[1],
        "✓ Staging: The request and response match"
    );

    // It isn't the request's own choice.
    let health = open_health(&w, cx);
    assert_eq!(send(&health, cx), DIFFERS[..1]);
}

#[gpui::test]
fn two_sent_together_are_checked_too(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let (w, cx) = with_staging(&f, [&one, &two], cx);
    session(&w, cx).update(cx, |s, cx| {
        s.change_local(|local| local.set_several_also_check("Staging", true), cx)
            .unwrap();
    });
    cx.simulate_keystrokes("end shift-up ctrl-enter");
    finished(&w, cx);
    let view = results(&w, cx);
    assert_eq!(cx.read_entity(&view, |v, _| v.fits()), FITS[1..]);
    // Off with the rest of the checks.
    session(&w, cx).update(cx, |s, cx| {
        s.change_local(|local| local.set_checks_responses(false), cx)
            .unwrap();
    });
    wait_until(cx, |cx| {
        cx.read_entity(&view, |v, _| v.fits() == ["", ""] && v.offered().is_empty())
    });
}

/// The runner shown, once it isn't running.
fn runner(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<RunnerView> {
    let view = cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_runner().cloned(),
        _ => None,
    });
    let view = view.expect("no runner shown");
    wait_until(cx, |cx| cx.read_entity(&view, |v, _| !v.is_running()));
    view
}

#[gpui::test]
fn a_run_is_checked_and_a_kept_one_says_how_it_went(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let (w, cx) = with_staging(&f, [&one, &two], cx);
    cx.dispatch_action(crate::actions::RunCollection);
    let view = runner(&w, cx);
    let fits = |view: &Entity<RunnerView>, cx: &mut VisualTestContext| {
        cx.read_entity(view, |v, _| v.fits())
    };
    wait_until(cx, |cx| {
        cx.read_entity(&view, |v, _| v.offered()) == ["Staging 1"]
    });
    let start = |cx: &mut VisualTestContext| {
        view.update_in(cx, RunnerView::request_start);
        runner(&w, cx);
    };
    start(cx);
    assert!(fits(&view, cx).iter().all(String::is_empty));
    let sent = received(&one).len();
    let verdicts = cx.read_entity(&view, |v, _| v.verdicts());

    // Ticked after the run: what is there is compared.
    view.update(cx, |v, cx| v.also_check("Staging", true, cx));
    wait_until(cx, |cx| fits(&view, cx).iter().any(|l| l == FITS[2]));
    assert_eq!(received(&one).len(), sent);

    // The next run compares by itself, and passes and fails as before.
    start(cx);
    let after = fits(&view, cx);
    assert_eq!(after.iter().filter(|l| *l == FITS[2]).count(), 1);
    assert_eq!(cx.read_entity(&view, |v, _| v.verdicts()), verdicts);
    assert_eq!(received(&two), [""; 0]);

    // Kept with it, whatever is chosen or said later.
    view.update(cx, |v, cx| v.also_check("Staging", false, cx));
    wait_until(cx, |cx| fits(&view, cx).iter().all(String::is_empty));
    wait_until(cx, |cx| {
        session(&w, cx).read_with(cx, |s, _| s.runs().len() == 2)
    });
    let run = session(&w, cx).read_with(cx, |s, _| s.runs()[0].clone());
    w.update_in(cx, |w, window, cx| {
        w.with_editor(cx, |editor, cx| editor.open_past_run(&run.id, window, cx));
    });
    let past = runner(&w, cx);
    wait_until(cx, |cx| !fits(&past, cx).is_empty());
    assert_eq!(fits(&past, cx), after);
    let health = after.iter().position(|l| l == FITS[2]).unwrap();
    past.update(cx, |v, cx| v.choose(health, cx));
    let panel = cx.read_entity(&past, |v, _| v.response());
    // Without tests a run goes by the status, so nothing is said of the spec
    // that fits.
    wait_until(cx, |cx| panel_lines(&panel, cx) == DIFFERS[1..]);
}

#[gpui::test]
fn a_requests_own_choice_is_kept_when_several_are_sent(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let (w, cx) = with_staging(&f, [&one, &two], cx);
    session(&w, cx).update(cx, |s, cx| {
        let health = Path::new("health.butter");
        s.change_local(|local| local.set_also_checks(health, "Staging", true), cx)
            .unwrap();
    });
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    finished(&w, cx);
    let view = results(&w, cx);
    let expected = ["", "", FITS[2]];
    assert_eq!(cx.read_entity(&view, |v, _| v.fits_when_sent()), expected);
    assert_eq!(cx.read_entity(&view, |v, _| v.fits()), expected);

    cx.dispatch_action(crate::actions::RunCollection);
    let view = runner(&w, cx);
    view.update_in(cx, RunnerView::request_start);
    runner(&w, cx);
    let fits = cx.read_entity(&view, |v, _| v.fits_when_sent());
    assert_eq!(fits.iter().filter(|l| !l.is_empty()).count(), 1, "{fits:?}");
}

/// The list goes above what is selected in it where there is no room beside
/// it, which takes more than a request and its response do.
fn list_goes_above(cx: &mut VisualTestContext) {
    let [list, _] = resized(1280., 820., cx);
    assert_eq!(list.size.width, px(372.));
    assert!(!is_stacked(resized(925., 820., cx)));
    assert!(is_stacked(resized(900., 820., cx)));
    // The smallest the window can be.
    assert!(is_stacked(resized(640., 420., cx)));
    let [list, _] = resized(1280., 820., cx);
    assert_eq!(list.size.width, px(372.));
}

#[gpui::test]
fn the_operations_go_above_the_one_shown_in_a_narrow_window(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = with_orders(&f, cx);
    open_spec(&w, cx);
    list_goes_above(cx);
}

#[gpui::test]
fn the_changes_go_above_the_one_shown_in_a_narrow_window(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = outdated(&f, cx);
    open_changes(&w, cx);
    list_goes_above(cx);
}

#[gpui::test]
fn what_differs_goes_above_the_one_shown_in_a_narrow_window(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (one, two) = (described_by(None), described_by(None));
    let local = with_paths("2", "integer", &["/new"]);
    let staging = with_paths("1", "string", &["/old"]);
    let (_view, _w, cx) = comparing(&f, &local, Some(&staging), [&one, &two], cx);
    list_goes_above(cx);
}
