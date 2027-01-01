//! Help while writing scripts: what Butter's script API offers at a place
//! in a script, for completion, and what a name in it is, for hover.
//!
//! The API is described here once for each language, as it is in
//! `api.js`, `expect.js` and `python_runtime.py`. [`complete`] reads the
//! text before the caret: in code, the members of what the dot follows
//! (`req.`, `expect(x).to.`) or Butter's globals; in a string, variable
//! names, after `{{` or as the name `vars.get("…")` takes. What it can't
//! place, such as `json.` in Python, is left to a language server.

use std::ops::Range;

use super::Phase;
use crate::vars::open_placeholder;

/// A script's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    JavaScript,
    Python,
}

impl Language {
    fn is_name_char(self, c: char) -> bool {
        c.is_alphanumeric() || c == '_' || (c == '$' && self == Language::JavaScript)
    }
}

/// What a name of the API is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An object with members of its own, such as `req`.
    Object,
    Property,
    Method,
    Function,
    /// A word of `expect`'s chain, such as `to` or `ok`.
    Word,
}

/// A name of the API, as completion lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: &'static str,
    pub kind: Kind,
    /// How it is called, such as `(name, value)`; empty for a property.
    pub args: &'static str,
    pub doc: &'static str,
}

/// Variable names wanted at the caret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableNames {
    /// What was typed of the name.
    pub typed: String,
    /// What a chosen name replaces.
    pub replace: Range<usize>,
    /// What goes after the name: `}}` in a placeholder.
    pub close: &'static str,
}

/// What can be completed at the caret.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Completions {
    /// The part of a name typed so far, which a chosen item replaces.
    pub replace: Range<usize>,
    /// The API's names that fit, those starting with what was typed first.
    pub items: Vec<Item>,
    /// Variable names, in a string that takes one.
    pub variables: Option<VariableNames>,
    /// Whether a language server may know more here: Butter's API doesn't
    /// cover what the caret is on.
    pub ask_server: bool,
}

/// What a name under the pointer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverHelp {
    /// The name, in bytes.
    pub range: Range<usize>,
    /// How it is written in full, such as `req.setHeader(name, value)`.
    pub signature: String,
    pub doc: &'static str,
}

/// The completions at byte `offset` of `text`, a script of `phase`. `None`
/// in a comment, or anywhere nothing could be completed.
pub fn complete(
    language: Language,
    phase: Phase,
    text: &str,
    offset: usize,
) -> Option<Completions> {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    match lex(language, text, offset) {
        Place::Comment => None,
        Place::String { start, quote } => in_string(language, text, offset, start, quote),
        Place::Code => Some(in_code(language, phase, text, offset)),
    }
}

/// What the name at byte `offset` of `text` is, when it is part of
/// Butter's API.
pub fn hover(language: Language, phase: Phase, text: &str, offset: usize) -> Option<HoverHelp> {
    if offset >= text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    let at = |i: usize| {
        text[i..]
            .chars()
            .next()
            .is_some_and(|c| language.is_name_char(c))
    };
    if !at(offset) {
        return None;
    }
    let start = text[..offset]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| language.is_name_char(c))
        .last()
        .map_or(offset, |(i, _)| i);
    let end = text[offset..]
        .char_indices()
        .find(|&(_, c)| !language.is_name_char(c))
        .map_or(text.len(), |(i, _)| offset + i);
    if lex(language, text, start) != Place::Code {
        return None;
    }
    let name = &text[start..end];
    let owner = if text[..start].ends_with('.') {
        chain_type(language, phase, text, start - 1)?
    } else {
        Ty::Global
    };
    let member = members(language, owner)
        .iter()
        .find(|m| m.name == name && m.shown_in(phase))?;
    let prefix = owner.path();
    Some(HoverHelp {
        range: start..end,
        signature: format!("{prefix}{}{}", member.name, member.args),
        doc: member.doc,
    })
}

/// Completions in a string that opens at byte `start`, its content
/// starting after byte `quote`.
fn in_string(
    language: Language,
    text: &str,
    offset: usize,
    start: usize,
    quote: usize,
) -> Option<Completions> {
    if let Some(open) = open_placeholder(text, offset)
        && open.typed.start > quote
    {
        return Some(Completions {
            replace: open.typed.clone(),
            variables: Some(VariableNames {
                typed: text[open.typed.clone()].to_owned(),
                replace: open.replace,
                close: "}}",
            }),
            ..Completions::default()
        });
    }
    // The first argument of a call that takes a variable's name, or a
    // name in brackets, as Python's vars["token"].
    let typed = &text[quote + 1..offset];
    if typed.contains(['\n', '{', '}']) {
        return None;
    }
    let before = text[..start].trim_end();
    let opener = before.chars().next_back()?;
    let takes_name = match opener {
        '(' => {
            let callee = &before[..before.len() - 1];
            let name_start = word_start(language, callee, callee.len());
            if name_start == callee.len() || !callee[..name_start].ends_with('.') {
                false
            } else {
                let owner = chain_type(language, Phase::Tests, callee, name_start - 1);
                owner.is_some_and(|owner| {
                    members(language, owner)
                        .iter()
                        .any(|m| m.name == &callee[name_start..] && m.takes_name)
                })
            }
        }
        '[' if language == Language::Python => {
            let end = before.len() - 1;
            matches!(
                chain_type(language, Phase::Tests, before, end),
                Some(Ty::Vars | Ty::Env)
            )
        }
        _ => false,
    };
    takes_name.then(|| Completions {
        replace: quote + 1..offset,
        variables: Some(VariableNames {
            typed: typed.to_owned(),
            replace: quote + 1..offset,
            close: "",
        }),
        ..Completions::default()
    })
}

fn in_code(language: Language, phase: Phase, text: &str, offset: usize) -> Completions {
    let start = word_start(language, text, offset);
    let typed = &text[start..offset];
    let mut out = Completions {
        replace: start..offset,
        ..Completions::default()
    };
    if typed.starts_with(|c: char| c.is_ascii_digit()) {
        return out;
    }
    let owner = if text[..start].ends_with('.') {
        let Some(owner) = chain_type(language, phase, text, start - 1) else {
            out.ask_server = true;
            return out;
        };
        owner
    } else {
        out.ask_server = true;
        if declares(language, &text[..start]) {
            return out;
        }
        Ty::Global
    };
    out.items = matching(members(language, owner), phase, typed);
    out
}

/// The members whose names start with `typed`, then those that hold it,
/// ignoring case.
fn matching(members: &[Member], phase: Phase, typed: &str) -> Vec<Item> {
    let typed = typed.to_lowercase();
    let shown = members.iter().filter(|m| m.shown_in(phase));
    let starts: Vec<_> = shown
        .clone()
        .filter(|m| m.name.to_lowercase().starts_with(&typed))
        .collect();
    // One or two letters are held by too many names to help.
    let holds = shown.filter(|m| {
        let name = m.name.to_lowercase();
        typed.chars().count() >= 3 && !name.starts_with(&typed) && name.contains(&typed)
    });
    starts.into_iter().chain(holds).map(Member::item).collect()
}

/// Whether the text before a name makes it a new name, as after `def` or
/// `const`, where no API name fits.
fn declares(language: Language, before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or(before);
    if !line.ends_with(char::is_whitespace) {
        return false;
    }
    let words: &[&str] = match language {
        Language::JavaScript => &[
            "function", "class", "const", "let", "var", "import", "catch",
        ],
        Language::Python => &[
            "def", "class", "import", "from", "as", "for", "lambda", "global",
        ],
    };
    let last = line
        .trim_end()
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("");
    words.contains(&last)
}

fn word_start(language: Language, text: &str, offset: usize) -> usize {
    text[..offset]
        .char_indices()
        .rev()
        .take_while(|&(_, c)| language.is_name_char(c))
        .last()
        .map_or(offset, |(i, _)| i)
}

/// One step of an expression such as `expect(res.status).to`.
#[derive(Debug, PartialEq, Eq)]
enum Step<'a> {
    Name(&'a str),
    Call,
    Index,
}

/// The type of the expression that ends at byte `end` of `text`.
fn chain_type(language: Language, phase: Phase, text: &str, end: usize) -> Option<Ty> {
    let mut steps = Vec::new();
    let mut at = end;
    loop {
        let before = &text[..at];
        match before.chars().next_back() {
            Some(close @ (')' | ']')) => {
                let open = matching_open(before, close)?;
                steps.push(if close == ')' {
                    Step::Call
                } else {
                    Step::Index
                });
                at = open;
            }
            Some(c) if language.is_name_char(c) => {
                let start = word_start(language, before, at);
                steps.push(Step::Name(&before[start..]));
                at = start;
                if text[..at].ends_with('.') {
                    at -= 1;
                } else {
                    break;
                }
            }
            _ => return None,
        }
    }
    steps.reverse();
    let mut steps = steps.into_iter().peekable();
    let mut ty = Ty::Global;
    while let Some(step) = steps.next() {
        let Step::Name(name) = step else {
            return None;
        };
        let member = members(language, ty)
            .iter()
            .find(|m| m.name == name && m.shown_in(phase))?;
        ty = if steps.next_if_eq(&Step::Call).is_some() {
            member.called
        } else {
            member.value
        };
        if steps.peek() == Some(&Step::Index) {
            return None;
        }
        if ty == Ty::Value {
            return None;
        }
    }
    Some(ty)
}

/// Where the bracket that `close`, the last character of `text`, closes
/// opens. Strings inside are skipped roughly: quotes are paired on the
/// way back.
fn matching_open(text: &str, close: char) -> Option<usize> {
    let open = if close == ')' { '(' } else { '[' };
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    for (i, c) in text.char_indices().rev() {
        if let Some(q) = quote {
            if c == q && !text[..i].ends_with('\\') {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            ')' | ']' => depth += 1,
            '(' | '[' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return (c == open).then_some(i);
                }
            }
            '\n' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// Where a place in a script is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Code,
    Comment,
    /// In a string that opens at byte `start`, its content starting after
    /// byte `quote` (the last quote character, for Python's triple quotes).
    String {
        start: usize,
        quote: usize,
    },
}

/// Reads `text` up to `offset` to tell whether it is in code, a comment or
/// a string.
fn lex(language: Language, text: &str, offset: usize) -> Place {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < offset {
        let rest = &text[i..];
        match bytes[i] {
            b'/' if language == Language::JavaScript && rest.starts_with("//") => {
                match text[i..].find('\n') {
                    Some(n) if i + n < offset => i += n + 1,
                    _ => return Place::Comment,
                }
            }
            b'/' if language == Language::JavaScript && rest.starts_with("/*") => {
                match text[i + 2..].find("*/") {
                    Some(n) if i + 2 + n + 2 <= offset => i += 2 + n + 2,
                    _ => return Place::Comment,
                }
            }
            b'#' if language == Language::Python => match text[i..].find('\n') {
                Some(n) if i + n < offset => i += n + 1,
                _ => return Place::Comment,
            },
            q @ (b'"' | b'\'' | b'`') => {
                if q == b'`' && language == Language::Python {
                    i += 1;
                    continue;
                }
                let triple = language == Language::Python
                    && rest.len() >= 3
                    && rest.as_bytes()[1] == q
                    && rest.as_bytes()[2] == q;
                let opener = if triple { 3 } else { 1 };
                let quote = i + opener - 1;
                let mut j = i + opener;
                let mut closed = None;
                while j < text.len() {
                    match bytes[j] {
                        b'\\' => j += 2,
                        b'\n' if !triple && q != b'`' => break,
                        c if c == q => {
                            if !triple {
                                closed = Some(j + 1);
                                break;
                            }
                            if text[j..].starts_with(&rest[..3]) {
                                closed = Some(j + 3);
                                break;
                            }
                            j += 1;
                        }
                        _ => j += 1,
                    }
                }
                match closed {
                    Some(end) if end <= offset => i = end,
                    Some(_) => return Place::String { start: i, quote },
                    None if j >= offset => return Place::String { start: i, quote },
                    None => i = j,
                }
            }
            _ => i += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    Place::Code
}

/// The types the API's names have, as far as help needs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Global,
    Req,
    Res,
    Vars,
    Env,
    Console,
    Bru,
    BruRunner,
    Runner,
    Collection,
    Assertion,
    /// Anything else: data, or a function's result.
    Value,
}

impl Ty {
    /// How a member of this type is written, before its name.
    fn path(self) -> &'static str {
        match self {
            Ty::Global | Ty::Value => "",
            Ty::Req => "req.",
            Ty::Res => "res.",
            Ty::Vars => "vars.",
            Ty::Env => "env.",
            Ty::Console => "console.",
            Ty::Bru => "bru.",
            Ty::BruRunner => "bru.runner.",
            Ty::Runner => "runner.",
            Ty::Collection => "collection.",
            Ty::Assertion => "expect(…).",
        }
    }
}

/// A name of the API.
#[derive(Debug, Clone, Copy)]
struct Member {
    name: &'static str,
    kind: Kind,
    args: &'static str,
    doc: &'static str,
    /// The type the name gives used as it is.
    value: Ty,
    /// The type it gives called.
    called: Ty,
    /// Whether its first argument is a variable's name.
    takes_name: bool,
    /// Only after the response, as `res`.
    after_response: bool,
}

impl Member {
    fn shown_in(&self, phase: Phase) -> bool {
        !self.after_response || phase != Phase::PreRequest
    }

    fn item(&self) -> Item {
        Item {
            label: self.name,
            kind: self.kind,
            args: self.args,
            doc: self.doc,
        }
    }
}

const fn base(name: &'static str, kind: Kind, args: &'static str, doc: &'static str) -> Member {
    Member {
        name,
        kind,
        args,
        doc,
        value: Ty::Value,
        called: Ty::Value,
        takes_name: false,
        after_response: false,
    }
}

/// An object with members.
const fn object(name: &'static str, ty: Ty, doc: &'static str) -> Member {
    Member {
        value: ty,
        ..base(name, Kind::Object, "", doc)
    }
}

const fn prop(name: &'static str, doc: &'static str) -> Member {
    base(name, Kind::Property, "", doc)
}

const fn method(name: &'static str, args: &'static str, doc: &'static str) -> Member {
    base(name, Kind::Method, args, doc)
}

/// A method whose first argument is a variable's name.
const fn named(name: &'static str, args: &'static str, doc: &'static str) -> Member {
    Member {
        takes_name: true,
        ..base(name, Kind::Method, args, doc)
    }
}

const fn function(name: &'static str, args: &'static str, doc: &'static str) -> Member {
    base(name, Kind::Function, args, doc)
}

/// A word of `expect`'s chain, used as it is.
const fn word(name: &'static str, doc: &'static str) -> Member {
    Member {
        value: Ty::Assertion,
        called: Ty::Assertion,
        ..base(name, Kind::Word, "", doc)
    }
}

/// A check of `expect`'s chain that is called.
const fn check(name: &'static str, args: &'static str, doc: &'static str) -> Member {
    Member {
        called: Ty::Assertion,
        ..base(name, Kind::Method, args, doc)
    }
}

/// A word that is a check when called and chains when not, as `length`.
const fn chainable(name: &'static str, args: &'static str, doc: &'static str) -> Member {
    Member {
        value: Ty::Assertion,
        called: Ty::Assertion,
        ..base(name, Kind::Method, args, doc)
    }
}

fn members(language: Language, ty: Ty) -> &'static [Member] {
    match (language, ty) {
        (Language::JavaScript, Ty::Global) => JS_GLOBALS,
        (Language::JavaScript, Ty::Req) => JS_REQ,
        (Language::JavaScript, Ty::Res) => JS_RES,
        (Language::JavaScript, Ty::Vars) => JS_VARS,
        (Language::JavaScript, Ty::Env) => JS_ENV,
        (Language::JavaScript, Ty::Bru) => JS_BRU,
        (Language::JavaScript, Ty::BruRunner) => JS_BRU_RUNNER,
        (Language::JavaScript, Ty::Assertion) => JS_EXPECT,
        (Language::Python, Ty::Global) => PY_GLOBALS,
        (Language::Python, Ty::Req) => PY_REQ,
        (Language::Python, Ty::Res) => PY_RES,
        (Language::Python, Ty::Vars) => PY_VARS,
        (Language::Python, Ty::Env) => PY_ENV,
        (Language::Python, Ty::Runner) => PY_RUNNER,
        (Language::Python, Ty::Collection) => PY_COLLECTION,
        (Language::Python, Ty::Assertion) => PY_EXPECT,
        (_, Ty::Console) => CONSOLE,
        _ => &[],
    }
}

const REQ_DOC: &str =
    "The request about to be sent. Changes a pre-request script makes to it are sent.";
const RES_DOC: &str =
    "The response. Called with a path, it reads the body: `res(\"items[0].id\")`.";
const VARS_DOC: &str =
    "Variables: reads what `{{name}}` gives, and sets values that last for the rest of the run.";
const ENV_DOC: &str = "The chosen environment's variables.";
const CONSOLE_DOC: &str = "Writes lines to the request's logs.";
const EXPECT_DOC: &str = "Starts a check of `value`, such as `expect(res.status).to.equal(200)`. A failed check fails the test it is in, or the script.";
const WORD_DOC: &str = "Reads better; checks nothing.";
const SAME_AS: &str = "The same as the word it stands for.";

const CONSOLE: &[Member] = &[
    method(
        "log",
        "(...values)",
        "Writes a line to the logs. Data is written as indented JSON.",
    ),
    method("info", "(...values)", "Writes an info line to the logs."),
    method("warn", "(...values)", "Writes a warning to the logs."),
    method("error", "(...values)", "Writes an error line to the logs."),
    method("debug", "(...values)", "Writes a debug line to the logs."),
];

const JS_GLOBALS: &[Member] = &[
    object("req", Ty::Req, REQ_DOC),
    Member {
        called: Ty::Value,
        after_response: true,
        ..object("res", Ty::Res, RES_DOC)
    },
    object("vars", Ty::Vars, VARS_DOC),
    object("env", Ty::Env, ENV_DOC),
    function(
        "test",
        "(name, fn)",
        "Adds a test named `name`: it passes when `fn` returns, or its promise resolves, without throwing.",
    ),
    function(
        "skip",
        "(reason?)",
        "Ends the test it is called in, which then counts as skipped, with the reason if you give one: it neither passes nor fails.",
    ),
    Member {
        called: Ty::Assertion,
        ..function("expect", "(value, message?)", EXPECT_DOC)
    },
    object("console", Ty::Console, CONSOLE_DOC),
    object(
        "bru",
        Ty::Bru,
        "The API of scripts in `.bru` collections, on the same request, response and variables.",
    ),
    function(
        "setTimeout",
        "(fn, ms, ...args)",
        "Calls `fn` once after `ms` milliseconds, within the script's time limit.",
    ),
    function(
        "setInterval",
        "(fn, ms, ...args)",
        "Calls `fn` every `ms` milliseconds until cleared.",
    ),
    function("clearTimeout", "(id)", "Cancels a `setTimeout`."),
    function("clearInterval", "(id)", "Cancels a `setInterval`."),
    function("btoa", "(text)", "Encodes Latin-1 text as base64."),
    function("atob", "(base64)", "Decodes base64 to text."),
];

const JS_REQ: &[Member] = &[
    prop("name", "The request's name."),
    prop("method", "The method, such as `GET`. Can be set."),
    prop("url", "The URL, with its `{{placeholders}}`. Can be set."),
    prop(
        "headers",
        "The headers, as an object. Names match ignoring case in the methods.",
    ),
    prop(
        "body",
        "The body: JSON as data, a form as an object of fields, other bodies as text. Can be set.",
    ),
    prop(
        "timeout",
        "The time limit in milliseconds, when one is set.",
    ),
    prop("maxRedirects", "How many redirects are followed, when set."),
    method("getName", "()", "The request's name."),
    method("getUrl", "()", "The URL."),
    method("setUrl", "(url)", "Changes the URL."),
    method("getMethod", "()", "The method."),
    method("setMethod", "(method)", "Changes the method."),
    method(
        "getHeader",
        "(name)",
        "A header's value, by name in any case; `undefined` when there is none.",
    ),
    method("getHeaders", "()", "The headers, as an object."),
    method(
        "setHeader",
        "(name, value)",
        "Sets a header, replacing one with the same name in any case.",
    ),
    method(
        "setHeaders",
        "(headers)",
        "Replaces all the headers with those of an object.",
    ),
    method("deleteHeader", "(name)", "Removes a header."),
    method(
        "deleteHeaders",
        "(names)",
        "Removes the headers named in a list.",
    ),
    method("getBody", "()", "The body, as `req.body` gives it."),
    method(
        "setBody",
        "(value)",
        "Changes the body. Data is sent as JSON for a JSON body.",
    ),
    method("getTimeout", "()", "The time limit in milliseconds."),
    method(
        "setTimeout",
        "(ms)",
        "Sets the time limit for this send, in milliseconds.",
    ),
    method("getMaxRedirects", "()", "How many redirects are followed."),
    method(
        "setMaxRedirects",
        "(count)",
        "Sets how many redirects are followed; 0 follows none.",
    ),
];

const JS_RES: &[Member] = &[
    prop("status", "The status code, such as 200."),
    prop("statusText", "The status text, such as `OK`."),
    prop(
        "headers",
        "The headers, by lower-case name. `set-cookie` is a list.",
    ),
    prop("body", "The body: JSON as data, anything else as text."),
    prop("time", "How long the response took, in milliseconds."),
    prop(
        "responseTime",
        "How long the response took, in milliseconds.",
    ),
    prop("size", "The body's size in bytes."),
    method("getStatus", "()", "The status code."),
    method("getStatusText", "()", "The status text."),
    method(
        "getHeader",
        "(name)",
        "A header's value, by name in any case.",
    ),
    method("getHeaders", "()", "The headers, by lower-case name."),
    method("getBody", "()", "The body, as `res.body` gives it."),
    method(
        "getResponseTime",
        "()",
        "How long the response took, in milliseconds.",
    ),
    method(
        "getSize",
        "()",
        "The sizes in bytes: `{ header, body, total }`.",
    ),
    method("text", "()", "The body as text."),
    method(
        "json",
        "()",
        "The body parsed as JSON; throws when it isn't JSON.",
    ),
];

const JS_VARS: &[Member] = &[
    named(
        "get",
        "(name)",
        "What `{{name}}` would give: a value set in this run, the data row's, the request's, its folders', the environment's or the collection's.",
    ),
    named(
        "set",
        "(name, value)",
        "Sets a value for the rest of the run, above every other. Data keeps its type.",
    ),
    named("has", "(name)", "Whether `{{name}}` has a value."),
    named("unset", "(name)", "Removes a value set in this run."),
    method(
        "interpolate",
        "(value)",
        "Fills in the `{{placeholders}}` of text, or of every string in data.",
    ),
    method("toObject", "()", "Every variable and its value."),
];

const JS_ENV: &[Member] = &[
    prop("name", "The environment's name; `undefined` without one."),
    named("get", "(name)", "An environment variable's value."),
    named(
        "set",
        "(name, value, { persist? })",
        "Sets an environment variable for this run. With `{ persist: true }` it is saved to the environment's file, or the secret store for a secret.",
    ),
    named("has", "(name)", "Whether the environment has the variable."),
    named(
        "unset",
        "(name, { persist? })",
        "Removes an environment variable, from its file too with `{ persist: true }`.",
    ),
    method(
        "toObject",
        "()",
        "The environment's variables and their values.",
    ),
];

const JS_BRU: &[Member] = &[
    method("cwd", "()", "The collection's folder."),
    method("getCollectionName", "()", "The collection's name."),
    method("getEnvName", "()", "The environment's name."),
    method(
        "getProcessEnv",
        "(name)",
        "A variable of Butter's own process environment.",
    ),
    named(
        "hasEnvVar",
        "(name)",
        "Whether the environment has the variable.",
    ),
    named("getEnvVar", "(name)", "An environment variable's value."),
    named(
        "setEnvVar",
        "(name, value, { persist? })",
        "Sets an environment variable; `{ persist: true }` saves it.",
    ),
    named("deleteEnvVar", "(name)", "Removes an environment variable."),
    named("hasVar", "(name)", "Whether a runtime value is set."),
    named("getVar", "(name)", "A runtime value."),
    named(
        "setVar",
        "(name, value)",
        "Sets a runtime value for the rest of the run.",
    ),
    named("deleteVar", "(name)", "Removes a runtime value."),
    method("deleteAllVars", "()", "Removes every runtime value."),
    named(
        "getCollectionVar",
        "(name)",
        "A collection variable's value.",
    ),
    named("getFolderVar", "(name)", "A folder variable's value."),
    named("getRequestVar", "(name)", "A request variable's value."),
    method("interpolate", "(value)", "Fills in `{{placeholders}}`."),
    method(
        "sleep",
        "(ms)",
        "A promise that resolves after `ms` milliseconds: `await bru.sleep(500)`.",
    ),
    method(
        "setNextRequest",
        "(name)",
        "In a collection run, the request to run next, by name; `null` stops the run.",
    ),
    object("runner", Ty::BruRunner, "Controls the collection run."),
];

const JS_BRU_RUNNER: &[Member] = &[
    method(
        "setNextRequest",
        "(name)",
        "The request to run next, by name.",
    ),
    method(
        "skipRequest",
        "()",
        "Skips this request: it isn't sent. In a pre-request script.",
    ),
    method(
        "stopExecution",
        "()",
        "Stops the collection run after this request.",
    ),
];

const JS_EXPECT: &[Member] = &[
    word("to", WORD_DOC),
    word("be", WORD_DOC),
    word("been", WORD_DOC),
    word("is", WORD_DOC),
    word("that", WORD_DOC),
    word("which", WORD_DOC),
    word("and", WORD_DOC),
    word("has", WORD_DOC),
    word("have", WORD_DOC),
    word("with", WORD_DOC),
    word("at", WORD_DOC),
    word("of", WORD_DOC),
    word("same", WORD_DOC),
    word("but", WORD_DOC),
    word("does", WORD_DOC),
    word("still", WORD_DOC),
    word("also", WORD_DOC),
    word("not", "Turns the checks after it around."),
    word(
        "deep",
        "Compares by value, not identity, in `equal`, `include`, `property` and `members`.",
    ),
    word(
        "nested",
        "Lets `property` and `include` take a path such as `\"a.b[0]\"`.",
    ),
    word(
        "own",
        "`property` and `include` look only at the object's own keys.",
    ),
    word("any", "`keys` passes when the value has any of the keys."),
    word(
        "all",
        "`keys` passes only when the value has all of the keys, and no others.",
    ),
    word("ok", "Checks the value is truthy."),
    word("true", "Checks the value is `true`."),
    word("false", "Checks the value is `false`."),
    word("null", "Checks the value is `null`."),
    word("undefined", "Checks the value is `undefined`."),
    word("NaN", "Checks the value is `NaN`."),
    word("finite", "Checks the value is a finite number."),
    word(
        "exist",
        "Checks the value is neither `null` nor `undefined`.",
    ),
    word(
        "empty",
        "Checks text, a list, a map or a set has nothing in it, or an object has no keys.",
    ),
    word("json", "Checks a response's body is JSON."),
    check(
        "equal",
        "(expected)",
        "Checks the value is `expected` (with `deep`, equal by value).",
    ),
    check("equals", "(expected)", SAME_AS),
    check("eq", "(expected)", SAME_AS),
    check(
        "eql",
        "(expected)",
        "Checks the value equals `expected` by value, as `deep.equal`.",
    ),
    check("eqls", "(expected)", SAME_AS),
    check(
        "above",
        "(n)",
        "Checks the value, or its length after `length`, is above `n`.",
    ),
    check("gt", "(n)", SAME_AS),
    check("greaterThan", "(n)", SAME_AS),
    check("least", "(n)", "Checks the value is at least `n`."),
    check("gte", "(n)", SAME_AS),
    check("greaterThanOrEqual", "(n)", SAME_AS),
    check("below", "(n)", "Checks the value is below `n`."),
    check("lt", "(n)", SAME_AS),
    check("lessThan", "(n)", SAME_AS),
    check("most", "(n)", "Checks the value is at most `n`."),
    check("lte", "(n)", SAME_AS),
    check("lessThanOrEqual", "(n)", SAME_AS),
    check(
        "within",
        "(low, high)",
        "Checks the value is from `low` to `high`, both included.",
    ),
    check(
        "closeTo",
        "(n, delta)",
        "Checks the value is within `delta` of `n`.",
    ),
    check("approximately", "(n, delta)", SAME_AS),
    chainable(
        "a",
        "(type)",
        "Checks the value's type: `\"string\"`, `\"number\"`, `\"object\"`, `\"array\"`, `\"null\"` and so on.",
    ),
    chainable("an", "(type)", SAME_AS),
    check(
        "instanceof",
        "(constructor)",
        "Checks the value was made by `constructor`.",
    ),
    check("instanceOf", "(constructor)", SAME_AS),
    check(
        "oneOf",
        "(list)",
        "Checks the value is one of those in `list`.",
    ),
    check(
        "satisfy",
        "(fn)",
        "Checks `fn(value)` returns something truthy.",
    ),
    check("satisfies", "(fn)", SAME_AS),
    chainable(
        "include",
        "(item)",
        "Checks text holds `item`, a list has it, or an object has its keys and values.",
    ),
    chainable("includes", "(item)", SAME_AS),
    chainable("contain", "(item)", SAME_AS),
    chainable("contains", "(item)", SAME_AS),
    check("string", "(text)", "Checks the value holds `text`."),
    check(
        "match",
        "(pattern)",
        "Checks text matches a regular expression.",
    ),
    check("matches", "(pattern)", SAME_AS),
    chainable(
        "length",
        "(n)",
        "Checks the length is `n`; as a word, `length.above(2)` checks the length.",
    ),
    check("lengthOf", "(n)", "Checks the length is `n`."),
    check(
        "property",
        "(name, value?)",
        "Checks the value has a property, and with `value`, that it holds it.",
    ),
    check(
        "ownProperty",
        "(name, value?)",
        "Checks the value has a property of its own.",
    ),
    check("haveOwnProperty", "(name, value?)", SAME_AS),
    check(
        "nestedProperty",
        "(path, value?)",
        "Checks the value has a property at a path such as `\"a.b[0]\"`.",
    ),
    check(
        "keys",
        "(...names)",
        "Checks the object's keys: all of them by default, any of them after `any`.",
    ),
    check("key", "(...names)", SAME_AS),
    check(
        "members",
        "(list)",
        "Checks a list has the same members as `list`, in any order; after `include`, that it has them.",
    ),
    check(
        "throw",
        "(expected?, message?)",
        "Checks a function throws, and what: an error type, text it holds or a pattern.",
    ),
    check("throws", "(expected?, message?)", SAME_AS),
    check("Throw", "(expected?, message?)", SAME_AS),
    check("status", "(code)", "Checks a response's status code."),
    check(
        "header",
        "(name, value?)",
        "Checks a response has a header, and with `value`, its value.",
    ),
    check(
        "body",
        "(expected)",
        "Checks a response's body, as data or text.",
    ),
    check("withBody", "(expected)", SAME_AS),
    check(
        "jsonBody",
        "(path?, value?)",
        "Checks a response's JSON body has a path, and with `value`, its value there.",
    ),
];

const PY_GLOBALS: &[Member] = &[
    object("req", Ty::Req, REQ_DOC),
    Member {
        called: Ty::Value,
        after_response: true,
        ..object("res", Ty::Res, RES_DOC)
    },
    object("vars", Ty::Vars, VARS_DOC),
    object("env", Ty::Env, ENV_DOC),
    object("runner", Ty::Runner, "The collection run this send is in."),
    object("collection", Ty::Collection, "The collection."),
    function(
        "test",
        "(name, fn=None)",
        "Adds a test. Use it as `@test(\"name\")` above a function, as `@test` alone (the function's name is the test's), or as `test(\"name\", fn)`. Async functions are awaited.",
    ),
    function(
        "skip",
        "(reason=None)",
        "Ends the test it is called in, which then counts as skipped, with the reason if you give one: it neither passes nor fails.",
    ),
    Member {
        called: Ty::Assertion,
        ..function("expect", "(value, message=None)", EXPECT_DOC)
    },
    object("console", Ty::Console, CONSOLE_DOC),
    function(
        "interpolate",
        "(value)",
        "Fills in the `{{placeholders}}` of text, or of every string in data.",
    ),
];

const PY_REQ: &[Member] = &[
    prop("name", "The request's name."),
    prop("method", "The method, such as `GET`. Can be set."),
    prop("url", "The URL, with its `{{placeholders}}`. Can be set."),
    prop(
        "headers",
        "The headers, as a dict. Names match ignoring case in the methods.",
    ),
    prop(
        "body",
        "The body: JSON as data, a form as a dict of fields, other bodies as text. Can be set.",
    ),
    prop("timeout", "The time limit in milliseconds, or `None`."),
    prop(
        "max_redirects",
        "How many redirects are followed, or `None`.",
    ),
    method(
        "get_header",
        "(name, default=None)",
        "A header's value, by name in any case.",
    ),
    method(
        "set_header",
        "(name, value)",
        "Sets a header, replacing one with the same name in any case.",
    ),
    method(
        "set_headers",
        "(headers)",
        "Replaces all the headers with those of a dict.",
    ),
    method("delete_header", "(name)", "Removes a header."),
    method(
        "set_timeout",
        "(ms)",
        "Sets the time limit for this send, in milliseconds.",
    ),
    method(
        "set_max_redirects",
        "(count)",
        "Sets how many redirects are followed; 0 follows none.",
    ),
];

const PY_RES: &[Member] = &[
    prop("status", "The status code, such as 200."),
    prop("status_text", "The status text, such as `OK`."),
    prop(
        "headers",
        "The headers, by lower-case name. `set-cookie` is a list.",
    ),
    prop("body", "The body: JSON as data, anything else as text."),
    prop("time", "How long the response took, in milliseconds."),
    prop("size", "The body's size in bytes."),
    method(
        "get_header",
        "(name, default=None)",
        "A header's value, by name in any case.",
    ),
    method("text", "()", "The body as text."),
    method(
        "json",
        "()",
        "The body parsed as JSON; raises `ValueError` when it isn't JSON.",
    ),
];

const PY_VARS: &[Member] = &[
    named(
        "get",
        "(name, default=None)",
        "What `{{name}}` would give: a value set in this run, the data row's, the request's, its folders', the environment's or the collection's. `vars[\"name\"]` reads it too.",
    ),
    named(
        "set",
        "(name, value)",
        "Sets a value for the rest of the run, above every other. `vars[\"name\"] = value` sets it too.",
    ),
    named(
        "has",
        "(name)",
        "Whether `{{name}}` has a value; `\"name\" in vars` asks the same.",
    ),
    named("unset", "(name)", "Removes a value set in this run."),
    method(
        "interpolate",
        "(value)",
        "Fills in the `{{placeholders}}` of text, or of every string in data.",
    ),
    method("to_dict", "()", "Every variable and its value."),
    named("collection", "(name)", "A collection variable's value."),
    named("folder", "(name)", "A folder variable's value."),
    named("request", "(name)", "A request variable's value."),
    named(
        "process",
        "(name)",
        "A variable of Butter's own process environment.",
    ),
    method("clear", "()", "Removes every value set in this run."),
];

const PY_ENV: &[Member] = &[
    prop("name", "The environment's name, or `None`."),
    named(
        "get",
        "(name, default=None)",
        "An environment variable's value. `env[\"name\"]` reads it too.",
    ),
    named(
        "set",
        "(name, value, persist=False)",
        "Sets an environment variable for this run. With `persist=True` it is saved to the environment's file, or the secret store for a secret.",
    ),
    named("has", "(name)", "Whether the environment has the variable."),
    named(
        "unset",
        "(name, persist=False)",
        "Removes an environment variable, from its file too with `persist=True`.",
    ),
    method(
        "to_dict",
        "()",
        "The environment's variables and their values.",
    ),
];

const PY_RUNNER: &[Member] = &[
    prop("iteration", "The round of the run, from 0."),
    prop("iterations", "How many rounds the run has."),
    prop("data", "The data file's row for this round, as a dict."),
    method(
        "skip_request",
        "()",
        "Skips this request: it isn't sent. In a pre-request script.",
    ),
    method("stop", "()", "Stops the collection run after this request."),
    method(
        "set_next_request",
        "(name)",
        "The request to run next, by name; `None` stops the run.",
    ),
];

const PY_COLLECTION: &[Member] = &[
    prop("name", "The collection's name."),
    prop("dir", "The collection's folder."),
];

const PY_EXPECT: &[Member] = &[
    word("to", WORD_DOC),
    word("be", WORD_DOC),
    word("been", WORD_DOC),
    word("is_", WORD_DOC),
    word("that", WORD_DOC),
    word("which", WORD_DOC),
    word("and_", WORD_DOC),
    word("has", WORD_DOC),
    word("have", WORD_DOC),
    word("with_", WORD_DOC),
    word("at", WORD_DOC),
    word("of", WORD_DOC),
    word("same", WORD_DOC),
    word("but", WORD_DOC),
    word("does", WORD_DOC),
    word("still", WORD_DOC),
    word("also", WORD_DOC),
    word("not_", "Turns the checks after it around."),
    word("deep", "Compares by value in `equal`."),
    word(
        "ok",
        "Checks the value is truthy; for a response, that its status is 200.",
    ),
    word("true", "Checks the value is `True`."),
    word("false", "Checks the value is `False`."),
    word("none", "Checks the value is `None`."),
    word("null", SAME_AS),
    word("exist", "Checks the value isn't `None`."),
    word("empty", "Checks text, a list or a dict has nothing in it."),
    word("nan", "Checks the value is NaN."),
    word("json", "Checks a response's body is JSON."),
    check("equal", "(expected)", "Checks the value equals `expected`."),
    check("equals", "(expected)", SAME_AS),
    check("eq", "(expected)", SAME_AS),
    check("eql", "(expected)", SAME_AS),
    check(
        "above",
        "(n)",
        "Checks the value, or its length after `length`, is above `n`.",
    ),
    check("gt", "(n)", SAME_AS),
    check("greater_than", "(n)", SAME_AS),
    check("least", "(n)", "Checks the value is at least `n`."),
    check("gte", "(n)", SAME_AS),
    check("below", "(n)", "Checks the value is below `n`."),
    check("lt", "(n)", SAME_AS),
    check("less_than", "(n)", SAME_AS),
    check("most", "(n)", "Checks the value is at most `n`."),
    check("lte", "(n)", SAME_AS),
    check(
        "within",
        "(low, high)",
        "Checks the value is from `low` to `high`, both included.",
    ),
    check(
        "close_to",
        "(n, delta)",
        "Checks the value is within `delta` of `n`.",
    ),
    check("approximately", "(n, delta)", SAME_AS),
    check(
        "a",
        "(kind)",
        "Checks the value's type: a class such as `dict`, or a name such as `\"string\"`, `\"number\"`, `\"list\"` or `\"none\"`.",
    ),
    check("an", "(kind)", SAME_AS),
    check("instance_of", "(kind)", SAME_AS),
    check(
        "one_of",
        "(options)",
        "Checks the value is one of `options`.",
    ),
    check(
        "satisfy",
        "(check)",
        "Checks `check(value)` returns something truthy.",
    ),
    check("string", "(text)", "Checks the value holds `text`."),
    check(
        "match",
        "(pattern)",
        "Checks text matches a regular expression.",
    ),
    check("matches", "(pattern)", SAME_AS),
    chainable(
        "length",
        "(n)",
        "Checks the length is `n`; as a word, `length.above(2)` checks the length.",
    ),
    check("length_of", "(n)", "Checks the length is `n`."),
    chainable(
        "include",
        "(item)",
        "Checks text holds `item`, a list has it, or a dict has its keys and values.",
    ),
    chainable("includes", "(item)", SAME_AS),
    chainable("contain", "(item)", SAME_AS),
    chainable("contains", "(item)", SAME_AS),
    check(
        "members",
        "(items)",
        "Checks a list has the same members as `items`, in any order; after `include`, that it has them.",
    ),
    check("keys", "(*names)", "Checks a dict has the keys."),
    check("key", "(*names)", SAME_AS),
    check(
        "property",
        "(path, value=…)",
        "Checks the value has a key or attribute at a path such as `\"a.b[0]\"`, and with `value`, that it holds it.",
    ),
    check(
        "raises",
        "(kind=Exception, pattern=None)",
        "Checks a function raises `kind`, with a message matching `pattern` when given.",
    ),
    check("throw", "(kind=Exception, pattern=None)", SAME_AS),
    check("status", "(code)", "Checks a response's status code."),
    check(
        "header",
        "(name, value=…)",
        "Checks a response has a header, and with `value`, its value.",
    ),
    check(
        "body",
        "(expected)",
        "Checks a response's body, as data or text.",
    ),
    check(
        "json_body",
        "(path=…, value=…)",
        "Checks a response's JSON body has a path, and with `value`, its value there.",
    ),
];

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;

    const JS: Language = Language::JavaScript;
    const PY: Language = Language::Python;

    /// Completions at the `|` in `text`.
    fn at(language: Language, phase: Phase, text: &str) -> Option<Completions> {
        let offset = text.find('|').unwrap();
        let text = text.replace('|', "");
        complete(language, phase, &text, offset)
    }

    fn labels(c: Option<&Completions>) -> Vec<&'static str> {
        c.map_or_else(Vec::new, |c| c.items.iter().map(|i| i.label).collect())
    }

    #[test]
    fn members_follow_the_dot() {
        let c = at(JS, Phase::PreRequest, "req.setH|");
        assert_eq!(labels(c.as_ref()), ["setHeader", "setHeaders"]);
        let c = c.unwrap();
        assert_eq!(c.replace, 4..8);
        assert!(!c.ask_server);

        let c = at(PY, Phase::PreRequest, "req.|");
        assert!(labels(c.as_ref()).contains(&"set_header"));
        assert!(!labels(c.as_ref()).contains(&"setHeader"));

        // Names holding what was typed come after those starting with it.
        let c = at(JS, Phase::Tests, "res.head|");
        assert_eq!(labels(c.as_ref()), ["headers", "getHeader", "getHeaders"]);
    }

    #[test]
    fn chains_are_followed_through_calls() {
        let c = at(JS, Phase::Tests, "expect(res.status).to.|");
        assert!(labels(c.as_ref()).contains(&"equal"));
        let c = at(
            JS,
            Phase::Tests,
            "expect(res(\"items\")).to.have.length.ab|",
        );
        assert_eq!(labels(c.as_ref()), ["above"]);
        let c = at(
            PY,
            Phase::Tests,
            "expect(res.json()).not_.to.equal(1).and_.|",
        );
        assert!(labels(c.as_ref()).contains(&"raises"));
        let c = at(JS, Phase::Tests, "bru.runner.s|");
        assert_eq!(
            labels(c.as_ref()),
            ["setNextRequest", "skipRequest", "stopExecution"]
        );
        // Data and results the API doesn't describe are left to a server.
        let c = at(JS, Phase::Tests, "res.body.items.|").unwrap();
        assert!(c.items.is_empty() && c.ask_server);
        let c = at(PY, Phase::Tests, "json.|").unwrap();
        assert!(c.items.is_empty() && c.ask_server);
    }

    #[test]
    fn globals_depend_on_the_phase() {
        let c = at(JS, Phase::PreRequest, "r|");
        assert_eq!(labels(c.as_ref()), ["req"]);
        let c = at(JS, Phase::PostResponse, "r|");
        assert_eq!(labels(c.as_ref()), ["req", "res"]);
        assert!(c.unwrap().ask_server);
        assert_eq!(at(JS, Phase::PreRequest, "res.|").unwrap().items, []);
        let c = at(PY, Phase::Tests, "@te|");
        assert_eq!(labels(c.as_ref()), ["test"]);
        // A new name gets no API names.
        assert_eq!(
            labels(at(PY, Phase::Tests, "def te|").as_ref()),
            Vec::<&str>::new()
        );
        assert_eq!(
            labels(at(JS, Phase::Tests, "const re|").as_ref()),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn comments_and_strings() {
        assert_eq!(at(JS, Phase::Tests, "// req.|"), None);
        assert_eq!(at(JS, Phase::Tests, "/* req.| */"), None);
        assert_eq!(at(PY, Phase::Tests, "x = 1  # req.|"), None);
        assert!(at(JS, Phase::Tests, "/* a */ req.|").is_some_and(|c| !c.items.is_empty()));
        // A string that takes no name has nothing to complete.
        assert_eq!(at(JS, Phase::Tests, "console.log(\"req.|"), None);
        // Inside a closed string on an earlier line, code goes on.
        assert_ne!(
            labels(at(PY, Phase::Tests, "a = '''x\ny'''\nreq.|").as_ref()),
            Vec::<&str>::new()
        );
        assert_eq!(at(PY, Phase::Tests, "a = '''x\nreq.|"), None);
    }

    #[test]
    fn variable_names_in_strings() {
        let c = at(JS, Phase::Tests, "vars.get(\"to|\")").unwrap();
        let v = c.variables.unwrap();
        assert_eq!((v.typed.as_str(), v.replace, v.close), ("to", 10..12, ""));
        let c = at(PY, Phase::Tests, "env.set('ba|").unwrap();
        assert_eq!(c.variables.unwrap().typed, "ba");
        let c = at(PY, Phase::Tests, "x = vars[\"|\"]").unwrap();
        assert_eq!(c.variables.unwrap().typed, "");
        let c = at(JS, Phase::Tests, "bru.getEnvVar('|").unwrap();
        assert!(c.variables.is_some());
        // A placeholder in any string.
        let c = at(JS, Phase::Tests, "req.setUrl(`{{base|}}/items`)").unwrap();
        let v = c.variables.unwrap();
        assert_eq!((v.typed.as_str(), v.close), ("base", "}}"));
        assert_eq!(v.replace, 14..20);
        // Not the name of something else.
        assert_eq!(at(JS, Phase::Tests, "req.setHeader('a', '|"), None);
        assert_eq!(at(JS, Phase::Tests, "foo.get('|"), None);
    }

    #[test]
    fn hover_names_what_the_pointer_is_on() {
        let text = "req.setHeader('a', 'b'); expect(res.status).to.equal(200)";
        let h = hover(JS, Phase::Tests, text, 6).unwrap();
        assert_eq!(h.signature, "req.setHeader(name, value)");
        assert_eq!(h.range, 4..13);
        let h = hover(JS, Phase::Tests, text, 1).unwrap();
        assert_eq!(h.signature, "req");
        let at = text.find("equal").unwrap();
        let h = hover(JS, Phase::Tests, text, at + 2).unwrap();
        assert_eq!(h.signature, "expect(…).equal(expected)");
        let at = text.find("status").unwrap();
        assert_eq!(
            hover(JS, Phase::Tests, text, at).unwrap().signature,
            "res.status"
        );
        // Not in strings, nor for names the API doesn't have.
        assert_eq!(hover(JS, Phase::Tests, text, 15), None);
        assert_eq!(hover(JS, Phase::Tests, "foo.bar", 5), None);
        assert_eq!(
            hover(PY, Phase::Tests, "res.status", 5).unwrap().signature,
            "res.status"
        );
        assert_eq!(hover(PY, Phase::PreRequest, "res.status", 5), None);
        let h = hover(PY, Phase::Tests, "@test(\"x\")", 2).unwrap();
        assert_eq!(h.signature, "test(name, fn=None)");
    }

    #[test]
    fn every_name_is_documented_once() {
        for language in [JS, PY] {
            for ty in [
                Ty::Global,
                Ty::Req,
                Ty::Res,
                Ty::Vars,
                Ty::Env,
                Ty::Console,
                Ty::Bru,
                Ty::BruRunner,
                Ty::Runner,
                Ty::Collection,
                Ty::Assertion,
            ] {
                let list = members(language, ty);
                for (i, m) in list.iter().enumerate() {
                    assert!(!m.doc.is_empty(), "{}", m.name);
                    assert!(
                        list[..i].iter().all(|o| o.name != m.name),
                        "{language:?} {ty:?} {} twice",
                        m.name
                    );
                }
            }
        }
    }
}
