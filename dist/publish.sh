#!/bin/sh
# Signs a release that is waiting as a draft on GitHub, and publishes it.
#
#   dist/publish.sh v0.3.0
#
# The release workflow makes the draft. This downloads it, checks that the
# workflow built its files from that tag, signs their hashes with your key and
# publishes the release. It needs the GitHub CLI, signed in (`gh auth login`).
# A release that is out without a signature is only signed.
#
# The key is ~/.ssh/butter_release, or the one BUTTER_SIGNING_KEY names. To make
# it, once, with a password of its own:
#
#   ssh-keygen -t ed25519 -C butter -f ~/.ssh/butter_release
#   echo "butter $(cut -d' ' -f1,2 ~/.ssh/butter_release.pub)" >> dist/allowed_signers
#
# Then commit dist/allowed_signers, which has only the public half. Keep a copy
# of the key somewhere safe: installed copies of Butter accept only the keys
# they were built with. To change keys, add the new one a release before you
# sign with it.
set -eu

fail() {
    echo "error: $*" >&2
    exit 1
}

tag=${1:-}
echo "$tag" | grep -qxE 'v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?' || {
    echo "usage: dist/publish.sh v0.3.0" >&2
    exit 2
}
key=${BUTTER_SIGNING_KEY:-$HOME/.ssh/butter_release}
signers=$(cd "$(dirname "$0")" && pwd)/allowed_signers
export GH_REPO=atbuy/butter

for tool in gh ssh-keygen sha256sum; do
    command -v "$tool" >/dev/null || fail "$tool isn't installed"
done
[ -f "$key" ] || fail "there is no key at $key: see the start of this script"

state=$(gh release view "$tag" --json isDraft,assets \
    --jq 'if .isDraft then "draft" elif any(.assets[]; .name == "SHA256SUMS.sig") then "signed" else "unsigned" end') ||
    fail "there is no release $tag yet: wait for the workflow"
[ "$state" != signed ] || fail "$tag is already signed and published"

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
trap 'exit 1' HUP INT TERM
gh release download "$tag" --dir "$dir"
cd "$dir"
rm -f SHA256SUMS.sig # from an earlier try

for file in butter-app-x86_64-linux.tar.gz butter-x86_64-linux.tar.gz; do
    grep -q "^[0-9a-f]\{64\}  $file\$" SHA256SUMS || fail "SHA256SUMS doesn't list $file"
    gh attestation verify "$file" --repo "$GH_REPO" --source-ref "refs/tags/$tag" \
        --signer-workflow "$GH_REPO/.github/workflows/release.yml" >/dev/null ||
        fail "$file wasn't built by the release workflow from $tag"
done
sha256sum --strict -c SHA256SUMS

# The version is part of what is signed, so an old release can't pass for a
# new one.
ssh-keygen -Y sign -f "$key" -n "butter-$tag" SHA256SUMS
ssh-keygen -Y verify -f "$signers" -I butter -n "butter-$tag" -s SHA256SUMS.sig <SHA256SUMS ||
    fail "$key isn't one of the keys in dist/allowed_signers"

gh release upload "$tag" SHA256SUMS.sig --clobber
[ "$state" = draft ] || exit 0
case $tag in
*-*) gh release edit "$tag" --draft=false --prerelease=true --latest=false ;;
*) gh release edit "$tag" --draft=false --prerelease=false --latest=true ;;
esac
