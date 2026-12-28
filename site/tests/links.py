#!/usr/bin/env python3
"""Checks that every link in the built site leads somewhere.

    site/tests/links.py target/site

Follows links between pages, to headings, and to styles, scripts, fonts and
images. Links to other sites are only checked for using HTTPS. Each page also
needs a description of its own and a picture, for links shared elsewhere.
"""

import re
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

SITE_URL = "/butter/"
ORIGIN = "https://atbuy.github.io"


class Page(HTMLParser):
    def __init__(self, text):
        super().__init__()
        self.ids, self.links, self.base = set(), [], ""
        self.shared = {}
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "base":
            self.base = attrs.get("href", "")
            return
        if tag == "meta" and attrs.get("property", "").startswith("og:"):
            self.shared[attrs["property"]] = attrs.get("content", "")
        if "id" in attrs:
            if attrs["id"] in self.ids:
                self.links.append(("duplicate id", attrs["id"]))
            self.ids.add(attrs["id"])
        for name in ("href", "src"):
            if attrs.get(name) is not None:
                self.links.append((name, attrs[name]))


def main(root):
    # mdBook's own page list; nothing here links to it.
    files = [f for f in root.rglob("*.html") if f.name != "toc.html"]
    pages = {f.resolve(): Page(f.read_text()) for f in files}
    problems, checked = [], 0

    def check(source, link, folder):
        nonlocal checked
        checked += 1
        url = urlsplit(link)
        if url.scheme or url.netloc:
            if url.scheme not in ("https", "mailto"):
                problems.append(f"{source}: {link} doesn't use HTTPS")
            return
        path = unquote(url.path)
        if path.startswith("/"):
            if not path.startswith(SITE_URL):
                problems.append(f"{source}: {link} leaves the site's folder")
                return
            target = root / path.removeprefix(SITE_URL)
        else:
            target = folder / path if path else source
        target = target.resolve()
        if target.is_dir():
            target /= "index.html"
        if not target.is_file():
            problems.append(f"{source}: {link} leads nowhere")
        elif url.fragment and target in pages and unquote(url.fragment) not in pages[target].ids:
            problems.append(f"{source}: {link} names no heading there")

    for file, page in pages.items():
        folder = root if page.base == SITE_URL else file.parent
        for kind, link in page.links:
            if kind == "duplicate id":
                problems.append(f"{file}: two elements have the id {link}")
            else:
                check(file, link, folder)
    # A folder built by mdBook alone has none of these.
    published = any(page.shared for page in pages.values())
    for folder in {file.parent for file in pages} if published else ():
        seen = {}
        for file, page in pages.items():
            if file.parent != folder or file.name == "404.html":
                continue
            for name in ("og:title", "og:description", "og:url", "og:image"):
                if not page.shared.get(name):
                    problems.append(f"{file}: no {name}")
            for name in ("og:url", "og:image"):
                link = page.shared.get(name, "")
                if link.startswith(ORIGIN):
                    check(file, link.removeprefix(ORIGIN), folder)
                elif link:
                    problems.append(f"{file}: {name} {link} isn't on the site")
            text = page.shared.get("og:description")
            if text and text in seen:
                problems.append(f"{file}: has the same description as {seen[text]}")
            seen[text] = file.name
    for file in root.rglob("*.css"):
        for link in re.findall(r"""url\(["']?([^"')]+)""", file.read_text()):
            if not link.startswith("data:"):
                check(file, link, file.parent)

    print("\n".join(problems) or f"{checked} links on {len(pages)} pages all lead somewhere")
    return 1 if problems or not pages else 0


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
