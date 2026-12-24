//! The Docs section: the request's notes, shown as Markdown and edited as
//! text.
//!
//! Butter works offline: images in the docs are shown only from files on
//! this machine, never fetched from the web.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    ClickEvent, Context, Entity, EventEmitter, ImageSource, IntoElement, ParentElement as _,
    Render, Resource, SharedUri, Styled as _, Subscription, Window, div,
};
use gpui_component::button::ButtonVariants as _;
use gpui_component::text::TextView;
use gpui_component::{ActiveTheme as _, IconName, Sizable as _, h_flex, v_flex};

use crate::code_editor::{CodeEditor, CodeEditorEvent};
use crate::theme;
use crate::ui;

pub enum DocsEditorEvent {
    Changed,
}

pub struct DocsEditor {
    /// The folder of the request file: relative image paths start there.
    folder: PathBuf,
    docs: Option<String>,
    /// Whether it is a part of a page that scrolls and has the button that
    /// edits it, not a page of its own.
    inline: bool,
    /// The text editor, while editing.
    editing: Option<(Entity<CodeEditor>, Subscription)>,
}

impl EventEmitter<DocsEditorEvent> for DocsEditor {}

impl DocsEditor {
    pub fn new(folder: PathBuf, docs: Option<String>) -> Self {
        Self {
            folder,
            docs,
            inline: false,
            editing: None,
        }
    }

    /// As a part of a page, which draws [`DocsEditor::toggle_button`].
    #[must_use]
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    /// Starts and ends the editing.
    pub fn toggle_button(&self, cx: &mut Context<Self>) -> ui::Button {
        toggle_button(self.is_editing(), self.docs.is_some()).on_click(cx.listener(
            |this, _: &ClickEvent, window, cx| {
                this.toggle_editing(window, cx);
            },
        ))
    }

    pub fn docs(&self) -> Option<&str> {
        self.docs.as_deref()
    }

    /// The text editor, while editing.
    pub fn editor(&self) -> Option<Entity<CodeEditor>> {
        self.editing.as_ref().map(|(editor, _)| editor.clone())
    }

    pub fn set_folder(&mut self, folder: PathBuf) {
        self.folder = folder;
    }

    /// Shows `docs`, as when the request changed on disk. Not reported as an
    /// edit.
    pub fn set_docs(&mut self, docs: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if self.docs.as_deref() == docs {
            return;
        }
        self.docs = docs.map(str::to_owned);
        if let Some((editor, _)) = &self.editing {
            let text = docs.unwrap_or_default().to_owned();
            editor.update(cx, |e, cx| e.set_text(&text, window, cx));
        }
        cx.notify();
    }

    pub fn toggle_editing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            cx.notify();
            return;
        }
        let text = self.docs.clone().unwrap_or_default();
        let editor = cx.new(|cx| CodeEditor::new("Docs", "", &text, None, window, cx));
        let sub = cx.subscribe(&editor, |this, editor, CodeEditorEvent::Changed, cx| {
            let text = editor.read(cx).text(cx);
            // No text means no docs: the docs part leaves the file.
            let docs = (!text.trim().is_empty()).then_some(text);
            if docs != this.docs {
                this.docs = docs;
                cx.emit(DocsEditorEvent::Changed);
                cx.notify();
            }
        });
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.editing = Some((editor, sub));
        cx.notify();
    }
}

/// Where an image in the docs comes from: a file on this machine, or
/// nowhere. Web addresses are never fetched.
pub fn image_source(folder: &Path, uri: &str) -> ImageSource {
    let local = if let Some(path) = uri.strip_prefix("file://") {
        Some(PathBuf::from(path))
    } else if uri.contains("://") || uri.starts_with("data:") || uri.starts_with("//") {
        None
    } else {
        Some(folder.join(uri))
    };
    let path = local.unwrap_or_default();
    ImageSource::Resource(Resource::Path(Arc::from(path.as_path())))
}

impl Render for DocsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, radius) = (theme.border, theme.radius);
        let secondary = theme::colors(cx).text_secondary;
        let editing = self.editing.as_ref().map(|(e, _)| e.clone());
        let page = !self.inline || editing.is_some();
        let toggle = (!self.inline).then(|| self.toggle_button(cx));
        let body = match (editing, &self.docs) {
            (Some(editor), _) => div()
                .flex_1()
                .min_h(gpui::px(200.0))
                .border_1()
                .border_color(border)
                .rounded(radius)
                .overflow_hidden()
                .child(editor)
                .into_any_element(),
            (None, Some(docs)) => {
                let folder = self.folder.clone();
                TextView::markdown("docs", docs.clone())
                    .image_source(move |uri: &SharedUri| image_source(&folder, uri))
                    .selectable(true)
                    .into_any_element()
            }
            (None, None) => div()
                .text_color(secondary)
                .child("No docs")
                .into_any_element(),
        };
        v_flex()
            .when(page, |d| d.size_full().pb_3())
            .px_3()
            .gap_2()
            .children(toggle.map(|toggle| h_flex().justify_end().child(toggle)))
            .child(body)
    }
}

/// "Done" while editing, "Edit" with docs, "Write docs" without.
fn toggle_button(editing: bool, has_docs: bool) -> ui::Button {
    let button = ui::button("docs-toggle").ghost().small();
    if editing {
        button.icon(IconName::Check).label("Done")
    } else if has_docs {
        button.label("Edit")
    } else {
        button.label("Write docs")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path_of(source: &ImageSource) -> PathBuf {
        match source {
            ImageSource::Resource(Resource::Path(p)) => p.to_path_buf(),
            _ => panic!("not a file"),
        }
    }

    #[test]
    fn images_never_come_from_the_web() {
        let folder = Path::new("/c/shop/orders");
        for uri in [
            "https://example.test/a.png",
            "http://x/y.png",
            "//cdn.test/z.png",
            "data:image/png;base64,AAAA",
        ] {
            assert_eq!(path_of(&image_source(folder, uri)), PathBuf::new(), "{uri}");
        }
        assert_eq!(
            path_of(&image_source(folder, "img/flow.png")),
            Path::new("/c/shop/orders/img/flow.png")
        );
        assert_eq!(
            path_of(&image_source(folder, "file:///tmp/a.png")),
            Path::new("/tmp/a.png")
        );
    }
}
