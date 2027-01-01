# Installing Butter

Butter runs on Linux. Install a release for x86-64, or build it from source.

## Install

```sh
curl -sSfL https://atbuy.github.io/butter/install.sh | bash
```

This installs the latest release into `~/.local`, or updates Butter where it already is. For every user:

```sh
curl -sSfL https://atbuy.github.io/butter/install.sh | sudo PREFIX=/usr/local bash
```

The [script](https://atbuy.github.io/butter/install.sh) checks the release's signature and hash before it unpacks anything, which needs `ssh-keygen` from OpenSSH. It leaves a build of your own alone when that is newer than the release.

This has the desktop app and the `butter` command, for systems with <abbr title="The C library most Linux programs use. ldd --version shows yours.">glibc</abbr> 2.35 or newer, such as Ubuntu 22.04, Debian 12 and Fedora 36. If a library is missing, the script names it and installs nothing. The app also needs a Vulkan or OpenGL driver, which desktops usually have. On Debian and Ubuntu, the libraries are:

```sh
sudo apt-get install libdbus-1-3 libxcb1 libxkbcommon0 libxkbcommon-x11-0
```

## Download

To install by hand, download the release and run the script inside:

```sh
curl -sSfL https://github.com/atbuy/butter/releases/latest/download/butter-app-x86_64-linux.tar.gz | tar -xz
cd butter-app-x86_64-linux
./install.sh                            # into ~/.local
sudo PREFIX=/usr/local ./install.sh     # or for every user
```

### Check the download

Each [release](https://github.com/atbuy/butter/releases) has a `SHA256SUMS` file with the hash of every download. With both in one folder:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

The files are also signed by the workflow that built them. With the [GitHub CLI](https://cli.github.com), check that one came from this repository:

```sh
gh attestation verify butter-app-x86_64-linux.tar.gz --repo atbuy/butter
```

Each release is also signed with a key that isn't kept on GitHub, so someone who gets into the repository there can't sign one. `butter update` checks this itself. By hand, with the version you downloaded and `SHA256SUMS.sig` in the same folder:

```sh
curl -sSfLO https://raw.githubusercontent.com/atbuy/butter/main/dist/allowed_signers
ssh-keygen -Y verify -f allowed_signers -I butter -n butter-v0.3.0 -s SHA256SUMS.sig < SHA256SUMS
```

## Update

The app shows its version in the bottom right corner. Click it, and choose **Check for updates**. If there is a newer version, **Update** installs it, and **Restart Butter** opens it with the same collection, after asking about unsaved requests. Until then you can go on with the version you have.

To have Butter look by itself, turn on **Check for updates when Butter starts** in Settings, under About. It then looks each time it starts, and shows a yellow dot beside the version when there is a newer one.

With **Install updates automatically** it also installs the newer version, while you work. You have it the next time Butter starts: Butter never restarts by itself. If a version can't be installed, About says why, and Butter doesn't try that one again until you press **Try again**. This isn't available for your own builds, for copies from a package manager and where you would need `sudo`.

Both are off unless you turn them on.

In a terminal, `butter update` installs the latest release over the one you have: the app and the command, or only the command if you have no app. `butter upgrade` does the same. Your collections and settings are left alone. To see whether there is a newer release without installing it:

<!-- demo: terminal -->

```sh
butter update --check
```

```output
Butter 0.3.0 is available. You have 0.2.1.
To install it, run `butter update`.
What's new: https://github.com/atbuy/butter/releases/tag/v0.3.0
```

<!-- end demo -->

The command looks for updates only when you run it. Butter asks GitHub, through your proxy if you have one, and sends nothing about you or your collections.

However you update:

- **Only signed releases are installed.** Butter checks the signature and the hash of the download, and that the new version starts on your system. If anything is wrong, the old version stays.
- **For every user.** If Butter is in a folder you can't write to, you are given the command to run with `sudo`, such as `sudo /usr/local/bin/butter update`.
- **From a package manager.** Update Butter there. Butter leaves those copies alone.
- **Built from source.** Your build can be newer than the latest release, and is then left as it is.

Version 0.2.1 and older can't update themselves. Run the [install script](#install) once, which updates them too.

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

```sh
curl -sSfL https://atbuy.github.io/butter/install.sh | bash -s -- --uninstall
```

Your collections and settings are left alone. If Butter was installed for every user, put `sudo PREFIX=/usr/local` before `bash`. `./install.sh --uninstall` from a download and `make uninstall` from the source do the same, with the `PREFIX` of the install.
