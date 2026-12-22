//! What the secret check found in the staged changes, in the Git panel,
//! before a commit: each finding with its file and line, to unstage the
//! file, put a secret variable in the value's place, or pass over from
//! then on; then commit, or go back.

use std::sync::Arc;

use butter_core::collection::{self, Collection};
use butter_core::git::Repo;
use butter_core::local::LocalSettings;
use butter_core::secret_check::{self, Finding, Kind, Shape};
use butter_core::secrets::{MemoryStore, SecretStore};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::session::{OpenSecrets, Session};
use crate::theme;

pub enum SecretFindingsEvent {
    /// The repository changed: read its status again.
    Changed,
    /// Commit as things stand.
    Commit,
    /// Go back without committing.
    Cancel,
}

/// What the check needs, taken from the session on the UI thread to run
/// off it.
pub struct Check {
    repo: Repo,
    collection: Arc<Collection>,
    local: LocalSettings,
    open: OpenSecrets,
}

impl Check {
    pub fn new(repo: Repo, session: &Session) -> Self {
        Self {
            repo,
            collection: Arc::clone(session.collection()),
            local: session.local().clone(),
            open: session.open_secrets(),
        }
    }

    /// What the staged changes would commit that looks secret, less what
    /// was passed over. The store is only opened when some environment has
    /// secrets.
    pub fn run(self) -> Result<Vec<Finding>, String> {
        let has_secrets = self
            .collection
            .environments
            .iter()
            .any(|e| e.variables.iter().any(|v| v.secret));
        let store: Arc<dyn SecretStore> = if has_secrets {
            (self.open)()
        } else {
            Arc::new(MemoryStore::new())
        };
        let (known, problems) = secret_check::known_secrets(&self.collection.environments, &*store);
        for problem in problems {
            log::warn!("a secret's value can't be read, so it isn't looked for: {problem}");
        }
        let mut found =
            secret_check::check_staged(&self.repo, &known).map_err(|err| err.to_string())?;
        found.retain(|f| !self.local.ignores_secret(&f.key()));
        Ok(found)
    }
}

/// A finding being made a secret variable: where, and under what name.
struct Making {
    ix: usize,
    environment: String,
    name: Entity<InputState>,
}

pub struct SecretFindings {
    repo: Repo,
    session: Entity<Session>,
    findings: Vec<Finding>,
    making: Option<Making>,
    /// A fix or a new check is running.
    busy: bool,
    problem: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<SecretFindingsEvent> for SecretFindings {}

impl SecretFindings {
    pub fn new(
        repo: Repo,
        session: Entity<Session>,
        findings: Vec<Finding>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            repo,
            session,
            findings,
            making: None,
            busy: false,
            problem: None,
            focus: cx.focus_handle(),
        }
    }

    #[cfg(test)]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Runs `fix` off the UI thread, then checks again.
    fn fix(
        &mut self,
        cx: &mut Context<Self>,
        fix: impl FnOnce(&Repo, &Session) -> Box<dyn FnOnce() -> Result<(), String> + Send>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.problem = None;
        let work = fix(&self.repo, self.session.read(cx));
        let check = Check::new(self.repo.clone(), self.session.read(cx));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { work().and_then(|()| check.run()) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(found) => {
                        this.findings = found;
                        this.making = None;
                    }
                    Err(err) => this.problem = Some(err.into()),
                }
                cx.emit(SecretFindingsEvent::Changed);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Takes the finding's file out of the commit.
    pub fn unstage(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.findings.get(ix).map(|f| f.path.clone()) else {
            return;
        };
        self.fix(cx, move |repo, _| {
            let repo = repo.clone();
            Box::new(move || repo.unstage_files(&[&path]).map_err(|err| err.to_string()))
        });
    }

    /// Passes over the finding's value from now on, here and in the
    /// command line's check.
    pub fn ignore(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(key) = self.findings.get(ix).map(Finding::key) else {
            return;
        };
        let saved = self.session.update(cx, |session, cx| {
            session.change_local(|l| l.ignore_secret(&key), cx)
        });
        match saved {
            Ok(()) => {
                self.findings.retain(|f| f.key() != key);
                self.making = None;
            }
            Err(err) => self.problem = Some(err.into()),
        }
        cx.notify();
    }

    /// Puts the secret variable in place of the finding's value, when the
    /// value is one; makes the variable holding it secret, in an
    /// environment file; or asks for a name and an environment.
    pub fn make_secret(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(finding) = self.findings.get(ix).cloned() else {
            return;
        };
        if let Kind::Variable { name, .. } = &finding.kind {
            let name = name.clone();
            self.fix(cx, move |repo, _| {
                let repo = repo.clone();
                Box::new(move || {
                    secret_check::use_variable(&repo, &finding, &name).map_err(|e| e.to_string())
                })
            });
            return;
        }
        if self.in_environment(&finding) {
            self.save_secret(ix, String::new(), String::new(), cx);
            return;
        }
        let session = self.session.read(cx);
        let environment = session.environment().map(str::to_owned).or_else(|| {
            session
                .collection()
                .environments
                .first()
                .map(|e| e.name.clone())
        });
        let Some(environment) = environment else {
            return;
        };
        let suggested = suggest_name(&finding);
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
        name.update(cx, |input, cx| input.focus(window, cx));
        self.making = Some(Making {
            ix,
            environment,
            name,
        });
        cx.notify();
    }

    /// Whether the finding is in one of the collection's environment files.
    fn in_environment(&self, finding: &Finding) -> bool {
        self.repo
            .in_collection(&finding.path)
            .is_some_and(|p| collection::is_environment_file(&p))
    }

    fn save_making(&mut self, cx: &mut Context<Self>) {
        let Some(making) = &self.making else {
            return;
        };
        let name = making.name.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.save_secret(making.ix, making.environment.clone(), name, cx);
    }

    fn save_secret(
        &mut self,
        ix: usize,
        environment: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(finding) = self.findings.get(ix).cloned() else {
            return;
        };
        self.fix(cx, move |repo, session| {
            let repo = repo.clone();
            let collection = Arc::clone(session.collection());
            let open = session.open_secrets();
            Box::new(move || {
                let store = open();
                secret_check::move_to_secret(
                    &repo,
                    &collection,
                    &finding,
                    &environment,
                    &name,
                    &*store,
                )
                .map_err(|e| e.to_string())
            })
        });
    }

    fn set_environment(&mut self, name: String, cx: &mut Context<Self>) {
        if let Some(making) = &mut self.making {
            making.environment = name;
            cx.notify();
        }
    }

    /// Where a finding is, as the list shows it: relative to the
    /// collection when it is in it.
    fn place(&self, finding: &Finding) -> String {
        let path = self.repo.in_collection(&finding.path).map_or_else(
            || finding.path.clone(),
            |p| p.to_string_lossy().into_owned(),
        );
        if finding.line == 0 {
            path
        } else {
            format!("{path}:{}", finding.line)
        }
    }

    fn render_finding(
        &self,
        ix: usize,
        finding: &Finding,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let fix_label = match &finding.kind {
            Kind::Variable { name, .. } => Some(format!("Use {{{{{name}}}}}")),
            Kind::LocalFile => None,
            Kind::Credential(_) if self.in_environment(finding) => Some("Make secret".to_owned()),
            Kind::Credential(_) => Some("Make secret…".to_owned()),
        };
        let no_environment = self.session.read(cx).collection().environments.is_empty()
            && matches!(finding.kind, Kind::Credential(_))
            && !self.in_environment(finding);
        let making = self.making.as_ref().filter(|m| m.ix == ix);
        let busy = self.busy;
        v_flex()
            .id(("finding", ix))
            .px_3()
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .child(div().font_semibold().child(self.place(finding)))
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_sm()
                            .text_color(muted)
                            .child(finding.masked()),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(capitalized(&finding.kind.describe())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .pt_1()
                    .child(
                        Button::new(("unstage", ix))
                            .debug_selector(move || format!("finding-unstage-{ix}"))
                            .small()
                            .outline()
                            .label("Unstage file")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.unstage(ix, cx);
                            })),
                    )
                    .when_some(fix_label, |d, label| {
                        d.child(
                            Button::new(("secret", ix))
                                .debug_selector(move || format!("finding-secret-{ix}"))
                                .small()
                                .outline()
                                .label(label)
                                .disabled(busy || no_environment || making.is_some())
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.make_secret(ix, window, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new(("ignore", ix))
                            .debug_selector(move || format!("finding-ignore-{ix}"))
                            .small()
                            .ghost()
                            .label("Ignore")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ignore(ix, cx);
                            })),
                    ),
            )
            .when_some(making, |d, making| d.child(self.render_making(making, cx)))
    }

    fn render_making(&self, making: &Making, cx: &mut Context<Self>) -> impl IntoElement {
        let environments: Vec<String> = self
            .session
            .read(cx)
            .collection()
            .environments
            .iter()
            .map(|e| e.name.clone())
            .collect();
        let current = making.environment.clone();
        let this = cx.entity().downgrade();
        h_flex()
            .gap_2()
            .pt_1()
            .child(
                Button::new("making-environment")
                    .small()
                    .outline()
                    .label(current.clone())
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        environments.iter().fold(menu, |menu, name| {
                            let (this, name) = (this.clone(), name.clone());
                            menu.item(
                                PopupMenuItem::new(name.clone())
                                    .checked(name == current)
                                    .on_click(move |_, _, cx| {
                                        let name = name.clone();
                                        this.update(cx, |this, cx| this.set_environment(name, cx))
                                            .ok();
                                    }),
                            )
                        })
                    }),
            )
            .child(div().w(px(220.0)).child(Input::new(&making.name).small()))
            .child(
                Button::new("making-save")
                    .debug_selector(|| "finding-secret-save".to_owned())
                    .small()
                    .primary()
                    .label("Make secret")
                    .loading(self.busy)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_making(cx))),
            )
            .child(
                Button::new("making-cancel")
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.making = None;
                        cx.notify();
                    })),
            )
    }
}

/// A variable name for a finding's value, to start from.
fn suggest_name(finding: &Finding) -> &'static str {
    match finding.kind {
        Kind::Credential(shape) => match shape {
            Shape::AwsKey => "awsAccessKey",
            Shape::GitHubToken => "githubToken",
            Shape::GitLabToken => "gitlabToken",
            Shape::SlackToken => "slackToken",
            Shape::StripeKey => "stripeKey",
            Shape::GoogleApiKey | Shape::ApiKey => "apiKey",
            Shape::GoogleToken | Shape::Jwt | Shape::Bearer => "token",
            Shape::PrivateKey => "privateKey",
            Shape::Basic => "basicCredentials",
            Shape::UrlPassword => "password",
        },
        _ => "secret",
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

impl Focusable for SecretFindings {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SecretFindings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let error = theme::colors(cx).status_client_error;
        let count = self.findings.len();
        let title = match count {
            0 => "Nothing left that looks secret".to_owned(),
            1 => "1 possible secret in the staged changes".to_owned(),
            n => format!("{n} possible secrets in the staged changes"),
        };
        let rows: Vec<_> = self
            .findings
            .clone()
            .iter()
            .enumerate()
            .map(|(ix, f)| self.render_finding(ix, f, cx).into_any_element())
            .collect();
        let busy = self.busy;
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .h(px(36.0))
                    .border_b_1()
                    .border_color(border)
                    .font_semibold()
                    .child(title),
            )
            .child(
                v_flex()
                    .id("findings")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .when(count == 0, |d| {
                        d.child(div().p_3().text_color(muted).child("Ready to commit."))
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .border_t_1()
                    .border_color(border)
                    .when_some(self.problem.clone(), |d, problem| {
                        d.child(div().text_sm().text_color(error).child(problem))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("findings-cancel")
                            .debug_selector(|| "findings-cancel".to_owned())
                            .outline()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(SecretFindingsEvent::Cancel);
                            })),
                    )
                    .child(
                        Button::new("findings-commit")
                            .debug_selector(|| "findings-commit".to_owned())
                            .when(count == 0, ButtonVariants::primary)
                            .when(count > 0, |b| b.with_variant(ButtonVariant::Danger))
                            .label(if count == 0 {
                                "Commit"
                            } else {
                                "Commit anyway"
                            })
                            .disabled(busy)
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                cx.emit(SecretFindingsEvent::Commit);
                            })),
                    ),
            )
    }
}
