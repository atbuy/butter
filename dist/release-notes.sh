#!/bin/sh
# Prints the notes for a release, from the commits since the one before it.
#
#   dist/release-notes.sh v0.2.0
#
# `feat` commits are listed as new and `fix` commits as fixed; `!` after the
# type marks a breaking change. Other commits are left out. The first release
# has nothing to fix yet, so it lists only what is new. The tag need not
# exist: the notes are then for the current commit.
set -eu

tag=$1
repo=https://github.com/atbuy/butter
end=$(git rev-parse --verify -q "$tag^{commit}" || git rev-parse HEAD)

# A release follows the last release; a pre-release follows any tag.
case $tag in
*-*) previous=$(git describe --tags --abbrev=0 --match 'v[0-9]*' "$end^" 2>/dev/null || true) ;;
*) previous=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude '*-*' "$end^" 2>/dev/null || true) ;;
esac
range=${previous:+$previous..}$end

# section TITLE TYPE: the commits whose type matches, without it.
section() {
    git log --no-merges --format='%s (%h)' "$range" | awk -v title="$1" -v type="^($2): *" '
        $0 ~ type {
            sub(type, "")
            if (!found++) print "## " title "\n"
            print "- " toupper(substr($0, 1, 1)) substr($0, 2)
        }
        END { if (found) print "" }'
}

if [ -n "$previous" ]; then
    section "Breaking changes" '[a-z]+([(][^)]*[)])?!'
    section "New" 'feat([(][^)]*[)])?'
    section "Faster" 'perf([(][^)]*[)])?'
    section "Fixed" 'fix([(][^)]*[)])?'
else
    printf 'The first release of Butter.\n\n'
    section "What it does" 'feat([(][^)]*[)])?!?'
fi

cat <<END
## Downloads

For x86-64 Linux:

- \`butter-app-x86_64-linux.tar.gz\`: the desktop app and the \`butter\` command. Unpack it and run \`./install.sh\`; [installing Butter]($repo/blob/$tag/docs/install.md) has the details.
- \`butter-x86_64-linux.tar.gz\`: only the \`butter\` command, as one static file.
- \`ghcr.io/atbuy/butter:${tag#v}\`: the command as a container image.

To check what you downloaded, put \`SHA256SUMS\` beside it and run \`sha256sum --ignore-missing -c SHA256SUMS\`. \`gh attestation verify FILE --repo atbuy/butter\` also proves that this repository's release workflow built it.
END
[ -z "$previous" ] || printf '\n[All changes since %s](%s/compare/%s...%s)\n' "$previous" "$repo" "$previous" "$tag"
