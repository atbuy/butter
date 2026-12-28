# Installing Butter

Butter runs on Linux. Download a release for x86-64, or build it from source.

## Download

```sh
curl -sSfL https://github.com/atbuy/butter/releases/latest/download/butter-app-x86_64-linux.tar.gz | tar -xz
cd butter-app-x86_64-linux
./install.sh                            # into ~/.local
sudo PREFIX=/usr/local ./install.sh     # or for every user
```

This has the desktop app and the `butter` command, for systems with <abbr title="The C library most Linux programs use. ldd --version shows yours.">glibc</abbr> 2.35 or newer, such as Ubuntu 22.04, Debian 12 and Fedora 36. If a library is missing, `install.sh` names it and installs nothing. The app also needs a Vulkan or OpenGL driver, which desktops usually have. On Debian and Ubuntu, the libraries are:

```sh
sudo apt-get install libdbus-1-3 libxcb1 libxkbcommon0 libxkbcommon-x11-0
```

To update, download and install the new release the same way.

### Check the download

Each [release](https://github.com/atbuy/butter/releases) has a `SHA256SUMS` file with the hash of every download. With both in one folder:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

The files are also signed by the workflow that built them. With the [GitHub CLI](https://cli.github.com), check that one came from this repository:

```sh
gh attestation verify butter-app-x86_64-linux.tar.gz --repo atbuy/butter
```

## Build from source

You need Git and Rust 1.100 or newer.

### System libraries

On Debian and Ubuntu, install these first:

```sh
sudo apt-get install build-essential pkg-config libdbus-1-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig-dev libfreetype-dev
```

Other distributions have the same libraries under similar names.

### Build and install

```sh
git clone https://github.com/atbuy/butter.git
cd butter
make install                          # into ~/.local
sudo make install PREFIX=/usr/local   # or for every user
```

This installs:

- `butter-app`, the desktop app, with its launcher entry and icon
- `butter`, the command, with its manual pages and shell completions for Bash, Zsh and fish

> [!TIP]
> If your shell can't find `butter`, add `~/.local/bin` to your `PATH`.

## Only the command

Each release also has `butter` alone, as one static file that needs no desktop. From source, `cargo build --release -p butter-cli` gives `target/release/butter`. For CI, see [running tests in CI](ci.md#getting-butter).

## Uninstall

Run `./install.sh --uninstall` from the download, or `make uninstall` from the source, with the same `PREFIX` as the install. Your collections and settings are left alone.
