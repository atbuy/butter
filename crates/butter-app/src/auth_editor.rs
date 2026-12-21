//! The Auth section: how the request authenticates.
//!
//! Inherit, none, Basic, Bearer, API key, Digest, NTLM, WSSE and AWS
//! Signature v4 are edited here. Other methods read from files are shown and kept, and
//! can be switched away from.

use std::collections::HashMap;

use butter_core::model::{ApiKeyPlacement, Auth};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::input::{InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::radio::{Radio, RadioGroup};
use gpui_component::{Sizable as _, h_flex, v_flex};

use crate::theme;
use crate::var_input::VarInput;
use crate::var_scope::VarScope;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Inherit,
    None,
    Basic,
    Bearer,
    ApiKey,
    Digest,
    Ntlm,
    Wsse,
    AwsV4,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Inherit,
        Kind::None,
        Kind::Basic,
        Kind::Bearer,
        Kind::ApiKey,
        Kind::Digest,
        Kind::Ntlm,
        Kind::Wsse,
        Kind::AwsV4,
    ];

    pub fn of(auth: &Auth) -> Option<Kind> {
        Some(match auth {
            Auth::Inherit => Kind::Inherit,
            Auth::None => Kind::None,
            Auth::Basic { .. } => Kind::Basic,
            Auth::Bearer { .. } => Kind::Bearer,
            Auth::ApiKey { .. } => Kind::ApiKey,
            Auth::Digest { .. } => Kind::Digest,
            Auth::Ntlm { .. } => Kind::Ntlm,
            Auth::Wsse { .. } => Kind::Wsse,
            Auth::AwsV4 { .. } => Kind::AwsV4,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Inherit => "Inherit",
            Kind::None => "No auth",
            Kind::Basic => "Basic",
            Kind::Bearer => "Bearer token",
            Kind::ApiKey => "API key",
            Kind::Digest => "Digest",
            Kind::Ntlm => "NTLM",
            Kind::Wsse => "WSSE",
            Kind::AwsV4 => "AWS Signature v4",
        }
    }

    fn empty(self) -> Auth {
        match self {
            Kind::Inherit => Auth::Inherit,
            Kind::None => Auth::None,
            Kind::Basic => Auth::Basic {
                username: String::new(),
                password: String::new(),
            },
            Kind::Bearer => Auth::Bearer {
                token: String::new(),
            },
            Kind::ApiKey => Auth::ApiKey {
                key: String::new(),
                value: String::new(),
                placement: ApiKeyPlacement::Header,
            },
            Kind::Digest => Auth::Digest {
                username: String::new(),
                password: String::new(),
            },
            Kind::Ntlm => Auth::Ntlm {
                username: String::new(),
                password: String::new(),
                domain: String::new(),
            },
            Kind::Wsse => Auth::Wsse {
                username: String::new(),
                password: String::new(),
            },
            Kind::AwsV4 => Auth::AwsV4 {
                access_key_id: String::new(),
                secret_access_key: String::new(),
                session_token: String::new(),
                service: String::new(),
                region: String::new(),
                profile_name: String::new(),
            },
        }
    }
}

/// The name of a method that isn't edited here.
fn other_label(auth: &Auth) -> String {
    match auth {
        Auth::OAuth2 { .. } => "OAuth 2.0".into(),
        Auth::Unknown { mode, .. } => format!("“{mode}”"),
        _ => "Other".into(),
    }
}

pub enum AuthEditorEvent {
    Changed,
}

struct Field {
    label: &'static str,
    input: Entity<InputState>,
    cell: Entity<VarInput>,
}

pub struct AuthEditor {
    auth: Auth,
    /// The request's variables, for the fields.
    scope: Entity<VarScope>,
    stash: HashMap<Kind, Auth>,
    /// Whether Inherit is offered: not for the collection, which has
    /// nothing to inherit from.
    inherit: bool,
    fields: Vec<Field>,
    subscriptions: Vec<Subscription>,
}

impl EventEmitter<AuthEditorEvent> for AuthEditor {}

impl AuthEditor {
    pub fn new(
        auth: Auth,
        scope: Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            auth,
            scope,
            stash: HashMap::new(),
            inherit: true,
            fields: Vec::new(),
            subscriptions: Vec::new(),
        };
        this.build(window, cx);
        this
    }

    /// Leaves Inherit out of the methods offered.
    pub fn without_inherit(mut self) -> Self {
        self.inherit = false;
        self
    }

    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    /// Shows `auth`, as when the request changed on disk. Not reported as an
    /// edit.
    pub fn set_auth(&mut self, auth: &Auth, window: &mut Window, cx: &mut Context<Self>) {
        if &self.auth == auth {
            return;
        }
        let same_kind = Kind::of(auth) == Kind::of(&self.auth) && Kind::of(auth).is_some();
        self.auth = auth.clone();
        if same_kind {
            let values = values(auth);
            for (field, value) in self.fields.iter().zip(values) {
                if field.input.read(cx).value() != value.as_str() {
                    field
                        .input
                        .update(cx, |input, cx| input.set_value(value, window, cx));
                }
            }
        } else {
            self.build(window, cx);
        }
        cx.notify();
    }

    pub fn set_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if Kind::of(&self.auth) == Some(kind) {
            return;
        }
        let next = self.stash.remove(&kind).unwrap_or_else(|| kind.empty());
        let previous = std::mem::replace(&mut self.auth, next);
        if let Some(old) = Kind::of(&previous) {
            self.stash.insert(old, previous);
        }
        self.build(window, cx);
        cx.emit(AuthEditorEvent::Changed);
        cx.notify();
    }

    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.subscriptions.clear();
        let labels: &[(&'static str, bool)] = match &self.auth {
            Auth::Basic { .. } | Auth::Digest { .. } | Auth::Wsse { .. } => {
                &[("Username", false), ("Password", true)]
            }
            Auth::Bearer { .. } => &[("Token", true)],
            Auth::ApiKey { .. } => &[("Key", false), ("Value", true)],
            Auth::Ntlm { .. } => &[("Username", false), ("Password", true), ("Domain", false)],
            Auth::AwsV4 { .. } => &[
                ("Access key ID", false),
                ("Secret access key", true),
                ("Session token", true),
                ("Region", false),
                ("Service", false),
                ("Profile", false),
            ],
            _ => &[],
        };
        let values = values(&self.auth);
        self.fields = labels
            .iter()
            .zip(values)
            .map(|(&(label, secret), value)| {
                let masked = secret && hides_a_secret(&value);
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(masked)
                        .default_value(value)
                });
                // Masking follows the text only when what it holds changes
                // between a secret and a reference, so the show button keeps
                // working while typing.
                let mut hidden = masked;
                let sub = cx.subscribe_in(
                    &input,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let hide = secret && hides_a_secret(&input.read(cx).value());
                            if hide != hidden {
                                hidden = hide;
                                input.update(cx, |i, cx| i.set_masked(hide, window, cx));
                            }
                            this.fields_edited(cx);
                        }
                    },
                );
                self.subscriptions.push(sub);
                let scope = self.scope.clone();
                let cell = cx.new(|cx| {
                    let cell = VarInput::new(input.clone(), Some(scope), window, cx);
                    if secret { cell.mask_toggle() } else { cell }
                });
                Field { label, input, cell }
            })
            .collect();
    }

    fn fields_edited(&mut self, cx: &mut Context<Self>) {
        let v: Vec<String> = self
            .fields
            .iter()
            .map(|f| f.input.read(cx).value().to_string())
            .collect();
        let get = |i: usize| v.get(i).cloned().unwrap_or_default();
        let auth = match &self.auth {
            Auth::Basic { .. } => Auth::Basic {
                username: get(0),
                password: get(1),
            },
            Auth::Bearer { .. } => Auth::Bearer { token: get(0) },
            Auth::ApiKey { placement, .. } => Auth::ApiKey {
                key: get(0),
                value: get(1),
                placement: *placement,
            },
            Auth::Digest { .. } => Auth::Digest {
                username: get(0),
                password: get(1),
            },
            Auth::Wsse { .. } => Auth::Wsse {
                username: get(0),
                password: get(1),
            },
            Auth::Ntlm { .. } => Auth::Ntlm {
                username: get(0),
                password: get(1),
                domain: get(2),
            },
            Auth::AwsV4 { .. } => Auth::AwsV4 {
                access_key_id: get(0),
                secret_access_key: get(1),
                session_token: get(2),
                region: get(3),
                service: get(4),
                profile_name: get(5),
            },
            _ => return,
        };
        self.changed(auth, cx);
    }

    fn set_placement(&mut self, placement: ApiKeyPlacement, cx: &mut Context<Self>) {
        if let Auth::ApiKey { key, value, .. } = &self.auth {
            let auth = Auth::ApiKey {
                key: key.clone(),
                value: value.clone(),
                placement,
            };
            self.changed(auth, cx);
        }
    }

    fn changed(&mut self, auth: Auth, cx: &mut Context<Self>) {
        if auth != self.auth {
            self.auth = auth;
            cx.emit(AuthEditorEvent::Changed);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn field(&self, ix: usize) -> Entity<InputState> {
        self.fields[ix].input.clone()
    }
}

/// Whether a secret field's text is hidden: a literal secret is, a
/// reference to a variable (`{{token}}`) isn't, since the variable keeps
/// the secret.
fn hides_a_secret(text: &str) -> bool {
    !text.trim_start().starts_with("{{")
}

/// The values of the fields edited for `auth`, in field order.
fn values(auth: &Auth) -> Vec<String> {
    match auth {
        Auth::Basic { username, password } => vec![username.clone(), password.clone()],
        Auth::Bearer { token } => vec![token.clone()],
        Auth::ApiKey { key, value, .. } => vec![key.clone(), value.clone()],
        Auth::Digest { username, password } | Auth::Wsse { username, password } => {
            vec![username.clone(), password.clone()]
        }
        Auth::Ntlm {
            username,
            password,
            domain,
        } => vec![username.clone(), password.clone(), domain.clone()],
        Auth::AwsV4 {
            access_key_id,
            secret_access_key,
            session_token,
            service,
            region,
            profile_name,
        } => vec![
            access_key_id.clone(),
            secret_access_key.clone(),
            session_token.clone(),
            region.clone(),
            service.clone(),
            profile_name.clone(),
        ],
        _ => Vec::new(),
    }
}

impl Render for AuthEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::colors(cx);
        let secondary = colors.text_secondary;
        let current = Kind::of(&self.auth);
        let label = current.map_or_else(|| other_label(&self.auth), |k| k.label().to_owned());
        let this = cx.entity().downgrade();
        let inherit = self.inherit;
        let row = |label: &'static str| {
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(secondary)
                .child(label)
        };
        let fields = self.fields.iter().map(|field| {
            h_flex()
                .gap_3()
                .child(row(field.label))
                .child(div().flex_1().max_w(px(520.0)).child(field.cell.clone()))
        });
        let placement = match &self.auth {
            Auth::ApiKey { placement, .. } => Some(*placement),
            _ => None,
        };
        v_flex()
            .px_3()
            .pb_3()
            .gap_3()
            .child(
                h_flex().child(
                    Button::new("auth-kind")
                        .outline()
                        .small()
                        .accessibility_label(format!("Auth {label}"))
                        .label(label)
                        .dropdown_caret(true)
                        .dropdown_menu(move |menu, _, _| {
                            let menu = menu.accessibility_label("Auth");
                            let kinds = Kind::ALL
                                .into_iter()
                                .filter(move |k| inherit || *k != Kind::Inherit);
                            kinds.fold(menu, |menu, kind| {
                                let this = this.clone();
                                menu.item(
                                    PopupMenuItem::new(kind.label())
                                        .checked(current == Some(kind))
                                        .on_click(move |_, window, cx| {
                                            this.update(cx, |this, cx| {
                                                this.set_kind(kind, window, cx);
                                            })
                                            .ok();
                                        }),
                                )
                            })
                        }),
                ),
            )
            .children(fields)
            .when_some(placement, |d, placement| {
                d.child(
                    h_flex().gap_3().child(row("Add to")).child(
                        RadioGroup::horizontal("placement")
                            .selected_index(Some(match placement {
                                ApiKeyPlacement::Header => 0,
                                ApiKeyPlacement::Query => 1,
                            }))
                            .child(Radio::new("header").label("Headers"))
                            .child(Radio::new("query").label("Query params"))
                            .on_change(cx.listener(|this, ix: &usize, _, cx| {
                                let placement = if *ix == 1 {
                                    ApiKeyPlacement::Query
                                } else {
                                    ApiKeyPlacement::Header
                                };
                                this.set_placement(placement, cx);
                            })),
                    ),
                )
            })
            .when(current.is_none(), |d| {
                d.child(
                    div()
                        .text_color(secondary)
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(other_fields(&self.auth).into_iter().map(|(k, v)| {
                            h_flex()
                                .gap_3()
                                .child(div().w(px(120.0)).flex_none().truncate().child(k))
                                .child(v)
                        })),
                )
            })
    }
}

/// The fields of a method not edited here, secrets hidden.
fn other_fields(auth: &Auth) -> Vec<(String, String)> {
    let hide = |s: &str| {
        if s.is_empty() {
            String::new()
        } else {
            "••••••".to_owned()
        }
    };
    match auth {
        Auth::OAuth2 { fields } | Auth::Unknown { fields, .. } => fields
            .iter()
            .map(|f| {
                let name = f.name.to_ascii_lowercase();
                let secret = ["secret", "password", "token"]
                    .iter()
                    .any(|w| name.contains(w));
                let value = if secret {
                    hide(&f.value)
                } else {
                    f.value.clone()
                };
                (f.name.clone(), value)
            })
            .collect(),
        _ => Vec::new(),
    }
}
