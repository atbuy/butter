//! Tabs driven as a person would, in a headless window, with the results
//! checked on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::model::{KeyValue, Method};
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
        let e = cx.new(|cx| Editor::new(collection, s.clone(), mode, cx));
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
        let views: Vec<_> = e
            .tabs
            .iter()
            .map(|t| match &t.view {
                super::TabView::Request(view) => view.read(cx),
                super::TabView::Settings(_)
                | super::TabView::Example(_)
                | super::TabView::History(_)
                | super::TabView::Git(_)
                | super::TabView::GitPanel(_)
                | super::TabView::Spec(_)
                | super::TabView::Mock(_)
                | super::TabView::Runner(_)
                | super::TabView::Agent(_)
                | super::TabView::Together(_) => unreachable!(),
            })
            .collect();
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

/// Presses and lets go of Enter, as a button with the focus needs.
fn press_enter(cx: &mut VisualTestContext) {
    let keystroke = gpui::Keystroke::parse("enter").unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

#[gpui::test]
fn enter_saves_from_the_prompt_unless_another_button_has_the_focus(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read(LIST);
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    // Cancel: nothing is saved or closed.
    f.with_editor(cx, Editor::close_active);
    cx.simulate_keystrokes("shift-tab shift-tab");
    press_enter(cx);
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!((f.tabs(cx).len(), f.dirty(cx)), (1, 1));
    // Don't save.
    f.with_editor(cx, Editor::close_active);
    cx.simulate_keystrokes("shift-tab");
    press_enter(cx);
    assert_eq!(f.tabs(cx), Vec::<String>::new());
    assert_eq!(f.read(LIST), before);
    // Straight away: Save.
    f.show(LIST, true, cx);
    f.type_in_url("&limit=5", cx);
    f.with_editor(cx, Editor::close_active);
    press_enter(cx);
    assert_eq!(f.tabs(cx), Vec::<String>::new());
    assert!(f.read(LIST).contains("limit=5"));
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

/// Writes Health check with a query only in its URL, and shows it.
fn show_health_with_query(f: &Fixture, cx: &mut VisualTestContext) -> String {
    let text = f
        .read(HEALTH)
        .replace("/health\"", "/health?include=db&since=1&dryRun\"");
    fs::write(f.root.join(HEALTH), &text).unwrap();
    f.reload(cx);
    f.show(HEALTH, true, cx);
    text
}

#[gpui::test]
fn adding_a_param_keeps_the_query_written_in_the_url(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let file = show_health_with_query(&f, cx);
    let names: Vec<_> = f.draft(cx).query.into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["include", "since", "dryRun"]);
    assert_eq!(f.dirty(cx), 0, "showing them is not an edit");
    f.type_in_table(0, 3, false, "page", cx);
    f.type_in_table(0, 3, true, "2", cx);
    assert_eq!(
        f.url_field(cx),
        "{{baseUrl}}/health?include=db&since=1&dryRun&page=2"
    );
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert_ne!(f.read(HEALTH), file);
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
    assert_eq!(f.draft(cx).query.len(), 4);
}

#[gpui::test]
fn saving_another_edit_adds_no_params_to_the_file(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let file = show_health_with_query(&f, cx);
    f.with_editor(cx, |e, _, cx| {
        let view = e.active_view().unwrap().clone();
        view.update(cx, |v, cx| v.set_method(Method::Head, cx));
    });
    assert_eq!(f.dirty(cx), 1);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert_eq!(f.read(HEALTH), file.replace("\"GET\"", "\"HEAD\""));
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
    assert_eq!(f.draft(cx).query.len(), 3);
}

#[gpui::test]
fn a_query_changed_on_disk_shows_in_the_params(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let file = show_health_with_query(&f, cx);
    fs::write(f.root.join(HEALTH), file.replace("since=1", "since=2&to=3")).unwrap();
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
    let query = f.draft(cx).query;
    assert_eq!(
        query[1..3],
        [KeyValue::new("since", "2"), KeyValue::new("to", "3")]
    );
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
fn tags_are_typed_beside_the_docs_and_saved(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Docs, cx);
    let input = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.tags_input())
    };
    cx.update(|window, cx| {
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("smoke, Smoke  nightly,");
    cx.run_until_parked();
    assert_eq!(f.draft(cx).tags, ["smoke", "nightly"]);
    assert_eq!(f.dirty(cx), 1);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let text = f.read(HEALTH);
    assert!(text.contains("tags = [\"smoke\", \"nightly\"]\n"), "{text}");
    // What was typed stays as typed.
    assert_eq!(
        cx.read_entity(&input, |i, _| i.value().to_string()),
        "smoke, Smoke  nightly,"
    );
}

#[gpui::test]
fn vim_keys_edit_the_docs_and_q_bang_puts_them_back(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.update(|_, cx| crate::vim_mode::init(true, cx));
    f.show(HEALTH, true, cx);
    f.section(Section::Docs, cx);
    let (_, _, docs) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    docs.update_in(cx, DocsEditor::toggle_editing);
    cx.run_until_parked();
    let code = cx.read_entity(&docs, |d, _| d.editor().unwrap());
    let docs_text = |cx: &mut VisualTestContext| f.draft(cx).docs;
    // Normal mode first: typed letters are commands, not text.
    cx.simulate_keystrokes("x");
    assert_eq!(docs_text(cx), None);
    cx.simulate_keystrokes("i");
    cx.simulate_input("hello world");
    cx.simulate_keystrokes("escape 0 c w");
    cx.simulate_input("Hi");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(docs_text(cx).as_deref(), Some("Hi world"));
    assert!(!cx.read_entity(&code, super::super::code_editor::CodeEditor::is_typing));
    cx.simulate_keystrokes("u");
    assert_eq!(docs_text(cx).as_deref(), Some("hello world"));
    cx.simulate_keystrokes("ctrl-r");
    assert_eq!(docs_text(cx).as_deref(), Some("Hi world"));
    // Control-W deletes a word as it types; the tab stays open.
    cx.simulate_keystrokes("A ctrl-w escape");
    cx.run_until_parked();
    assert_eq!(docs_text(cx).as_deref(), Some("Hi "));
    assert_eq!(f.tabs(cx).len(), 1);
    // `:q!` puts back the saved docs and leaves the editor.
    cx.simulate_keystrokes(": q ! enter");
    cx.run_until_parked();
    assert_eq!(docs_text(cx), None);
    assert_eq!(cx.read_entity(&code, CodeEditor::text), "");
    let focused = cx
        .update(|window, cx| cx.read_entity(&code, |c, cx| c.focus_handle(cx).is_focused(window)));
    assert!(!focused);
}

#[gpui::test]
fn vim_keys_switch_on_and_off_in_open_editors(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.update(|_, cx| crate::vim_mode::init(false, cx));
    f.show(HEALTH, true, cx);
    f.section(Section::Docs, cx);
    let (_, _, docs) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    docs.update_in(cx, DocsEditor::toggle_editing);
    cx.run_until_parked();
    let code = cx.read_entity(&docs, |d, _| d.editor().unwrap());
    let text = |cx: &mut VisualTestContext| cx.read_entity(&code, CodeEditor::text);
    // Off: letters are typed.
    cx.simulate_input("ab");
    assert_eq!(text(cx), "ab");
    // On, in the editor already open: normal mode, so `x` deletes.
    cx.update(|_, cx| crate::vim_mode::set_on(true, cx));
    cx.run_until_parked();
    assert!(!cx.read_entity(&code, super::super::code_editor::CodeEditor::is_typing));
    cx.simulate_keystrokes("0 x");
    cx.run_until_parked();
    assert_eq!(text(cx), "b");
    // Off again, even from normal mode: typing goes in.
    cx.update(|_, cx| crate::vim_mode::set_on(false, cx));
    cx.run_until_parked();
    assert!(cx.read_entity(&code, super::super::code_editor::CodeEditor::is_typing));
    cx.simulate_input("x");
    assert_eq!(text(cx), "xb");
}

#[gpui::test]
fn changing_how_requests_open_keeps_what_matters(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Preview, cx);
    f.show(LIST, true, cx);
    f.show(HEALTH, false, cx);
    assert_eq!(f.tabs(cx), [LIST, "health.butter (preview)"]);
    // Tabs: the preview tab is kept as a tab.
    f.with_editor(cx, |e, _, cx| e.set_mode(TabMode::Tabs, cx));
    assert_eq!(f.tabs(cx), [LIST, HEALTH]);
    // No tabs: only the request shown and those with edits stay.
    f.show(CREATE, true, cx);
    f.show(LIST, true, cx);
    f.set_url("/changed", cx);
    f.show(CREATE, true, cx);
    f.with_editor(cx, |e, _, cx| e.set_mode(TabMode::None, cx));
    assert_eq!(f.tabs(cx), [LIST, CREATE]);
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(CREATE)));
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
fn variables_follow_the_theme(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let input = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.url_input())
    };
    let looks = [
        ("Butter", Appearance::Light),
        ("Butter", Appearance::Dark),
        ("Nord", Appearance::Dark),
    ];
    for (name, appearance) in looks {
        cx.update(|window, cx| {
            assert!(crate::theme::select(name, cx));
            crate::theme::apply(appearance, window, cx);
        });
        cx.run_until_parked();
        let wanted = cx.update(|_, cx| crate::theme::colors(cx).variable);
        let drawn = cx.read_entity(&input, |state, _| state.decorations()[0].style.color);
        assert_eq!(drawn, Some(wanted), "{name} {appearance:?}");
    }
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
fn escape_takes_back_a_url_edit(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let (request, file) = (f.draft(cx), f.read(LIST));
    f.type_in_url("&limit=5", cx);
    assert_eq!(f.dirty(cx), 1);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(f.url_field(cx), request.url);
    assert_eq!(f.draft(cx), request, "the params follow the URL back");
    assert_eq!(f.dirty(cx), 0);
    // An edit made and saved after it holds nothing of the one taken back.
    f.type_in_url("&page=2", cx);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let saved = f.read(LIST);
    assert_ne!(saved, file);
    assert!(saved.contains("/orders?status=open&page=2\""), "{saved}");
    assert!(!saved.contains("limit"), "{saved}");
}

#[gpui::test]
fn escape_takes_back_an_auth_edit(cx: &mut TestAppContext) {
    use crate::auth_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Auth, cx);
    let (_, auth, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::Bearer, window, cx));
    cx.run_until_parked();
    let before = f.draft(cx).auth;
    let token = cx.read_entity(&auth, |a, _| a.field(0));
    let focus = cx.read_entity(&token, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "abc", cx);
    assert_ne!(f.draft(cx).auth, before);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(f.draft(cx).auth, before);
}

#[gpui::test]
fn escape_does_not_open_the_suggestions_again(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Headers, cx);
    let table = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.table_for_test(2))
    };
    table.update_in(cx, |t, window, cx| {
        t.set_pairs(&[KeyValue::new("Content", "")], window, cx);
    });
    cx.run_until_parked();
    let (name, cell) = cx.read_entity(&table, |t, _| (t.cell(0, false), t.cell_view(0, false)));
    let focus = cx.read_entity(&name, gpui::Focusable::focus_handle);
    Fixture::type_into(&focus, "-t", cx);
    let labels = |cx: &mut VisualTestContext| cx.read_entity(&cell, |c, _| c.menu_labels());
    assert_eq!(labels(cx), ["Content-Type"], "typing suggests");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(labels(cx).is_empty(), "the first Escape closes the menu");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&name, |n, _| n.value().to_string()),
        "Content"
    );
    assert!(
        labels(cx).is_empty(),
        "the second restores, and opens nothing"
    );
    cx.simulate_keystrokes("end");
    cx.simulate_input("-");
    cx.run_until_parked();
    assert_ne!(labels(cx), Vec::<String>::new(), "typing on suggests again");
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
fn script_editors_complete_the_api_and_variables(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    f.section(Section::Script, cx);
    let view = f.view(cx);
    let (scripts, tests) = cx.read_entity(&view, |v, _| v.script_editors());
    let menu = |editor: &Entity<CodeEditor>, cx: &mut VisualTestContext| -> Vec<String> {
        let state = cx.read_entity(editor, |c, _| c.state().clone());
        cx.read_entity(&state, |s, _| {
            let menu = s.completion_menu_state();
            if menu.open {
                menu.items.iter().map(|i| i.label.clone()).collect()
            } else {
                Vec::new()
            }
        })
    };

    // The request's members, then a variable's name where one is taken.
    let pre = cx.read_entity(&scripts, |s, _| s.editors()[0].clone());
    let handle = cx.read_entity(&pre, CodeEditor::focus_handle);
    Fixture::type_into(&handle, "req.setH", cx);
    assert_eq!(menu(&pre, cx), ["setHeader", "setHeaders"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("('x', vars.get('pag");
    cx.run_until_parked();
    assert_eq!(menu(&pre, cx), ["pageSize"]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&pre, CodeEditor::text),
        "req.setHeader('x', vars.get('pageSize'))"
    );
    // The response isn't there before the request is sent.
    cx.simulate_keystrokes("end");
    cx.simulate_input("\nre");
    cx.run_until_parked();
    assert_eq!(menu(&pre, cx), ["req"]);

    // expect's chain, in the test script.
    f.section(Section::Tests, cx);
    let test = cx.read_entity(&tests, |t, _| t.editors()[0].clone());
    let handle = cx.read_entity(&test, CodeEditor::focus_handle);
    Fixture::type_into(&handle, "expect(res.status).to.be.abo", cx);
    assert_eq!(menu(&test, cx), ["above"]);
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

use crate::response_panel::{ResponsePanel, View};

/// An HTTP server on this machine for tests. Each connection gets the
/// reply for its request, or no reply at all when `reply` gives `None`.
pub(crate) struct TestServer {
    pub port: u16,
    /// Each request's start line and headers, as received.
    pub requests: Arc<Mutex<Vec<String>>>,
}

pub(crate) fn serve(reply: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static) -> TestServer {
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
                Some(response) => stream.write_all(&response).unwrap(),
                None => waiting.push(stream),
            }
        }
    });
    TestServer { port, requests }
}

pub(crate) fn json_reply(body: &str) -> Vec<u8> {
    reply(
        "200 OK",
        &[("Content-Type", "application/json")],
        body.as_bytes(),
    )
}

fn reply(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut out = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    let _ = write!(
        out,
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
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
        // Generous: other tests start interpreters and servers meanwhile.
        for _ in 0..1500 {
            cx.run_until_parked();
            if !cx.read_entity(&view, |v, _| v.is_sending()) {
                cx.run_until_parked();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no response within 15 seconds");
    }

    fn response(&self, cx: &mut VisualTestContext) -> Entity<ResponsePanel> {
        let view = self.view(cx);
        cx.read_entity(&view, |v, _| v.response())
    }

    fn summary(&self, cx: &mut VisualTestContext) -> String {
        let response = self.response(cx);
        cx.read_entity(&response, |r, _| r.summary())
    }

    fn lines(&self, view: View, cx: &mut VisualTestContext) -> Vec<String> {
        let response = self.response(cx);
        cx.read_entity(&response, |r, cx| r.lines(view, cx))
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
        [
            "{{nope}} has no value in the URL. Add it to an environment or the collection's variables."
        ]
    );
    assert!(f.summary(cx).starts_with("200 OK"));
}

#[gpui::test]
fn dynamic_values_are_sent_and_shown_in_the_timeline(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    f.section(Section::Headers, cx);
    f.type_in_table(2, 0, false, "X-Request-Id", cx);
    f.type_in_table(2, 0, true, "{{$uuid}}", cx);
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);

    let response = f.response(cx);
    let timeline = cx.read_entity(&response, |r, cx| r.lines(View::Timeline, cx));
    let line = timeline
        .iter()
        .find(|l| l.starts_with("$uuid "))
        .unwrap_or_else(|| panic!("{timeline:?}"));
    let id = &line["$uuid ".len()..];
    assert_eq!(id.len(), 36);
    let head = server.requests.lock().unwrap()[0].clone();
    assert!(head.contains(&format!("X-Request-Id: {id}\r\n")), "{head}");
    // The editor keeps the placeholder, for a new value next time.
    assert_eq!(f.draft(cx).headers[0].value, "{{$uuid}}");
}

#[gpui::test]
fn scripts_run_around_a_send_and_what_they_set_is_kept(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(r#"{"id":7}"#)));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    std::fs::write(
        f.root.join("health.pre.js"),
        "req.setHeader(\"X-Trace\", \"from-script\");\nvars.set(\"traced\", true);\n",
    )
    .unwrap();
    std::fs::write(
        f.root.join("health.post.js"),
        "vars.set(\"lastId\", res.body.id);\n",
    )
    .unwrap();
    std::fs::write(
        f.root.join("health.test.js"),
        "test(\"ok\", () => expect(res.status).to.equal(200));\ntest(\"wrong id\", () => expect(res.body.id).to.equal(8));\n",
    )
    .unwrap();
    // As the file watcher would, after the files changed.
    f.reload(cx);
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);

    assert!(f.summary(cx).starts_with("200 OK"));
    let head = server.requests.lock().unwrap()[0].clone();
    assert!(head.contains("X-Trace: from-script\r\n"), "{head}");
    let response = f.response(cx);
    // Failed tests are in the Tests view, not above the response.
    assert_eq!(
        cx.read_entity(&response, |r, _| r.warnings()),
        Vec::<String>::new()
    );
    assert_eq!(
        cx.read_entity(&response, |r, cx| r.lines(View::Tests, cx)),
        ["✓ ok", "✗ wrong id", "  expected 7 to equal 8"]
    );
    // Values scripts set are there for the next send.
    let captured = cx.read_entity(&f.session, |s, _| s.captured().clone());
    assert_eq!(captured.get("lastId").map(String::as_str), Some("7"));
    assert_eq!(captured.get("traced").map(String::as_str), Some("true"));
}

#[gpui::test]
fn assertions_and_scripts_are_edited_saved_and_checked(cx: &mut TestAppContext) {
    use butter_core::assertions::Operator;

    let server = serve(|_| Some(json_reply(r#"{"id":7}"#)));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    let view = f.view(cx);
    let (scripts, tests) = cx.read_entity(&view, |v, _| v.script_editors());

    // Type a post-response script and a test script, unsaved.
    f.section(Section::Script, cx);
    let post = cx.read_entity(&scripts, |s, _| s.editors()[1].clone());
    post.update_in(cx, |e, window, cx| e.go_to_line(1, window, cx));
    cx.simulate_input("console.warn(\"id\", res.body.id);");
    f.section(Section::Tests, cx);
    let test_editor = cx.read_entity(&tests, |t, _| t.editors()[0].clone());
    test_editor.update_in(cx, |e, window, cx| e.go_to_line(1, window, cx));
    cx.simulate_input("test(\"has id\", () => expect(res.body.id).to.equal(7));");
    cx.run_until_parked();

    // Two assertions: the status, and an id that is wrong on purpose.
    let table = cx.read_entity(&tests, |t, _| t.table().unwrap());
    let type_cell = |row: usize, value: bool, text: &str, cx: &mut VisualTestContext| {
        let input = cx.read_entity(&table, |t, _| t.cell(row, value));
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.simulate_input(text);
        cx.run_until_parked();
    };
    type_cell(0, false, "res.status", cx);
    type_cell(0, true, "200", cx);
    type_cell(1, false, "res.body.id", cx);
    table.update_in(cx, |t, window, cx| {
        t.set_operator(1, Operator::Gt, window, cx);
    });
    type_cell(1, true, "9", cx);
    let draft = f.draft(cx);
    assert_eq!(
        draft.assertions,
        [
            KeyValue::new("res.status", "eq 200"),
            KeyValue::new("res.body.id", "gt 9"),
        ]
    );
    assert_eq!(
        draft.script_post_response.as_deref(),
        Some("console.warn(\"id\", res.body.id);")
    );

    // A send runs what is typed, saved or not.
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);
    let response = f.response(cx);
    assert_eq!(
        cx.read_entity(&response, |r, cx| r.lines(View::Tests, cx)),
        [
            "✓ res.status eq 200",
            "✗ res.body.id gt 9",
            "  expected 7 to be greater than 9",
            "✓ has id",
        ]
    );
    let timeline = cx.read_entity(&response, |r, cx| r.lines(View::Timeline, cx));
    assert_eq!(timeline.last().map(String::as_str), Some("id 7"));

    // Saving writes the scripts beside the request and the assertions in it.
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    cx.run_until_parked();
    assert_eq!(
        fs::read_to_string(f.root.join("health.post.js")).unwrap(),
        "console.warn(\"id\", res.body.id);"
    );
    assert!(f.root.join("health.test.js").exists());
    let saved = f.read(HEALTH);
    assert!(
        saved.contains("{ check = \"res.body.id\", expect = \"gt 9\" }"),
        "{saved}"
    );

    // The failed assertion's link shows its row in the Tests section.
    f.section(Section::Script, cx);
    let location = butter_core::script::Location {
        file: PathBuf::from(HEALTH),
        line: saved
            .lines()
            .position(|l| l.contains("res.body.id"))
            .map(|i| u32::try_from(i + 1).unwrap())
            .unwrap(),
    };
    response.update(cx, |_, cx| {
        cx.emit(crate::response_panel::ResponsePanelEvent::GoTo(location));
    });
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&view, |v, _| v.section()), Section::Tests);
    let value = cx.read_entity(&table, |t, _| t.cell(1, true));
    let focused = cx.update(|window, cx| value.focus_handle(cx).is_focused(window));
    assert!(focused);
}

#[gpui::test]
fn python_scripts_are_written_beside_the_request_and_run_once_allowed(cx: &mut TestAppContext) {
    if butter_core::python::system_python().is_none() {
        return;
    }
    let server = serve(|_| Some(json_reply(r#"{"id":7}"#)));
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    let view = f.view(cx);
    let (scripts, tests) = cx.read_entity(&view, |v, _| v.script_editors());

    // Python is a switch away from JavaScript, in both sections.
    f.section(Section::Script, cx);
    scripts.update(cx, |s, cx| s.show_python(true, cx));
    let post = cx.read_entity(&scripts, |s, _| s.editors()[3].clone());
    post.update_in(cx, |e, window, cx| e.go_to_line(1, window, cx));
    cx.simulate_input("console.log('py', res('id'))");
    f.section(Section::Tests, cx);
    tests.update_in(cx, |t, window, cx| t.go_to_line(true, 1, window, cx));
    cx.run_until_parked();
    let test_editor = cx.read_entity(&tests, |t, _| t.editors()[1].clone());
    test_editor.update_in(cx, |e, window, cx| e.go_to_line(1, window, cx));
    cx.simulate_input("test('py id', lambda: expect(res('id')).to.equal(7))");
    cx.run_until_parked();
    let draft = f.draft(cx);
    assert_eq!(
        draft.python.post_response.as_deref(),
        Some("console.log('py', res('id'))")
    );
    assert_eq!(draft.script_post_response, None);
    assert!(draft.python.tests.is_some());

    // Until the collection's Python scripts are allowed, sends ask first.
    let asks = cx.read_entity(&f.session, |s, _| {
        s.asks_about_python(Path::new(HEALTH), &draft)
    });
    assert!(asks);
    f.session.update(cx, |s, cx| {
        s.set_python_choice(Some(butter_core::python::Choice::System), cx)
            .unwrap();
        s.set_python_answer(Some(true), cx).unwrap();
    });
    let asks = cx.read_entity(&f.session, |s, _| {
        s.asks_about_python(Path::new(HEALTH), &draft)
    });
    assert!(!asks);

    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);
    let response = f.response(cx);
    assert_eq!(
        cx.read_entity(&response, |r, cx| r.lines(View::Tests, cx)),
        ["✓ py id"]
    );
    let timeline = cx.read_entity(&response, |r, cx| r.lines(View::Timeline, cx));
    assert_eq!(timeline.last().map(String::as_str), Some("py 7"));

    // Saving writes them beside the request.
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    cx.run_until_parked();
    assert_eq!(
        fs::read_to_string(f.root.join("health.post.py")).unwrap(),
        "console.log('py', res('id'))"
    );
    assert!(f.root.join("health.test.py").exists());
    assert!(!f.root.join("health.post.js").exists());
}

#[gpui::test]
fn a_failed_pre_request_script_stops_the_send(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    std::fs::write(
        f.root.join("health.pre.js"),
        "// sign the request\nthrow new Error(\"no key\");\n",
    )
    .unwrap();
    f.reload(cx);
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);

    let summary = f.summary(cx);
    assert!(
        summary.starts_with("Not sent · The pre-request script failed: health.pre.js:2: "),
        "{summary}"
    );
    assert!(summary.contains("no key"), "{summary}");
    assert!(server.requests.lock().unwrap().is_empty());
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
    // The sending bar waits a moment, so a quick send doesn't flash it.
    assert!(!cx.read_entity(&view, |v, _| v.shows_sending_bar()));
    cx.executor()
        .advance_clock(crate::ui::motion::SENDING_DELAY);
    cx.run_until_parked();
    assert!(cx.read_entity(&view, |v, _| v.shows_sending_bar()));
    view.update_in(cx, |v, _, cx| v.cancel(cx));
    cx.run_until_parked();
    assert_eq!(f.summary(cx), "Canceled");
    assert!(!cx.read_entity(&view, |v, _| v.is_sending()));
    assert!(!cx.read_entity(&view, |v, _| v.shows_sending_bar()));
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

// ----- The response viewer -----

use crate::doc_view::DocView;
use gpui::MouseButton;

const ORDERS: &str = r#"{"orders":[{"id":1,"status":"open","items":[{"sku":"A"}]},{"id":2,"status":"shipped","items":[]}],"next":"open-2"}"#;

impl Fixture {
    /// Sends `health` to a server that answers with `answer`.
    fn send_to(
        &self,
        answer: impl Fn(&str) -> Option<Vec<u8>> + Send + 'static,
        path: &str,
        cx: &mut VisualTestContext,
    ) -> TestServer {
        let server = serve(answer);
        self.show(HEALTH, true, cx);
        self.set_url(&format!("http://127.0.0.1:{}{path}", server.port), cx);
        let view = self.view(cx);
        view.update_in(cx, |v, _, cx| v.send(cx));
        self.wait_for_response(cx);
        server
    }

    fn text_view(&self, view: View, cx: &mut VisualTestContext) -> Entity<DocView> {
        let response = self.response(cx);
        response.update_in(cx, |r, _, cx| r.show(view, cx));
        cx.run_until_parked();
        cx.read_entity(&response, |r, _| r.text_view())
            .expect("a text view")
    }
}

fn page_reply(kind: &str, body: &[u8]) -> Vec<u8> {
    let mut reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    reply.extend_from_slice(body);
    reply
}

#[gpui::test]
fn a_response_is_shown_in_the_format_chosen(cx: &mut TestAppContext) {
    use crate::response_text::Format;
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let page = "<title>Oops</title><h1>Not found</h1><p>No such <b>order</b>.</p>";
    let _server = f.send_to(
        move |_| Some(page_reply("text/html", page.as_bytes())),
        "/page",
        cx,
    );
    let response = f.response(cx);
    let lines =
        |cx: &mut VisualTestContext| cx.read(|cx| response.read(cx).lines(View::Pretty, cx));
    let choose = |format, cx: &mut VisualTestContext| {
        response.update(cx, |r, cx| r.choose_format(format, cx));
        cx.run_until_parked();
    };
    // Auto shows the source.
    assert_eq!(lines(cx), [page]);
    assert!(cx.debug_bounds("open-in-browser").is_some());

    // The menu has every format; the preview is the fifth.
    let menu = cx.debug_bounds("response-format").expect("the format menu");
    cx.simulate_click(menu.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("down down down down down enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&response, |r, _| (r.format(), r.preview_html())),
        (
            Format::Preview,
            Some("<h1>Not found</h1><p>No such <b>order</b>.</p>".to_owned())
        )
    );
    assert!(!cx.read_entity(&response, |r, _| r.can_find()));
    // Copy gives the page's source.
    assert_eq!(cx.read(|cx| response.read(cx).copy_text(cx)).unwrap(), page);

    choose(Format::Hex, cx);
    assert!(lines(cx)[0].starts_with("00000000  3c 74 69 74 6c 65 3e 4f"));
    choose(Format::Json, cx);
    assert_eq!(lines(cx), [page]);
    choose(Format::Text, cx);
    assert_eq!(lines(cx), [page]);
    choose(Format::Json, cx);

    // It stays with the request, not with its tab.
    let path = std::path::PathBuf::from(HEALTH);
    let kept = f.session.clone();
    assert_eq!(
        cx.read_entity(&kept, |s, _| s.response_format(&path)),
        Format::Json
    );
    kept.update(cx, |s, cx| {
        s.request_moved(&path, Some(std::path::Path::new("moved.butter")), cx);
        assert_eq!(s.response_format(&path), Format::Auto);
        let moved = std::path::Path::new("moved.butter");
        assert_eq!(s.response_format(moved), Format::Json);
    });
}

#[gpui::test]
fn binary_data_is_shown_in_hexadecimal(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let reply = |_: &str| Some(page_reply("application/octet-stream", &[0, 1, 0xff, b'A']));
    let _server = f.send_to(reply, "/file", cx);
    let response = f.response(cx);
    assert_eq!(
        cx.read(|cx| response.read(cx).lines(View::Pretty, cx)),
        ["00000000  00 01 ff 41                                       ...A"]
    );
}

#[gpui::test]
fn the_body_can_be_searched(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let _server = f.send_to(|_| Some(json_reply(ORDERS)), "/orders", cx);
    let doc = f.text_view(View::Pretty, cx);
    doc.update_in(cx, |d, window, cx| window.focus(&d.focus_handle(cx), cx));
    cx.simulate_keystrokes("ctrl-f");
    cx.simulate_input("OPEN");
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| cx.read_entity(&doc, |d, _| d.find_state());
    // Once as a status and once in "open-2", case ignored.
    assert_eq!(state(cx), Some((2, Some(0))));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(state(cx), Some((2, Some(1))));
    // Past the last match it goes round to the first, and back.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(state(cx), Some((2, Some(0))));
    cx.simulate_keystrokes("shift-enter");
    cx.run_until_parked();
    assert_eq!(state(cx), Some((2, Some(1))));
    cx.simulate_input("x");
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&doc, |d, _| d.find_state()), Some((0, None)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&doc, |d, _| d.find_state()), None);
}

#[gpui::test]
fn json_folds_and_search_opens_what_hides_a_match(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let _server = f.send_to(|_| Some(json_reply(ORDERS)), "/orders", cx);
    let doc = f.text_view(View::Pretty, cx);
    let all = cx.read_entity(&doc, |d, _| d.shown_lines().len());
    // Line 1 opens the "orders" array, which runs to line 19.
    let line = |ix: usize, cx: &mut VisualTestContext| {
        cx.read_entity(&doc, |d, _| d.doc().line(ix).to_owned())
    };
    assert_eq!(line(1, cx), "  \"orders\": [");
    doc.update(cx, |d, cx| d.toggle_fold(1, cx));
    let shown = cx.read_entity(&doc, |d, _| d.shown_lines());
    assert_eq!(&shown[..3], [0, 1, all - 2]);
    // Clicking the arrow in the gutter opens it again.
    let at = cx.read_entity(&doc, |d, _| d.point_at(1, 0));
    cx.simulate_click(
        gpui::point(at.x - px(8.0), at.y),
        gpui::Modifiers::default(),
    );
    assert_eq!(cx.read_entity(&doc, |d, _| d.shown_lines().len()), all);
    // A match inside a folded array is shown by unfolding it.
    doc.update(cx, |d, cx| d.toggle_fold(1, cx));
    doc.update_in(cx, |d, window, cx| {
        d.open_find(&crate::actions::FindInText, window, cx);
    });
    cx.simulate_input("shipped");
    cx.run_until_parked();
    assert_eq!(cx.read_entity(&doc, |d, _| d.shown_lines().len()), all);
}

#[gpui::test]
fn text_is_selected_with_the_mouse_and_copied(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let _server = f.send_to(|_| Some(json_reply(ORDERS)), "/orders", cx);
    let doc = f.text_view(View::Pretty, cx);
    // Line 3 is `      "id": 1,`: drag across `"id"`.
    assert_eq!(
        cx.read_entity(&doc, |d, _| d.doc().line(3).to_owned()),
        "      \"id\": 1,"
    );
    let from = cx.read_entity(&doc, |d, _| d.point_at(3, 6));
    let to = cx.read_entity(&doc, |d, _| d.point_at(3, 10));
    cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(
        cx.read_entity(&doc, |d, _| d.selected_text().to_owned()),
        "\"id\""
    );
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some("\"id\"".to_owned())
    );
    // A double click takes the whole word: line 7 is `          "sku": "A"`.
    let on = cx.read_entity(&doc, |d, _| d.point_at(7, 18));
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: on,
        modifiers: gpui::Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(on, MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(
        cx.read_entity(&doc, |d, _| d.selected_text().to_owned()),
        "A"
    );
    // Ctrl+A takes everything.
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(
        copied.starts_with("{\n  \"orders\": [") && copied.ends_with('}'),
        "{copied}"
    );
}

#[gpui::test]
fn copy_takes_the_whole_body_of_the_tab(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let long = format!(r#"{{"blob":"{}"}}"#, "x".repeat(12_000));
    let body = long.clone();
    let _server = f.send_to(move |_| Some(json_reply(&body)), "/blob", cx);
    let response = f.response(cx);
    let copied = cx.read_entity(&response, ResponsePanel::copy_text).unwrap();
    // Not cut where the screen cuts long lines.
    assert_eq!(
        copied,
        format!("{{\n  \"blob\": \"{}\"\n}}", "x".repeat(12_000))
    );
    response.update_in(cx, |r, _, cx| r.show(View::Headers, cx));
    let headers = cx.read_entity(&response, ResponsePanel::copy_text).unwrap();
    assert!(
        headers.starts_with("Content-Type: application/json\n"),
        "{headers}"
    );
}

#[gpui::test]
fn redirects_cookies_and_timing_are_shown(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let server = f.send_to(
        |head| {
            Some(if head.starts_with("GET /start") {
                reply(
                    "302 Found",
                    &[("Location", "/end"), ("Set-Cookie", "visited=1; Path=/")],
                    b"",
                )
            } else {
                reply(
                    "200 OK",
                    &[
                        ("Content-Type", "text/plain"),
                        ("Set-Cookie", "sid=abc; Path=/; HttpOnly"),
                    ],
                    b"done",
                )
            })
        },
        "/start",
        cx,
    );
    let response = f.response(cx);
    assert_eq!(
        cx.read_entity(&response, |r, _| r.cookie_names()),
        ["visited=1", "sid=abc"]
    );
    let base = format!("http://127.0.0.1:{}", server.port);
    let timeline = f.lines(View::Timeline, cx);
    assert_eq!(
        timeline[..2],
        [
            format!("GET {base}/start 302"),
            format!("GET {base}/end 200")
        ]
    );
    let phases: Vec<&str> = timeline[2..]
        .iter()
        .map(|l| l.rsplitn(3, ' ').nth(2).unwrap_or(l))
        .collect();
    assert_eq!(
        phases,
        [
            "DNS lookup",
            "Connect",
            "TLS handshake",
            "Send",
            "Wait",
            "Download"
        ]
    );
}

// The smallest PNG: one transparent pixel.
const PIXEL: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

#[gpui::test]
fn pictures_are_shown_and_html_is_coloured(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    cx.executor().allow_parking();
    let server = f.send_to(
        |head| {
            Some(if head.starts_with("GET /logo") {
                reply("200 OK", &[("Content-Type", "image/png")], PIXEL)
            } else {
                reply(
                    "200 OK",
                    &[("Content-Type", "text/html; charset=utf-8")],
                    b"<!doctype html>\n<p class=\"x\">Hi</p>",
                )
            })
        },
        "/logo.png",
        cx,
    );
    let response = f.response(cx);
    assert!(cx.read_entity(&response, |r, _| r.has_image()));

    f.set_url(&format!("http://127.0.0.1:{}/page", server.port), cx);
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);
    let response = f.response(cx);
    assert!(!cx.read_entity(&response, |r, _| r.has_image()));
    let doc = f.text_view(View::Pretty, cx);
    let spans = cx.read_entity(&doc, |d, _| d.doc().spans(1));
    let names: Vec<&str> = spans.iter().map(|(_, n)| *n).collect();
    assert_eq!(names, ["tag", "attribute", "string", "tag", "tag", "tag"]);
}

// ----- Folder and collection settings -----

impl Fixture {
    fn open_settings(&self, dir: &str, cx: &mut VisualTestContext) {
        self.with_editor(cx, |e, window, cx| {
            e.open_settings(Path::new(dir), window, cx);
        });
    }

    fn settings(&self, cx: &mut VisualTestContext) -> Entity<crate::settings_view::SettingsView> {
        cx.read_entity(&self.editor, |e, _| {
            e.active_settings().expect("no settings shown").clone()
        })
    }

    /// Types `text` at the end of a cell of the shown settings. Tables: 0
    /// headers, 1 vars before, 2 vars after.
    fn type_in_settings(
        &self,
        table: usize,
        row: usize,
        value: bool,
        text: &str,
        cx: &mut VisualTestContext,
    ) {
        let settings = self.settings(cx);
        let input = cx.read_entity(&settings, |s, cx| s.table(table).read(cx).cell(row, value));
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("end");
        cx.simulate_input(text);
        cx.run_until_parked();
    }
}

#[gpui::test]
fn collection_settings_save_as_single_lines(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read("collection.butter");
    f.open_settings("", cx);
    assert_eq!(f.tabs(cx), ["collection.butter"]);
    f.type_in_settings(0, 0, true, "; q=0.9", cx);
    assert_eq!(f.dirty(cx), 1);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert_eq!(f.dirty(cx), 0);
    assert_eq!(
        f.read("collection.butter"),
        before.replace("\"application/json\"", "\"application/json; q=0.9\"")
    );
    // The reload that the save causes changes nothing.
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
}

#[gpui::test]
fn a_folder_gets_a_settings_file_when_first_saved(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let file = "orders/fulfilment/folder.butter";
    assert!(!f.root.join(file).exists());
    f.open_settings("orders/fulfilment", cx);
    assert_eq!(f.tabs(cx), [file]);
    // Nothing is written by just looking.
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    assert!(!f.root.join(file).exists());
    f.type_in_settings(0, 0, false, "X-Step", cx);
    f.type_in_settings(0, 0, true, "ship", cx);
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let text = f.read(file);
    assert!(text.contains("name = \"fulfilment\""), "{text}");
    assert!(
        text.contains("{ name = \"X-Step\", value = \"ship\" }"),
        "{text}"
    );
    f.reload(cx);
    assert_eq!(f.dirty(cx), 0);
    let collection = Collection::open(&f.root).unwrap();
    let Some(butter_core::collection::Node::Folder(folder)) =
        collection.find(Path::new("orders/fulfilment"))
    else {
        panic!("the folder is gone");
    };
    assert_eq!(folder.defaults.headers.len(), 1);
    assert_eq!(folder.defaults.auth, butter_core::model::Auth::Inherit);
}

#[gpui::test]
fn settings_follow_the_disk_and_renames(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.open_settings("orders", cx);
    let shown = cx.read_entity(&f.editor, Editor::shown_in_tree);
    assert_eq!(shown.as_deref(), Some(Path::new("orders")));
    // Changed on disk without edits: shown as it now is.
    let file = f.root.join("orders/folder.butter");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("\"orders\" }", "\"sales\" }")).unwrap();
    f.reload(cx);
    let settings = f.settings(cx);
    let value = cx.read_entity(&settings, |s, _| s.draft().headers[0].value.clone());
    assert_eq!(value, "sales");
    assert_eq!(f.dirty(cx), 0);
    // With edits: the person chooses.
    f.type_in_settings(0, 0, true, "-eu", cx);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("\"sales\" }", "\"billing\" }")).unwrap();
    f.reload(cx);
    assert!(cx.read_entity(&settings, |s, _| s.has_conflict()));
    // A renamed folder takes its settings tab along.
    f.with_editor(cx, |e, _, cx| {
        e.moved(Path::new("orders"), Path::new("sales"), cx);
    });
    assert_eq!(f.tabs(cx), ["sales/folder.butter"]);
}

#[gpui::test]
fn folder_variables_are_known_as_edited(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    f.open_settings("orders", cx);
    let settings = f.settings(cx);
    let scope = cx.read_entity(&settings, |s, _| s.scope());
    let sources = |name: &str, cx: &mut VisualTestContext| -> Vec<String> {
        cx.read_entity(&scope, |s, _| {
            s.definitions(name)
                .into_iter()
                .map(|d| d.source.to_string())
                .collect()
        })
    };
    assert_eq!(sources("pageSize", cx), ["Folder Orders", "Collection"]);
    settings.update(cx, |s, cx| {
        s.show_section(crate::settings_view::Section::Vars, cx);
    });
    // Row 2 is the blank row of the variables before the request.
    f.type_in_settings(1, 2, false, "region", cx);
    assert_eq!(sources("region", cx), ["Folder Orders"]);
}

#[gpui::test]
fn closing_edited_settings_asks_first(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    let before = f.read("orders/folder.butter");
    f.open_settings("orders", cx);
    f.type_in_settings(0, 0, true, "-eu", cx);
    f.with_editor(cx, Editor::close_active);
    assert_eq!(
        f.tabs(cx),
        ["orders/folder.butter"],
        "closed without asking"
    );
    let discard = cx.debug_bounds("discard").map(|b| b.center());
    cx.simulate_click(
        discard.expect("no Don't save button"),
        gpui::Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(f.tabs(cx), Vec::<String>::new());
    assert_eq!(f.read("orders/folder.butter"), before);
    // Ctrl+Shift+T brings settings back like a request.
    f.with_editor(cx, Editor::reopen_closed);
    assert_eq!(f.tabs(cx), ["orders/folder.butter"]);
}

#[gpui::test]
fn aws_signature_fields_are_typed_and_saved(cx: &mut TestAppContext) {
    use crate::auth_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Auth, cx);
    let (_, auth, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::AwsV4, window, cx));
    cx.run_until_parked();
    for (field, text) in [
        (0, "AKID"),
        (1, "{{awsSecret}}"),
        (3, "eu-west-1"),
        (4, "sqs"),
    ] {
        let input = cx.read_entity(&auth, |a, _| a.field(field));
        let handle = cx.read_entity(&input, gpui::Focusable::focus_handle);
        Fixture::type_into(&handle, text, cx);
    }
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let saved = f.read(HEALTH);
    let table = &saved[saved.find("[auth]").expect("no auth saved")..];
    assert!(table.contains("type = \"aws_v4\""), "{saved}");
    for line in [
        "access_key_id = \"AKID\"",
        "secret_access_key = \"{{awsSecret}}\"",
        "region = \"eu-west-1\"",
        "service = \"sqs\"",
    ] {
        assert!(table.contains(line), "{line} missing in\n{saved}");
    }
}

#[gpui::test]
fn digest_auth_is_answered_and_the_challenge_shown(cx: &mut TestAppContext) {
    use crate::auth_editor::Kind;
    let server = serve(|head| {
        Some(if head.contains("Authorization: Digest ") {
            json_reply(r#"{"ok":true}"#)
        } else {
            reply(
                "401 Unauthorized",
                &[(
                    "WWW-Authenticate",
                    r#"Digest realm="shop", qop="auth", nonce="n""#,
                )],
                b"",
            )
        })
    });
    let (f, cx) = open(TabMode::Tabs, cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    f.show(HEALTH, true, cx);
    f.set_url(&format!("http://127.0.0.1:{}/health", server.port), cx);
    f.section(Section::Auth, cx);
    let (_, auth, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::Digest, window, cx));
    cx.run_until_parked();
    for (field, text) in [(0, "ada"), (1, "s3cret")] {
        let input = cx.read_entity(&auth, |a, _| a.field(field));
        let handle = cx.read_entity(&input, gpui::Focusable::focus_handle);
        Fixture::type_into(&handle, text, cx);
    }
    let view = f.view(cx);
    view.update_in(cx, |v, _, cx| v.send(cx));
    f.wait_for_response(cx);
    assert!(f.summary(cx).starts_with("200 OK"), "{}", f.summary(cx));
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(!requests[1].contains("s3cret"));
    let url = format!("http://127.0.0.1:{}/health", server.port);
    let timeline = f.lines(View::Timeline, cx);
    assert_eq!(
        timeline[..2],
        [format!("GET {url} 401"), format!("GET {url} 200")]
    );
    // What auth added shows with the headers the request was sent with.
    let headers = f.lines(View::Headers, cx);
    let request = headers.iter().position(|l| l == "Request").unwrap();
    assert!(
        headers[request..]
            .iter()
            .any(|l| l.starts_with("Authorization: Digest username=\"ada\", realm=\"shop\"")),
        "{headers:?}"
    );
}

#[gpui::test]
fn ntlm_fields_are_typed_and_saved(cx: &mut TestAppContext) {
    use crate::auth_editor::Kind;
    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(HEALTH, true, cx);
    f.section(Section::Auth, cx);
    let (_, auth, _) = {
        let view = f.view(cx);
        cx.read_entity(&view, |v, _| v.editors())
    };
    auth.update_in(cx, |a, window, cx| a.set_kind(Kind::Ntlm, window, cx));
    cx.run_until_parked();
    for (field, text) in [(0, "ada"), (1, "{{ntlmPassword}}"), (2, "CORP")] {
        let input = cx.read_entity(&auth, |a, _| a.field(field));
        let handle = cx.read_entity(&input, gpui::Focusable::focus_handle);
        Fixture::type_into(&handle, text, cx);
    }
    f.with_editor(cx, |e, _, cx| e.save_active(cx));
    let saved = f.read(HEALTH);
    assert!(
        saved.ends_with(
            "[auth]\ntype = \"ntlm\"\nusername = \"ada\"\npassword = \"{{ntlmPassword}}\"\ndomain = \"CORP\"\n"
        ),
        "{saved}"
    );
}

#[gpui::test]
fn the_collection_lists_its_certificates_and_they_can_be_removed(cx: &mut TestAppContext) {
    use butter_core::http::ServerCertificate;
    use butter_core::local::LocalSettings;

    let (f, cx) = open(TabMode::Tabs, cx);
    // Folders have no certificates of their own.
    f.open_settings("orders", cx);
    let folder = f.settings(cx);
    assert!(cx.read_entity(&folder, |s, _| s.certificates().is_none()));

    let server = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let authority = rcgen::generate_simple_self_signed(vec!["ca.test".to_owned()]).unwrap();
    fs::create_dir_all(f.root.join("certs")).unwrap();
    fs::write(f.root.join("certs/ca.pem"), authority.cert.pem()).unwrap();
    fs::write(f.root.join("notes.txt"), "not a certificate").unwrap();
    let client = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/client-certificates/client.p12");
    let secrets = std::sync::Arc::new(butter_core::secrets::MemoryStore::new());
    {
        use butter_core::secrets::SecretStore as _;
        secrets
            .set(
                butter_core::local::CLIENT_CERTIFICATE_SECRETS,
                "*.shop.test",
                "butter",
            )
            .unwrap();
    }
    let root = f.root.clone();
    cx.update(|_, cx| {
        f.session.update(cx, |session, cx| {
            session.use_secret_store(secrets.clone());
            session
                .change_local(
                    |local| {
                        local.set_client_certificate(&root, "*.shop.test", &client, None);
                        local.trust_certificate(&ServerCertificate {
                            authority: "localhost:8443".into(),
                            der: server.cert.der().to_vec(),
                        });
                        local.set_skip_certificate_checks("staging.test:443", true);
                    },
                    cx,
                )
                .unwrap();
        });
    });
    f.open_settings("", cx);
    let settings = f.settings(cx);
    settings.update(cx, |s, cx| {
        s.show_section(crate::settings_view::Section::Certificates, cx);
    });
    cx.run_until_parked();
    let view = cx.read_entity(&settings, |s, _| s.certificates().unwrap());
    assert_eq!(cx.read_entity(&view, |v, _| v.count()), 3);
    // The client certificate is read with its password from the store.
    for _ in 0..200 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| v.client_name(0)).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(
        cx.read_entity(&view, |v, _| v.client_name(0)),
        Some("Test Client".to_owned())
    );
    assert!(cx.debug_bounds("trusted-0").is_some());
    assert!(cx.debug_bounds("skipped-0").is_some());
    assert!(cx.debug_bounds("authority-0").is_none());

    // A certificate file is added; a file that isn't one is refused.
    let paths = [f.root.join("certs/ca.pem"), f.root.join("notes.txt")];
    cx.update(|_, cx| view.update(cx, |v, cx| v.add_paths(&paths, cx)));
    cx.run_until_parked();
    let local = LocalSettings::load(&f.root).unwrap();
    assert_eq!(local.ca_files(), ["certs/ca.pem"]);
    assert!(cx.debug_bounds("authority-0").is_some());

    // Removing is one click, saved at once.
    for remove in ["client-0-remove", "trusted-0-remove", "skipped-0-remove"] {
        let remove = cx.debug_bounds(remove).unwrap().center();
        cx.simulate_click(remove, gpui::Modifiers::none());
        cx.run_until_parked();
    }
    let local = LocalSettings::load(&f.root).unwrap();
    assert_eq!(local.trusted_certificates().len(), 0);
    assert_eq!(local.skip_certificate_checks(), Vec::<String>::new());
    assert_eq!(local.client_certificates().len(), 0);
    assert_eq!(cx.read_entity(&view, |v, _| v.count()), 1);
    // Its password goes with it.
    for _ in 0..100 {
        cx.run_until_parked();
        let left = {
            use butter_core::secrets::SecretStore as _;
            secrets
                .get(
                    butter_core::local::CLIENT_CERTIFICATE_SECRETS,
                    "*.shop.test",
                )
                .unwrap()
        };
        if left.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the password was kept");
}

#[gpui::test]
fn the_collection_keeps_its_proxy_on_this_computer(cx: &mut TestAppContext) {
    use butter_core::local::{LocalSettings, PROXY_PASSWORD, PROXY_SECRETS, ProxyMode};
    use butter_core::secrets::SecretStore as _;

    let (f, cx) = open(TabMode::Tabs, cx);
    // Folders have no proxy of their own.
    f.open_settings("orders", cx);
    let folder = f.settings(cx);
    assert!(cx.read_entity(&folder, |s, _| s.proxy().is_none()));

    let secrets = Arc::new(butter_core::secrets::MemoryStore::new());
    cx.update(|_, cx| {
        f.session
            .update(cx, |session, _| session.use_secret_store(secrets.clone()));
    });
    f.open_settings("", cx);
    let settings = f.settings(cx);
    settings.update(cx, |s, cx| {
        s.show_section(crate::settings_view::Section::Proxy, cx);
    });
    cx.run_until_parked();
    let view = cx.read_entity(&settings, |s, _| s.proxy().unwrap());
    let saved = || LocalSettings::load(&f.root).unwrap().proxy().clone();
    assert_eq!(saved().mode, ProxyMode::System);

    // A choice is kept at once.
    view.update(cx, |v, cx| v.set_mode(ProxyMode::Off, cx));
    assert_eq!(saved().mode, ProxyMode::Off);

    // "Custom proxy" waits for an address that works.
    view.update(cx, |v, cx| v.set_mode(ProxyMode::Custom, cx));
    assert_eq!(saved().mode, ProxyMode::Off);
    view.update_in(cx, |v, window, cx| {
        v.type_into("url", "ftp://proxy", window, cx);
    });
    assert_eq!(
        cx.read_entity(&view, |v, _| v.url_error().map(str::to_owned)),
        Some("`ftp://` isn't a kind of proxy.".to_owned())
    );
    assert_eq!(saved().mode, ProxyMode::Off);
    view.update_in(cx, |v, window, cx| {
        v.type_into("url", "http://proxy.test:3128", window, cx);
        v.type_into("no_proxy", "localhost, .internal", window, cx);
        v.type_into("username", "ada", window, cx);
        v.type_into("password", "secret", window, cx);
    });
    cx.run_until_parked();
    let proxy = saved();
    assert_eq!(proxy.mode, ProxyMode::Custom);
    assert_eq!(proxy.url, "http://proxy.test:3128");
    assert_eq!(proxy.no_proxy, "localhost, .internal");
    assert_eq!(proxy.username, "ada");
    assert_eq!(
        cx.read_entity(&view, |v, _| v.url_error().map(str::to_owned)),
        None
    );
    // The password is kept in the secret store, never in the file.
    assert_eq!(
        secrets
            .get(PROXY_SECRETS, PROXY_PASSWORD)
            .unwrap()
            .as_deref(),
        Some("secret")
    );
    let file = fs::read_to_string(LocalSettings::path(&f.root)).unwrap();
    assert!(!file.contains("secret"), "{file}");

    // Back to the system's: the address is kept, to come back to.
    view.update(cx, |v, cx| v.set_mode(ProxyMode::System, cx));
    let proxy = saved();
    assert_eq!(proxy.mode, ProxyMode::System);
    assert_eq!(proxy.url, "http://proxy.test:3128");
}

#[gpui::test]
fn the_collection_keeps_its_python_on_this_computer(cx: &mut TestAppContext) {
    use butter_core::local::LocalSettings;
    use butter_core::python::Choice;

    use crate::python_view::Pick;

    let (f, cx) = open(TabMode::Tabs, cx);
    f.open_settings("orders", cx);
    let folder = f.settings(cx);
    assert!(cx.read_entity(&folder, |s, _| s.python().is_none()));

    f.open_settings("", cx);
    let settings = f.settings(cx);
    settings.update(cx, |s, cx| {
        s.show_section(crate::settings_view::Section::Python, cx);
    });
    cx.run_until_parked();
    let view = cx.read_entity(&settings, |s, _| s.python().unwrap());
    let saved = || LocalSettings::load(&f.root).unwrap().python();
    assert_eq!(saved(), None);

    // A choice is kept at once; conda and a path wait for their field.
    view.update(cx, |v, cx| v.set_pick(Pick::Project, cx));
    assert_eq!(saved(), Some(Choice::Project));
    view.update(cx, |v, cx| v.set_pick(Pick::Conda, cx));
    assert_eq!(saved(), Some(Choice::Project));
    view.update_in(cx, |v, window, cx| v.type_into("conda", " ", window, cx));
    assert_eq!(
        cx.read_entity(&view, |v, _| v.field_error().map(str::to_owned)),
        Some("Name the conda environment.".to_owned())
    );
    view.update_in(cx, |v, window, cx| v.type_into("conda", "api", window, cx));
    assert_eq!(saved(), Some(Choice::Conda { env: "api".into() }));
    view.update(cx, |v, cx| v.set_pick(Pick::Pyenv, cx));
    assert_eq!(saved(), Some(Choice::Pyenv { version: None }));
    view.update_in(cx, |v, window, cx| {
        v.type_into("version", "3.12.4", window, cx);
    });
    assert_eq!(
        saved(),
        Some(Choice::Pyenv {
            version: Some("3.12.4".into())
        })
    );
    view.update(cx, |v, cx| v.set_pick(Pick::Default, cx));
    assert_eq!(saved(), None);

    // Whether the scripts run is answered here too.
    view.update(cx, |v, cx| v.set_answer(Some(false), cx));
    assert_eq!(
        cx.read_entity(&f.session, |s, _| s.python_answer()),
        Some(false)
    );
}

#[gpui::test]
fn pasting_a_curl_command_fills_the_request(cx: &mut TestAppContext) {
    use butter_core::model::{Auth, Body, Method};

    let (f, cx) = open(TabMode::Tabs, cx);
    f.show(LIST, true, cx);
    let before = f.draft(cx);
    let input = cx.read_entity(&f.editor, |e, cx| {
        e.active_view().unwrap().read(cx).url_input()
    });
    cx.update(|window, cx| {
        let focus = input.focus_handle(cx);
        window.focus(&focus, cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
            "curl 'https://api.shop.test/orders?page=2' \\\n  -X POST \\\n  -H 'Authorization: Bearer t0k' \\\n  -H 'X-Trace: on' \\\n  --json '{\"item\":3}'"
                .to_owned(),
        ));
    });
    cx.simulate_keystrokes("ctrl-v");
    cx.run_until_parked();

    let draft = f.draft(cx);
    assert_eq!(draft.name, before.name, "the name stays");
    assert_eq!(draft.method, Some(Method::Post));
    assert_eq!(draft.url, "https://api.shop.test/orders?page=2");
    assert_eq!(f.url_field(cx), draft.url);
    assert_eq!(draft.query, [KeyValue::new("page", "2")]);
    assert_eq!(
        draft.auth,
        Auth::Bearer {
            token: "t0k".into()
        }
    );
    assert_eq!(
        draft.headers,
        [
            KeyValue::new("X-Trace", "on"),
            KeyValue::new("Accept", "application/json")
        ]
    );
    assert_eq!(draft.body, Body::Json("{\"item\":3}".into()));

    // Undo puts the whole request back, not just the URL.
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    let undone = f.draft(cx);
    assert_eq!(undone, before);
    assert_eq!(f.url_field(cx), before.url);

    // A plain URL is pasted as text.
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("/x".to_owned()));
    });
    cx.simulate_keystrokes("end ctrl-v");
    cx.run_until_parked();
    assert_eq!(f.url_field(cx), format!("{}/x", before.url));
    assert_eq!(f.draft(cx).method, before.method);
}

/// Runs `git` in `dir` with settings of its own, so the computer's
/// configuration can't change the outcome.
fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.test")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.test")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[gpui::test]
fn a_request_s_git_history_opens_next_to_it_and_restores_a_version(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    git(&f.root, &["init", "-q", "-b", "main"]);
    git(&f.root, &["add", "."]);
    git(&f.root, &["commit", "-q", "-m", "Add the shop"]);
    let first = f.read(LIST);
    fs::write(
        f.root.join(LIST),
        first.replace("status=open", "status=closed"),
    )
    .unwrap();
    git(&f.root, &["commit", "-q", "-am", "List closed orders"]);
    f.reload(cx);
    let repo = butter_core::git::Repo::discover(&f.root).unwrap();

    f.show(LIST, true, cx);
    f.show(HEALTH, true, cx);
    f.with_editor(cx, |e, _, cx| e.previous_tab(cx));
    f.with_editor(cx, |e, window, cx| {
        e.open_git_history(repo.clone(), Path::new(LIST), window, cx);
    });
    assert_eq!(
        f.tabs(cx),
        [LIST, ".butter/git/orders/list-orders.butter", HEALTH]
    );
    let view = cx.read_entity(&f.editor, |e, _| match &e.tabs[1].view {
        super::TabView::Git(view) => view.clone(),
        _ => unreachable!(),
    });
    let subjects = cx.read_entity(&view, |v, _| {
        v.commits()
            .unwrap()
            .iter()
            .map(|c| c.subject.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(subjects, ["List closed orders", "Add the shop"]);
    let (ix, text) = cx.read_entity(&view, |v, _| {
        let (ix, text) = v.shown().unwrap();
        (ix, text.to_owned())
    });
    assert_eq!(ix, 0);
    assert!(text.contains("status=closed"), "{text}");

    cx.update(|_, cx| view.update(cx, |v, cx| v.choose(1, cx)));
    cx.run_until_parked();
    let text = cx.read_entity(&view, |v, _| v.shown().unwrap().1.to_owned());
    assert_eq!(text, first);

    // Opening it again brings the same tab forward.
    f.with_editor(cx, |e, window, cx| {
        e.open_git_history(repo.clone(), Path::new(LIST), window, cx);
    });
    assert_eq!(f.tabs(cx).len(), 3);

    cx.update(|_, cx| view.update(cx, crate::git_history::GitHistoryView::restore));
    cx.run_until_parked();
    assert_eq!(f.shown(cx).as_deref(), Some(Path::new(LIST)));
    assert_eq!(f.draft(cx).url, "{{baseUrl}}/orders?status=open");
    assert_eq!(f.dirty(cx), 1);
    assert!(f.read(LIST).contains("status=closed"));

    // A request that's deleted takes its history with it.
    f.with_editor(cx, |e, _, cx| e.deleted(Path::new("orders"), cx));
    assert_eq!(f.tabs(cx), [HEALTH]);
}

/// Makes the fixture a repository with everything committed, set up so the
/// computer's own Git settings can't change the outcome.
fn commit_all(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Ada"),
        ("user.email", "ada@example.test"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(root, &["config", key, value]);
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "Add the shop"]);
}

impl Fixture {
    fn open_git_panel(&self, cx: &mut VisualTestContext) -> Entity<crate::git_panel::GitPanel> {
        let repo = butter_core::git::Repo::discover(&self.root).unwrap();
        let status = Arc::new(repo.status().unwrap());
        self.with_editor(cx, |e, window, cx| {
            e.open_git_panel(repo, status, window, cx);
        });
        cx.read_entity(&self.editor, |e, _| e.git_panel().unwrap().clone())
    }

    /// Reads the status again and gives it to the panel, as the workspace
    /// does when the panel says the repository changed.
    fn refresh_git(&self, cx: &mut VisualTestContext) {
        let repo = butter_core::git::Repo::discover(&self.root).unwrap();
        let status = Arc::new(repo.status().unwrap());
        self.with_editor(cx, |e, window, cx| e.set_git_status(&status, window, cx));
    }
}

#[gpui::test]
fn the_git_panel_stages_hunks_and_commits(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    commit_all(&f.root);
    fs::write(
        f.root.join(LIST),
        f.read(LIST).replace("status=open", "status=all"),
    )
    .unwrap();
    fs::write(f.root.join("notes.txt"), "Remember the milk.\n").unwrap();
    let panel = f.open_git_panel(cx);
    assert_eq!(f.tabs(cx), [".butter/git-panel"]);

    // The first change is shown, with the words that changed marked.
    let (lines, staged) = cx.read_entity(&panel, |p, _| {
        let (diff, staged) = p.shown_diff().unwrap();
        let changed: Vec<String> = diff.hunks[0]
            .lines
            .iter()
            .flat_map(|l| l.changed.iter().map(|r| l.text[r.clone()].to_owned()))
            .collect();
        (changed, staged)
    });
    assert!(!staged);
    assert_eq!(lines, ["open", "all"]);

    // Stage its only hunk: it moves to the staged list.
    cx.update(|window, cx| panel.update(cx, |p, cx| p.hunk(0, false, window, cx)));
    cx.run_until_parked();
    f.refresh_git(cx);
    let staged = cx.read_entity(&panel, |p, _| p.shown_diff().map(|(_, s)| s));
    assert_eq!(staged, Some(true));

    // Type a message and commit with Ctrl+Enter.
    let message = cx.read_entity(&panel, |p, _| p.message());
    cx.update(|window, cx| {
        let focus = message.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("List all orders");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let said = cx.update(|_, cx| crate::toast::shown(cx).pop()).unwrap();
    assert_eq!(said.kind(), crate::toast::Kind::Success);
    let text = format!(
        "{} {}",
        said.title(),
        said.detail_text().unwrap_or_default()
    );
    assert!(text.contains("List all orders"), "{text}");
    f.refresh_git(cx);
    let repo = butter_core::git::Repo::discover(&f.root).unwrap();
    assert_eq!(repo.last_message().unwrap(), "List all orders");
    let status = repo.status().unwrap();
    let left: Vec<_> = status.changes.iter().map(|c| c.path.clone()).collect();
    assert_eq!(left, [PathBuf::from("notes.txt")]);
    assert_eq!(cx.read_entity(&message, |m, _| m.value().to_string()), "");

    // Amending starts from the last message, and unticking puts back what
    // was typed.
    cx.update(|window, cx| panel.update(cx, |p, cx| p.set_amend(true, window, cx)));
    assert_eq!(
        cx.read_entity(&message, |m, _| m.value().to_string()),
        "List all orders"
    );
    cx.update(|window, cx| panel.update(cx, |p, cx| p.set_amend(false, window, cx)));
    assert_eq!(cx.read_entity(&message, |m, _| m.value().to_string()), "");

    // A file never committed is deleted after asking.
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.discard(Path::new("notes.txt"), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(f.root.join("notes.txt").exists(), "asks first");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!f.root.join("notes.txt").exists());

    // Every command the panel ran is in its log.
    let logged = cx.read_entity(&panel, |p, _| p.logged());
    for command in [
        "git apply --whitespace=nowarn --cached -",
        "git commit --cleanup=strip -F -",
        "git clean -f -q -- notes.txt",
    ] {
        assert!(
            logged.iter().any(|c| c == command),
            "{command} not in {logged:#?}"
        );
    }
}

#[gpui::test]
fn the_git_panel_resolves_a_conflicted_request_field_by_field(cx: &mut TestAppContext) {
    use butter_core::git::Side;
    use butter_core::git::merge::Field;

    let (f, cx) = open(TabMode::Tabs, cx);
    commit_all(&f.root);
    let first = f.read(LIST);
    git(&f.root, &["checkout", "-q", "-b", "other"]);
    fs::write(
        f.root.join(LIST),
        first.replace("status=open", "status=closed"),
    )
    .unwrap();
    git(&f.root, &["commit", "-q", "-am", "Closed"]);
    git(&f.root, &["checkout", "-q", "main"]);
    fs::write(
        f.root.join(LIST),
        first.replace("method = \"GET\"", "method = \"POST\""),
    )
    .unwrap();
    git(&f.root, &["commit", "-q", "-am", "Post"]);
    let merge = std::process::Command::new("git")
        .args(["merge", "-q", "other"])
        .current_dir(&f.root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the lines are next to each other");

    let panel = f.open_git_panel(cx);
    let view = cx
        .read_entity(&panel, |p, _| p.conflict())
        .expect("the conflict is shown");
    let choices = cx.read_entity(&view, |v, _| v.choices());
    assert_eq!(
        choices,
        Some(vec![
            (Field::Method, Side::Ours),
            (Field::Url, Side::Theirs)
        ])
    );
    cx.update(|_, cx| view.update(cx, crate::conflict_view::ConflictView::save_fields));
    cx.run_until_parked();
    f.refresh_git(cx);
    let text = f.read(LIST);
    assert!(
        text.contains("POST") && text.contains("status=closed"),
        "{text}"
    );
    assert!(
        text.starts_with("# Open orders"),
        "our layout stays: {text}"
    );

    // The merge's own message is ready; committing finishes it.
    let message = cx.read_entity(&panel, |p, _| p.message());
    let typed = cx.read_entity(&message, |m, _| m.value().to_string());
    assert!(typed.starts_with("Merge branch 'other'"), "{typed}");
    cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
    cx.run_until_parked();
    let repo = butter_core::git::Repo::discover(&f.root).unwrap();
    assert_eq!(repo.status().unwrap().operation, None);
}

#[gpui::test]
fn secrets_in_the_staged_changes_are_shown_before_committing(cx: &mut TestAppContext) {
    use butter_core::secrets::SecretStore as _;
    let (f, cx) = open(TabMode::Tabs, cx);
    commit_all(&f.root);
    let secrets = Arc::new(butter_core::secrets::MemoryStore::new());
    secrets.set("Staging", "password", "s3cret-value").unwrap();
    cx.update(|_, cx| {
        f.session
            .update(cx, |session, _| session.use_secret_store(secrets.clone()));
    });
    // Staging's password written into a request, a token into another, and
    // a key into a file outside the requests.
    let token = format!("ghp_{}", "k7".repeat(18));
    fs::write(
        f.root.join(LIST),
        f.read(LIST)
            .replace("status=open", "status=open&key=s3cret-value"),
    )
    .unwrap();
    fs::write(
        f.root.join(HEALTH),
        format!("{}\n# {token}\n", f.read(HEALTH)),
    )
    .unwrap();
    fs::write(f.root.join("notes.txt"), "AKIAIOSFODNN7EXAMPLE\n").unwrap();
    git(&f.root, &["add", "."]);
    let panel = f.open_git_panel(cx);

    let message = cx.read_entity(&panel, |p, _| p.message());
    cx.update(|window, cx| {
        let focus = message.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("Check the health");
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let repo = butter_core::git::Repo::discover(&f.root).unwrap();
    assert_eq!(
        repo.last_message().unwrap(),
        "Add the shop",
        "not committed yet"
    );
    let findings = cx.read_entity(&panel, |p, _| p.findings()).expect("shown");
    let kinds = |cx: &mut VisualTestContext| {
        cx.read_entity(&findings, |v, _| {
            v.findings().iter().map(|f| f.kind.id()).collect::<Vec<_>>()
        })
    };
    assert_eq!(kinds(cx), ["github-token", "aws-key", "secret-variable"]);
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).map(|b| b.center());
        cx.simulate_click(
            at.unwrap_or_else(|| panic!("no {id}")),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
    };

    // The password's value becomes {{password}} again, as staged too.
    click(cx, "finding-secret-2");
    assert_eq!(kinds(cx), ["github-token", "aws-key"]);
    let staged = repo.index_text(&repo.repo_path(Path::new(LIST))).unwrap();
    assert!(staged.contains("key={{password}}"), "{staged}");

    // The token moves to a new secret of the environment chosen.
    click(cx, "finding-secret-0");
    click(cx, "finding-secret-save");
    assert_eq!(kinds(cx), ["aws-key"]);
    assert_eq!(
        secrets.get("local", "githubToken").unwrap(),
        Some(token.clone())
    );
    let staged = repo.index_text(&repo.repo_path(Path::new(HEALTH))).unwrap();
    assert!(
        staged.contains("{{githubToken}}") && !staged.contains(&token),
        "{staged}"
    );

    // The key is passed over, now and from then on.
    click(cx, "finding-ignore-0");
    assert_eq!(kinds(cx), Vec::<&str>::new());
    let ignored = cx.update(|_, cx| {
        f.session
            .read(cx)
            .local()
            .ignores_secret("value:AKIAIOSFODNN7EXAMPLE")
    });
    assert!(ignored);

    click(cx, "findings-commit");
    assert_eq!(repo.last_message().unwrap(), "Check the health");
    assert!(cx.read_entity(&panel, |p, _| p.findings()).is_none());
}

#[gpui::test]
fn git_s_questions_are_asked_in_a_dialog_and_never_kept(cx: &mut TestAppContext) {
    let (f, cx) = open(TabMode::Tabs, cx);
    commit_all(&f.root);
    let panel = f.open_git_panel(cx);

    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    cx.update(|window, cx| {
        panel.update(cx, |_, cx| {
            crate::git_panel::GitPanel::ask(
                "Password for 'https://ada@example.test': ",
                tx,
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.simulate_input("hunter2");
    let ok = cx.debug_bounds("askpass-ok").map(|b| b.center());
    cx.simulate_click(ok.expect("no OK button"), gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(rx.try_recv(), Ok(Some("hunter2".to_owned())));

    // Enter continues, except on Cancel.
    for (keys, answer) in [("", Some("ada")), ("tab", None)] {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        cx.update(|window, cx| {
            panel.update(cx, |_, cx| {
                crate::git_panel::GitPanel::ask("Username: ", tx, window, cx);
            });
        });
        cx.run_until_parked();
        cx.simulate_input("ada");
        cx.simulate_keystrokes(keys);
        press_enter(cx);
        assert_eq!(rx.try_recv(), Ok(answer.map(str::to_owned)));
        assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    }

    // Closing the dialog any way declines, so Git doesn't wait.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    cx.update(|window, cx| {
        panel.update(cx, |_, cx| {
            crate::git_panel::GitPanel::ask(
                "Username for 'https://example.test': ",
                tx,
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(gpui_component::WindowExt::close_dialog);
    cx.run_until_parked();
    assert_eq!(rx.try_recv(), Ok(None));
}
