//! `butter update`, end to end: a copy of the command in a folder of its own,
//! and a stand-in for GitHub with releases signed as `dist/publish.sh` does.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const INSTALL: &str = include_str!("../../../site/install.sh");
const APP: &str = "butter-app-x86_64-linux";
const COMMAND: &str = "butter-x86_64-linux";
const OLD_APP: &str = "#!/bin/sh\necho the old app\n";

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn sh(dir: &Path, script: &str) {
    let output = Command::new("sh")
        .args(["-euc", script])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{script}\n{}", err(&output));
}

/// The key in `dist/allowed_signers`.
fn own_key() -> &'static str {
    include_str!("../../../dist/allowed_signers")
        .lines()
        .find(|line| line.starts_with("butter "))
        .unwrap()
}

fn write_program(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// What the server has: the latest version, and the files by their path.
#[derive(Default)]
struct Releases {
    latest: String,
    files: BTreeMap<String, Vec<u8>>,
}

struct Setup {
    dir: tempfile::TempDir,
    server: String,
    releases: Arc<Mutex<Releases>>,
    /// Which file the installed command is.
    installed: u64,
}

impl Setup {
    /// A command-only installation, and a server without releases.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("place/bin");
        fs::create_dir_all(&bin).unwrap();
        // A test build is mostly symbols, and every test has a copy.
        sh(
            &bin,
            &format!("strip -o butter '{}'", env!("CARGO_BIN_EXE_butter")),
        );
        let installed = fs::metadata(bin.join("butter")).unwrap().ino();
        for key in ["key", "other"] {
            sh(
                dir.path(),
                &format!(
                    "ssh-keygen -q -t ed25519 -N '' -C test -f {key}; echo \"butter $(cat {key}.pub)\" > {key}.signers"
                ),
            );
        }
        let releases = Arc::new(Mutex::new(Releases::default()));
        let server = serve(Arc::clone(&releases));
        Self {
            dir,
            server,
            releases,
            installed,
        }
    }

    /// The same with the app beside the command.
    fn with_app() -> Self {
        let setup = Self::new();
        write_program(&setup.place().join("bin/butter-app"), OLD_APP);
        setup
    }

    fn place(&self) -> PathBuf {
        self.dir.path().join("place")
    }

    /// Makes a release whose programs only say their version, `says`.
    fn publish(&self, version: &str, says: &str) {
        let files = self.dir.path().join(format!("files-{version}"));
        let program = |name: &str| format!("#!/bin/sh\necho '{name} {says}'\n");
        write_program(&files.join(COMMAND).join("butter"), &program("butter"));
        let app = files.join(APP);
        write_program(&app.join("bin/butter"), &program("butter"));
        write_program(&app.join("bin/butter-app"), &program("butter-app"));
        write_program(
            &app.join("install.sh"),
            include_str!("../../../dist/install.sh"),
        );
        let desktop = app.join("share/applications");
        fs::create_dir_all(&desktop).unwrap();
        fs::write(
            desktop.join("io.github.atbuy.Butter.desktop"),
            "Exec=@BINDIR@/butter-app\n",
        )
        .unwrap();
        sh(
            &files,
            &format!(
                "for p in {APP} {COMMAND}; do tar -czf $p.tar.gz $p; done
                 sha256sum *.tar.gz > SHA256SUMS
                 ssh-keygen -q -Y sign -f ../key -n butter-v{version} SHA256SUMS"
            ),
        );
        for entry in fs::read_dir(&files).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                let name = entry.file_name().into_string().unwrap();
                self.set(version, &name, fs::read(entry.path()).unwrap());
            }
        }
        version.clone_into(&mut self.releases.lock().unwrap().latest);
    }

    fn set(&self, version: &str, name: &str, data: Vec<u8>) {
        let path = format!("/releases/download/v{version}/{name}");
        self.releases.lock().unwrap().files.insert(path, data);
    }

    fn get(&self, version: &str, name: &str) -> Vec<u8> {
        let path = format!("/releases/download/v{version}/{name}");
        self.releases.lock().unwrap().files[&path].clone()
    }

    fn remove(&self, version: &str, name: &str) {
        let path = format!("/releases/download/v{version}/{name}");
        self.releases.lock().unwrap().files.remove(&path).unwrap();
    }

    /// Runs the installed command as `version`.
    fn butter(&self, version: &str, args: &[&str]) -> Output {
        self.command(version, args).output().unwrap()
    }

    fn command(&self, version: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.place().join("bin/butter"));
        command
            .args(args)
            .env("HOME", self.dir.path())
            .env("BUTTER_TEST_RELEASES", format!("{}/releases", self.server))
            .env(
                "BUTTER_TEST_KEYS",
                fs::read_to_string(self.dir.path().join("key.signers")).unwrap(),
            )
            .env("BUTTER_TEST_VERSION", version)
            .env_remove("CLICOLOR_FORCE");
        for proxy in ["http_proxy", "all_proxy", "HTTP_PROXY", "ALL_PROXY"] {
            command.env_remove(proxy);
        }
        command
    }

    /// Pipes `site/install.sh` into `shell`, as the guide says to, with the
    /// stand-in's address and key.
    fn install(&self, shell: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
        let key = fs::read_to_string(self.dir.path().join("key.signers")).unwrap();
        let script = INSTALL
            .replace(
                "releases=https://github.com/atbuy/butter/releases",
                &format!("releases={}/releases", self.server),
            )
            .replace(own_key(), key.trim());
        self.pipe(&script, shell, args, env)
    }

    fn pipe(&self, script: &str, shell: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(shell);
        command
            .args(args)
            .env("HOME", self.dir.path().join("home"))
            .env("PATH", "/usr/bin:/bin")
            .env_remove("PREFIX")
            .env_remove("SUDO_USER")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for proxy in ["http_proxy", "all_proxy", "ALL_PROXY"] {
            command.env_remove(proxy);
        }
        let mut child = command.envs(env.iter().copied()).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        // It may have stopped before the end of the script.
        let _ = input.write_all(script.as_bytes());
        drop(input);
        child.wait_with_output().unwrap()
    }

    fn page(&self, version: &str) -> String {
        format!("{}/releases/tag/v{version}", self.server)
    }

    /// That the old version is as it was, with nothing left beside it.
    fn assert_untouched(&self) {
        let bin = self.place().join("bin");
        let command = fs::metadata(bin.join("butter")).unwrap().ino();
        assert_eq!(command, self.installed, "the command was replaced");
        let mut names = vec!["butter"];
        if bin.join("butter-app").exists() {
            names.push("butter-app");
            assert_eq!(fs::read_to_string(bin.join("butter-app")).unwrap(), OLD_APP);
        }
        assert_eq!(names_in(&bin), names);
    }
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn serve(releases: Arc<Mutex<Releases>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let own = server.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            let path = request.split(' ').nth(1).unwrap_or_default();
            let releases = releases.lock().unwrap();
            let latest = &releases.latest;
            let (head, body) = if path == "/releases/latest" {
                let to = match latest.as_str() {
                    "" => format!("{own}/releases"),
                    "broken" => String::new(),
                    version => format!("{own}/releases/tag/v{version}"),
                };
                if to.is_empty() {
                    ("503 Service Unavailable".to_owned(), Vec::new())
                } else {
                    (format!("302 Found\r\nLocation: {to}"), Vec::new())
                }
            } else {
                match releases.files.get(path) {
                    Some(data) => ("200 OK".to_owned(), data.clone()),
                    None => ("404 Not Found".to_owned(), Vec::new()),
                }
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    server
}

#[test]
fn a_command_alone_is_updated_alone() {
    let setup = Setup::new();
    setup.publish("0.3.0", "0.3.0");
    let output = setup.butter("0.2.1", &["update"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let bin = setup.place().join("bin");
    assert_eq!(
        out(&output),
        format!(
            "Updating Butter 0.2.1 to 0.3.0.\nButter 0.3.0 is installed in {}.\nWhat's new: {}\n",
            bin.display(),
            setup.page("0.3.0")
        )
    );
    assert_eq!(err(&output), "");
    assert_eq!(names_in(&bin), ["butter"]);
    assert_eq!(names_in(&setup.place()), ["bin"]);
    let output = setup.butter("0.2.1", &["--version"]);
    assert_eq!(out(&output), "butter 0.3.0\n");
}

#[test]
fn the_app_is_updated_with_what_belongs_to_it() {
    let setup = Setup::with_app();
    setup.publish("0.3.0", "0.3.0");
    let output = setup.butter("0.3.0-rc.1", &["upgrade"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let place = setup.place();
    assert!(
        out(&output).contains(&format!(
            "Butter 0.3.0 is installed in {}.\nIf the app is open, restart it",
            place.display()
        )),
        "{}",
        out(&output)
    );
    assert_eq!(names_in(&place.join("bin")), ["butter", "butter-app"]);
    for name in ["butter", "butter-app"] {
        let says = Command::new(place.join("bin").join(name)).output().unwrap();
        assert_eq!(out(&says), format!("{name} 0.3.0\n"));
    }
    let desktop = place.join("share/applications");
    let entry = desktop.join("io.github.atbuy.Butter.desktop");
    assert_eq!(
        fs::read_to_string(entry).unwrap(),
        format!("Exec={}/bin/butter-app\n", place.display())
    );
    let left = names_in(&desktop);
    assert!(!left.iter().any(|name| name.contains(".new")), "{left:?}");
}

#[test]
fn check_only_reports() {
    let setup = Setup::new();
    let check = |version| setup.butter(version, &["update", "--check"]);

    let output = check("0.2.1");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(err(&output), "error: there is no release yet\n");

    setup.publish("0.3.0", "0.3.0");
    let output = check("0.2.1");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        out(&output),
        format!(
            "Butter 0.3.0 is available. You have 0.2.1.\nTo install it, run `butter update`.\nWhat's new: {}\n",
            setup.page("0.3.0")
        )
    );
    let output = check("0.3.0");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(out(&output), "Butter 0.3.0 is the latest version.\n");
    setup.assert_untouched();
}

#[test]
fn a_newer_version_is_left_alone() {
    let setup = Setup::new();
    setup.publish("0.3.0", "0.3.0");
    for version in ["0.3.0-3-gabc1234", "0.4.0-rc.1"] {
        let output = setup.butter(version, &["update"]);
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(
            out(&output),
            format!("Butter {version} is newer than the latest release, 0.3.0.\n")
        );
    }
    let output = setup.butter("dev", &["update"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        err(&output).contains("this Butter was built without a version"),
        "{}",
        err(&output)
    );
    setup.assert_untouched();
}

#[test]
fn what_is_not_signed_for_this_version_is_refused() {
    let setup = Setup::with_app();
    setup.publish("0.2.2", "0.2.2");
    setup.publish("0.3.0", "0.3.0");
    let archive = format!("{APP}.tar.gz");
    let refused = |why: &str| {
        let output = setup.butter("0.2.1", &["update"]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(
            err(&output),
            format!("error: Butter 0.3.0 wasn't installed, because {why}\n")
        );
        setup.assert_untouched();
    };

    // An archive changed after it was signed.
    let good = setup.get("0.3.0", &archive);
    let mut changed = good.clone();
    *changed.last_mut().unwrap() ^= 1;
    setup.set("0.3.0", &archive, changed);
    refused(&format!("{archive} doesn't have the signed hash"));
    setup.set("0.3.0", &archive, good);

    // Hashes changed to fit another archive.
    let sums = setup.get("0.3.0", "SHA256SUMS");
    let mut changed = sums.clone();
    changed[0] = if changed[0] == b'0' { b'1' } else { b'0' };
    setup.set("0.3.0", "SHA256SUMS", changed);
    refused("its signature doesn't fit");

    // An old release served as the new one, signature and all.
    let signature = setup.get("0.3.0", "SHA256SUMS.sig");
    for name in [&archive, "SHA256SUMS", "SHA256SUMS.sig"] {
        setup.set("0.3.0", name, setup.get("0.2.2", name));
    }
    refused("its signature is for another version");

    // Someone else's key.
    setup.set("0.3.0", "SHA256SUMS", sums);
    sh(
        &setup.dir.path().join("files-0.3.0"),
        "rm SHA256SUMS.sig; ssh-keygen -q -Y sign -f ../other -n butter-v0.3.0 SHA256SUMS",
    );
    let other = fs::read(setup.dir.path().join("files-0.3.0/SHA256SUMS.sig")).unwrap();
    setup.set("0.3.0", "SHA256SUMS.sig", other);
    refused("it is signed with a key this Butter doesn't know");

    setup.remove("0.3.0", "SHA256SUMS.sig");
    refused("it isn't signed");

    setup.set("0.3.0", "SHA256SUMS.sig", signature);
    setup.remove("0.3.0", &archive);
    refused(&format!("it has no {archive}"));

    // A build that has no key trusts nothing.
    let output = setup
        .command("0.2.1", &["update"])
        .env("BUTTER_TEST_KEYS", "# none yet\n")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        err(&output),
        "error: this build of Butter has no key to check releases with\n"
    );
    assert_eq!(out(&output), "");
    setup.assert_untouched();
}

#[test]
fn a_version_that_does_not_work_here_is_not_installed() {
    let setup = Setup::new();
    setup.publish("0.3.0", "0.2.9");
    let output = setup.butter("0.2.1", &["update"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        err(&output),
        "error: Butter 0.3.0 wasn't installed: it says it is `butter 0.2.9`\n"
    );
    setup.publish("0.4.0", "'; echo 'no such library' >&2; exit 1; '");
    let output = setup.butter("0.2.1", &["update"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(
        err(&output),
        "error: Butter 0.4.0 wasn't installed: it doesn't run here: no such library\n"
    );
    setup.assert_untouched();
}

#[test]
fn a_place_that_can_not_be_written_is_left_whole() {
    let setup = Setup::with_app();
    setup.publish("0.3.0", "0.3.0");
    let bin = setup.place().join("bin");

    // `bin` can be written, but not all that belongs to the app.
    let share = setup.place().join("share");
    fs::create_dir(&share).unwrap();
    fs::set_permissions(&share, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(share.join("probe"), "").is_ok() {
        return; // root writes anywhere
    }
    let output = setup.butter("0.2.1", &["update"]);
    fs::set_permissions(&share, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(err(&output).contains("ermission denied"), "{output:?}");
    setup.assert_untouched();

    fs::set_permissions(&bin, fs::Permissions::from_mode(0o555)).unwrap();
    let output = setup.butter("0.2.1", &["update"]);
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(
        err(&output),
        format!(
            "error: you can't write to {0}: run `sudo {0}/butter update`\n",
            bin.display()
        )
    );
    setup.assert_untouched();
}

#[test]
fn no_response_has_a_code_of_its_own() {
    let setup = Setup::new();
    "broken".clone_into(&mut setup.releases.lock().unwrap().latest);
    let output = setup.butter("0.2.1", &["update"]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(
        err(&output),
        "error: 127.0.0.1 answered 503 Service Unavailable\n"
    );
    let output = setup
        .command("0.2.1", &["update", "--check"])
        .env("BUTTER_TEST_RELEASES", "http://127.0.0.1:1/releases")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    setup.assert_untouched();
}

/// `dist/publish.sh` with a stand-in for the GitHub CLI, then an update to
/// what it signed.
#[test]
fn a_release_is_signed_and_published() {
    let setup = Setup::new();
    setup.publish("0.3.0", "0.3.0");
    let dir = setup.dir.path();
    fs::remove_file(dir.join("files-0.3.0/SHA256SUMS.sig")).unwrap();
    write_program(
        &dir.join("dist/publish.sh"),
        include_str!("../../../dist/publish.sh"),
    );
    write_program(
        &dir.join("tools/gh"),
        "#!/bin/sh
echo \"$*\" >> \"$FILES/../calls\"
case \"$1 $2\" in
'release view') echo \"${STATE:-draft}\" ;;
'release download') cp \"$FILES\"/*.tar.gz \"$FILES\"/SHA256SUMS \"$5\" ;;
'release upload') cp \"$4\" \"$FILES\" ;;
'attestation verify') [ -z \"${FOREIGN:-}\" ] ;;
esac\n",
    );
    let publish = |signers: &str, extra: &[(&str, &str)]| {
        fs::copy(dir.join(signers), dir.join("dist/allowed_signers")).unwrap();
        let _ = fs::remove_file(dir.join("calls"));
        let path = std::env::var("PATH").unwrap();
        let output = Command::new(dir.join("dist/publish.sh"))
            .arg("v0.3.0")
            .env("PATH", format!("{}:{path}", dir.join("tools").display()))
            .env("HOME", dir)
            .env("BUTTER_SIGNING_KEY", dir.join("key"))
            .env("FILES", dir.join("files-0.3.0"))
            .envs(extra.iter().copied())
            .output()
            .unwrap();
        let calls = fs::read_to_string(dir.join("calls")).unwrap();
        (output, calls)
    };

    for (signers, extra, why) in [
        (
            "key.signers",
            &[("STATE", "signed")][..],
            "v0.3.0 is already signed and published",
        ),
        (
            "key.signers",
            &[("FOREIGN", "1")][..],
            "wasn't built by the release workflow from v0.3.0",
        ),
        (
            "other.signers",
            &[][..],
            "isn't one of the keys in dist/allowed_signers",
        ),
    ] {
        let (output, calls) = publish(signers, extra);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(err(&output).contains(why), "{output:?}");
        assert!(
            !calls.contains("upload") && !calls.contains("edit"),
            "{calls}"
        );
    }

    // A release from before there were signatures is only signed.
    let (output, calls) = publish("key.signers", &[("STATE", "unsigned")]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        calls.ends_with("release upload v0.3.0 SHA256SUMS.sig --clobber\n"),
        "{calls}"
    );

    let (output, calls) = publish("key.signers", &[]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        calls.ends_with(
            "release upload v0.3.0 SHA256SUMS.sig --clobber\nrelease edit v0.3.0 --draft=false --prerelease=false --latest=true\n"
        ),
        "{calls}"
    );
    let signature = fs::read(dir.join("files-0.3.0/SHA256SUMS.sig")).unwrap();
    setup.set("0.3.0", "SHA256SUMS.sig", signature);
    let output = setup.butter("0.2.1", &["update"]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn the_script_installs_butter() {
    // The script on the site trusts the keys Butter does.
    let keys: Vec<&str> = include_str!("../../../dist/allowed_signers")
        .lines()
        .filter(|line| line.starts_with("butter "))
        .collect();
    assert!(INSTALL.contains(&format!("signers='{}'", keys.join("\n"))));

    let setup = Setup::new();
    let none = setup.install("bash", &[], &[]);
    assert_eq!(err(&none), "error: there is no release yet\n");
    setup.publish("0.3.0", "0.3.0");
    for shell in ["bash", "sh"] {
        let output = setup.install(shell, &[], &[]);
        assert!(output.status.success(), "{output:?}");
        let local = setup.dir.path().join("home/.local");
        let place = local.display();
        let says = out(&output);
        assert!(
            says.starts_with(&format!(
                "Installing Butter 0.3.0 into {place}.\nInstalled Butter into {place}."
            )),
            "{says}"
        );
        assert!(
            says.contains(&format!("Add {place}/bin to your PATH")),
            "{says}"
        );
        assert_eq!(err(&output), "");
        assert_eq!(names_in(&local.join("bin")), ["butter", "butter-app"]);

        let again = setup.install(shell, &[], &[]);
        assert!(again.status.success(), "{again:?}");
        assert_eq!(
            out(&again),
            format!("Butter 0.3.0, the latest version, is already installed in {place}.\n")
        );
        let output = setup.install(shell, &["-s", "--", "--uninstall"], &[]);
        assert!(output.status.success(), "{output:?}");
        assert!(out(&output).contains("Removed Butter from"), "{output:?}");
        assert_eq!(names_in(&local.join("bin")), [""; 0]);
    }
}

#[test]
fn the_script_updates_butter_where_it_is() {
    let setup = Setup::new();
    let bin = setup.place().join("bin");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let installed = |version: &str| {
        write_program(
            &bin.join("butter-app"),
            &format!("#!/bin/sh\necho 'butter-app {version}'\n"),
        );
    };
    setup.publish("0.3.0", "0.3.0");
    for old in ["0.2.1", "0.2.1-3-gabc1234", "0.3.0-rc.1"] {
        installed(old);
        let output = setup.install("bash", &[], &[("PATH", &path)]);
        assert!(output.status.success(), "{output:?}");
        let says = out(&output);
        let place = setup.place();
        assert!(
            says.starts_with(&format!(
                "Updating Butter {old} to 0.3.0 in {}.\n",
                place.display()
            )) && says.ends_with("restart it to use the new version.\n"),
            "{says}"
        );
        let says = Command::new(bin.join("butter-app")).output().unwrap();
        assert_eq!(out(&says), "butter-app 0.3.0\n");
        assert!(!setup.dir.path().join("home").exists());
    }
    for (newer, code, says) in [
        (
            "0.3.0-3-gabc1234",
            0,
            "is newer than the latest release, 0.3.0.",
        ),
        ("0.4.0-rc.1", 0, "is newer than the latest release, 0.3.0."),
        ("0.10.0", 0, "is newer than the latest release, 0.3.0."),
        ("dev", 1, "was built without a version"),
    ] {
        installed(newer);
        let output = setup.install("bash", &[], &[("PATH", &path)]);
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let all = out(&output) + &err(&output);
        assert!(all.contains(says), "{all}");
        let still = fs::read_to_string(bin.join("butter-app")).unwrap();
        assert!(still.contains(newer), "{still}");
    }
}

#[test]
fn the_script_installs_nothing_it_can_not_check() {
    let setup = Setup::new();
    setup.publish("0.2.2", "0.2.2");
    setup.publish("0.3.0", "0.3.0");
    let archive = format!("{APP}.tar.gz");
    let refused = |why: &str| {
        let output = setup.install("bash", &[], &[]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(err(&output), format!("error: {why}\n"));
        assert!(!setup.dir.path().join("home").exists());
    };
    let good = setup.get("0.3.0", &archive);
    let mut changed = good.clone();
    *changed.last_mut().unwrap() ^= 1;
    setup.set("0.3.0", &archive, changed);
    refused(&format!(
        "{archive} doesn't have the signed hash, so it wasn't installed"
    ));
    let signature = setup.get("0.3.0", "SHA256SUMS.sig");
    for name in [&archive, "SHA256SUMS", "SHA256SUMS.sig"] {
        setup.set("0.3.0", name, setup.get("0.2.2", name));
    }
    refused("the signature of Butter 0.3.0 doesn't fit, so it wasn't installed");
    // The signature of other hashes.
    setup.set("0.3.0", "SHA256SUMS.sig", signature);
    refused("the signature of Butter 0.3.0 doesn't fit, so it wasn't installed");
    setup.remove("0.3.0", "SHA256SUMS.sig");
    refused("Butter 0.3.0 has no SHA256SUMS.sig, so it wasn't installed");

    // With the real key, the stand-in's releases are refused.
    setup.publish("0.3.0", "0.3.0");
    let script = INSTALL.replace(
        "releases=https://github.com/atbuy/butter/releases",
        &format!("releases={}/releases", setup.server),
    );
    let output = setup.pipe(&script, "bash", &[], &[]);
    assert!(err(&output).contains("doesn't fit"), "{output:?}");

    // Half a script does nothing at all.
    let output = setup.pipe(&script[..script.len() / 2], "bash", &[], &[]);
    assert_eq!(out(&output), "");
    let output = setup.pipe(
        script.trim_end().trim_end_matches("main \"$@\""),
        "bash",
        &[],
        &[],
    );
    assert_eq!(out(&output), "");

    let output = setup.install("bash", &[], &[("SUDO_USER", "someone")]);
    assert!(
        err(&output).contains("sudo PREFIX=/usr/local bash"),
        "{output:?}"
    );
    let output = setup.install("bash", &[], &[("PREFIX", "here")]);
    assert!(
        err(&output).contains("PREFIX needs a full path"),
        "{output:?}"
    );
    let output = setup.install("bash", &["-s", "--", "--help"], &[]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(!setup.dir.path().join("home").exists());
}
