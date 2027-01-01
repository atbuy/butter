//! The dialogs that make an example: from the response just received, or
//! by hand.
//!
//! A saved example is a file in the repository. The first dialog so lists
//! what looks like a credential, to hide or to keep, and shows the text that
//! will be written.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use butter_core::collection::{FileError, RequestFile};
use butter_core::example::Draft;
use butter_core::model::{ContentKind, Example, Request};
use gpui::AppContext as _;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use gpui_component::menu::PopupMenuItem;
use gpui_component::{ActiveTheme as _, StyledExt as _, WindowExt as _, h_flex, v_flex};

use crate::doc_view::DocView;
use crate::examples;
use crate::response_text;
use crate::sidebar::sentence;
use crate::status_field::{StatusField, StatusFieldEvent};
use crate::theme;
use crate::ui::{self, Inactive as _};

/// The width with room for the form and what will be written beside it.
const TWO_COLUMNS: f32 = 900.0;
const WIDTH: f32 = 860.0;
const PREVIEW_HEIGHT: f32 = 380.0;

fn label(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_size(px(12.0))
        .font_medium()
        .text_color(theme::colors(cx).text_secondary)
        .child(text)
}

pub(crate) fn field(name: &'static str, control: impl IntoElement, cx: &App) -> gpui::Div {
    v_flex().gap_1p5().child(label(name, cx)).child(control)
}

// ----- From a response -----

/// What an example is made from.
pub struct Material {
    /// The collection's folder.
    pub root: PathBuf,
    /// The request's file, inside it.
    pub request: PathBuf,
    pub draft: Draft,
    /// The names of the examples it already has.
    pub names: Vec<String>,
}

/// The example was written, as the one at this place.
struct Saved(usize);

struct SaveExample {
    material: Material,
    name: Entity<InputState>,
    description: Entity<TextareaState>,
    /// The text that will be written, or why it can't be.
    preview: Option<Entity<DocView>>,
    problem: Option<SharedString>,
    writing: Task<()>,
    busy: bool,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Saved> for SaveExample {}

impl SaveExample {
    fn new(material: Material, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let suggested = examples::free_name(&material.draft.name(), &material.names);
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(suggested)
        });
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .placeholder("Description")
        });
        let subscriptions = [
            cx.subscribe(&name, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.write_preview(cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&description, |this: &mut Self, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.write_preview(cx);
                }
            }),
        ];
        let mut this = Self {
            material,
            name,
            description,
            preview: None,
            problem: None,
            writing: Task::ready(()),
            busy: false,
            _subscriptions: subscriptions,
        };
        this.write_preview(cx);
        this
    }

    fn name_text(&self, cx: &App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }

    /// The example with this name, which saving replaces.
    fn replaces(&self, cx: &App) -> bool {
        let name = self.name_text(cx);
        let names = &self.material.names;
        names.iter().any(|n| examples::same_name(n, &name))
    }

    fn example(&self, cx: &App) -> Example {
        let description = self.description.read(cx).value();
        self.material
            .draft
            .example(&self.name_text(cx), Some(&description))
    }

    /// Works out the text that will be written, off the UI thread.
    fn write_preview(&mut self, cx: &mut Context<Self>) {
        let example = self.example(cx);
        let path = self.material.root.join(&self.material.request);
        self.writing = cx.spawn(async move |this, cx| {
            let text = cx
                .background_spawn(async move {
                    let text = RequestFile::open(path)?.example_text(&example)?;
                    Ok::<_, FileError>(response_text::plain(&text))
                })
                .await;
            this.update(cx, |this, cx| {
                match text {
                    Ok(doc) => {
                        let doc = Arc::new(doc);
                        this.problem = None;
                        if let Some(view) = &this.preview {
                            view.update(cx, |view, cx| view.set_doc(doc, cx));
                        } else {
                            let view = cx.new(|cx| DocView::new("Preview", doc, true, cx));
                            this.preview = Some(view);
                        }
                    }
                    Err(err) => {
                        this.preview = None;
                        this.problem = Some(sentence(&err.to_string()).into());
                    }
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn set_hidden(&mut self, ix: usize, hide: bool, cx: &mut Context<Self>) {
        if let Some(found) = self.material.draft.found.get_mut(ix) {
            found.hide = hide;
            self.write_preview(cx);
            cx.notify();
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let name = self.name_text(cx);
        if self.busy || name.is_empty() {
            return;
        }
        self.busy = true;
        let example = self.example(cx);
        let (root, request) = (self.material.root.clone(), self.material.request.clone());
        cx.spawn(async move |this, cx| {
            let written = cx
                .background_spawn(async move {
                    examples::edit(&root, &request, |file| {
                        let all = file.examples()?;
                        let same = |e: &Example| examples::same_name(&e.name, &example.name);
                        if let Some(index) = all.iter().position(same) {
                            file.set_example(index, &example)?;
                            Ok(index)
                        } else {
                            file.insert_example(all.len(), &example)?;
                            Ok(all.len())
                        }
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match written {
                    Ok(index) => cx.emit(Saved(index)),
                    Err(err) => this.problem = Some(sentence(&err.to_string()).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_secrets(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let draft = &self.material.draft;
        if draft.found.is_empty() && draft.not_saved.is_empty() {
            return None;
        }
        let secondary = theme::colors(cx).text_secondary;
        let this = cx.entity().downgrade();
        let found = draft.found.iter().enumerate().map(|(ix, found)| {
            let this = this.clone();
            h_flex()
                .gap_2()
                .child(
                    ui::checkbox(("hide-secret", ix))
                        .label(found.what.clone())
                        .checked(found.hide)
                        .on_click(move |hide: &bool, _, cx| {
                            this.update(cx, |this, cx| this.set_hidden(ix, *hide, cx))
                                .ok();
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.0))
                        .text_color(secondary)
                        .child(found.masked()),
                )
                .into_any_element()
        });
        let not_saved = draft.not_saved.iter().map(|name| {
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(secondary)
                        .child("Not saved"),
                )
                .into_any_element()
        });
        let rows: Vec<AnyElement> = found.chain(not_saved).collect();
        let list = v_flex()
            .id("example-secrets")
            .max_h(px(160.0))
            .overflow_y_scroll()
            .gap_2()
            .children(rows);
        Some(field("Hide secrets", list, cx).into_any_element())
    }

    /// The file, and the text that will be added to it.
    fn render_preview(&self, height: f32, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let file = examples::file_of(&self.material.request);
        v_flex()
            .gap_1p5()
            .child(
                div()
                    .truncate()
                    .font_family("JetBrains Mono")
                    .text_size(px(12.0))
                    .text_color(theme::colors(cx).text_secondary)
                    .child(file.to_string_lossy().into_owned()),
            )
            .child(
                div()
                    .h(px(height))
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius)
                    .overflow_hidden()
                    .py_1()
                    .bg(theme.background)
                    .children(self.preview.clone()),
            )
    }
}

impl Render for SaveExample {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wide = is_wide(window);
        let form = v_flex()
            .gap_4()
            .child(field("Name", ui::input(&self.name), cx))
            .child(field("Description", ui::textarea(&self.description), cx))
            .children(self.render_secrets(cx))
            .children(self.problem.clone().map(|p| ui::field_error(p, cx)));
        if wide {
            h_flex()
                .items_start()
                .gap_5()
                .child(form.w(px(300.0)).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(self.render_preview(PREVIEW_HEIGHT, cx)),
                )
                .into_any_element()
        } else {
            form.child(self.render_preview(180.0, cx))
                .into_any_element()
        }
    }
}

fn is_wide(window: &Window) -> bool {
    window.viewport_size().width >= px(TWO_COLUMNS)
}

/// Asks for a name and saves the response as an example. `saved` runs with
/// its place among the request's examples, after the dialog closes.
pub fn save(
    material: Material,
    window: &mut Window,
    cx: &mut App,
    saved: impl Fn(usize, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| SaveExample::new(material, window, cx));
    let name = form.read(cx).name.clone();
    let saved = Rc::new(saved);
    window
        .subscribe(&form, cx, move |_, Saved(index), window, cx| {
            window.close_dialog(cx);
            saved(*index, window, cx);
        })
        .detach();
    let focus = cx.focus_handle().tab_stop(true);
    ui::open_dialog(window, cx, move |dialog, window, cx| {
        let state = form.read(cx);
        let ready = !state.busy && !state.name_text(cx).is_empty();
        let label = if state.replaces(cx) {
            "Replace example"
        } else {
            "Save example"
        };
        let enter = form.clone();
        dialog
            .title("Save as example")
            .w(if is_wide(window) {
                px(WIDTH)
            } else {
                ui::dialog::WIDE
            })
            .child(form.clone())
            .footer(ui::dialog::buttons(
                ui::dialog::ok(label, &focus).inactive(!ready),
                cx,
            ))
            // Saving closes it, so a problem leaves it open.
            .on_ok(move |_, _, cx| {
                enter.update(cx, SaveExample::save);
                false
            })
    });
    focus_name(&name, window, cx);
}

pub(crate) fn focus_name(name: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    name.update(cx, |input, cx| {
        input.focus(window, cx);
        input.select_all(window, cx);
    });
}

// ----- By hand -----

/// The answer: this example.
struct Written(Box<Example>);

struct NewExample {
    request: Request,
    name: Entity<InputState>,
    status: Entity<StatusField>,
    content: ContentKind,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<Written> for NewExample {}

impl NewExample {
    fn new(request: Request, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let status = cx.new(|cx| StatusField::new((Some(200), "OK".to_owned()), window, cx));
        let subscriptions = [
            cx.observe(&name, |_, _, cx| cx.notify()),
            cx.subscribe(&status, |_, _, StatusFieldEvent::Changed, cx| cx.notify()),
        ];
        Self {
            request,
            name,
            status,
            content: ContentKind::Json,
            _subscriptions: subscriptions,
        }
    }

    /// The example as filled in, once it has a name and a status.
    fn example(&self, cx: &App) -> Option<Example> {
        let name = self.name.read(cx).value();
        let (status, reason) = self.status.read(cx).status()?;
        (!name.trim().is_empty()).then(|| {
            butter_core::example::by_hand(
                &self.request,
                &name,
                (*status, reason),
                self.content.clone(),
            )
        })
    }

    fn answer(&mut self, cx: &mut Context<Self>) {
        if let Some(example) = self.example(cx) {
            cx.emit(Written(Box::new(example)));
        }
    }
}

impl Render for NewExample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let shown = examples::content_label(&self.content);
        let content = self.content.clone();
        let kind = ui::button("example-content")
            .outline()
            .accessibility_label(format!("Body type {shown}"))
            .label(shown)
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let menu = menu.accessibility_label("Body type");
                examples::CONTENT.iter().fold(menu, |menu, option| {
                    let (this, pick) = (this.clone(), option.clone());
                    menu.item(
                        PopupMenuItem::new(examples::content_label(option))
                            .checked(*option == content)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.content = pick.clone();
                                    cx.notify();
                                })
                                .ok();
                            }),
                    )
                })
            });
        v_flex()
            .gap_4()
            .child(field("Name", ui::input(&self.name), cx))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(field("Status", self.status.clone(), cx).flex_1().min_w_0())
                    .child(field("Body type", kind, cx)),
            )
    }
}

/// Asks for the name, status and kind of body of a new example of
/// `request`, and calls `written` with it once the dialog has closed.
pub fn new(
    request: Request,
    window: &mut Window,
    cx: &mut App,
    written: impl Fn(Example, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| NewExample::new(request, window, cx));
    let name = form.read(cx).name.clone();
    let written = Rc::new(written);
    window
        .subscribe(&form, cx, move |_, Written(example), window, cx| {
            window.close_dialog(cx);
            written((**example).clone(), window, cx);
        })
        .detach();
    let focus = cx.focus_handle().tab_stop(true);
    ui::open_dialog(window, cx, move |dialog, _, cx| {
        let ready = form.read(cx).example(cx).is_some();
        let enter = form.clone();
        dialog
            .title("New example")
            .child(form.clone())
            .footer(ui::dialog::buttons(
                ui::dialog::ok("Create example", &focus).inactive(!ready),
                cx,
            ))
            .on_ok(move |_, _, cx| {
                enter.update(cx, NewExample::answer);
                false
            })
    });
    focus_name(&name, window, cx);
}
