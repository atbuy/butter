//! Where the API spec comes from: a file, or an address with a copy for
//! each environment. And getting a new copy, which only ever happens when
//! asked for.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use butter_core::collection::Collection;
use butter_core::local::LocalSettings;
use butter_core::model::{Method, Request};
use butter_core::secrets::MemoryStore;
use butter_core::specification::address::{self, Address};
use butter_core::specification::{self, Link, Specification};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px, relative,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::tab::TabBar;
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

use super::{ApiSpecEvent, ApiSpecView, State};
use crate::history_list::day_label;
use crate::request_view::section_tab;
use crate::sidebar::sentence;
use crate::ui::{self, Inactive as _};
use crate::{api_spec, engine, env_color, theme};

/// The parts of the tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Operations,
    Changes,
    Source,
    /// Only there when each environment has a spec of its own.
    Compare,
}

/// What a spec can come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Address,
}

/// What was read about where the spec comes from.
pub(super) struct Source {
    pub link: Link,
    /// The environment whose copy is shown, when each has its own.
    used: Option<String>,
    /// One for each environment, or just one when the address is the same
    /// for all.
    pub places: Vec<Place>,
}

/// An address, with what it was filled in with.
pub(super) struct Place {
    pub environment: Option<String>,
    pub color: Option<Hsla>,
    pub url: SharedString,
    /// The version of the copy, empty when it has none; `None` without a
    /// copy.
    pub version: Option<SharedString>,
    synced: Option<SharedString>,
    pub follows: bool,
}

/// Why the last sync got nothing.
pub(super) struct Problem {
    environment: Option<String>,
    why: String,
}

impl Source {
    /// The one for `dir`, as requests sent with `environment` see it.
    pub fn read(collection: &Collection, dir: &Path, environment: Option<&str>) -> Option<Self> {
        let link = specification::link(collection, dir)?;
        let Link::Address(address) = &link else {
            return Some(Self {
                link,
                used: None,
                places: Vec::new(),
            });
        };
        let local = LocalSettings::load(&collection.root).unwrap_or_default();
        let now = Zoned::now();
        let place = |environment: Option<&str>| {
            // Secrets are only looked up to sync.
            let url = address
                .resolve(collection, environment, &MemoryStore::new())
                .map_or_else(|_| address.text.clone(), |url| url.masked("••••••"));
            Place {
                environment: environment.map(str::to_owned),
                color: environment
                    .and_then(|name| collection.environment(name))
                    .and_then(env_color::of),
                url: url.into(),
                version: address.copy(environment).map(|_| {
                    let specs = api_spec::of(collection, environment);
                    let version = specs.at(dir).and_then(Result::ok);
                    let version = version.and_then(Specification::version);
                    version.unwrap_or_default().into()
                }),
                synced: address
                    .fetched(&local, environment)
                    .map(|at| when(at, &now).into()),
                follows: environment == address.follows.as_deref(),
            }
        };
        let places = if address.per_environment() {
            let names = collection.environments.iter().map(|e| e.name.as_str());
            names.map(|name| place(Some(name))).collect()
        } else {
            vec![place(None)]
        };
        Some(Self {
            used: address.used(environment).map(str::to_owned),
            places,
            link,
        })
    }

    pub fn address(&self) -> Option<&Address> {
        match &self.link {
            Link::Address(address) => Some(address),
            Link::File(_) => None,
        }
    }

    /// Whose spec the requests follow, when each environment has its own:
    /// `Local, 2.4`.
    pub fn followed(&self, cx: &App) -> Option<AnyElement> {
        let place = self.places.iter().find(|p| p.follows)?;
        let name = place.environment.as_ref()?;
        let version = place.version.as_ref().filter(|v| !v.is_empty());
        let text = match version {
            Some(version) => format!("Spec of {name}, {version}"),
            None => format!("Spec of {name}"),
        };
        Some(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(6.0))
                .text_color(theme::colors(cx).text_secondary)
                .child(dot(place.color, cx))
                .child(div().truncate().child(text))
                .into_any_element(),
        )
    }

    fn shown(&self) -> Option<&Place> {
        self.places.iter().find(|p| p.environment == self.used)
    }
}

/// `Today 14:32`, in this machine's time zone.
fn when(at: SystemTime, now: &Zoned) -> String {
    let at = Timestamp::try_from(at)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::system());
    format!("{} {}", day_label(&at, now), at.strftime("%H:%M"))
}

fn dot(color: Option<Hsla>, cx: &App) -> gpui::Div {
    div()
        .flex_none()
        .size(px(8.0))
        .rounded_full()
        .bg(color.unwrap_or(theme::colors(cx).text_secondary))
}

impl ApiSpecView {
    // ----- Changing where it comes from -----

    pub(super) fn choose_file(cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = picked.await
                && let Some(path) = paths.pop()
            {
                this.update(cx, |this, cx| this.use_file(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Has the requests come from the spec in `file` from now on.
    pub(super) fn use_file(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        self.kind = None;
        self.problem = None;
        self.change(
            move |collection, dir| {
                Specification::read(&file)?;
                specification::remember(collection, dir, &file)
            },
            |_, _, _| {},
            cx,
        );
    }

    /// Has the requests come from the address typed from now on.
    pub(super) fn use_address(&mut self, cx: &mut Context<Self>) {
        if !self.is_new_address(cx) {
            return;
        }
        let text = self.address.read(cx).value().trim().to_owned();
        let chosen = self.session.read(cx).environment().map(str::to_owned);
        self.problem = None;
        self.change(
            move |collection, dir| {
                let (text, follows) =
                    address::with_variables(collection, dir, &text, chosen.as_deref());
                address::remember_address(collection, dir, &text, follows.as_deref())
            },
            |this, _, _| this.kind = None,
            cx,
        );
    }

    /// Whether another address is typed than the one in use.
    fn is_new_address(&self, cx: &App) -> bool {
        let typed = self.address.read(cx).value();
        let used = self.source.as_ref().and_then(Source::address);
        !typed.trim().is_empty() && used.is_none_or(|used| used.text != typed.trim())
    }

    /// Has the requests follow the spec of `environment`.
    fn follow(&mut self, environment: String, cx: &mut Context<Self>) {
        self.change(
            move |collection, dir| address::follow(collection, dir, &environment),
            |_, (), _| {},
            cx,
        );
    }

    pub(super) fn remove_link(&mut self, cx: &mut Context<Self>) {
        self.change(specification::forget, |_, (), _| {}, cx);
    }

    // ----- Syncing -----

    /// The environment **Sync** is for: the one chosen, or else the one
    /// the requests follow.
    fn environment_to_sync(&self, cx: &App) -> Option<String> {
        let address = self.source.as_ref()?.address()?;
        if !address.per_environment() {
            return None;
        }
        let chosen = self.session.read(cx).environment();
        chosen.or(address.follows.as_deref()).map(str::to_owned)
    }

    /// Syncs once a protected environment is unlocked, and one that asks
    /// before sending has asked.
    pub fn request_sync(
        &mut self,
        environment: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let per_environment = self
            .source
            .as_ref()
            .and_then(Source::address)
            .is_some_and(Address::per_environment);
        let Some(name) = environment else {
            if per_environment {
                cx.emit(ApiSpecEvent::Notice("Choose an environment first.".into()));
            } else {
                self.sync(None, cx);
            }
            return;
        };
        let this = cx.entity().downgrade();
        let session = self.session.read(cx);
        if session.is_locked(&name) {
            crate::protect_dialog::unlock(&self.session, name.clone(), window, cx, {
                move |window, cx| {
                    this.update(cx, |this, cx| this.request_sync(Some(name), window, cx))
                        .ok();
                }
            });
            return;
        }
        if !session.asks_to_send(&name, [Some(Method::Get)]) {
            self.sync(Some(name), cx);
            return;
        }
        let url = self.source.as_ref().and_then(|source| {
            let place = |p: &&Place| p.environment.as_ref() == Some(&name);
            Some(source.places.iter().find(place)?.url.clone())
        });
        let url = url.unwrap_or_default();
        ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
            let (this, name) = (this.clone(), name.clone());
            alert
                .title(format!("Sync the API spec with {name}?"))
                .description(
                    div()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(theme::colors(cx).text_secondary)
                        .truncate()
                        .child(url.clone()),
                )
                .width(ui::dialog::FORM)
                .footer(ui::dialog::buttons(ui::dialog::ok("Sync", focus), cx))
                .on_ok(move |_, _, cx| {
                    this.update(cx, |this, cx| this.sync(Some(name.clone()), cx))
                        .ok();
                    true
                })
        });
    }

    /// Fetches the spec with `environment` and keeps it as its copy.
    pub(super) fn sync(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        let Some(address) = self.source.as_ref().and_then(Source::address).cloned() else {
            return;
        };
        if self.syncing.contains(&environment) {
            return;
        }
        self.syncing.insert(environment.clone());
        self.problem = None;
        cx.notify();
        let job =
            self.session
                .read(cx)
                .job_with(&self.dir, Request::default(), environment.clone());
        let fetching = engine::sync_spec(job, address);
        cx.spawn(async move |this, cx| {
            let result = fetching
                .await
                .unwrap_or_else(|err| Err(format!("syncing stopped: {err}")));
            this.update(cx, |this, cx| this.synced(environment, result, cx))
                .ok();
        })
        .detach();
    }

    fn synced(
        &mut self,
        environment: Option<String>,
        result: Result<engine::SyncedSpec, String>,
        cx: &mut Context<Self>,
    ) {
        self.syncing.remove(&environment);
        match result {
            Ok(synced) => {
                let what = environment.unwrap_or_else(|| "the API spec".to_owned());
                let news = match synced.differences {
                    Some(1) => ", 1 change",
                    Some(n) if n > 1 => &format!(", {n} changes"),
                    None if synced.changed => "",
                    _ => ", no changes",
                };
                let toast = crate::toast::Toast::success(format!("Synced {what}{news}"));
                crate::toast::show(toast, cx);
                // What was compared stays in view.
                let elsewhere = self.section != Section::Compare;
                if elsewhere && synced.differences.is_some_and(|n| n > 0) {
                    self.section = Section::Changes;
                }
                cx.emit(ApiSpecEvent::Changed);
                self.refresh(cx);
            }
            Err(why) => self.problem = Some(Problem { environment, why }),
        }
        cx.notify();
    }

    /// What is said about a sync that got nothing: why, and what is used
    /// instead.
    fn problem_text(&self) -> Option<String> {
        let problem = self.problem.as_ref()?;
        let mut text = sentence(&problem.why.replace('`', ""));
        let source = self.source.as_ref()?;
        let place = |environment: &Option<String>| {
            let place = source.places.iter().find(|p| p.environment == *environment);
            place.filter(|p| p.version.is_some())
        };
        if let Some(own) = place(&problem.environment) {
            match &own.synced {
                Some(at) => {
                    let at = at
                        .replace("Today", "today")
                        .replace("Yesterday", "yesterday");
                    let _ = write!(text, " The copy from {at} is used.");
                }
                None => text.push_str(" The saved copy is used."),
            }
        } else if let Some(name) = source.address().and_then(|a| a.follows.clone())
            && place(&Some(name.clone())).is_some()
        {
            let _ = write!(text, " The spec of {name} is used.");
        }
        Some(text)
    }

    // ----- Drawing -----

    /// Which spec is shown and from where, in the bar.
    pub(super) fn render_whence(&self, cx: &App) -> Vec<AnyElement> {
        let secondary = theme::colors(cx).text_secondary;
        let mono = |text: SharedString| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family("JetBrains Mono")
                .text_size(px(12.0))
                .text_color(secondary)
                .child(text)
                .into_any_element()
        };
        let Some((source, address)) = self
            .source
            .as_ref()
            .and_then(|source| Some((source, source.address()?)))
        else {
            return vec![mono(self.shown_file(cx).unwrap_or_default().into())];
        };
        let Some(place) = source.shown() else {
            return vec![mono(address.text.clone().into())];
        };
        let mut out = Vec::new();
        if let Some(name) = &place.environment {
            let environment = h_flex()
                .debug_selector(|| "spec-environment".to_owned())
                .flex_none()
                .gap(px(6.0))
                .child(dot(place.color, cx))
                .child(name.clone());
            out.push(environment.into_any_element());
        }
        out.push(mono(place.url.clone()));
        if let Some(at) = &place.synced {
            let at = div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(secondary)
                .child(at.clone());
            out.push(at.into_any_element());
        }
        out
    }

    /// The button at the end of the bar.
    pub(super) fn render_bar_button(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.is_unsynced() && self.section == Section::Operations {
            // It is in the middle of the tab.
            return div().into_any_element();
        }
        if self.source.as_ref().and_then(Source::address).is_some() {
            return self.render_sync(cx).outline().into_any_element();
        }
        ui::button("open-spec-file")
            .ghost()
            .icon(Icon::empty().path("icons/external-link.svg"))
            .label("Open in editor")
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(file) = this.file(cx) {
                    cx.open_with_system(&file);
                }
            }))
            .into_any_element()
    }

    pub(super) fn render_sync(&self, cx: &mut Context<Self>) -> ui::Button {
        let environment = self.environment_to_sync(cx);
        let busy = self.syncing.contains(&environment);
        let said = environment.as_ref().map(|name| format!("Sync {name}"));
        ui::button("sync-spec")
            .debug_selector(|| "sync-spec".to_owned())
            .icon(Icon::empty().path("icons/refresh-cw.svg"))
            .label("Sync")
            .when_some(said, ui::Button::accessibility_label)
            .loading(busy)
            .inactive(busy)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.request_sync(environment.clone(), window, cx);
            }))
    }

    pub(super) fn render_problem(&self, cx: &App) -> Option<AnyElement> {
        let text = self.problem_text()?;
        let colors = theme::colors(cx);
        Some(
            h_flex()
                .id("sync-problem")
                .debug_selector(|| "sync-problem".to_owned())
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_none()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(colors.raised)
                .child(
                    Icon::empty()
                        .path("icons/unlink.svg")
                        .small()
                        .mt(px(2.0))
                        .text_color(colors.status_client_error),
                )
                .child(div().flex_1().min_w_0().child(text))
                .into_any_element(),
        )
    }

    pub(super) fn render_sections(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut sections = vec![Section::Operations, Section::Changes, Section::Source];
        sections.extend(self.can_compare().then_some(Section::Compare));
        let selected = sections.iter().position(|s| *s == self.section);
        TabBar::new("spec-sections")
            .underline()
            .large()
            .px_3()
            .selected_index(selected.unwrap_or(0))
            .children(sections.clone().into_iter().map(|section| match section {
                Section::Operations => section_tab("Operations", 0, false, cx),
                Section::Changes => section_tab("Changes", self.changes_count(), false, cx),
                Section::Source => section_tab("Source", 0, false, cx),
                Section::Compare => section_tab("Compare", 0, false, cx),
            }))
            .on_click(cx.listener(move |this, ix: &usize, window, cx| {
                if let Some(section) = sections.get(*ix) {
                    this.show_section(*section, window, cx);
                }
            }))
    }

    pub(super) fn show_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.section = section;
        self.compare_again(cx);
        // What was typed and not used is gone.
        self.kind = None;
        self.fill_address(window, cx);
        cx.notify();
    }

    /// Puts the address in use in its field.
    pub(super) fn fill_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.source.as_ref().and_then(Source::address);
        let text = text.map_or_else(String::new, |address| address.text.clone());
        self.address
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    fn kind(&self) -> Kind {
        let of_link = match self.source.as_ref().and_then(Source::address) {
            Some(_) => Kind::Address,
            None => Kind::File,
        };
        self.kind.unwrap_or(of_link)
    }

    /// The choice between a file and an address.
    fn render_kinds(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        ui::segments("spec-source", "Where the spec comes from", self.kind())
            .choice(Kind::File, "File")
            .choice(Kind::Address, "Address")
            .on_pick(move |kind, _, cx| {
                this.update(cx, |this, cx| {
                    this.kind = Some(kind);
                    cx.notify();
                })
                .ok();
            })
    }

    /// Shown while the collection has no spec: where to take one from.
    pub(super) fn render_add(&self, cx: &mut Context<Self>) -> AnyElement {
        let from = match self.kind() {
            Kind::File => h_flex().justify_center().child(
                ui::button("choose-spec")
                    .debug_selector(|| "choose-spec".to_owned())
                    .primary()
                    .label("Choose file…")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::choose_file(cx))),
            ),
            Kind::Address => h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::input(&self.address).mono()),
                )
                .child(
                    ui::button("use-address")
                        .debug_selector(|| "use-address".to_owned())
                        .primary()
                        .label("Use address")
                        .inactive(!self.is_new_address(cx))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.use_address(cx))),
                ),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .p_4()
            .child(
                div()
                    .id("add-spec")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Add an API spec")
                    .text_size(px(15.0))
                    .font_semibold()
                    .child("Add an API spec"),
            )
            .child(self.render_kinds(cx))
            // As high for both, so that nothing moves between them.
            .child(from.w_full().max_w(px(480.0)).min_h(px(32.0)))
            .into_any_element()
    }

    pub(super) fn render_source(&self, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.kind();
        let row = h_flex().gap_2().child(self.render_kinds(cx));
        let row = match kind {
            Kind::File => {
                let file = match self.source.as_ref().map(|s| &s.link) {
                    Some(Link::File(_)) => self.shown_file(cx).unwrap_or_default(),
                    _ => String::new(),
                };
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .child(file),
                )
                .child(
                    ui::button("choose-spec")
                        .outline()
                        .label("Choose file…")
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| Self::choose_file(cx))),
                )
            }
            Kind::Address => row
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::input(&self.address).mono()),
                )
                .when(self.is_new_address(cx), |row| {
                    row.child(
                        ui::button("use-address")
                            .debug_selector(|| "use-address".to_owned())
                            .primary()
                            .label("Use address")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.use_address(cx)),
                            ),
                    )
                }),
        };
        let places = (kind == Kind::Address)
            .then(|| self.render_places(cx))
            .flatten();
        div()
            .id("spec-source-page")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .max_w(px(960.0))
                    .p_4()
                    .gap_4()
                    .child(row)
                    .children(places)
                    .child(
                        h_flex().child(
                            ui::button("remove-spec")
                                .debug_selector(|| "remove-spec".to_owned())
                                .outline()
                                .label("Remove link")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.remove_link(cx);
                                })),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// The environments, with the spec each has.
    fn render_places(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let source = self.source.as_ref()?;
        if !source.address()?.per_environment() {
            return None;
        }
        let border = cx.theme().border;
        let secondary = theme::colors(cx).text_secondary;
        let head = row_of(
            [
                "Environment".into_any_element(),
                "Address".into_any_element(),
                "Spec".into_any_element(),
                "Synced".into_any_element(),
                "Requests follow".into_any_element(),
            ],
            div().into_any_element(),
        )
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(secondary);
        let rows: Vec<_> = source
            .places
            .iter()
            .enumerate()
            .map(|(ix, place)| {
                self.render_place(ix, place, cx)
                    .border_t_1()
                    .border_color(border)
            })
            .collect();
        Some(
            super::boxed("spec-environments", "Environments", cx)
                .child(head)
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_place(&self, ix: usize, place: &Place, cx: &mut Context<Self>) -> gpui::Div {
        let secondary = theme::colors(cx).text_secondary;
        let name = place.environment.clone().unwrap_or_default();
        let quiet = |text: SharedString| div().truncate().text_color(secondary).child(text);
        let environment = h_flex()
            .gap(px(6.0))
            .child(dot(place.color, cx))
            .child(div().truncate().child(name.clone()));
        let spec = match &place.version {
            Some(version) if version.is_empty() => div().child("Saved"),
            Some(version) => div().truncate().child(version.clone()),
            None => quiet("None".into()),
        };
        let follow = place.version.is_some().then(|| {
            let name = name.clone();
            div().debug_selector(move || format!("follow-{ix}")).child(
                ui::radio(("follow", ix))
                    .checked(place.follows)
                    .aria_label(format!("Requests follow {name}"))
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        this.follow(name.clone(), cx);
                    })),
            )
        });
        let busy = self.syncing.contains(&place.environment);
        let wanted = place.environment.clone();
        let sync = ui::button(("sync", ix))
            .debug_selector(move || format!("sync-{ix}"))
            .ghost()
            .small()
            .icon(Icon::empty().path("icons/refresh-cw.svg"))
            .tooltip(format!("Sync {name}"))
            .loading(busy)
            .inactive(busy)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.request_sync(wanted.clone(), window, cx);
            }));
        row_of(
            [
                environment.into_any_element(),
                quiet(place.url.clone())
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .into_any_element(),
                spec.into_any_element(),
                quiet(place.synced.clone().unwrap_or_default()).into_any_element(),
                follow.map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            ],
            sync.into_any_element(),
        )
    }

    /// Shown in place of the operations before the first sync.
    pub(super) fn render_unsynced(&self, cx: &mut Context<Self>) -> AnyElement {
        let secondary = theme::colors(cx).text_secondary;
        let url = self.source.as_ref().and_then(|source| {
            let environment = self.environment_to_sync(cx);
            let place = source.places.iter().find(|p| p.environment == environment);
            Some(match place {
                Some(place) => place.url.clone(),
                None => source.address()?.text.clone().into(),
            })
        });
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .max_w(px(560.0))
                    .text_center()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_semibold()
                            .child("Not synced yet"),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.0))
                            .text_color(secondary)
                            .children(url),
                    ),
            )
            .child(self.render_sync(cx).primary())
            .into_any_element()
    }

    /// Whether there is nothing but an address so far.
    pub(super) fn is_unsynced(&self) -> bool {
        let address = self.source.as_ref().and_then(Source::address);
        matches!(self.state, State::Failed { .. })
            && address.is_some_and(|address| !self.source_file(address).is_file())
    }

    fn source_file(&self, address: &Address) -> PathBuf {
        address.file(self.source.as_ref().and_then(|s| s.used.as_deref()))
    }
}

/// A row of the environments' table.
fn row_of(cells: [AnyElement; 5], last: AnyElement) -> gpui::Div {
    let [environment, url, spec, synced, follow] = cells;
    let cell = |part: f32, child: AnyElement| {
        div()
            .w(relative(part))
            .flex_none()
            .min_w_0()
            .overflow_hidden()
            .child(child)
    };
    h_flex()
        .min_h(px(36.0))
        .px_3()
        .gap_3()
        .child(cell(0.16, environment))
        .child(div().flex_1().min_w_0().child(url))
        .child(cell(0.1, spec))
        .child(cell(0.16, synced))
        .child(cell(0.13, follow))
        .child(div().w(px(28.0)).flex_none().child(last))
}

#[cfg(test)]
impl ApiSpecView {
    /// The environments as text: the address, the copy, and whether the
    /// requests follow it.
    pub fn places(&self) -> Vec<String> {
        let source = self.source.as_ref().map_or(&[][..], |s| &s.places);
        source
            .iter()
            .map(|p| {
                format!(
                    "{} {} {}{}",
                    p.environment.as_deref().unwrap_or("-"),
                    p.url,
                    p.version.as_deref().unwrap_or("none"),
                    if p.follows { " followed" } else { "" }
                )
            })
            .collect()
    }

    pub fn problem_shown(&self) -> Option<String> {
        self.problem_text()
    }

    pub fn is_syncing(&self) -> bool {
        !self.syncing.is_empty()
    }

    pub fn show_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(Section::Source, window, cx);
    }

    pub fn type_address(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = Some(Kind::Address);
        self.address
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        cx.notify();
    }
}
