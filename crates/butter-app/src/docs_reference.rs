//! What a request takes and answers with, under its Markdown in the Docs
//! section: its parameters, headers and body, and its saved examples. Made
//! from the request as it is now, so there is nothing to keep up to date.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use butter_core::collection::RequestFile;
use butter_core::http::format_size;
use butter_core::model::{About, Body, ContentKind, Example, KeyValue, Request};
use butter_core::vars::placeholders;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    Focusable as _, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledText, Subscription, Task, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::tab::TabBar;
use gpui_component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};

use crate::body_editor::{Kind, part_to_pair};
use crate::doc_view::{DocView, LINE_HEIGHT};
use crate::example_view::bytes_in;
use crate::request_view::{RequestView, Section, section_tab};
use crate::response_text;
use crate::sidebar::sentence;
use crate::theme;
use crate::ui;

/// The most a body takes up; a longer one scrolls.
const CODE_HEIGHT: f32 = 230.0;
/// The least, so there is room to search in it.
const LEAST_CODE_HEIGHT: f32 = 64.0;

pub enum ReferenceEvent {
    /// Open the example at this place in a tab.
    OpenExample(usize),
    Notice(String),
}

/// The part of the open example that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Body,
    Headers,
}

/// A text of the body: a GraphQL one has two.
struct Code {
    label: &'static str,
    text: String,
    view: Entity<DocView>,
}

pub struct Reference {
    root: PathBuf,
    path: PathBuf,
    lists: [(&'static str, Vec<KeyValue>); 3],
    body: Body,
    code: Vec<Code>,
    examples: Vec<Example>,
    /// Why the examples can't be read, when they can't.
    problem: Option<SharedString>,
    /// The example whose response is shown.
    open: Option<usize>,
    answer: Answer,
    answer_code: Option<Entity<DocView>>,
    /// The examples were read at least once.
    read: bool,
    reading: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<ReferenceEvent> for Reference {}

impl Reference {
    /// The reference of the request shown in `view`, now `request`, which it
    /// follows while the Docs section is shown.
    pub fn new(
        root: PathBuf,
        path: PathBuf,
        request: &Request,
        view: &Entity<RequestView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(view, |this, view, cx| {
            let view = view.read(cx);
            if view.section() == Section::Docs {
                let (request, path) = (view.draft().clone(), view.path().to_owned());
                this.follow(&request, &path, cx);
            }
        });
        let mut this = Self {
            root,
            path,
            lists: [
                ("Path", Vec::new()),
                ("Query", Vec::new()),
                ("Headers", Vec::new()),
            ],
            body: Body::None,
            code: Vec::new(),
            examples: Vec::new(),
            problem: None,
            open: None,
            answer: Answer::Body,
            answer_code: None,
            read: false,
            reading: Task::ready(()),
            _subscription: subscription,
        };
        this.show(request, cx);
        this.read_examples(cx);
        this
    }

    fn follow(&mut self, request: &Request, path: &Path, cx: &mut Context<Self>) {
        self.show(request, cx);
        if self.path != path {
            path.clone_into(&mut self.path);
            self.read_examples(cx);
        }
    }

    fn show(&mut self, request: &Request, cx: &mut Context<Self>) {
        let now = [&request.path_params, &request.query, &request.headers];
        for ((_, list), now) in self.lists.iter_mut().zip(now) {
            let named = now.iter().filter(|p| !p.name.trim().is_empty());
            if !named.clone().eq(list.iter()) {
                *list = named.cloned().collect();
                cx.notify();
            }
        }
        if self.body == request.body {
            return;
        }
        self.body = request.body.clone();
        let texts: Vec<(&'static str, String, Option<&str>)> = match &self.body {
            Body::Json(text) => vec![("Body", text.clone(), Some("application/json"))],
            Body::Xml(text) => vec![("Body", text.clone(), Some("application/xml"))],
            Body::Text(text) | Body::Sparql(text) => vec![("Body", text.clone(), None)],
            Body::GraphQl { query, variables } => vec![
                ("Query", query.clone(), None),
                ("Variables", variables.clone(), Some("application/json")),
            ],
            _ => Vec::new(),
        };
        self.code = texts
            .into_iter()
            .filter(|(_, text, _)| !text.trim().is_empty())
            .map(|(label, text, media)| Code {
                label,
                view: code_view(label, &text, media, cx),
                text,
            })
            .collect();
        cx.notify();
    }

    /// Reads the saved examples, again when the file changed.
    pub fn read_examples(&mut self, cx: &mut Context<Self>) {
        let file = self.root.join(&self.path);
        self.reading = cx.spawn(async move |this, cx| {
            let read = cx
                .background_spawn(async move { RequestFile::open(file)?.examples() })
                .await;
            let (examples, problem) = match read {
                Ok(examples) => (examples, None),
                Err(err) => (Vec::new(), Some(sentence(&err.to_string()).into())),
            };
            this.update(cx, |this, cx| {
                this.problem = problem;
                this.show_examples(examples, cx);
                cx.notify();
            })
            .ok();
        });
    }

    fn show_examples(&mut self, examples: Vec<Example>, cx: &mut Context<Self>) {
        if self.read && self.examples == examples {
            return;
        }
        let open = self.open.map(|ix| self.examples[ix].name.clone());
        self.examples = examples;
        let open = match open {
            Some(name) => self.examples.iter().position(|e| e.name == name),
            None if !self.read && !self.examples.is_empty() => Some(0),
            None => None,
        };
        self.read = true;
        self.show_answer(open, cx);
    }

    /// Shows the response of the example at `open`, or of none.
    fn show_answer(&mut self, open: Option<usize>, cx: &mut Context<Self>) {
        self.open = open;
        let example = open.and_then(|ix| self.examples.get(ix));
        self.answer_code = example
            .map(|e| &e.response)
            .filter(|r| r.content != ContentKind::Binary && !r.body.trim().is_empty())
            .map(|r| (r.body.clone(), r.media().to_owned()))
            .map(|(text, media)| code_view("Example response", &text, Some(&media), cx));
        cx.notify();
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        let open = (self.open != Some(ix)).then_some(ix);
        self.show_answer(open, cx);
    }

    /// Whether there is nothing to show.
    pub fn is_empty(&self) -> bool {
        self.examples.is_empty()
            && self.problem.is_none()
            && matches!(self.body, Body::None)
            && self.lists.iter().all(|(_, list)| list.is_empty())
    }

    #[cfg(test)]
    pub fn problem(&self) -> Option<String> {
        self.problem.as_ref().map(ToString::to_string)
    }

    #[cfg(test)]
    pub fn answer_code(&self) -> Option<Entity<DocView>> {
        self.answer_code.clone()
    }

    #[cfg(test)]
    pub fn open_example(&self) -> Option<&str> {
        self.open.map(|ix| self.examples[ix].name.as_str())
    }
}

/// A read-only view of `text`, laid out as responses are.
pub(crate) fn code_view(
    name: &'static str,
    text: &str,
    media: Option<&str>,
    cx: &mut App,
) -> Entity<DocView> {
    let doc = response_text::pretty(text.as_bytes(), media, &[])
        .unwrap_or_else(|| response_text::plain(text));
    cx.new(|cx| DocView::new(name, Arc::new(doc), true, cx))
}

// ----- Drawing -----

/// A heading with what goes beside it.
fn heading(title: &'static str, cx: &App) -> gpui::Div {
    h_flex().h(px(26.0)).gap_2p5().child(
        div()
            .id(title)
            .role(Role::Heading)
            .aria_label(title)
            .aria_level(2)
            .text_size(px(13.0))
            .font_semibold()
            .text_color(cx.theme().foreground)
            .child(title),
    )
}

fn boxed(title: &'static str, cx: &App) -> gpui::Stateful<gpui::Div> {
    v_flex()
        .id((title, 0usize))
        .role(Role::List)
        .aria_label(title)
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius)
        .overflow_hidden()
}

/// What a pair is for: its name, type and value, and the description below.
fn pair_row(ix: usize, pair: &KeyValue, cx: &App) -> AnyElement {
    let colors = theme::colors(cx);
    let About {
        description,
        kind,
        required,
    } = &pair.about;
    let value: SharedString = pair.value.replace('\n', " ").into();
    let variable = HighlightStyle {
        color: Some(colors.variable),
        ..HighlightStyle::default()
    };
    let marks: Vec<_> = placeholders(&value)
        .into_iter()
        .map(|p| (p.range, variable))
        .collect();
    let mut spoken = vec![pair.name.clone(), pair.about.facts(), value.to_string()];
    if !pair.enabled {
        spoken.push("not sent".to_owned());
    }
    spoken.push(description.clone());
    spoken.retain(|part| !part.is_empty());
    v_flex()
        .id(("parameter", ix))
        .role(Role::ListItem)
        .aria_label(spoken.join(", "))
        .px_2p5()
        .py_2()
        .gap_0p5()
        .when(ix > 0, |d| d.border_t_1().border_color(cx.theme().border))
        .child(
            h_flex()
                .gap_3()
                .justify_between()
                .child(
                    h_flex()
                        .min_w_0()
                        .flex_wrap()
                        .gap_x(px(9.0))
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .font_weight(FontWeight::BOLD)
                                .text_size(px(12.5))
                                .child(pair.name.clone()),
                        )
                        .when(!kind.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colors.text_secondary)
                                    .child(kind.clone()),
                            )
                        })
                        .when(*required, |d| {
                            d.child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colors.status_client_error)
                                    .child("required"),
                            )
                        }),
                )
                .child(
                    div()
                        .min_w(px(48.0))
                        .max_w(px(180.0))
                        .flex_none()
                        .truncate()
                        .text_right()
                        .font_family("JetBrains Mono")
                        .text_size(px(12.5))
                        .text_color(colors.text_secondary)
                        .when(!pair.enabled, gpui::Styled::line_through)
                        .child(StyledText::new(value).with_highlights(marks)),
                ),
        )
        .when(!description.is_empty(), |d| {
            d.child(
                div()
                    .text_size(px(12.5))
                    .text_color(colors.text_secondary)
                    .child(description.clone()),
            )
        })
        .into_any_element()
}

fn note(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .px_2p5()
        .py_2()
        .text_color(theme::colors(cx).text_secondary)
        .child(text.into())
}

/// A text at its own height, up to the most one takes here.
fn code(view: &Entity<DocView>, window: &Window, cx: &App) -> gpui::Div {
    code_up_to(CODE_HEIGHT, view, window, cx)
}

/// A text at its own height, up to `most`; a longer one scrolls.
pub(crate) fn code_up_to(
    most: f32,
    view: &Entity<DocView>,
    window: &Window,
    cx: &App,
) -> gpui::Div {
    #[allow(clippy::cast_precision_loss)]
    let lines = view.read(cx).doc().len() as f32 * LINE_HEIGHT;
    let focused = view.focus_handle(cx).is_focused(window);
    div()
        .h(px((lines + 16.0).clamp(LEAST_CODE_HEIGHT, most)))
        .py_1()
        .border_1()
        .border_color(if focused {
            cx.theme().ring
        } else {
            gpui::transparent_black()
        })
        .child(view.clone())
}

impl Reference {
    fn render_body(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = match &self.body {
            Body::None => return None,
            Body::Unknown(kind) => kind.clone(),
            body => Kind::of(body)?.label().to_owned(),
        };
        let pairs = match &self.body {
            Body::Form(fields) => fields.clone(),
            Body::Multipart(parts) => parts.iter().map(part_to_pair).collect(),
            Body::File(files) => files
                .iter()
                .map(|f| KeyValue {
                    enabled: f.enabled,
                    ..KeyValue::new(
                        f.path.display().to_string(),
                        f.content_type.clone().unwrap_or_default(),
                    )
                })
                .collect(),
            _ => Vec::new(),
        };
        let secondary = theme::colors(cx).text_secondary;
        let border = cx.theme().border;
        let several = self.code.len() > 1;
        let rows: Vec<AnyElement> = pairs
            .iter()
            .filter(|p| !p.name.trim().is_empty())
            .enumerate()
            .map(|(ix, pair)| pair_row(ix, pair, cx))
            .collect();
        let empty = rows.is_empty() && self.code.is_empty();
        Some(
            v_flex()
                .gap_1p5()
                .child(
                    heading("Body", cx)
                        .child(div().text_color(secondary).child(kind))
                        .child(div().flex_1())
                        .when(!self.code.is_empty(), |d| {
                            d.child(
                                ui::button("copy-docs-body")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Copy)
                                    .accessibility_label("Copy the body")
                                    .tooltip("Copy the body")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        if let Some(code) = this.code.first() {
                                            let text = ClipboardItem::new_string(code.text.clone());
                                            cx.write_to_clipboard(text);
                                            cx.emit(ReferenceEvent::Notice("Copied.".to_owned()));
                                        }
                                    })),
                            )
                        }),
                )
                .child(
                    boxed("Body", cx)
                        .children(rows)
                        .children(self.code.iter().enumerate().map(|(ix, part)| {
                            v_flex()
                                .bg(theme::colors(cx).panel)
                                .when(ix > 0, |d| d.border_t_1().border_color(border))
                                .when(several, |d| {
                                    d.child(
                                        div()
                                            .px_2p5()
                                            .pt_1p5()
                                            .text_size(px(12.0))
                                            .text_color(secondary)
                                            .child(part.label),
                                    )
                                })
                                .child(code(&part.view, window, cx))
                        }))
                        .when(empty, |d| d.child(note("Empty", cx))),
                )
                .into_any_element(),
        )
    }

    fn render_example(
        &self,
        ix: usize,
        example: &Example,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let (border, hover, ring) = (theme.border, theme.colors.list_hover, theme.ring);
        let secondary = theme::colors(cx).text_secondary;
        let open = self.open == Some(ix);
        let status = example.response.status;
        let spoken = status.map_or_else(String::new, |s| format!("{s} "));
        let description = example.description.clone().unwrap_or_default();
        let caret = if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        };
        let row = h_flex()
            .id(("docs-example", ix))
            .debug_selector(move || format!("docs-example-{ix}"))
            .role(Role::Button)
            .aria_label(format!("{spoken}{}", example.name))
            .aria_expanded(open)
            .tab_index(0)
            .cursor_pointer()
            .items_start()
            .gap_2()
            .px_2p5()
            .py_2()
            .border_1()
            .border_color(gpui::transparent_black())
            .hover(|d| d.bg(hover))
            .focus_visible(|d| d.border_color(ring))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.toggle(ix, cx)))
            .child(
                Icon::new(caret)
                    .xsmall()
                    .flex_none()
                    .mt(px(3.0))
                    .text_color(secondary),
            )
            .child(
                h_flex()
                    .w(px(ui::BADGE_COLUMN_WIDTH))
                    .flex_none()
                    .child(ui::status_badge(status, cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(example.name.clone())
                    .when(!description.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(secondary)
                                .child(description),
                        )
                    }),
            );
        v_flex()
            .id(("docs-response", ix))
            .role(Role::ListItem)
            .aria_label(example.name.clone())
            .when(ix > 0, |d| d.border_t_1().border_color(border))
            .child(row)
            .when(open, |d| {
                d.child(self.render_answer(ix, example, window, cx))
            })
            .into_any_element()
    }

    fn render_answer(
        &self,
        ix: usize,
        example: &Example,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let response = &example.response;
        let border = cx.theme().border;
        let radius = cx.theme().radius;
        let panel = theme::colors(cx).panel;
        let framed = || {
            v_flex()
                .border_1()
                .border_color(border)
                .rounded(radius)
                .overflow_hidden()
        };
        let content = match (self.answer, &self.answer_code) {
            (Answer::Headers, _) if response.headers.is_empty() => {
                framed().child(note("No headers", cx))
            }
            (Answer::Headers, _) => framed().children(
                response
                    .headers
                    .iter()
                    .enumerate()
                    .map(|(ix, header)| pair_row(ix, header, cx)),
            ),
            (Answer::Body, Some(view)) => framed()
                .bg(panel)
                .child(code(view, window, cx).debug_selector(|| "docs-answer-code".to_owned())),
            (Answer::Body, None) if response.content == ContentKind::Binary => {
                let size = format_size(bytes_in(&response.body));
                framed().child(note(format!("{size} of {}", response.media()), cx))
            }
            (Answer::Body, None) => framed().child(note("No body", cx)),
        };
        v_flex()
            .pl(px(33.0))
            .pr_2p5()
            .pb_2p5()
            .gap_2()
            .child(
                TabBar::new(("docs-answer", ix))
                    .underline()
                    .selected_index(usize::from(self.answer == Answer::Headers))
                    .children([
                        section_tab("Body", 0, false, cx),
                        section_tab("Headers", response.headers.len(), false, cx),
                    ])
                    .on_click(cx.listener(|this, ix: &usize, _, cx| {
                        this.answer = if *ix == 0 {
                            Answer::Body
                        } else {
                            Answer::Headers
                        };
                        cx.notify();
                    }))
                    .suffix(
                        ui::button("open-docs-example")
                            .outline()
                            .xsmall()
                            .label("Open example")
                            .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(ReferenceEvent::OpenExample(ix));
                            })),
                    ),
            )
            .child(content)
    }
}

impl Render for Reference {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut parts: Vec<AnyElement> = Vec::new();
        for (title, list) in self.lists.iter().filter(|(_, list)| !list.is_empty()) {
            let rows = list
                .iter()
                .enumerate()
                .map(|(ix, pair)| pair_row(ix, pair, cx));
            parts.push(
                v_flex()
                    .gap_1p5()
                    .child(heading(title, cx))
                    .child(boxed(title, cx).children(rows))
                    .into_any_element(),
            );
        }
        parts.extend(self.render_body(window, cx));
        if !self.examples.is_empty() || self.problem.is_some() {
            let problem = self.problem.clone().map(|problem| note(problem, cx));
            let rows: Vec<AnyElement> = self
                .examples
                .iter()
                .enumerate()
                .map(|(ix, example)| self.render_example(ix, example, window, cx))
                .collect();
            parts.push(
                v_flex()
                    .gap_1p5()
                    .child(heading("Responses", cx))
                    .child(boxed("Responses", cx).children(problem).children(rows))
                    .into_any_element(),
            );
        }
        v_flex().gap(px(18.0)).children(parts)
    }
}
