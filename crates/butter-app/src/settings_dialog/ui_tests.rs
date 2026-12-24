//! The Settings dialog driven in a headless window, with shortcuts checked
//! in the key bindings and in `keybindings.json`.

use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, OperatingSystem, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;

use super::{Change, Section, SettingsDialog, SettingsDialogEvent};
use crate::keymap::{UserKeys, command};
use crate::settings::{Appearance, Settings};

struct Fixture {
    dir: tempfile::TempDir,
    dialog: Entity<SettingsDialog>,
    changes: Rc<RefCell<Vec<Change>>>,
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().unwrap();
    let keys_file = dir.path().join("keybindings.json");
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
        cx.set_global(UserKeys::load_from(&keys_file).0);
        crate::actions::init(cx);
    });
    let changes = Rc::new(RefCell::new(Vec::new()));
    let mut dialog = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        crate::theme::apply(Appearance::Dark, window, cx);
        let settings = Settings::default();
        let d = cx.new(|cx| SettingsDialog::new(&settings, Section::Shortcuts, window, cx));
        let seen = changes.clone();
        cx.subscribe(&d, move |_, _, event, _| {
            if let SettingsDialogEvent::Changed(change) = event {
                seen.borrow_mut().push(change.clone());
            }
        })
        .detach();
        dialog = Some(d.clone());
        Root::new(d, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    (
        Fixture {
            dir,
            dialog: dialog.unwrap(),
            changes,
        },
        cx,
    )
}

impl Fixture {
    fn keys_file(&self) -> PathBuf {
        self.dir.path().join("keybindings.json")
    }

    fn saved(&self) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(self.keys_file()).unwrap()).unwrap()
    }

    fn record(&self, id: &'static str, cx: &mut VisualTestContext) {
        self.dialog
            .update_in(cx, |d, window, cx| d.start_recording(id, window, cx));
        cx.run_until_parked();
    }

    fn note(&self, cx: &mut VisualTestContext) -> Option<String> {
        cx.read_entity(&self.dialog, |d, _| d.note().map(str::to_owned))
    }

    fn recording(&self, cx: &mut VisualTestContext) -> Option<&'static str> {
        cx.read_entity(&self.dialog, |d, _| d.recording())
    }
}

/// The keys of the command `id`, as the user has them.
fn keys(id: &str, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| cx.global::<UserKeys>().keys(command(id).unwrap()))
}

/// The keys bound to the action named `action`, as written in the keymap.
fn bound(action: &str, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let mut keys: Vec<String> = keymap
            .bindings()
            .filter(|b| b.action().name() == action)
            .map(|b| {
                b.keystrokes()
                    .iter()
                    .map(|k| k.unparse(OperatingSystem::Linux))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        keys.dedup();
        keys
    })
}

#[gpui::test]
fn a_taken_key_moves_and_is_bound_at_once(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    assert_eq!(bound("butter::CloseTab", cx), ["ctrl-w"]);
    f.record("closeTab", cx);
    assert_eq!(f.recording(cx), Some("closeTab"));
    cx.simulate_keystrokes("ctrl-d");
    assert_eq!(f.recording(cx), None);
    assert_eq!(keys("closeTab", cx), ["ctrl-d"]);
    assert_eq!(keys("duplicateItem", cx), Vec::<String>::new());
    assert_eq!(
        f.note(cx).as_deref(),
        Some("Ctrl+D was taken from “Duplicate”.")
    );
    assert_eq!(bound("butter::CloseTab", cx), ["ctrl-d"]);
    assert_eq!(bound("butter::DuplicateItem", cx), Vec::<String>::new());
    // The toolkit's own keys are still there.
    assert!(!bound("input::Copy", cx).is_empty() || !bound("input::SelectAll", cx).is_empty());
    assert_eq!(
        f.saved(),
        serde_json::json!({ "closeTab": "ctrl-d", "duplicateItem": null })
    );
}

#[gpui::test]
fn plain_keys_are_refused_escape_stops_and_backspace_clears(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.record("sendRequest", cx);
    cx.simulate_keystrokes("x");
    assert_eq!(f.recording(cx), Some("sendRequest"));
    assert_eq!(
        f.note(cx).as_deref(),
        Some("Shortcuts need Ctrl or Alt, or a function key.")
    );
    // Escape stops recording, and doesn't close the dialog.
    cx.simulate_keystrokes("escape");
    assert_eq!(f.recording(cx), None);
    assert_eq!(keys("sendRequest", cx), ["ctrl-enter"]);
    assert!(!f.keys_file().exists());
    // Backspace leaves the command without a key.
    f.record("sendRequest", cx);
    cx.simulate_keystrokes("backspace");
    assert_eq!(keys("sendRequest", cx), Vec::<String>::new());
    assert_eq!(bound("butter::SendRequest", cx), Vec::<String>::new());
    // Function keys are fine.
    f.record("sendRequest", cx);
    cx.simulate_keystrokes("f5");
    assert_eq!(keys("sendRequest", cx), ["f5"]);
}

#[gpui::test]
fn reset_puts_the_defaults_back(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.record("closeTab", cx);
    cx.simulate_keystrokes("ctrl-d");
    f.record("quit", cx);
    cx.simulate_keystrokes("alt-f4");
    f.dialog.update(cx, |d, cx| {
        d.reset(command("closeTab").unwrap(), cx);
    });
    assert_eq!(keys("closeTab", cx), ["ctrl-w"]);
    // Duplicate stays without a key until it is reset too.
    assert_eq!(
        f.saved(),
        serde_json::json!({ "duplicateItem": null, "quit": "alt-f4" })
    );
    f.dialog.update(cx, SettingsDialog::reset_all);
    assert_eq!(f.saved(), serde_json::json!({}));
    assert_eq!(bound("butter::DuplicateItem", cx), ["ctrl-d"]);
    assert_eq!(bound("butter::Quit", cx), ["ctrl-q"]);
}

#[gpui::test]
fn search_finds_by_name_and_by_key(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let ids = |query: &str, cx: &mut VisualTestContext| {
        f.dialog.update(cx, |d, _| d.query = query.to_owned());
        cx.update(|_, cx| {
            f.dialog
                .read(cx)
                .matching(cx)
                .iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(
        ids("environment", cx),
        [
            "chooseEnvironment",
            "editEnvironments",
            "compareEnvironments"
        ]
    );
    // Keys match as they are typed: Ctrl+Shift+E is on the way to
    // Ctrl+Shift+Enter.
    assert_eq!(
        ids("ctrl+shift+e", cx),
        ["editEnvironments", "runCollection", "runFolder"]
    );
    assert_eq!(ids("ctrl+shift+enter", cx), ["runCollection", "runFolder"]);
    assert_eq!(ids("f2", cx), ["renameItem"]);
    assert_eq!(ids("nothing like it", cx), [] as [&str; 0]);
}

#[gpui::test]
fn picks_are_passed_on_to_be_saved(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.dialog.update(cx, |d, cx| {
        d.change(Change::Theme("Plum".into()), cx);
        d.change(Change::VimMode(true), cx);
    });
    assert_eq!(
        *f.changes.borrow(),
        [Change::Theme("Plum".into()), Change::VimMode(true)]
    );
    cx.read_entity(&f.dialog, |d, _| {
        assert_eq!(d.theme.as_ref(), "Plum");
        assert!(d.vim_mode);
    });
}

#[gpui::test]
fn a_theme_recolours_the_app(cx: &mut TestAppContext) {
    let (_f, cx) = open(cx);
    let before = cx.update(|_, cx| *crate::theme::colors(cx));
    cx.update(|window, cx| {
        assert!(crate::theme::select("plum", cx));
        crate::theme::apply(Appearance::Dark, window, cx);
    });
    let after = cx.update(|_, cx| *crate::theme::colors(cx));
    assert_ne!(before.selected, after.selected);
    assert_eq!(
        cx.update(|_, cx| crate::theme::active_name(cx)).as_ref(),
        "Plum"
    );
    assert!(!cx.update(|_, cx| crate::theme::select("Nope", cx)));
}

#[gpui::test]
fn the_arrow_keys_change_the_page(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.dialog
        .update_in(cx, |d, window, cx| window.focus(&d.nav_focus, cx));
    let page = |cx: &mut VisualTestContext| cx.read_entity(&f.dialog, |d, _| d.section);
    for (keys, wanted) in [
        ("home", Section::Appearance),
        ("down", Section::Editor),
        ("up up", Section::Appearance),
        ("end", Section::Shortcuts),
        ("down", Section::Shortcuts),
    ] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!(page(cx), wanted, "{keys}");
    }
}
