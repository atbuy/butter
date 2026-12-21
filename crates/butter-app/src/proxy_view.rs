//! The proxy a collection's requests go through on this machine, on the
//! Proxy tab of its settings: the system's, none, or one set here.
//!
//! It lives in the collection's `.butter/local.json`, never in its files;
//! the password lives in the collection's secret store. A choice is saved
//! at once; a field when it is left or Enter is pressed.

use butter_core::http::{Proxy, ProxyRules};
use butter_core::local::{PROXY_PASSWORD, PROXY_SECRETS, ProxyMode, ProxySetting, system_proxies};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::{ActiveTheme as _, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::session::Session;
use crate::sidebar::sentence;
use crate::theme;

pub enum ProxyViewEvent {
    Notice(String),
}

/// The fields of the custom proxy.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Url,
    NoProxy,
    Username,
    Password,
}

pub struct ProxyView {
    session: Entity<Session>,
    /// The choice shown, which may not be saved yet: choosing "Custom
    /// proxy" is saved once it has an address.
    mode: ProxyMode,
    url: Entity<InputState>,
    no_proxy: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    /// Why the address can't be used.
    url_error: Option<String>,
    /// What the environment sets, read once.
    system: Result<ProxyRules, String>,
    /// The setting last shown, to fill the fields again only on a change.
    shown: Option<ProxySetting>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ProxyViewEvent> for ProxyView {}

impl ProxyView {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let url = input("http://proxy.example.com:3128", window, cx);
        let no_proxy = input("localhost, *.internal, 10.0.0.0/8", window, cx);
        let username = input("", window, cx);
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let mut subscriptions = vec![cx.observe_in(&session, window, |this, _, window, cx| {
            this.refresh(window, cx);
        })];
        for (field, state) in [
            (Field::Url, &url),
            (Field::NoProxy, &no_proxy),
            (Field::Username, &username),
            (Field::Password, &password),
        ] {
            subscriptions.push(
                cx.subscribe_in(state, window, move |this, _, event, _, cx| match event {
                    InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(field, cx),
                    InputEvent::Change if field == Field::Url && this.url_error.is_some() => {
                        this.url_error = None;
                        cx.notify();
                    }
                    _ => {}
                }),
            );
        }
        let mut this = Self {
            session,
            mode: ProxyMode::System,
            url,
            no_proxy,
            username,
            password,
            url_error: None,
            system: system_proxies(),
            shown: None,
            _subscriptions: subscriptions,
        };
        this.refresh(window, cx);
        this
    }

    /// Fills the fields from the settings when they changed elsewhere.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let setting = self.session.read(cx).local().proxy().clone();
        if self.shown.as_ref() == Some(&setting) {
            return;
        }
        self.mode = setting.mode;
        for (state, value) in [
            (&self.url, &setting.url),
            (&self.no_proxy, &setting.no_proxy),
            (&self.username, &setting.username),
        ] {
            if state.read(cx).value() != value.as_str() {
                state.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        self.shown = Some(setting);
        cx.notify();
    }

    /// The setting the fields make, in `mode`.
    fn setting(&self, mode: ProxyMode, cx: &App) -> ProxySetting {
        let value = |state: &Entity<InputState>| state.read(cx).value().trim().to_owned();
        ProxySetting {
            mode,
            url: value(&self.url),
            no_proxy: value(&self.no_proxy),
            username: value(&self.username),
        }
    }

    pub fn set_mode(&mut self, mode: ProxyMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.url_error = None;
        cx.notify();
        let saved = self.session.read(cx).local().proxy().clone();
        match mode {
            ProxyMode::System | ProxyMode::Off => self.save(ProxySetting { mode, ..saved }, cx),
            // Kept as soon as there is an address that works.
            ProxyMode::Custom => {
                if Proxy::parse(&saved.url).is_ok() {
                    self.save(ProxySetting { mode, ..saved }, cx);
                }
            }
        }
    }

    /// Keeps what was typed in `field`, once it is left.
    fn commit(&mut self, field: Field, cx: &mut Context<Self>) {
        if field == Field::Password {
            self.keep_password(cx);
            return;
        }
        let saved = self.session.read(cx).local().proxy().clone();
        let mut setting = self.setting(saved.mode, cx);
        if self.mode == ProxyMode::Custom {
            if setting.url.is_empty() {
                // Nothing to use yet; the choice waits for an address.
                if field == Field::Url && saved.mode == ProxyMode::Custom {
                    self.url_error = Some("Give the proxy's address.".to_owned());
                    cx.notify();
                }
                return;
            }
            if let Err(why) = Proxy::parse(&setting.url) {
                self.url_error = Some(sentence(&why));
                cx.notify();
                return;
            }
            setting.mode = ProxyMode::Custom;
            if self.url_error.take().is_some() {
                cx.notify();
            }
        }
        if setting != saved {
            self.save(setting, cx);
        }
    }

    /// Keeps the password in the secret store, or removes it when empty.
    fn keep_password(&mut self, cx: &mut Context<Self>) {
        let password = self.password.read(cx).value().to_string();
        if password.is_empty() {
            return;
        }
        let open_secrets = self.session.read(cx).open_secrets();
        cx.spawn(async move |this, cx| {
            let kept = cx
                .background_spawn(async move {
                    open_secrets().set(PROXY_SECRETS, PROXY_PASSWORD, &password)
                })
                .await;
            this.update(cx, |_, cx| {
                if let Err(err) = kept {
                    cx.emit(ProxyViewEvent::Notice(format!(
                        "Couldn't keep the proxy's password: {err}"
                    )));
                }
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the password kept for the proxy.
    fn forget_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.password
            .update(cx, |input, cx| input.set_value("", window, cx));
        let open_secrets = self.session.read(cx).open_secrets();
        cx.background_spawn(async move {
            if let Err(err) = open_secrets().delete(PROXY_SECRETS, PROXY_PASSWORD) {
                log::warn!("can't remove the proxy's password: {err}");
            }
        })
        .detach();
    }

    fn save(&mut self, setting: ProxySetting, cx: &mut Context<Self>) {
        let result = self.session.update(cx, |session, cx| {
            session.change_local(|local| local.set_proxy(setting), cx)
        });
        if let Err(err) = result {
            cx.emit(ProxyViewEvent::Notice(err));
        }
    }

    #[cfg(test)]
    pub fn type_into(
        &mut self,
        field: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (state, field) = match field {
            "url" => (&self.url, Field::Url),
            "no_proxy" => (&self.no_proxy, Field::NoProxy),
            "username" => (&self.username, Field::Username),
            _ => (&self.password, Field::Password),
        };
        state.update(cx, |input, cx| input.set_value(text, window, cx));
        self.commit(field, cx);
    }

    #[cfg(test)]
    pub fn url_error(&self) -> Option<&str> {
        self.url_error.as_deref()
    }

    /// What the environment sets, in a line.
    fn system_line(&self) -> String {
        match &self.system {
            Err(why) => sentence(why),
            Ok(rules) => {
                let (http, https) = rules.proxies();
                let mut parts = match (http, https) {
                    (None, None) => return "None is set on this computer".to_owned(),
                    (Some(a), Some(b)) if a == b => vec![a.to_string()],
                    _ => [("HTTP", http), ("HTTPS", https)]
                        .into_iter()
                        .filter_map(|(label, p)| p.map(|p| format!("{label} {p}")))
                        .collect(),
                };
                if !rules.bypass().is_empty() {
                    parts.push(format!("not for {}", rules.bypass()));
                }
                parts.join(" · ")
            }
        }
    }

    fn render_fields(&self, cx: &mut Context<Self>) -> AnyElement {
        let secondary = theme::colors(cx).text_secondary;
        let danger = cx.theme().danger;
        let row = |label: &'static str, input: AnyElement| {
            h_flex()
                .gap_3()
                .child(
                    div()
                        .w(px(96.0))
                        .flex_none()
                        .text_color(secondary)
                        .child(label),
                )
                .child(div().flex_1().max_w(px(420.0)).child(input))
        };
        let has_username = !self.username.read(cx).value().trim().is_empty();
        v_flex()
            .gap_2()
            .pl(px(26.0))
            .child(row("Address", Input::new(&self.url).into_any_element()))
            .when_some(self.url_error.clone(), |d, error| {
                d.child(
                    h_flex()
                        .pl(px(108.0))
                        .text_size(px(12.0))
                        .text_color(danger)
                        .child(error),
                )
            })
            .child(row(
                "Not for",
                Input::new(&self.no_proxy).into_any_element(),
            ))
            .child(row(
                "Username",
                Input::new(&self.username).into_any_element(),
            ))
            .when(has_username, |d| {
                d.child(row(
                    "Password",
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .child(Input::new(&self.password).mask_toggle()),
                        )
                        .child(
                            gpui_component::button::Button::new("forget-proxy-password")
                                .small()
                                .label("Forget")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.forget_password(window, cx);
                                })),
                        )
                        .into_any_element(),
                ))
            })
            .into_any_element()
    }
}

impl Render for ProxyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let secondary = colors.text_secondary;
        let error = self.session.read(cx).local_error().map(str::to_owned);
        let system_error = self.system.is_err();
        let note = |text: String, cx: &App| {
            div()
                .text_size(px(12.0))
                .text_color(if system_error {
                    cx.theme().danger
                } else {
                    secondary
                })
                .child(text)
        };
        let selected = match self.mode {
            ProxyMode::System => 0,
            ProxyMode::Off => 1,
            ProxyMode::Custom => 2,
        };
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
                        .text_color(secondary)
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
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .h(px(24.0))
                            .text_size(px(11.5))
                            .font_semibold()
                            .text_color(secondary)
                            .child("Proxy"),
                    )
                    .child(
                        v_flex()
                            .gap_3()
                            .child(
                                RadioGroup::vertical("proxy-mode")
                                    .selected_index(Some(selected))
                                    .child(
                                        Radio::new("system")
                                            .label("System proxy")
                                            .child(note(self.system_line(), cx)),
                                    )
                                    .child(Radio::new("off").label("No proxy"))
                                    .child(Radio::new("custom").label("Custom proxy"))
                                    .on_change(cx.listener(|this, ix: &usize, _, cx| {
                                        let mode = match ix {
                                            0 => ProxyMode::System,
                                            1 => ProxyMode::Off,
                                            _ => ProxyMode::Custom,
                                        };
                                        this.set_mode(mode, cx);
                                    })),
                            )
                            .when(self.mode == ProxyMode::Custom, |d| {
                                d.child(self.render_fields(cx))
                            }),
                    ),
            )
    }
}
