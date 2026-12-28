#!/usr/bin/env python3
"""Puts the documentation of every version into one folder, for publishing.

    site/versions.py target/versions

The latest release is at the top, older ones in folders such as 0.2.0/, and
the main branch, already built in target/site, in main/. Each release is built
from its Git tag, so releasing needs no step of its own. Until a release has a
site, the main branch is at the top, alone.

Pages get a menu that leads to the same page of the other versions, and a note
when they aren't about the latest release. They are written here rather than
by the release's own files, so old versions list the new ones too.
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
from html import escape
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SITE_URL = "/butter/"
MENU, NOTE = "<!-- version menu -->", "<!-- version note -->"
CHEVRON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>'


def git(*args):
    return subprocess.run(["git", *args], cwd=REPO, check=True, capture_output=True).stdout


def releases():
    """The versions with a site, newest first. Pre-releases don't count."""
    found = []
    for tag in git("tag", "--list", "v*").decode().split():
        number = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", tag)
        if number and git("ls-tree", tag, "site/versions.py"):
            found.append(tuple(map(int, number.groups())))
    return [".".join(map(str, number)) for number in sorted(found, reverse=True)]


def build(version, url, target):
    """Builds a release's site from its tag, with its own theme and tools."""
    with tempfile.TemporaryDirectory(prefix="butter-docs-") as folder:
        subprocess.run(["tar", "-x", "-C", folder], input=git("archive", f"v{version}"), check=True)
        # mdBook is downloaded once.
        tools = REPO / "target/tools"
        tools.mkdir(parents=True, exist_ok=True)
        (Path(folder) / "target").mkdir()
        (Path(folder) / "target/tools").symlink_to(tools)
        env = {**os.environ, "MDBOOK_OUTPUT__HTML__SITE_URL": url}
        subprocess.run(["sh", "site/mdbook.sh", "build", "site"], cwd=folder, env=env, check=True)
        shutil.copytree(Path(folder) / "target/site", target, dirs_exist_ok=True)


def address(source, version, page, places, pages):
    """The way from the folder `source` to a page of a version, or to its first page."""
    name = page if page in pages[version] else "index.html"
    return os.path.join(os.path.relpath(places[version] or ".", source or "."), name).removeprefix("./")


def menu(version, page, places, pages, latest):
    items = []
    for other, place in places.items():
        current = ' aria-current="true"' if other == version else ""
        about = " <small>latest</small>" if other == latest else " <small>not released yet</small>" if other == "main" else ""
        items.append(f'<li><a href="{address(places[version], other, page, places, pages)}"{current}>{escape(other)}{about}</a></li>')
    return (
        f'<details class="versions"><summary aria-label="Version {escape(version)}, choose another">{escape(version)}{CHEVRON}</summary>'
        f'<ul>{"".join(items)}</ul></details>'
    )


def note(version, page, places, pages, latest):
    if version == latest:
        return ""
    about = (
        "These pages are about the main branch and may describe things that aren't released yet."
        if version == "main"
        else f"These pages are about Butter {escape(version)}, an older release."
    )
    link = address(places[version], latest, page, places, pages)
    return f'<p class="version-note">{about} <a href="{link}">Go to {escape(latest)}, the latest</a></p>'


def main(target):
    target = target.resolve()
    shutil.rmtree(target, ignore_errors=True)
    versions = releases()
    latest = versions[0] if versions else "main"
    # Where each is, in the menu's order.
    places = {version: "" if version == latest else version for version in ["main", *versions]}

    for version in versions:
        place = places[version]
        build(version, f"{SITE_URL}{place}/" if place else SITE_URL, target / place)
    shutil.copytree(REPO / "target/site", target / places["main"], dirs_exist_ok=True)

    pages = {version: {file.name for file in (target / place).glob("*.html")} for version, place in places.items()}
    for version, place in places.items():
        for name in pages[version]:
            file = target / place / name
            if name == "404.html" and place:
                file.unlink()  # GitHub Pages shows the one at the top.
                continue
            text = file.read_text()
            if len(places) > 1:
                where = (version, "index.html" if name == "404.html" else name, places, pages, latest)
                text = text.replace(MENU, menu(*where)).replace(NOTE, note(*where))
            if place:
                # Search engines find the latest release.
                text = text.replace("</head>", '<meta name="robots" content="noindex">\n</head>', 1)
            file.write_text(text)
    print("Built", ", ".join(f"{version} at {SITE_URL}{place and place + '/'}" for version, place in places.items()))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
