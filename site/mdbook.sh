#!/bin/sh
# Runs the mdBook release the site is made with, downloading it the first
# time: `site/mdbook.sh build site`. It is checked against a known hash. Node
# makes the tooltips' texts first.
set -eu

version=0.5.4
sha256=5222beabd3e37dc5be0d18ff99b79058469354db5c220153a1b92db5ba12be89

cd "$(dirname "$0")/.."
dir=target/tools/mdbook-$version
if [ ! -x "$dir/mdbook" ]; then
    mkdir -p "$dir"
    name=mdbook-v$version-x86_64-unknown-linux-musl.tar.gz
    curl -sSfL -o "$dir/$name" "https://github.com/rust-lang/mdBook/releases/download/v$version/$name"
    echo "$sha256  $dir/$name" | sha256sum -c --quiet
    tar -xzf "$dir/$name" -C "$dir"
fi
node site/tips.js
exec "$dir/mdbook" "$@"
