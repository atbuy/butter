//! The command palette: what it offers, finds and runs.

use gpui::WeakEntity;
use gpui_component::WindowExt;

use super::*;
use crate::palette::Palette;

/// Opens the palette with its shortcut.
fn open_palette(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> WeakEntity<Palette> {
    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    let palette = w.read_with(cx, |w, _| w.palette());
    palette.expect("the palette didn't open").downgrade()
}

fn is_open(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(WindowExt::has_active_dialog)
}

/// The rows, headings with a `#` and the selected one with a `>`.
fn rows(palette: &WeakEntity<Palette>, cx: &mut VisualTestContext) -> Vec<String> {
    let palette = palette.upgrade().expect("the palette is closed");
    palette.read_with(cx, Palette::row_texts)
}

/// Opens the palette, types `text` and presses Enter.
fn run(w: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) {
    let palette = open_palette(w, cx);
    cx.simulate_input(text);
    cx.run_until_parked();
    let rows = rows(&palette, cx);
    assert!(
        rows[0].to_lowercase().starts_with(&format!("> {text}")),
        "{rows:?}"
    );
    cx.simulate_keystrokes("enter");
    assert!(!is_open(cx));
}

fn has(rows: &[String], text: &str) -> bool {
    rows.iter().any(|r| r.trim_start_matches("> ") == text)
}

#[gpui::test]
fn a_request_is_found_and_opened(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let palette = open_palette(&w, cx);
    cx.simulate_input("order create");
    cx.run_until_parked();
    assert_eq!(rows(&palette, cx), ["> Create order"]);
    cx.simulate_keystrokes("enter");
    assert!(!is_open(cx));
    assert_eq!(tab_names(&w, cx), ["orders/create-order.butter"]);
    // Its lists went with it.
    assert!(palette.upgrade().is_none());

    // The keyboard is in the request: its shortcuts work at once.
    let view = shown(&w, cx).unwrap();
    assert!(cx.update(|window, cx| view.focus_handle(cx).contains_focused(window, cx)));
}

#[gpui::test]
fn commands_are_listed_under_what_they_act_on(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("orders/list-orders.butter")), cx);
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    let headings: Vec<&str> = all.iter().filter_map(|r| r.strip_prefix("# ")).collect();
    assert_eq!(headings, ["List orders", "Shop API", "Butter"]);
    assert_eq!(all[1], "> Send request");
    for wanted in [
        "Copy as cURL",
        "Rename",
        "Convert the collection",
        "Open settings",
    ] {
        assert!(has(&all, wanted), "{wanted}: {all:?}");
    }
    // What would do nothing now is left out: nothing was sent, changed or
    // closed, and there is no folder or repository.
    for unwanted in [
        "Run folder",
        "Git history",
        "Save",
        "Show the raw response",
        "Reopen the closed tab",
        "Search requests and commands",
    ] {
        assert!(!has(&all, unwanted), "{unwanted}: {all:?}");
    }
}

#[gpui::test]
fn the_arrow_keys_pass_over_headings(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    cx.simulate_keystrokes("alt-1");
    run(&w, "list orders", cx);
    let palette = open_palette(&w, cx);
    let selected = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        rows(&palette, cx)
            .into_iter()
            .find(|r| r.starts_with("> "))
            .unwrap()
    };
    // The request seen before comes first; the one shown isn't "recent".
    assert_eq!(
        rows(&palette, cx)[..3],
        ["# Recent", "> Health check", "# List orders"]
    );
    cx.simulate_keystrokes("up");
    assert_eq!(selected(cx), "> Health check");
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx), "> Send request");
    cx.simulate_keystrokes("up");
    assert_eq!(selected(cx), "> Health check");
    cx.simulate_keystrokes("pagedown pagedown pagedown pagedown pagedown pagedown pagedown");
    assert_eq!(selected(cx), "> Quit");
    cx.simulate_keystrokes("down");
    assert_eq!(selected(cx), "> Quit");
}

#[gpui::test]
fn closing_gives_the_focus_back(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    focus_tree(&w, cx);
    let focused = cx.update(|window, cx| window.focused(cx));
    for close in ["escape", "ctrl-p"] {
        open_palette(&w, cx);
        cx.simulate_input("ord");
        assert!(is_open(cx));
        cx.simulate_keystrokes(close);
        assert!(!is_open(cx), "{close}");
        assert_eq!(cx.update(|window, cx| window.focused(cx)), focused);
    }
}

#[gpui::test]
fn commands_act_on_what_is_selected_in_the_list(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("orders/list-orders.butter")), cx);
    focus_tree(&w, cx);
    // Folders come first, so the last row is a request.
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert!(has(&all, "# Health check"), "{all:?}");
    // The tab shown is another request, and has its commands apart.
    assert!(has(&all, "# List orders"), "{all:?}");
    cx.simulate_keystrokes("escape");
    run(&w, "copy as curl", cx);
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.contains("/health"), "{copied}");

    // A folder, below the API spec and the mock server.
    focus_tree(&w, cx);
    cx.simulate_keystrokes("home down down");
    cx.run_until_parked();
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert!(has(&all, "Run folder"), "{all:?}");
    assert!(!has(&all, "Copy as cURL"), "{all:?}");
    cx.simulate_keystrokes("escape");
    run(&w, "folder settings", cx);
    assert!(matches!(
        active_tab(&w, cx),
        Some(crate::editor::TabView::Settings(_))
    ));
}

#[gpui::test]
fn requests_selected_together_are_sent_together(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    cx.simulate_keystrokes("end shift-up shift-up");
    cx.run_until_parked();
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert_eq!(all[..2], ["# 3 requests", "> Send together"], "{all:?}");
    assert!(!has(&all, "Rename"), "{all:?}");
    cx.simulate_keystrokes("escape");
    run(&w, "send", cx);
    assert_eq!(finished(&w, cx).len(), 3);
}

#[gpui::test]
fn a_request_is_sent_from_the_palette(cx: &mut TestAppContext) {
    let server = serve(|_| Some(json_reply("{}")));
    let f = fixture(cx);
    let (w, cx) = open_with_server(&f, server.port, cx);
    open_palette(&w, cx);
    cx.simulate_input("health");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    assert!(!is_open(cx));
    let view = shown(&w, cx).unwrap();
    wait_for_response(&view, cx);
    assert_eq!(received(&server), ["GET /health HTTP/1.1"]);

    // And its result is there the next time.
    let palette = open_palette(&w, cx).upgrade().unwrap();
    let last = palette.read_with(cx, |p, cx| p.last_result(Path::new("health.butter"), cx));
    assert_eq!(last.as_deref(), Some("200 OK"));
}

#[gpui::test]
fn the_code_to_copy_is_shown_without_secrets(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    cx.executor().allow_parking();
    let palette = open_palette(&w, cx);
    cx.simulate_input("copy as python");
    wait_until(cx, |cx| {
        let palette = palette.upgrade().unwrap();
        palette.read_with(cx, |p, _| p.code().is_some())
    });
    let palette = palette.upgrade().unwrap();
    let code = palette.read_with(cx, |p, _| p.code()).unwrap().unwrap();
    assert!(code.contains("requests.get("), "{code}");

    // The buttons of a request copy it without opening it.
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("list orders");
    cx.run_until_parked();
    drop(palette);
    click("palette-copy", cx);
    assert!(!is_open(cx));
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(copied.starts_with("curl '{{baseUrl}}/orders"), "{copied}");
    assert_eq!(tab_names(&w, cx), ["health.butter"]);
}

#[gpui::test]
fn a_name_that_is_not_found_makes_a_request(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    let palette = open_palette(&w, cx);
    cx.simulate_input("Gift cards");
    cx.run_until_parked();
    assert_eq!(rows(&palette, cx), ["> New request “Gift cards”"]);
    cx.simulate_keystrokes("enter");
    assert!(!is_open(cx));
    wait_until(cx, |cx| tab_names(&w, cx).len() == 2);
    let made = shown(&w, cx).unwrap();
    assert_eq!(made.read_with(cx, |v, _| v.name().to_owned()), "Gift cards");
    assert!(f.root.join(&tab_names(&w, cx)[1]).exists());
}

#[gpui::test]
fn commands_with_a_dialog_of_their_own_open_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    for command in [
        "delete",
        "convert",
        "export",
        "send several",
        "open settings",
    ] {
        open_palette(&w, cx);
        cx.simulate_input(command);
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert!(is_open(cx), "{command}");
        cx.update(WindowExt::close_dialog);
        assert!(!is_open(cx), "{command}");
    }
    // Delete only asked.
    assert!(f.root.join("health.butter").exists());
}

#[gpui::test]
fn renaming_shows_the_list_when_it_is_hidden(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    run(&w, "show or hide", cx);
    assert!(!sidebar_open(&w, cx));
    run(&w, "rename", cx);
    assert!(sidebar_open(&w, cx));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Alive");
    cx.simulate_keystrokes("enter");
    wait_until(cx, |cx| {
        shown(&w, cx).is_some_and(|v| v.read_with(cx, |v, _| v.name() == "Alive"))
    });
    // That isn't an edit, let alone one that was also made elsewhere.
    let view = shown(&w, cx).unwrap();
    view.read_with(cx, |v, _| assert!(!v.is_dirty() && !v.has_conflict()));
    // What is edited next is saved to the new file.
    view.update(cx, |view, cx| {
        view.set_method(butter_core::model::Method::Delete, cx);
        view.save(cx).detach();
    });
    wait_until(cx, |cx| !view.read_with(cx, |v, _| v.is_dirty()));
    let text = fs::read_to_string(f.root.join("alive.butter")).unwrap();
    assert!(text.contains("DELETE"), "{text}");
}

#[gpui::test]
fn the_start_screen_has_the_commands_that_work_there(cx: &mut TestAppContext) {
    fixture(cx);
    let (w, cx) = window(None, cx);
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert_eq!(all[0], "# Butter");
    assert!(has(&all, "Open settings"), "{all:?}");
    assert!(!has(&all, "New request"), "{all:?}");
    // There is nowhere to make a request.
    cx.simulate_input("zzz");
    cx.run_until_parked();
    assert_eq!(rows(&palette, cx), [""; 0]);
    cx.simulate_keystrokes("enter");
    assert!(is_open(cx));
}

#[gpui::test]
fn a_changed_shortcut_opens_and_closes_it(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.update(|_, cx| {
        let mut keys = crate::keymap::UserKeys::default();
        let open = crate::keymap::command("commandPalette").unwrap();
        keys.assign(open, "ctrl-j");
        cx.set_global(keys);
        crate::keymap::apply(cx);
    });
    cx.simulate_keystrokes("ctrl-p");
    assert!(!is_open(cx));
    cx.simulate_keystrokes("ctrl-j");
    assert!(is_open(cx));
    cx.simulate_keystrokes("ctrl-j");
    assert!(!is_open(cx));
    drop(w);
}

#[gpui::test]
fn vim_mode_keeps_the_shortcut_while_an_editor_is_focused(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("orders/create-order.butter")), cx);
    cx.update(|_, cx| crate::vim_mode::set_on(true, cx));
    // In the editor of its body.
    let view = shown(&w, cx).unwrap();
    let (body, _, _) = view.read_with(cx, |v, _| v.editors());
    let code = body.read_with(cx, |b, _| b.code().unwrap());
    let handle = code.read_with(cx, crate::code_editor::CodeEditor::focus_handle);
    cx.update(|window, cx| window.focus(&handle, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-p");
    assert!(!is_open(cx));
    // Elsewhere it opens, and its own field is typed in as always.
    focus_tree(&w, cx);
    run(&w, "health", cx);
}

#[gpui::test]
fn it_reads_as_a_list_with_names(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    for text in ["", "orders", "nothing like it"] {
        open_palette(&w, cx);
        cx.simulate_input(text);
        cx.run_until_parked();
        let tree = a11y_tree(cx);
        assert_eq!(unnamed("palette", &tree), [""; 0]);
        let options = labels(&tree, "ListBoxOption");
        match text {
            "orders" => assert!(
                options.contains(&"GET List orders".to_owned()),
                "{options:?}"
            ),
            "" => assert!(options.contains(&"Send request".to_owned()), "{options:?}"),
            _ => assert_eq!(options, ["New request “nothing like it”"]),
        }
        cx.simulate_keystrokes("escape");
        assert!(!is_open(cx));
    }
}

#[gpui::test]
fn a_small_window_keeps_the_list_and_the_buttons(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("health.butter")), cx);
    cx.simulate_resize(size(px(560.), px(360.)));
    cx.run_until_parked();
    open_palette(&w, cx);
    let button = cx.debug_bounds("palette-main").unwrap();
    assert!(
        button.right() <= px(560.) && button.bottom() <= px(360.),
        "{button:?}"
    );
    assert!(cx.debug_bounds("palette-row-1").is_some());
}

#[gpui::test]
fn an_example_shown_has_its_own_commands(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.join("orders/list-orders.butter")), cx);
    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert!(has(&all, "New example"), "{all:?}");
    assert!(!has(&all, "Open the example as a request"), "{all:?}");
    assert!(!has(&all, "Save the response as an example"), "{all:?}");
    cx.simulate_input("new example");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("None left");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let palette = open_palette(&w, cx);
    let all = rows(&palette, cx);
    assert!(has(&all, "# None left"), "{all:?}");
    for wanted in [
        "Open the example as a request",
        "New example",
        "Rename",
        "Delete",
    ] {
        assert!(has(&all, wanted), "{wanted}: {all:?}");
    }
    assert!(!has(&all, "Send request"), "{all:?}");
}
