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

They also get what is shown with a shared link: a title, a picture and the
page's description from the list on the home page.
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
from html import escape, unescape
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
SITE_URL = "/butter/"
ORIGIN = "https://atbuy.github.io"
# Made by `make social-image`.
PICTURE = "images/social.png"
PICTURE_TEXT = "Butter: smooth API work, from first request to CI. Below, the app with a request and its response."
MENU, NOTE = "<!-- version menu -->", "<!-- version note -->"
CHEVRON = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>'
# The home page's header is yellow in light and dark, but the list below it has
# the page's own colors. Here rather than in home.css, so that it also reaches
# releases that are already out.
HOME_STYLE = """<style>
.home .versions summary { border-color: rgb(26 23 16 / 45%); color: var(--crust); }
.home .versions summary:hover, .home .versions[open] summary { border-color: var(--crust); background: rgb(26 23 16 / 9%); color: var(--crust); }
.home .top .versions li a:hover { background: var(--raised); }
.home .top .versions li a:focus-visible { outline-color: var(--link); }
</style>
"""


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


def label(version):
    return escape(version if version == "main" else f"v{version}")


def menu(version, page, places, pages, latest):
    items = []
    for other, place in places.items():
        current = ' aria-current="true"' if other == version else ""
        about = " <small>latest</small>" if other == latest else " <small>not released yet</small>" if other == "main" else ""
        items.append(f'<li><a href="{address(places[version], other, page, places, pages)}"{current}>{label(other)}{about}</a></li>')
    return (
        f'<details class="versions"><summary aria-label="Version {label(version)}, choose another">{label(version)}{CHEVRON}</summary>'
        f'<ul>{"".join(items)}</ul></details>'
    )


def note(version, page, places, pages, latest):
    if version == latest:
        return ""
    about = (
        "These pages are about the main branch and may describe things that aren't released yet."
        if version == "main"
        else f"These pages are about Butter {label(version)}, an older release."
    )
    link = address(places[version], latest, page, places, pages)
    return f'<p class="version-note">{about} <a href="{link}">Go to {label(latest)}, the latest</a></p>'


def descriptions(home):
    """What the home page's list says about each page, as sentences."""
    found = {}
    for name, text in re.findall(r'<li><a href="([\w-]+\.html)">[^<]*</a>: (.*?)</li>', home, re.DOTALL):
        text = " ".join(unescape(re.sub(r"<[^>]+>", "", text)).split())
        found[name] = f"{text[:1].upper()}{text[1:]}."
    return found


def shared(text, name, place, about, picture):
    """Adds what other sites and chats show with a link to the page."""
    folder = f"{ORIGIN}{SITE_URL}{place and place + '/'}"
    own = re.compile(r'<meta name="description" content="([^"]*)">')
    title, description = re.search(r"<title>(.*?)</title>", text), own.search(text)
    if not title or not description:
        return text
    description = escape(about[name]) if name in about else description[1]
    url = folder + ("" if name == "index.html" else name)
    tags = [
        f'<meta name="description" content="{description}">',
        '<meta property="og:type" content="website">',
        '<meta property="og:site_name" content="Butter">',
        f'<meta property="og:title" content="{title[1]}">',
        f'<meta property="og:description" content="{description}">',
        f'<meta property="og:url" content="{url}">',
        # Some show it as the color of the link's card.
        '<meta name="theme-color" content="#f5c84c">',
    ]
    if picture:
        tags += [
            f'<meta property="og:image" content="{folder}{PICTURE}">',
            '<meta property="og:image:width" content="1200">',
            '<meta property="og:image:height" content="630">',
            f'<meta property="og:image:alt" content="{escape(PICTURE_TEXT)}">',
            '<meta name="twitter:card" content="summary_large_image">',
        ]
    return own.sub(lambda _: "\n".join(tags), text, count=1)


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
    # One for every version, as it always installs the latest release.
    shutil.copy(REPO / "site/install.sh", target / "install.sh")

    pages = {version: {file.name for file in (target / place).glob("*.html")} for version, place in places.items()}
    for version, place in places.items():
        about = descriptions((target / place / "index.html").read_text())
        picture = (target / place / PICTURE).is_file()
        for name in pages[version]:
            file = target / place / name
            if name == "404.html" and place:
                file.unlink()  # GitHub Pages shows the one at the top.
                continue
            text = file.read_text()
            if name not in ("404.html", "toc.html"):
                text = shared(text, name, place, about, picture)
            if len(places) > 1:
                where = (version, "index.html" if name == "404.html" else name, places, pages, latest)
                text = text.replace(MENU, menu(*where)).replace(NOTE, note(*where))
                if name == "index.html":
                    text = text.replace("</head>", f"{HOME_STYLE}</head>", 1)
            if place:
                # Search engines find the latest release.
                text = text.replace("</head>", '<meta name="robots" content="noindex">\n</head>', 1)
            file.write_text(text)
    print("Built", ", ".join(f"{version} at {SITE_URL}{place and place + '/'}" for version, place in places.items()))


if __name__ == "__main__":
    main(Path(sys.argv[1]))
