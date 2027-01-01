//! A request's Git history, in a tab of its own: the commits that changed
//! its file, newest first, and the file as each one left it, read-only,
//! with a way to put that version back in the request's editor.

use std::path::{Path, PathBuf};

use butter_core::collection::read_request;
use butter_core::git::{Commit, Repo};
use butter_core::model::Request;
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, ClickEvent, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

use crate::history_list::day_label;
use crate::split::Split;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// Where Git history tabs sit among the collection's files: a folder no
/// request can be in, since `.butter` is the collection's own.
pub const TAB_DIR: &str = ".butter/git";

/// How wide the commits are until they are dragged, and the least of them and
/// of the file beside them.
const COMMITS: f32 = 260.0;
const LEAST_COMMITS: f32 = 200.0;
const LEAST_FILE: f32 = 320.0;

/// The tab path of a request's Git history.
pub fn tab_path(request: &Path) -> PathBuf {
    Path::new(TAB_DIR).join(request)
}

pub enum GitHistoryEvent {
    /// Put this request back in the editor of the file at `path`.
    Restore { path: PathBuf, request: Request },
}

/// The file as one commit left it.
struct Revision {
    text: Result<String, String>,
    request: Option<Request>,
}

pub struct GitHistoryView {
    repo: Repo,
    /// The request's file, relative to the collection.
    path: PathBuf,
    name: String,
    /// The commits, once read, or why they couldn't be.
    commits: Option<Result<Vec<Commit>, String>>,
    /// The commit chosen, while its file is being read.
    chosen: Option<usize>,
    revision: Option<Revision>,
    focus: FocusHandle,
}

impl EventEmitter<GitHistoryEvent> for GitHistoryView {}

impl GitHistoryView {
    /// The history of the request at `path` (relative to the collection),
    /// read off the UI thread. The newest version is shown first.
    pub fn new(repo: Repo, path: PathBuf, name: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            repo,
            path,
            name,
            commits: None,
            chosen: None,
            revision: None,
            focus: cx.focus_handle(),
        };
        this.refresh(cx);
        this
    }

    /// Reads the commits again, as after a commit or a pull.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let repo = self.repo.clone();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let commits = cx
                .background_spawn(async move { repo.history(&path) })
                .await
                .map_err(|err| err.to_string());
            this.update(cx, |this, cx| this.loaded(commits, cx)).ok();
        })
        .detach();
    }

    fn loaded(&mut self, commits: Result<Vec<Commit>, String>, cx: &mut Context<Self>) {
        // Keep showing the commit chosen, if it is still there.
        let kept = self
            .chosen_commit()
            .map(|c| c.id.clone())
            .and_then(|id| commits.as_ref().ok()?.iter().position(|c| c.id == id));
        let any = commits.as_ref().is_ok_and(|c| !c.is_empty());
        self.commits = Some(commits);
        if kept.is_some() {
            self.chosen = kept;
        } else {
            self.chosen = None;
            self.revision = None;
            if any {
                self.choose(0, cx);
            }
        }
        cx.notify();
    }

    fn chosen_commit(&self) -> Option<&Commit> {
        let commits = self.commits.as_ref()?.as_ref().ok()?;
        commits.get(self.chosen?)
    }

    /// Shows the file as the commit at `ix` left it.
    pub fn choose(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(commits) = self.commits.as_ref().and_then(|c| c.as_ref().ok()) else {
            return;
        };
        let Some(commit) = commits.get(ix) else {
            return;
        };
        if self.chosen == Some(ix) && self.revision.is_some() {
            return;
        }
        self.chosen = Some(ix);
        self.revision = None;
        let chosen = commit.id.clone();
        // A commit that deleted the file shows it as it was just before.
        let id = if commit.deleted {
            format!("{}^", commit.id)
        } else {
            commit.id.clone()
        };
        let file = commit.path.clone();
        let repo = self.repo.clone();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let (text, request) = cx
                .background_spawn(async move {
                    let text = repo.file_at(&id, &file).map_err(|err| err.to_string());
                    let request = text
                        .as_ref()
                        .ok()
                        .and_then(|t| read_request(Path::new(&file), t).ok())
                        .map(|mut r| {
                            if r.name.is_empty() {
                                r.name = stem(&path);
                            }
                            r
                        });
                    (text, request)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.chosen_commit().is_some_and(|c| c.id == chosen) {
                    this.revision = Some(Revision { text, request });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The request's file, relative to the collection.
    pub fn request_path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Follows the request to its new place after it was moved or renamed.
    pub fn set_request_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.name = stem(&path);
        self.path = path;
        self.refresh(cx);
    }

    #[cfg(test)]
    pub fn commits(&self) -> Option<&[Commit]> {
        self.commits.as_ref()?.as_ref().ok().map(Vec::as_slice)
    }

    #[cfg(test)]
    pub fn shown(&self) -> Option<(usize, &str)> {
        let revision = self.revision.as_ref()?;
        Some((self.chosen?, revision.text.as_deref().ok()?))
    }

    pub fn restore(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.revision.as_ref().and_then(|r| r.request.clone()) {
            cx.emit(GitHistoryEvent::Restore {
                path: self.path.clone(),
                request,
            });
        }
    }

    fn render_commits(
        &self,
        commits: &[Commit],
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let now = Zoned::now();
        v_flex()
            .id("git-commits")
            .role(gpui::Role::List)
            .aria_label("Commits")
            .size_full()
            .overflow_y_scroll()
            .p_1()
            // Highlights next to each other stay apart.
            .gap(px(2.0))
            .children(commits.iter().enumerate().map(|(ix, commit)| {
                let selected = self.chosen == Some(ix);
                let when = when(commit.time, &now);
                let detail = format!("{} · {} · {when}", commit.short_id, commit.author);
                v_flex()
                    .id(("git-commit", ix))
                    .cursor_pointer()
                    .role(gpui::Role::ListItem)
                    .aria_label(SharedString::from(commit.subject.clone()))
                    .aria_description(SharedString::from(detail.clone()))
                    .aria_selected(selected)
                    .px_2()
                    .py_1p5()
                    .gap_0p5()
                    .rounded(theme.radius)
                    .when(selected, |d| d.bg(theme::selected_row(true, keyboard, cx)))
                    .when(!selected, |d| d.hover(|s| s.bg(colors.raised)))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(if selected {
                                theme.foreground
                            } else {
                                colors.text_secondary
                            })
                            .child(commit.subject.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.choose(ix, cx)))
            }))
    }

    fn render_revision(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let request = self.revision.as_ref().and_then(|r| r.request.as_ref());
        let method = request.and_then(|r| r.method);
        let field = || {
            h_flex()
                .h(px(32.0))
                .px_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
        };
        let bar = h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .child(field().w(px(104.0)).flex_none().child(ui::method_badge(
                method,
                method.map_or("—", butter_core::model::Method::as_str),
                cx,
            )))
            .child(
                field().id("git-url").flex_1().min_w_0().text_sm().child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(request.map_or_else(String::new, |r| r.url.clone())),
                ),
            )
            .child(
                ui::button("restore")
                    .outline()
                    .w(px(84.0))
                    .label("Restore")
                    .tooltip("Open the request as it was in this commit")
                    .inactive(request.is_none())
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restore(cx))),
            );
        let body = match self.revision.as_ref().map(|r| &r.text) {
            None => div().into_any_element(),
            Some(Err(err)) => div()
                .m_3()
                .px_3()
                .py_1p5()
                .rounded(theme.radius)
                .bg(theme.warning.opacity(0.15))
                .child(format!("This version can't be read: {err}"))
                .into_any_element(),
            Some(Ok(text)) => div()
                .id("git-file")
                .role(gpui::Role::Document)
                .aria_label("File")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .px_3()
                .py_2()
                .font_family("JetBrains Mono")
                .text_size(px(12.5))
                .text_color(theme.foreground)
                .children(text.lines().map(|line| {
                    div()
                        .min_h(px(18.0))
                        .whitespace_nowrap()
                        .child(line.replace('\t', "    "))
                }))
                .into_any_element(),
        };
        v_flex().size_full().child(bar).child(
            v_flex()
                .flex_1()
                .min_h_0()
                .border_t_1()
                .border_color(theme.border)
                .child(body),
        )
    }
}

/// A request's name from its file's name.
fn stem(path: &Path) -> String {
    path.file_stem()
        .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

/// "Today 14:32", in this machine's time zone.
fn when(time: i64, now: &Zoned) -> String {
    let when = Timestamp::from_second(time)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(TimeZone::system());
    format!("{} {}", day_label(&when, now), when.strftime("%H:%M"))
}

impl Focusable for GitHistoryView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GitHistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keyboard = theme::in_use(&self.focus, window);
        let muted = cx.theme().muted_foreground;
        let content = match &self.commits {
            None => div().into_any_element(),
            Some(Err(err)) => div()
                .m_3()
                .child(format!("The history can't be read: {err}"))
                .into_any_element(),
            Some(Ok(commits)) if commits.is_empty() => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child("Not committed yet")
                .into_any_element(),
            Some(Ok(commits)) => {
                let commits = commits.clone();
                Split::new(
                    "git-commits-and-file",
                    self.render_commits(&commits, keyboard, cx)
                        .into_any_element(),
                    self.render_revision(cx),
                )
                .least(LEAST_COMMITS, LEAST_FILE)
                .first_width(COMMITS)
                .into_any_element()
            }
        };
        div()
            .id("git-history")
            .track_focus(&self.focus)
            .size_full()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_paths_sit_apart_from_requests() {
        assert_eq!(
            tab_path(Path::new("orders/list.butter")),
            Path::new(".butter/git/orders/list.butter")
        );
    }
}
