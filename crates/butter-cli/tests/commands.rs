//! `butter completions` and `butter man`.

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
        page.contains("butter\\-run(1), butter\\-completions(1), butter\\-man(1)"),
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
}

#[test]
fn an_unknown_man_page_is_a_usage_error() {
    let output = butter(&["man", "nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: there is no command `nope`: choose one of run, completions, man\n"
    );
}
