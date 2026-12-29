//! `butter new`, `butter completions` and `butter man`.

use std::process::{Command, Output};

fn butter(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_butter"))
        .args(args)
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
            "butter\\-run(1), butter\\-test(1), butter\\-new(1), butter\\-import(1), butter\\-convert(1), butter\\-export(1), butter\\-check\\-secrets(1), butter\\-spec(1), butter\\-mcp(1), butter\\-completions(1), butter\\-man(1)"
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
fn an_unknown_man_page_is_a_usage_error() {
    let output = butter(&["man", "nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: there is no command `nope`: choose one of run, test, new, import, convert, export, check-secrets, spec, mcp, completions, man\n"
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
