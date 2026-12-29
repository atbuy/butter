#!/bin/sh
# Installs Butter's latest release, the app and the `butter` command, or
# updates the one that is there:
#
#   curl -sSfL https://atbuy.github.io/butter/install.sh | bash
#
# It goes into ~/.local, or where Butter already is. For every user, or to
# remove Butter (your collections and settings are left alone):
#
#   curl -sSfL https://atbuy.github.io/butter/install.sh | sudo PREFIX=/usr/local bash
#   curl -sSfL https://atbuy.github.io/butter/install.sh | bash -s -- --uninstall
#
# Nothing is unpacked before the release's signature and hash fit.
set -eu

releases=https://github.com/atbuy/butter/releases
script=https://atbuy.github.io/butter/install.sh
# As in dist/allowed_signers.
signers='butter ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJBcYbC54FLG1rIwO9uUO14DKv34Py5IuwpIqvDhsi+H'
package=butter-app-x86_64-linux

fail() {
    echo "error: $*" >&2
    exit 1
}

# download FILE: a file of the release, into $dir.
download() {
    quiet=-sS
    if [ "$1" = "$package.tar.gz" ] && [ -t 2 ]; then quiet=-#; fi
    status=$(curl "$quiet" -L -o "$dir/$1" -w '%{http_code}' "$releases/download/v$version/$1") ||
        fail "$1 couldn't be downloaded"
    case $status in
    200) ;;
    404) fail "Butter $version has no $1, so it wasn't installed" ;;
    *) fail "github.com answered $status for $1" ;;
    esac
}

# The version a program in $prefix says it has, or nothing.
version_of() {
    "$prefix/bin/$1" --version 2>/dev/null </dev/null | awk 'NR == 1 { print $2 }' || true
}

# A version as `sort -V` orders it: 0.3.0-rc.1 comes before 0.3.0, and
# 0.3.0-5-gf63cffb, five commits later, after it.
sortable() {
    echo "$1" | sed -E 's/-([0-9]+)-g[0-9a-f]+$/+\1/; s/-/~/'
}

newer() {
    [ "$1" != "$2" ] &&
        [ "$({ sortable "$1"; sortable "$2"; } | LC_ALL=C sort -V | tail -n 1)" = "$(sortable "$1")" ]
}

# Where Butter is, or ~/.local. Build folders and unpacked downloads, which
# may be on the PATH too, don't count.
find_prefix() {
    prefix=
    app=$(command -v butter-app || true)
    if [ -n "$app" ]; then
        bin=$(dirname "$(readlink -f "$app")")
        case $bin in
        /usr/local/bin) prefix=/usr/local ;;
        /usr/* | /bin | /nix/* | /gnu/* | /snap/*)
            fail "$app belongs to your system's package manager: update it there" ;;
        */bin) [ -e "${bin%/bin}/install.sh" ] || prefix=${bin%/bin} ;;
        esac
    fi
    if [ -z "$prefix" ]; then
        [ -z "${SUDO_USER:-}" ] || fail "say where to install it for every user: curl -sSfL $script | sudo PREFIX=/usr/local bash"
        prefix=$HOME/.local
    fi
}

# In a function, so that nothing runs if the script arrives only in part.
main() {
    action=${1:-}
    case $action in
    "" | --uninstall) ;;
    *)
        echo "usage: curl -sSfL $script | [PREFIX=DIR] bash [-s -- --uninstall]" >&2
        exit 2
        ;;
    esac
    [ "$(uname -s) $(uname -m)" = "Linux x86_64" ] ||
        fail "releases are made for Linux on x86-64 only, and this is $(uname -s) on $(uname -m)"
    for tool in curl tar gzip sha256sum install; do
        command -v "$tool" >/dev/null || fail "$tool is needed and isn't installed"
    done
    command -v ssh-keygen >/dev/null ||
        fail "ssh-keygen is needed to check the release's signature: install OpenSSH (openssh-client on Debian and Ubuntu)"

    prefix=${PREFIX:-}
    case $prefix in
    "") find_prefix ;;
    /*) ;;
    *) fail "PREFIX needs a full path, such as /usr/local" ;;
    esac
    place=$prefix/bin
    while [ ! -e "$place" ]; do place=$(dirname "$place"); done
    [ -w "$place" ] || fail "you can't write to $place: curl -sSfL $script | sudo PREFIX=$prefix bash${action:+ -s -- $action}"

    latest=$(curl -sSf -o /dev/null -w '%{redirect_url}' "$releases/latest") || fail "github.com gave no usable response"
    case $latest in
    */releases/tag/v[0-9]*) version=${latest##*/v} ;;
    *) fail "there is no release yet" ;;
    esac

    current=
    if [ -z "$action" ]; then
        [ ! -e "$prefix/bin/butter" ] || current=$(version_of butter)
        [ ! -e "$prefix/bin/butter-app" ] || current=$(version_of butter-app)
        case $current in
        "" | [0-9]*) ;;
        *) fail "the Butter in $prefix was built without a version, so it can't be compared with $version: remove it first" ;;
        esac
        if [ "$current" = "$version" ] && [ -e "$prefix/bin/butter-app" ]; then
            echo "Butter $version, the latest version, is already installed in $prefix."
            exit
        elif [ -n "$current" ] && newer "$current" "$version"; then
            echo "The Butter in $prefix, $current, is newer than the latest release, $version."
            exit
        fi
    fi

    dir=$(mktemp -d)
    trap 'rm -rf "$dir"' EXIT
    trap 'exit 1' HUP INT TERM
    case $action$current in
    --uninstall) echo "Getting the list of what to remove from Butter $version." ;;
    "" | "$version") echo "Installing Butter $version into $prefix." ;;
    *) echo "Updating Butter $current to $version in $prefix." ;;
    esac
    download SHA256SUMS
    download SHA256SUMS.sig
    # The signature is for one version, so that an old release can't be served
    # as a new one.
    echo "$signers" >"$dir/signers"
    ssh-keygen -Y verify -f "$dir/signers" -I butter -n "butter-v$version" -s "$dir/SHA256SUMS.sig" \
        <"$dir/SHA256SUMS" >/dev/null 2>&1 ||
        fail "the signature of Butter $version doesn't fit, so it wasn't installed"
    grep "^[0-9a-f]\{64\}  $package\.tar\.gz\$" "$dir/SHA256SUMS" >"$dir/hash" ||
        fail "SHA256SUMS doesn't list $package.tar.gz"
    download "$package.tar.gz"
    (cd "$dir" && sha256sum --status -c hash) ||
        fail "$package.tar.gz doesn't have the signed hash, so it wasn't installed"

    tar -xzf "$dir/$package.tar.gz" -C "$dir"
    PREFIX=$prefix sh "$dir/$package/install.sh" ${action:+"$action"} </dev/null
    [ -z "$action" ] || exit 0
    if [ -n "$current" ] && [ "$current" != "$version" ]; then
        echo "If the app is open, restart it to use the new version."
    fi
    other=$(command -v butter || true)
    if [ -n "$other" ] && [ "$(readlink -f "$other")" != "$(readlink -f "$prefix/bin/butter")" ]; then
        echo "Your shell finds another butter first: $other"
    fi
}

main "$@"
