//! The Body section: a body type, and the editor for that type.
//!
//! Switching type keeps what was typed for the other types until the request
//! is closed, so switching back finds it again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use butter_core::model::{About, Body, BodyFile, FormPart, KeyValue, PartValue};
use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    ClickEvent, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, Styled as _, Subscription, Window, div, px,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::PopupMenuItem;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::actions::FormatBody;
use crate::code_editor::{CodeEditor, CodeEditorEvent};
use crate::kv_table::{KvTable, KvTableEvent, Options, Shape};
use crate::paths::display_path;
use crate::theme;
use crate::ui;
use crate::var_scope::VarScope;

pub const CONTEXT: &str = "BodyEditor";

/// The body types, in menu order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    None,
    Json,
    Xml,
    Text,
    Sparql,
    Form,
    Multipart,
    GraphQl,
    File,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::None,
        Kind::Json,
        Kind::Xml,
        Kind::Text,
        Kind::Sparql,
        Kind::Form,
        Kind::Multipart,
        Kind::GraphQl,
        Kind::File,
    ];

    pub fn of(body: &Body) -> Option<Kind> {
        Some(match body {
            Body::None => Kind::None,
            Body::Json(_) => Kind::Json,
            Body::Xml(_) => Kind::Xml,
            Body::Text(_) => Kind::Text,
            Body::Sparql(_) => Kind::Sparql,
            Body::Form(_) => Kind::Form,
            Body::Multipart(_) => Kind::Multipart,
            Body::GraphQl { .. } => Kind::GraphQl,
            Body::File(_) => Kind::File,
            Body::Unknown(_) => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::None => "No body",
            Kind::Json => "JSON",
            Kind::Xml => "XML",
            Kind::Text => "Text",
            Kind::Sparql => "SPARQL",
            Kind::Form => "Form URL encoded",
            Kind::Multipart => "Multipart form",
            Kind::GraphQl => "GraphQL",
            Kind::File => "File",
        }
    }

    fn empty(self) -> Body {
        match self {
            Kind::None => Body::None,
            Kind::Json => Body::Json(String::new()),
            Kind::Xml => Body::Xml(String::new()),
            Kind::Text => Body::Text(String::new()),
            Kind::Sparql => Body::Sparql(String::new()),
            Kind::Form => Body::Form(Vec::new()),
            Kind::Multipart => Body::Multipart(Vec::new()),
            Kind::GraphQl => Body::GraphQl {
                query: String::new(),
                variables: String::new(),
            },
            Kind::File => Body::File(Vec::new()),
        }
    }
}

pub enum BodyEditorEvent {
    Changed,
}

/// What edits the current body.
enum Content {
    Nothing,
    Code(Entity<CodeEditor>),
    GraphQl {
        query: Entity<CodeEditor>,
        variables: Entity<CodeEditor>,
    },
    Table(Entity<KvTable>),
    Files,
}

pub struct BodyEditor {
    /// The collection folder, for choosing files.
    root: PathBuf,
    /// The request's variables, for the fields.
    scope: Entity<VarScope>,
    body: Body,
    /// What was typed for the other types.
    stash: HashMap<Kind, Body>,
    content: Content,
    /// Why the last Format didn't work.
    problem: Option<String>,
    subscriptions: Vec<Subscription>,
}

impl EventEmitter<BodyEditorEvent> for BodyEditor {}

impl BodyEditor {
    pub fn new(
        root: PathBuf,
        body: Body,
        scope: Entity<VarScope>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            root,
            scope,
            body,
            stash: HashMap::new(),
            content: Content::Nothing,
            problem: None,
            subscriptions: Vec::new(),
        };
        this.build(window, cx);
        this
    }

    pub fn body(&self) -> &Body {
        &self.body
    }

    /// Shows `body`, as when the request changed on disk. Not reported as an
    /// edit.
    pub fn set_body(&mut self, body: &Body, window: &mut Window, cx: &mut Context<Self>) {
        if &self.body == body {
            return;
        }
        let same_kind = Kind::of(body) == Kind::of(&self.body);
        self.body = body.clone();
        self.problem = None;
        if same_kind {
            self.show(window, cx);
        } else {
            self.build(window, cx);
        }
        cx.notify();
    }

    /// Switches to another body type.
    pub fn set_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if Kind::of(&self.body) == Some(kind) {
            return;
        }
        let next = self.stash.remove(&kind).unwrap_or_else(|| kind.empty());
        let previous = std::mem::replace(&mut self.body, next);
        if let Some(old) = Kind::of(&previous) {
            self.stash.insert(old, previous);
        }
        self.problem = None;
        self.build(window, cx);
        cx.emit(BodyEditorEvent::Changed);
        cx.notify();
    }

    /// Makes the editors for the current body type.
    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.subscriptions.clear();
        let scope = self.scope.clone();
        let mut code = |name, language, text: &str, cx: &mut Context<Self>| {
            cx.new(|cx| CodeEditor::new(name, language, text, Some(scope.clone()), window, cx))
        };
        self.content = match &self.body {
            Body::None | Body::Unknown(_) => Content::Nothing,
            Body::Json(t) => Content::Code(code("Body", "json", t, cx)),
            Body::Xml(t) => Content::Code(code("Body", "html", t, cx)),
            Body::Text(t) | Body::Sparql(t) => Content::Code(code("Body", "", t, cx)),
            Body::GraphQl { query, variables } => Content::GraphQl {
                query: code("Query", "graphql", query, cx),
                variables: code("Variables", "json", variables, cx),
            },
            Body::Form(fields) => {
                let fields = fields.clone();
                Content::Table(cx.new(|cx| {
                    let options = Options::new(Shape::Free, ["Name", "Value"])
                        .vars(scope.clone())
                        .descriptions();
                    KvTable::new("form", options, &fields, window, cx)
                }))
            }
            Body::Multipart(parts) => {
                let pairs: Vec<KeyValue> = parts.iter().map(part_to_pair).collect();
                Content::Table(cx.new(|cx| {
                    let options = Options::new(Shape::Free, ["Name", "Value"])
                        .vars(scope.clone())
                        .descriptions();
                    KvTable::new("multipart", options, &pairs, window, cx)
                }))
            }
            Body::File(_) => Content::Files,
        };
        match &self.content {
            Content::Code(editor) => {
                let sub = cx.subscribe_in(
                    editor,
                    window,
                    |this, _, CodeEditorEvent::Changed, _, cx| {
                        this.code_edited(cx);
                    },
                );
                self.subscriptions.push(sub);
            }
            Content::GraphQl { query, variables } => {
                for editor in [query, variables] {
                    let sub = cx.subscribe_in(
                        editor,
                        window,
                        |this, _, CodeEditorEvent::Changed, _, cx| {
                            this.code_edited(cx);
                        },
                    );
                    self.subscriptions.push(sub);
                }
            }
            Content::Table(table) => {
                let sub = cx.subscribe_in(
                    table,
                    window,
                    |this, table, KvTableEvent::Changed, _, cx| {
                        let pairs = table.read(cx).pairs().to_vec();
                        this.table_edited(pairs, cx);
                    },
                );
                self.subscriptions.push(sub);
            }
            Content::Nothing | Content::Files => {}
        }
    }

    /// Puts the body into the existing editors.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.content, &self.body) {
            (
                Content::Code(editor),
                Body::Json(t) | Body::Xml(t) | Body::Text(t) | Body::Sparql(t),
            ) => {
                let t = t.clone();
                editor.update(cx, |e, cx| e.set_text(&t, window, cx));
            }
            (
                Content::GraphQl { query, variables },
                Body::GraphQl {
                    query: q,
                    variables: v,
                },
            ) => {
                let (q, v) = (q.clone(), v.clone());
                query.update(cx, |e, cx| e.set_text(&q, window, cx));
                variables.update(cx, |e, cx| e.set_text(&v, window, cx));
            }
            (Content::Table(table), Body::Form(fields)) => {
                let fields = fields.clone();
                table.update(cx, |t, cx| t.set_pairs(&fields, window, cx));
            }
            (Content::Table(table), Body::Multipart(parts)) => {
                let pairs: Vec<KeyValue> = parts.iter().map(part_to_pair).collect();
                table.update(cx, |t, cx| t.set_pairs(&pairs, window, cx));
            }
            _ => self.build(window, cx),
        }
    }

    fn code_edited(&mut self, cx: &mut Context<Self>) {
        let body = match (&self.content, &self.body) {
            (Content::Code(editor), body) => {
                let text = editor.read(cx).text(cx);
                match body {
                    Body::Json(_) => Body::Json(text),
                    Body::Xml(_) => Body::Xml(text),
                    Body::Sparql(_) => Body::Sparql(text),
                    _ => Body::Text(text),
                }
            }
            (Content::GraphQl { query, variables }, _) => Body::GraphQl {
                query: query.read(cx).text(cx),
                variables: variables.read(cx).text(cx),
            },
            _ => return,
        };
        self.problem = None;
        self.changed(body, cx);
    }

    fn table_edited(&mut self, pairs: Vec<KeyValue>, cx: &mut Context<Self>) {
        let body = match &self.body {
            Body::Form(_) => Body::Form(pairs),
            Body::Multipart(old) => Body::Multipart(
                pairs
                    .iter()
                    .enumerate()
                    .map(|(ix, pair)| pair_to_part(pair, old.get(ix)))
                    .collect(),
            ),
            _ => return,
        };
        self.changed(body, cx);
    }

    fn changed(&mut self, body: Body, cx: &mut Context<Self>) {
        if body != self.body {
            self.body = body;
            cx.emit(BodyEditorEvent::Changed);
            cx.notify();
        }
    }

    // ----- Files -----

    fn files(&self) -> &[BodyFile] {
        match &self.body {
            Body::File(files) => files,
            _ => &[],
        }
    }

    fn edit_files(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Vec<BodyFile>)) {
        let mut files = self.files().to_vec();
        f(&mut files);
        self.changed(Body::File(files), cx);
    }

    fn add_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if let Body::Multipart(parts) = &this.body {
                    let mut parts = parts.clone();
                    for path in paths {
                        let name = path
                            .file_stem()
                            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
                        parts.push(FormPart {
                            name,
                            value: PartValue::Files(vec![relative_to(&path, &root)]),
                            content_type: None,
                            enabled: true,
                            about: About::default(),
                        });
                    }
                    let pairs: Vec<KeyValue> = parts.iter().map(part_to_pair).collect();
                    if let Content::Table(table) = &this.content {
                        table.update(cx, |t, cx| t.set_pairs(&pairs, window, cx));
                    }
                    this.changed(Body::Multipart(parts), cx);
                    return;
                }
                this.edit_files(cx, |files| {
                    // Only the first enabled file is sent: a new one is
                    // enabled only when nothing else is.
                    let mut enable = !files.iter().any(|f| f.enabled);
                    for path in paths {
                        files.push(BodyFile {
                            path: relative_to(&path, &root),
                            content_type: None,
                            enabled: std::mem::take(&mut enable),
                        });
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    /// Reformats a JSON body. Problems show beside the button.
    /// Whether there is JSON to reformat.
    pub fn can_format(&self) -> bool {
        matches!(
            (&self.content, Kind::of(&self.body)),
            (Content::Code(_), Some(Kind::Json)) | (Content::GraphQl { .. }, _)
        )
    }

    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = match &self.content {
            Content::Code(editor) if editor.read(cx).is_json() => editor.clone(),
            Content::GraphQl { variables, .. } => variables.clone(),
            _ => return,
        };
        self.problem = editor
            .update(cx, |e, cx| e.format(window, cx))
            .err()
            .map(|e| crate::sidebar::sentence(&format!("Can't format: {e}")));
        cx.notify();
    }

    /// The text editors shown, for finding the one with focus.
    pub fn editors(&self) -> Vec<Entity<CodeEditor>> {
        match &self.content {
            Content::Code(e) => vec![e.clone()],
            Content::GraphQl { query, variables } => vec![query.clone(), variables.clone()],
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn code(&self) -> Option<Entity<CodeEditor>> {
        match &self.content {
            Content::Code(e) => Some(e.clone()),
            Content::GraphQl { query, .. } => Some(query.clone()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    // ----- Drawing -----

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = Kind::of(&self.body);
        let label = current.map_or("Other", Kind::label);
        let this = cx.entity().downgrade();
        let can_format = self.can_format();
        h_flex()
            .gap_2()
            .child(
                ui::button("body-kind")
                    .outline()
                    .small()
                    .label(label)
                    .accessibility_label(format!("Body {label}"))
                    .dropdown_caret(true)
                    .dropdown_menu(move |menu, _, _| {
                        let menu = menu.accessibility_label("Body");
                        Kind::ALL.into_iter().fold(menu, |menu, kind| {
                            let this = this.clone();
                            menu.item(
                                PopupMenuItem::new(kind.label())
                                    .checked(current == Some(kind))
                                    .on_click(move |_, window, cx| {
                                        this.update(cx, |this, cx| this.set_kind(kind, window, cx))
                                            .ok();
                                    }),
                            )
                        })
                    }),
            )
            .child(div().flex_1())
            .children(self.problem.clone().map(|problem| {
                div()
                    .text_size(px(12.0))
                    .text_color(cx.theme().danger)
                    .child(problem)
            }))
            .when(can_format, |d| {
                d.child(
                    ui::button("format-body")
                        .ghost()
                        .small()
                        .label("Format")
                        .tooltip_with_action("Format JSON", &FormatBody, Some(CONTEXT))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.format(window, cx);
                        })),
                )
            })
    }

    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, radius) = (theme.border, theme.radius);
        let secondary = theme::colors(cx).text_secondary;
        let rows: Vec<_> = self
            .files()
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                h_flex()
                    .h(px(32.0))
                    .px_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        ui::checkbox(("file-on", ix))
                            .checked(file.enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                let on = *on;
                                this.edit_files(cx, |files| {
                                    // One file is sent: switching one on
                                    // switches the others off.
                                    for (i, f) in files.iter_mut().enumerate() {
                                        f.enabled = if i == ix { on } else { f.enabled && !on };
                                    }
                                });
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("JetBrains Mono")
                            .text_size(px(12.5))
                            .child(display_path(&file.path)),
                    )
                    .children(
                        file.content_type
                            .clone()
                            .map(|t| div().text_size(px(12.0)).text_color(secondary).child(t)),
                    )
                    .child(
                        ui::button(("file-remove", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.edit_files(cx, |files| {
                                    files.remove(ix);
                                });
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        v_flex()
            .gap_2()
            .when(!rows.is_empty(), |d| {
                d.child(
                    v_flex()
                        .border_1()
                        .border_color(border)
                        .rounded(radius)
                        .overflow_hidden()
                        .children(rows),
                )
            })
            .child(h_flex().child(add_file_button(cx)))
    }

    fn render_content(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let (border, radius) = (theme.border, theme.radius);
        let secondary = theme::colors(cx).text_secondary;
        let framed = |editor: &Entity<CodeEditor>| {
            div()
                .flex_1()
                .min_h(px(120.0))
                .border_1()
                .border_color(border)
                .rounded(radius)
                .overflow_hidden()
                .child(editor.clone())
        };
        let label = |text: &'static str| {
            div()
                .text_size(px(11.5))
                .font_semibold()
                .text_color(secondary)
                .child(text)
        };
        match &self.content {
            Content::Nothing => match &self.body {
                Body::Unknown(kind) => div()
                    .text_color(secondary)
                    .child(format!("Body type “{kind}”"))
                    .into_any_element(),
                _ => div().into_any_element(),
            },
            Content::Code(editor) => framed(editor).into_any_element(),
            Content::GraphQl { query, variables } => v_flex()
                .flex_1()
                .gap_2()
                .child(label("Query"))
                .child(framed(query))
                .child(label("Variables"))
                .child(framed(variables).h(px(140.0)).flex_none())
                .into_any_element(),
            Content::Table(table) => v_flex()
                .gap_2()
                .child(table.clone())
                .when(matches!(self.body, Body::Multipart(_)), |d| {
                    d.child(h_flex().child(add_file_button(cx)))
                })
                .into_any_element(),
            Content::Files => self.render_files(cx).into_any_element(),
        }
    }
}

impl Render for BodyEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &FormatBody, window, cx| this.format(window, cx)))
            .size_full()
            .px_3()
            .pb_3()
            .gap_2()
            .child(self.render_toolbar(cx))
            .child(self.render_content(cx))
    }
}

fn add_file_button(cx: &mut Context<BodyEditor>) -> ui::Button {
    ui::button("add-file")
        .small()
        .icon(IconName::Plus)
        .label("Add file…")
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.add_files(window, cx);
        }))
}

/// A path inside the collection as a relative path, any other as given.
fn relative_to(path: &Path, root: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map_or_else(|_| path.to_path_buf(), Path::to_path_buf)
}

/// A multipart part as a table row: files are written `@file(a.png|b.png)`.
pub fn part_to_pair(part: &FormPart) -> KeyValue {
    let value = match &part.value {
        PartValue::Text(text) => text.clone(),
        PartValue::Files(paths) => {
            let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            format!("@file({})", paths.join("|"))
        }
    };
    KeyValue {
        enabled: part.enabled,
        about: part.about.clone(),
        ..KeyValue::new(&part.name, value)
    }
}

/// A table row as a multipart part, keeping the content type of the part
/// that was in its place.
pub fn pair_to_part(pair: &KeyValue, was: Option<&FormPart>) -> FormPart {
    let value = match pair
        .value
        .strip_prefix("@file(")
        .and_then(|v| v.strip_suffix(')'))
    {
        Some(paths) => PartValue::Files(
            paths
                .split('|')
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .collect(),
        ),
        None => PartValue::Text(pair.value.clone()),
    };
    FormPart {
        name: pair.name.clone(),
        value,
        content_type: was
            .filter(|w| w.name == pair.name)
            .and_then(|w| w.content_type.clone()),
        enabled: pair.enabled,
        about: pair.about.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_rows_round_trip() {
        let parts = [
            FormPart {
                name: "photo".into(),
                value: PartValue::Files(vec!["a.png".into(), "b c.png".into()]),
                content_type: Some("image/png".into()),
                enabled: true,
                about: About::default(),
            },
            FormPart {
                name: "caption".into(),
                value: PartValue::Text("hi".into()),
                content_type: None,
                enabled: false,
                about: About::default(),
            },
        ];
        for part in &parts {
            let pair = part_to_pair(part);
            assert_eq!(&pair_to_part(&pair, Some(part)), part);
        }
        assert_eq!(part_to_pair(&parts[0]).value, "@file(a.png|b c.png)");
        // A renamed part drops the old content type.
        let renamed = KeyValue::new("avatar", "@file(a.png)");
        assert_eq!(pair_to_part(&renamed, Some(&parts[0])).content_type, None);
    }

    #[test]
    fn picked_files_inside_the_collection_are_relative() {
        let root = Path::new("/c/shop");
        assert_eq!(
            relative_to(Path::new("/c/shop/f/a.json"), root),
            Path::new("f/a.json")
        );
        assert_eq!(
            relative_to(Path::new("/tmp/a.json"), root),
            Path::new("/tmp/a.json")
        );
    }
}
