//! Asking before requests are sent with an environment that wants it: the
//! app's "Confirm before sending", kept for each machine.

use std::io::{BufRead, IsTerminal as _, Write};

use butter_core::collection::{Folder, RequestEntry};
use butter_core::local::LocalSettings;
use butter_core::model::Method;
use butter_core::secrets::MemoryStore;
use butter_core::vars::Variables;

use crate::SendArgs;
use crate::run::Plan;

/// What a secret in the URL is shown as.
const MASK: &str = "••••••";

/// Whether someone can be asked: questions go to standard error, as standard
/// output may be piped.
pub fn at_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// Asks at the terminal. Anything but yes is a no.
pub fn ask(question: &str) -> bool {
    ask_with(
        question,
        &mut std::io::stdin().lock(),
        &mut std::io::stderr().lock(),
    )
}

fn ask_with(question: &str, input: &mut impl BufRead, output: &mut impl Write) -> bool {
    let _ = write!(output, "{question} [y/N] ");
    let _ = output.flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// Asks once for the whole run when its environment wants it. `items` are
/// the requests it sends, `rounds` how many times.
///
/// # Errors
///
/// The answer was no, or no one can be asked: nothing may be sent.
pub fn before_sending(
    plan: &Plan,
    args: &SendArgs,
    items: &[(Vec<&Folder>, &RequestEntry)],
    rounds: usize,
) -> Result<(), String> {
    let Some(environment) = plan.environment() else {
        return Ok(());
    };
    if args.yes || items.is_empty() {
        return Ok(());
    }
    let name = printable(&environment.name);
    let why = match LocalSettings::load(&plan.collection.root) {
        Ok(local) if !local.confirms(&environment.name) => return Ok(()),
        Ok(_) => format!("the environment `{name}` asks before sending"),
        // Why it can't be read is already a warning by now.
        Err(_) => format!("Butter can't tell whether the environment `{name}` asks before sending"),
    };
    if !at_terminal() {
        return Err(format!(
            "{why}, and there is no terminal to ask in: pass --yes to send anyway"
        ));
    }
    if ask(&question(plan, &name, items, rounds)) {
        Ok(())
    } else {
        Err("nothing was sent".to_owned())
    }
}

fn question(
    plan: &Plan,
    environment: &str,
    items: &[(Vec<&Folder>, &RequestEntry)],
    rounds: usize,
) -> String {
    let what = match items {
        [(folders, entry)] => target(plan, folders, entry),
        _ => format!("{} requests", items.len()),
    };
    let rounds = if rounds > 1 {
        format!(" in {rounds} rounds")
    } else {
        String::new()
    };
    format!("Send {what}{rounds} with {environment}?")
}

/// `POST https://shop.example/orders`, as far as it's known before scripts
/// run. Secrets aren't looked up: they stay `{{name}}`, and those given on
/// the command line are hidden.
fn target(plan: &Plan, folders: &[&Folder], entry: &RequestEntry) -> String {
    let request = &entry.request;
    let mut vars = Variables::for_request(
        &plan.collection,
        folders,
        request,
        plan.environment(),
        &MemoryStore::new(),
    );
    vars.push(plan.overrides.clone());
    let method = request.method.map_or("GET", Method::as_str);
    let url = vars.resolve(&request.url).masked(MASK);
    format!("{method} {}", printable(&url))
}

/// `text` without control characters, so a collection's file can't rewrite
/// the question on the terminal.
fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yes_is_a_yes() {
        for (answer, expected) in [
            ("y\n", true),
            ("YES\n", true),
            (" yes \n", true),
            ("\n", false),
            ("n\n", false),
            ("yep\n", false),
            // Ctrl+D.
            ("", false),
        ] {
            let mut output = Vec::new();
            let said = ask_with("Send it?", &mut answer.as_bytes(), &mut output);
            assert_eq!(said, expected, "{answer:?}");
            assert_eq!(output, b"Send it? [y/N] ");
        }
    }

    #[test]
    fn control_characters_are_left_out() {
        assert_eq!(printable("a\x1b[2K\r\nb"), "a[2Kb");
    }
}
