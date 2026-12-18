//! The `butter` command.

use clap::Parser;

/// A fast, Git-friendly HTTP client.
#[derive(Debug, Parser)]
#[command(name = "butter", version, about, long_about = None)]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
}
