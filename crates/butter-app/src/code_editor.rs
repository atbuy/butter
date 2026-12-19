//! A multi-line code field for bodies: syntax colours, line numbers,
//! brackets and quotes closed as they are typed, the bracket matching the one
//! at the caret framed, and JSON formatting. Given the request's variables,
//! it also colours `{{variables}}`, completes their names after `{{` and
//! shows where one is set when the pointer rests on it.

use std::rc::Rc;

use anyhow::Result;
use butter_core::vars::{open_placeholder, placeholders};
use gpui::AppContext as _;
use gpui::{
    App, Context, Entity, EventEmitter, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::input::{
    CompletionProvider, Editor, EditorState, HoverProvider, InputEvent, RangeDecoration,
    RangeDecorationCollection, RangeDecorationStyle, TextDecorationCollection,
};
use gpui_component::{Rope, RopeExt as _};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Documentation, Hover, HoverContents, MarkupContent, MarkupKind, TextEdit,
};

use crate::theme;
use crate::var_scope::{self, VarScope, short_value};

pub enum CodeEditorEvent {
    /// The text was edited.
    Changed,
}

pub struct CodeEditor {
    state: Entity<EditorState>,
    language: &'static str,
    /// The frames around the matching brackets.
    brackets: RangeDecorationCollection,
    /// The bracket pair last framed, to skip redrawing when it hasn't moved.
    framed: Option<(usize, usize)>,
    /// The request's variables, and the colours of the placeholders.
    vars: Option<(Entity<VarScope>, TextDecorationCollection)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CodeEditorEvent> for CodeEditor {}

impl CodeEditor {
    /// An editor for `language` (`json`, `graphql`, `html`, or `""` for plain
    /// text) holding `text`.
    pub fn new(
        language: &'static str,
        text: &str,
        scope: Option<Entity<VarScope>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .soft_wrap(false);
            state.set_value(text.to_owned(), window, cx);
            state
        });
        let brackets = state.update(cx, |state, cx| {
            state.create_range_decorations_collection(Vec::new(), cx)
        });
        let edits = cx.subscribe(&state, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.colour_variables(cx);
                cx.emit(CodeEditorEvent::Changed);
            }
        });
        // The caret moving re-renders the editor: look for brackets then.
        let caret = cx.observe(&state, |this: &mut Self, _, cx| this.frame_brackets(cx));
        let mut subscriptions = vec![edits, caret];
        let vars = scope.map(|scope| {
            state.update(cx, |state, _| {
                let lsp = state.lsp_mut();
                lsp.completion_provider = Some(Rc::new(VarCompletions(scope.clone())));
                lsp.hover_provider = Some(Rc::new(VarHover(scope.clone())));
            });
            let colours = state.update(cx, |state, cx| {
                state.create_decorations_collection(Vec::new(), cx)
            });
            subscriptions.push(cx.observe(&scope, |this: &mut Self, _, cx| {
                this.colour_variables(cx);
            }));
            (scope, colours)
        });
        let mut this = Self {
            state,
            language,
            brackets,
            framed: None,
            vars,
            _subscriptions: subscriptions,
        };
        this.colour_variables(cx);
        this
    }

    fn colour_variables(&mut self, cx: &mut Context<Self>) {
        let Some((scope, colours)) = &self.vars else {
            return;
        };
        let text = self.state.read(cx).value();
        let decorations = var_scope::decorations(&text, scope.read(cx), cx);
        colours.set(decorations, cx);
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    /// Replaces the text, as when the request changed on disk. Not reported
    /// as an edit.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.text(cx) != text {
            self.state
                .update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
            self.colour_variables(cx);
        }
    }

    pub fn is_json(&self) -> bool {
        self.language == "json"
    }

    /// Reformats JSON. Can be undone. Returns why when the text can't be
    /// formatted, leaving it as it is.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let text = self.text(cx);
        let formatted = butter_core::json_format::format(&text).map_err(|e| e.to_string())?;
        if formatted != text {
            self.state
                .update(cx, |state, cx| state.replace_all(formatted, window, cx));
        }
        Ok(())
    }

    pub fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.state.focus_handle(cx)
    }

    fn frame_brackets(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let pair = matching_bracket(&text, cursor);
        if pair == self.framed {
            return;
        }
        self.framed = pair;
        let color = theme::colors(cx).accent_text;
        let frames = pair
            .into_iter()
            .flat_map(|(a, b)| [a, b])
            .map(|at| {
                RangeDecoration::new(at..at + 1)
                    .with_style(RangeDecorationStyle::Frame)
                    .with_color(color)
            })
            .collect();
        self.brackets.set(frames, cx);
    }

    #[cfg(test)]
    pub fn framed(&self) -> Option<(usize, usize)> {
        self.framed
    }

    #[cfg(test)]
    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }
}

/// The line holding byte `offset`, as text, and where it starts.
fn line_at(text: &Rope, offset: usize) -> (String, usize) {
    let row = text.offset_to_point(offset).row;
    (
        text.slice_line(row).to_string(),
        text.line_start_offset(row),
    )
}

/// Variable names after `{{`.
struct VarCompletions(Entity<VarScope>);

impl CompletionProvider for VarCompletions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let (line, start) = line_at(text, offset);
        let Some(open) = open_placeholder(&line, offset - start) else {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        };
        let range = lsp_types::Range::new(
            text.offset_to_position(start + open.replace.start),
            text.offset_to_position(start + open.replace.end),
        );
        let items = self
            .0
            .read(cx)
            .complete(&line[open.typed])
            .into_iter()
            .map(|(name, def)| CompletionItem {
                kind: Some(CompletionItemKind::VARIABLE),
                detail: Some(
                    def.value
                        .as_deref()
                        .map_or_else(|| "set while running".to_owned(), short_value),
                ),
                documentation: Some(Documentation::String(def.source.to_string())),
                text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                    range,
                    new_text: format!("{name}}}}}"),
                })),
                label: name,
                ..CompletionItem::default()
            })
            .collect();
        Task::ready(Ok(CompletionResponse::Array(items)))
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        !new_text.is_empty()
            && new_text
                .chars()
                .all(|c| c == '{' || c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'))
    }
}

/// Where the variable under the pointer is set.
struct VarHover(Entity<VarScope>);

impl HoverProvider for VarHover {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let (line, start) = line_at(text, offset);
        let at = offset - start;
        let hover = placeholders(&line)
            .into_iter()
            .find(|p| p.range.start <= at && at < p.range.end)
            .map(|p| Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: var_scope::hover_markdown(&p.name, self.0.read(cx)),
                }),
                range: Some(lsp_types::Range::new(
                    text.offset_to_position(start + p.range.start),
                    text.offset_to_position(start + p.range.end),
                )),
            });
        Task::ready(Ok(hover))
    }
}

impl Render for CodeEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family("JetBrains Mono")
            .font_features(gpui::FontFeatures::disable_ligatures())
            .text_size(px(12.5))
            .child(Editor::new(&self.state).h_full())
    }
}

/// The byte offsets of the bracket next to the caret (just after it is
/// preferred, then just before) and of its partner. Brackets inside strings
/// don't count, and a `{{variable}}` is not a bracket.
pub fn matching_bracket(text: &str, cursor: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let is_bracket = |at: usize| bytes.get(at).is_some_and(|b| b"{}[]()".contains(b));
    let candidates = [Some(cursor), cursor.checked_sub(1)];
    let pairs = bracket_pairs(text);
    candidates
        .into_iter()
        .flatten()
        .filter(|&at| is_bracket(at))
        .find_map(|at| {
            pairs
                .iter()
                .find(|(open, close)| *open == at || *close == at)
                .map(|&(open, close)| {
                    if open == at {
                        (open, close)
                    } else {
                        (close, open)
                    }
                })
        })
}

/// Every matched pair of brackets outside strings and `{{variables}}`.
fn bracket_pairs(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut pairs = Vec::new();
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            match b {
                b'\\' => i += 1,
                b'"' | b'\n' => in_string = false,
                _ => {}
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' if bytes.get(i + 1) == Some(&b'{') => {
                if let Some(end) = text[i..].find("}}") {
                    i += end + 2;
                    continue;
                }
            }
            b'{' | b'[' | b'(' => open.push((b, i)),
            b'}' | b']' | b')' => {
                let want = match b {
                    b'}' => b'{',
                    b']' => b'[',
                    _ => b'(',
                };
                if let Some(&(o, at)) = open.last()
                    && o == want
                {
                    open.pop();
                    pairs.push((at, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brackets_match_beside_the_caret() {
        let text = r#"{"a": [1, {"b": "}"}]}"#;
        // Caret just before the outer `{`.
        assert_eq!(matching_bracket(text, 0), Some((0, 21)));
        // Caret just after the `[`.
        let open = text.find('[').unwrap();
        assert_eq!(
            matching_bracket(text, open + 1),
            Some((open, text.rfind(']').unwrap()))
        );
        // The `}` in the string isn't a bracket.
        let inner = text.find("{\"b").unwrap();
        assert_eq!(matching_bracket(text, inner), Some((inner, inner + 9)));
        // Nothing next to the caret.
        assert_eq!(matching_bracket(text, 3), None);
    }

    #[test]
    fn variables_are_not_brackets() {
        let text = r#"{"id": {{userId}}}"#;
        assert_eq!(matching_bracket(text, 0), Some((0, text.len() - 1)));
        assert_eq!(matching_bracket(text, 8), None);
    }
}
