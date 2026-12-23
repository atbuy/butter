//! A conflicted file in the Git panel. A request shows the fields the two
//! sides disagree on, side by side, to take one of each; any other file,
//! or a request either side broke, opens as text to edit. A file one side
//! deleted is kept or deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use butter_core::collection::read_request;
use butter_core::git::merge::{self, Disagreement, Field};
use butter_core::git::{Conflict, GitError, Operation, Repo, Side};
use butter_core::model::Request;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, StyledExt as _, h_flex, v_flex};

use crate::code_editor::CodeEditor;
use crate::theme;
use crate::ui::{self, Inactive as _};

/// What a footer's main button does.
type Save = fn(&mut ConflictView, &mut Context<ConflictView>);

pub enum ConflictViewEvent {
    /// The file was resolved, or the change couldn't be made.
    Resolved,
    Failed(String),
}

/// The two sides of a conflicted request.
struct Sides {
    ours: Request,
    theirs: Request,
    /// Our side's text, which the merged file starts from.
    ours_text: String,
    disagreements: Vec<Disagreement>,
    /// The fields taken from their side; the others are ours.
    taken: HashSet<Field>,
}

enum State {
    Loading,
    Fields(Box<Sides>),
    Text(Entity<CodeEditor>),
    /// One side deleted the file.
    OneSide,
}

pub struct ConflictView {
    repo: Repo,
    /// Relative to the collection.
    path: PathBuf,
    conflict: Conflict,
    operation: Option<Operation>,
    state: State,
    busy: bool,
    /// Why the text can't be marked resolved yet.
    problem: Option<SharedString>,
    focus: FocusHandle,
}

impl EventEmitter<ConflictViewEvent> for ConflictView {}

/// Whether the file at `path` holds a request, rather than settings or an
/// environment.
fn is_request(path: &Path) -> bool {
    let request_ext = path
        .extension()
        .is_some_and(|e| ["butter", "bru", "yml", "yaml"].iter().any(|x| e == *x));
    let settings = path
        .file_stem()
        .is_some_and(|s| s == "collection" || s == "folder" || s == "opencollection");
    let environment = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|d| d == "environments");
    request_ext && !settings && !environment
}

impl ConflictView {
    pub fn new(
        repo: Repo,
        path: PathBuf,
        conflict: Conflict,
        operation: Option<Operation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            repo,
            path,
            conflict,
            operation,
            state: State::Loading,
            busy: false,
            problem: None,
            focus: cx.focus_handle(),
        };
        this.load(window, cx);
        this
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.conflict.ours() && self.conflict.theirs()) {
            self.state = State::OneSide;
            return;
        }
        let repo = self.repo.clone();
        let path = self.path.clone();
        let request = is_request(&path);
        cx.spawn_in(window, async move |this, cx| {
            let sides = cx
                .background_spawn(async move {
                    if !request {
                        return None;
                    }
                    let side = |side| {
                        let text = repo.conflict_side(&path, side).ok()?;
                        let request = read_request(&path, &text).ok()?;
                        Some((request, text))
                    };
                    let (ours, ours_text) = side(Some(Side::Ours))?;
                    let (theirs, _) = side(Some(Side::Theirs))?;
                    let base = side(None).map(|(r, _)| r);
                    let disagreements = merge::disagreements(&ours, &theirs, base.as_ref());
                    let taken = disagreements
                        .iter()
                        .filter(|d| d.changed_by == Some(Side::Theirs))
                        .map(|d| d.field)
                        .collect();
                    Some(Sides {
                        ours,
                        theirs,
                        ours_text,
                        disagreements,
                        taken,
                    })
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                match sides {
                    Some(sides) => this.state = State::Fields(Box::new(sides)),
                    None => this.edit_as_text(window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the file as it stands in the working tree, conflict markers
    /// and all, to edit by hand.
    pub fn edit_as_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = std::fs::read_to_string(self.repo.root().join(&self.path)).unwrap_or_default();
        let editor = cx.new(|cx| CodeEditor::new("Conflicted file", "", &text, None, window, cx));
        self.state = State::Text(editor);
        cx.notify();
    }

    /// The fields that disagree, and the side chosen for each.
    #[cfg(test)]
    pub fn choices(&self) -> Option<Vec<(Field, Side)>> {
        let State::Fields(sides) = &self.state else {
            return None;
        };
        Some(
            sides
                .disagreements
                .iter()
                .map(|d| {
                    let side = if sides.taken.contains(&d.field) {
                        Side::Theirs
                    } else {
                        Side::Ours
                    };
                    (d.field, side)
                })
                .collect(),
        )
    }

    pub fn choose(&mut self, field: Field, side: Side, cx: &mut Context<Self>) {
        if let State::Fields(sides) = &mut self.state {
            match side {
                Side::Ours => sides.taken.remove(&field),
                Side::Theirs => sides.taken.insert(field),
            };
            cx.notify();
        }
    }

    /// Runs `resolve` off the UI thread, then says how it went.
    fn resolve_with(
        &mut self,
        cx: &mut Context<Self>,
        resolve: impl FnOnce(&Repo) -> Result<(), GitError> + Send + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let repo = self.repo.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { resolve(&repo) }).await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(ConflictViewEvent::Resolved),
                    Err(err) => cx.emit(ConflictViewEvent::Failed(err.to_string())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Writes the request with the chosen fields and marks it resolved.
    pub fn save_fields(&mut self, cx: &mut Context<Self>) {
        let State::Fields(sides) = &self.state else {
            return;
        };
        let taken: Vec<Field> = sides.taken.iter().copied().collect();
        let request = merge::merged(&sides.ours, &sides.theirs, &taken);
        let text = merge::merged_text(&self.path, &sides.ours_text, &request);
        let path = self.path.clone();
        self.resolve_with(cx, move |repo| {
            let text = text.map_err(|e| GitError::Failed(e.to_string()))?;
            std::fs::write(repo.root().join(&path), text)
                .map_err(|e| GitError::Failed(format!("The file can't be written: {e}")))?;
            repo.resolve(&path)
        });
    }

    /// Writes the edited text and marks it resolved, unless conflict
    /// markers are left in it.
    pub fn save_text(&mut self, cx: &mut Context<Self>) {
        let State::Text(editor) = &self.state else {
            return;
        };
        let text = editor.read(cx).text(cx);
        let marked = text
            .lines()
            .any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> ") || l == "=======");
        if marked {
            self.problem = Some("Conflict markers are still in the file.".into());
            cx.notify();
            return;
        }
        self.problem = None;
        let path = self.path.clone();
        self.resolve_with(cx, move |repo| {
            std::fs::write(repo.root().join(&path), text)
                .map_err(|e| GitError::Failed(format!("The file can't be written: {e}")))?;
            repo.resolve(&path)
        });
    }

    pub fn take(&mut self, side: Side, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.resolve_with(cx, move |repo| repo.take(&path, side));
    }

    /// Resolves a file one side deleted: kept as the other side has it, or
    /// deleted.
    pub fn keep(&mut self, keep: bool, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.resolve_with(cx, move |repo| {
            let file = repo.root().join(&path);
            if !keep && file.exists() {
                std::fs::remove_file(&file)
                    .map_err(|e| GitError::Failed(format!("The file can't be deleted: {e}")))?;
            }
            repo.resolve(&path)
        });
    }

    /// What each side is called: in a rebase, "ours" is the branch being
    /// rebased onto.
    fn side_labels(&self) -> (&'static str, &'static str) {
        match self.operation {
            Some(Operation::Rebase) => ("Upstream", "Your commit"),
            _ => ("This branch", "Incoming"),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one table: header, rows of two cells, footer"
    )]
    fn render_fields(&self, sides: &Sides, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme::colors(cx);
        let (ours_label, theirs_label) = self.side_labels();
        let header = h_flex()
            .px_3()
            .py_1p5()
            .gap_3()
            .text_size(px(12.0))
            .font_semibold()
            .text_color(colors.text_secondary)
            .child(div().w(px(150.0)).flex_none().child("Field"))
            .child(div().flex_1().child(ours_label))
            .child(div().flex_1().child(theirs_label));
        let rows = sides.disagreements.iter().enumerate().map(|(ix, d)| {
            let field = d.field;
            let theirs_taken = sides.taken.contains(&field);
            let only = d.changed_by.map(|side| match side {
                Side::Ours => format!("Only changed in {}", ours_label.to_lowercase()),
                Side::Theirs => format!("Only changed in {}", theirs_label.to_lowercase()),
            });
            let cell = |id: (&'static str, usize), text: String, chosen: bool, side: Side| {
                div()
                    .id(id)
                    .cursor_pointer()
                    .role(gpui::Role::RadioButton)
                    .aria_label(SharedString::from(format!(
                        "{} from {}",
                        field.label(),
                        if side == Side::Ours {
                            ours_label
                        } else {
                            theirs_label
                        }
                    )))
                    .aria_selected(chosen)
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(if chosen {
                        colors.accent_text
                    } else {
                        theme.border
                    })
                    .when(chosen, |d| d.bg(colors.selected))
                    .when(!chosen, |d| d.hover(|s| s.bg(colors.raised)))
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .whitespace_normal()
                    .child(if text.is_empty() {
                        div().text_color(theme.muted_foreground).child("(none)")
                    } else {
                        div().child(text)
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.choose(field, side, cx);
                    }))
            };
            h_flex()
                .items_start()
                .px_3()
                .py_1p5()
                .gap_3()
                .border_t_1()
                .border_color(theme.border)
                .child(
                    v_flex()
                        .w(px(150.0))
                        .flex_none()
                        .gap_0p5()
                        .child(div().text_sm().child(field.label()))
                        .children(only.map(|o| {
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.muted_foreground)
                                .child(o)
                        })),
                )
                .child(cell(
                    ("ours", ix),
                    field.text(&sides.ours),
                    !theirs_taken,
                    Side::Ours,
                ))
                .child(cell(
                    ("theirs", ix),
                    field.text(&sides.theirs),
                    theirs_taken,
                    Side::Theirs,
                ))
        });
        let body = if sides.disagreements.is_empty() {
            div()
                .p_3()
                .text_color(theme.muted_foreground)
                .child("Both sides hold the same request; only the file's layout differs.")
                .into_any_element()
        } else {
            v_flex().child(header).children(rows).into_any_element()
        };
        v_flex()
            .size_full()
            .child(
                div()
                    .id("conflict-fields")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.render_footer(
                Some(("Save and mark resolved", Self::save_fields as Save)),
                true,
                cx,
            ))
    }

    fn render_footer(
        &self,
        save: Option<(&'static str, Save)>,
        as_text: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (ours_label, theirs_label) = self.side_labels();
        h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .when_some(self.problem.clone(), |d, problem| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme::colors(cx).status_client_error)
                        .child(problem),
                )
            })
            .child(div().flex_1())
            .when(as_text, |d| {
                d.child(
                    ui::button("edit-as-text")
                        .outline()
                        .label("Edit as text")
                        .inactive(self.busy)
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.edit_as_text(window, cx);
                        })),
                )
            })
            .child(
                ui::button("take-ours")
                    .outline()
                    .label(format!("Take {}", ours_label.to_lowercase()))
                    .inactive(self.busy)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.take(Side::Ours, cx))),
            )
            .child(
                ui::button("take-theirs")
                    .outline()
                    .label(format!("Take {}", theirs_label.to_lowercase()))
                    .inactive(self.busy)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.take(Side::Theirs, cx)),
                    ),
            )
            .when_some(save, |d, (label, save)| {
                d.child(
                    ui::button("save-resolved")
                        .primary()
                        .label(label)
                        .loading(self.busy)
                        .inactive(self.busy)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| save(this, cx))),
                )
            })
    }
}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ConflictView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let content = match &self.state {
            State::Loading => div().into_any_element(),
            State::Fields(sides) => self.render_fields(sides, cx).into_any_element(),
            State::Text(editor) => v_flex()
                .size_full()
                .child(div().flex_1().min_h_0().child(editor.clone()))
                .child(self.render_footer(
                    Some(("Mark resolved", Self::save_text as Save)),
                    false,
                    cx,
                ))
                .into_any_element(),
            State::OneSide => {
                let deleted_here = !self.conflict.ours();
                let (ours_label, theirs_label) = self.side_labels();
                let (kept, gone) = if deleted_here {
                    (theirs_label, ours_label)
                } else {
                    (ours_label, theirs_label)
                };
                v_flex()
                    .size_full()
                    .child(div().flex_1().p_3().text_color(muted).child(format!(
                        "Deleted in {}, changed in {}.",
                        gone.to_lowercase(),
                        kept.to_lowercase()
                    )))
                    .child(
                        h_flex()
                            .flex_none()
                            .px_3()
                            .py_2()
                            .gap_2()
                            .justify_end()
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                ui::button("delete-file")
                                    .outline()
                                    .label("Delete the file")
                                    .inactive(self.busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.keep(false, cx);
                                    })),
                            )
                            .child(
                                ui::button("keep-file")
                                    .primary()
                                    .label("Keep the file")
                                    .inactive(self.busy)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.keep(true, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
        };
        div()
            .id("conflict-view")
            .track_focus(&self.focus)
            .size_full()
            .child(content)
    }
}
