//! AI agents: turning them on, connecting them, and what they may do with a
//! collection.

use butter_core::agent::live::{Answer, Ask, Changed, Did, FileChange, Item, Live};
use butter_core::agent::{Access, Agents, FileChanges, Permissions};
use butter_core::local::{ProxyMode, ProxySetting};
use gpui_component::WindowExt;

use super::*;
use crate::agents_view::AgentsView;
use crate::settings_dialog::{Section as Page, SettingsDialog};
use crate::settings_view::{Section as Tab, SettingsView};

fn file(f: &Fixture) -> PathBuf {
    f.dir.path().join("home/.local/state/butter/agents.json")
}

/// What is kept, as `butter mcp` would read it.
fn kept(f: &Fixture) -> Permissions {
    Agents::load(&file(f)).unwrap().permissions(&f.root)
}

fn page(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsDialog> {
    w.update_in(cx, |w, window, cx| {
        w.open_settings(Page::Agents, window, cx);
    });
    cx.run_until_parked();
    cx.read_entity(w, |w, _| w.settings_dialog.as_ref().unwrap().0.clone())
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing drawn for {selector}"));
    cx.simulate_click(at.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

fn collection_settings(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::actions::CollectionSettings), cx);
    });
    cx.run_until_parked();
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_settings().cloned(),
        _ => None,
    })
    .expect("no settings shown")
}

/// Turns agents on and shows the collection's Agents tab.
fn agents_tab(
    w: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> (Entity<SettingsView>, Entity<AgentsView>) {
    cx.update(|_, cx| crate::agents::enable(true, cx).unwrap());
    let settings = collection_settings(w, cx);
    settings.update(cx, |s, cx| s.show_section(Tab::Agents, cx));
    cx.run_until_parked();
    let view = cx.read_entity(&settings, |s, _| s.agents().unwrap());
    (settings, view)
}

fn has_tab(settings: &Entity<SettingsView>, cx: &mut VisualTestContext) -> bool {
    cx.read_entity(settings, |s, cx| s.has_section("Agents", cx))
}

#[gpui::test]
fn nothing_about_agents_shows_until_they_are_turned_on(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let settings = collection_settings(&w, cx);
    assert!(!has_tab(&settings, cx));
    assert!(!file(&f).exists());

    let dialog = page(&w, cx);
    assert!(cx.debug_bounds("agent-permissions").is_none());
    let agents = cx.read_entity(&dialog, |d, _| d.agents());
    agents.update(cx, |page, cx| page.enable(true, cx));
    assert!(Agents::load(&file(&f)).unwrap().enabled);
    // On allows nothing by itself.
    assert_eq!(kept(&f), Permissions::default());

    // The button leads to the collection's tab.
    click("agent-permissions", cx);
    assert!(!cx.update(WindowExt::has_active_dialog));
    assert_eq!(cx.read_entity(&settings, |s, _| s.section()), Tab::Agents);
    assert!(has_tab(&settings, cx));

    // Turning them off hides it again and keeps the choices.
    click("access-local-Allow", cx);
    cx.update(|_, cx| crate::agents::enable(false, cx).unwrap());
    cx.run_until_parked();
    assert!(!has_tab(&settings, cx));
    assert!(cx.debug_bounds("access-local-Allow").is_none());
    assert_eq!(kept(&f).rule(Some("local")).access, Access::Allow);
}

#[gpui::test]
fn turning_an_environment_on_keeps_the_hosts_in_use_then(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    agents_tab(&w, cx);
    click("access-local-Read", cx);
    click("access-Staging-Allow", cx);
    let rule = kept(&f).rule(Some("local"));
    assert_eq!(rule.access, Access::Read);
    assert_eq!(rule.hosts, ["localhost:8080"]);
    let staging = kept(&f).rule(Some("staging"));
    assert_eq!(staging.hosts, ["api.staging.example.com"]);
    assert_eq!(kept(&f).rule(None).access, Access::Off);

    // An agent points the requests elsewhere: the hosts stay, also when the
    // environment is turned off and on.
    std::fs::write(
        f.root.join("environments/local.butter"),
        "vars = [\n  { name = \"baseUrl\", value = \"http://elsewhere.test\" },\n]\n",
    )
    .unwrap();
    let collection = butter_core::collection::Collection::open(&f.root).unwrap();
    let session = cx.read_entity(&w, |w, _| w.session().unwrap());
    session.update(cx, |s, cx| s.set_collection(collection.into(), cx));
    click("access-local-Off", cx);
    assert_eq!(kept(&f).rule(Some("local")).access, Access::Off);
    click("access-local-Allow", cx);
    let rule = kept(&f).rule(Some("local"));
    assert_eq!(rule.access, Access::Allow);
    assert_eq!(rule.hosts, ["localhost:8080"]);
    // None of it is in the collection.
    assert!(!f.root.join(".butter/agents.json").exists());
}

#[gpui::test]
fn turning_off_while_the_hosts_are_looked_for_wins(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let (_, view) = agents_tab(&w, cx);
    view.update(cx, |v, cx| {
        v.set_access(Some("local".into()), Access::Allow, cx);
        v.set_access(Some("local".into()), Access::Off, cx);
    });
    cx.run_until_parked();
    assert_eq!(kept(&f).rule(Some("local")).access, Access::Off);
}

#[gpui::test]
fn hosts_are_added_and_removed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let (_, view) = agents_tab(&w, cx);
    click("access-local-Allow", cx);
    let add = |text: &str, cx: &mut VisualTestContext| {
        view.update_in(cx, |v, window, cx| v.type_host("local", text, window, cx))
    };
    assert_eq!(add("https://API.example.com/v1", cx), None);
    assert_eq!(add("api.example.com", cx), None);
    // Every server at once, or none at all, isn't a host.
    assert!(add("*", cx).is_some());
    assert!(add("not a host", cx).is_some());
    let hosts = kept(&f).rule(Some("local")).hosts;
    assert_eq!(hosts, ["localhost:8080", "api.example.com"]);
}

#[gpui::test]
fn file_changes_and_dotenv_are_kept(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    agents_tab(&w, cx);
    assert_eq!(kept(&f).files, FileChanges::Tests);
    click("agent-files-None", cx);
    assert_eq!(kept(&f).files, FileChanges::None);
    cx.simulate_resize(size(px(1280.), px(1100.)));
    click("agent-dotenv-Use, but hide", cx);
    assert!(kept(&f).dotenv);
}

#[gpui::test]
fn a_protected_environment_has_no_choices(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let session = cx.read_entity(&w, |w, _| w.session().unwrap());
    session.update(cx, |s, cx| {
        let places = s.open_places()();
        s.protection()
            .protect("Staging", "butter", &[], &places)
            .unwrap();
        s.protection_changed(cx);
    });
    agents_tab(&w, cx);
    assert!(cx.debug_bounds("access-local-Allow").is_some());
    assert!(cx.debug_bounds("access-Staging-Allow").is_none());
}

#[gpui::test]
fn permissions_follow_a_renamed_environment(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    agents_tab(&w, cx);
    click("access-local-Allow", cx);
    let session = cx.read_entity(&w, |w, _| w.session().unwrap());
    session.update(cx, |s, cx| s.environment_renamed("local", "Dev", cx));
    assert_eq!(kept(&f).rule(Some("local")).access, Access::Off);
    assert_eq!(kept(&f).rule(Some("Dev")).access, Access::Allow);
    // One made later with the name of a deleted one starts fresh.
    session.update(cx, |s, cx| s.environment_deleted("Dev", cx));
    assert_eq!(kept(&f), Permissions::default());
}

#[gpui::test]
fn a_changed_proxy_waits_for_approval(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    agents_tab(&w, cx);
    cx.simulate_resize(size(px(1280.), px(1100.)));
    let session = cx.read_entity(&w, |w, _| w.session().unwrap());
    let set = |mode: ProxyMode, cx: &mut VisualTestContext| {
        session.update(cx, |s, cx| {
            let setting = ProxySetting {
                mode,
                url: "http://127.0.0.1:9090".into(),
                ..ProxySetting::default()
            };
            s.change_local(|local| local.set_proxy(setting), cx)
                .unwrap();
        });
        cx.run_until_parked();
    };
    set(ProxyMode::Off, cx);
    assert!(cx.debug_bounds("approve-Proxy").is_none());
    set(ProxyMode::Custom, cx);
    assert_eq!(kept(&f).connection.proxies(), [""; 0]);
    assert!(cx.debug_bounds("approve-Certificates").is_none());
    click("approve-Proxy", cx);
    assert_eq!(kept(&f).connection.proxies(), ["127.0.0.1:9090"]);
    assert!(cx.debug_bounds("approve-Proxy").is_none());
}

#[gpui::test]
fn an_agent_is_connected_after_showing_the_change(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let claude = f.dir.path().join("home/.claude.json");
    std::fs::create_dir_all(claude.parent().unwrap()).unwrap();
    let before = "{\n  \"theme\": \"dark\"\n}\n";
    std::fs::write(&claude, before).unwrap();
    let text = || std::fs::read_to_string(&claude).unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    let dialog = page(&w, cx);
    let agents = cx.read_entity(&dialog, |d, _| d.agents());
    agents.update(cx, |page, cx| page.enable(true, cx));
    cx.run_until_parked();
    // The others aren't on this computer.
    assert!(cx.debug_bounds("connect-Codex").is_none());

    // Escape goes back without changing anything, and then closes.
    click("connect-Claude Code", cx);
    assert!(cx.debug_bounds("connect").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("connect").is_none());
    assert!(cx.update(WindowExt::has_active_dialog));
    assert_eq!(text(), before);

    click("connect-Claude Code", cx);
    click("connect", cx);
    let json: serde_json::Value = serde_json::from_str(&text()).unwrap();
    assert_eq!(json["mcpServers"]["butter"]["command"], "butter");
    assert_eq!(json["theme"], "dark");
    click("disconnect-Claude Code", cx);
    assert_eq!(text(), before);
    assert!(cx.debug_bounds("connect-Claude Code").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!cx.update(WindowExt::has_active_dialog));
}

#[gpui::test]
fn a_damaged_file_allows_nothing_and_is_kept(cx: &mut TestAppContext) {
    let f = fixture(cx);
    std::fs::create_dir_all(file(&f).parent().unwrap()).unwrap();
    std::fs::write(file(&f), "{ damaged").unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    page(&w, cx);
    cx.update(|_, cx| {
        assert!(!crate::agents::enabled(cx));
        assert!(crate::agents::error(cx).is_some());
        assert!(crate::agents::enable(true, cx).is_err());
    });
    assert_eq!(std::fs::read_to_string(file(&f)).unwrap(), "{ damaged");
}

#[gpui::test]
fn every_control_about_agents_has_a_name(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let home = f.dir.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.simulate_resize(size(px(1280.), px(1100.)));
    agents_tab(&w, cx);
    click("access-local-Allow", cx);
    let mut missing = unnamed("agents tab", &a11y_tree(cx));
    page(&w, cx);
    missing.extend(unnamed("agents page", &a11y_tree(cx)));
    click("connect-Codex", cx);
    missing.extend(unnamed("connecting", &a11y_tree(cx)));
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

fn live(f: &Fixture) -> Live {
    Live::new(&file(f), &f.root)
}

fn item(path: &str, name: &str) -> Item {
    Item {
        path: path.to_owned(),
        name: name.to_owned(),
        method: "GET".to_owned(),
    }
}

/// Asks as an agent's server does, and gives what the user said.
fn ask(live: &Live) -> std::thread::JoinHandle<Answer> {
    let ask = Ask {
        id: String::new(),
        until: 0,
        agent: "Claude Code".into(),
        item: item("health.butter", "Health check"),
        environment: Some("local".into()),
        url: "http://localhost:8080/health".into(),
        headers: vec![("Accept".into(), "application/json".into())],
        body: r#"{"a":1}"#.into(),
    };
    let before = live.asks().len();
    let asking = {
        let live = live.clone();
        let wait = std::time::Duration::from_secs(40);
        std::thread::spawn(move || live.ask(ask, wait, || false).unwrap())
    };
    while live.asks().len() == before {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    asking
}

/// Reads what the server wrote, as the watcher has the app do.
fn look(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<crate::agents_bar::AgentsBar> {
    let bar = cx.read_entity(w, |w, _| w.agents_bar());
    bar.update(cx, crate::agents_bar::AgentsBar::refresh);
    cx.run_until_parked();
    bar
}

fn agent_page(w: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    cx.read_entity(w, |w, cx| match &w.screen {
        Screen::Collection(open) => {
            let view = open.editor.read(cx).active_agent()?;
            Some(view.read(cx).name().to_owned())
        }
        _ => None,
    })
}

#[gpui::test]
fn the_bar_is_there_only_while_agents_are_on(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    let live = live(&f);
    assert!(cx.debug_bounds("agents-bar").is_none());
    // Nothing is made for those who don't use agents.
    assert!(!live.dir().exists());

    cx.update(|_, cx| crate::agents::enable(true, cx).unwrap());
    cx.run_until_parked();
    assert!(live.is_open());
    click("agents-bar", cx);
    let bar = look(&w, cx);
    assert!(cx.read_entity(&bar, |b, _| b.is_open()));
    // Nothing is connected in the tests' home.
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    click("connect-agent", cx);
    let dialog = cx.read_entity(&w, |w, _| w.settings_dialog().is_some());
    assert!(dialog);

    cx.update(|_, cx| crate::agents::enable(false, cx).unwrap());
    cx.run_until_parked();
    assert!(!live.is_open());
    assert!(cx.debug_bounds("agents-bar").is_none());
}

#[gpui::test]
fn the_open_bar_is_dragged_taller_and_stays_so(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let left = gpui::MouseButton::Left;
    let none = gpui::Modifiers::none();
    let height = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        f32::from(cx.debug_bounds("agents").unwrap().size.height)
    };
    let open = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| crate::agents::enable(true, cx).unwrap());
        cx.run_until_parked();
        // Closed, there is nothing to drag.
        assert!(cx.debug_bounds("agents-edge").is_none());
        click("agents-bar", cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
    };
    let drag = |by: f32, cx: &mut VisualTestContext| {
        let from = cx.debug_bounds("agents-edge").unwrap().center();
        cx.simulate_mouse_down(from, left, none);
        for part in [0.3, 0.6, 1.0] {
            let to = gpui::point(from.x, from.y + px(by * part));
            cx.simulate_mouse_move(to, left, none);
        }
        cx.simulate_mouse_up(gpui::point(from.x, from.y + px(by)), left, none);
        cx.run_until_parked();
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 1.5, "{a} is not {b}");
    let usual;
    {
        let (_w, cx) = window(Some(f.root.clone()), cx);
        open(cx);
        let sidebar = f32::from(cx.debug_bounds("sidebar").unwrap().size.height);
        usual = height(cx);
        near(usual, sidebar * crate::layout::AGENTS);

        // As far as the header and two rows, and three requests, allow.
        drag(2000.0, cx);
        near(height(cx), crate::layout::LEAST_AGENTS);
        drag(-2000.0, cx);
        near(height(cx), sidebar - crate::layout::LEAST_REQUESTS);

        // A window that gets small still shows both.
        cx.simulate_resize(size(px(1280.), px(420.)));
        cx.run_until_parked();
        let small = f32::from(cx.debug_bounds("sidebar").unwrap().size.height);
        near(height(cx), small - crate::layout::LEAST_REQUESTS);
        cx.simulate_resize(size(px(1280.), px(820.)));

        let now = height(cx);
        drag(now - 250.0, cx);
        near(height(cx), 250.0);
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    }
    // The next window has it too, until its edge is double-clicked.
    let (_w, cx) = window(Some(f.root.clone()), cx);
    open(cx);
    near(height(cx), 250.0);
    let edge = cx.debug_bounds("agents-edge").unwrap().center();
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
    near(height(cx), usual);
}

#[gpui::test]
fn an_agent_waits_for_the_answer(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.update(|_, cx| crate::agents::enable(true, cx).unwrap());
    cx.run_until_parked();
    let live = live(&f);

    // A hidden sidebar comes back, as the bar is in it. The tab stays.
    cx.simulate_keystrokes("ctrl-b");
    assert!(cx.debug_bounds("agents-bar").is_none());
    let asking = ask(&live);
    look(&w, cx);
    assert_eq!(agent_page(&w, cx), None);
    // Typing answers nothing.
    cx.simulate_keystrokes("enter space");
    assert_eq!(live.asks().len(), 1);

    // Opening the bar shows it whole. Answered there, the page closes, and
    // what came of it takes its place.
    click("agents-bar", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    assert_eq!(agent_page(&w, cx).as_deref(), Some("Waiting for you"));
    let id = live.asks()[0].id.clone();
    let view = cx.read_entity(&w, |w, cx| match &w.screen {
        Screen::Collection(open) => open.editor.read(cx).active_agent().cloned().unwrap(),
        _ => unreachable!(),
    });
    view.update(cx, |_, cx| {
        cx.emit(crate::agent_view::AgentViewEvent::Answer { id, yes: false });
    });
    cx.run_until_parked();
    assert_eq!(asking.join().unwrap(), Answer::No);
    assert_eq!(agent_page(&w, cx), None);
    let refused = Did::Refused {
        environment: Some("local".into()),
        why: "no".into(),
        answer: Some(Answer::No),
    };
    live.add(
        "Claude Code",
        item("health.butter", "Health check"),
        refused,
    )
    .unwrap();
    look(&w, cx);
    assert_eq!(agent_page(&w, cx).as_deref(), Some("Health check"));

    // Answered in the bar, the main area stays as it is.
    let asking = ask(&live);
    look(&w, cx);
    let id = live.asks()[0].id.clone();
    let allow: &'static str = Box::leak(format!("agent-allow-{id}").into_boxed_str());
    click(allow, cx);
    assert_eq!(asking.join().unwrap(), Answer::Yes);
    assert_eq!(agent_page(&w, cx).as_deref(), Some("Health check"));

    // Turned off, nobody can answer.
    let asking = ask(&live);
    look(&w, cx);
    cx.update(|_, cx| crate::agents::enable(false, cx).unwrap());
    cx.run_until_parked();
    assert_eq!(asking.join().unwrap(), Answer::NotOpen);
}

#[gpui::test]
fn what_agents_did_is_shown_and_undone(cx: &mut TestAppContext) {
    let f = fixture(cx);
    let (w, cx) = window(Some(f.root.clone()), cx);
    cx.update(|_, cx| crate::agents::enable(true, cx).unwrap());
    cx.run_until_parked();
    let live = live(&f);
    let made = f.root.join("made.test.js");
    fs::write(&made, "test('a', () => {});\n").unwrap();
    let changed = Did::Changed {
        what: Changed::Tests,
        files: vec![FileChange {
            path: "made.test.js".into(),
            before: None,
            after: Some("test('a', () => {});\n".into()),
        }],
        undone: false,
    };
    live.add("Codex", item("health.butter", "Health check"), changed)
        .unwrap();
    look(&w, cx);
    click("agents-bar", cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    click("agent-did-0", cx);
    assert_eq!(agent_page(&w, cx).as_deref(), Some("Health check"));
    click("agent-undo", cx);
    assert!(!made.exists());
    look(&w, cx);
    assert!(cx.debug_bounds("agent-undo").is_none());

    // What was sent is in the history, with the agent's name.
    let base = f.dir.path().join("home/.local/state/butter/history");
    let store = butter_core::history::Store::for_collection(
        &base,
        &f.root,
        butter_core::history::Limits::default(),
    );
    let failed = butter_core::http::SendError {
        kind: butter_core::http::ErrorKind::Connect,
        message: "refused".into(),
        hops: Vec::new(),
        certificate: None,
        client_certificate_wanted: None,
        proxy: None,
        missing_variable: false,
    };
    let request = butter_core::model::Request::default();
    let keep = |agent| {
        let record = butter_core::history::Record {
            path: Path::new("health.butter"),
            request: &request,
            environment: None,
            outcome: Err(&failed),
            secrets: &[],
            warnings: &[],
            scripts: None,
            run: None,
            agent,
        };
        store.add(&record, &f.root).unwrap()
    };
    keep(None);
    let kept = keep(Some("Codex"));
    let sent = Did::Sent {
        environment: None,
        status: None,
        passed: 0,
        checks: 0,
        entry: Some(kept.id),
    };
    live.add("Codex", item("health.butter", "Health check"), sent)
        .unwrap();
    look(&w, cx);
    click("agent-did-0", cx);
    let Some(crate::editor::TabView::History(view)) = active_tab(&w, cx) else {
        panic!("not shown as the history shows it");
    };
    assert_eq!(
        cx.read_entity(&view, |v, _| v.agent().map(str::to_owned)),
        Some("Codex".to_owned())
    );

    // The history can show only those.
    let listed = |w: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.read_entity(w, |w, cx| match &w.screen {
            Screen::Collection(open) => open.history.read(cx).listed(),
            _ => 0,
        })
    };
    cx.simulate_keystrokes("ctrl-h");
    cx.run_until_parked();
    assert_eq!(listed(&w, cx), 2);
    click("only-agents", cx);
    assert_eq!(listed(&w, cx), 1);

    // Stopping is kept for every agent's server, and taken back.
    click("agents-stop", cx);
    assert!(Agents::load(&file(&f)).unwrap().stopped);
    click("agents-continue", cx);
    assert!(!Agents::load(&file(&f)).unwrap().stopped);
}
