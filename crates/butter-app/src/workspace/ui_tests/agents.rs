//! AI agents: turning them on, connecting them, and what they may do with a
//! collection.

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
