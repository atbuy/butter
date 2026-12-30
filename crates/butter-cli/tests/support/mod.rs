//! What the tests of the command share.

use std::process::Command;

/// `butter`, without a session bus, so that it never reaches the keyring of
/// whoever runs the tests: many short connections at once can even crash it.
pub fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_butter"));
    command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus");
    command
}
