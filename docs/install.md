# Installing Butter

Butter runs on Linux and is built from source with Rust 1.100 or newer.

## System libraries

On Debian and Ubuntu, install these first:

```sh
sudo apt-get install build-essential pkg-config libdbus-1-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libfreetype-dev
```

Other distributions have the same libraries under similar names.

## Build and install

```sh
make install                          # into ~/.local
sudo make install PREFIX=/usr/local   # or for every user
```

This installs:

- `butter-app`, the desktop app, with its launcher entry and icon
- `butter`, the command, with its manual pages and shell completions for Bash, Zsh and fish

If your shell can't find `butter`, add `~/.local/bin` to your `PATH`.

## Only the command

`cargo build --release -p butter-cli` gives `target/release/butter`, which needs no desktop. For CI, see [running tests in CI](ci.md#getting-butter).

## Uninstall

Run `make uninstall` with the same `PREFIX` as the install. Your collections and settings are left alone.
