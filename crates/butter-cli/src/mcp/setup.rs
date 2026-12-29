//! `butter mcp setup`: adding Butter to an agent's settings.

use anstream::{eprintln, println};
use butter_core::agent::connect::{Homes, Program, State};
use butter_core::agent::{self, Agents, Refusal};

use crate::style::{DIM, PASS, WARN};
use crate::{Agent, Outcome, SetupArgs, confirm, report};

fn program(agent: Agent) -> Program {
    match agent {
        Agent::ClaudeCode => Program::ClaudeCode,
        Agent::OpenCode => Program::OpenCode,
        Agent::Codex => Program::Codex,
    }
}

pub fn setup(args: &SetupArgs) -> Outcome {
    let done = Homes::of_user()
        .ok_or_else(|| "there is no home folder with agents' settings".to_owned())
        .and_then(|homes| match args.agent.map(program) {
            Some(program) if args.remove => remove(program, &homes, args.yes),
            Some(program) => add(program, &homes, args.yes),
            None => add_all(&homes),
        });
    match done {
        Ok(()) => {
            if !args.remove {
                remind();
            }
            Outcome::Passed
        }
        Err(why) => {
            report::usage_error(&why);
            Outcome::Usage
        }
    }
}

/// Lists the agents, then offers to add Butter to each that is here.
fn add_all(homes: &Homes) -> Result<(), String> {
    println!();
    let mut missing = Vec::new();
    for program in Program::ALL {
        let state = match program.state(homes) {
            Ok(State::Connected) => format!("{PASS}connected{PASS:#}"),
            Ok(State::NotInstalled) => format!("{DIM}not found{DIM:#}"),
            Ok(State::Disconnected) => {
                missing.push(program);
                "not connected".to_owned()
            }
            Err(why) => format!("{WARN}{why}{WARN:#}"),
        };
        println!("  {:<12}  {state}", program.name());
    }
    println!();
    if missing.is_empty() {
        return Ok(());
    }
    if !confirm::at_terminal() {
        println!("Give an agent and --yes to add Butter to it.");
        return Ok(());
    }
    for program in missing {
        add(program, homes, false)?;
        println!();
    }
    Ok(())
}

fn add(program: Program, homes: &Homes, yes: bool) -> Result<(), String> {
    let name = program.name();
    match program.state(homes)? {
        State::Connected => {
            println!("{name} is already connected.");
            return Ok(());
        }
        State::NotInstalled if !yes => {
            return Err(format!(
                "{name} wasn't found on this computer: pass --yes to write its settings anyway"
            ));
        }
        State::NotInstalled | State::Disconnected => {}
    }
    let change = program.preview(homes)?;
    println!("{DIM}{}{DIM:#}", change.file.display());
    for line in &change.lines {
        if line.added {
            println!("{PASS}+ {}{PASS:#}", line.text);
        } else {
            println!("  {}", line.text);
        }
    }
    println!();
    if !agreed(&format!("Add Butter to {name}?"), yes)? {
        println!("Nothing was changed.");
        return Ok(());
    }
    program.connect(homes)?;
    println!("{PASS}✓{PASS:#} Added. Start {name} again to use it.");
    Ok(())
}

fn remove(program: Program, homes: &Homes, yes: bool) -> Result<(), String> {
    let name = program.name();
    if program.state(homes)? != State::Connected {
        println!("{name} isn't connected.");
        return Ok(());
    }
    if !agreed(&format!("Remove Butter from {name}?"), yes)? {
        println!("Nothing was changed.");
        return Ok(());
    }
    program.disconnect(homes)?;
    println!("{PASS}✓{PASS:#} Removed.");
    Ok(())
}

fn agreed(question: &str, yes: bool) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !confirm::at_terminal() {
        return Err("there is no terminal to ask in: pass --yes to make the change".to_owned());
    }
    Ok(confirm::ask(question))
}

/// Connecting alone allows nothing.
fn remind() {
    let off = agent::file()
        .is_none_or(|file| matches!(Agents::for_agent(&file), Err(Refusal::TurnedOff)));
    if off {
        eprintln!(
            "{WARN}AI agents are turned off.{WARN:#} Turn them on in Butter: Settings, Agents."
        );
    }
}
