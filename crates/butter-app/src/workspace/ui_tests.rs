//! The whole window driven headless, as a person would: a collection opened,
//! a request picked, edited, sent and saved, and what screen readers are
//! told along the way.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use butter_core::model::Method;
use gpui::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;

use super::{Screen, Workspace};
use crate::body_editor::Kind;
use crate::editor::ui_tests::{TestServer, json_reply, serve};
use crate::request_view::{RequestView, Section};
use crate::response_panel::View;
use crate::session::Session;
use crate::settings::{Appearance, Settings};
use crate::sidebar::ui_tests::copy_dir;
use crate::together_view::TogetherView;

mod agents;
mod api_spec;
mod compare;
mod docs;
mod examples;
mod mock;
mod palette;
mod split;
mod updates;
mod zoom;

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
}

/// A copy of the shop collection, with settings and state kept beside it.
fn fixture(cx: &mut TestAppContext) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    crate::paths::use_test_home(&dir.path().join("home"));
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx).unwrap();
        crate::actions::init(cx);
        crate::vim_mode::init(false, cx);
    });
    let root = dir.path().join("shop");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/collections/shop-butter"),
        &root,
    );
    Fixture { dir, root }
}

/// A window showing the workspace, with `open` opened in it.
fn window(
    open: Option<PathBuf>,
    cx: &mut TestAppContext,
) -> (Entity<Workspace>, &mut VisualTestContext) {
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let mut settings = Settings::default();
        settings.appearance = Appearance::Dark;
        let w = cx.new(|cx| Workspace::new(settings, None, open, window, cx));
        workspace = Some(w.clone());
        Root::new(w, window, cx)
    });
    cx.simulate_resize(size(px(1280.), px(820.)));
    cx.run_until_parked();
    (workspace.unwrap(), cx)
}

fn title(cx: &mut VisualTestContext) -> String {
    a11y_tree(cx)["frame"]["window_title"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The request view in the active tab.
fn shown(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<RequestView>> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_view().cloned(),
        _ => None,
    })
}

fn focus_tree(w: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let sidebar = cx.read_entity(w, |w, _| match &w.screen {
        Screen::Collection(open) => open.sidebar.clone(),
        _ => panic!("no collection open"),
    });
    sidebar.update_in(cx, |s, window, cx| window.focus(&s.focus_handle(cx), cx));
    cx.run_until_parked();
}

fn unsaved(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.read_entity(w, |w, cx| w.unsaved(cx).len())
}

/// Waits for the shown request's send to finish.
fn wait_for_response(view: &Entity<RequestView>, cx: &mut VisualTestContext) {
    for _ in 0..500 {
        cx.run_until_parked();
        if !cx.read_entity(view, |v, _| v.is_sending()) {
            cx.run_until_parked();
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("no response within 5 seconds");
}

#[gpui::test]
fn a_collection_opens_from_the_start_screen_and_is_remembered(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, vcx) = window(None, cx);
    assert!(vcx.read_entity(&w, |w, _| matches!(w.screen, Screen::Start)));

    // A folder inside the collection opens the whole collection.
    let orders = f.root.join("orders");
    w.update_in(vcx, |w, window, cx| w.open(orders, window, cx));
    vcx.run_until_parked();
    assert_eq!(title(vcx), "Shop API — Butter");
    let recent = fs::read_to_string(f.dir.path().join("home/.local/state/butter/recent.json"))
        .expect("the collection wasn't remembered");
    assert!(recent.contains("Shop API"), "{recent}");

    // A new window opens it again.
    let (_, vcx) = window(None, cx);
    assert_eq!(title(vcx), "Shop API — Butter");

    // With its folder gone, the start screen lists it instead.
    fs::rename(&f.root, f.dir.path().join("moved")).unwrap();
    let (w, vcx) = window(None, cx);
    assert!(vcx.read_entity(&w, |w, _| matches!(w.screen, Screen::Start)));
    let names = labels(&a11y_tree(vcx), "Button");
    assert!(names.iter().any(|n| n.starts_with("Shop API")), "{names:?}");
}

/// The names the command line can use, as kept on disk.
fn known_names() -> Vec<String> {
    butter_core::known::Known::load(&crate::paths::state_dir().unwrap())
        .collections()
        .iter()
        .map(|c| c.name.clone())
        .collect()
}

#[gpui::test]
fn opening_a_collection_makes_its_name_known(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_w, _cx) = window(Some(f.root.clone()), cx);
    // The name stays known once the recent list no longer has it.
    fs::remove_file(crate::paths::state_dir().unwrap().join("recent.json")).unwrap();
    assert_eq!(known_names(), ["Shop API"]);
}

#[gpui::test]
fn removing_a_collection_makes_its_name_unknown(cx: &mut TestAppContext) {
    let f = fixture(cx);
    // Known to the command line already, and recent once the app opens it.
    let state = crate::paths::state_dir().unwrap();
    butter_core::known::remember(&state, &f.root, "Shop API").unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    assert_eq!(known_names(), ["Shop API"]);
    w.update_in(cx, |w, window, cx| w.remove(&f.root, window, cx));
    cx.run_until_parked();
    assert_eq!(known_names(), Vec::<String>::new());
}

/// A second collection beside the fixture's, named "Bank API".
fn another_collection(f: &Fixture) -> PathBuf {
    let root = f.dir.path().join("bank");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("collection.butter"), "name = \"Bank API\"\n").unwrap();
    root
}

#[gpui::test]
fn the_collection_is_switched_from_the_header(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let bank = another_collection(&f);
    let (w, cx) = window(Some(bank), cx);
    w.update_in(cx, |w, window, cx| w.open(f.root.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(title(cx), "Shop API — Butter");

    // The open collection comes first, then the one before it.
    cx.simulate_keystrokes("ctrl-shift-o");
    cx.run_until_parked();
    let items = labels(&a11y_tree(cx), "MenuItem");
    let checked = labels(&a11y_tree(cx), "MenuItemCheckBox");
    assert!(
        [items.clone(), checked.clone()]
            .concat()
            .iter()
            .any(|n| n == "Bank API"),
        "{items:?} {checked:?}"
    );
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(title(cx), "Bank API — Butter");

    // Shortcuts still reach the window.
    cx.simulate_keystrokes("ctrl-shift-o down down enter");
    cx.run_until_parked();
    assert_eq!(title(cx), "Shop API — Butter");

    // Choosing the open one changes nothing.
    cx.simulate_keystrokes("ctrl-shift-o down enter");
    cx.run_until_parked();
    assert_eq!(title(cx), "Shop API — Butter");
}

/// The names in the list of recent collections, as kept on disk.
fn listed() -> Vec<String> {
    let recent = crate::recent::Recent::load();
    recent
        .collections()
        .iter()
        .map(|c| c.name.clone())
        .collect()
}

fn press(selector: &'static str, button: gpui::MouseButton, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn for {selector}"))
        .center();
    let none = gpui::Modifiers::none();
    cx.simulate_mouse_down(at, button, none);
    cx.simulate_mouse_up(at, button, none);
    cx.run_until_parked();
}

#[gpui::test]
fn a_collection_is_removed_from_butter_but_not_from_disk(cx: &mut TestAppContext) {
    use gpui_component::WindowExt;
    let left = gpui::MouseButton::Left;
    let f = fixture(cx);
    let bank = another_collection(&f);
    let (w, cx) = window(Some(bank.clone()), cx);
    w.update_in(cx, |w, window, cx| w.open(f.root.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(listed(), ["Shop API", "Bank API"]);

    // Right-clicking the name offers it, and Cancel leaves all as it was.
    press("collection-name", gpui::MouseButton::Right, cx);
    let items = labels(&a11y_tree(cx), "MenuItem");
    assert_eq!(items, ["Collection settings", "Remove…"]);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert!(cx.update(WindowExt::has_active_dialog));
    press("dialog-cancel", left, cx);
    assert_eq!(listed(), ["Shop API", "Bank API"]);
    // The name's tooltip is back once the menu has closed.
    cx.read_entity(&w, |w, cx| match &w.screen {
        Screen::Collection(open) => assert!(!open.collections.read(cx).has_context_menu()),
        _ => unreachable!(),
    });
    assert_eq!(title(cx), "Shop API — Butter");

    // So do the collection's settings. The one before it opens instead.
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::CollectionSettings), cx);
    });
    press("remove-collection", left, cx);
    press("dialog-ok", left, cx);
    assert_eq!(listed(), ["Bank API"]);
    assert_eq!(title(cx), "Bank API — Butter");
    assert!(f.root.join("collection.butter").exists());

    // Without another one, the start screen is left.
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::RemoveCollection), cx);
    });
    press("dialog-ok", left, cx);
    assert_eq!(listed(), Vec::<String>::new());
    assert_eq!(title(cx), "Butter");
    assert!(cx.read_entity(&w, |w, _| matches!(w.screen, Screen::Start)));
    assert!(bank.join("collection.butter").exists());
    // Its shortcuts work, and there is nothing to remove.
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::RemoveCollection), cx);
    });
    cx.run_until_parked();
    assert!(!cx.update(WindowExt::has_active_dialog));
}

#[gpui::test]
fn removing_a_collection_asks_about_unsaved_edits(cx: &mut TestAppContext) {
    let left = gpui::MouseButton::Left;
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-l ctrl-a");
    cx.simulate_input("https://example.com");
    cx.run_until_parked();
    let remove = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::actions::RemoveCollection), cx);
        });
        press("dialog-ok", left, cx);
    };
    remove(cx);
    press("cancel", left, cx);
    assert_eq!(listed(), ["Shop API"]);
    assert_eq!(unsaved(&w, cx), 1);
    remove(cx);
    press("discard", left, cx);
    assert_eq!(listed(), Vec::<String>::new());
    assert_eq!(title(cx), "Butter");
}

#[gpui::test]
fn a_click_outside_closes_the_large_dialogs(cx: &mut TestAppContext) {
    use gpui_component::WindowExt;
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let outside = |cx: &mut VisualTestContext| {
        cx.simulate_click(gpui::point(px(20.), px(790.)), gpui::Modifiers::none());
        cx.run_until_parked();
    };
    for _ in 0..2 {
        cx.simulate_keystrokes("ctrl-,");
        cx.run_until_parked();
        assert!(cx.read_entity(&w, |w, _| w.settings_dialog().is_some()));
        outside(cx);
        assert!(!cx.update(WindowExt::has_active_dialog));
        assert!(cx.read_entity(&w, |w, _| w.settings_dialog().is_none()));
    }

    let editor = |w: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.read_entity(w, |w, _| match &w.screen {
            Screen::Collection(open) => open.env_editor.as_ref().map(|(e, _)| e.clone()),
            _ => None,
        })
    };
    cx.simulate_keystrokes("ctrl-shift-e");
    cx.run_until_parked();
    assert!(editor(&w, cx).is_some());
    outside(cx);
    assert!(editor(&w, cx).is_none());

    // With unsaved edits it asks. A click outside the question goes back to
    // them.
    cx.simulate_keystrokes("ctrl-shift-e");
    cx.run_until_parked();
    let envs = editor(&w, cx).unwrap();
    let table = cx.read_entity(&envs, |e, _| e.table());
    let input = cx.read_entity(&table, |t, _| t.cell(0, true));
    cx.update(|window, cx| {
        let focus = gpui::Focusable::focus_handle(&input, cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("x");
    cx.run_until_parked();
    assert!(cx.read_entity(&envs, |e, _| e.is_dirty()));
    outside(cx);
    assert!(cx.debug_bounds("discard").is_some());
    outside(cx);
    assert!(editor(&w, cx).is_some());
    assert!(cx.read_entity(&envs, |e, _| e.is_dirty()));
    outside(cx);
    press("discard", gpui::MouseButton::Left, cx);
    assert!(editor(&w, cx).is_none());
    assert!(!cx.update(WindowExt::has_active_dialog));
}

#[gpui::test]
fn a_click_outside_never_answers_about_python(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let session = session(&w, cx);
    cx.update(|window, cx| crate::python_prompt::ask(&session, window, cx, |_, _| {}));
    cx.run_until_parked();
    cx.simulate_click(gpui::point(px(20.), px(790.)), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(cx.read_entity(&session, |s, _| s.python_answer()), None);
}

#[gpui::test]
fn the_start_screen_asks_before_it_drops_a_collection(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let mut recent = crate::recent::Recent::load();
    recent.add(&f.root, "Shop API");
    recent.save().unwrap();
    let (_w, cx) = window(Some(f.dir.path().join("nothing")), cx);
    // The button shows under the pointer.
    let at = cx.debug_bounds("recent-0").unwrap().center();
    cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
    press("remove-recent", gpui::MouseButton::Left, cx);
    assert_eq!(listed(), ["Shop API"]);
    press("dialog-ok", gpui::MouseButton::Left, cx);
    assert_eq!(listed(), Vec::<String>::new());
    assert!(f.root.exists());
}

#[gpui::test]
fn switching_collections_asks_about_unsaved_edits(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let bank = another_collection(&f);
    let (w, cx) = window(Some(bank), cx);
    w.update_in(cx, |w, window, cx| w.open(f.root.clone(), window, cx));
    cx.run_until_parked();
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-l ctrl-a");
    cx.simulate_input("https://example.com");
    cx.run_until_parked();
    assert_eq!(unsaved(&w, cx), 1);
    cx.simulate_keystrokes("ctrl-shift-o down down enter");
    cx.run_until_parked();
    assert_eq!(title(cx), "Shop API — Butter");
    assert_eq!(unsaved(&w, cx), 1);
}

#[gpui::test]
fn a_request_is_picked_edited_sent_and_saved(cx: &mut TestAppContext) {
    let body = r#"{"ok":true}"#;
    let server = serve(move |_| Some(json_reply(body)));
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();

    // Picked in the tree with the keys.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    assert_eq!(
        cx.read_entity(&view, |v, _| v.path().to_owned()),
        Path::new("health.butter")
    );

    // Edited.
    let url = format!("http://127.0.0.1:{}/health?deep=1", server.port);
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input(&url);
    cx.run_until_parked();
    assert_eq!(unsaved(&w, cx), 1);

    // Sent, as edited.
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    let response = cx.read_entity(&view, |v, _| v.response());
    assert_eq!(
        cx.read_entity(&response, |r, _| r.summary()),
        format!("200 OK · {} B", body.len())
    );
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].starts_with("GET /health?deep=1 "),
        "{requests:?}"
    );

    // Saved.
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(unsaved(&w, cx), 0);
    let saved = fs::read_to_string(f.root.join("health.butter")).unwrap();
    assert!(saved.contains(&url), "{saved}");
}

// History.

#[gpui::test]
fn sections_and_response_views_are_reached_with_the_keys(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let sidebar = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.sidebar.clone(),
        _ => panic!("no collection open"),
    });
    let tree_focused = |cx: &mut VisualTestContext| {
        sidebar.update_in(cx, |s, window, cx| s.focus_handle(cx).is_focused(window))
    };

    // A request without params or a body opens on its params.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    assert_eq!(cx.read_entity(&view, |v, _| v.section()), Section::Params);

    // Ctrl+0 goes back to the tree, from the URL here.
    cx.simulate_keystrokes("ctrl-l");
    cx.run_until_parked();
    assert!(!tree_focused(cx));
    cx.simulate_keystrokes("ctrl-0");
    cx.run_until_parked();
    assert!(tree_focused(cx));

    // Ctrl+1 to Ctrl+8 pick its sections.
    for (key, section) in [
        ("ctrl-2", Section::Body),
        ("ctrl-4", Section::Auth),
        ("ctrl-8", Section::Docs),
        ("ctrl-1", Section::Params),
    ] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(cx.read_entity(&view, |v, _| v.section()), section, "{key}");
    }

    // Ctrl+Alt+1 to Ctrl+Alt+5 pick the response's views.
    let response = cx.read_entity(&view, |v, _| v.response());
    for (key, wanted) in [
        ("ctrl-alt-5", View::Timeline),
        ("ctrl-alt-3", View::Headers),
        ("ctrl-alt-1", View::Pretty),
    ] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(
            cx.read_entity(&response, |r, _| r.shown_view()),
            wanted,
            "{key}"
        );
    }
}

#[gpui::test]
fn a_request_with_a_body_opens_on_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let editor = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.editor.clone(),
        _ => panic!("no collection open"),
    });
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.open(Path::new("orders/create-order.butter"), true, window, cx);
        });
    });
    cx.run_until_parked();
    let view = shown(&w, cx).expect("no request shown");
    assert_eq!(cx.read_entity(&view, |v, _| v.section()), Section::Body);
}

fn history_len(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.session.read(cx).history().len(),
        _ => 0,
    })
}

/// Waits for `n` sends to be kept: they are written off the UI thread.
fn wait_for_history(w: &Entity<Workspace>, n: usize, cx: &mut VisualTestContext) {
    for _ in 0..500 {
        cx.run_until_parked();
        if history_len(w, cx) >= n {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the send wasn't kept within 5 seconds");
}

fn active_tab(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<crate::editor::TabView> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_tab().cloned(),
        _ => None,
    })
}

#[gpui::test]
fn the_history_search_can_have_spaces(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.dispatch_action(crate::actions::ShowHistory);
    cx.run_until_parked();
    let search = cx.read_entity(&w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.history.read(cx).search_field().clone(),
        _ => panic!("no collection is open"),
    });
    search.update_in(cx, |s, window, cx| s.focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("a space b");
    assert_eq!(cx.read_entity(&search, |s, _| s.value().to_string()), "a b");
}

#[gpui::test]
fn sent_requests_are_kept_shown_and_restored(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(r#"{"ok":true}"#)));
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();

    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    let sent_url = format!("http://127.0.0.1:{}/health?v=1", server.port);
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input(&sent_url);
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    wait_for_history(&w, 1, cx);
    // Kept in the state folder, never in the collection.
    let kept = f.dir.path().join("home/.local/state/butter/history");
    assert!(kept.is_dir());
    assert!(!f.root.join(".butter/history").exists());

    // Edited again after the send, and saved.
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input("http://example.test/other");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(unsaved(&w, cx), 0);

    // Ctrl+H shows the history, the newest entry selected; Enter opens it.
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();
    let tree = a11y_tree(cx);
    let entries = labels(&tree, "ListItem");
    assert_eq!(entries, ["GET Health check"], "{entries:?}");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let Some(crate::editor::TabView::History(sent)) = active_tab(&w, cx) else {
        panic!("the sent request isn't shown");
    };
    let response = cx.read_entity(&sent, |v, _| v.response());
    for _ in 0..500 {
        cx.run_until_parked();
        if !cx.read_entity(&response, |r, _| r.summary()).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        cx.read_entity(&response, |r, _| r.summary()),
        "200 OK · 11 B"
    );

    // Restore puts the request back as it was sent, as an unsaved edit.
    sent.update(cx, crate::history_view::HistoryView::restore);
    cx.run_until_parked();
    let view = shown(&w, cx).expect("the request isn't shown");
    assert_eq!(cx.read_entity(&view, |v, _| v.url().to_owned()), sent_url);
    assert_eq!(unsaved(&w, cx), 1);

    // Ctrl+H again goes back to the requests.
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();
    assert!(cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => !open.showing_history,
        _ => false,
    }));
    // With history switched off, sends aren't kept; earlier ones stay.
    w.update_in(cx, |w, window, cx| {
        assert!(
            w.apply_change(
                &crate::settings_dialog::Change::KeepHistory(false),
                window,
                cx
            )
            .is_none()
        );
    });
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    std::thread::sleep(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(history_len(&w, cx), 1);

    // Clearing the history closes the tab that showed a sent request.
    let session = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.session.clone(),
        _ => panic!("no collection open"),
    });
    session.update(cx, crate::session::Session::clear_history);
    for _ in 0..500 {
        cx.run_until_parked();
        if history_len(&w, cx) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let tabs = cx.read_entity(&w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).open_paths(cx).len(),
        _ => 0,
    });
    assert_eq!(tabs, 1, "the history tab is still open");
}

// Certificates.

/// A TLS server for `localhost` with a fresh self-signed certificate made
/// as its own authority, the way OpenSSL makes them, answering `ok`.
fn serve_tls() -> u16 {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;

    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let cert = params.self_signed(&key).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let connection = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, stream.unwrap());
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") {
                match tls.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            if head.ends_with(b"\r\n\r\n") {
                let _ = tls.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        }
    });
    port
}

#[gpui::test]
fn a_refused_certificate_can_be_trusted_and_the_request_sent_again(cx: &mut TestAppContext) {
    let port = serve_tls();
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();

    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input(&format!("https://localhost:{port}/health"));
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    let response = cx.read_entity(&view, |v, _| v.response());
    let refused = cx
        .read_entity(&response, |r, _| r.refused_certificate())
        .expect("the certificate comes with the failure");
    assert_eq!(refused.authority, format!("localhost:{port}"));
    let buttons = labels(&a11y_tree(cx), "Button");
    assert!(
        buttons.iter().any(|b| b == "Trust certificate…")
            && buttons.iter().any(|b| b == "Skip checks…"),
        "{buttons:?}"
    );

    // Trusted: kept for the collection on this machine, and sent again.
    response.update(cx, |_, cx| {
        cx.emit(crate::response_panel::ResponsePanelEvent::TrustCertificate(
            refused,
        ));
    });
    wait_for_response(&view, cx);
    assert_eq!(
        cx.read_entity(&response, |r, _| r.summary()),
        "200 OK · 2 B"
    );
    let local = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(
        local.contains(&format!("\"server\": \"localhost:{port}\"")),
        "{local}"
    );
}

/// Runs the app until `done`, and fails when that takes too long; work off
/// the UI thread, such as reading files, takes real time.
#[track_caller]
fn wait_until(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
    for _ in 0..1500 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("not reached after 15 seconds");
}

/// A TLS server for `localhost` that wants a client certificate issued by
/// the core's test authority, and answers "ok".
fn serve_mtls() -> u16 {
    use rustls::pki_types::pem::PemObject as _;
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;

    let certificates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../butter-core/tests/fixtures/client-certificates");
    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from_pem_file(certificates.join("ca.pem")).unwrap())
        .unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
        Arc::new(roots),
        provider.clone(),
    )
    .build()
    .unwrap();
    let config = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_client_cert_verifier(verifier)
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap(),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let connection = rustls::ServerConnection::new(config.clone()).unwrap();
            let mut tls = rustls::StreamOwned::new(connection, stream.unwrap());
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") {
                match tls.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    _ => break,
                }
            }
            if head.ends_with(b"\r\n\r\n") {
                let _ = tls.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        }
    });
    port
}

#[gpui::test]
fn a_client_certificate_can_be_added_from_the_failure(cx: &mut TestAppContext) {
    use butter_core::local::CLIENT_CERTIFICATE_SECRETS;
    use butter_core::secrets::{MemoryStore, SecretStore};

    let port = serve_mtls();
    let f = fixture(cx);
    // The server's own certificate isn't the point here.
    fs::create_dir_all(f.root.join(".butter")).unwrap();
    fs::write(
        f.root.join(".butter/local.json"),
        format!("{{ \"skipCertificateChecks\": [\"localhost:{port}\"] }}"),
    )
    .unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();
    let secrets = Arc::new(MemoryStore::new());
    let session = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.session.clone(),
        _ => panic!("no collection open"),
    });
    let store: Arc<dyn SecretStore> = secrets.clone();
    session.update(cx, |s, _| s.use_secret_store(store));

    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input(&format!("https://localhost:{port}/health"));
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    let buttons = labels(&a11y_tree(cx), "Button");
    assert!(
        buttons.iter().any(|b| b == "Add client certificate…"),
        "{buttons:?}"
    );

    let response = cx.read_entity(&view, |v, _| v.response());
    response.update(cx, |_, cx| {
        cx.emit(
            crate::response_panel::ResponsePanelEvent::AddClientCertificate(format!(
                "localhost:{port}"
            )),
        );
    });
    cx.run_until_parked();
    let form = crate::client_certificate_form::last_opened().expect("the form opened");
    let p12 = f.root.join("certs/me.p12");
    fs::create_dir_all(p12.parent().unwrap()).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../butter-core/tests/fixtures/client-certificates/client.p12"),
        &p12,
    )
    .unwrap();
    form.update(cx, |form, cx| form.set_certificate(p12.clone(), cx));
    wait_until(cx, |cx| {
        cx.read_entity(&form, |form, _| form.needs()) == (false, true)
    });
    assert_eq!(cx.read_entity(&form, |form, _| form.needs()), (false, true));
    // A wrong password is said so, and nothing is kept.
    form.update_in(cx, |form, window, cx| {
        form.type_password("nope", window, cx);
        form.add(cx);
    });
    wait_until(cx, |cx| {
        cx.read_entity(&form, |form, _| form.error().is_some())
    });
    assert_eq!(
        cx.read_entity(&form, |form, _| form.error().map(str::to_owned)),
        Some("The password is wrong.".to_owned())
    );
    form.update_in(cx, |form, window, cx| {
        form.type_password("butter", window, cx);
        form.add(cx);
    });
    // Kept, and the request sent again.
    wait_until(cx, |cx| {
        cx.read_entity(&response, |r, _| r.summary()) == "200 OK · 2 B"
    });
    let local = fs::read_to_string(f.root.join(".butter/local.json")).unwrap();
    assert!(
        local.contains(&format!(
            "\"host\": \"localhost:{port}\",\n      \"certificate\": \"certs/me.p12\""
        )),
        "{local}"
    );
    assert_eq!(
        secrets
            .get(CLIENT_CERTIFICATE_SECRETS, &format!("localhost:{port}"))
            .unwrap()
            .as_deref(),
        Some("butter")
    );
}

// Screen reader support.

/// The accessibility tree of the last frame, after screen reader support was
/// switched on.
pub fn a11y_tree(cx: &mut VisualTestContext) -> serde_json::Value {
    cx.simulate_accessibility_activation();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .unwrap();
    serde_json::from_str(&json).unwrap()
}

fn nodes(tree: &serde_json::Value) -> impl Iterator<Item = &serde_json::Value> {
    tree["nodes"]
        .as_object()
        .into_iter()
        .flat_map(|n| n.values())
}

/// The labels of the nodes with `role`.
fn labels(tree: &serde_json::Value, role: &str) -> Vec<String> {
    nodes(tree)
        .filter(|n| n["aria"]["role"] == role)
        .map(|n| n["aria"]["label"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn role(node: &serde_json::Value) -> &str {
    node["aria"]["role"].as_str().unwrap_or_default()
}

fn label(node: &serde_json::Value) -> &str {
    node["aria"]["label"].as_str().unwrap_or_default()
}

/// Whether `node`, or a node inside it, has `role` and a name.
fn holds_named(tree: &serde_json::Value, node: &serde_json::Value, wanted: &str) -> bool {
    (role(node) == wanted && !label(node).is_empty())
        || node["children"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|key| key.as_str())
            .any(|key| holds_named(tree, &tree["nodes"][key], wanted))
}

/// Controls a screen reader would have no name for.
pub fn unnamed(screen: &str, tree: &serde_json::Value) -> Vec<String> {
    const NAMED: [&str; 17] = [
        "Button",
        "CheckBox",
        "Switch",
        "RadioButton",
        "Tab",
        "TabList",
        "Tree",
        "TreeItem",
        "TextInput",
        "MultilineTextInput",
        "ComboBox",
        "ListBox",
        "ListBoxOption",
        "Menu",
        "MenuItem",
        "Dialog",
        "Link",
    ];
    let source = |n: &serde_json::Value| {
        n["source_location"]
            .as_str()
            .and_then(|s| s.rsplit("/src/").next())
            .unwrap_or_default()
            .to_owned()
    };
    nodes(tree)
        .filter(|n| NAMED.contains(&role(n)) && label(n).is_empty())
        .filter(|n| match role(n) {
            // The component library names a dialog only by a title it draws
            // itself; the settings and environments dialogs draw their own
            // heading instead. A popover is named by the menu or choices it
            // shows.
            "Dialog" => !["Heading", "Menu", "RadioGroup"]
                .iter()
                .any(|role| holds_named(tree, n, role)),
            // The library's tab bar can't name its list; its tabs are named.
            "TabList" => !source(n).starts_with("tabs.rs"),
            _ => true,
        })
        .map(|n| {
            format!(
                "{screen}: {} {} at {}",
                role(n),
                n["element_id"].as_str().unwrap_or_default(),
                source(n)
            )
        })
        .collect()
}

#[gpui::test]
fn every_control_has_a_name(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(r#"{"ok":true}"#)));
    let f = fixture(cx);
    let mut missing = Vec::new();
    let (w, cx) = window(None, cx);
    missing.extend(unnamed("start", &a11y_tree(cx)));

    w.update_in(cx, |w, window, cx| w.open(f.root.clone(), window, cx));
    cx.run_until_parked();
    missing.extend(unnamed("collection", &a11y_tree(cx)));

    cx.executor().allow_parking();
    focus_tree(&w, cx);
    cx.simulate_keystrokes("down down down right enter");
    let view = shown(&w, cx).expect("no request shown");
    for section in Section::ALL {
        view.update_in(cx, |v, _, cx| v.show_section(section, cx));
        cx.run_until_parked();
        missing.extend(unnamed(&format!("{section:?}"), &a11y_tree(cx)));
    }
    let (body, _, docs) = cx.read_entity(&view, |v, _| v.editors());
    for kind in [Kind::Json, Kind::GraphQl] {
        view.update_in(cx, |v, _, cx| v.show_section(Section::Body, cx));
        body.update_in(cx, |b, window, cx| b.set_kind(kind, window, cx));
        cx.run_until_parked();
        missing.extend(unnamed(&format!("{kind:?} body"), &a11y_tree(cx)));
    }
    view.update_in(cx, |v, _, cx| v.show_section(Section::Docs, cx));
    docs.update_in(cx, crate::docs_editor::DocsEditor::toggle_editing);
    cx.run_until_parked();
    missing.extend(unnamed("editing docs", &a11y_tree(cx)));
    let url = format!("http://127.0.0.1:{}/x", server.port);
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input(&url);
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    missing.extend(unnamed("response", &a11y_tree(cx)));

    wait_for_history(&w, 1, cx);
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();
    missing.extend(unnamed("history", &a11y_tree(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    missing.extend(unnamed("sent request", &a11y_tree(cx)));
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();

    cx.simulate_keystrokes("ctrl-e");
    cx.run_until_parked();
    missing.extend(unnamed("environment list", &a11y_tree(cx)));
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("ctrl-shift-e");
    cx.run_until_parked();
    missing.extend(unnamed("environments", &a11y_tree(cx)));
    let color = cx.debug_bounds("env-color").expect("no color button");
    cx.simulate_click(color.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let picker = a11y_tree(cx);
    assert!(labels(&picker, "RadioButton").contains(&"Red".to_owned()));
    missing.extend(unnamed("color picker", &picker));
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    for section in crate::settings_dialog::Section::ALL {
        w.update_in(cx, |w, window, cx| w.open_settings(section, window, cx));
        cx.run_until_parked();
        missing.extend(unnamed(&format!("settings {section:?}"), &a11y_tree(cx)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }

    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::CollectionSettings), cx);
    });
    cx.run_until_parked();
    missing.extend(unnamed("collection settings", &a11y_tree(cx)));

    assert!(
        missing.is_empty(),
        "controls without a name:\n{}",
        missing.join("\n")
    );
}

#[gpui::test]
fn the_tree_reads_as_a_tree_and_follows_the_selection(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("down down down down");
    let tree = a11y_tree(cx);
    let items: Vec<_> = nodes(&tree)
        .filter(|n| role(n) == "TreeItem")
        .map(|n| {
            let aria = &n["aria"];
            format!(
                "{} {} {} {} {}",
                aria["level"],
                label(n),
                aria["description"].as_str().unwrap_or("-"),
                aria["expanded"],
                aria["selected"],
            )
        })
        .collect();
    assert_eq!(
        items,
        [
            "1 API spec Not added yet null false",
            "1 Mock server - null false",
            "1 Authentication - true false",
            "2 Log in POST null true",
            "1 Orders - true false",
            "2 fulfilment - false false",
            "2 List orders GET null false",
            "2 Create order POST null false",
            "1 Health check GET null false",
        ]
    );
    assert_eq!(labels(&tree, "Tree"), ["Requests"]);
    // The reader is on the selected row.
    let focus = tree["active_descendant_focus"]
        .as_str()
        .expect("no row focused");
    assert_eq!(label(&tree["nodes"][focus]), "Log in");
}

// Input methods.

/// Composes `text` the way an input method does: shown as marked text
/// while it is composed, then committed as `commit`.
fn compose<T: gpui::EntityInputHandler>(
    state: &Entity<T>,
    preedit: &str,
    commit: &str,
    cx: &mut VisualTestContext,
) {
    state.update_in(cx, |s, window, cx| {
        s.replace_and_mark_text_in_range(None, preedit, None, window, cx);
    });
    cx.run_until_parked();
    state.update_in(cx, |s, window, cx| {
        assert!(s.marked_text_range(window, cx).is_some(), "nothing marked");
        s.replace_text_in_range(None, commit, window, cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn text_from_an_input_method_is_typed_once(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");

    // In the URL.
    cx.simulate_keystrokes("ctrl-l end");
    let url = cx.read_entity(&view, |v, _| v.url_input());
    compose(&url, "にほn", "日本", cx);
    let draft = cx.read_entity(&view, |v, _| v.draft().url.clone());
    assert!(draft.ends_with("/health日本"), "{draft}");

    // In a code editor, with Vim keys on, in insert mode.
    cx.update(|_, cx| crate::vim_mode::set_on(true, cx));
    view.update_in(cx, |v, _, cx| v.show_section(Section::Body, cx));
    let (body, _, _) = cx.read_entity(&view, |v, _| v.editors());
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Text, window, cx));
    cx.run_until_parked();
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    let handle = cx.read_entity(&code, crate::code_editor::CodeEditor::focus_handle);
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.simulate_keystrokes("i");
    let state = cx.read_entity(&code, |c, _| c.state().clone());
    compose(&state, "ㅎㅏ", "하", cx);
    compose(&state, "é", "é", cx);
    assert_eq!(
        cx.read_entity(&code, crate::code_editor::CodeEditor::text),
        "하é"
    );
    assert_eq!(
        cx.read_entity(&view, |v, _| v.draft().body.clone()),
        butter_core::model::Body::Text("하é".into())
    );
}

/// A body's code editor holding `text`, with Vim keys on.
fn vim_editor<'a>(
    root: PathBuf,
    text: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<crate::code_editor::CodeEditor>,
    &'a mut VisualTestContext,
) {
    let (w, cx) = window(Some(root), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    cx.update(|_, cx| crate::vim_mode::set_on(true, cx));
    view.update_in(cx, |v, _, cx| v.show_section(Section::Body, cx));
    let (body, _, _) = cx.read_entity(&view, |v, _| v.editors());
    body.update_in(cx, |b, window, cx| b.set_kind(Kind::Text, window, cx));
    cx.run_until_parked();
    let code = cx.read_entity(&body, |b, _| b.code().unwrap());
    code.update_in(cx, |c, window, cx| c.set_text(text, window, cx));
    let handle = cx.read_entity(&code, crate::code_editor::CodeEditor::focus_handle);
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.simulate_keystrokes("g g 0");
    (code, cx)
}

#[gpui::test]
fn moving_while_typing_with_vim_keys_starts_a_new_undo_step(cx: &mut TestAppContext) {
    use crate::code_editor::CodeEditor;

    let f = fixture(cx);
    let (code, cx) = vim_editor(f.root.clone(), "abc\ndef", cx);
    let text = |cx: &mut VisualTestContext| cx.read_entity(&code, CodeEditor::text);

    // With an arrow key.
    cx.simulate_keystrokes("i x right y escape");
    assert_eq!(text(cx), "xaybc\ndef");
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), "xabc\ndef");
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), "abc\ndef");
    cx.simulate_keystrokes("ctrl-r ctrl-r j 0 .");
    assert_eq!(text(cx), "xaybc\nxdyef");
    cx.simulate_keystrokes("u u u");
    assert_eq!(text(cx), "abc\ndef");

    // With a click, right after a letter.
    cx.simulate_keystrokes("g g 0 i x");
    let state = cx.read_entity(&code, |c, _| c.state().clone());
    state.update(cx, |s, cx| s.set_selected_range(8..8, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("y escape");
    assert_eq!(text(cx), "xabc\ndefy");
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), "xabc\ndef");
    // `.` types only what came after the click.
    cx.simulate_keystrokes("ctrl-r g g 0 .");
    assert_eq!(text(cx), "yxabc\ndefy");
}

#[gpui::test]
fn backspace_with_vim_keys_removes_a_level_of_indent(cx: &mut TestAppContext) {
    use crate::code_editor::CodeEditor;

    let f = fixture(cx);
    let (code, cx) = vim_editor(f.root.clone(), "    abc", cx);
    let text = |cx: &mut VisualTestContext| cx.read_entity(&code, CodeEditor::text);
    cx.simulate_keystrokes("shift-i backspace");
    assert_eq!(text(cx), "  abc");
    // One character everywhere else.
    cx.simulate_keystrokes("x y backspace");
    assert_eq!(text(cx), "  xabc");
    // And all of a selection.
    let state = cx.read_entity(&code, |c, _| c.state().clone());
    state.update(cx, |s, cx| s.set_selected_range(0..2, cx));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(cx), "xabc");
    cx.simulate_keystrokes("escape u u");
    assert_eq!(text(cx), "    abc");
}

/// An HTTP proxy, on a thread of its own, answering every plain request
/// itself with "via proxy".
fn serve_proxy() -> u16 {
    use std::io::{BufRead as _, BufReader, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let mut stream = stream;
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nvia proxy",
            );
        }
    });
    port
}

#[gpui::test]
fn requests_go_through_the_collections_proxy(cx: &mut TestAppContext) {
    use butter_core::local::{ProxyMode, ProxySetting};

    let port = serve_proxy();
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.executor().allow_parking();
    let session = cx.read_entity(&w, |w, _| match &w.screen {
        Screen::Collection(open) => open.session.clone(),
        _ => panic!("no collection open"),
    });
    let set_proxy = |url: String, cx: &mut VisualTestContext| {
        session.update(cx, |s, cx| {
            s.change_local(
                |local| {
                    local.set_proxy(ProxySetting {
                        mode: ProxyMode::Custom,
                        url,
                        ..ProxySetting::default()
                    });
                },
                cx,
            )
            .unwrap();
        });
    };
    set_proxy(format!("http://127.0.0.1:{port}"), cx);

    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter");
    let view = shown(&w, cx).expect("no request shown");
    cx.simulate_keystrokes("ctrl-l ctrl-a");
    cx.simulate_input("http://api.test/health");
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    let response = cx.read_entity(&view, |v, _| v.response());
    assert_eq!(
        cx.read_entity(&response, |r, _| r.summary()),
        "200 OK · 9 B"
    );
    let proxy = cx.read_entity(&response, |r, _| {
        r.exchange().and_then(|e| e.last().connection.proxy.clone())
    });
    assert_eq!(proxy, Some(format!("http://127.0.0.1:{port}")));

    // A proxy that can't be reached offers its settings.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    set_proxy(format!("http://127.0.0.1:{closed}"), cx);
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    let buttons = labels(&a11y_tree(cx), "Button");
    assert!(
        buttons.iter().any(|b| b == "Proxy settings…"),
        "{buttons:?}"
    );
    response.update(cx, |_, cx| {
        cx.emit(crate::response_panel::ResponsePanelEvent::ShowProxySettings);
    });
    cx.run_until_parked();
    let settings = cx
        .read_entity(&w, |w, cx| match &w.screen {
            Screen::Collection(open) => open.editor.read(cx).active_settings().cloned(),
            _ => None,
        })
        .expect("the collection's settings are shown");
    assert_eq!(
        cx.read_entity(&settings, |s, _| s.section()),
        crate::settings_view::Section::Proxy
    );
}

#[gpui::test]
fn a_request_is_copied_as_code(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, vcx) = window(Some(f.root.join("orders/list-orders.butter")), cx);
    assert!(shown(&w, vcx).is_some());
    let clipboard = |vcx: &mut VisualTestContext| {
        vcx.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    };

    vcx.dispatch_action(crate::actions::CopyAsCurl);
    vcx.run_until_parked();
    // The folder's header and auth are in; no environment is chosen, so
    // baseUrl stays as it is.
    assert_eq!(
        clipboard(vcx),
        "curl '{{baseUrl}}/orders?status=open' \\
  --header 'Accept: application/json' \\
  --header 'X-Team: orders' \\
  --header 'Authorization: Bearer {{token}}'
"
    );

    // Edits not saved yet are copied too.
    let view = shown(&w, vcx).unwrap();
    view.update(vcx, |v, cx| {
        v.set_method(butter_core::model::Method::Delete, cx);
    });
    vcx.dispatch_action(crate::actions::CopyAsPython);
    vcx.run_until_parked();
    assert!(
        clipboard(vcx).contains("response = requests.delete(\n"),
        "{}",
        clipboard(vcx)
    );

    // The choice to keep variables is remembered in the settings.
    vcx.dispatch_action(crate::actions::ToggleCopyVariables);
    vcx.run_until_parked();
    assert!(vcx.read_entity(&w, |w, _| !w.settings.copy_fills_variables));
    vcx.dispatch_action(crate::actions::CopyAsHttpie);
    vcx.run_until_parked();
    assert!(
        clipboard(vcx).starts_with("http DELETE '{{baseUrl}}/orders?status=open' \\\n"),
        "{}",
        clipboard(vcx)
    );
    // Secrets are put in for one copy only.
    vcx.dispatch_action(crate::actions::ToggleCopyVariables);
    vcx.dispatch_action(crate::actions::ToggleCopySecrets);
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| crate::copy_code::choices(cx).secrets_once));
    vcx.dispatch_action(crate::actions::CopyAsCurl);
    vcx.run_until_parked();
    assert!(!vcx.update(|_, cx| crate::copy_code::choices(cx).secrets_once));
}

#[gpui::test]
fn a_request_in_the_tree_is_copied_as_code(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, vcx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, vcx);
    // The first request at the top level: the tree lists folders first.
    vcx.simulate_keystrokes("end");
    vcx.run_until_parked();
    vcx.dispatch_action(crate::actions::CopyAsFetch);
    vcx.run_until_parked();
    let code = vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    assert!(
        code.starts_with("const response = await fetch(\"{{baseUrl}}/health\""),
        "{code}"
    );
}

#[gpui::test]
fn the_chosen_environments_color_runs_under_the_header(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let collection = butter_core::collection::Collection::open(&f.root).unwrap();
    collection
        .set_environment_color("Staging", Some("#CE4F3B"))
        .unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    let session = cx.read_entity(&w, |w, _| w.session().unwrap());
    let choose = |name: &str, cx: &mut VisualTestContext| {
        session.update(cx, |s, cx| s.set_environment(Some(name), cx));
        cx.run_until_parked();
    };
    choose("local", cx);
    assert!(cx.debug_bounds("environment-line").is_none());
    choose("Staging", cx);
    let line = cx.debug_bounds("environment-line").expect("no line");
    assert_eq!(line.size.width, px(1280.));
    w.update_in(cx, |w, window, cx| {
        let off = crate::settings_dialog::Change::EnvironmentLine(false);
        assert!(w.apply_change(&off, window, cx).is_none());
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("environment-line").is_none());
}

// Sending several requests together.

/// The shop collection open with its requests going to `port`, and the list
/// focused.
fn open_with_server<'a>(
    f: &Fixture,
    port: u16,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let file = f.root.join("environments/local.butter");
    let text = fs::read_to_string(&file).unwrap();
    let local = text.replace("http://localhost:8080", &format!("http://127.0.0.1:{port}"));
    assert_ne!(local, text);
    fs::write(file, local).unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    // The engine answers from threads of its own.
    cx.executor().allow_parking();
    session(&w, cx).update(cx, |s, cx| s.set_environment(Some("local"), cx));
    focus_tree(&w, cx);
    (w, cx)
}

fn session(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Session> {
    cx.read_entity(w, |w, _| match &w.screen {
        Screen::Collection(open) => open.session.clone(),
        _ => panic!("no collection open"),
    })
}

/// The results shown.
fn results(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TogetherView> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_results().cloned(),
        _ => None,
    })
    .expect("no results shown")
}

/// The rows of the results shown, once `done` holds for them.
fn rows_when(
    w: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    done: impl Fn(&TogetherView) -> bool,
) -> Vec<String> {
    let view = results(w, cx);
    for _ in 0..500 {
        cx.run_until_parked();
        if cx.read_entity(&view, |v, _| done(v)) {
            return cx.read_entity(&view, |v, _| v.lines());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!(
        "still waiting after 5 seconds: {:?}",
        cx.read_entity(&view, |v, _| v.lines())
    );
}

/// The rows of the results shown, once all have ended.
fn finished(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    rows_when(w, cx, |v| !v.is_sending())
}

fn tab_names(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => {
            let editor = open.editor.read(cx);
            editor
                .open_paths(cx)
                .iter()
                .map(|p| p.display().to_string())
                .collect()
        }
        _ => Vec::new(),
    })
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let button = cx.debug_bounds(selector).expect("no such button");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

/// Answers everything but `/health`.
fn all_but_health(head: &str) -> Option<Vec<u8>> {
    (!head.starts_with("GET /health")).then(|| json_reply("{}"))
}

/// The start lines of the requests `server` got, sorted.
fn received(server: &TestServer) -> Vec<String> {
    let mut lines: Vec<String> = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.lines().next().unwrap().to_owned())
        .collect();
    lines.sort();
    lines
}

#[gpui::test]
fn requests_selected_in_the_list_are_sent_together_in_one_tab(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    // Health check is open, with an edit that isn't saved.
    cx.simulate_keystrokes("end enter ctrl-l end");
    cx.simulate_input("?deep=1");
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    let rows = [
        "List orders: 200 OK",
        "Create order: 200 OK",
        "Health check: 200 OK",
    ];
    assert_eq!(finished(&w, cx), rows);
    // The edit was sent, and stays unsaved in its own tab.
    let sent = [
        "GET /health?deep=1 HTTP/1.1",
        "GET /orders?status=open HTTP/1.1",
        "POST /orders HTTP/1.1",
    ];
    assert_eq!(received(&server), sent);
    assert_eq!(unsaved(&w, cx), 1);
    let tabs = ["health.butter", ".butter/together/1"];
    assert_eq!(tab_names(&w, cx), tabs);
    wait_for_history(&w, 3, cx);
    assert_eq!(history_len(&w, cx), 3);

    // The same keys send them again, in the same tab.
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(finished(&w, cx), rows);
    assert_eq!(received(&server).len(), 6);
    assert_eq!(tab_names(&w, cx), tabs);
    wait_for_history(&w, 6, cx);
    // So does sending them from the list.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(finished(&w, cx), rows);
    assert_eq!(received(&server).len(), 9);
    assert_eq!(tab_names(&w, cx), tabs);
}

#[gpui::test]
fn the_row_selected_shows_its_response_and_opens_its_request(cx: &mut TestAppContext) {
    let server = serve(|head| {
        Some(json_reply(if head.starts_with("GET /health") {
            "[1]"
        } else {
            "{}"
        }))
    });
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    finished(&w, cx);
    let view = results(&w, cx);
    let shown_response = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.read_entity(&view, |v, cx| v.response().read(cx).summary())
    };
    assert_eq!(shown_response(cx), "200 OK · 2 B");
    cx.simulate_keystrokes("end");
    assert_eq!(shown_response(cx), "200 OK · 3 B");
    cx.simulate_keystrokes("up");
    assert_eq!(shown_response(cx), "200 OK · 2 B");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    let request = shown(&w, cx).expect("the request didn't open");
    let path = cx.read_entity(&request, |v, _| v.path().to_owned());
    assert_eq!(path, Path::new("health.butter"));
}

#[gpui::test]
fn one_or_all_of_those_on_their_way_can_be_cancelled(cx: &mut TestAppContext) {
    let server = serve(|head| head.starts_with("POST").then(|| json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    rows_when(&w, cx, |v| {
        v.lines()
            == [
                "List orders: Sending",
                "Create order: 200 OK",
                "Health check: Sending",
            ]
    });
    let view = results(&w, cx);
    assert_eq!(
        cx.read_entity(&view, |v, _| v.summary_text()),
        ["1 of 3 finished"]
    );
    // Sending again waits for them.
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    view.update(cx, |v, cx| v.cancel(2, cx));
    assert_eq!(
        cx.read_entity(&view, |v, _| v.lines()),
        [
            "List orders: Sending",
            "Create order: 200 OK",
            "Health check: Canceled"
        ]
    );
    click("cancel-all", cx);
    assert_eq!(finished(&w, cx)[0], "List orders: Canceled");
    assert_eq!(received(&server).len(), 3);
    let summary = cx.read_entity(&view, |v, _| v.summary_text());
    assert_eq!(summary[0], "2 canceled");
    // Only the one that was answered is kept.
    wait_for_history(&w, 1, cx);
    assert_eq!(history_len(&w, cx), 1);
}

#[gpui::test]
fn results_on_their_way_are_not_replaced(cx: &mut TestAppContext) {
    let server = serve(all_but_health);
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    rows_when(&w, cx, |v| v.lines()[2] == "Health check: Sending");
    let busy = results(&w, cx);
    // Others sent meanwhile get a tab of their own.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert_ne!(results(&w, cx), busy);
    assert_eq!(
        tab_names(&w, cx),
        [".butter/together/1", ".butter/together/2"]
    );
    assert!(cx.read_entity(&busy, |v, _| v.is_sending()));
}

#[gpui::test]
fn one_that_cannot_be_sent_says_why(cx: &mut TestAppContext) {
    let server = serve(|head| {
        Some(if head.starts_with("POST") {
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".to_vec()
        } else {
            json_reply("{}")
        })
    });
    let f = fixture(cx);
    let file = f.root.join("health.butter");
    let mut text = fs::read_to_string(&file).unwrap();
    text.push_str("\n[body]\ntype = \"file\"\nfiles = [{ path = \"missing.bin\" }]\n");
    fs::write(&file, text).unwrap();
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    let rows = finished(&w, cx);
    assert_eq!(rows[1], "Create order: 500 Internal Server Error");
    assert!(rows[2].starts_with("Health check: Not sent ("), "{rows:?}");
    assert!(rows[2].contains("missing.bin"), "{rows:?}");
    let view = results(&w, cx);
    let summary = cx.read_entity(&view, |v, _| v.summary_text());
    assert_eq!(summary[..2], ["1 error", "1 not sent"]);
    assert_eq!(received(&server).len(), 2);
}

#[gpui::test]
fn closing_the_results_leaves_the_requests_on_their_way(cx: &mut TestAppContext) {
    let server = serve(|_| {
        // Long enough to still be on their way on a busy machine.
        std::thread::sleep(Duration::from_millis(500));
        Some(json_reply("{}"))
    });
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    cx.run_until_parked();
    assert!(results(&w, cx).read_with(cx, |v, _| v.is_sending()));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert_eq!(tab_names(&w, cx), Vec::<String>::new());
    wait_for_history(&w, 3, cx);
    assert_eq!(history_len(&w, cx), 3);
}

#[gpui::test]
fn the_results_have_names_for_screen_readers(cx: &mut TestAppContext) {
    let server = serve(all_but_health);
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    rows_when(&w, cx, |v| v.summary_text() == ["2 of 3 finished"]);
    let missing = unnamed("results", &a11y_tree(cx));
    assert_eq!(missing, Vec::<String>::new());
}

#[gpui::test]
fn sending_several_asks_once_when_the_environment_wants_it(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    session(&w, cx).update(cx, |s, cx| s.set_confirms("local", true, cx).unwrap());
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(received(&server), Vec::<String>::new());
    assert_eq!(tab_names(&w, cx), Vec::<String>::new());

    focus_tree(&w, cx);
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(finished(&w, cx).len(), 3);
    assert_eq!(received(&server).len(), 3);

    // Sending them again asks again.
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    cx.simulate_keystrokes("enter");
    assert_eq!(finished(&w, cx).len(), 3);
    assert_eq!(received(&server).len(), 6);
    assert_eq!(tab_names(&w, cx), [".butter/together/1"]);
}

#[gpui::test]
fn without_tabs_the_results_stay_to_come_back_to(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    w.update(cx, |w, cx| {
        w.with_editor(cx, |e, cx| e.set_mode(crate::settings::TabMode::None, cx));
    });
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    cx.run_until_parked();
    let rows = finished(&w, cx);
    assert_eq!(rows.len(), 3, "{rows:?}");
    // Open one of them, then go back.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(&w, cx).is_some());
    w.update_in(cx, |w, window, cx| {
        w.with_editor(cx, |e, cx| e.go_back(window, cx));
    });
    assert_eq!(finished(&w, cx), rows);
}

#[gpui::test]
fn sending_several_asks_once_about_python_scripts(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    for script in ["health.post.py", "orders/list-orders.post.py"] {
        fs::write(f.root.join(script), "print('hi')\n").unwrap();
    }
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(received(&server), Vec::<String>::new());
    let refuse = cx.debug_bounds("dialog-cancel").expect("no such button");
    cx.simulate_click(refuse.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(finished(&w, cx).len(), 3);
    assert_eq!(received(&server).len(), 3);
}

// Sending one request several times.

#[gpui::test]
fn one_request_is_sent_as_many_times_as_asked(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    // Its unsaved edit is sent too.
    cx.simulate_keystrokes("end enter ctrl-l end");
    cx.simulate_input("?deep=1");
    focus_tree(&w, cx);
    cx.simulate_keystrokes("ctrl-alt-enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    let missing = unnamed("send several", &a11y_tree(cx));
    assert_eq!(missing, Vec::<String>::new());
    // The number offered is selected: typing replaces it.
    cx.simulate_input("3");
    cx.simulate_keystrokes("enter");
    let rows = [
        "Health check #1: 200 OK",
        "Health check #2: 200 OK",
        "Health check #3: 200 OK",
    ];
    assert_eq!(finished(&w, cx), rows);
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(received(&server), ["GET /health?deep=1 HTTP/1.1"; 3]);
    let view = results(&w, cx);
    let name = cx.read_entity(&view, |v, _| v.name());
    assert_eq!(name, "Health check × 3");
    wait_for_history(&w, 3, cx);
    assert_eq!(history_len(&w, cx), 3);

    // Again: all three.
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(finished(&w, cx), rows);
    assert_eq!(received(&server).len(), 6);
    // Asked from the results, it offers the last number.
    cx.simulate_keystrokes("ctrl-alt-enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert_eq!(finished(&w, cx), rows);
    assert_eq!(received(&server).len(), 9);
    // Once is a number of times too.
    cx.simulate_keystrokes("ctrl-alt-enter");
    cx.run_until_parked();
    cx.simulate_input("1");
    cx.simulate_keystrokes("enter");
    assert_eq!(finished(&w, cx), ["Health check: 200 OK"]);
    assert_eq!(received(&server).len(), 10);
}

#[gpui::test]
fn a_number_that_is_not_one_sends_nothing(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end ctrl-alt-enter");
    cx.run_until_parked();
    cx.simulate_input("0");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    cx.simulate_keystrokes("escape escape");
    cx.run_until_parked();
    assert!(!cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(tab_names(&w, cx), Vec::<String>::new());
    assert_eq!(received(&server), Vec::<String>::new());
}

#[gpui::test]
fn sending_one_several_times_asks_once_where_that_is_wanted(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    session(&w, cx).update(cx, |s, cx| s.set_confirms("local", true, cx).unwrap());
    cx.simulate_keystrokes("end ctrl-alt-enter");
    cx.run_until_parked();
    cx.simulate_input("4");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.update(gpui_component::WindowExt::has_active_dialog));
    assert_eq!(received(&server), Vec::<String>::new());
    cx.simulate_keystrokes("enter");
    assert_eq!(finished(&w, cx).len(), 4);
    assert_eq!(received(&server).len(), 4);
}

fn sidebar_open(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.read_entity(w, |w, _| w.sidebar_open)
}

/// Whether the focus is on the tab shown, or in it.
fn tab_focused(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    let tab = active_tab(w, cx).expect("no tab shown");
    cx.update(|window, cx| tab.focus_handle(cx).contains_focused(window, cx))
}

#[gpui::test]
fn shortcuts_keep_working_once_the_sidebar_is_hidden(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);

    // Without a tab, from the requests and from the history.
    for list in ["ctrl-0", "ctrl-h"] {
        cx.simulate_keystrokes(list);
        assert!(sidebar_open(&w, cx));
        cx.simulate_keystrokes("ctrl-b");
        assert!(!sidebar_open(&w, cx), "{list}");
        cx.simulate_keystrokes("ctrl-b");
        assert!(sidebar_open(&w, cx), "{list}");
    }

    // With one, the focus goes to it.
    cx.simulate_keystrokes("ctrl-0 end enter");
    cx.run_until_parked();
    for list in ["ctrl-0", "ctrl-h"] {
        cx.simulate_keystrokes(list);
        cx.run_until_parked();
        assert!(!tab_focused(&w, cx), "{list}");
        cx.simulate_keystrokes("ctrl-b");
        assert!(!sidebar_open(&w, cx), "{list}");
        assert!(tab_focused(&w, cx), "{list}");
        // The same list comes back, with the focus in it.
        cx.simulate_keystrokes(list);
        assert!(sidebar_open(&w, cx), "{list}");
        assert!(!tab_focused(&w, cx), "{list}");
    }
}

#[gpui::test]
fn hiding_the_sidebar_leaves_the_focus_in_a_field(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-l ctrl-a");
    cx.simulate_keystrokes("ctrl-b");
    assert!(!sidebar_open(&w, cx));
    cx.simulate_input("http://example.test/typed");
    let view = shown(&w, cx).unwrap();
    assert_eq!(
        cx.read_entity(&view, |v, _| v.url().to_owned()),
        "http://example.test/typed"
    );
}

#[gpui::test]
fn shortcuts_keep_working_once_a_tab_is_closed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-l");
    cx.run_until_parked();
    assert!(tab_focused(&w, cx));
    cx.simulate_keystrokes("ctrl-w");
    cx.run_until_parked();
    assert!(active_tab(&w, cx).is_none());
    cx.simulate_keystrokes("ctrl-b");
    assert!(!sidebar_open(&w, cx));
}

#[gpui::test]
fn a_send_without_an_environment_offers_to_choose_one(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply(r#"{"ok":true}"#)));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    let session = session(&w, cx);
    session.update(cx, |s, cx| s.set_environment(None, cx));
    cx.simulate_keystrokes("end enter ctrl-enter");
    let view = shown(&w, cx).unwrap();
    wait_for_response(&view, cx);
    let response = cx.read_entity(&view, |v, _| v.response().clone());
    assert_eq!(
        cx.read_entity(&response, |r, _| r.warnings()),
        [
            "{{baseUrl}} has no value in the URL, because no environment is chosen. It is set in local and Staging."
        ]
    );
    assert!(server.requests.lock().unwrap().is_empty());

    // The button opens the menu, and the first environment follows "No
    // environment".
    click("choose-environment", cx);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&session, |s, _| s.environment().map(str::to_owned)),
        Some("local".to_owned())
    );
    cx.simulate_keystrokes("ctrl-enter");
    wait_for_response(&view, cx);
    assert_eq!(server.requests.lock().unwrap().len(), 1);
    assert!(cx.debug_bounds("choose-environment").is_none());
}

#[gpui::test]
fn a_menu_closes_when_the_focus_leaves_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let open = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        !labels(&a11y_tree(cx), "MenuItem").is_empty()
    };
    focus_tree(&w, cx);
    cx.simulate_keystrokes("end enter ctrl-e");
    assert!(open(cx));
    // Another window in front leaves it open.
    cx.deactivate_window();
    assert!(open(cx));
    cx.update(|window, _| window.activate_window());
    assert!(open(cx));
    cx.simulate_keystrokes("ctrl-l");
    assert!(!open(cx));
    // The focus stays where the shortcut put it.
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("http://typed.test");
    let view = shown(&w, cx).unwrap();
    assert_eq!(
        cx.read_entity(&view, |v, _| v.url().to_owned()),
        "http://typed.test"
    );

    // Escape and the shortcut still close it.
    for close in ["escape", "ctrl-e"] {
        cx.simulate_keystrokes("ctrl-e");
        assert!(open(cx), "{close}");
        cx.simulate_keystrokes(close);
        assert!(!open(cx), "{close}");
    }
}

#[gpui::test]
fn enter_without_a_name_keeps_the_new_collection_dialog(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (_, cx) = window(Some(f.root.clone()), cx);
    let shows = |text: &str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        a11y_tree(cx).to_string().contains(text)
    };
    cx.dispatch_action(crate::actions::NewCollection);
    assert!(shows("New collection", cx));
    cx.simulate_keystrokes("enter");
    // The form's own tests check the message it shows.
    assert!(shows("New collection", cx));
    // With a name, Enter makes it, next to the one open, and opens it.
    cx.simulate_input("Second Shop");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(f.dir.path().join("second-shop/collection.butter").is_file());
    assert_eq!(title(cx), "Second Shop — Butter");
}

#[gpui::test]
fn the_sidebar_is_dragged_wider_and_stays_so(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let left = gpui::MouseButton::Left;
    let none = gpui::Modifiers::none();
    let width =
        |cx: &mut VisualTestContext| f32::from(cx.debug_bounds("sidebar").unwrap().size.width);
    {
        let (_w, cx) = window(Some(f.root.clone()), cx);
        assert_eq!(width(cx), crate::layout::SIDEBAR);
        let edge = cx.debug_bounds("sidebar-edge").unwrap().center();
        cx.simulate_mouse_down(edge, left, none);
        for x in [300., 350., 400.] {
            cx.simulate_mouse_move(gpui::point(px(x), edge.y), left, none);
        }
        cx.simulate_mouse_up(gpui::point(px(400.), edge.y), left, none);
        cx.run_until_parked();
        assert_eq!(width(cx), 400.);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
    // The next window has it too, until its edge is double-clicked.
    let (_w, cx) = window(Some(f.root.clone()), cx);
    assert_eq!(width(cx), 400.);
    let edge = cx.debug_bounds("sidebar-edge").unwrap().center();
    for click_count in [1, 2] {
        cx.simulate_event(gpui::MouseDownEvent {
            position: edge,
            modifiers: none,
            button: left,
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: edge,
            modifiers: none,
            button: left,
            click_count,
        });
    }
    cx.run_until_parked();
    assert_eq!(width(cx), crate::layout::SIDEBAR);
}

/// Protects `local` with the password `butter`.
fn protect_local(w: &Entity<Workspace>, cx: &mut VisualTestContext) {
    session(w, cx).update(cx, |s, cx| {
        s.protection()
            .protect(
                "local",
                "butter",
                &["password".to_owned()],
                &s.open_places()(),
            )
            .unwrap();
        s.protection_changed(cx);
    });
    cx.run_until_parked();
}

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(gpui_component::WindowExt::has_active_dialog)
}

#[gpui::test]
fn a_protected_environment_is_unlocked_before_sending(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    protect_local(&w, cx);

    // health is a GET: once unlocked, it is sent straight away.
    cx.simulate_keystrokes("end enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert!(has_dialog(cx));
    cx.simulate_input("margarine");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(has_dialog(cx));
    assert_eq!(received(&server), Vec::<String>::new());
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input("butter");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!has_dialog(cx));
    for _ in 0..200 {
        if !received(&server).is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        cx.run_until_parked();
    }
    assert_eq!(received(&server), ["GET /health HTTP/1.1"]);

    let session = session(&w, cx);
    let asks = |method, cx: &mut VisualTestContext| {
        session.read_with(cx, |s, _| s.asks_to_send("local", [Some(method)]))
    };
    assert!(!asks(Method::Get, cx));
    assert!(asks(Method::Post, cx));
    assert!(asks(Method::Delete, cx));
}

#[gpui::test]
fn sending_together_unlocks_first_and_escape_sends_nothing(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    protect_local(&w, cx);
    cx.simulate_keystrokes("end shift-up shift-up ctrl-enter");
    cx.run_until_parked();
    assert!(has_dialog(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!has_dialog(cx));
    assert_eq!(received(&server), Vec::<String>::new());
    assert!(session(&w, cx).read_with(cx, |s, _| s.is_locked("local")));
}
