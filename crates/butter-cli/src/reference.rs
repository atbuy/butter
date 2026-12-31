//! The commands and options in `docs/commands.md`.

use std::fmt::Write as _;

use clap::{Arg, Command, CommandFactory as _};

use crate::Cli;

#[path = "../../butter-core/tests/support/docs_page.rs"]
mod docs_page;

/// Help text as Markdown: options, placeholders and paths as code, and
/// nothing taken for markup.
fn prose(text: &str) -> String {
    // `{ persist: true }` is one thing.
    let mut words: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match words.last_mut() {
            Some(open) if open.starts_with('{') && !open.contains("{{") && !open.contains('}') => {
                open.push(' ');
                open.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
    }
    let words: Vec<String> = words
        .iter()
        .map(|word| {
            let start = word.len() - word.trim_start_matches(['(', '"']).len();
            let (open, rest) = word.split_at(start);
            let core = rest.trim_end_matches([',', ':', ';', ')', '"']);
            let core = core.strip_suffix('.').unwrap_or(core);
            // The parentheses of a call, such as `test(...)`, belong to it.
            let core = match rest.find("(...)") {
                Some(at) => &rest[..at + 5],
                None => core,
            };
            let close = &rest[core.len()..];
            let as_code = core.starts_with("--")
                || (core.len() == 2 && core.starts_with('-'))
                || core.starts_with("res.")
                || core.ends_with("(...)")
                || core.ends_with(":ENV")
                || core.starts_with("~/")
                || core.starts_with('@')
                || core.starts_with("./")
                || (core.starts_with('.') && core.len() > 1)
                || core == "?"
                || core.contains("://")
                || core.contains(['{', '}', '<', '>', '*', '[', '=', '_']);
            if as_code && !core.contains('`') {
                format!("{open}`{core}`{close}")
            } else {
                word.to_owned()
            }
        })
        .collect();
    words.join(" ")
}

/// A block of the help such as "Exit codes:", whose lines are examples,
/// prose, or names with their meaning beside them.
fn block(out: &mut String, title: &str, lines: &[&str]) {
    if title == "Examples" {
        let lines: Vec<&str> = lines.iter().map(|l| l.trim_start()).collect();
        let _ = write!(out, "```sh\n{}\n```\n\n", lines.join("\n"));
        return;
    }
    let mut text: Vec<&str> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut code: Vec<&str> = Vec::new();
    // Where the meanings start, for a name too long to leave two spaces.
    let mut column = None;
    let mut flush = |text: &mut Vec<&str>, rows: &mut Vec<Vec<String>>, code: &mut Vec<&str>| {
        if !text.is_empty() {
            let _ = write!(out, "{}\n\n", prose(&text.join(" ")));
        }
        if !rows.is_empty() {
            for row in rows.iter_mut() {
                row[0] = prose(&row[0]);
                row[1] = prose(&row[1]);
            }
            let head = if title == "Exit codes" {
                ["Code", "Meaning"]
            } else {
                ["Name", "Meaning"]
            };
            let _ = writeln!(out, "{}", docs_page::table(&head, rows));
        }
        if !code.is_empty() {
            let toml = code.iter().any(|line| line.contains(" = "));
            let language = if toml { "toml" } else { "sh" };
            let _ = write!(out, "```{language}\n{}\n```\n\n", code.join("\n"));
        }
        text.clear();
        rows.clear();
        code.clear();
    };
    for line in lines {
        let line = line.strip_prefix("  ").unwrap_or(line);
        let deeper = line.starts_with("  ");
        if deeper && let Some(row) = rows.last_mut() {
            row[1].push(' ');
            row[1].push_str(line.trim());
        } else if deeper {
            if !text.is_empty() {
                flush(&mut text, &mut rows, &mut code);
            }
            code.push(line.trim());
        } else if let Some((name, meaning)) = line.split_once("  ").or_else(|| {
            let (name, meaning) = line.split_at_checked(column.filter(|_| !rows.is_empty())?)?;
            Some((name.strip_suffix(' ')?, meaning))
        }) {
            column = Some(line.len() - meaning.trim_start().len());
            if rows.is_empty() {
                flush(&mut text, &mut rows, &mut code);
            }
            rows.push(vec![name.to_owned(), meaning.trim().to_owned()]);
        } else {
            if text.is_empty() {
                flush(&mut text, &mut rows, &mut code);
            }
            text.push(line);
        }
    }
    flush(&mut text, &mut rows, &mut code);
}

/// An argument under a heading of its own, with the command's name in it, as
/// several commands have a `--env`.
fn argument(out: &mut String, command: &str, arg: &Arg) {
    let mut name = arg.to_string();
    // As the usage line has it: required arguments aren't in brackets.
    if arg.is_last_set() {
        name = format!("-- <{}>...", name.trim_matches(['<', '>', '[', ']', '.']));
    } else if arg.is_positional() && !arg.is_required_set() {
        name = format!("[{}]", name.trim_matches(['<', '>', '[', ']']));
    }
    let _ = write!(out, "### `{command} {name}`\n\n");
    let help = arg.get_long_help().or(arg.get_help());
    let help = help
        .unwrap_or_else(|| panic!("{name} has no help"))
        .to_string();
    // A default that depends on something else is part of the help.
    let (help, default) = match help.split_once(" [default: ") {
        Some((help, default)) => (
            help.to_owned(),
            Some(default.trim_end_matches(']').to_owned()),
        ),
        None => (help, None),
    };
    let _ = write!(out, "{}.", prose(&help).trim_end_matches('.'));
    if let Some(default) = default {
        let _ = write!(out, " The default is {}.", prose(&default));
    }
    if let Some(short) = arg.get_short() {
        let _ = write!(out, " Short form: `-{short}`.");
    }
    let defaults: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|v| format!("`{}`", v.to_string_lossy()))
        .collect();
    if arg.get_action().takes_values() && !defaults.is_empty() {
        let _ = write!(out, " The default is {}.", defaults.join(", "));
    }
    if let Some(variable) = arg.get_env() {
        let _ = write!(
            out,
            " The environment variable `{}` sets it too.",
            variable.to_string_lossy()
        );
    }
    out.push_str("\n\n");
    if arg.get_action().takes_values() {
        let values: Vec<Vec<String>> = arg
            .get_possible_values()
            .iter()
            .filter(|v| !v.is_hide_set())
            .map(|v| {
                let help = v.get_help().map_or_default(ToString::to_string);
                vec![format!("`{}`", v.get_name()), prose(&help)]
            })
            .collect();
        if values.iter().any(|v| !v[1].is_empty()) {
            let _ = writeln!(out, "{}", docs_page::table(&["Value", "Meaning"], &values));
        } else if !values.is_empty() {
            let names: Vec<&str> = values.iter().map(|v| v[0].as_str()).collect();
            let _ = write!(out, "One of {}.\n\n", names.join(", "));
        }
    }
}

/// A command's section, `name` being what follows `butter`, such as `spec show`.
fn describe(out: &mut String, name: &str, command: &Command) {
    let about = command
        .get_long_about()
        .or(command.get_about())
        .unwrap_or_else(|| panic!("{name} has no description"));
    let usage = command.clone().render_usage().to_string();
    let usage: Vec<&str> = usage
        .trim_start_matches("Usage: ")
        .lines()
        .map(str::trim)
        .collect();
    let usage = usage.join("\n");
    let about: Vec<String> = about
        .to_string()
        .split("\n\n")
        .map(|part| format!("{}.", prose(part).trim_end_matches('.')))
        .collect();
    let _ = write!(
        out,
        "## butter {name}\n\n{}\n\n```sh\n{usage}\n```\n\n",
        about.join("\n\n")
    );
    for arg in command.get_arguments() {
        if !arg.is_hide_set() && !arg.is_global_set() && arg.get_id() != "help" {
            argument(out, name, arg);
        }
    }
    let extra = command
        .get_after_long_help()
        .map_or_default(ToString::to_string);
    for part in extra.split("\n\n") {
        let lines: Vec<&str> = part.lines().collect();
        let Some((title, lines)) = lines.split_first() else {
            continue;
        };
        let title = title.trim().trim_end_matches(':');
        assert!(!lines.is_empty(), "{name}: “{title}” has no text");
        let (title, note) = title.split_once(" (").unwrap_or((title, ""));
        let _ = write!(out, "### `{name}`: {}\n\n", in_heading(title));
        if !note.is_empty() {
            let note = note.trim_end_matches(')');
            let _ = write!(out, "{}{}.\n\n", note[..1].to_uppercase(), &note[1..]);
        }
        block(out, title, lines);
    }
}

#[test]
fn docs_describe_every_command() {
    let mut cli = Cli::command().disable_help_subcommand(true);
    cli.build();
    let mut out = String::new();
    for command in cli.get_subcommands() {
        describe(&mut out, command.get_name(), command);
        for part in command.get_subcommands() {
            if part.get_name() != "help" {
                let name = format!("{} {}", command.get_name(), part.get_name());
                describe(&mut out, &name, part);
            }
        }
    }
    out.push_str("## Options of every command\n\n");
    for arg in cli.get_arguments() {
        if arg.is_global_set() {
            argument(&mut out, "butter", arg);
        }
    }
    out.push_str("### `butter --help`\n\nPrint help: `-h` for a short version. After a command, help for that command.\n\n");
    out.push_str("### `butter --version`\n\nPrint Butter's version. Short form: `-V`.\n");
    docs_page::check("commands.md", &out);
}

/// A title inside a heading: lower case unless it starts with a name.
fn in_heading(title: &str) -> String {
    if title.starts_with("Python") {
        return title.to_owned();
    }
    title[..1].to_lowercase() + &title[1..]
}
