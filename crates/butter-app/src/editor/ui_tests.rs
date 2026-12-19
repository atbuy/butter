//! Tabs driven as a person would, in a headless window, with the results
//! checked on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::model::KeyValue;
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_component::Root;

use super::Editor;
use crate::session::Session;
use crate::settings::{Appearance, TabMode};
use crate::sidebar::ui_tests::copy_dir;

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
}

fn open(mode: TabMode, cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
        crate::actions::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    let collection = Arc::new(Collection::open(&root).unwrap());
    let mut editor = None;
    let mut session = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(Appearance::Dark, window, cx);
        let s = cx.new(|_| Session::new(Arc::clone(&collection), Some("local")));
        let e = cx.new(|_| Editor::new(collection, s.clone(), mode));
        editor = Some(e.clone());
        session = Some(s);
        let harness = cx.new(|_| Harness { editor: e });
        Root::new(harness, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let fixture = Fixture {
        _dir: dir,
        root,
        editor: editor.unwrap(),
        session: session.unwrap(),
    };
    (fixture, cx)
}

const LIST: &str = "orders/list-orders.butter";
const CREATE: &str = "orders/create-order.butter";
const HEALTH: &str = "health.butter";

impl Fixture {
    fn show(&self, path: &str, keep: bool, cx: &mut VisualTestContext) {
        let editor = self.editor.clone();
        cx.update(|window, cx| {
            editor.update(cx, |e, cx| e.open(Path::new(path), keep, window, cx));
        });
        cx.run_until_parked();
    }

    fn tabs(&self, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read_entity(&self.editor, |e, cx| {
            e.open_paths(cx)
                .iter()
                .zip(&e.tabs)
                .map(|(p, t)| {
                    let preview = if t.preview { " (preview)" } else { "" };
                    format!("{}{preview}", p.display())
                })
                .collect()
        })
    }

    fn shown(&self, cx: &mut VisualTestContext) -> Option<PathBuf> {
        cx.read_entity(&self.editor, Editor::active_path)
    }

    fn with_editor(
        &self,
        cx: &mut VisualTestContext,
        f: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>),
    ) {
        let editor = self.editor.clone();
        cx.update(|window, cx| editor.update(cx, |e, cx| f(e, window, cx)));
        cx.run_until_parked();
    }

    /// Types `text` at the end of the shown request's URL.
    fn type_in_url(&self, text: &str, cx: &mut VisualTestContext) {
        let input = cx.read_entity(&self.editor, |e, cx| {
            e.active_view().unwrap().read(cx).url_input()
        });
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes("end");
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    fn dirty(&self, cx: &mut VisualTestContext) -> usize {
        cx.read_entity(&self.editor, |e, cx| e.dirty(cx).len())
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Reads the collection again, as the workspace does after a change on
    /// disk.
    fn reload(&self, cx: &mut VisualTestContext) {
        let collection = Arc::new(Collection::open(&self.root).unwrap());
        self.with_editor(cx, |e, window, cx| e.set_collection(collection, window, cx));
    }
}

#[gpui::test]
fn every_request_opened_gets_a_tab(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, false, cx);
    f.show(HEALTH, false, cx);
    assert_eq!(f.tabs(cx), [LIST, HEALTH]);
    // Opening one that is open shows its tab.
    f.show(LIST, false, cx);
    assert_eq!(f.tabs(cx), [LIST, HEALTH]);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(LIST)));
    // New tabs open beside the shown one.
    f.show(CREATE, false, cx);
    assert_eq!(f.tabs(cx), [LIST, CREATE, HEALTH]);
}

#[gpui::test]
fn closing_shows_the_neighbour_and_can_be_undone(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    for path in [LIST, CREATE, HEALTH] {
        f.show(path, true, cx);
    }
    f.with_editor(cx, |e, _, cx| e.previous_tab(cx));
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(CREATE)));
    f.with_editor(cx, Editor::close_active);
    assert_eq!(f.tabs(cx), [LIST, HEALTH]);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(HEALTH)));
    f.with_editor(cx, Editor::reopen_closed);
    assert_eq!(f.tabs(cx), [LIST, HEALTH, CREATE]);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(CREATE)));
    f.with_editor(cx, |e, _, cx| e.next_tab(cx));
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(LIST)));
}

#[gpui::test]
fn a_preview_is_replaced_until_kept(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Preview, cx);
    f.show(LIST, false, cx);
    assert_eq!(f.tabs(cx), [format!("{LIST} (preview)")]);
    f.show(HEALTH, false, cx);
    assert_eq!(f.tabs(cx), [format!("{HEALTH} (preview)")]);
    // A double click or Enter keeps it.
    f.show(HEALTH, true, cx);
    f.show(LIST, false, cx);
    assert_eq!(f.tabs(cx), [HEALTH.to_owned(), format!("{LIST} (preview)")]);
}

#[gpui::test]
fn editing_a_preview_keeps_it(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Preview, cx);
    f.show(LIST, false, cx);
    f.type_in_url("&limit=5", cx);
    assert_eq!(f.tabs(cx), [LIST]);
    f.show(HEALTH, false, cx);
    assert_eq!(f.tabs(cx), [LIST.to_owned(), format!("{HEALTH} (preview)")]);
}

#[gpui::test]
fn without_tabs_back_and_forward_retrace_the_steps(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::None, cx);
    f.show(LIST, false, cx);
    f.show(HEALTH, false, cx);
    assert_eq!(f.tabs(cx), [HEALTH]);
    f.with_editor(cx, Editor::go_back);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(LIST)));
    f.with_editor(cx, Editor::go_forward);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(HEALTH)));
    f.with_editor(cx, Editor::go_back);
    f.with_editor(cx, Editor::go_back);
    assert_eq!(
        f.shown(cx).as_deref(),
        Some(Path::new(LIST)),
        "Back past the start"
    );
}

#[gpui::test]
fn without_tabs_unsaved_edits_are_kept_out_of_sight(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::None, cx);
    f.show(LIST, false, cx);
    f.type_in_url("&limit=5", cx);
    f.show(HEALTH, false, cx);
    f.show(CREATE, false, cx);
    assert_eq!(f.tabs(cx), [LIST, CREATE]);
    assert_eq!(f.dirty(cx), 1);
    f.show(LIST, false, cx);
    let url = cx.read_entity(&f.editor, |e, cx| {
        e.active_view().unwrap().read(cx).url().to_owned()
    });
    assert_eq!(url, "{{baseUrl}}/orders?status=open&limit=5");
}

#[gpui::test]
fn saving_changes_only_the_edited_lines(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read(LIST);
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    assert_eq!(f.dirty(cx), 1);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert_eq!(f.dirty(cx), 0);
    let after = f.read(LIST);
    assert_eq!(
        after,
        before
            .replace("status=open\"", "status=open&limit=5\"")
            .replace(
                "enabled = false },\n]",
                "enabled = false },\n  { name = \"limit\", value = \"5\" },\n]"
            ),
    );
    // The reload that the save causes changes nothing.
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
}

#[gpui::test]
fn changes_on_disk_show_unless_there_are_edits(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.show(HEALTH, true, cx);
    f.type_in_url("/deep", cx);
    for path in [LIST, HEALTH] {
        let text = f.read(path).replace("{{baseUrl}}", "https://example.test");
        fs::write(f.root.join(path), text).unwrap();
    }
    f.reload(cx);
    let (list_url, health_conflict) = cx.read_entity(&f.editor, |e, cx| {
        let views: Vec<_> = e.tabs.iter().map(|t| t.view.read(cx)).collect();
        (views[0].url().to_owned(), views[1].has_conflict())
    });
    assert_eq!(list_url, "https://example.test/orders?status=open");
    assert!(health_conflict);
}

#[gpui::test]
fn files_gone_from_disk_close_unless_edited(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.show(HEALTH, true, cx);
    f.type_in_url("/deep", cx);
    fs::remove_file(f.root.join(LIST)).unwrap();
    fs::remove_file(f.root.join(HEALTH)).unwrap();
    f.reload(cx);
    assert_eq!(f.tabs(cx), [HEALTH]);
}

#[gpui::test]
fn closing_with_edits_asks_first(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read(LIST);
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    f.with_editor(cx, Editor::close_active);
    assert_eq!(f.tabs(cx), [LIST], "closed without asking");
    // Cancel keeps the tab and the edit.
    let cancel = cx.debug_bounds("cancel").map(|b| b.center());
    cx.simulate_click(cancel.expect("no Cancel button"), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!((f.tabs(cx).len(), f.dirty(cx)), (1, 1));
    // Don't save closes it and leaves the file alone.
    f.with_editor(cx, Editor::close_active);
    let discard = cx.debug_bounds("discard").map(|b| b.center());
    cx.simulate_click(
        discard.expect("no Don't save button"),
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(f.tabs(cx), Vec::<String>::new());
    assert_eq!(f.read(LIST), before);
}

#[gpui::test]
fn save_from_the_prompt_writes_then_closes(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    f.with_editor(cx, Editor::close_active);
    let save = cx.debug_bounds("save").map(|b| b.center());
    cx.simulate_click(save.expect("no Save button"), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(f.tabs(cx), Vec::<String>::new());
    assert!(f.read(LIST).contains("status=open&limit=5"));
}

#[gpui::test]
fn tabs_follow_renames_and_moves(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.show(HEALTH, true, cx);
    f.with_editor(cx, |e, _, cx| {
        e.moved(Path::new("orders"), Path::new("sales"), cx);
    });
    assert_eq!(f.tabs(cx), ["sales/list-orders.butter", HEALTH]);
    f.with_editor(cx, |e, _, cx| e.deleted(Path::new("sales"), cx));
    assert_eq!(f.tabs(cx), [HEALTH]);
}

// ----- Tables in the request view -----

impl Fixture {
    /// Types `text` at the end of a table cell of the shown request. Tables:
    /// 0 query, 1 path, 2 headers, 3 vars before, 4 vars after.
    fn type_in_table(
        &self,
        table: usize,
        row: usize,
        value: bool,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        let input = cx.read_entity(&self.editor, |e, cx| {
            let table = e.active_view().unwrap().read(cx).table_for_test(table);
            table.read(cx).cell(row, value)
        });
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("end");
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    fn draft(&self, cx: &mut VisualTestContext) -> butter_core::model::Request {
        cx.read_entity(&self.editor, |e, cx| {
            e.active_view().unwrap().read(cx).draft().clone()
        })
    }

    fn url_field(&self, cx: &mut VisualTestContext) -> String {
        cx.read_entity(&self.editor, |e, cx| {
            let input = e.active_view().unwrap().read(cx).url_input();
            input.read(cx).value().to_string()
        })
    }
}

#[gpui::test]
fn typing_in_the_url_updates_the_params(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    let query: Vec<_> = f
        .draft(cx)
        .query
        .iter()
        .map(|p| (p.name.clone(), p.value.clone(), p.enabled))
        .collect();
    // The disabled `cursor` param stays where it was.
    assert_eq!(
        query,
        [
            ("status".into(), "open".into(), true),
            ("cursor".into(), String::new(), false),
            ("limit".into(), "5".into(), true),
        ]
    );
}

#[gpui::test]
fn typing_in_the_params_updates_the_url(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.type_in_table(0, 0, true, "ed", cx);
    assert_eq!(f.url_field(cx), "{{baseUrl}}/orders?status=opened");
    // A new param in the blank row joins the URL.
    f.type_in_table(0, 2, false, "page", cx);
    f.type_in_table(0, 2, true, "2", cx);
    assert_eq!(f.url_field(cx), "{{baseUrl}}/orders?status=opened&page=2");
    assert_eq!(f.draft(cx).url, f.url_field(cx));
}

#[gpui::test]
fn path_segments_get_value_rows(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.type_in_url("/:service", cx);
    assert_eq!(f.draft(cx).path_params, [KeyValue::new("service", "")]);
    f.type_in_table(1, 0, true, "db", cx);
    assert_eq!(f.draft(cx).path_params, [KeyValue::new("service", "db")]);
    // The URL keeps the placeholder; the value fills it when sending.
    assert_eq!(f.url_field(cx), "{{baseUrl}}/health/:service");
}

#[gpui::test]
fn table_edits_save_as_single_lines(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read(LIST);
    f.show(LIST, true, cx);
    let view = cx.read_entity(&f.editor, |e, _| e.active_view().unwrap().clone());
    view.update_in(cx, |v, _, cx| {
        v.show_section(crate::request_view::Section::Headers, cx);
    });
    cx.run_until_parked();
    f.type_in_table(2, 0, false, "Accept", cx);
    f.type_in_table(2, 0, true, "application/json", cx);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let after = f.read(LIST);
    assert!(
        after.contains("headers = [\n  { name = \"Accept\", value = \"application/json\" },\n]"),
        "{after}"
    );
    // Everything that was there before is still there, unchanged.
    for line in before.lines() {
        assert!(after.contains(line), "lost {line:?}:\n{after}");
    }
}

// ----- Body, auth and docs -----

use crate::body_editor::BodyEditor;
use crate::code_editor::CodeEditor;
use crate::docs_editor::DocsEditor;
use crate::request_view::{RequestView, Section};

impl Fixture {
    fn view(&self, cx: &mut VisualTestContext) -> Entity<RequestView> {
        cx.read_entity(&self.editor, |e, _| e.active_view().unwrap().clone())
    }

    fn section(&self, section: Section, cx: &mut VisualTestContext) {
        let view = self.view(cx);
        view.update_in(cx, |v, _, cx| v.show_section(section, cx));
        cx.run_until_parked();
    }

    /// Focuses `handle` and types `text`.
    fn type_into(handle: &gpui::FocusHandle, text: &str, cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.focus(handle, cx));
        cx.run_until_parked();
        cx.simulate_input(text);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_json_body_can_be_typed_formatted_and_saved(cx: &mut TestAppContext) {
    use crate::body_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Body, cx);
    let (body, _, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Json, window, cx));
    cx.run_until_parked();
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    let handle = cx.read_entity(&code, CodeEditor::focus_handle);
    Fixture::type_into(&handle, r#""id":{{orderId}},"tags":["a"]"#, cx);
    // Wrap it in braces without relying on auto-closing.
    let text = format!("{{{}}}", cx.read_entity(&code, CodeEditor::text));
    code.update_in(cx, |c, window, cx| c.set_text(&text, window, cx));
    body.update_in(cx, BodyEditor::format);
    cx.run_until_parked();
    let formatted = cx.read_entity(&code, CodeEditor::text);
    assert_eq!(
        formatted,
        "{\n  \"id\": {{orderId}},\n  \"tags\": [\n    \"a\"\n  ]\n}"
    );
    assert_eq!(
        f.draft(cx).body,
        butter_core::model::Body::Json(formatted.clone())
    );
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let saved = f.read(LIST);
    assert!(saved.contains("[body]\ntype = \"json\""), "{saved}");
    assert!(saved.contains("{{orderId}}"), "{saved}");
}

#[gpui::test]
fn a_broken_body_is_left_alone_by_format(cx: &mut TestAppContext) {
    use crate::body_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Body, cx);
    let (body, _, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Json, window, cx));
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    code.update_in(cx, |c, window, cx| {
        c.set_text("{\n  \"a\": [1\n}", window, cx);
    });
    body.update_in(cx, BodyEditor::format);
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&code, CodeEditor::text), "{\n  \"a\": [1\n}");
    let problem = cx.read_entity(&body, |b, _| b.problem().map(str::to_owned));
    assert_eq!(
        problem.as_deref(),
        Some("Can't format: line 3 closes a bracket that isn't open.")
    );
}

#[gpui::test]
fn switching_body_type_and_back_keeps_the_text(cx: &mut TestAppContext) {
    use crate::body_editor::Kind;
    use butter_core::model::Body;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Body, cx);
    let (body, _, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Text, window, cx));
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    let handle = cx.read_entity(&code, CodeEditor::focus_handle);
    Fixture::type_into(&handle, "hello", cx);
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Form, window, cx));
    assert_eq!(f.draft(cx).body, Body::Form(Vec::new()));
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Text, window, cx));
    assert_eq!(f.draft(cx).body, Body::Text("hello".into()));
    // GraphQL makes the request a GraphQL one.
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::GraphQl, window, cx));
    assert_eq!(f.draft(cx).kind, butter_core::model::RequestKind::GraphQl);
}

#[gpui::test]
fn auth_can_be_switched_typed_and_saved(cx: &mut TestAppContext) {
    use crate::auth_editor::Kind;
    use butter_core::model::Auth;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Auth, cx);
    let (_, auth, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::Bearer, window, cx));
    cx.run_until_parked();
    let token = cx.read_entity(&auth, |a, _| a.field(0));
    let handle = cx.read_entity(&token, gpui::Focusable::focus_handle);
    Fixture::type_into(&handle, "{{token}}", cx);
    assert_eq!(
        f.draft(cx).auth,
        Auth::Bearer {
            token: "{{token}}".into()
        }
    );
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let saved = f.read(HEALTH);
    assert!(
        saved.ends_with("[auth]\ntype = \"bearer\"\ntoken = \"{{token}}\"\n"),
        "{saved}"
    );
    // Back to inherit removes the auth table: inherit is the default.
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::Inherit, window, cx));
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert!(!f.read(HEALTH).contains("[auth]"), "{}", f.read(HEALTH));
}

#[gpui::test]
fn docs_can_be_added_and_saved(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Docs, cx);
    let (_, _, docs) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    docs.update_in(cx, DocsEditor::toggle_editing);
    cx.run_until_parked();
    // Editing focuses the text: type straight away.
    cx.simulate_input("# Health\n\nAlways **200**.");
    cx.run_until_parked();
    assert_eq!(
        f.draft(cx).docs.as_deref(),
        Some("# Health\n\nAlways **200**.")
    );
    docs.update_in(cx, DocsEditor::toggle_editing);
    cx.run_until_parked();
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert!(
        f.read(HEALTH)
            .contains("docs = '''\n# Health\n\nAlways **200**.\n'''"),
        "{}",
        f.read(HEALTH)
    );
}

#[gpui::test]
fn the_bracket_beside_the_caret_and_its_match_are_framed(cx: &mut TestAppContext) {
    use crate::body_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Body, cx);
    let (body, _, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Json, window, cx));
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    let handle = cx.read_entity(&code, CodeEditor::focus_handle);
    // The editor closes the brace itself; the caret sits between the two.
    Fixture::type_into(&handle, "{", cx);
    assert_eq!(cx.read_entity(&code, CodeEditor::text), "{}");
    // The bracket at the caret comes first, then its match.
    assert_eq!(cx.read_entity(&code, |c, _| c.framed()), Some((1, 0)));
    cx.simulate_input("\"a\": 1");
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&code, |c, _| c.framed()), Some((7, 0)));
}

// ----- Variables and suggestions -----

use crate::var_input::VarInput;

impl Fixture {
    fn url_var_input(&self, cx: &mut VisualTestContext) -> Entity<VarInput> {
        let view = self.view(cx);
        cx.read_entity(&view, |v, _| v.url_field())
    }

    fn menu(field: &Entity<VarInput>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.read_entity(field, |v, _| v.menu_labels())
    }
}

#[gpui::test]
fn braces_in_the_url_offer_the_variables_in_scope(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.type_in_url("&size={{pag", cx);
    let field = f.url_var_input(cx);
    assert_eq!(Fixture::menu(&field, cx), ["pageSize"]);
    // Enter takes the entry and closes the braces.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(Fixture::menu(&field, cx), Vec::<String>::new());
    assert_eq!(
        f.draft(cx).url,
        "{{baseUrl}}/orders?status=open&size={{pageSize}}"
    );
    // Typing narrows the list; Escape closes it and leaves the text.
    cx.simulate_input("{{");
    cx.run_until_parked();
    let all = Fixture::menu(&field, cx);
    for name in ["baseUrl", "pageSize", "status", "token", "username"] {
        assert!(all.iter().any(|n| n == name), "{name} missing from {all:?}");
    }
    cx.simulate_input("TOK");
    cx.run_until_parked();
    assert_eq!(Fixture::menu(&field, cx), ["token"]);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(Fixture::menu(&field, cx), Vec::<String>::new());
    assert!(f.draft(cx).url.ends_with("{{TOK"));
}

#[gpui::test]
fn known_variables_are_coloured_and_unknown_ones_underlined(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.type_in_url("&x={{nope}}", cx);
    let input = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.url_input())
    };
    let marks: Vec<(String, bool)> = cx.read_entity(&input, |state, _| {
        let text = state.value();
        state
            .decorations()
            .iter()
            .map(|d| {
                (
                    text[d.range.clone()].to_owned(),
                    d.style.underline.is_some(),
                )
            })
            .collect()
    });
    assert_eq!(
        marks,
        [
            ("{{baseUrl}}".to_owned(), false),
            ("{{nope}}".to_owned(), true)
        ]
    );
}

#[gpui::test]
fn resting_on_a_variable_shows_where_it_is_set(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let field = f.url_var_input(cx);
    let input = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.url_input())
    };
    let at = cx
        .read_entity(&input, |state, _| state.range_to_bounds(&(2..9)))
        .expect("the URL is laid out")
        .center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
    assert_eq!(
        cx.read_entity(&field, |v, _| v.hovered_name().map(str::to_owned)),
        None
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&field, |v, _| v.hovered_name().map(str::to_owned)),
        Some("baseUrl".to_owned())
    );
    // Moving off the variable hides it.
    let off = cx
        .read_entity(&input, |state, _| state.range_to_bounds(&(13..15)))
        .unwrap()
        .center();
    cx.simulate_mouse_move(off, None, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&field, |v, _| v.hovered_name().map(str::to_owned)),
        None
    );
}

#[gpui::test]
fn header_names_and_values_are_suggested(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Headers, cx);
    let table = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.table_for_test(2))
    };
    let row = cx.read_entity(&table, |t, _| t.row_count() - 1);
    let (name, value) = cx.read_entity(&table, |t, _| (t.cell(row, false), t.cell(row, true)));
    let (name_cell, value_cell) = cx.read_entity(&table, |t, _| {
        (t.cell_view(row, false), t.cell_view(row, true))
    });
    let focus = cx.read_entity(&name, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "content-t", cx);
    assert_eq!(Fixture::menu(&name_cell, cx), ["Content-Type"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&name, |s, _| s.value().to_string()),
        "Content-Type"
    );
    // Values follow the name.
    let focus = cx.read_entity(&value, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "json", cx);
    let values = Fixture::menu(&value_cell, cx);
    assert_eq!(values[0], "application/json");
    assert!(values.iter().all(|v| v.contains("json")), "{values:?}");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let headers = f.draft(cx).headers.clone();
    assert_eq!(
        headers.last(),
        Some(&KeyValue::new("Content-Type", "application/json"))
    );
}

#[gpui::test]
fn a_variable_typed_in_the_vars_table_can_be_used_at_once(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Vars, cx);
    let table = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.table_for_test(3))
    };
    let (name, value) = cx.read_entity(&table, |t, _| (t.cell(0, false), t.cell(0, true)));
    let focus = cx.read_entity(&name, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "region", cx);
    let focus = cx.read_entity(&value, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "eu-west", cx);
    f.type_in_url("?r={{reg", cx);
    let field = f.url_var_input(cx);
    assert_eq!(Fixture::menu(&field, cx), ["region"]);
}

#[gpui::test]
fn the_body_editor_completes_variables(cx: &mut TestAppContext) {
    use crate::body_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Body, cx);
    let (body, _, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Json, window, cx));
    cx.run_until_parked();
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    let handle = cx.read_entity(&code, CodeEditor::focus_handle);
    Fixture::type_into(&handle, r#""size": {{pag"#, cx);
    let state = cx.read_entity(&code, |c, _| c.state().clone());
    let items: Vec<String> = cx.read_entity(&state, |s, _| {
        let menu = s.completion_menu_state();
        assert!(menu.open);
        menu.items.iter().map(|i| i.label.clone()).collect()
    });
    assert_eq!(items, ["pageSize"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&code, CodeEditor::text),
        r#""size": {{pageSize}}"#
    );
}

#[gpui::test]
fn focusing_the_url_selects_it_to_type_over(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let view = f.view(cx);
    view.update_in(cx, RequestView::focus_url);
    cx.run_until_parked();
    cx.simulate_input("{{baseUrl}}/health");
    cx.run_until_parked();
    assert_eq!(f.draft(cx).url, "{{baseUrl}}/health");
}

// ----- Sending -----

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::time::Duration;

use crate::response_panel::View;

/// An HTTP server on this machine for tests. Each connection gets the
/// reply for its request, or no reply at all when `reply` gives `None`.
struct TestServer {
    port: u16,
    /// Each request's start line and headers, as received.
    requests: Arc<Mutex<Vec<String>>>,
}

fn serve(reply: impl Fn(&str) -> Option<String> + Send + 'static) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        // Connections that get no reply are kept open here.
        let mut waiting: Vec<TcpStream> = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock().unwrap().push(head.clone());
            match reply(&head) {
                Some(response) => stream.write_all(response.as_bytes()).unwrap(),
                None => waiting.push(stream),
            }
        }
    });
    TestServer { port, requests }
}

fn json_reply(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

impl Fixture {
    /// Replaces the shown request's URL, leaving the caret in it.
    fn set_url(&self, url: &str, cx: &mut VisualTestContext) {
        let view = self.view(cx);
        view.update_in(cx, RequestView::focus_url);
        cx.simulate_input(url);
        cx.run_until_parked();
    }

    /// Waits for the shown request's send to finish.
    fn wait_for_response(&self, cx: &mut VisualTestContext) {
        let view = self.view(cx);
        for _ in 0..500 {
            cx.run_until_parked();
            if !cx.read_entity(&view, |v, _| v.is_sending()) {
                cx.run_until_parked();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no response within 5 seconds");
    }

    fn response(&self, cx: &mut VisualTestContext) -> Entity<crate::response_panel::ResponsePanel> {
        let view = self.view(cx);
        cx.read_entity(&view, |v, _| v.response())
    }

    fn summary(&self, cx: &mut VisualTestContext) -> String {
        let response = self.response(cx);
        cx.read_entity(&response, |r, _| r.summary())
    }

    fn lines(&self, view: View, cx: &mut VisualTestContext) -> Vec<String> {
        let response = self.response(cx);
        cx.read_entity(&response, |r, _| r.lines(view))
    }
}

#[gpui::test]
fn ctrl_enter_sends_and_shows_the_response(cx: &mut TestAppContext) {
    let body = r#"{"token":"t0k","items":[1]}"#;
    let server = serve(move |_| Some(json_reply(body)));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show("auth/login.butter", true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/auth/login", server.port), cx);
    // The caret is in the URL, which would take Ctrl+Enter as its own.
    cx.simulate_keystrokes("ctrl-enter");
    f.wait_for_response(cx);

    assert_eq!(f.summary(cx), format!("200 OK · {} B", body.len()));
    assert_eq!(
        f.lines(View::Pretty, cx),
        [
            "{",
            "  \"token\": \"t0k\",",
            "  \"items\": [",
            "    1",
            "  ]",
            "}"
        ]
    );
    let raw = f.lines(View::Raw, cx);
    assert_eq!(raw[..2], ["Request", "POST /auth/login HTTP/1.1"]);
    // The form body was filled from the chosen environment.
    assert!(
        raw.iter().any(|l| l == "username=ada&password=dev-pass"),
        "{raw:?}"
    );
    assert!(
        f.lines(View::Headers, cx)
            .contains(&"Content-Type: application/json".to_owned())
    );
    // The response's captured value is kept for the next requests.
    assert_eq!(
        cx.read_entity(&f.session, |s, _| s.captured().get("token").cloned()),
        Some("t0k".to_owned())
    );
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}

#[gpui::test]
fn missing_variables_are_listed_with_the_response(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(
        &format!("http://127.0.0.1:{}/health?q={{{{nope}}}}", server.port),
        cx,
    );
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);
    let response = f.response(cx);
    assert_eq!(
        cx.read_entity(&response, |r, _| r.warnings()),
        ["`nope` is not defined"]
    );
    assert!(f.summary(cx).starts_with("200 OK"));
}

#[gpui::test]
fn a_server_that_isn_t_there_is_explained(cx: &mut TestAppContext) {
    // A port that was free a moment ago and has nothing listening now.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{port}/health"), cx);
    cx.simulate_keystrokes("ctrl-enter");
    f.wait_for_response(cx);
    let summary = f.summary(cx);
    assert!(summary.starts_with("Couldn't connect · "), "{summary}");
}

#[gpui::test]
fn a_slow_request_can_be_cancelled(cx: &mut TestAppContext) {
    let server = serve(|_| None);
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    for _ in 0..500 {
        if !server.requests.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.run_until_parked();
    assert_eq!(f.summary(cx), "Sending");
    view.update_in(cx, |v, _, cx| v.cancel(cx));
    cx.run_until_parked();
    assert_eq!(f.summary(cx), "Cancelled");
    assert!(!cx.read_entity(&view, |v, _| v.is_sending()));
}

#[gpui::test]
fn the_chosen_environment_decides_what_is_known(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let input = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.url_input())
    };
    let base_url_underlined = |cx: &mut VisualTestContext| {
        cx.read_entity(&input, |state, _| {
            state.decorations()[0].style.underline.is_some()
        })
    };
    assert!(!base_url_underlined(cx));
    let session = f.session.clone();
    session.update(cx, |s, cx| s.set_environment(None, cx));
    cx.run_until_parked();
    assert!(base_url_underlined(cx));
    session.update(cx, |s, cx| s.set_environment(Some("staging"), cx));
    cx.run_until_parked();
    assert!(!base_url_underlined(cx));
    assert_eq!(
        cx.read_entity(&session, |s, _| s.environment().map(str::to_owned)),
        Some("Staging".to_owned())
    );
}
