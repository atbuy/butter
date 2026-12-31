//! A multi-line code field for bodies: syntax colours, line numbers,
//! brackets and quotes closed as they are typed, the bracket matching the one
//! at the caret framed, and JSON formatting. Given the request's variables,
//! it also colours `{{variables}}`, completes their names after `{{` and
//! shows where one is set when the pointer rests on it.
//!
//! With Vim keys on, each editor has its own Vim: a block caret, the mode
//! and the command line in the status bar, and `:w`, `:q` and `:q!` for
//! saving and leaving.

use std::ops::Range;
use std::rc::Rc;

use anyhow::Result;
use butter_core::vars::{open_placeholder, placeholders};
use butter_vim::{Buffer, Host, Key, Mode, Request, Vim};
use gpui::AppContext as _;
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, Focusable as _, Hsla, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Task, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    CompletionProvider, Editor, EditorState, HoverProvider, InputEvent, RangeDecoration,
    RangeDecorationCollection, RangeDecorationStyle, TextDecorationCollection,
};
use gpui_component::{Rope, RopeExt as _};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Documentation, Hover, HoverContents, MarkupContent, MarkupKind, TextEdit,
};

use crate::actions::{LeaveEditor, RevertEditor, SaveRequest};
use crate::theme;
use crate::var_scope::{self, VarScope};
use crate::vim_mode;

pub enum CodeEditorEvent {
    /// The text was edited.
    Changed,
}

pub struct CodeEditor {
    state: Entity<EditorState>,
    /// What screen readers call it.
    name: &'static str,
    language: &'static str,
    /// The frames around the matching brackets.
    brackets: RangeDecorationCollection,
    /// The bracket pair last framed, to skip redrawing when it hasn't moved.
    framed: Option<(usize, usize)>,
    /// The request's variables, and the colours of the placeholders.
    vars: Option<(Entity<VarScope>, TextDecorationCollection)>,
    /// Vim keys, when they are on.
    vim: Option<VimState>,
    _subscriptions: Vec<Subscription>,
}

struct VimState {
    vim: Vim,
    /// The block caret, the visual selection and the search matches.
    marks: RangeDecorationCollection,
}

/// Search matches shown at most, so a search for `.` in a large body
/// doesn't slow typing.
const MAX_MATCHES_SHOWN: usize = 5000;

impl EventEmitter<CodeEditorEvent> for CodeEditor {}

impl CodeEditor {
    /// An editor for `language` (`json`, `graphql`, `html`, or `""` for plain
    /// text) holding `text`.
    pub fn new(
        name: &'static str,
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
        let caret = cx.observe_in(&state, window, |this: &mut Self, _, window, cx| {
            this.frame_brackets(cx);
            this.vim_follows(window, cx);
        });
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
            subscriptions.push(cx.observe_global::<theme::Colors>(Self::colour_variables));
            (scope, colours)
        });
        // Every editor has Vim's state, so Vim keys can be switched on and
        // off while editors are open.
        let vim = Some({
            let focus = state.focus_handle(cx);
            subscriptions.push(cx.on_focus_in(&focus, window, |this, window, cx| {
                this.show_vim(window, cx);
            }));
            subscriptions.push(cx.on_focus_out(&focus, window, |this, _, window, cx| {
                this.left(window, cx);
            }));
            vim_mode::register(cx.entity().downgrade(), cx);
            let marks = state.update(cx, |state, cx| {
                state.create_range_decorations_collection(Vec::new(), cx)
            });
            let mut vim = Vim::new();
            vim.start(&Buffer::new(text, 0));
            VimState { vim, marks }
        });
        let mut this = Self {
            state,
            name,
            language,
            brackets,
            framed: None,
            vars,
            vim,
            _subscriptions: subscriptions,
        };
        this.colour_variables(cx);
        this
    }

    /// Completes and explains as `help` says, in place of variables.
    pub fn set_help<H: CompletionProvider + HoverProvider + 'static>(
        &mut self,
        help: Rc<H>,
        cx: &mut Context<Self>,
    ) {
        self.state.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.completion_provider = Some(help.clone());
            lsp.hover_provider = Some(help);
        });
    }

    /// Whether typing goes to the editor: in insert mode, or with Vim keys
    /// off.
    pub fn is_typing(&self, cx: &App) -> bool {
        !vim_mode::is_on(cx)
            || self
                .vim
                .as_ref()
                .is_none_or(|v| matches!(v.vim.mode(), Mode::Insert | Mode::Replace))
    }

    /// Handles a key with Vim. False when the editor should have it, as
    /// typing in insert mode.
    pub fn vim_key(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(vim) = &mut self.vim else {
            return false;
        };
        let (text, cursor, selected, view) = {
            let state = self.state.read(cx);
            (
                state.value().to_string(),
                state.cursor(),
                state.selected_range(),
                state.visible_row_range(),
            )
        };
        let mut buf = Buffer::new(text.clone(), cursor);
        if !selected.is_empty() {
            if key == Key::Backspace && matches!(vim.vim.mode(), Mode::Insert) {
                // Removes what is selected.
                return false;
            }
            vim.vim.select(&mut buf, selected);
        }
        let mut host = EditorHost {
            cx,
            view: view.map(|rows| (rows.start, rows.end.saturating_sub(1))),
            scroll: Scrolling::None,
        };
        let response = vim.vim.key(key, &mut buf, &mut host);
        let scroll = host.scroll;
        if response.pass_through {
            return false;
        }
        let typing = matches!(vim.vim.mode(), Mode::Insert | Mode::Replace);
        self.state.update(cx, |state, cx| {
            show_edit(state, &text, &buf, window, cx);
            if !typing {
                state.dismiss_completion_overlay(cx);
            }
            scroll.apply(state, cx);
        });
        if let Some(request) = response.request {
            match request {
                Request::Save => window.dispatch_action(Box::new(SaveRequest), cx),
                Request::SaveAndLeave => {
                    window.dispatch_action(Box::new(SaveRequest), cx);
                    window.dispatch_action(Box::new(LeaveEditor), cx);
                }
                Request::Leave => window.dispatch_action(Box::new(LeaveEditor), cx),
                Request::RevertAndLeave => window.dispatch_action(Box::new(RevertEditor), cx),
            }
        }
        self.show_vim(window, cx);
        true
    }

    /// Tells Vim what the editor did while typing: a click or an arrow key
    /// between two words typed makes them two steps to undo.
    fn vim_follows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !vim_mode::is_on(cx) || !self.is_typing(cx) {
            return;
        }
        let Some(vim) = &mut self.vim else { return };
        let (text, cursor) = {
            let state = self.state.read(cx);
            (state.value().to_string(), state.cursor())
        };
        let mut buf = Buffer::new(text.clone(), cursor);
        vim.vim.follow(&mut buf);
        if buf.text != text {
            self.state
                .update(cx, |state, cx| show_edit(state, &text, &buf, window, cx));
        }
    }

    /// Ends typing when the editor loses focus, so what was typed is one
    /// change to undo, as when Escape is pressed.
    fn left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !vim_mode::is_on(cx) {
            return;
        }
        if !self.is_typing(cx) {
            self.show_vim(window, cx);
            return;
        }
        let (text, cursor) = {
            let state = self.state.read(cx);
            (state.value().to_string(), state.cursor())
        };
        let Some(vim) = &mut self.vim else { return };
        let mut buf = Buffer::new(text, cursor);
        let mut host = EditorHost {
            cx,
            view: None,
            scroll: Scrolling::None,
        };
        vim.vim.key(Key::Esc, &mut buf, &mut host);
        self.state.update(cx, |state, cx| {
            state.dismiss_completion_overlay(cx);
            state.set_selected_range(buf.cursor..buf.cursor, cx);
        });
        self.show_vim(window, cx);
    }

    /// Vim keys were switched on or off: start afresh in normal mode, or
    /// take away what Vim draws.
    pub fn vim_switched(&mut self, cx: &mut Context<Self>) {
        let (text, cursor) = {
            let state = self.state.read(cx);
            (state.value().to_string(), state.cursor())
        };
        let Some(vim) = &mut self.vim else { return };
        vim.vim = Vim::new();
        vim.vim.start(&Buffer::new(text, cursor));
        if !vim_mode::is_on(cx) {
            vim.marks.set(Vec::new(), cx);
            vim_mode::show(cx.entity_id(), None, cx);
        }
        cx.notify();
    }

    /// Draws the block caret, the selection and the search matches.
    fn show_vim(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !vim_mode::is_on(cx) {
            return;
        }
        let Some(vim) = &self.vim else { return };
        let (text, cursor, focused) = {
            let state = self.state.read(cx);
            (
                state.value(),
                state.cursor(),
                state.focus_handle(cx).is_focused(window),
            )
        };
        let colors = theme::colors(cx);
        let theme = cx.theme();
        let mut marks: Vec<RangeDecoration> = vim
            .vim
            .highlights(&text)
            .into_iter()
            .take(MAX_MATCHES_SHOWN)
            .map(|range| fill(range, colors.variable.opacity(0.3)))
            .collect();
        let buf = Buffer::new(text.to_string(), cursor);
        if let Some(selection) = vim.vim.selection(&buf) {
            marks.push(fill(selection, theme.selection));
        }
        if focused && !matches!(vim.vim.mode(), Mode::Insert | Mode::Replace) {
            let end = text[cursor..]
                .chars()
                .next()
                .map_or(cursor, |c| cursor + c.len_utf8().max(1));
            if end > cursor {
                marks.push(fill(cursor..end, theme.caret.opacity(0.45)));
            }
        }
        vim.marks.set(marks, cx);
        let status = focused.then(|| vim.vim.status());
        vim_mode::show(cx.entity_id(), status, cx);
        cx.notify();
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

    /// Puts the caret at the start of `line`, from 1, and focuses the
    /// editor.
    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        let position = gpui_component::input::Position {
            line: line.saturating_sub(1),
            character: 0,
        };
        self.state.update(cx, |state, cx| {
            state.set_cursor_position(position, window, cx);
        });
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
                detail: Some(def.shown_value()),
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

fn fill(range: Range<usize>, color: Hsla) -> RangeDecoration {
    RangeDecoration::new(range)
        .with_style(RangeDecorationStyle::Fill)
        .with_color(color)
}

/// Puts Vim's text and cursor in the editor, as one edit to what was there.
fn show_edit(
    state: &mut EditorState,
    text: &str,
    buf: &Buffer,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if buf.text != text {
        let (start, old_end, new_end) = butter_vim::diff(text, &buf.text);
        state.set_selected_range(start..old_end, cx);
        state.replace(buf.text[start..new_end].to_owned(), window, cx);
    }
    state.set_selected_range(buf.cursor..buf.cursor, cx);
}

/// Scrolling Vim asked for.
enum Scrolling {
    None,
    /// `zt`, `zz` or `zb` on a line.
    Reveal(usize, char),
    By(isize),
}

impl Scrolling {
    fn apply(self, state: &mut EditorState, cx: &mut Context<EditorState>) {
        let Some(line_height) = state.line_height() else {
            return;
        };
        let line = f64::from(f32::from(line_height));
        let shown = state.visible_row_range().map_or(0, |rows| rows.len());
        #[allow(clippy::cast_precision_loss, reason = "line numbers are small")]
        match self {
            Scrolling::None => {}
            Scrolling::Reveal(row, place) => {
                let above = match place {
                    't' => 0.0,
                    'b' => shown.saturating_sub(1) as f64,
                    _ => (shown / 2) as f64,
                };
                state.set_scroll_y_f64(-((row as f64 - above).max(0.0) * line), cx);
            }
            Scrolling::By(rows) => state.scroll_by_y_f64(-(rows as f64) * line, cx),
        }
    }
}

/// The clipboard and the view, for Vim.
struct EditorHost<'a> {
    cx: &'a mut App,
    view: Option<(usize, usize)>,
    scroll: Scrolling,
}

impl Host for EditorHost<'_> {
    fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn set_clipboard(&mut self, text: &str) {
        self.cx
            .write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    }

    fn view(&self) -> Option<(usize, usize)> {
        self.view
    }

    fn reveal(&mut self, line: usize, place: char) {
        self.scroll = Scrolling::Reveal(line, place);
    }

    fn scroll_by(&mut self, lines: isize) {
        self.scroll = Scrolling::By(lines);
    }
}

impl Render for CodeEditor {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .font_family("JetBrains Mono")
            .font_features(gpui::FontFeatures::disable_ligatures())
            .text_size(px(12.5))
            .child(Editor::new(&self.state).aria_label(self.name).h_full())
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
