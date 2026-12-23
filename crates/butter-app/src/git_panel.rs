//! The Git panel, in a tab of its own: the collection's changes, staged and
//! not, each file's diff with its hunks to stage, unstage or discard, the
//! commit message, fetching, pulling and pushing with their progress,
//! conflicts to resolve, and every command Butter ran.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use butter_core::collection::Collection;
use butter_core::git::diff::LineKind;
use butter_core::git::log::Outcome;
use butter_core::git::{
    Change, ChangeKind, FileDiff, GitError, Operation, Remote, Repo, Status, askpass,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontFeatures, Hsla, InteractiveElement as _, IntoElement,
    ListHorizontalSizingBehavior, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, px, uniform_list,
};
use gpui_component::button::{ButtonVariant, ButtonVariants as _};
use gpui_component::input::{Input, InputState, Textarea, TextareaState};
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};

use crate::actions::CommitChanges;
use crate::conflict_view::{ConflictView, ConflictViewEvent};
use crate::diff_view::{self, Row};
use crate::secret_findings::{Check, SecretFindings, SecretFindingsEvent};
use crate::session::Session;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// Where the panel's tab sits among the collection's files.
pub const TAB_PATH: &str = ".butter/git-panel";

/// The key context of the panel, for its own shortcuts.
pub const CONTEXT: &str = crate::actions::GIT_PANEL;

pub enum GitPanelEvent {
    /// The repository changed: read its status again.
    Changed,
    /// Open this request.
    Open(PathBuf),
}

/// A file chosen in the list: its staged changes, or the others.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    path: PathBuf,
    staged: bool,
}

struct DiffState {
    diff: FileDiff,
    rows: Vec<Row>,
    staged: bool,
    /// New and unknown to Git: staged whole, not by hunk.
    untracked: bool,
}

enum Detail {
    None,
    Loading,
    Diff(DiffState),
    Failed(String),
    Conflict {
        view: Entity<ConflictView>,
        _subscription: Subscription,
    },
}

/// A fetch, pull or push while it runs.
struct Running {
    what: Remote,
    progress: String,
    stop: Arc<AtomicBool>,
}

struct Notice {
    text: SharedString,
    error: bool,
}

/// A question Git asks, and where its answer goes.
type Question = (String, std::sync::mpsc::SyncSender<Option<String>>);

pub struct GitPanel {
    repo: Repo,
    /// Where the secret check finds the collection's secrets and the
    /// findings to pass over.
    session: Entity<Session>,
    /// What the secret check found before a commit, shown in place of the
    /// diff until the commit is made or given up.
    findings: Option<(Entity<SecretFindings>, Subscription)>,
    status: Arc<Status>,
    /// Request names by file, so the list can say "List orders".
    names: HashMap<PathBuf, String>,
    selected: Option<Selection>,
    detail: Detail,
    /// Counts detail loads, so a slow one that ends after a newer one is
    /// dropped.
    detail_generation: u64,
    message: Entity<TextareaState>,
    amend: bool,
    /// What was typed before amending put the last message in.
    typed: Option<String>,
    /// A local change (staging, committing) is running.
    busy: bool,
    running: Option<Running>,
    notice: Option<Notice>,
    showing_log: bool,
    /// Answers Git's questions while a fetch, pull or push runs.
    askpass: Option<askpass::Server>,
    questions: Task<()>,
    diff_scroll: UniformListScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<GitPanelEvent> for GitPanel {}

impl GitPanel {
    pub fn new(
        repo: Repo,
        status: Arc<Status>,
        session: Entity<Session>,
        collection: &Collection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Commit message")
        });
        let mut this = Self {
            repo,
            session,
            findings: None,
            status: Arc::new(Status::default()),
            names: names(collection),
            selected: None,
            detail: Detail::None,
            detail_generation: 0,
            message,
            amend: false,
            typed: None,
            busy: false,
            running: None,
            notice: None,
            showing_log: false,
            askpass: None,
            questions: Task::ready(()),
            diff_scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        this.set_status(status, window, cx);
        this
    }

    pub fn set_collection(&mut self, collection: &Collection, cx: &mut Context<Self>) {
        self.names = names(collection);
        cx.notify();
    }

    /// Shows the status just read, keeping the file chosen if it is still
    /// changed, or choosing the first one.
    pub fn set_status(&mut self, status: Arc<Status>, window: &mut Window, cx: &mut Context<Self>) {
        let merge = status.operation == Some(Operation::Merge);
        if merge
            && self.message_text(cx).is_empty()
            && let Some(message) = self.repo.merge_message()
        {
            self.message
                .update(cx, |m, cx| m.set_value(message, window, cx));
        }
        self.status = status;
        let still_there = self.selected.as_ref().filter(|s| {
            self.status.changes.iter().any(|c| {
                c.path == s.path
                    && if s.staged {
                        c.staged.is_some()
                    } else {
                        c.unstaged.is_some() || c.conflict.is_some()
                    }
            })
        });
        let selection = still_there.cloned().or_else(|| {
            let first = self.sections().into_iter().flat_map(|(_, s, c)| {
                c.into_iter().map(move |c| Selection {
                    path: c.path.clone(),
                    staged: s == Section::Staged,
                })
            });
            first.into_iter().next()
        });
        self.select(selection, window, cx);
    }

    fn message_text(&self, cx: &App) -> String {
        self.message.read(cx).value().trim().to_owned()
    }

    /// The changes in each section of the list: conflicts, staged, and the
    /// others.
    fn sections(&self) -> Vec<(&'static str, Section, Vec<&Change>)> {
        let changes = &self.status.changes;
        let mut sections = vec![
            (
                "Conflicts",
                Section::Conflicts,
                changes
                    .iter()
                    .filter(|c| c.conflict.is_some())
                    .collect::<Vec<_>>(),
            ),
            (
                "Staged",
                Section::Staged,
                changes.iter().filter(|c| c.staged.is_some()).collect(),
            ),
            (
                "Changes",
                Section::Changes,
                changes
                    .iter()
                    .filter(|c| c.conflict.is_none() && c.unstaged.is_some())
                    .collect(),
            ),
        ];
        sections.retain(|(_, _, c)| !c.is_empty());
        sections
    }

    fn change(&self, path: &Path) -> Option<&Change> {
        self.status.changes.iter().find(|c| c.path == path)
    }

    /// Shows the changes of the file chosen: its diff, or its conflict.
    fn select(
        &mut self,
        selection: Option<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self.selected == selection;
        self.selected.clone_from(&selection);
        self.detail_generation += 1;
        let Some(selection) = selection else {
            self.detail = Detail::None;
            cx.notify();
            return;
        };
        let Some(change) = self.change(&selection.path).cloned() else {
            self.detail = Detail::None;
            cx.notify();
            return;
        };
        if let Some(conflict) = change.conflict {
            if same
                && matches!(&self.detail, Detail::Conflict { view, .. } if view.read(cx).path() == change.path)
            {
                return;
            }
            let repo = self.repo.clone();
            let operation = self.status.operation;
            let view = cx.new(|cx| {
                ConflictView::new(repo, change.path.clone(), conflict, operation, window, cx)
            });
            let subscription =
                cx.subscribe_in(&view, window, |this, _, event, _, cx| match event {
                    ConflictViewEvent::Resolved => cx.emit(GitPanelEvent::Changed),
                    ConflictViewEvent::Failed(message) => this.fail(message.clone(), cx),
                });
            self.detail = Detail::Conflict {
                view,
                _subscription: subscription,
            };
            cx.notify();
            return;
        }
        if !same {
            self.detail = Detail::Loading;
        }
        let generation = self.detail_generation;
        let repo = self.repo.clone();
        let staged = selection.staged;
        cx.spawn_in(window, async move |this, cx| {
            let untracked = !staged && change.unstaged == Some(ChangeKind::Untracked);
            let diff = cx
                .background_spawn(async move { repo.diff(&change, staged) })
                .await;
            this.update(cx, |this, cx| {
                if this.detail_generation != generation {
                    return;
                }
                this.detail = match diff {
                    Ok(diff) => Detail::Diff(DiffState {
                        rows: diff_view::rows(&diff),
                        diff,
                        staged,
                        untracked,
                    }),
                    Err(err) => Detail::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.notice = Some(Notice {
            text: message.into(),
            error: true,
        });
        cx.notify();
    }

    /// Runs a local change off the UI thread; says what went wrong, if
    /// anything, and has the status read again.
    fn run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&Repo) -> Result<Option<String>, GitError> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.notice = None;
        cx.notify();
        let repo = self.repo.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { change(&repo) }).await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(said) => {
                        this.notice = said.map(|text| Notice {
                            text: text.into(),
                            error: false,
                        });
                        then(this, window, cx);
                    }
                    Err(err) => this.fail(err.to_string(), cx),
                }
                cx.emit(GitPanelEvent::Changed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn stage(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            window,
            cx,
            move |repo| repo.stage(&[&path]).map(|()| None),
            |_, _, _| {},
        );
    }

    pub fn unstage(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.change(&path).and_then(|c| c.from.clone());
        self.run(
            window,
            cx,
            move |repo| {
                let mut paths = vec![path.as_path()];
                paths.extend(from.as_deref());
                repo.unstage(&paths).map(|()| None)
            },
            |_, _, _| {},
        );
    }

    pub fn stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            window,
            cx,
            |repo| repo.stage_all().map(|()| None),
            |_, _, _| {},
        );
    }

    pub fn unstage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            window,
            cx,
            |repo| repo.unstage_all().map(|()| None),
            |_, _, _| {},
        );
    }

    /// Asks before throwing a file's changes away.
    pub fn discard(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(change) = self.change(path).cloned() else {
            return;
        };
        let name = self.display_name(path);
        let title = if change.unstaged == Some(ChangeKind::Untracked) {
            format!("Delete “{name}”? It was never committed.")
        } else {
            format!("Throw away the changes to “{name}”?")
        };
        Self::confirm(title, "Discard", window, cx, move |this, window, cx| {
            let change = change.clone();
            this.run(
                window,
                cx,
                move |repo| repo.discard(&change).map(|()| None),
                |_, _, _| {},
            );
        });
    }

    /// Stages, unstages or discards hunk `ix` of the diff shown.
    pub fn hunk(&mut self, ix: usize, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Detail::Diff(state) = &self.detail else {
            return;
        };
        let Some(patch) = state.diff.patch(ix) else {
            return;
        };
        let staged = state.staged;
        if discard {
            Self::confirm(
                "Throw away this change?".to_owned(),
                "Discard",
                window,
                cx,
                move |this, window, cx| {
                    let patch = patch.clone();
                    this.run(
                        window,
                        cx,
                        move |repo| repo.apply(&patch, false, true).map(|()| None),
                        |_, _, _| {},
                    );
                },
            );
        } else {
            // Staged hunks come back out; the others go in.
            self.run(
                window,
                cx,
                move |repo| repo.apply(&patch, true, staged).map(|()| None),
                |_, _, _| {},
            );
        }
    }

    fn confirm(
        title: String,
        ok: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let this = cx.entity().downgrade();
        let then = std::rc::Rc::new(then);
        ui::open_alert_dialog(window, cx, move |alert, _, _| {
            let this = this.clone();
            let then = then.clone();
            alert
                .title(title.clone())
                .show_cancel(true)
                .ok_text(ok)
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let then = then.clone();
                    this.update(cx, |this, cx| then(this, window, cx)).ok();
                    true
                })
        });
    }

    pub fn set_amend(&mut self, amend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.amend == amend {
            return;
        }
        self.amend = amend;
        if amend {
            self.typed = Some(self.message.read(cx).value().to_string());
            if let Ok(last) = self.repo.last_message() {
                self.message
                    .update(cx, |m, cx| m.set_value(last, window, cx));
            }
        } else if let Some(typed) = self.typed.take() {
            self.message
                .update(cx, |m, cx| m.set_value(typed, window, cx));
        }
        cx.notify();
    }

    fn can_commit(&self, cx: &App) -> bool {
        let conflicts = self.status.changes.iter().any(|c| c.conflict.is_some());
        !self.busy
            && !conflicts
            && !self.message_text(cx).is_empty()
            && (self.amend
                || self.status.has_staged()
                || self.status.operation == Some(Operation::Merge))
    }

    /// Commits what is staged with the message typed, once the secret
    /// check finds nothing in it; what it finds is shown first.
    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_commit(cx) {
            return;
        }
        self.busy = true;
        self.notice = None;
        cx.notify();
        let check = Check::new(self.repo.clone(), self.session.read(cx));
        cx.spawn_in(window, async move |this, cx| {
            let found = cx.background_spawn(async move { check.run() }).await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match found {
                    Ok(found) if found.is_empty() => this.commit_now(window, cx),
                    Ok(found) => this.show_findings(found, window, cx),
                    Err(err) => this.fail(format!("The secret check failed: {err}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_findings(
        &mut self,
        found: Vec<butter_core::secret_check::Finding>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (repo, session) = (self.repo.clone(), self.session.clone());
        let view = cx.new(|cx| SecretFindings::new(repo, session, found, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, event, window, cx| {
            match event {
                SecretFindingsEvent::Changed => cx.emit(GitPanelEvent::Changed),
                SecretFindingsEvent::Commit => {
                    this.findings = None;
                    this.commit_now(window, cx);
                }
                SecretFindingsEvent::Cancel => this.findings = None,
            }
            cx.notify();
        });
        self.showing_log = false;
        self.findings = Some((view, subscription));
    }

    /// Commits what is staged, without checking it.
    fn commit_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.message.read(cx).value().to_string();
        let amend = self.amend;
        self.run(
            window,
            cx,
            move |repo| repo.commit(&message, amend).map(Some),
            |this, window, cx| {
                this.amend = false;
                this.typed = None;
                this.message.update(cx, |m, cx| m.set_value("", window, cx));
            },
        );
    }

    /// What the secret check found, while it is shown.
    #[cfg(test)]
    pub fn findings(&self) -> Option<Entity<SecretFindings>> {
        self.findings.as_ref().map(|(view, _)| view.clone())
    }

    fn on_commit(&mut self, _: &CommitChanges, window: &mut Window, cx: &mut Context<Self>) {
        self.commit(window, cx);
    }

    /// Gives up the merge or rebase, after asking.
    pub fn abort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.status.operation else {
            return;
        };
        let title = format!(
            "Stop {} and put everything back as it was?",
            operation.label().to_lowercase()
        );
        Self::confirm(title, "Abort", window, cx, move |this, window, cx| {
            this.run(
                window,
                cx,
                move |repo| repo.abort(operation).map(|()| None),
                |_, _, _| {},
            );
        });
    }

    /// Goes on with a rebase, cherry-pick or revert once resolved.
    pub fn go_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(operation) = self.status.operation else {
            return;
        };
        self.run(
            window,
            cx,
            move |repo| repo.go_on(operation).map(Some),
            |_, _, _| {},
        );
    }

    /// Fetches, pulls or pushes, showing its progress until it ends or is
    /// stopped. Passwords Git asks for are asked in a dialog.
    pub fn remote(&mut self, what: Remote, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let env = self.askpass_env(window, cx);
        let stop = Arc::new(AtomicBool::new(false));
        self.running = Some(Running {
            what,
            progress: String::new(),
            stop: Arc::clone(&stop),
        });
        self.notice = None;
        cx.notify();
        let (tx, rx) = async_channel::unbounded::<String>();
        let repo = self.repo.clone();
        let work = cx.background_spawn(async move {
            let progress = move |line: &str| {
                let _ = tx.try_send(line.to_owned());
            };
            repo.remote(what, &env, &stop, &progress)
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(line) = rx.recv().await {
                let updated = this.update(cx, |this, cx| {
                    if let Some(running) = &mut this.running {
                        running.progress = line;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    return;
                }
            }
            let result = work.await;
            this.update_in(cx, |this, _, cx| {
                this.running = None;
                this.notice = Some(match result {
                    Ok(said) => Notice {
                        text: said.into(),
                        error: false,
                    },
                    Err(GitError::Stopped) => Notice {
                        text: format!("{} stopped.", what.label()).into(),
                        error: false,
                    },
                    Err(err) => Notice {
                        text: err.to_string().into(),
                        error: true,
                    },
                });
                cx.emit(GitPanelEvent::Changed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            running.stop.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// The variables that send Git's questions here, starting the server
    /// that answers them the first time.
    fn askpass_env(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let Ok(helper) = std::env::current_exe() else {
            return Vec::new();
        };
        if self.askpass.is_none() {
            let (tx, rx) = async_channel::unbounded::<Question>();
            let server = askpass::Server::start(move |question| {
                let (reply, answer) = std::sync::mpsc::sync_channel(1);
                tx.send_blocking((question.to_owned(), reply)).ok()?;
                answer.recv().ok().flatten()
            });
            match server {
                Ok(server) => {
                    self.askpass = Some(server);
                    self.questions = cx.spawn_in(window, async move |this, cx| {
                        while let Ok((question, reply)) = rx.recv().await {
                            let asked = this.update_in(cx, |_, window, cx| {
                                Self::ask(&question, reply, window, cx);
                            });
                            if asked.is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(err) => log::warn!("can't answer git's questions: {err}"),
            }
        }
        self.askpass
            .as_ref()
            .map_or_default(|server| server.env(&helper))
    }

    /// Asks the person what Git wants to know, such as a password. The
    /// answer goes to Git and nowhere else; closing the dialog declines.
    pub fn ask(
        question: &str,
        reply: std::sync::mpsc::SyncSender<Option<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let secret = !question.trim_start().starts_with("Username");
        let input = cx.new(|cx| InputState::new(window, cx).masked(secret));
        let reply = std::rc::Rc::new(Reply(Some(reply)));
        let focus = input.read(cx).focus_handle(cx);
        let title: SharedString = question.trim().trim_end_matches(':').to_owned().into();
        ui::open_dialog(window, cx, move |dialog, _, _| {
            let answer = input.clone();
            let ok = reply.clone();
            let cancel = reply.clone();
            dialog
                .title("Git asks")
                .w(px(440.0))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_sm().child(title.clone()))
                        .child(Input::new(&input)),
                )
                .footer(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap_2()
                        .child(
                            ui::button("askpass-cancel")
                                .label("Cancel")
                                .debug_selector(|| "askpass-cancel".to_owned())
                                .on_click(move |_, window, cx| {
                                    cancel.send(None);
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            ui::button("askpass-ok")
                                .primary()
                                .label("OK")
                                .debug_selector(|| "askpass-ok".to_owned())
                                .on_click(move |_, window, cx| {
                                    ok.send(Some(answer.read(cx).value().to_string()));
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
        window.focus(&focus, cx);
    }

    pub fn toggle_log(&mut self, cx: &mut Context<Self>) {
        self.showing_log = !self.showing_log;
        cx.notify();
    }

    /// A request's name, or a file's.
    fn display_name(&self, path: &Path) -> String {
        self.names.get(path).cloned().unwrap_or_else(|| {
            path.file_name()
                .map_or_default(|n| n.to_string_lossy().into_owned())
        })
    }

    #[cfg(test)]
    pub fn shown_diff(&self) -> Option<(&FileDiff, bool)> {
        match &self.detail {
            Detail::Diff(state) => Some((&state.diff, state.staged)),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn conflict(&self) -> Option<Entity<ConflictView>> {
        match &self.detail {
            Detail::Conflict { view, .. } => Some(view.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn notice(&self) -> Option<(&str, bool)> {
        self.notice.as_ref().map(|n| (n.text.as_ref(), n.error))
    }

    #[cfg(test)]
    pub fn message(&self) -> Entity<TextareaState> {
        self.message.clone()
    }

    /// The commands run, oldest first.
    #[cfg(test)]
    pub fn logged(&self) -> Vec<String> {
        self.repo
            .log()
            .entries()
            .into_iter()
            .map(|e| e.command)
            .collect()
    }

    // ----- Rendering -----

    #[allow(
        clippy::too_many_lines,
        reason = "the toolbar's parts, in the order shown"
    )]
    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let status = &self.status;
        let busy = self.busy;
        let bar = h_flex()
            .h(px(40.0))
            .flex_none()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Icon::empty()
                    .path("icons/git-branch.svg")
                    .small()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_sm()
                    .font_medium()
                    .max_w(px(260.0))
                    .truncate()
                    .child(status.branch.to_string()),
            )
            .when_some(status.upstream.clone(), |d, upstream| {
                d.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(colors.text_secondary)
                        .truncate()
                        .child(upstream),
                )
            })
            .when(status.ahead > 0 || status.behind > 0, |d| {
                d.child(
                    h_flex()
                        .gap_1p5()
                        .text_size(px(12.0))
                        .text_color(colors.text_secondary)
                        .when(status.ahead > 0, |d| d.child(format!("↑{}", status.ahead)))
                        .when(status.behind > 0, |d| {
                            d.child(format!("↓{}", status.behind))
                        }),
                )
            })
            .child(div().flex_1());
        let bar = if let Some(running) = &self.running {
            bar.child(
                div()
                    .min_w_0()
                    .max_w(px(360.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(colors.text_secondary)
                    .font_family("JetBrains Mono")
                    .child(if running.progress.is_empty() {
                        format!("{}…", running.what.doing())
                    } else {
                        running.progress.clone()
                    }),
            )
            .child(
                ui::button("git-stop")
                    .small()
                    .outline()
                    .label("Stop")
                    .inactive(running.stop.load(Ordering::Relaxed))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.stop(cx))),
            )
        } else {
            let button = |id: &'static str, what: Remote, icon: &'static str| {
                ui::button(id)
                    .small()
                    .ghost()
                    .icon(Icon::empty().path(icon))
                    .label(what.label())
                    .inactive(busy)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.remote(what, window, cx);
                    }))
            };
            bar.child(button("git-fetch", Remote::Fetch, "icons/refresh-cw.svg"))
                .child(button("git-pull", Remote::Pull, "icons/download.svg"))
                .child(button("git-push", Remote::Push, "icons/upload.svg"))
        };
        bar.child(
            ui::button("git-log")
                .small()
                .ghost()
                .when(self.showing_log, |b| {
                    b.with_variant(ButtonVariant::Secondary)
                })
                .label("Commands")
                .tooltip("Every git command Butter ran")
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_log(cx))),
        )
    }

    fn render_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let mut banners = Vec::new();
        if let Some(operation) = self.status.operation {
            let conflicts = self
                .status
                .changes
                .iter()
                .filter(|c| c.conflict.is_some())
                .count();
            let text = if conflicts > 0 {
                format!(
                    "{} · {}",
                    operation.label(),
                    crate::workspace::plural(conflicts, "conflict", "conflicts")
                )
            } else {
                operation.label().to_owned()
            };
            banners.push(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .bg(theme.warning.opacity(0.15))
                    .text_sm()
                    .child(div().flex_1().child(text))
                    .when(operation != Operation::Merge, |d| {
                        d.child(
                            ui::button("git-continue")
                                .small()
                                .outline()
                                .label("Continue")
                                .inactive(self.busy || conflicts > 0)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.go_on(window, cx);
                                })),
                        )
                    })
                    .child(
                        ui::button("git-abort")
                            .small()
                            .outline()
                            .label("Abort")
                            .inactive(self.busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.abort(window, cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(notice) = &self.notice {
            let color = if notice.error {
                colors.status_client_error
            } else {
                colors.text_secondary
            };
            banners.push(
                h_flex()
                    .id("git-notice")
                    .role(gpui::Role::Status)
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .items_start()
                    .when(notice.error, |d| {
                        d.bg(colors.status_client_error.opacity(0.1))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(color)
                            .whitespace_normal()
                            .child(notice.text.clone()),
                    )
                    .child(
                        ui::button("git-notice-close")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Close)
                            .tooltip("Dismiss")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.notice = None;
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        banners
    }

    fn render_commit_box(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let can_commit = self.can_commit(cx);
        let elsewhere = self.status.staged_elsewhere;
        v_flex()
            .p_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Textarea::new(&self.message))
            .when(elsewhere > 0, |d| {
                d.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.warning)
                        .child(format!(
                            "Also commits {} staged outside the collection.",
                            crate::workspace::plural(elsewhere, "file", "files")
                        )),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        ui::checkbox("git-amend")
                            .label("Amend")
                            .checked(self.amend)
                            .inactive(self.status.unborn || self.busy)
                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                this.set_amend(*on, window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::button("git-commit")
                            .primary()
                            .small()
                            .label(if self.amend { "Amend commit" } else { "Commit" })
                            .loading(self.busy)
                            .inactive(!can_commit)
                            .tooltip_with_action("Commit", &CommitChanges, Some(CONTEXT))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.commit(window, cx);
                            })),
                    ),
            )
            .text_color(colors.text_secondary)
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let secondary = theme::colors(cx).text_secondary;
        let busy = self.busy;
        let sections = self.sections();
        let mut list = v_flex()
            .id("git-changes")
            .role(gpui::Role::List)
            .aria_label("Changes")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py_1();
        if sections.is_empty() {
            list = list.child(div().p_3().text_sm().text_color(muted).child("No changes"));
        }
        for (label, section, changes) in sections {
            let action = match section {
                Section::Staged => Some(("git-unstage-all", "Unstage all", false)),
                Section::Changes => Some(("git-stage-all", "Stage all", true)),
                Section::Conflicts => None,
            };
            list = list.child(
                h_flex()
                    .h(px(26.0))
                    .px_3()
                    .gap_2()
                    .text_size(px(11.5))
                    .font_semibold()
                    .text_color(secondary)
                    .child(label.to_uppercase())
                    .child(div().text_color(muted).child(changes.len().to_string()))
                    .child(div().flex_1())
                    .when_some(action, |d, (id, label, stage)| {
                        d.child(
                            ui::button(id)
                                .xsmall()
                                .ghost()
                                .label(label)
                                .inactive(busy)
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    if stage {
                                        this.stage_all(window, cx);
                                    } else {
                                        this.unstage_all(window, cx);
                                    }
                                })),
                        )
                    }),
            );
            for change in changes {
                list = list.child(self.render_change(change, section, cx));
            }
        }
        list
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one row: mark, name, folder, buttons"
    )]
    fn render_change(
        &self,
        change: &Change,
        section: Section,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let staged = section == Section::Staged;
        let selected = self
            .selected
            .as_ref()
            .is_some_and(|s| s.path == change.path && s.staged == staged);
        let (letter, color, word) = if section == Section::Conflicts {
            ("C", colors.status_client_error, "conflicted")
        } else {
            let kind = if staged {
                change.staged
            } else {
                change.unstaged
            };
            let kind = kind.unwrap_or(ChangeKind::Modified);
            (
                kind.letter(),
                kind_color(kind, theme.warning, colors),
                kind.as_str(),
            )
        };
        let path = change.path.clone();
        let name = self.display_name(&path);
        let folder = path
            .parent()
            .map_or_default(|p| p.to_string_lossy().into_owned());
        let id: SharedString = format!("change-{}-{}", u8::from(staged), path.display()).into();
        let group: SharedString = format!("{id}-group").into();
        let busy = self.busy;
        let icon_button = |id: &'static str, icon: Icon, tooltip: &'static str| {
            ui::button(id)
                .xsmall()
                .ghost()
                .icon(icon)
                .tooltip(tooltip)
                .inactive(busy)
        };
        let actions = match section {
            Section::Staged => vec![
                icon_button("unstage", Icon::new(IconName::Minus), "Unstage").on_click(
                    cx.listener({
                        let path = path.clone();
                        move |this, _: &ClickEvent, window, cx| {
                            this.unstage(path.clone(), window, cx);
                        }
                    }),
                ),
            ],
            Section::Changes => vec![
                icon_button(
                    "discard",
                    Icon::empty().path("icons/rotate-ccw.svg"),
                    "Discard changes",
                )
                .on_click(cx.listener({
                    let path = path.clone();
                    move |this, _: &ClickEvent, window, cx| this.discard(&path, window, cx)
                })),
                icon_button("stage", Icon::new(IconName::Plus), "Stage").on_click(cx.listener({
                    let path = path.clone();
                    move |this, _: &ClickEvent, window, cx| this.stage(path.clone(), window, cx)
                })),
            ],
            Section::Conflicts => Vec::new(),
        };
        let is_request = self.names.contains_key(&path);
        h_flex()
            .id(id)
            .cursor_pointer()
            .group(group.clone())
            .role(gpui::Role::ListItem)
            .aria_label(SharedString::from(name.clone()))
            .aria_description(SharedString::from(format!("{word}, {}", path.display())))
            .aria_selected(selected)
            .h(px(28.0))
            .mx_1()
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .when(selected, |d| d.bg(colors.selected))
            .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
            .child(
                div()
                    .w(px(12.0))
                    .flex_none()
                    .font_family("JetBrains Mono")
                    .font_bold()
                    .text_size(px(11.0))
                    .text_color(color)
                    .child(letter),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .truncate()
                            .text_sm()
                            .text_color(if selected {
                                theme.foreground
                            } else {
                                colors.text_secondary
                            })
                            .child(name),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(folder),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .invisible()
                    .group_hover(group, gpui::Styled::visible)
                    .when(selected, gpui::Styled::visible)
                    .children(actions),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() > 1 && is_request {
                    cx.emit(GitPanelEvent::Open(path.clone()));
                    return;
                }
                this.findings = None;
                this.select(
                    Some(Selection {
                        path: path.clone(),
                        staged,
                    }),
                    window,
                    cx,
                );
            }))
            .into_any_element()
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let centered = |text: String| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        match &self.detail {
            Detail::None => centered(String::new()),
            Detail::Loading => div().into_any_element(),
            Detail::Failed(err) => centered(format!("The changes can't be read: {err}")),
            Detail::Conflict { view, .. } => view.clone().into_any_element(),
            Detail::Diff(state) if state.diff.binary => {
                centered("A binary file changed.".to_owned())
            }
            Detail::Diff(state) if state.diff.is_empty() => centered("No changes".to_owned()),
            Detail::Diff(state) => {
                let count = state.rows.len();
                // Long lines scroll sideways, measured by the longest.
                let widest = state
                    .rows
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, row)| match row {
                        Row::Hunk(_) => 0,
                        Row::Line(h, l) => state.diff.hunks[*h].lines[*l].text.len(),
                    })
                    .map(|(ix, _)| ix);
                uniform_list("git-diff", count, cx.processor(Self::render_diff_rows))
                    .with_width_from_item(widest)
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .size_full()
                    .font_features(FontFeatures::disable_ligatures())
                    .into_any_element()
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "hunk headers and lines, side by side"
    )]
    fn render_diff_rows(
        &mut self,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Detail::Diff(state) = &self.detail else {
            return Vec::new();
        };
        let path = self.selected.as_ref().map_or_default(|s| s.path.clone());
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let muted = theme.muted_foreground;
        let mut rows = Vec::new();
        for ix in range {
            let Some(row) = state.rows.get(ix) else {
                continue;
            };
            let row = match *row {
                Row::Hunk(h) => {
                    let hunk = &state.diff.hunks[h];
                    let staged = state.staged;
                    h_flex()
                        .id(("hunk", h))
                        .min_w_full()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .gap_2()
                        .bg(colors.raised)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family("JetBrains Mono")
                                .text_size(px(11.5))
                                .text_color(muted)
                                .child(hunk.header.clone()),
                        )
                        .when(!state.untracked, |d| {
                            d.when(!staged, |d| {
                                d.child(
                                    ui::button(("discard-hunk", h))
                                        .xsmall()
                                        .h(px(HUNK_BUTTON_HEIGHT))
                                        .ghost()
                                        .label("Discard")
                                        .inactive(self.busy)
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                this.hunk(h, true, window, cx);
                                            },
                                        )),
                                )
                            })
                            .child(
                                ui::button(("stage-hunk", h))
                                    .xsmall()
                                    .h(px(HUNK_BUTTON_HEIGHT))
                                    .outline()
                                    .label(if staged { "Unstage hunk" } else { "Stage hunk" })
                                    .inactive(self.busy)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.hunk(h, false, window, cx);
                                        },
                                    )),
                            )
                        })
                        .into_any_element()
                }
                Row::Line(h, l) => {
                    let line = &state.diff.hunks[h].lines[l];
                    let tint = match line.kind {
                        LineKind::Context => None,
                        kind => Some(diff_view::change_color(kind, cx).opacity(0.12)),
                    };
                    let sign = match line.kind {
                        LineKind::Added => "+",
                        LineKind::Removed => "−",
                        LineKind::Context => "",
                    };
                    let number = |n: Option<u32>| {
                        div()
                            .w(px(40.0))
                            .flex_none()
                            .text_right()
                            .pr_2()
                            .text_color(muted)
                            .child(n.map_or_default(|n| n.to_string()))
                    };
                    h_flex()
                        .min_w_full()
                        .pr_4()
                        .h(px(ROW_HEIGHT))
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .whitespace_nowrap()
                        .when_some(tint, gpui::Styled::bg)
                        .child(number(line.old))
                        .child(number(line.new))
                        .child(
                            div()
                                .w(px(16.0))
                                .flex_none()
                                .text_color(diff_view::change_color(line.kind, cx))
                                .child(sign),
                        )
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .child(diff_view::styled_line(line, &path, cx)),
                        )
                        .into_any_element()
                }
            };
            rows.push(row);
        }
        rows
    }

    fn render_log(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let entries = self.repo.log().entries();
        let top = self.repo.top.clone();
        v_flex()
            .id("git-log")
            .role(gpui::Role::Log)
            .aria_label("Git commands")
            .size_full()
            .overflow_y_scroll()
            .py_1()
            .children(entries.into_iter().rev().enumerate().map(|(ix, entry)| {
                let when = jiff::Timestamp::try_from(entry.started).map_or_default(|t| {
                    t.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%H:%M:%S")
                        .to_string()
                });
                let (mark, color, detail) = match &entry.outcome {
                    Outcome::Succeeded => ("✓", colors.status_success, None),
                    Outcome::Failed { code, message } => (
                        "✗",
                        colors.status_client_error,
                        Some(match code {
                            Some(code) => format!("exit {code}: {message}"),
                            None => message.clone(),
                        }),
                    ),
                    Outcome::NotRun(err) => ("✗", colors.status_client_error, Some(err.clone())),
                    Outcome::Stopped => ("■", theme.warning, Some("stopped".to_owned())),
                };
                let elsewhere = (entry.dir != top).then(|| entry.dir.display().to_string());
                v_flex()
                    .id(("git-log-entry", ix))
                    .px_3()
                    .py_1()
                    .gap_0p5()
                    .border_b_1()
                    .border_color(theme.border.opacity(0.5))
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(px(12.0))
                            .child(div().w(px(12.0)).flex_none().text_color(color).child(mark))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(when),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family("JetBrains Mono")
                                    .whitespace_normal()
                                    .child(entry.command.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{} ms", entry.took.as_millis())),
                            ),
                    )
                    .when_some(elsewhere, |d, dir| {
                        d.child(
                            div()
                                .pl(px(20.0))
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground)
                                .child(format!("in {dir}")),
                        )
                    })
                    .when_some(detail, |d, detail| {
                        d.child(
                            div()
                                .pl(px(20.0))
                                .text_size(px(11.5))
                                .text_color(color)
                                .whitespace_normal()
                                .child(detail),
                        )
                    })
            }))
    }
}

/// How tall a diff row is.
const ROW_HEIGHT: f32 = 22.0;
/// Shorter than an extra-small button, to fit a hunk's header row.
const HUNK_BUTTON_HEIGHT: f32 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Conflicts,
    Staged,
    Changes,
}

/// The answer to one of Git's questions, sent once: closing the dialog
/// without answering declines, so Git never waits for good.
struct Reply(Option<std::sync::mpsc::SyncSender<Option<String>>>);

impl Reply {
    fn send(&self, answer: Option<String>) {
        if let Some(reply) = &self.0 {
            let _ = reply.try_send(answer);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.send(None);
    }
}

fn kind_color(kind: ChangeKind, warning: Hsla, colors: &theme::Colors) -> Hsla {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => colors.status_success,
        ChangeKind::Modified => warning,
        ChangeKind::Renamed => colors.status_redirect,
        ChangeKind::Deleted => colors.status_client_error,
    }
}

/// Request names by their file.
fn names(collection: &Collection) -> HashMap<PathBuf, String> {
    collection
        .requests()
        .into_iter()
        .map(|(_, entry)| (entry.path.clone(), entry.request.name.clone()))
        .collect()
}

impl Focusable for GitPanel {
    /// The commit message: opening the panel is mostly to commit.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.message.read(cx).focus_handle(cx)
    }
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let banners = self.render_banners(cx);
        let right = if self.showing_log {
            self.render_log(cx).into_any_element()
        } else if let Some((findings, _)) = &self.findings {
            findings.clone().into_any_element()
        } else {
            self.render_detail(cx)
        };
        v_flex()
            .id("git-panel")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::on_commit))
            .size_full()
            .child(self.render_toolbar(cx))
            .children(banners)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .w(px(320.0))
                            .flex_none()
                            .h_full()
                            .border_r_1()
                            .border_color(border)
                            .child(self.render_commit_box(cx))
                            .child(self.render_list(cx)),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(right)),
            )
    }
}
