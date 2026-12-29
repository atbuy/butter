//! What an AI agent wants to send, or what it did, in a tab of its own: the
//! request that waits for an answer, the change to a request's files, or why
//! something wasn't sent. A request that was sent is shown as the history
//! shows any other.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::agent::live::{Answer, Ask, Changed, Did, FileChange, Happened};
use butter_core::git::diff::{FileDiff, LineKind};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use gpui_component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};

use crate::agents_bar::{answers, clock, diff_of, environment, method};
use crate::diff_view;
use crate::doc_view::DocView;
use crate::history_list::local_millis;
use crate::response_text;
use crate::session::Session;
use crate::theme;
use crate::ui;

/// Where these tabs sit among the collection's files: a folder no request
/// can be in, since `.butter` is the collection's own.
pub const TAB_DIR: &str = ".butter/agents";

const BAR_HEIGHT: f32 = 48.0;
const LINE_HEIGHT: f32 = 20.0;

/// What is shown.
#[derive(Clone)]
pub enum Shown {
    Ask(Ask),
    Did(Happened),
}

impl Shown {
    fn id(&self) -> &str {
        match self {
            Shown::Ask(ask) => &ask.id,
            Shown::Did(happened) => &happened.id,
        }
    }

    pub fn tab_path(&self) -> PathBuf {
        Path::new(TAB_DIR).join(self.id())
    }
}

#[derive(Clone)]
pub enum AgentViewEvent {
    Answer { id: String, yes: bool },
    Undo(String),
    OpenRequest(PathBuf),
    Permissions,
}

pub struct AgentView {
    shown: Shown,
    /// The files of a change, compared.
    diffs: Vec<(PathBuf, FileDiff)>,
    body: Option<Entity<DocView>>,
    session: Entity<Session>,
    focus: FocusHandle,
    _session: Subscription,
}

impl EventEmitter<AgentViewEvent> for AgentView {}

impl AgentView {
    pub fn new(shown: Shown, session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let diffs = match &shown {
            Shown::Did(Happened {
                did: Did::Changed { files, .. },
                ..
            }) => files
                .iter()
                .map(|file: &FileChange| (PathBuf::from(&file.path), diff_of(file)))
                .collect(),
            _ => Vec::new(),
        };
        let body = match &shown {
            Shown::Ask(ask) if !ask.body.is_empty() => {
                let kind = ask
                    .headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                    .map(|(_, value)| value.as_str());
                let doc = response_text::pretty(ask.body.as_bytes(), kind, &[])
                    .unwrap_or_else(|| response_text::plain(&ask.body));
                Some(cx.new(|cx| DocView::new("Body", Arc::new(doc), true, cx)))
            }
            _ => None,
        };
        Self {
            shown,
            diffs,
            body,
            _session: cx.observe(&session, |_, _, cx| cx.notify()),
            session,
            focus: cx.focus_handle(),
        }
    }

    pub fn shown(&self) -> &Shown {
        &self.shown
    }

    /// The same thing as it is now, such as a change undone since.
    pub fn set_happened(&mut self, happened: &Happened, cx: &mut Context<Self>) {
        if let Shown::Did(shown) = &mut self.shown
            && shown.id == happened.id
            && shown != happened
        {
            shown.clone_from(happened);
            cx.notify();
        }
    }

    pub fn name(&self) -> &str {
        match &self.shown {
            Shown::Ask(_) => "Waiting for you",
            Shown::Did(happened) => &happened.item.name,
        }
    }

    fn bar(cx: &App) -> Div {
        h_flex()
            .min_h(px(BAR_HEIGHT))
            .flex_none()
            .px(px(14.0))
            .py(px(7.0))
            .gap(px(10.0))
            .border_b_1()
            .border_color(cx.theme().border)
    }

    fn render_ask(&self, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let mono = || div().font_family("JetBrains Mono").text_size(px(12.5));
        let caption = |text: &'static str| {
            div()
                .flex_none()
                .px(px(14.0))
                .pt(px(12.0))
                .pb(px(6.0))
                .text_color(colors.text_secondary)
                .child(text)
        };
        let headers = v_flex()
            .id("ask-headers")
            .role(Role::List)
            .aria_label("Headers")
            .flex_none()
            .max_h(px(240.0))
            .overflow_y_scroll()
            .mx(px(14.0))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .children(ask.headers.iter().enumerate().map(|(ix, (name, value))| {
                h_flex()
                    .id(("ask-header", ix))
                    .role(Role::ListItem)
                    .aria_label(format!("{name}: {value}"))
                    .items_start()
                    .px_3()
                    .py(px(6.0))
                    .gap_3()
                    .when(ix > 0, |d| d.border_t_1().border_color(theme.border))
                    .child(mono().w(px(200.0)).flex_none().child(name.clone()))
                    .child(mono().flex_1().min_w_0().child(value.clone()))
            }));
        v_flex()
            .size_full()
            .child(
                Self::bar(cx)
                    .bg(colors.selected)
                    .child(Icon::empty().path("icons/bot.svg").small())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} wants to send this", ask.agent)),
                    )
                    .child(clock(ask, cx))
                    .children(answers(
                        &ask.id,
                        false,
                        cx.listener(|_, (id, yes): &(String, bool), _, cx| {
                            cx.emit(AgentViewEvent::Answer {
                                id: id.clone(),
                                yes: *yes,
                            });
                        }),
                    )),
            )
            .child(
                Self::bar(cx)
                    .child(method(&ask.item.method, cx))
                    .child(
                        mono()
                            .id("ask-url")
                            .flex_1()
                            .min_w_0()
                            .child(ask.url.clone()),
                    )
                    .child(environment(&self.session, ask.environment.as_deref(), cx)),
            )
            .when(!ask.headers.is_empty(), |d| {
                d.child(caption("Headers")).child(headers)
            })
            .when_some(self.body.clone(), |d, body| {
                d.child(caption("Body")).child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .mx(px(14.0))
                        .mb(px(14.0))
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .overflow_hidden()
                        .child(body),
                )
            })
            .into_any_element()
    }

    /// Who did what and when, with a way to the request.
    fn render_top(
        &self,
        happened: &Happened,
        what: &str,
        more: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let path = PathBuf::from(&happened.item.path);
        let is_there = self
            .session
            .read(cx)
            .collection()
            .requests()
            .iter()
            .any(|(_, entry)| entry.path == path);
        Self::bar(cx)
            .child(Icon::empty().path("icons/bot.svg").small())
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(happened.agent.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::colors(cx).text_secondary)
                    .child(format!(
                        "{what} at {}",
                        local_millis(happened.time).strftime("%H:%M")
                    )),
            )
            .children(more)
            .when(is_there, |d| {
                d.child(
                    ui::button("agent-open-request")
                        .outline()
                        .small()
                        .label("Open request")
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            cx.emit(AgentViewEvent::OpenRequest(path.clone()));
                        })),
                )
            })
    }

    fn render_changed(
        &self,
        happened: &Happened,
        what: Changed,
        undone: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = &happened.item.name;
        let did = match what {
            Changed::Tests => format!("changed the tests of {name}"),
            Changed::Request => format!("changed {name}"),
            Changed::Created => format!("created {name}"),
        };
        let id = happened.id.clone();
        let undo = if undone {
            div()
                .flex_none()
                .text_color(theme::colors(cx).text_secondary)
                .child("Undone")
                .into_any_element()
        } else {
            ui::button("agent-undo")
                .debug_selector(|| "agent-undo".to_owned())
                .outline()
                .small()
                .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                .label("Undo change")
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(AgentViewEvent::Undo(id.clone()));
                }))
                .into_any_element()
        };
        let undo = (undone || !self.diffs.is_empty()).then_some(undo);
        let top = self.render_top(happened, &did, undo, cx);
        let theme = cx.theme();
        let quiet = theme::colors(cx).text_secondary;
        v_flex()
            .size_full()
            .child(top)
            .child(
                v_flex()
                    .id("agent-change")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(14.0))
                    .gap(px(6.0))
                    .when(self.diffs.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(quiet)
                                .child("This change is too large to show."),
                        )
                    })
                    .children(
                        self.diffs
                            .iter()
                            .enumerate()
                            .flat_map(|(ix, (path, diff))| {
                                let file = path.display().to_string();
                                [
                                    div()
                                        .font_family("JetBrains Mono")
                                        .text_size(px(12.5))
                                        .text_color(quiet)
                                        .child(file.clone())
                                        .into_any_element(),
                                    div()
                                        .id(("agent-diff", ix))
                                        .role(Role::Document)
                                        .aria_label(SharedString::from(file))
                                        .flex_none()
                                        .mb(px(12.0))
                                        .rounded(theme.radius)
                                        .border_1()
                                        .border_color(theme.border)
                                        .overflow_x_scroll()
                                        .children(lines(path, diff, cx))
                                        .into_any_element(),
                                ]
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_note(
        &self,
        happened: &Happened,
        what: &str,
        note: String,
        permissions: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let top = self.render_top(happened, what, None, cx);
        let theme = cx.theme();
        v_flex()
            .size_full()
            .child(top)
            .child(
                h_flex()
                    .m(px(14.0))
                    .max_w(px(680.0))
                    .p(px(12.0))
                    .gap(px(10.0))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        Icon::empty()
                            .path("icons/ban.svg")
                            .small()
                            .text_color(theme.danger),
                    )
                    .child(div().flex_1().min_w_0().child(note))
                    .when(permissions, |d| {
                        d.child(
                            ui::button("agent-permissions-from-page")
                                .outline()
                                .small()
                                .label("Agent permissions")
                                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                    cx.emit(AgentViewEvent::Permissions);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// The lines of a file's change.
fn lines(path: &Path, diff: &FileDiff, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    diff_view::rows(diff)
        .into_iter()
        .filter_map(|row| match row {
            // The first one begins at the top as it is.
            diff_view::Row::Hunk(0) => None,
            diff_view::Row::Hunk(_) => Some(
                div()
                    .h(px(LINE_HEIGHT))
                    .pl(px(56.0))
                    .text_color(muted)
                    .child("⋯")
                    .into_any_element(),
            ),
            diff_view::Row::Line(h, l) => {
                let line = &diff.hunks[h].lines[l];
                let color = diff_view::change_color(line.kind, cx);
                let sign = match line.kind {
                    LineKind::Added => "+",
                    LineKind::Removed => "−",
                    LineKind::Context => "",
                };
                Some(
                    h_flex()
                        .min_w_full()
                        .h(px(LINE_HEIGHT))
                        .pr_4()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .whitespace_nowrap()
                        .when(line.kind != LineKind::Context, |d| {
                            d.bg(color.opacity(0.12))
                        })
                        .child(
                            div()
                                .w(px(40.0))
                                .flex_none()
                                .text_right()
                                .pr_2()
                                .text_color(muted)
                                .child(line.new.or(line.old).map_or_default(|n| n.to_string())),
                        )
                        .child(div().w(px(16.0)).flex_none().text_color(color).child(sign))
                        .child(diff_view::styled_line(line, path, cx))
                        .into_any_element(),
                )
            }
        })
        .collect()
}

/// `text` as a sentence of its own, without the marks around names that
/// are for agents.
fn sentence(text: &str) -> String {
    let mut chars = text.chars().filter(|c| *c != '`');
    let mut out: String = chars
        .next()
        .map_or_default(|first| first.to_uppercase().collect());
    out.extend(chars);
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

impl Focusable for AgentView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AgentView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown.clone();
        let content = match &shown {
            Shown::Ask(ask) => self.render_ask(ask, cx),
            Shown::Did(happened) => match &happened.did {
                Did::Changed { what, undone, .. } => {
                    self.render_changed(happened, *what, *undone, cx)
                }
                Did::Refused { why, answer, .. } => {
                    let note = match answer {
                        Some(Answer::No) => "You didn't allow this, so it wasn't sent.".to_owned(),
                        Some(Answer::Late) => {
                            "Nobody answered in time, so it wasn't sent.".to_owned()
                        }
                        Some(_) => "This collection wasn't open in Butter, so you couldn't be \
                                    asked and it wasn't sent."
                            .to_owned(),
                        None => sentence(why),
                    };
                    let what = format!("tried to send {}", happened.item.name);
                    self.render_note(happened, &what, note, answer.is_none(), cx)
                }
                Did::Sent { status, .. } => {
                    let note = match status {
                        Some(status) => {
                            format!("Answered with {status}. It isn't kept in the history.")
                        }
                        None => "No response came. It isn't kept in the history.".to_owned(),
                    };
                    let what = format!("sent {}", happened.item.name);
                    self.render_note(happened, &what, note, false, cx)
                }
            },
        };
        div()
            .id("agent-view")
            .track_focus(&self.focus)
            .size_full()
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_read_as_sentences() {
        assert_eq!(sentence("agents may not"), "Agents may not.");
        assert_eq!(sentence("`a` isn't open."), "A isn't open.");
        assert_eq!(sentence(""), ".");
    }
}
