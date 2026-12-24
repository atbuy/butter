//! The Docs section: what a request takes and answers with, under its
//! Markdown, and descriptions written in the tables.

use butter_core::collection::RequestFile;

use super::*;
use crate::docs_reference::Reference;
use crate::kv_table::KvTable;

const ORDER: &str = "orders/create-order.butter";
const REQUEST: &str = r#"name = "Create order"
order = 2
method = "POST"
url = "{{baseUrl}}/orders/:id?dry=true"
docs = "Takes the stock right away."

params = [
  { name = "dry", value = "true", type = "boolean", description = "Only check it." },
  { name = "lang", value = "en", enabled = false },
]

path_params = [
  { name = "id", value = "{{orderId}}", type = "integer", required = true },
]

[body]
type = "json"
content = '''
{ "sku": "MUG-01" }
'''
"#;
const EXAMPLES: &str = r#"[[example]]
name = "Created"

[example.response]
status = 201
headers = [
  { name = "Location", value = "/orders/7" },
]

[example.response.body]
type = "json"
content = '''
{ "id": 7 }
'''

[[example]]
name = "Sold out"
description = "Nothing is left."

[example.response]
status = 409
"#;

/// Opens "Create order" on its docs.
fn docs<'a>(
    f: &Fixture,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<RequestView>,
    &'a mut VisualTestContext,
) {
    fs::write(f.root.join(ORDER), REQUEST).unwrap();
    fs::write(f.root.join(ORDER).with_extension("examples.toml"), EXAMPLES).unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    // Everything is in view, to be clicked.
    cx.simulate_resize(size(px(1400.), px(1400.)));
    w.update_in(cx, |w, window, cx| {
        w.with_editor(cx, |e, cx| e.open(Path::new(ORDER), true, window, cx));
    });
    let view = shown(&w, cx).expect("no request shown");
    view.update_in(cx, |v, _, cx| v.show_section(Section::Docs, cx));
    cx.run_until_parked();
    (w, view, cx)
}

fn reference(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> Entity<Reference> {
    cx.read_entity(view, |v, _| v.reference()).unwrap()
}

fn opened(view: &Entity<RequestView>, cx: &mut VisualTestContext) -> Option<String> {
    let reference = reference(view, cx);
    cx.read_entity(&reference, |r, _| r.open_example().map(str::to_owned))
}

#[gpui::test]
fn docs_say_what_a_request_takes_and_answers_with(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, view, cx) = docs(&f, cx);
    let tree = a11y_tree(cx);
    assert_eq!(
        labels(&tree, "Heading")
            .into_iter()
            .filter(|h| ["Path", "Query", "Headers", "Body", "Responses"].contains(&h.as_str()))
            .count(),
        4,
        "there are no headers"
    );
    let items = labels(&tree, "ListItem");
    for wanted in [
        "id, integer, required, {{orderId}}",
        "dry, boolean, true, Only check it.",
        "lang, en, not sent",
        "Created",
        "Sold out",
    ] {
        assert!(items.contains(&wanted.to_owned()), "{wanted}: {items:?}");
    }
    assert_eq!(unnamed("docs", &tree), Vec::<String>::new());

    // The first answer is open; another closes it, and it closes itself.
    assert_eq!(opened(&view, cx).as_deref(), Some("Created"));
    click("docs-example-1", cx);
    assert_eq!(opened(&view, cx).as_deref(), Some("Sold out"));
    click("docs-example-1", cx);
    assert_eq!(opened(&view, cx), None);
    click("docs-example-0", cx);

    // The parameters follow edits made meanwhile.
    cx.simulate_keystrokes("ctrl-l end");
    cx.simulate_input("&page=2");
    cx.run_until_parked();
    let items = labels(&a11y_tree(cx), "ListItem");
    assert!(items.contains(&"page, 2".to_owned()), "{items:?}");
    assert!(items.iter().any(|i| i.contains("Only check it.")));

    // Editing the Markdown takes the whole section.
    let (_, _, editor) = cx.read_entity(&view, |v, _| v.editors());
    editor.update_in(cx, crate::docs_editor::DocsEditor::toggle_editing);
    cx.run_until_parked();
    assert!(!labels(&a11y_tree(cx), "Heading").contains(&"Responses".to_owned()));
    editor.update_in(cx, crate::docs_editor::DocsEditor::toggle_editing);
    cx.run_until_parked();

    reference(&view, cx).update(cx, |_, cx| {
        cx.emit(crate::docs_reference::ReferenceEvent::OpenExample(1));
    });
    cx.run_until_parked();
    assert!(tab_names(&w, cx).contains(&format!("{ORDER}/example:1")));
}

#[gpui::test]
fn the_answers_follow_the_file(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, view, cx) = docs(&f, cx);
    click("docs-example-1", cx);
    let mut file = RequestFile::open(f.root.join(ORDER)).unwrap();
    let mut first = file.examples().unwrap().remove(0);
    first.name = "Accepted".to_owned();
    file.insert_example(0, &first).unwrap();
    file.save().unwrap();
    w.update_in(cx, Workspace::reload);
    cx.run_until_parked();
    let items = labels(&a11y_tree(cx), "ListItem");
    assert!(items.contains(&"Accepted".to_owned()), "{items:?}");
    // The one open stays open, wherever it is now.
    assert_eq!(opened(&view, cx).as_deref(), Some("Sold out"));
}

#[gpui::test]
fn the_docs_scroll_with_the_keys(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_, view, cx) = docs(&f, cx);
    cx.simulate_resize(size(px(1000.), px(420.)));
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| window.focus(&v.docs_focus(), cx));
    cx.simulate_keystrokes("down down");
    let scrolled = cx.read_entity(&view, |v, _| v.docs_offset());
    assert_eq!(scrolled, px(-80.0));
    cx.simulate_keystrokes("end home");
    assert_eq!(cx.read_entity(&view, |v, _| v.docs_offset()), px(0.0));
}

#[gpui::test]
fn descriptions_have_a_column_once_there_is_one(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_, view, cx) = docs(&f, cx);
    view.update_in(cx, |v, _, cx| v.show_section(Section::Params, cx));
    cx.run_until_parked();
    let table =
        |name: &str, cx: &mut VisualTestContext| cx.read_entity(&view, |v, _| v.table_named(name));
    let (query, headers, path) = (table("Query", cx), table("Headers", cx), table("Path", cx));
    assert!(cx.read_entity(&query, |t, _| t.describes()));
    // A type alone doesn't make one.
    assert!(!cx.read_entity(&path, |t, _| t.describes()));

    // Asked for, typed in, and saved.
    path.update_in(cx, KvTable::toggle_descriptions);
    cx.run_until_parked();
    let field = cx.read_entity(&path, |t, _| t.description(0)).unwrap();
    field.update_in(cx, |i, window, cx| i.focus(window, cx));
    cx.simulate_input("The order");
    cx.run_until_parked();
    assert_eq!(unnamed("params", &a11y_tree(cx)), Vec::<String>::new());
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    let text = fs::read_to_string(f.root.join(ORDER)).unwrap();
    assert!(
        text.contains(r#"type = "integer", required = true, description = "The order" }"#),
        "{text}"
    );

    // Emptying the last one leaves the column while it is typed in.
    field.update_in(cx, |i, window, cx| i.focus(window, cx));
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.run_until_parked();
    assert!(cx.read_entity(&path, |t, _| t.describes()));

    assert!(!cx.read_entity(&headers, |t, _| t.describes()));
}

#[gpui::test]
fn examples_that_cannot_be_read_say_why(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, view, cx) = docs(&f, cx);
    let examples = f.root.join(ORDER).with_extension("examples.toml");
    fs::write(examples, "[[example]\nname = ").unwrap();
    w.update_in(cx, Workspace::reload);
    cx.run_until_parked();
    let problem = {
        let reference = reference(&view, cx);
        cx.read_entity(&reference, |r, _| r.problem())
    };
    assert!(problem.is_some_and(|p| p.contains("create-order.examples.toml")));
    assert!(labels(&a11y_tree(cx), "Heading").contains(&"Responses".to_owned()));
}

#[gpui::test]
fn the_wheel_scrolls_a_long_answer_before_the_page(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, view, cx) = docs(&f, cx);
    let lines: Vec<String> = (0..200).map(|n| n.to_string()).collect();
    let examples = f.root.join(ORDER).with_extension("examples.toml");
    let long = EXAMPLES.replace("{ \"id\": 7 }", &format!("[{}]", lines.join(",")));
    fs::write(examples, long).unwrap();
    w.update_in(cx, Workspace::reload);
    cx.simulate_resize(size(px(1400.), px(700.)));
    cx.run_until_parked();
    view.update_in(cx, |v, window, cx| window.focus(&v.docs_focus(), cx));
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    let before = cx.read_entity(&view, |v, _| v.docs_offset());
    assert!(before < px(0.0));
    let code = cx.debug_bounds("docs-answer-code").expect("no code");
    // No taller than its limit, however long the answer is.
    assert_eq!(code.size.height, px(230.0));
    let answer = reference(&view, cx);
    let answer = cx.read_entity(&answer, |r, _| r.answer_code()).unwrap();
    let wheel = |by: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::ScrollEvent {
            position: code.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(by))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    wheel(-60.0, cx);
    assert_eq!(cx.read_entity(&answer, |d, _| d.offset().y), px(-60.0));
    assert_eq!(cx.read_entity(&view, |v, _| v.docs_offset()), before);
    // At its start, the page goes on.
    wheel(60.0, cx);
    wheel(60.0, cx);
    assert_eq!(cx.read_entity(&answer, |d, _| d.offset().y), px(0.0));
    assert_eq!(
        cx.read_entity(&view, |v, _| v.docs_offset()),
        before + px(60.0)
    );
}
