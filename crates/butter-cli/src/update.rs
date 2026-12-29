//! `butter update`.

use std::io::{IsTerminal as _, Write as _};

use anstream::{eprint, println};
use butter_core::http::format_size;
use butter_core::update::{Error, Kind, Release, Updater};

use crate::style::{BOLD, DIM, PASS};
use crate::{Outcome, UpdateArgs, report};

pub async fn update(args: &UpdateArgs) -> Outcome {
    match try_update(args).await {
        Ok(outcome) => outcome,
        Err(err) => {
            report::usage_error(&err.to_string());
            match err {
                Error::NoResponse(_) => Outcome::Network,
                Error::NotHere(_) => Outcome::Usage,
                Error::Failed(_) => Outcome::Failed,
            }
        }
    }
}

async fn try_update(args: &UpdateArgs) -> Result<Outcome, Error> {
    let updater = Updater::new()?;
    let latest = updater.latest().await?;
    let current = updater.current();
    let Some(version) = updater.current_version() else {
        return Err(Error::NotHere(format!(
            "this Butter was built without a version, so it can't be compared with the latest release, {}: build it with `make install`, or install the release from {}",
            latest.name,
            updater.page(&latest)
        )));
    };
    if version > latest.version {
        println!(
            "Butter {current} is newer than the latest release, {}.",
            latest.name
        );
        return Ok(Outcome::Passed);
    }
    if version == latest.version {
        println!("Butter {current} is the latest version.");
        return Ok(Outcome::Passed);
    }

    if args.check {
        println!(
            "{BOLD}Butter {} is available.{BOLD:#} You have {current}.",
            latest.name
        );
        println!("To install it, run `butter update`.");
        whats_new(&updater, &latest);
        return Ok(Outcome::Failed);
    }

    let installation = updater.installation()?;
    println!("Updating Butter {current} to {}.", latest.name);
    let progress = Progress::new();
    let package = updater
        .download(&latest, installation.kind, |received, total| {
            progress.show(received, total);
        })
        .await;
    progress.clear();
    installation.install(&package?)?;
    println!(
        "{PASS}Butter {} is installed{PASS:#} in {}.",
        latest.name,
        installation.place().display()
    );
    if installation.kind == Kind::App {
        println!("If the app is open, restart it to use the new version.");
    }
    whats_new(&updater, &latest);
    Ok(Outcome::Passed)
}

fn whats_new(updater: &Updater, release: &Release) {
    println!("{DIM}What's new: {}{DIM:#}", updater.page(release));
}

/// A line that counts, for who is watching.
struct Progress {
    shown: bool,
}

impl Progress {
    fn new() -> Self {
        Self {
            shown: std::io::stderr().is_terminal(),
        }
    }

    fn show(&self, received: u64, total: Option<u64>) {
        if !self.shown {
            return;
        }
        let size = |bytes| format_size(usize::try_from(bytes).unwrap_or(usize::MAX));
        match total {
            Some(total) => eprint!(
                "\r\x1b[KDownloading: {}% of {}",
                received * 100 / total.max(1),
                size(total)
            ),
            None => eprint!("\r\x1b[KDownloading: {}", size(received)),
        }
        let _ = std::io::stderr().flush();
    }

    fn clear(&self) {
        if self.shown {
            eprint!("\r\x1b[K");
        }
    }
}
