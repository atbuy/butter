//! The Environments dialog driven in a headless window, with the results
//! checked on disk and in a secret store held in memory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::Collection;
use butter_core::secrets::{MemoryStore, SecretStore};
use gpui::{
    AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use gpui_component::Root;

use super::{EnvEditor, EnvEditorEvent, Shown};
use crate::session::Session;
use crate::settings::Appearance;
use crate::sidebar::ui_tests::copy_dir;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    editor: Entity<EnvEditor>,
    session: Entity<Session>,
    store: Arc<MemoryStore>,
    closed: std::rc::Rc<std::cell::Cell<usize>>,
}

/// The `.butter` sample collection with its Staging password in the store.
fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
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
    let store = Arc::new(MemoryStore::new());
    store.set("Staging", "password", "pw-staging").unwrap();
    let collection = Arc::new(Collection::open(&root).unwrap());
    let closed = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut parts = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(Appearance::Dark, window, cx);
        let session = cx.new(|_| Session::new(Arc::clone(&collection), Some("Staging")));
        let shared: Arc<dyn SecretStore> = store.clone();
        let editor = cx.new(|cx| EnvEditor::new(session.clone(), None, Some(shared), window, cx));
        let seen = closed.clone();
        cx.subscribe(&editor, move |_, _, event, _| {
            if matches!(event, EnvEditorEvent::Close) {
                seen.set(seen.get() + 1);
            }
        })
        .detach();
        parts = Some((editor.clone(), session));
        Root::new(editor, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    let (editor, session) = parts.unwrap();
    (
        Fixture {
            _dir: dir,
            root,
            editor,
            session,
            store,
            closed,
        },
        cx,
    )
}

impl Fixture {
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    /// Reads the collection again and hands it over, as the workspace does
    /// after files change.
    fn reload(&self, cx: &mut VisualTestContext) {
        let collection = Arc::new(Collection::open(&self.root).unwrap());
        self.session
            .update(cx, |s, cx| s.set_collection(Arc::clone(&collection), cx));
        self.editor
            .update_in(cx, |e, window, cx| e.set_collection(collection, window, cx));
        cx.run_until_parked();
    }

    fn type_in(&self, row: usize, value: bool, text: &str, cx: &mut VisualTestContext) {
        let table = cx.read_entity(&self.editor, |e, _| e.table());
        let input = cx.read_entity(&table, |t, _| t.cell(row, value));
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("end");
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    fn save(&self, cx: &mut VisualTestContext) {
        self.editor
            .update_in(cx, |e, window, cx| e.save(window, cx, |_, _, _| {}));
        cx.run_until_parked();
    }

    fn dirty(&self, cx: &mut VisualTestContext) -> bool {
        cx.read_entity(&self.editor, |e, _| e.is_dirty())
    }

    fn value(&self, env: &str, name: &str) -> Option<String> {
        self.store.get(env, name).unwrap()
    }
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx
        .debug_bounds(selector)
        .map_or_else(|| panic!("nothing drawn for {selector}"), |b| b.center());
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

/// Types `name` into the name field and presses Enter.
fn enter_name(name: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input(name);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn shows_the_chosen_environment_with_its_secrets(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let (shown, loading, names) = cx.read_entity(&f.editor, |e, _| {
        (e.shown.clone(), e.is_loading(), e.names())
    });
    assert!(!loading);
    assert_eq!(names, ["local", "Staging"]);
    assert!(shown == Some(Shown::Environment("Staging".into())));
    let table = cx.read_entity(&f.editor, |e, _| e.table());
    let (pairs, secret) = cx.read_entity(&table, |t, _| {
        (t.pairs().to_vec(), t.secret_flags().to_vec())
    });
    let password = pairs.iter().position(|p| p.name == "password").unwrap();
    assert_eq!(pairs[password].value, "pw-staging");
    assert!(secret[password]);
    assert!(!f.dirty(cx));
}

#[gpui::test]
fn saving_writes_one_line_and_the_secret_store(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let before = f.read("environments/Staging.butter");
    // A new value for username (row 1), and the secret.
    f.type_in(1, true, "-ops", cx);
    let password = 3;
    f.type_in(password, true, "!", cx);
    assert!(f.dirty(cx));
    f.save(cx);
    assert!(!f.dirty(cx));
    let after = f.read("environments/Staging.butter");
    assert_eq!(after, before.replace("\"ada\"", "\"ada-ops\""));
    assert!(!after.contains("pw-staging"));
    assert_eq!(
        f.value("Staging", "password").as_deref(),
        Some("pw-staging!")
    );
}

#[gpui::test]
fn escape_takes_back_a_variable_edit(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.type_in(1, true, "-ops", cx);
    assert!(f.dirty(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!f.dirty(cx), "nothing is left to save");
}

#[gpui::test]
fn the_lock_makes_a_variable_secret(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // Row 1 is username, "ada".
    click("env-vars-secret-1", cx);
    let table = cx.read_entity(&f.editor, |e, _| e.table());
    let secret = cx.read_entity(&table, |t, _| t.secret_flags().to_vec());
    assert_eq!(secret, [false, true, false, true]);
    f.save(cx);
    let file = f.read("environments/Staging.butter");
    assert!(!file.contains("ada"), "{file}");
    assert!(
        file.contains("secrets = [\"username\", \"password\"]"),
        "{file}"
    );
    assert_eq!(f.value("Staging", "username").as_deref(), Some("ada"));
    // Read back after the reload, in the order shown before.
    f.reload(cx);
    let names: Vec<String> = cx.read_entity(&table, |t, _| {
        t.pairs().iter().map(|p| p.name.clone()).collect()
    });
    assert_eq!(names, ["baseUrl", "username", "debug", "password"]);
    assert!(!f.dirty(cx));
}

#[gpui::test]
fn new_environments_are_named_and_checked(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.editor.update_in(cx, EnvEditor::start_new);
    cx.run_until_parked();
    enter_name("STAGING", cx);
    let error = cx.read_entity(&f.editor, |e, _| e.name_error());
    assert_eq!(
        error.as_deref(),
        Some("There is already one named “STAGING”")
    );
    enter_name("QA", cx);
    assert!(f.root.join("environments/QA.butter").is_file());
    let (names, shown, field) = cx.read_entity(&f.editor, |e, _| {
        (e.names(), e.shown.clone(), e.name_input())
    });
    assert!(names.contains(&"QA".to_owned()));
    assert!(shown == Some(Shown::Environment("QA".into())));
    assert!(field.is_none());
    // The reload that follows keeps it, shown.
    f.reload(cx);
    let names = cx.read_entity(&f.editor, |e, _| e.names());
    assert_eq!(names, ["local", "QA", "Staging"]);
}

#[gpui::test]
fn renaming_takes_the_secrets_and_the_choice_along(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.editor
        .update_in(cx, |e, window, cx| e.start_rename("Staging", window, cx));
    cx.run_until_parked();
    enter_name("Pre-production", cx);
    assert!(f.root.join("environments/Pre-production.butter").is_file());
    assert!(!f.root.join("environments/Staging.butter").exists());
    assert_eq!(
        f.value("Pre-production", "password").as_deref(),
        Some("pw-staging")
    );
    assert_eq!(f.value("Staging", "password"), None);
    let chosen = cx.read_entity(&f.session, |s, _| s.environment().map(str::to_owned));
    assert_eq!(chosen.as_deref(), Some("Pre-production"));
    f.reload(cx);
    let chosen = cx.read_entity(&f.session, |s, _| s.environment().map(str::to_owned));
    assert_eq!(chosen.as_deref(), Some("Pre-production"));
}

#[gpui::test]
fn duplicating_and_deleting(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.editor
        .update_in(cx, |e, window, cx| e.duplicate("Staging", window, cx));
    cx.run_until_parked();
    assert!(f.root.join("environments/Staging copy.butter").is_file());
    assert_eq!(
        f.value("Staging copy", "password").as_deref(),
        Some("pw-staging")
    );
    f.editor
        .update_in(cx, |e, window, cx| e.delete("Staging copy", window, cx));
    cx.run_until_parked();
    assert!(!f.root.join("environments/Staging copy.butter").exists());
    assert_eq!(f.value("Staging copy", "password"), None);
    assert_eq!(
        f.value("Staging", "password").as_deref(),
        Some("pw-staging")
    );
    let names = cx.read_entity(&f.editor, |e, _| e.names());
    assert_eq!(names, ["local", "Staging"]);
}

#[gpui::test]
fn confirm_before_sending_is_kept_on_this_machine(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.editor
        .update(cx, |e, cx| e.set_confirm("Staging", true, cx));
    assert!(cx.read_entity(&f.session, |s, _| s.confirms("staging")));
    let local = f.read(".butter/local.json");
    assert!(local.contains("\"Staging\""), "{local}");
    // A rename keeps it.
    f.editor
        .update_in(cx, |e, window, cx| e.start_rename("Staging", window, cx));
    cx.run_until_parked();
    enter_name("Live", cx);
    assert!(cx.read_entity(&f.session, |s, _| s.confirms("Live")));
    assert!(f.read(".butter/local.json").contains("\"Live\""));
}

#[gpui::test]
fn closing_asks_only_with_unsaved_edits(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.editor.update_in(cx, EnvEditor::request_close);
    cx.run_until_parked();
    assert_eq!(f.closed.get(), 1, "nothing to save: closes at once");

    f.type_in(0, true, "/v2", cx);
    f.editor.update_in(cx, EnvEditor::request_close);
    cx.run_until_parked();
    assert_eq!(f.closed.get(), 1, "asks first");
    click("save", cx);
    assert_eq!(f.closed.get(), 2);
    assert!(
        f.read("environments/Staging.butter")
            .contains("staging.example.com/v2")
    );

    f.type_in(0, true, "/v3", cx);
    f.editor.update_in(cx, EnvEditor::request_close);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(f.closed.get(), 3, "Enter saves");
    assert!(f.read("environments/Staging.butter").contains("/v3"));
}

fn hex_field(f: &Fixture, cx: &mut VisualTestContext) -> Entity<gpui_component::input::InputState> {
    let picker = cx.read_entity(&f.editor, |e, _| e.picker.clone());
    cx.read_entity(&picker, |p, _| p.hex_input())
}

fn color(f: &Fixture, name: &str, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(&f.editor, |e, _| {
        e.drafts[e.position(name).unwrap()].edited.color.clone()
    })
}

#[gpui::test]
fn a_picked_color_is_written_at_once_and_nothing_else_is(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let before = f.read("environments/Staging.butter");
    f.type_in(1, true, "-ops", cx);
    click("env-color", cx);
    click("env-color-Red", cx);
    let red = f.read("environments/Staging.butter");
    assert_eq!(red, format!("{before}\ncolor = \"#CE4F3B\"\n"));
    assert!(f.dirty(cx), "the variable is still unsaved");
    // Read back while a variable is unsaved, the colour stays and so does
    // the edit.
    f.reload(cx);
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#CE4F3B"));
    assert!(f.dirty(cx));
    // Saving the variable keeps the colour.
    f.save(cx);
    assert_eq!(
        f.read("environments/Staging.butter"),
        red.replace("\"ada\"", "\"ada-ops\"")
    );
    assert!(!f.dirty(cx));
    // The picker stays open to try another; "No colour" takes the line out.
    click("env-color-No colour", cx);
    assert_eq!(
        f.read("environments/Staging.butter"),
        before.replace("\"ada\"", "\"ada-ops\"")
    );
}

#[gpui::test]
fn a_color_changed_on_disk_is_shown_beside_unsaved_variables(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.type_in(1, true, "-ops", cx);
    let text = f.read("environments/Staging.butter");
    fs::write(
        f.root.join("environments/Staging.butter"),
        format!("{text}\ncolor = \"#346AB2\"\n"),
    )
    .unwrap();
    f.reload(cx);
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#346AB2"));
    f.save(cx);
    assert!(
        f.read("environments/Staging.butter")
            .contains("color = \"#346AB2\"")
    );
}

#[gpui::test]
fn a_color_can_be_typed_or_dragged(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click("env-color", cx);
    let input = hex_field(&f, cx);
    let focus_input = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let focus = input.focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-a backspace");
    };
    focus_input(cx);
    cx.simulate_input("abc");
    cx.run_until_parked();
    assert_eq!(color(&f, "Staging", cx), None, "it may go on to six digits");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#AABBCC"));
    focus_input(cx);
    cx.simulate_input("#2e8a54");
    cx.run_until_parked();
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#2E8A54"));
    // What isn't a colour is put back.
    focus_input(cx);
    cx.simulate_input("green");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let text = cx.read_entity(&input, |i, _| i.value().to_string());
    assert_eq!(text, "#2E8A54");
    assert!(
        f.read("environments/Staging.butter")
            .contains("color = \"#2E8A54\"")
    );
    // Half way along the hues is cyan.
    click("env-color-hue", cx);
    let picked = color(&f, "Staging", cx).unwrap();
    assert!(
        f.read("environments/Staging.butter")
            .contains(&format!("color = \"{picked}\""))
    );
    let hue = crate::env_color::parse(&picked).unwrap().h * 360.0;
    assert!((hue - 180.0).abs() < 4.0, "{picked}");
}

#[gpui::test]
fn the_picker_works_with_the_keys_and_escape_closes_only_it(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    click("env-color", cx);
    // No colour, then Red.
    cx.simulate_keystrokes("tab tab enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    cx.run_until_parked();
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#CE4F3B"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.read_entity(&f.editor, |e, _| e.picker_open));
    assert_eq!(f.closed.get(), 0);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(f.closed.get(), 1);
}

#[gpui::test]
fn a_color_picked_during_a_save_is_written_after_it(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let before = f.read("environments/Staging.butter");
    let pick = crate::env_color::ColorPicked {
        color: Some("#CE4F3B".into()),
        done: true,
    };
    f.editor.update(cx, |e, cx| {
        e.saving = true;
        e.pick_color(&pick, cx);
    });
    assert_eq!(f.read("environments/Staging.butter"), before);
    // Reading the files again meanwhile doesn't lose it.
    f.reload(cx);
    assert_eq!(color(&f, "Staging", cx).as_deref(), Some("#CE4F3B"));
    f.editor.update(cx, |e, cx| {
        e.saving = false;
        e.write_colors(cx);
    });
    assert!(
        f.read("environments/Staging.butter")
            .contains("color = \"#CE4F3B\"")
    );
}
