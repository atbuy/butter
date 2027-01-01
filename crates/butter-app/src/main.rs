//! Butter's desktop app.

mod about_page;
mod actions;
mod agent_view;
mod agents;
mod agents_bar;
mod agents_page;
mod agents_view;
mod also_check;
mod api_spec;
mod api_spec_view;
mod assets;
mod auth_editor;
mod body_editor;
mod certificates_view;
mod client_certificate_form;
mod code_editor;
mod collection_switcher;
mod compare_environments;
mod compare_view;
mod conflict_view;
mod convert_dialog;
mod copy_code;
mod diff_view;
mod doc_view;
mod docs_editor;
mod docs_reference;
mod editor;
mod engine;
mod env_color;
mod env_editor;
mod env_switcher;
mod example_dialogs;
mod example_view;
mod examples;
mod export_dialog;
mod flight;
mod git_history;
mod git_panel;
mod headers;
mod history_list;
mod history_view;
mod html_preview;
mod import_dialog;
mod import_from;
mod keymap;
mod kv_table;
mod language_server;
mod layout;
mod mock_dialog;
mod mock_server;
mod mock_view;
mod motion;
mod new_collection;
mod palette;
mod paths;
mod protect_dialog;
mod proxy_view;
mod python_prompt;
mod python_view;
mod recent;
mod remove_dialog;
mod request_view;
mod response_panel;
mod response_text;
mod runner_view;
#[cfg(test)]
mod screenshots;
mod script_editor;
mod script_help;
mod secret_findings;
mod send_several;
mod session;
mod settings;
mod settings_dialog;
mod settings_view;
mod sidebar;
mod split;
mod status_field;
mod theme;
mod toast;
mod together_view;
mod ui;
mod updates;
mod var_input;
mod var_scope;
mod version_button;
mod vim_mode;
mod workspace;
mod zoom;

use std::path::PathBuf;
use std::process::ExitCode;

use gpui::{
    App, AppContext as _, Bounds, TaskExt as _, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};
use gpui_component::Root;
use gpui_platform::application;

use crate::settings::Settings;
use crate::workspace::Workspace;

/// The desktop's name for Butter's windows, matching its desktop entry.
const APP_ID: &str = "io.github.atbuy.Butter";

const USAGE: &str = "\
Usage: butter-app [PATH]

Opens Butter with the collection used last. With PATH, opens the collection
holding it: the collection folder, a folder inside it, or one of its files.

Options:
  -h, --help     Print this help
  -V, --version  Print the version
";

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run(Option<PathBuf>),
    Help,
    Version,
}

fn parse_args(args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<Command, String> {
    let mut path = None;
    let mut only_paths = false;
    for arg in args {
        let text = arg.to_string_lossy();
        if !only_paths && text.starts_with('-') && text != "-" {
            match text.as_ref() {
                "-h" | "--help" => return Ok(Command::Help),
                "-V" | "--version" => return Ok(Command::Version),
                "--" => only_paths = true,
                _ => return Err(format!("unknown option '{text}'")),
            }
        } else if path.is_some() {
            return Err("only one PATH can be given".to_owned());
        } else {
            path = Some(PathBuf::from(arg));
        }
    }
    Ok(Command::Run(path))
}

/// Takes as many open files as the system allows, instead of the 1,024 a
/// desktop app usually starts with: each request on its way needs one, and
/// so does the rest of Butter meanwhile.
fn allow_many_connections() {
    #[cfg(unix)]
    {
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let limit = getrlimit(Resource::Nofile);
        // macOS says there is no limit, but refuses more than this.
        let most = limit.maximum.or(Some(10_240));
        if limit.current.is_some_and(|now| Some(now) < most) {
            let new = Rlimit {
                current: most,
                maximum: limit.maximum,
            };
            if let Err(err) = setrlimit(Resource::Nofile, new) {
                log::warn!("can't allow more open connections: {err}");
            }
        }
    }
}

fn main() -> ExitCode {
    // Started by Git to ask a question, such as a password: ask the Butter
    // that started Git, and end.
    if let Some(code) = butter_core::git::askpass::helper_main() {
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    // Errors, and Butter's own warnings, go to standard error. RUST_LOG
    // picks other levels and modules.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("error,butter_app=warn"),
    )
    .init();
    let open = match parse_args(std::env::args_os().skip(1)) {
        Ok(Command::Run(path)) => path,
        Ok(Command::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Command::Version) => {
            println!("butter-app {}", butter_core::VERSION);
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    allow_many_connections();

    // A relative path means relative to where Butter was started.
    let open = open.map(|p| std::path::absolute(&p).unwrap_or(p));

    let (settings, settings_problem) = Settings::load();
    let (keys, keys_problem) = keymap::UserKeys::load();
    let mut problems: Vec<String> = [settings_problem, keys_problem]
        .into_iter()
        .flatten()
        .map(|p| p.to_string())
        .collect();
    for problem in &problems {
        eprintln!("warning: {problem}");
    }

    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(err) = assets::load_fonts(cx) {
                eprintln!("warning: can't load the bundled fonts: {err}");
            }
            gpui_component::init(cx);
            if let Err(err) = theme::init(cx) {
                eprintln!("error: the built-in theme is broken: {err:#}");
                cx.quit();
                return;
            }
            if let Some(dir) = theme::user_dir() {
                theme::load_user_themes(&dir, cx);
            }
            for problem in theme::problems(cx) {
                eprintln!("warning: theme {problem}");
            }
            if !theme::select(&settings.theme, cx) {
                problems.push(format!(
                    "There is no theme named “{}”; using {}.",
                    settings.theme,
                    theme::DEFAULT_THEME
                ));
            }
            cx.set_global(keys);
            actions::init(cx);
            vim_mode::init(settings.vim_mode, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let notice = (!problems.is_empty()).then(|| problems.join("\n"));
            open_window(settings, notice, open, cx);
        });
    ExitCode::SUCCESS
}

fn open_window(settings: Settings, notice: Option<String>, open: Option<PathBuf>, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Butter".into()),
            ..TitlebarOptions::default()
        }),
        app_id: Some(APP_ID.to_owned()),
        window_min_size: Some(size(px(640.0), px(420.0))),
        ..WindowOptions::default()
    };
    cx.open_window(options, |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(settings, notice, open, window, cx));
        // Closing the window with unsaved edits asks first.
        let guard = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let unsaved = guard
                .upgrade()
                .map_or_default(|workspace| workspace.read(cx).unsaved(cx));
            workspace::may_close(unsaved, window, cx, |window, _| window.remove_window())
        });
        cx.new(|cx| Root::new(workspace, window, cx))
    })
    .detach_and_log_err(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        parse_args(args.iter().map(Into::into))
    }

    #[test]
    fn arguments() {
        assert_eq!(parse(&[]), Ok(Command::Run(None)));
        assert_eq!(parse(&["api"]), Ok(Command::Run(Some("api".into()))));
        assert_eq!(
            parse(&["--", "-odd-name"]),
            Ok(Command::Run(Some("-odd-name".into())))
        );
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
        assert_eq!(parse(&["x", "--version"]), Ok(Command::Version));
        assert!(parse(&["--nope"]).unwrap_err().contains("--nope"));
        assert!(parse(&["a", "b"]).is_err());
    }
}
