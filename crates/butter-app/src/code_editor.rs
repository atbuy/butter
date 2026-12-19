//! A multi-line code field for bodies: syntax colours, line numbers,
//! brackets and quotes closed as they are typed, the bracket matching the one
//! at the caret framed, and JSON formatting.

use gpui::AppContext as _;
use gpui::{
    App, Context, Entity, EventEmitter, Focusable as _, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, px,
};
use gpui_component::input::{
    Editor, EditorState, InputEvent, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};

use crate::theme;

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
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<CodeEditorEvent> for CodeEditor {}

impl CodeEditor {
    /// An editor for `language` (`json`, `graphql`, `html`, or `""` for plain
    /// text) holding `text`.
    pub fn new(
        language: &'static str,
        text: &str,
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
        let edits = cx.subscribe(&state, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.emit(CodeEditorEvent::Changed);
            }
        });
        // The caret moving re-renders the editor: look for brackets then.
        let caret = cx.observe(&state, |this: &mut Self, _, cx| this.frame_brackets(cx));
        Self {
            state,
            language,
            brackets,
            framed: None,
            _subscriptions: [edits, caret],
        }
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
}

impl Render for CodeEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family("JetBrains Mono")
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
