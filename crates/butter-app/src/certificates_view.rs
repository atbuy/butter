//! The certificates a collection uses on this machine, on the Certificates
//! tab of its settings: client certificates, certificate authorities from
//! files, servers' certificates trusted as they are, and servers whose
//! checks are skipped.
//!
//! They live in the collection's `.butter/local.json`, never in its files,
//! and every change is saved at once.

use std::path::{Path, PathBuf};

use butter_core::http::{CertificateInfo, IdentityError};
use butter_core::local::{CLIENT_CERTIFICATE_SECRETS, LocalSettings, read_certificate_file};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::response_panel::{certificate_details, local_date};
use crate::session::Session;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// What a click on a row opens.
type Details = Box<dyn Fn(&mut Window, &mut App)>;

pub enum CertificatesViewEvent {
    Notice(String),
}

/// A client certificate and the servers it is for.
struct ClientRow {
    host: String,
    /// The certificate's file, as kept in the settings.
    entry: String,
    /// What it says about itself, or why it can't be used; `None` while
    /// being read.
    read: Option<Result<CertificateInfo, String>>,
}

/// A file of certificate authorities, as read.
struct Authority {
    /// As kept in the settings.
    entry: String,
    certificates: Result<Vec<CertificateInfo>, String>,
}

/// A server's certificate trusted as it is.
struct Trusted {
    server: String,
    info: Option<CertificateInfo>,
}

pub struct CertificatesView {
    session: Entity<Session>,
    /// The settings last shown, to read the files again only on a change.
    shown: Option<LocalSettings>,
    clients: Vec<ClientRow>,
    authorities: Vec<Authority>,
    trusted: Vec<Trusted>,
    skipped: Vec<String>,
    _subscription: Subscription,
}

impl EventEmitter<CertificatesViewEvent> for CertificatesView {}

impl CertificatesView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&session, |this, _, cx| this.refresh(cx));
        let mut this = Self {
            session,
            shown: None,
            clients: Vec::new(),
            authorities: Vec::new(),
            trusted: Vec::new(),
            skipped: Vec::new(),
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    /// The name of the client certificate in row `ix`, once read.
    #[cfg(test)]
    pub fn client_name(&self, ix: usize) -> Option<String> {
        match self.clients.get(ix)?.read.as_ref()? {
            Ok(info) => info.common_name.clone(),
            Err(_) => None,
        }
    }

    /// How many things are trusted or skipped, for the tab's label.
    pub fn count(&self) -> usize {
        self.clients.len() + self.authorities.len() + self.trusted.len() + self.skipped.len()
    }

    fn root(&self, cx: &App) -> PathBuf {
        self.session.read(cx).collection().root.clone()
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        if self.shown.as_ref() == Some(session.local()) {
            return;
        }
        let local = session.local().clone();
        let root = session.collection().root.clone();
        let open_secrets = session.open_secrets();
        self.clients = local
            .client_certificates()
            .iter()
            .map(|c| ClientRow {
                host: c.host.clone(),
                entry: c.certificate.clone(),
                read: None,
            })
            .collect();
        Self::read_clients(local.clone(), root.clone(), open_secrets, cx);
        self.authorities = local
            .ca_files()
            .iter()
            .map(|entry| Authority {
                entry: entry.clone(),
                certificates: read_certificate_file(&LocalSettings::ca_file_path(&root, entry)),
            })
            .collect();
        self.trusted = local
            .trusted_certificates()
            .iter()
            .map(|t| Trusted {
                server: t.server.clone(),
                info: t.info(),
            })
            .collect();
        self.skipped = local.skip_certificate_checks().to_vec();
        self.shown = Some(local);
        cx.notify();
    }

    /// Reads the client certificates off the UI thread, with their
    /// passwords from the secret store when they need them.
    fn read_clients(
        local: LocalSettings,
        root: PathBuf,
        open_secrets: crate::session::OpenSecrets,
        cx: &mut Context<Self>,
    ) {
        if local.client_certificates().is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    let mut open_secrets = Some(open_secrets);
                    let mut store = None;
                    local
                        .client_certificates()
                        .iter()
                        .map(|c| {
                            let loaded = match c.load(&root, None) {
                                Err(IdentityError::NeedsPassword) => {
                                    if store.is_none() {
                                        store = open_secrets.take().map(|open| open());
                                    }
                                    let password = store.as_ref().and_then(|s| {
                                        s.get(CLIENT_CERTIFICATE_SECRETS, &c.host).ok().flatten()
                                    });
                                    match password {
                                        Some(password) => c.load(&root, Some(&password)),
                                        None => Err(IdentityError::Invalid(
                                            "Its password isn't kept on this computer".to_owned(),
                                        )),
                                    }
                                }
                                other => other,
                            };
                            loaded
                                .map_err(|err| capitalized(&err.to_string()))
                                .and_then(|identity| {
                                    identity
                                        .certificate()
                                        .ok_or_else(|| "The certificate can't be read".to_owned())
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                // Only if the list is still the one read.
                if this.clients.len() == read.len() {
                    for (row, read) in this.clients.iter_mut().zip(read) {
                        row.read = Some(read);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn remove_client(&mut self, host: &str, cx: &mut Context<Self>) {
        self.change(|local| local.remove_client_certificate(host), cx);
        let open_secrets = self.session.read(cx).open_secrets();
        let host = host.to_owned();
        cx.background_spawn(async move {
            if let Err(err) = open_secrets().delete(CLIENT_CERTIFICATE_SECRETS, &host) {
                log::warn!("can't remove the password of the client certificate for {host}: {err}");
            }
        })
        .detach();
    }

    fn change(&mut self, change: impl FnOnce(&mut LocalSettings), cx: &mut Context<Self>) {
        let result = self
            .session
            .update(cx, |session, cx| session.change_local(change, cx));
        if let Err(err) = result {
            cx.emit(CertificatesViewEvent::Notice(err));
        }
    }

    fn add_files(window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            this.update(cx, |this, cx| this.add_paths(&paths, cx)).ok();
        })
        .detach();
    }

    /// Trusts the authorities in the files at `paths`; a file that holds
    /// none is refused, with why.
    pub fn add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let root = self.root(cx);
        let mut usable = Vec::new();
        for path in paths {
            match read_certificate_file(path) {
                Ok(_) => usable.push(path.clone()),
                Err(err) => cx.emit(CertificatesViewEvent::Notice(format!(
                    "Couldn't add “{}”: {err}",
                    file_name(path)
                ))),
            }
        }
        if !usable.is_empty() {
            self.change(
                |local| {
                    for path in &usable {
                        local.add_ca_file(&root, path);
                    }
                },
                cx,
            );
        }
    }

    // ----- Drawing -----

    fn render_group(
        title: &'static str,
        rows: Vec<AnyElement>,
        footer: Option<AnyElement>,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let secondary = theme::colors(cx).text_secondary;
        let body = if rows.is_empty() {
            div()
                .h(px(36.0))
                .px_3()
                .flex()
                .items_center()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .text_color(secondary)
                .child("None")
                .into_any_element()
        } else {
            v_flex()
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .overflow_hidden()
                .children(rows.into_iter().enumerate().map(|(ix, row)| {
                    div()
                        .when(ix > 0, |d| d.border_t_1().border_color(theme.border))
                        .child(row)
                }))
                .into_any_element()
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .h(px(24.0))
                    .text_size(px(11.5))
                    .font_semibold()
                    .text_color(secondary)
                    .child(title),
            )
            .child(body)
            .children(footer.map(|footer| h_flex().pt_1().child(footer)))
    }

    /// A row: what it is, a line under it, a note on the right, and a
    /// remove button. Rows that have details open them on a click.
    #[allow(clippy::too_many_arguments)]
    fn render_row(
        id: &str,
        title: AnyElement,
        line: AnyElement,
        note: Option<AnyElement>,
        remove_label: String,
        details: Option<Details>,
        remove: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover = theme::colors(cx).raised;
        let id = SharedString::from(id.to_owned());
        h_flex()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .min_h(px(48.0))
            .px_3()
            .py_1p5()
            .gap_3()
            .when_some(details, |d, details| {
                d.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(move |_, window, cx| details(window, cx))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().min_w_0().truncate().child(title))
                    .child(div().min_w_0().truncate().child(line)),
            )
            .children(note.map(|note| div().flex_none().text_size(px(12.0)).child(note)))
            .child(
                ui::button(SharedString::from(format!("{id}-remove")))
                    .debug_selector({
                        let id = id.clone();
                        move || format!("{id}-remove")
                    })
                    .ghost()
                    .xsmall()
                    .icon(IconName::Close)
                    .accessibility_label(remove_label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        remove(this, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_clients(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let danger = cx.theme().danger;
        let broken = self.session.read(cx).local_error().is_some();
        let rows = self
            .clients
            .iter()
            .enumerate()
            .map(|(ix, client)| {
                let host = client.host.clone();
                let file = file_name(Path::new(&client.entry));
                let (line, note, details) = match &client.read {
                    Some(Ok(info)) => {
                        let name = info
                            .common_name
                            .clone()
                            .unwrap_or_else(|| info.subject.clone());
                        let details: Details = {
                            let info = info.clone();
                            let title = format!("Client certificate for {host}");
                            Box::new(move |window, cx| {
                                show_details(&title, std::slice::from_ref(&info), window, cx);
                            })
                        };
                        (
                            div()
                                .text_color(secondary)
                                .child(format!("{name} · {file}")),
                            Some(validity(info.not_after, cx)),
                            Some(details),
                        )
                    }
                    Some(Err(problem)) => (
                        div().text_color(secondary).child(file),
                        Some(
                            div()
                                .text_color(danger)
                                .child(problem.clone())
                                .into_any_element(),
                        ),
                        None,
                    ),
                    None => (div().text_color(secondary).child(file), None, None),
                };
                Self::render_row(
                    &format!("client-{ix}"),
                    mono(host.clone()),
                    line.text_size(px(12.0)).into_any_element(),
                    note,
                    format!("Remove the client certificate for {host}"),
                    details,
                    move |this, cx| this.remove_client(&host, cx),
                    cx,
                )
            })
            .collect();
        let session = self.session.clone();
        let add = ui::button("add-client-certificate")
            .small()
            .icon(IconName::Plus)
            .label("Add client certificate…")
            .inactive(broken)
            .on_click(move |_, window, cx| {
                crate::client_certificate_form::open_dialog(
                    session.clone(),
                    None,
                    window,
                    cx,
                    |_, _, _| {},
                );
            })
            .into_any_element();
        Self::render_group("Client certificates", rows, Some(add), cx)
    }

    fn render_authorities(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let danger = cx.theme().danger;
        let broken = self.session.read(cx).local_error().is_some();
        let rows = self
            .authorities
            .iter()
            .enumerate()
            .map(|(ix, authority)| {
                let entry = authority.entry.clone();
                let name = file_name(Path::new(&entry));
                let (title, note, details) = match &authority.certificates {
                    Ok(certificates) => {
                        let first = &certificates[0];
                        let mut title = first
                            .common_name
                            .clone()
                            .unwrap_or_else(|| first.subject.clone());
                        if certificates.len() > 1 {
                            title = format!("{title} and {} more", certificates.len() - 1);
                        }
                        let soonest = certificates.iter().map(|c| c.not_after).min();
                        let details: Details = {
                            let certificates = certificates.clone();
                            let name = name.clone();
                            Box::new(move |window, cx| {
                                show_details(&name, &certificates, window, cx);
                            })
                        };
                        (
                            div().child(title).into_any_element(),
                            soonest.map(|t| validity(t, cx)),
                            Some(details),
                        )
                    }
                    Err(err) => (
                        div().child(name.clone()).into_any_element(),
                        Some(
                            div()
                                .text_color(danger)
                                .child(capitalized(err))
                                .into_any_element(),
                        ),
                        None,
                    ),
                };
                let path = div()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .text_color(secondary)
                    .child(entry.clone())
                    .into_any_element();
                Self::render_row(
                    &format!("authority-{ix}"),
                    title,
                    path,
                    note,
                    format!("Remove {name}"),
                    details,
                    move |this, cx| this.change(|local| local.remove_ca_file(&entry), cx),
                    cx,
                )
            })
            .collect();
        let add = ui::button("add-ca-file")
            .small()
            .icon(IconName::Plus)
            .label("Add file…")
            .inactive(broken)
            .on_click(cx.listener(|_, _: &ClickEvent, window, cx| {
                Self::add_files(window, cx);
            }))
            .into_any_element();
        Self::render_group("Certificate authorities", rows, Some(add), cx)
    }

    fn render_trusted(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let rows = self
            .trusted
            .iter()
            .enumerate()
            .map(|(ix, trusted)| {
                let server = trusted.server.clone();
                let line = trusted.info.as_ref().map_or_else(
                    || "Can't be read".to_owned(),
                    |info| {
                        let to = info
                            .common_name
                            .clone()
                            .unwrap_or_else(|| info.subject.clone());
                        if info.self_signed {
                            format!("{to} · Self-signed")
                        } else {
                            to
                        }
                    },
                );
                let details: Option<Details> = trusted.info.clone().map(|info| {
                    let server = server.clone();
                    Box::new(move |window: &mut Window, cx: &mut App| {
                        show_details(&server, std::slice::from_ref(&info), window, cx);
                    }) as Details
                });
                Self::render_row(
                    &format!("trusted-{ix}"),
                    mono(server.clone()),
                    div()
                        .text_size(px(12.0))
                        .text_color(secondary)
                        .child(line)
                        .into_any_element(),
                    trusted
                        .info
                        .as_ref()
                        .map(|info| validity(info.not_after, cx)),
                    format!("Stop trusting the certificate of {server}"),
                    details,
                    move |this, cx| this.change(|local| local.forget_certificate(&server), cx),
                    cx,
                )
            })
            .collect();
        Self::render_group("Trusted server certificates", rows, None, cx)
    }

    fn render_skipped(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let warning = cx.theme().warning;
        let rows = self
            .skipped
            .iter()
            .enumerate()
            .map(|(ix, server)| {
                let server = server.clone();
                Self::render_row(
                    &format!("skipped-{ix}"),
                    mono(server.clone()),
                    div()
                        .text_size(px(12.0))
                        .text_color(warning)
                        .child("Certificates not checked")
                        .into_any_element(),
                    None,
                    format!("Check the certificates of {server} again"),
                    None,
                    move |this, cx| {
                        this.change(
                            |local| local.set_skip_certificate_checks(&server, false),
                            cx,
                        );
                    },
                    cx,
                )
            })
            .collect();
        Self::render_group("Servers not checked", rows, None, cx)
    }
}

impl Render for CertificatesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let error = self.session.read(cx).local_error().map(str::to_owned);
        v_flex()
            .px_3()
            .pb_3()
            .gap_5()
            .child(
                h_flex().child(
                    div()
                        .px_2()
                        .py_0p5()
                        .rounded(theme.radius)
                        .bg(colors.raised)
                        .text_size(px(11.5))
                        .text_color(colors.text_secondary)
                        .child("On this computer only"),
                ),
            )
            .children(error.map(|error| {
                div()
                    .px_3()
                    .py_1p5()
                    .rounded(theme.radius)
                    .bg(theme.danger.opacity(0.12))
                    .child(error)
            }))
            .child(self.render_clients(cx))
            .child(self.render_authorities(cx))
            .child(self.render_trusted(cx))
            .child(self.render_skipped(cx))
    }
}

/// The certificates of `title` in a dialog, one after another.
fn show_details(title: &str, certificates: &[CertificateInfo], window: &mut Window, cx: &mut App) {
    let title = title.to_owned();
    let certificates = certificates.to_vec();
    ui::open_alert_dialog(window, cx, move |alert, focus, cx| {
        let border = cx.theme().border;
        let details = v_flex()
            .gap_3()
            .children(certificates.iter().enumerate().map(|(ix, info)| {
                div()
                    .when(ix > 0, |d| d.pt_3().border_t_1().border_color(border))
                    .child(certificate_details(info, cx))
            }));
        alert
            .title(title.clone())
            .width(ui::dialog::FORM)
            .description(details)
            .footer(ui::dialog::close(focus, cx))
    });
}

/// "Valid until 1 Jan 2090", or "Expired 1 Jan 2021" in the danger colour.
fn validity(not_after: i64, cx: &App) -> AnyElement {
    let date = local_date(not_after);
    if jiff::Timestamp::now().as_second() > not_after {
        div()
            .text_color(cx.theme().danger)
            .child(format!("Expired {date}"))
            .into_any_element()
    } else {
        div()
            .text_color(theme::colors(cx).text_secondary)
            .child(format!("Valid until {date}"))
            .into_any_element()
    }
}

fn mono(text: String) -> AnyElement {
    div()
        .font_family("JetBrains Mono")
        .text_size(px(12.5))
        .child(text)
        .into_any_element()
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.to_string_lossy().into_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// `text` with its first letter in capitals.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
