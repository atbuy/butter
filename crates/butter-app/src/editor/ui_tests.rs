//! Tabs driven as a person would, in a headless window, with the results
//! checked on disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Collection;
use gpui::{
    AppContext as _, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use gpui_component::Root;

use super::Editor;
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
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(Appearance::Dark, window, cx);
        let e = cx.new(|_| Editor::new(collection, mode));
        editor = Some(e.clone());
        let harness = cx.new(|_| Harness { editor: e });
        Root::new(harness, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let fixture = Fixture {
        _dir: dir,
        root,
        editor: editor.unwrap(),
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
fn saving_changes_only_the_edited_line(cx: &mut TestAppContext) {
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
        before.replace("status=open\"", "status=open&limit=5\""),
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
