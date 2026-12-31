//! `butter new`, `butter completions` and `butter man`.

mod support;

use std::process::Output;

fn butter(args: &[&str]) -> Output {
    // The user's own list of known collections is left alone.
    let state = tempfile::tempdir().unwrap();
    support::command()
        .args(args)
        .env("XDG_STATE_HOME", state.path())
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn completions_cover_every_shell_and_option() {
    for (shell, start) in [
        ("bash", "_butter()"),
        ("zsh", "#compdef butter"),
        ("fish", ""),
    ] {
        let output = butter(&["completions", shell]);
        assert!(output.status.success(), "{shell}");
        let script = stdout(&output);
        assert!(script.contains(start), "{shell}: {script}");
        for option in ["env-var", "timeline", "cacert", "color"] {
            assert!(script.contains(option), "{shell} lacks {option}");
        }
    }
    let output = butter(&["completions", "tcsh"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn man_pages_have_the_usual_sections() {
    let page = stdout(&butter(&["man"]));
    assert!(page.contains(".TH butter 1"), "{page}");
    for section in [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "OPTIONS",
        "SUBCOMMANDS",
        "\"SEE ALSO\"",
        "VERSION",
    ] {
        assert!(
            page.contains(&format!(".SH {section}")),
            "main page lacks {section}"
        );
    }
    assert!(
        page.contains(
            "butter\\-run(1), butter\\-test(1), butter\\-mock(1), butter\\-new(1), butter\\-list(1), butter\\-import(1), butter\\-convert(1), butter\\-export(1), butter\\-check\\-secrets(1), butter\\-spec(1), butter\\-mcp(1), butter\\-update(1), butter\\-completions(1), butter\\-man(1)"
        ),
        "{page}"
    );
    assert!(!page.contains("butter\\-help"), "{page}");

    let page = stdout(&butter(&["man", "run"]));
    assert!(page.contains(".TH butter-run 1"), "{page}");
    for section in ["\"EXAMPLES\"", "\"EXIT STATUS\"", "\"SEE ALSO\""] {
        assert!(
            page.contains(&format!(".SH {section}")),
            "run page lacks {section}"
        );
    }
    assert!(page.contains("\\-\\-env\\-var"), "{page}");
    assert!(!page.contains("EXTRA"), "{page}");
    let page = stdout(&butter(&["man", "test"]));
    for section in [
        "\"EXAMPLES\"",
        "\"REPORTS\"",
        "\"CHOOSING REQUESTS\"",
        "\"ROUNDS AND DATA FILES\"",
        "\"SECRETS IN CI\"",
        "\"EXIT STATUS\"",
    ] {
        assert!(
            page.contains(&format!(".SH {section}")),
            "test page lacks {section}"
        );
    }
}

#[test]
fn every_page_a_man_page_names_is_there() {
    let mut names = vec![String::new()];
    let mut next = 0;
    while let Some(name) = names.get(next).cloned() {
        let args: Vec<&str> = ["man", &name]
            .into_iter()
            .filter(|a| !a.is_empty())
            .collect();
        let output = butter(&args);
        assert!(output.status.success(), "{name} has no page");
        let page = stdout(&output).replace("\\-", "-");
        for (at, _) in page.match_indices("(1)") {
            let word = page[..at].rsplit([' ', '\n']).next().unwrap();
            let other = word.strip_prefix("butter").unwrap().trim_start_matches('-');
            if !names.iter().any(|n| n == other) {
                names.push(other.to_owned());
            }
        }
        next += 1;
    }
    for name in [
        "spec-untested",
        "spec-show",
        "spec-changes",
        "spec-sync",
        "spec-compare",
        "mcp-setup",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} isn't named");
    }
    names.retain(|n| !n.is_empty());

    // The downloads have them all.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let list = |file: &str, before: &str, after: &str| -> Vec<String> {
        let text = std::fs::read_to_string(format!("{root}/{file}")).unwrap();
        let (_, rest) = text.split_once(before).unwrap();
        let (list, _) = rest.split_once(after).unwrap();
        let mut list: Vec<String> = list.split_whitespace().map(str::to_owned).collect();
        list.sort();
        list
    };
    names.sort();
    assert_eq!(list("Makefile", "CLI_COMMANDS := ", "\n"), names);
    assert_eq!(
        list(".github/workflows/release.yml", "for c in ", "; do"),
        names
    );
}

#[test]
fn an_unknown_man_page_is_a_usage_error() {
    let output = butter(&["man", "nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: there is no command `nope`: choose one of run, test, mock, new, list, import, convert, export, check-secrets, spec, spec-untested, spec-show, spec-changes, spec-sync, spec-compare, mcp, mcp-setup, update, completions, man\n"
    );
}

#[test]
fn new_makes_an_empty_collection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("shop-api");
    let output = butter(&["new", root.to_str().unwrap()]);
    assert!(output.status.success(), "{output:?}");
    assert!(stdout(&output).contains("\u{201c}shop-api\u{201d}"));
    let marker = std::fs::read_to_string(root.join("collection.butter")).unwrap();
    assert!(marker.contains("name = \"shop-api\""), "{marker}");

    let legacy = dir.path().join("legacy");
    let output = butter(&[
        "new",
        legacy.to_str().unwrap(),
        "--name",
        "Old API",
        "--format",
        "bru",
    ]);
    assert!(output.status.success(), "{output:?}");
    let config = std::fs::read_to_string(legacy.join("bruno.json")).unwrap();
    assert!(config.contains("\"name\": \"Old API\""), "{config}");

    let portable = dir.path().join("portable");
    let output = butter(&[
        "new",
        portable.to_str().unwrap(),
        "--format",
        "opencollection",
    ]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(portable.join("opencollection.yml")).unwrap(),
        "opencollection: 1.0.0\n\ninfo:\n  name: portable\n"
    );

    // A folder with files in it is left alone.
    let output = butter(&["new", root.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("already has files in it"), "{error}");
}

/// Each test starts the command as [`support::command`] does, or it could
/// reach the keyring of whoever runs it.
#[test]
fn no_test_starts_butter_with_a_keyring() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    // In two parts, so that this line isn't found.
    let direct = concat!("Command::new(env!(\"CARGO_BIN", "_EXE_butter\"))");
    for file in std::fs::read_dir(tests).unwrap() {
        let path = file.unwrap().path();
        if path.is_file() {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(
                !text.contains(direct),
                "{} starts butter by itself: use support::command()",
                path.display()
            );
        }
    }
}
