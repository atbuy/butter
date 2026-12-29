//! What AI agents may do with a collection, on the Agents tab of its
//! settings: the environments they may send with and the hosts they reach,
//! the files they may change, what is hidden from them, and the proxy and
//! certificates their requests use.
//!
//! It is kept in Butter's state folder, never in the collection, where an
//! agent could change it. Every change is saved at once.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use butter_core::agent::{self, Access, Connection, FileChanges, Permissions, Rule};
use butter_core::local::LocalSettings;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::agents;
use crate::env_color;
use crate::session::Session;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui;

const NAME_WIDTH: f32 = 150.0;
const ROW_HEIGHT: f32 = 46.0;

pub enum AgentsViewEvent {
    Notice(String),
}

/// An environment's name, or none for sending without one.
type Environment = Option<String>;

/// A list with a field to add to it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum List {
    Hosts(Environment),
    Hidden,
}

struct Field {
    input: Entity<InputState>,
    /// Why what was typed can't be added.
    error: Option<SharedString>,
    _subscription: Subscription,
}

pub struct AgentsView {
    session: Entity<Session>,
    permissions: Permissions,
    /// The proxy and certificates the collection has now, or why they can't
    /// be used.
    current: Result<Connection, String>,
    /// The settings `current` was read from.
    read_from: Option<LocalSettings>,
    fields: BTreeMap<List, Field>,
    /// The environments being turned on, while the hosts they use are
    /// looked for.
    turning_on: BTreeMap<Environment, Access>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AgentsViewEvent> for AgentsView {}

impl AgentsView {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_in(&session, window, |this, _, window, cx| {
                this.refresh(window, cx);
            }),
            cx.observe_global_in::<agents::State>(window, |this, window, cx| {
                this.refresh(window, cx);
            }),
        ];
        let mut this = Self {
            session,
            permissions: Permissions::default(),
            current: Ok(Connection::default()),
            read_from: None,
            fields: BTreeMap::new(),
            turning_on: BTreeMap::new(),
            _subscriptions: subscriptions,
        };
        this.refresh(window, cx);
        this
    }

    fn root(&self, cx: &App) -> PathBuf {
        self.session.read(cx).collection().root.clone()
    }

    /// The collection's environments, then none.
    fn environments(&self, cx: &App) -> Vec<Environment> {
        let collection = self.session.read(cx).collection();
        let names = collection.environments.iter().map(|e| Some(e.name.clone()));
        names.chain([None]).collect()
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root(cx);
        self.permissions = agents::permissions(&root, cx);
        let local = self.session.read(cx).local();
        if self.read_from.as_ref() != Some(local) {
            let local = local.clone();
            self.current = Connection::of(&local, &root);
            self.read_from = Some(local);
        }
        let environments = self.environments(cx);
        let wanted: Vec<List> = environments
            .into_iter()
            .map(List::Hosts)
            .chain([List::Hidden])
            .collect();
        self.fields.retain(|list, _| wanted.contains(list));
        for list in wanted {
            if self.fields.contains_key(&list) {
                continue;
            }
            let placeholder = match list {
                List::Hosts(_) => "Add host",
                List::Hidden => "Header or field name",
            };
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let own = list.clone();
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.add(&own, window, cx);
                    }
                    InputEvent::Change => {
                        if let Some(field) = this.fields.get_mut(&own)
                            && field.error.is_some()
                            && field.input.read(cx).value().trim().is_empty()
                        {
                            field.error = None;
                            cx.notify();
                        }
                    }
                    InputEvent::Focus => {}
                },
            );
            self.fields.insert(
                list,
                Field {
                    input,
                    error: None,
                    _subscription: subscription,
                },
            );
        }
        cx.notify();
    }

    fn change(&mut self, edit: impl FnOnce(&mut Permissions), cx: &mut Context<Self>) {
        let root = self.root(cx);
        match agents::change_permissions(&root, cx, edit) {
            Ok(()) => self.permissions = agents::permissions(&root, cx),
            Err(err) => cx.emit(AgentsViewEvent::Notice(sentence(&err))),
        }
        cx.notify();
    }

    fn access(&self, environment: &Environment) -> Access {
        self.turning_on
            .get(environment)
            .copied()
            .unwrap_or_else(|| self.permissions.rule(environment.as_deref()).access)
    }

    /// Lets agents send with `environment`, or stops them. Its hosts start
    /// as the ones its requests use now, and stay as they are after that:
    /// an agent can change the requests.
    pub fn set_access(&mut self, environment: Environment, access: Access, cx: &mut Context<Self>) {
        self.turning_on.remove(&environment);
        let rule = self.permissions.rule(environment.as_deref());
        if access == Access::Off || !rule.hosts.is_empty() {
            let rule = Rule { access, ..rule };
            self.change(|p| p.set_rule(environment.as_deref(), rule), cx);
            return;
        }
        self.turning_on.insert(environment.clone(), access);
        cx.notify();
        let session = self.session.read(cx);
        let collection = Arc::clone(session.collection());
        let open_secrets = session.open_secrets();
        let dotenv = self.permissions.dotenv;
        cx.spawn(async move |this, cx| {
            let name = environment.clone();
            let hosts = cx
                .background_spawn(async move {
                    let chosen = name.as_deref().and_then(|n| collection.environment(n));
                    agent::hosts_used(&collection, chosen, &*open_secrets(), dotenv)
                })
                .await;
            this.update(cx, |this, cx| {
                // Unless it was turned off meanwhile.
                if let Some(access) = this.turning_on.remove(&environment) {
                    let rule = Rule { access, hosts };
                    this.change(|p| p.set_rule(environment.as_deref(), rule), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn entries<'a>(permissions: &'a mut Permissions, list: &List) -> EditEntries<'a> {
        match list {
            List::Hidden => EditEntries::Hidden(&mut permissions.hidden),
            List::Hosts(environment) => {
                let rule = permissions.rule(environment.as_deref());
                EditEntries::Hosts(permissions, environment.clone(), rule)
            }
        }
    }

    /// Adds what was typed in the field of `list`.
    fn add(&mut self, list: &List, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.fields.get_mut(list) else {
            return;
        };
        let typed = field.input.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            return;
        }
        let entry = match list {
            List::Hosts(_) => agent::host(&typed),
            List::Hidden => Ok(typed),
        };
        match entry {
            Err(why) => {
                field.error = Some(sentence(&why).into());
                cx.notify();
            }
            Ok(entry) => {
                field.error = None;
                field
                    .input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.change(|p| Self::entries(p, list).add(entry), cx);
            }
        }
    }

    fn remove(&mut self, list: &List, entry: &str, cx: &mut Context<Self>) {
        self.change(|p| Self::entries(p, list).remove(entry), cx);
    }

    #[cfg(test)]
    pub fn type_host(
        &mut self,
        environment: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let list = List::Hosts(Some(environment.to_owned()));
        let input = self.fields[&list].input.clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.add(&list, window, cx);
        self.fields[&list].error.as_ref().map(ToString::to_string)
    }

    // ----- Drawing -----

    /// The entries of `list` and the field to add one.
    fn render_entries(
        &self,
        list: &List,
        entries: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let id = match list {
            List::Hosts(Some(name)) => format!("hosts-{name}"),
            List::Hosts(None) => "hosts".to_owned(),
            List::Hidden => "hidden".to_owned(),
        };
        let field = self.fields.get(list);
        v_flex()
            .flex_1()
            .min_w(px(220.0))
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1p5()
                    .children(entries.iter().enumerate().map(|(ix, entry)| {
                        let (own, removed) = (list.clone(), entry.clone());
                        h_flex()
                            .h(px(26.0))
                            .max_w_full()
                            .pl_2()
                            .pr_0p5()
                            .gap_0p5()
                            .rounded(theme.radius)
                            .bg(colors.raised)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("JetBrains Mono")
                                    .text_size(px(12.0))
                                    .child(entry.clone()),
                            )
                            .child(
                                ui::button(SharedString::from(format!("{id}-remove-{ix}")))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .icon_size(11.0)
                                    .accessibility_label(format!("Remove {entry}"))
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        this.remove(&own, &removed, cx);
                                    })),
                            )
                    }))
                    .children(field.map(|field| {
                        div().w(px(180.0)).child(
                            ui::input(&field.input)
                                .small()
                                .mono()
                                .error(field.error.is_some()),
                        )
                    })),
            )
            .children(
                field
                    .and_then(|field| field.error.clone())
                    .map(|error| ui::field_error(error, cx)),
            )
            .into_any_element()
    }

    fn render_environment(&self, environment: Environment, cx: &mut Context<Self>) -> AnyElement {
        let secondary = theme::colors(cx).text_secondary;
        let session = self.session.read(cx);
        let color = environment
            .as_deref()
            .and_then(|name| session.collection().environment(name))
            .and_then(env_color::of);
        let protected = environment
            .as_deref()
            .is_some_and(|name| session.is_protected(name));
        let label = SharedString::from(
            environment
                .clone()
                .unwrap_or_else(|| "No environment".to_owned()),
        );
        let row = row(cx).items_start().child(
            h_flex()
                .h(px(32.0))
                .w(px(NAME_WIDTH))
                .flex_none()
                .gap_2()
                .child(env_color::marker(color, cx).size(px(12.0)).flex_none())
                .child(div().min_w_0().truncate().child(label.clone())),
        );
        if protected {
            return row
                .child(
                    h_flex()
                        .h(px(32.0))
                        .gap_1p5()
                        .text_color(secondary)
                        .child(Icon::empty().path("icons/lock.svg").size(px(14.0)))
                        .child("Protected"),
                )
                .into_any_element();
        }
        let access = self.access(&environment);
        let hosts = self.permissions.rule(environment.as_deref()).hosts;
        let list = List::Hosts(environment.clone());
        let this = cx.entity().downgrade();
        row.child(
            ui::segments(
                format!("access-{label}"),
                format!("What agents may send with {label}"),
                access,
            )
            .choice(Access::Off, "Off")
            .choice(Access::Read, "Read")
            .tip("GET, HEAD and OPTIONS")
            .choice(Access::Ask, "Ask")
            .tip("Ask me before each request")
            .choice(Access::Allow, "Allow")
            .strong()
            .on_pick(move |access, _, cx| {
                let environment = environment.clone();
                this.update(cx, |this, cx| this.set_access(environment, access, cx))
                    .ok();
            }),
        )
        .when(access != Access::Off, |d| {
            d.child(
                div()
                    .flex_1()
                    .min_w(px(220.0))
                    .py(px(3.0))
                    .child(self.render_entries(&list, &hosts, cx)),
            )
        })
        .into_any_element()
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        h_flex().child(
            ui::segments("agent-files", "File changes", self.permissions.files)
                .choice(FileChanges::None, "None")
                .choice(FileChanges::Tests, "Tests only")
                .choice(FileChanges::Everything, "Everything")
                .strong()
                .on_pick(move |files, _, cx| {
                    this.update(cx, |this, cx| this.change(|p| p.files = files, cx))
                        .ok();
                }),
        )
    }

    fn render_hidden(&self, cx: &mut Context<Self>) -> Div {
        let secondary = theme::colors(cx).text_secondary;
        let this = cx.entity().downgrade();
        frame(cx)
            .child(
                row(cx)
                    .child(div().flex_1().child("Secrets, passwords and cookies"))
                    .child(div().text_color(secondary).child("Always")),
            )
            .child(
                row(cx)
                    .border_t_1()
                    .child(div().w(px(NAME_WIDTH)).flex_none().child("Also hide"))
                    .child(self.render_entries(&List::Hidden, &self.permissions.hidden, cx)),
            )
            .child(
                row(cx)
                    .border_t_1()
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_1()
                            .child("Values from")
                            .child(mono(".env")),
                    )
                    .child(
                        ui::segments("agent-dotenv", "Values from .env", self.permissions.dotenv)
                            .choice(false, "Don't use")
                            .choice(true, "Use, but hide")
                            .on_pick(move |dotenv, _, cx| {
                                this.update(cx, |this, cx| this.change(|p| p.dotenv = dotenv, cx))
                                    .ok();
                            }),
                    ),
            )
    }

    /// The proxy and certificates agents use, and the collection's own when
    /// they differ.
    fn render_connection(&self, cx: &mut Context<Self>) -> Div {
        let approved = &self.permissions.connection;
        let current = match &self.current {
            Ok(current) => current,
            Err(why) => {
                return frame(cx).child(
                    row(cx).child(
                        div()
                            .min_w_0()
                            .text_color(cx.theme().danger)
                            .child(sentence(why)),
                    ),
                );
            }
        };
        let proxy = (!approved.same_proxy(current))
            .then(|| (proxy_line(current), approved.with_proxy_of(current)));
        let certificates = (!approved.same_certificates(current)).then(|| {
            (
                certificates_line(current),
                approved.with_certificates_of(current),
            )
        });
        frame(cx)
            .child(Self::render_approved(
                "Proxy",
                proxy_line(approved),
                proxy,
                cx,
            ))
            .child(
                Self::render_approved(
                    "Certificates",
                    certificates_line(approved),
                    certificates,
                    cx,
                )
                .border_t_1(),
            )
    }

    fn render_approved(
        name: &'static str,
        approved: String,
        other: Option<(String, Connection)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let secondary = theme::colors(cx).text_secondary;
        row(cx)
            .child(div().w(px(NAME_WIDTH)).flex_none().child(name))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(approved)
                    .children(other.as_ref().map(|(line, _)| {
                        div()
                            .text_size(px(12.5))
                            .text_color(secondary)
                            .child(format!("The collection now has: {line}"))
                    })),
            )
            .children(other.map(|(_, connection)| {
                ui::button(SharedString::from(format!("approve-{name}")))
                    .debug_selector(move || format!("approve-{name}"))
                    .small()
                    .label("Use for agents")
                    .accessibility_label(format!("Use the collection's {name} for agents"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let connection = connection.clone();
                        this.change(|p| p.connection = connection, cx);
                    }))
            }))
    }
}

/// The entries of a [`List`], to change.
enum EditEntries<'a> {
    Hidden(&'a mut Vec<String>),
    Hosts(&'a mut Permissions, Environment, Rule),
}

impl EditEntries<'_> {
    fn edit(self, edit: impl FnOnce(&mut Vec<String>)) {
        match self {
            EditEntries::Hidden(entries) => edit(entries),
            EditEntries::Hosts(permissions, environment, mut rule) => {
                edit(&mut rule.hosts);
                permissions.set_rule(environment.as_deref(), rule);
            }
        }
    }

    fn add(self, entry: String) {
        self.edit(|entries| {
            if !entries.iter().any(|e| e.eq_ignore_ascii_case(&entry)) {
                entries.push(entry);
            }
        });
    }

    fn remove(self, entry: &str) {
        self.edit(|entries| entries.retain(|e| e != entry));
    }
}

fn proxy_line(connection: &Connection) -> String {
    if connection.proxies().is_empty() {
        return "None".to_owned();
    }
    let mut line = connection.proxies().join(", ");
    let setting = connection.settings().proxy();
    if setting.mode == butter_core::local::ProxyMode::Custom && !setting.no_proxy.is_empty() {
        line = format!("{line}, not for {}", setting.no_proxy);
    }
    line
}

fn certificates_line(connection: &Connection) -> String {
    let settings = connection.settings();
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let clients: Vec<_> = settings
        .client_certificates()
        .iter()
        .map(|c| c.host.clone())
        .collect();
    let trusted: Vec<_> = settings
        .trusted_certificates()
        .iter()
        .map(|t| t.server.clone())
        .collect();
    let named = |what: &str, hosts: &[String]| {
        (!hosts.is_empty()).then(|| format!("{what} {}", hosts.join(", ")))
    };
    let parts: Vec<String> = [
        named("client certificate for", &clients),
        count(connection.authorities().len(), "authority", "authorities"),
        named("trusted as is for", &trusted),
        named("not checked for", settings.skip_certificate_checks()),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        return "Always checked".to_owned();
    }
    let line = sentence(&parts.join("; "));
    line.trim_end_matches('.').to_owned()
}

fn mono(text: &'static str) -> Div {
    div()
        .font_family("JetBrains Mono")
        .text_size(px(12.5))
        .child(text)
}

/// A frame around rows.
fn frame(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
}

fn row(cx: &App) -> Div {
    h_flex()
        .min_h(px(ROW_HEIGHT))
        .px_3()
        .py(px(6.0))
        .gap_3()
        .flex_wrap()
        .border_color(cx.theme().border)
}

impl Render for AgentsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let part = |title: &'static str| v_flex().gap_2().child(div().font_semibold().child(title));
        let environments: Vec<_> = self
            .environments(cx)
            .into_iter()
            .map(|environment| self.render_environment(environment, cx))
            .collect();
        let border = cx.theme().border;
        v_flex()
            .px_3()
            .pt_1()
            .pb_4()
            .gap_6()
            .child(part("Environments").child(frame(cx).children(
                environments.into_iter().enumerate().map(|(ix, row)| {
                    div()
                        .when(ix > 0, |d| d.border_t_1().border_color(border))
                        .child(row)
                }),
            )))
            .child(part("File changes").child(self.render_files(cx)))
            .child(part("Hidden from agents").child(self.render_hidden(cx)))
            .child(part("Connection").child(self.render_connection(cx)))
    }
}
