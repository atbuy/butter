//! The version in the corner, the About page and updating from there, with a
//! copy of Butter in a folder of its own and a stand-in for GitHub whose
//! releases are signed as Butter's are.

use std::os::unix::fs::PermissionsExt as _;
use std::process::Command;
use std::sync::Mutex;

use butter_core::update::{Release, Updater};
use gpui::Modifiers;

use super::*;
use crate::settings_dialog::Change;
use crate::updates::{self, Available, Status};

const APP: &str = "butter-app-x86_64-linux";

fn program(path: &Path, says: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn sh(dir: &Path, script: &str) {
    let output = Command::new("sh")
        .args(["-euc", script])
        .current_dir(dir)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{script}\n{err}");
}

struct Releases {
    server: TestServer,
    /// Whether downloads never finish.
    hang: Arc<Mutex<bool>>,
    place: PathBuf,
    keys: String,
}

impl Releases {
    /// Version 0.2.1 installed, and 0.3.0 released.
    fn new(f: &Fixture) -> Self {
        let dir = f.dir.path().join("updates");
        let place = dir.join("place");
        program(&place.join("bin/butter"), "butter 0.2.1");
        program(&place.join("bin/butter-app"), "butter-app 0.2.1");
        let app = dir.join("files").join(APP);
        program(&app.join("bin/butter"), "butter 0.3.0");
        program(&app.join("bin/butter-app"), "butter-app 0.3.0");
        fs::create_dir_all(app.join("share/applications")).unwrap();
        fs::write(
            app.join("share/applications/io.github.atbuy.Butter.desktop"),
            "Exec=@BINDIR@/butter-app\n",
        )
        .unwrap();
        let script = app.join("install.sh");
        fs::write(&script, include_str!("../../../../../dist/install.sh")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        sh(
            &dir.join("files"),
            &format!(
                "ssh-keygen -q -t ed25519 -N '' -C test -f ../key
                 tar -czf {APP}.tar.gz {APP}
                 sha256sum *.tar.gz > SHA256SUMS
                 ssh-keygen -q -Y sign -f ../key -n butter-v0.3.0 SHA256SUMS"
            ),
        );
        let hang = Arc::new(Mutex::new(false));
        let (hanging, files) = (Arc::clone(&hang), dir.join("files"));
        let server = serve(move |head| {
            let path = head.split(' ').nth(1).unwrap();
            if path == "/releases/latest" {
                let host = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("host: ")
                            .map(str::to_owned)
                    })
                    .unwrap();
                return Some(
                    format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{host}/releases/tag/v0.3.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes(),
                );
            }
            let name = path.strip_prefix("/releases/download/v0.3.0/").unwrap();
            if name.starts_with(APP) && *hanging.lock().unwrap() {
                return None;
            }
            let data = fs::read(files.join(name)).unwrap();
            let mut reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                data.len()
            )
            .into_bytes();
            reply.extend(data);
            Some(reply)
        });
        let public = fs::read_to_string(dir.join("key.pub")).unwrap();
        Self {
            server,
            hang,
            place,
            keys: format!("butter {public}"),
        }
    }

    /// Runs as `version`, from the installed copy.
    fn run_as(&self, version: &str, cx: &mut TestAppContext) {
        let releases = format!("http://127.0.0.1:{}/releases", self.server.port);
        let app = self.place.join("bin/butter-app");
        let source = Updater::from_source(&releases, &self.keys, version, app);
        cx.update(|cx| updates::use_source(source, cx));
    }

    fn asked(&self) -> usize {
        self.server.requests.lock().unwrap().len()
    }

    fn installed(&self) -> String {
        fs::read_to_string(self.place.join("bin/butter-app")).unwrap()
    }
}

fn status(cx: &mut VisualTestContext) -> Status {
    cx.update(|_, cx| updates::status(cx).clone())
}

fn wait_until(cx: &mut VisualTestContext, reached: impl Fn(&Status) -> bool) {
    for _ in 0..1500 {
        cx.run_until_parked();
        if reached(&status(cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("still {:?} after 15 seconds", status(cx));
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

fn is_available(status: &Status) -> bool {
    matches!(status, Status::Available(_))
}

fn with_check(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let mut settings = Settings::default();
        settings.check_for_updates = true;
        let w = cx.new(|cx| Workspace::new(settings, None, None, window, cx));
        workspace = Some(w.clone());
        Root::new(w, window, cx)
    });
    cx.simulate_resize(size(px(1280.), px(820.)));
    cx.run_until_parked();
    (workspace.unwrap(), cx)
}

#[gpui::test]
fn a_new_version_is_found_and_installed_from_the_about_page(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let releases = Releases::new(&f);
    releases.run_as("0.2.1", cx);
    let (_, vcx) = window(Some(f.root.clone()), cx);
    assert!(labels(&a11y_tree(vcx), "Button").contains(&"Version 0.2.1".to_owned()));
    assert!(vcx.debug_bounds("update-dot").is_none());

    // Opening the page asks nobody.
    click("version", vcx);
    assert_eq!(status(vcx), Status::Unknown);
    assert_eq!(releases.asked(), 0);

    click("check-updates", vcx);
    wait_until(vcx, is_available);
    assert!(releases.installed().contains("0.2.1"));
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("update-dot").is_some());

    click("update", vcx);
    wait_until(vcx, |s| matches!(s, Status::Installed(_)));
    assert!(releases.installed().contains("0.3.0"));
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("restart").is_some());
    // This one still runs, so its version stays.
    assert!(labels(&a11y_tree(vcx), "Button").contains(&"Version 0.2.1".to_owned()));
}

#[gpui::test]
fn a_download_is_cancelled_and_nothing_is_installed(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let releases = Releases::new(&f);
    *releases.hang.lock().unwrap() = true;
    releases.run_as("0.2.1", cx);
    let (_, vcx) = window(None, cx);
    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, is_available);
    click("update", vcx);
    // The hashes, their signature and the program itself.
    for _ in 0..500 {
        if releases.asked() >= 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(status(vcx), Status::Downloading { .. }));
    click("cancel-update", vcx);
    assert!(is_available(&status(vcx)));
    std::thread::sleep(Duration::from_millis(50));
    vcx.run_until_parked();
    assert!(is_available(&status(vcx)));
    assert!(releases.installed().contains("0.2.1"));
}

#[gpui::test]
fn a_download_that_was_tampered_with_is_refused(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let releases = Releases::new(&f);
    releases.run_as("0.2.1", cx);
    let file = format!("updates/files/{APP}.tar.gz");
    fs::write(f.dir.path().join(file), "something else").unwrap();
    let (_, vcx) = window(None, cx);
    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, is_available);
    click("update", vcx);
    wait_until(vcx, |s| {
        matches!(
            s,
            Status::Available(Available {
                failure: Some(_),
                ..
            })
        )
    });
    assert!(releases.installed().contains("0.2.1"));
}

#[gpui::test]
fn butter_looks_when_it_starts_only_if_asked_and_once_a_day(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let releases = Releases::new(&f);
    releases.run_as("0.2.1", cx);
    let (_, vcx) = window(None, cx);
    std::thread::sleep(Duration::from_millis(50));
    vcx.run_until_parked();
    assert_eq!((status(vcx), releases.asked()), (Status::Unknown, 0));

    let (_, vcx) = with_check(cx);
    wait_until(vcx, is_available);
    assert_eq!(releases.asked(), 1);

    // The next start that day knows it already.
    cx.update(|cx| updates::pretend("0.2.1", Status::Unknown, cx));
    let (_, vcx) = with_check(cx);
    wait_until(vcx, is_available);
    assert_eq!(releases.asked(), 1);

    // Two days later it looks again.
    let file = f.dir.path().join("home/.local/state/butter/updates.json");
    let mut kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept["latest"], "0.3.0");
    kept["checkedAt"] = (kept["checkedAt"].as_u64().unwrap() - 2 * 24 * 60 * 60).into();
    fs::write(&file, kept.to_string()).unwrap();
    cx.update(|cx| updates::pretend("0.2.1", Status::Unknown, cx));
    let (_, vcx) = with_check(cx);
    wait_until(vcx, is_available);
    assert_eq!(releases.asked(), 2);
}

#[gpui::test]
fn a_failed_check_is_told_only_to_who_asked(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let source = Updater::from_source(
        &format!("http://127.0.0.1:{port}/releases"),
        "",
        "0.2.1",
        f.dir.path().join("butter-app"),
    );
    cx.update(|cx| updates::use_source(source, cx));
    let (_, vcx) = with_check(cx);
    std::thread::sleep(Duration::from_millis(200));
    vcx.run_until_parked();
    assert_eq!(status(vcx), Status::Unknown);

    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, |s| matches!(s, Status::NoResponse(_)));
}

#[gpui::test]
fn own_builds_and_updates_from_a_terminal_are_recognised(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let releases = Releases::new(&f);
    releases.run_as("0.3.0-2-gabc1234", cx);
    let (_, vcx) = window(None, cx);
    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, |s| matches!(s, Status::Newer(_)));

    releases.run_as("0.3.0", cx);
    let (_, vcx) = window(None, cx);
    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, |s| *s == Status::Latest);

    // `butter update` ran while this version was open.
    program(&releases.place.join("bin/butter"), "butter 0.3.0");
    releases.run_as("0.2.1", cx);
    let (_, vcx) = window(None, cx);
    vcx.dispatch_action(crate::actions::CheckForUpdates);
    wait_until(vcx, |s| matches!(s, Status::Installed(_)));
}

#[gpui::test]
fn the_switch_is_kept(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let mut workspace = None;
    let (_, vcx) = cx.add_window_view(|window, cx| {
        let settings = Settings::load().0;
        let w = cx.new(|cx| Workspace::new(settings, None, None, window, cx));
        workspace = Some(w.clone());
        Root::new(w, window, cx)
    });
    let w = workspace.unwrap();
    assert!(!vcx.read_entity(&w, |w, _| w.settings.check_for_updates));
    vcx.dispatch_action(crate::actions::ShowAbout);
    vcx.run_until_parked();
    let switches = labels(&a11y_tree(vcx), "Switch");
    assert_eq!(switches, ["Check for updates when Butter starts"]);
    w.update_in(vcx, |w, window, cx| {
        w.apply_change(&Change::CheckForUpdates(true), window, cx);
    });
    let saved = fs::read_to_string(f.dir.path().join("home/.config/butter/settings.json")).unwrap();
    assert!(saved.contains("\"checkForUpdates\": true"), "{saved}");
}

#[gpui::test]
fn restarting_opens_the_same_collection_with_the_installed_program(cx: &mut TestAppContext) {
    let f = fixture(cx);
    cx.executor().allow_parking();
    let (_, vcx) = window(Some(f.root.clone()), cx);
    let release = Release::named("0.3.0").unwrap();
    vcx.update(|_, cx| updates::pretend("0.2.1", Status::Installed(release), cx));
    vcx.dispatch_action(crate::actions::ShowAbout);
    vcx.run_until_parked();
    let restarted = vcx.expect_restart();
    click("restart", vcx);
    let (program, open) = futures_util::FutureExt::now_or_never(restarted)
        .expect("Butter didn't restart")
        .unwrap();
    assert_eq!(program, std::env::current_exe().ok());
    assert_eq!(open, [f.root.into_os_string()]);
}

#[gpui::test]
fn the_dot_ripples_while_there_is_news(cx: &mut TestAppContext) {
    let _f = fixture(cx);
    let (w, vcx) = window(None, cx);
    let ripples =
        |vcx: &mut VisualTestContext| vcx.read_entity(&w, |w, cx| w.version.read(cx).ripples());
    assert_eq!(ripples(vcx), None);
    let release = Release::named("0.3.0").unwrap();
    vcx.update(|window, cx| {
        window.activate_window();
        updates::pretend("0.2.1", Status::Installed(release), cx);
    });
    vcx.run_until_parked();
    assert_eq!(ripples(vcx), Some(0));
    vcx.executor().advance_clock(Duration::from_secs(5));
    vcx.run_until_parked();
    assert_eq!(ripples(vcx), Some(1));
    vcx.update(|_, cx| updates::pretend("0.3.0", Status::Latest, cx));
    vcx.run_until_parked();
    assert_eq!(ripples(vcx), None);
}
