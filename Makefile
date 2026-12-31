# Builds Butter and installs it for one user (or system-wide with PREFIX=/usr/local).
#
#   make install                       # into ~/.local
#   sudo make install PREFIX=/usr/local
#   make uninstall                     # with the same PREFIX as the install

PREFIX ?= $(HOME)/.local
DESTDIR ?=
CARGO ?= cargo

# The version comes from the Git tag: 0.1.0 at v0.1.0, and 0.1.0-5-gf63cffb
# five commits later.
BUTTER_VERSION ?= $(or $(patsubst v%,%,$(shell git describe --tags --match 'v[0-9]*' 2>/dev/null)),dev)
export BUTTER_VERSION

BINDIR := $(PREFIX)/bin
DATADIR := $(PREFIX)/share
APP_ID := io.github.atbuy.Butter
RELEASE := target/release

DESKTOP := $(DESTDIR)$(DATADIR)/applications/$(APP_ID).desktop
ICON := $(DESTDIR)$(DATADIR)/icons/hicolor/scalable/apps/$(APP_ID).svg
MAN1 := $(DESTDIR)$(DATADIR)/man/man1
BASH_COMPLETION := $(DESTDIR)$(DATADIR)/bash-completion/completions/butter
ZSH_COMPLETION := $(DESTDIR)$(DATADIR)/zsh/site-functions/_butter
FISH_COMPLETION := $(DESTDIR)$(DATADIR)/fish/vendor_completions.d/butter.fish
CLI_COMMANDS := run test mock new list import convert export check-secrets spec spec-untested spec-show spec-changes spec-sync spec-compare mcp mcp-setup update completions man

# What `make dist` packs, for a release.
PACKAGE := butter-app-x86_64-linux
STAGE := target/dist/$(PACKAGE)

.PHONY: all build install install-files dist uninstall docs-images social-image site site-versions site-check

all: build

build:
	$(CARGO) build --release --locked -p butter-app -p butter-cli

install: build install-files

install-files:
	install -Dm755 $(RELEASE)/butter-app $(DESTDIR)$(BINDIR)/butter-app
	install -Dm755 $(RELEASE)/butter $(DESTDIR)$(BINDIR)/butter
	install -Dm644 crates/butter-app/assets/logo.svg $(ICON)
	install -d $(dir $(DESKTOP))
	sed 's|@BINDIR@|$(BINDIR)|g' dist/$(APP_ID).desktop.in > $(DESKTOP)
	chmod 644 $(DESKTOP)
	install -d $(MAN1) $(dir $(BASH_COMPLETION)) $(dir $(ZSH_COMPLETION)) $(dir $(FISH_COMPLETION))
	$(RELEASE)/butter man > $(MAN1)/butter.1
	for c in $(CLI_COMMANDS); do $(RELEASE)/butter man $$c > $(MAN1)/butter-$$c.1; done
	$(RELEASE)/butter completions bash > $(BASH_COMPLETION)
	$(RELEASE)/butter completions zsh > $(ZSH_COMPLETION)
	$(RELEASE)/butter completions fish > $(FISH_COMPLETION)
	-[ -n "$(DESTDIR)" ] || update-desktop-database -q $(DESTDIR)$(DATADIR)/applications 2>/dev/null
	-[ -n "$(DESTDIR)" ] || gtk-update-icon-cache -qtf $(DESTDIR)$(DATADIR)/icons/hicolor 2>/dev/null

# The same files as an archive, with a script that installs them.
dist: build
	rm -rf $(STAGE)
	$(MAKE) install-files DESTDIR=$(abspath $(STAGE)) PREFIX=
	install -m644 dist/$(APP_ID).desktop.in $(STAGE)/share/applications/$(APP_ID).desktop
	install -m755 dist/install.sh $(STAGE)/install.sh
	install -m644 README.md LICENSE.md $(STAGE)/
	tar -C target/dist --owner=0 --group=0 -czf target/dist/$(PACKAGE).tar.gz $(PACKAGE)

uninstall:
	rm -f $(DESTDIR)$(BINDIR)/butter-app $(DESTDIR)$(BINDIR)/butter
	rm -f $(DESKTOP) $(ICON)
	rm -f $(MAN1)/butter.1 $(foreach c,$(CLI_COMMANDS),$(MAN1)/butter-$(c).1)
	rm -f $(BASH_COMPLETION) $(ZSH_COMPLETION) $(FISH_COMPLETION)
	-[ -n "$(DESTDIR)" ] || update-desktop-database -q $(DESTDIR)$(DATADIR)/applications 2>/dev/null

# Takes the pictures in docs/images again, from the app itself. The recording
# needs ffmpeg.
SHOTS := target/screenshots/docs
docs-images:
	rm -rf $(SHOTS)
	$(CARGO) test --locked -p butter-app docs_images -- --ignored
	ffmpeg -v error -y -f concat -i $(SHOTS)/demo/frames.txt -loop 0 -vf \
		"fps=15,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
		$(SHOTS)/demo.gif
	cp $(SHOTS)/*.png $(SHOTS)/demo.gif docs/images/

# Takes the picture shown with shared links to the site, which has the app in
# it. Needs Chrome or Chromium.
CHROME ?= google-chrome-stable
social-image:
	$(CHROME) --headless --disable-gpu --hide-scrollbars --allow-file-access-from-files \
		--user-data-dir=$(abspath target/social-chrome) --window-size=1200,630 --virtual-time-budget=3000 \
		--screenshot=$(abspath docs/images/social.png) file://$(abspath site/social/image.html)

# The documentation site, into target/site. `site/mdbook.sh serve site` shows
# it at http://localhost:3000 and follows changes.
site:
	site/mdbook.sh build site

# Every version's documentation in one folder, target/versions, to publish.
site-versions: site
	site/versions.py target/versions

# Compares the demos with the real command too.
site-check: site-versions
	$(CARGO) build --locked -p butter-cli
	site/tests/links.py target/versions
	node --test site/tests/*.test.js
