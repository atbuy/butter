//! The form that sets a client certificate for some servers: which servers,
//! the certificate's file (PEM or PKCS#12), its key's file when apart, and
//! a password when it has one.
//!
//! The files are read as soon as they are chosen, so the form asks for a
//! key or a password only when they are needed. The certificate is kept in
//! the collection's settings for this machine and its password in the
//! collection's secret store.

use std::path::PathBuf;
use std::sync::Arc;

use butter_core::http::{ClientIdentity, IdentityError, host_pattern};
use butter_core::local::{CLIENT_CERTIFICATE_SECRETS, LocalSettings};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::paths::display_path;
use crate::response_panel::local_date;
use crate::session::Session;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui::{self, Inactive as _};

pub enum ClientCertificateFormEvent {
    /// A certificate was set for these servers.
    Added(String),
}

/// What the chosen files hold, as last read without a password.
#[derive(Debug, Clone, PartialEq)]
enum Files {
    /// No certificate chosen yet.
    None,
    Reading,
    /// Ready: who it is for, and until when.
    Ready {
        name: String,
        not_after: i64,
    },
    NeedsKey,
    NeedsPassword,
    Problem(String),
}

pub struct ClientCertificateForm {
    session: Entity<Session>,
    host: Entity<InputState>,
    password: Entity<InputState>,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
    files: Files,
    error: Option<String>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ClientCertificateFormEvent> for ClientCertificateForm {}

impl ClientCertificateForm {
    pub fn new(
        session: Entity<Session>,
        host: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let host_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("api.example.com");
            if let Some(host) = host {
                input.set_value(host, window, cx);
            }
            input
        });
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let subscriptions = [&host_input, &password]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event, _, cx| match event {
                    InputEvent::Change => {
                        if this.error.take().is_some() {
                            cx.notify();
                        }
                    }
                    InputEvent::PressEnter { .. } => this.add(cx),
                    _ => {}
                })
            })
            .collect();
        Self {
            session,
            host: host_input,
            password,
            certificate: None,
            key: None,
            files: Files::None,
            error: None,
            busy: false,
            _subscriptions: subscriptions,
        }
    }

    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub fn needs(&self) -> (bool, bool) {
        (
            self.files == Files::NeedsKey,
            self.files == Files::NeedsPassword,
        )
    }

    #[cfg(test)]
    pub fn type_password(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.password
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Uses the certificate at `path`; a key chosen before goes.
    pub fn set_certificate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.certificate = Some(path);
        self.key = None;
        self.read_files(cx);
    }

    /// Uses the key at `path` with the certificate.
    pub fn set_key(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.key = Some(path);
        self.read_files(cx);
    }

    /// Reads the chosen files without a password, to see what they need.
    fn read_files(&mut self, cx: &mut Context<Self>) {
        let Some(certificate) = self.certificate.clone() else {
            return;
        };
        let key = self.key.clone();
        self.files = Files::Reading;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move {
                    ClientIdentity::read(&certificate, key.as_deref(), None)
                })
                .await;
            this.update(cx, |this, cx| {
                this.files = match read {
                    Ok(identity) => ready(&identity),
                    Err(IdentityError::NeedsKey) => Files::NeedsKey,
                    Err(IdentityError::NeedsPassword) => Files::NeedsPassword,
                    Err(err) => Files::Problem(sentence(&err.to_string())),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn choose(key: bool, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = picked.await
                && let Some(path) = paths.pop()
            {
                this.update(cx, |this, cx| {
                    if key {
                        this.set_key(path, cx);
                    } else {
                        this.set_certificate(path, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Checks the form, reads the files with the password, and keeps the
    /// certificate and its password.
    pub fn add(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let host = match host_pattern(&self.host.read(cx).value()) {
            Ok(host) => host,
            Err(why) => return self.fail(sentence(&why), cx),
        };
        let Some(certificate) = self.certificate.clone() else {
            return self.fail("Choose the certificate's file.".to_owned(), cx);
        };
        match &self.files {
            Files::NeedsKey => return self.fail("Choose the key's file.".to_owned(), cx),
            Files::Problem(problem) => return self.fail(problem.clone(), cx),
            Files::Reading | Files::None => return,
            Files::Ready { .. } | Files::NeedsPassword => {}
        }
        let password = (self.files == Files::NeedsPassword)
            .then(|| self.password.read(cx).value().to_string());
        if password.as_deref() == Some("") {
            return self.fail("Give the password.".to_owned(), cx);
        }
        let key = self.key.clone();
        let session = self.session.read(cx);
        let root = session.collection().root.clone();
        let open_secrets = session.open_secrets();
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let kept_host = host.clone();
            let result = cx
                .background_spawn(async move {
                    ClientIdentity::read(&certificate, key.as_deref(), password.as_deref())
                        .map_err(|err| match err {
                            IdentityError::WrongPassword => "The password is wrong.".to_owned(),
                            other => sentence(&other.to_string()),
                        })?;
                    // The password of one set before for these servers goes.
                    let store = open_secrets();
                    match &password {
                        Some(password) => store.set(CLIENT_CERTIFICATE_SECRETS, &host, password),
                        None => store.delete(CLIENT_CERTIFICATE_SECRETS, &host),
                    }
                    .map_err(|err| format!("Couldn't keep the password: {err}"))?;
                    Ok::<_, String>((root, certificate, key))
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                let kept = result.and_then(|(root, certificate, key)| {
                    this.session.update(cx, |session, cx| {
                        session.change_local(
                            |local: &mut LocalSettings| {
                                local.set_client_certificate(
                                    &root,
                                    &kept_host,
                                    &certificate,
                                    key.as_deref(),
                                );
                            },
                            cx,
                        )
                    })
                });
                match kept {
                    Ok(()) => cx.emit(ClientCertificateFormEvent::Added(kept_host)),
                    Err(err) => this.error = Some(err),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }

    fn render_file(
        id: &'static str,
        path: Option<&PathBuf>,
        placeholder: &'static str,
        key: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        h_flex()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().map(|d| {
                match path {
                    Some(path) => d
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .child(display_path(path)),
                    None => d.text_color(secondary).child(placeholder),
                }
            }))
            .child(
                ui::button(id)
                    .small()
                    .label(if path.is_some() {
                        "Change…"
                    } else {
                        "Choose…"
                    })
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        Self::choose(key, window, cx);
                    })),
            )
    }
}

fn ready(identity: &ClientIdentity) -> Files {
    let info = identity.certificate();
    Files::Ready {
        name: identity.name(),
        not_after: info.map_or(0, |i| i.not_after),
    }
}

impl Focusable for ClientCertificateForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.host.focus_handle(cx)
    }
}

impl Render for ClientCertificateForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let secondary = theme::colors(cx).text_secondary;
        let danger = cx.theme().danger;
        let label = |text: &'static str| {
            div()
                .text_size(px(12.0))
                .font_medium()
                .text_color(secondary)
                .child(text)
        };
        let status = match &self.files {
            Files::Ready { name, not_after } => {
                let expired = jiff::Timestamp::now().as_second() > *not_after;
                let date = local_date(*not_after);
                Some(if expired {
                    div()
                        .text_color(danger)
                        .child(format!("{name} · expired {date}"))
                } else {
                    div()
                        .text_color(secondary)
                        .child(format!("{name} · valid until {date}"))
                })
            }
            Files::Problem(problem) => Some(div().text_color(danger).child(problem.clone())),
            _ => None,
        };
        let show_key = self.key.is_some() || self.files == Files::NeedsKey;
        let show_password = self.files == Files::NeedsPassword;
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1p5()
                    .child(label("Servers"))
                    .child(Input::new(&self.host)),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(label("Certificate"))
                    .child(Self::render_file(
                        "choose-certificate",
                        self.certificate.as_ref(),
                        "PEM or PKCS#12",
                        false,
                        cx,
                    ))
                    .children(status.map(|s| s.text_size(px(12.0)))),
            )
            .when(show_key, |d| {
                d.child(
                    v_flex()
                        .gap_1p5()
                        .child(label("Key"))
                        .child(Self::render_file(
                            "choose-key",
                            self.key.as_ref(),
                            "PEM",
                            true,
                            cx,
                        )),
                )
            })
            .when(show_password, |d| {
                d.child(
                    v_flex()
                        .gap_1p5()
                        .child(label("Password"))
                        .child(Input::new(&self.password).mask_toggle()),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_color(danger).child(error))
            })
    }
}

/// Opens the form in a dialog, for the servers `host` when given. `added`
/// runs with the servers after the dialog closes.
pub fn open_dialog(
    session: Entity<Session>,
    host: Option<&str>,
    window: &mut Window,
    cx: &mut App,
    added: impl Fn(String, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| ClientCertificateForm::new(session, host, window, cx));
    let added = Arc::new(added);
    let dialog_form = form.clone();
    window
        .subscribe(
            &form,
            cx,
            move |_, event: &ClientCertificateFormEvent, window, cx| {
                let ClientCertificateFormEvent::Added(host) = event;
                window.close_dialog(cx);
                added(host.clone(), window, cx);
            },
        )
        .detach();
    let focus = form.focus_handle(cx);
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let busy = dialog_form.read(cx).busy;
        let add = dialog_form.clone();
        dialog
            .title("Client certificate")
            .w(px(480.0))
            .child(dialog_form.clone())
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        ui::button("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        ui::button("add-client-certificate")
                            .primary()
                            .label("Add")
                            .loading(busy)
                            .inactive(busy)
                            .on_click(move |_, _, cx| {
                                add.update(cx, ClientCertificateForm::add);
                            }),
                    ),
            )
    });
    window.focus(&focus, cx);
    #[cfg(test)]
    LAST_OPENED.set(Some(form.downgrade()));
}

#[cfg(test)]
thread_local! {
    static LAST_OPENED: std::cell::Cell<Option<gpui::WeakEntity<ClientCertificateForm>>> =
        const { std::cell::Cell::new(None) };
}

/// The form last opened in a dialog, while it is open.
#[cfg(test)]
pub fn last_opened() -> Option<Entity<ClientCertificateForm>> {
    LAST_OPENED.take().and_then(|form| form.upgrade())
}
