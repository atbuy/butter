#!/bin/sh
# Installs the Butter app and the `butter` command from this folder.
#
#   ./install.sh                            # into ~/.local
#   sudo PREFIX=/usr/local ./install.sh     # for every user
#   ./install.sh --uninstall                # with the same PREFIX
set -eu

prefix=${PREFIX:-$HOME/.local}
app_id=io.github.atbuy.Butter
cd "$(dirname "$0")"

refresh() {
    update-desktop-database -q "$prefix/share/applications" 2>/dev/null || true
    gtk-update-icon-cache -qtf "$prefix/share/icons/hicolor" 2>/dev/null || true
}

case ${1:-} in
"") ;;
--uninstall)
    find bin share -type f | while read -r file; do rm -f "$prefix/$file"; done
    refresh
    echo "Removed Butter from $prefix. Your collections and settings are left alone."
    exit
    ;;
*)
    echo "usage: [PREFIX=DIR] ./install.sh [--uninstall]" >&2
    exit 2
    ;;
esac

# What the app needs and this system lacks, before anything is copied.
missing=$(LC_ALL=C ldd bin/butter-app 2>&1 | grep 'not found' || true)
if [ -n "$missing" ]; then
    echo "Butter can't run here yet. This system lacks:" >&2
    echo "$missing" >&2
    echo "See https://github.com/atbuy/butter/blob/main/docs/install.md" >&2
    exit 1
fi

# Every file is copied under another name first. If that fails, for lack of
# space or permission, what was installed before is still whole.
files=$(find bin share -type f)
discard() {
    for file in $files; do rm -f "$prefix/$file.new"; done
}
trap discard EXIT
trap 'exit 1' HUP INT TERM
for file in $files; do
    mode=644
    case $file in bin/*) mode=755 ;; esac
    # Not `install -D`, which doesn't always say why it can't make a folder.
    (umask 022 && mkdir -p "$prefix/$(dirname "$file")")
    install -m"$mode" "$file" "$prefix/$file.new"
done
desktop=share/applications/$app_id.desktop
sed "s|@BINDIR@|$prefix/bin|g" "$desktop" >"$prefix/$desktop.new"
for file in $files; do mv -f "$prefix/$file.new" "$prefix/$file"; done
trap - EXIT HUP INT TERM
refresh

echo "Installed Butter into $prefix. Open it from your app launcher, or run butter-app."
case ":$PATH:" in
*":$prefix/bin:"*) ;;
*) echo "Add $prefix/bin to your PATH to run butter and butter-app from a terminal." ;;
esac
