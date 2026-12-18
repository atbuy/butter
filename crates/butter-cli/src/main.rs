//! The `butter` command.

mod report;
mod run;
mod style;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// A fast, Git-friendly HTTP client.
#[derive(Debug, Parser)]
#[command(name = "butter", version, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// When to use colours
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto, global = true)]
    color: ColorWhen,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Send a request, or every request in a folder, in collection order
    #[command(after_long_help = RUN_EXAMPLES)]
    Run(RunArgs),
}

const RUN_EXAMPLES: &str = "\
Examples:
  butter run users/get-user.bru --env local
  butter run orders --env staging --env-var token=abc123
  butter run users/get-user.bru -q --body | jq .name
  butter run . --env ci --output json > results.json

Exit codes:
  0  every request got a 1xx, 2xx or 3xx response
  1  a request got a 4xx or 5xx response, or could not be prepared
  2  wrong usage, or the collection or environment can't be used
  3  a request got no response: DNS, connection, TLS or timeout";

#[derive(Debug, Args)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent switch"
)]
struct RunArgs {
    /// A request file, or a folder whose requests are all sent
    path: PathBuf,

    /// The environment to use, by name
    #[arg(short, long, value_name = "NAME")]
    env: Option<String>,

    /// Set a variable, overriding every other value (repeatable)
    #[arg(long = "env-var", value_name = "NAME=VALUE", value_parser = parse_pair)]
    env_vars: Vec<(String, String)>,

    /// Print each response body
    #[arg(long)]
    body: bool,

    /// Print the raw request and response of every hop
    #[arg(long)]
    raw: bool,

    /// Print every hop with its timing and connection
    #[arg(long)]
    timeline: bool,

    /// Print only what --body and --raw ask for, and errors
    #[arg(short, long)]
    quiet: bool,

    /// Output format
    #[arg(short, long, value_enum, value_name = "FORMAT", default_value_t = Format::Pretty)]
    output: Format,

    /// Stop at the first request that fails
    #[arg(long)]
    bail: bool,

    /// Give up on a request after this long, such as 30s or 500ms
    #[arg(long, value_name = "TIME", value_parser = parse_duration)]
    timeout: Option<Duration>,

    /// Don't follow redirects
    #[arg(long)]
    no_follow: bool,

    /// The most redirects to follow
    #[arg(long, value_name = "N", default_value_t = 10)]
    max_redirects: usize,

    /// Use HTTP/1.1 even when a server offers HTTP/2
    #[arg(long)]
    http1: bool,

    /// Skip TLS certificate checks
    #[arg(short = 'k', long)]
    insecure: bool,

    /// Also trust the certificate authorities in this PEM file
    #[arg(long, value_name = "FILE")]
    cacert: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum ColorWhen {
    #[value(help = "When writing to a terminal, unless NO_COLOR is set")]
    Auto,
    #[value(help = "Even when writing to a file or a pipe")]
    Always,
    #[value(help = "Plain text only")]
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    /// Readable, coloured lines
    Pretty,
    /// One JSON document, for scripts
    Json,
}

/// How a run ended, as the process exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Passed = 0,
    Failed = 1,
    Usage = 2,
    Network = 3,
}

fn parse_pair(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.trim().is_empty() => {
            Ok((name.trim().to_owned(), value.to_owned()))
        }
        _ => Err(format!("expected NAME=VALUE, got `{text}`")),
    }
}

fn parse_duration(text: &str) -> Result<Duration, String> {
    let text = text.trim();
    let (number, unit) = text
        .find(|c: char| c.is_ascii_alphabetic())
        .map_or((text, "s"), |i| text.split_at(i));
    let number: f64 = number
        .trim()
        .parse()
        .map_err(|_| format!("`{text}` is not a time, such as 30s or 500ms"))?;
    let seconds = match unit {
        "ms" => number / 1000.0,
        "s" => number,
        "m" => number * 60.0,
        _ => return Err(format!("`{unit}` is not a unit: use ms, s or m")),
    };
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|d| !d.is_zero())
        .ok_or_else(|| format!("`{text}` is not a usable time"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.color {
        ColorWhen::Auto => {}
        ColorWhen::Always => anstream::ColorChoice::Always.write_global(),
        ColorWhen::Never => anstream::ColorChoice::Never.write_global(),
    }
    let outcome = match cli.command {
        Command::Run(args) => {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("the async runtime starts");
            runtime.block_on(run::run(args))
        }
    };
    ExitCode::from(outcome as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }

    #[test]
    fn parses_times() {
        assert_eq!(parse_duration("30"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("1.5s"), Ok(Duration::from_millis(1500)));
        assert_eq!(parse_duration("250ms"), Ok(Duration::from_millis(250)));
        assert_eq!(parse_duration("2m"), Ok(Duration::from_secs(120)));
        assert!(parse_duration("0").is_err());
        assert!(parse_duration("soon").is_err());
        assert!(parse_duration("5h").is_err());
    }

    #[test]
    fn parses_pairs() {
        assert_eq!(parse_pair("a=b=c"), Ok(("a".into(), "b=c".into())));
        assert_eq!(parse_pair("empty="), Ok(("empty".into(), String::new())));
        assert!(parse_pair("=x").is_err());
        assert!(parse_pair("novalue").is_err());
    }
}
