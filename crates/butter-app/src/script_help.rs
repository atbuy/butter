//! Completion and hover in the script editors.
//!
//! Butter's own API comes first and needs nothing installed: the members of
//! `req`, `res`, `vars`, `env`, `expect(…)` and the rest, in JavaScript and
//! Python, with what each does. In a string that takes a variable's name,
//! or after `{{`, the request's variables complete. Everything else, such
//! as `json.` or a module of the collection's, is asked of a language
//! server when one is installed (see [`crate::language_server`]).

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use butter_core::script::Phase;
use butter_core::script::help::{self, Completions, Item, Kind, Language};
use butter_core::vars::placeholders;
use gpui::{App, AppContext as _, Entity, Task, WeakEntity, Window};
use gpui_component::Rope;
use gpui_component::input::{CompletionProvider, HoverProvider};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Documentation, Hover, HoverContents, InsertTextFormat, MarkupContent, MarkupKind, Position,
    Range as LspRange, TextEdit,
};

use crate::language_server::{self, Encoding, Key, Server};
use crate::session::Session;
use crate::var_scope::{self, VarScope};

/// How long a language server may take to answer before the menu shows
/// without it.
const COMPLETION_WAIT: Duration = Duration::from_millis(1500);
const HOVER_WAIT: Duration = Duration::from_millis(1000);
/// The most items a language server adds to the menu.
const MAX_SERVER_ITEMS: usize = 200;

/// Where a request's, folder's or collection's scripts are.
#[derive(Clone)]
pub struct ScriptPlace {
    pub session: WeakEntity<Session>,
    pub scope: Entity<VarScope>,
    /// The script files' path without their suffix: `…/orders/list` for
    /// `orders/list.pre.py`, `…/orders/folder` for a folder's.
    pub stem: PathBuf,
}

/// The help for one script editor.
pub struct ScriptHelp {
    language: Language,
    phase: Phase,
    place: ScriptPlace,
    /// The script's document, at its file's path.
    uri: String,
    /// The server the document is open in, to close it there.
    opened: Arc<Mutex<Option<Arc<Server>>>>,
}

impl ScriptHelp {
    pub fn new(language: Language, phase: Phase, place: ScriptPlace) -> Rc<Self> {
        let suffix = match phase {
            Phase::PreRequest => "pre",
            Phase::PostResponse => "post",
            Phase::Tests => "test",
        };
        let ext = match language {
            Language::JavaScript => "js",
            Language::Python => "py",
        };
        let mut file = place.stem.clone().into_os_string();
        file.push(format!(".{suffix}.{ext}"));
        Rc::new(Self {
            language,
            phase,
            uri: language_server::file_uri(&PathBuf::from(file)),
            place,
            opened: Arc::default(),
        })
    }

    /// The running language server for this script, if there is one; asks
    /// for it to start otherwise.
    fn server(&self, cx: &App) -> Option<Arc<Server>> {
        if !language_server::enabled() {
            return None;
        }
        let session = self.place.session.upgrade()?;
        let session = session.read(cx);
        let key = Key {
            language: self.language,
            root: session.collection().root.clone(),
            python: (self.language == Language::Python).then(|| session.python_setup()),
        };
        let server = language_server::get(&key)?;
        let mut opened = self
            .opened
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = opened.as_ref()
            && !Arc::ptr_eq(old, &server)
        {
            old.close(&self.uri);
        }
        *opened = Some(Arc::clone(&server));
        Some(server)
    }
}

impl Drop for ScriptHelp {
    fn drop(&mut self) {
        let opened = self
            .opened
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(server) = opened {
            server.close(&self.uri);
        }
    }
}

/// A byte range as the editor's positions, which count characters.
fn editor_range(text: &str, range: std::ops::Range<usize>) -> LspRange {
    let at = |offset| {
        let (line, character) = language_server::position(text, offset, Encoding::Utf32);
        Position::new(line, character)
    };
    LspRange::new(at(range.start), at(range.end))
}

fn markdown(value: String) -> MarkupContent {
    MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    }
}

fn fence(language: Language) -> &'static str {
    match language {
        Language::JavaScript => "javascript",
        Language::Python => "python",
    }
}

/// The menu's items for the API's names.
fn api_items(language: Language, text: &str, help: &Completions) -> Vec<CompletionItem> {
    let range = editor_range(text, help.replace.clone());
    help.items
        .iter()
        .map(|item: &Item| CompletionItem {
            label: item.label.to_owned(),
            kind: Some(match item.kind {
                Kind::Object => CompletionItemKind::MODULE,
                Kind::Property => CompletionItemKind::PROPERTY,
                Kind::Method => CompletionItemKind::METHOD,
                Kind::Function => CompletionItemKind::FUNCTION,
                Kind::Word => CompletionItemKind::KEYWORD,
            }),
            detail: (!item.args.is_empty()).then(|| item.args.to_owned()),
            documentation: Some(Documentation::MarkupContent(markdown(format!(
                "```{}\n{}{}\n```\n\n{}",
                fence(language),
                item.label,
                item.args,
                item.doc
            )))),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: item.label.to_owned(),
            })),
            ..CompletionItem::default()
        })
        .collect()
}

/// The menu's items for variable names.
fn variable_items(text: &str, help: &Completions, scope: &VarScope) -> Vec<CompletionItem> {
    let Some(wanted) = &help.variables else {
        return Vec::new();
    };
    let range = editor_range(text, wanted.replace.clone());
    scope
        .complete(&wanted.typed)
        .into_iter()
        .map(|(name, def)| CompletionItem {
            kind: Some(CompletionItemKind::VARIABLE),
            detail: Some(def.shown_value()),
            documentation: Some(Documentation::String(def.source.to_string())),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range,
                new_text: format!("{name}{}", wanted.close),
            })),
            label: name,
            ..CompletionItem::default()
        })
        .collect()
}

/// tsserver's sort text for global names and keywords.
const TS_GLOBALS: &str = "15";

/// The global names JavaScript scripts have, besides Butter's: the
/// language's own. A TypeScript server also offers a browser's and Node's,
/// which the scripts' sandbox doesn't have.
const JS_GLOBALS: &[&str] = &[
    "AggregateError",
    "Array",
    "ArrayBuffer",
    "Atomics",
    "BigInt",
    "BigInt64Array",
    "BigUint64Array",
    "Boolean",
    "DataView",
    "Date",
    "Error",
    "EvalError",
    "FinalizationRegistry",
    "Float32Array",
    "Float64Array",
    "Function",
    "Infinity",
    "Int16Array",
    "Int32Array",
    "Int8Array",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "SharedArrayBuffer",
    "String",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "URIError",
    "Uint16Array",
    "Uint32Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "decodeURI",
    "decodeURIComponent",
    "encodeURI",
    "encodeURIComponent",
    "escape",
    "eval",
    "globalThis",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
    "undefined",
    "unescape",
    // Keywords.
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "let",
    "new",
    "null",
    "of",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

/// A server's items that fit what was typed, in its order, with their
/// ranges in the editor's positions and without snippet marks.
pub(crate) fn server_items(
    language: Language,
    reply: CompletionResponse,
    text: &str,
    replace: std::ops::Range<usize>,
    encoding: Encoding,
    known: &[String],
) -> Vec<CompletionItem> {
    let items = match reply {
        CompletionResponse::Array(items) => items,
        CompletionResponse::List(list) => list.items,
    };
    let typed = text[replace.clone()].to_lowercase();
    let fits = |item: &CompletionItem| {
        let name = item
            .filter_text
            .as_deref()
            .unwrap_or(&item.label)
            .to_lowercase();
        name.starts_with(&typed) || (typed.chars().count() >= 3 && name.contains(&typed))
    };
    let to_editor = |range: &LspRange| {
        let offset = |p: &Position| language_server::offset(text, p.line, p.character, encoding);
        editor_range(text, offset(&range.start)..offset(&range.end))
    };
    let mut items: Vec<CompletionItem> = items
        .into_iter()
        .filter(|item| fits(item) && !known.contains(&item.label))
        .filter(|item| {
            language != Language::JavaScript
                || item.sort_text.as_deref() != Some(TS_GLOBALS)
                || JS_GLOBALS.contains(&item.label.as_str())
        })
        .map(|mut item| {
            let snippet = item.insert_text_format == Some(InsertTextFormat::SNIPPET);
            let (range, new_text) = match item.text_edit.take() {
                Some(CompletionTextEdit::Edit(edit)) => (to_editor(&edit.range), edit.new_text),
                Some(CompletionTextEdit::InsertAndReplace(edit)) => {
                    (to_editor(&edit.replace), edit.new_text)
                }
                None => (
                    editor_range(text, replace.clone()),
                    item.insert_text
                        .clone()
                        .unwrap_or_else(|| item.label.clone()),
                ),
            };
            let new_text = if snippet { plain(&new_text) } else { new_text };
            item.text_edit = Some(CompletionTextEdit::Edit(TextEdit { range, new_text }));
            item.insert_text = None;
            item.insert_text_format = None;
            item.additional_text_edits = None;
            item.command = None;
            item
        })
        .collect();
    items.sort_by(|a, b| {
        let key = |i: &CompletionItem| i.sort_text.clone().unwrap_or_else(|| i.label.clone());
        key(a).cmp(&key(b))
    });
    items.truncate(MAX_SERVER_ITEMS);
    items
}

/// A snippet as plain text: `${1:name}` becomes `name`, `$0` and `$1`
/// nothing.
fn plain(snippet: &str) -> String {
    let mut out = String::new();
    let mut chars = snippet.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                while chars.next_if(char::is_ascii_digit).is_some() {}
            }
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                while chars.next_if(char::is_ascii_digit).is_some() {}
                if chars.next_if_eq(&':').is_some() {
                    let mut depth = 1;
                    for c in chars.by_ref() {
                        match c {
                            '{' => depth += 1,
                            '}' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        out.push(c);
                    }
                } else {
                    for c in chars.by_ref() {
                        if c == '}' {
                            break;
                        }
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

impl CompletionProvider for ScriptHelp {
    fn completions(
        &self,
        rope: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let text = rope.to_string();
        let Some(help) = help::complete(self.language, self.phase, &text, offset) else {
            return Task::ready(Ok(CompletionResponse::Array(Vec::new())));
        };
        let mut items = api_items(self.language, &text, &help);
        items.extend(variable_items(&text, &help, self.place.scope.read(cx)));
        let server = help.ask_server.then(|| self.server(cx)).flatten();
        let Some(server) = server else {
            return Task::ready(Ok(CompletionResponse::Array(items)));
        };
        let (uri, language) = (self.uri.clone(), self.language);
        cx.background_spawn(async move {
            let known: Vec<String> = items.iter().map(|i| i.label.clone()).collect();
            if let Ok(reply) = server.completion(&uri, language, &text, offset, COMPLETION_WAIT) {
                items.extend(server_items(
                    language,
                    reply,
                    &text,
                    help.replace.clone(),
                    server.encoding(),
                    &known,
                ));
            }
            Ok(CompletionResponse::Array(items))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        !new_text.is_empty()
            && new_text.chars().all(|c| {
                c.is_alphanumeric()
                    || matches!(c, '_' | '$' | '.' | '"' | '\'' | '`' | '{' | '[' | '@')
            })
    }
}

impl HoverProvider for ScriptHelp {
    fn hover(
        &self,
        rope: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<Hover>>> {
        let text = rope.to_string();
        if let Some(help) = help::hover(self.language, self.phase, &text, offset) {
            return Task::ready(Ok(Some(Hover {
                contents: HoverContents::Markup(markdown(format!(
                    "```{}\n{}\n```\n\n{}",
                    fence(self.language),
                    help.signature,
                    help.doc
                ))),
                range: Some(editor_range(&text, help.range)),
            })));
        }
        // A {{placeholder}}: where its variable is set.
        let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
        let at = offset - line_start;
        if let Some(p) = placeholders(&text[line_start..line_end])
            .into_iter()
            .find(|p| p.range.start <= at && at < p.range.end)
        {
            let value = var_scope::hover_markdown(&p.name, self.place.scope.read(cx));
            return Task::ready(Ok(Some(Hover {
                contents: HoverContents::Markup(markdown(value)),
                range: Some(editor_range(
                    &text,
                    line_start + p.range.start..line_start + p.range.end,
                )),
            })));
        }
        let Some(server) = self.server(cx) else {
            return Task::ready(Ok(None));
        };
        let (uri, language) = (self.uri.clone(), self.language);
        cx.background_spawn(async move {
            let Ok(Some(mut hover)) = server.hover(&uri, language, &text, offset, HOVER_WAIT)
            else {
                return Ok(None);
            };
            let encoding = server.encoding();
            hover.range = hover.range.map(|range| {
                let offset =
                    |p: &Position| language_server::offset(&text, p.line, p.character, encoding);
                editor_range(&text, offset(&range.start)..offset(&range.end))
            });
            Ok(Some(hover))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_become_plain_text() {
        assert_eq!(plain("print(${1:value})$0"), "print(value)");
        assert_eq!(plain("f(${1})"), "f()");
        assert_eq!(plain("a\\$b ${2:{x}}"), "a$b {x}");
    }

    #[test]
    fn server_items_fit_what_was_typed() {
        let text = "import json\njson.du";
        let replace = text.len() - 2..text.len();
        let item = |label: &str, sort: &str| CompletionItem {
            label: label.to_owned(),
            sort_text: Some(sort.to_owned()),
            ..CompletionItem::default()
        };
        let reply = CompletionResponse::Array(vec![
            item("dumps", "b"),
            item("dump", "a"),
            item("loads", "c"),
            item("JSONDecoder", "d"),
        ]);
        let items = server_items(Language::Python, reply, text, replace, Encoding::Utf16, &[]);
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["dump", "dumps"]);
        let Some(CompletionTextEdit::Edit(edit)) = &items[0].text_edit else {
            panic!("no edit");
        };
        assert_eq!(
            edit.range,
            LspRange::new(Position::new(1, 5), Position::new(1, 7))
        );
        assert_eq!(edit.new_text, "dump");
    }
}
