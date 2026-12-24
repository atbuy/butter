use std::fmt;

use super::annotation::Annotation;
use super::parse::{self, ParseError};

/// A parsed `.bru` file that remembers its exact original text.
///
/// `Document::parse(s)?.to_string() == s` holds for every input that parses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub(super) items: Vec<Item>,
    pub(super) newline: Newline,
}

/// The line ending a document uses. New lines are written with the same one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Newline {
    Lf,
    CrLf,
}

impl Newline {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Newline::Lf => "\n",
            Newline::CrLf => "\r\n",
        }
    }
}

/// A top-level piece of a document: a block, or text between blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Item {
    /// Blank lines, or lines that aren't part of any block, kept as they are.
    Trivia(String),
    Block(Block),
}

/// A named block such as `meta { … }`, `body:json { … }` or `vars:secret [ … ]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub(super) name: String,
    /// The opening line, including its line ending.
    pub(super) header: String,
    pub(super) body: Body,
    /// The closing line, including its line ending if it has one.
    pub(super) footer: String,
}

/// The contents of a [`Block`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// `key: value` lines.
    Dict(Dict),
    /// Free text, such as a request body, a script or documentation.
    Text(Text),
    /// One value per line.
    List(List),
}

/// The `key: value` lines of a dictionary block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dict {
    pub(super) lines: Vec<DictLine>,
    pub(super) newline: Newline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DictLine {
    Entry(Entry),
    /// A blank line, or a line that isn't a `key: value` pair, kept as it is.
    Other(String),
}

/// One `key: value` pair of a dictionary block.
///
/// A key starting with `~` is disabled: it stays in the file but isn't used.
/// A value can span several lines when written between `'''` markers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The `@name(…)` lines above it.
    pub(super) annotations: Vec<Annotation>,
    pub(super) indent: String,
    /// The key as written, including a leading `~` and any quotes.
    pub(super) key_raw: String,
    /// The `:` and the whitespace after it.
    pub(super) sep: String,
    /// The value as written. For a multi-line value this runs from the opening
    /// `'''` to the closing `'''`, with the line endings in between.
    pub(super) value_raw: String,
    pub(super) eol: String,
    pub(super) newline: Newline,
    pub(super) key: String,
    pub(super) value: String,
    pub(super) enabled: bool,
}

/// The text of a text block, such as a JSON body or a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// Raw lines, each including its line ending.
    pub(super) lines: Vec<String>,
    pub(super) newline: Newline,
}

/// The values of a list block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub(super) lines: Vec<ListLine>,
    pub(super) newline: Newline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ListLine {
    Item(ListItem),
    /// A blank line, kept as it is.
    Other(String),
}

/// One value of a list block. A value starting with `~` is disabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub(super) indent: String,
    /// The value as written, including a leading `~`.
    pub(super) value_raw: String,
    /// What follows the value on its line, such as `,`.
    pub(super) after: String,
    pub(super) eol: String,
    pub(super) value: String,
    pub(super) enabled: bool,
}

/// How block contents are indented.
pub(super) const INDENT: &str = "  ";
pub(super) const INDENT_WIDTH: usize = INDENT.len();

impl Document {
    /// Parses the text of a `.bru` file.
    ///
    /// # Errors
    ///
    /// Returns an error when a block is never closed, or a multi-line value
    /// is never ended. Lines the parser doesn't recognise are not errors: they
    /// are kept as they are.
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        parse::document(text, false)
    }

    /// Parses the inside of an `example` block: see [`Block::inside`].
    pub(crate) fn parse_nested(text: &str) -> Result<Self, ParseError> {
        parse::document(text, true)
    }

    /// The text of a document read by [`Document::parse_nested`], with new
    /// blocks opened as `name: {`.
    pub(crate) fn nested_text(&mut self) -> String {
        for block in self.blocks_mut() {
            if !block.name.is_empty() && !block.header[block.name.len()..].starts_with(':') {
                block.header.insert(block.name.len(), ':');
            }
        }
        self.to_string()
    }

    /// The value of a `key: value` line outside the blocks of a nested
    /// document.
    pub(crate) fn loose(&self, key: &str) -> Option<&str> {
        self.blocks()
            .filter(|b| b.name.is_empty())
            .find_map(|b| b.as_dict()?.entry(key))
            .map(Entry::value)
    }

    /// Sets or, with `None`, removes a `key: value` line outside the blocks
    /// of a nested document. A new line goes after the others.
    pub(crate) fn set_loose(&mut self, key: &str, value: Option<&str>) {
        let newline = self.newline;
        let loose = |item: &Item, wanted: &dyn Fn(&Dict) -> bool| match item {
            Item::Block(block) if block.name.is_empty() => block.as_dict().is_some_and(wanted),
            _ => false,
        };
        // The lines that have the key, or else the first ones there are.
        let holds = |dict: &Dict| dict.entry(key).is_some();
        let any = |dict: &Dict| dict.entries().next().is_some();
        let found = self.items.iter().position(|item| loose(item, &holds));
        let at = found.or_else(|| self.items.iter().position(|item| loose(item, &any)));
        let dict = at.and_then(|at| match &mut self.items[at] {
            Item::Block(block) => block.as_dict_mut(),
            Item::Trivia(_) => None,
        });
        match (dict, value) {
            (Some(dict), Some(value)) => dict.set(key, value),
            (Some(dict), None) => {
                dict.remove(key);
            }
            (None, Some(value)) => {
                let mut block = Block::loose(Vec::new(), newline);
                if let Some(dict) = block.as_dict_mut() {
                    dict.push(key, "").indent.clear();
                    dict.set(key, value);
                }
                self.items.insert(0, Item::Block(block));
            }
            (None, None) => {}
        }
    }

    /// The first line of each block with this name, from 1.
    pub(crate) fn lines_of(&self, name: &str) -> Vec<usize> {
        let mut line = 1;
        let mut out = Vec::new();
        for item in &self.items {
            let text = match item {
                Item::Block(block) => {
                    if block.name == name {
                        out.push(line);
                    }
                    block.to_string()
                }
                Item::Trivia(text) => text.clone(),
            };
            line += text.matches('\n').count();
        }
        out
    }

    /// Puts a block before the `index`th one with the same name, or after
    /// the last one, or at the end when there is none.
    pub(crate) fn insert_nth(&mut self, index: usize, mut block: Block) {
        let at: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, Item::Block(b) if b.name == block.name))
            .map(|(i, _)| i)
            .collect();
        block.set_newline(self.newline);
        let blank = Item::Trivia(self.newline.as_str().to_owned());
        if let Some(&before) = at.get(index) {
            self.items.insert(before, blank);
            self.items.insert(before, Item::Block(block));
        } else if let Some(&last) = at.last().filter(|&&last| last + 1 < self.items.len()) {
            self.items.insert(last + 1, Item::Block(block));
            self.items.insert(last + 1, blank);
        } else {
            self.push_block(block);
        }
    }

    /// Takes out the `index`th block with this name, and the blank line
    /// that set it apart.
    pub(crate) fn remove_nth(&mut self, name: &str, index: usize) -> Option<Block> {
        let at = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| matches!(item, Item::Block(b) if b.name == name))
            .map(|(i, _)| i)
            .nth(index)?;
        self.remove_item(at)
    }

    /// An empty document that writes new lines with `\n`.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            newline: Newline::Lf,
        }
    }

    /// All blocks, in file order.
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.items.iter().filter_map(|item| match item {
            Item::Block(block) => Some(block),
            Item::Trivia(_) => None,
        })
    }

    /// All blocks, in file order, for editing.
    pub fn blocks_mut(&mut self) -> impl Iterator<Item = &mut Block> {
        self.items.iter_mut().filter_map(|item| match item {
            Item::Block(block) => Some(block),
            Item::Trivia(_) => None,
        })
    }

    /// The first block with this name.
    pub fn block(&self, name: &str) -> Option<&Block> {
        self.blocks().find(|block| block.name == name)
    }

    /// The line, from 1, that the first block with this name has its first
    /// line of contents on: the line after its opening line. Errors in a
    /// script block point into the file with it.
    pub fn block_line(&self, name: &str) -> Option<u32> {
        let mut line = 1;
        for item in &self.items {
            match item {
                Item::Block(block) if block.name == name => {
                    return u32::try_from(line + 1).ok();
                }
                Item::Block(block) => line += block.to_string().matches('\n').count(),
                Item::Trivia(text) => line += text.matches('\n').count(),
            }
        }
        None
    }

    /// The first block with this name, for editing.
    pub fn block_mut(&mut self, name: &str) -> Option<&mut Block> {
        self.blocks_mut().find(|block| block.name == name)
    }

    /// Adds a block at the end of the document, separated by a blank line.
    pub fn push_block(&mut self, mut block: Block) {
        block.set_newline(self.newline);
        let nl = self.newline.as_str();
        if !self.items.is_empty() {
            self.ensure_trailing_newline();
            let ends_blank = self.to_string().ends_with(&format!("{nl}{nl}"));
            if !ends_blank {
                self.items.push(Item::Trivia(nl.to_owned()));
            }
        }
        self.items.push(Item::Block(block));
    }

    /// Adds a block right before the first block named `before`, followed by
    /// a blank line, or at the end when there is no such block.
    pub fn insert_block_before(&mut self, before: &str, mut block: Block) {
        let Some(index) = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Block(b) if b.name == before))
        else {
            return self.push_block(block);
        };
        block.set_newline(self.newline);
        let nl = self.newline.as_str().to_owned();
        self.items.insert(index, Item::Trivia(nl));
        self.items.insert(index, Item::Block(block));
    }

    /// Removes the first block with this name, and the blank line after it.
    pub fn remove_block(&mut self, name: &str) -> Option<Block> {
        let index = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Block(block) if block.name == name))?;
        self.remove_item(index)
    }

    /// Takes out the block at `index` of the items.
    fn remove_item(&mut self, index: usize) -> Option<Block> {
        if !matches!(self.items.get(index), Some(Item::Block(_))) {
            return None;
        }
        let Item::Block(block) = self.items.remove(index) else {
            unreachable!("it was just seen to be a block");
        };
        if let Some(Item::Trivia(trivia)) = self.items.get_mut(index) {
            if let Some(rest) = strip_blank_line(trivia) {
                if rest.is_empty() {
                    self.items.remove(index);
                } else {
                    *trivia = rest.to_owned();
                }
            }
        } else if index > 0 && index == self.items.len() {
            // The block was last: drop the blank line that separated it.
            if let Some(Item::Trivia(trivia)) = self.items.get_mut(index - 1)
                && let Some(rest) = strip_trailing_blank_line(trivia)
            {
                if rest.is_empty() {
                    self.items.remove(index - 1);
                } else {
                    *trivia = rest.to_owned();
                }
            }
        }
        Some(block)
    }

    /// The value of a `key: value` line outside any block, such as an
    /// environment's `color: #CE4F3B`.
    pub fn line(&self, key: &str) -> Option<&str> {
        self.items.iter().find_map(|item| match item {
            Item::Trivia(text) => text.lines().find_map(|line| line_value(line, key)),
            Item::Block(_) => None,
        })
    }

    /// Sets the value of a `key: value` line outside any block, adding it at
    /// the end when there is none. `None` takes the line out. `value` must
    /// fit on one line.
    pub fn set_line(&mut self, key: &str, value: Option<&str>) {
        let nl = self.newline.as_str();
        for (index, item) in self.items.iter_mut().enumerate() {
            let Item::Trivia(text) = item else { continue };
            let mut start = 0;
            let found = text.split_inclusive('\n').find_map(|line| {
                let at = start;
                start += line.len();
                line_value(line, key).map(|_| (at, line.to_owned()))
            });
            let Some((at, line)) = found else { continue };
            let content = line.trim_end_matches(['\r', '\n']);
            if let Some(value) = value {
                text.replace_range(at..at + content.len(), &format!("{key}: {value}"));
            } else {
                text.replace_range(at..at + line.len(), "");
                if text.is_empty() {
                    self.items.remove(index);
                }
            }
            return;
        }
        let Some(value) = value else { return };
        self.ensure_trailing_newline();
        let line = format!("{key}: {value}{nl}");
        match self.items.last_mut() {
            Some(Item::Trivia(text)) => text.push_str(&line),
            _ => self.items.push(Item::Trivia(line)),
        }
    }

    fn ensure_trailing_newline(&mut self) {
        let nl = self.newline.as_str();
        match self.items.last_mut() {
            Some(Item::Block(block)) if !block.name.is_empty() && !block.footer.ends_with('\n') => {
                block.footer.push_str(nl);
            }
            Some(Item::Trivia(trivia)) if !trivia.ends_with('\n') => trivia.push_str(nl),
            _ => {}
        }
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for item in &self.items {
            match item {
                Item::Trivia(text) => f.write_str(text)?,
                Item::Block(block) => block.fmt(f)?,
            }
        }
        Ok(())
    }
}

/// The value when `line` is `key: value`, starting in the first column.
fn line_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    Some(line.strip_prefix(key)?.strip_prefix(':')?.trim())
}

/// If `text` starts with a line holding only whitespace, the text after it.
fn strip_blank_line(text: &str) -> Option<&str> {
    let end = text.find('\n')?;
    text[..end].trim().is_empty().then(|| &text[end + 1..])
}

/// If `text` ends with a line holding only whitespace, the text before it.
fn strip_trailing_blank_line(text: &str) -> Option<&str> {
    let body = text.strip_suffix('\n')?;
    let start = body.rfind('\n').map_or(0, |i| i + 1);
    body[start..].trim().is_empty().then(|| &text[..start])
}

impl Block {
    /// A new, empty dictionary block.
    pub fn dict(name: &str) -> Self {
        Self::with_body(
            name,
            '{',
            Body::Dict(Dict {
                lines: Vec::new(),
                newline: Newline::Lf,
            }),
        )
    }

    /// A new text block holding `text`.
    pub fn text(name: &str, text: &str) -> Self {
        let mut body = Text {
            lines: Vec::new(),
            newline: Newline::Lf,
        };
        body.set(text);
        Self::with_body(name, '{', Body::Text(body))
    }

    /// A new list block holding `values`.
    pub fn list<'a>(name: &str, values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut body = List {
            lines: Vec::new(),
            newline: Newline::Lf,
        };
        for value in values {
            body.push(value);
        }
        Self::with_body(name, '[', Body::List(body))
    }

    /// Lines outside the blocks of a nested document.
    pub(super) fn loose(lines: Vec<DictLine>, newline: Newline) -> Self {
        Self {
            name: String::new(),
            header: String::new(),
            body: Body::Dict(Dict { lines, newline }),
            footer: String::new(),
        }
    }

    /// The text inside a text block with its own indentation taken off, for
    /// [`Document::parse_nested`], and that indentation.
    pub(crate) fn inside(&self) -> Option<(String, String)> {
        let lines = &self.as_text()?.lines;
        let indent = lines
            .iter()
            .find(|l| !l.trim().is_empty())
            .map_or(INDENT, |l| &l[..l.len() - l.trim_start().len()])
            .to_owned();
        let text = lines
            .iter()
            .map(|line| {
                if line.trim().is_empty() {
                    return line.as_str();
                }
                line.strip_prefix(indent.as_str())
                    .unwrap_or_else(|| line.trim_start())
            })
            .collect();
        Some((text, indent))
    }

    /// Replaces the text inside a text block, each line indented by
    /// `indent`: what [`Block::inside`] gives goes back in unchanged.
    pub(crate) fn set_inside(&mut self, text: &str, indent: &str) {
        if let Some(block) = self.as_text_mut() {
            let nl = block.newline.as_str();
            block.lines = text
                .split_inclusive('\n')
                .map(|line| {
                    let end = if line.ends_with('\n') { "" } else { nl };
                    if line.trim().is_empty() {
                        format!("{line}{end}")
                    } else {
                        format!("{indent}{line}{end}")
                    }
                })
                .collect();
        }
    }

    fn with_body(name: &str, open: char, body: Body) -> Self {
        let close = if open == '[' { ']' } else { '}' };
        Self {
            name: name.to_owned(),
            header: format!("{name} {open}\n"),
            body,
            footer: format!("{close}\n"),
        }
    }

    /// The block's name, such as `meta`, `body:json` or `vars:secret`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Renames the block, keeping the rest of its opening line as it was.
    pub fn rename(&mut self, name: &str) {
        let rest = &self.header[self.name.len()..];
        self.header = format!("{name}{rest}");
        name.clone_into(&mut self.name);
    }

    /// The block's contents.
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// The block's contents, for editing.
    pub fn body_mut(&mut self) -> &mut Body {
        &mut self.body
    }

    /// The `key: value` lines, if this is a dictionary block.
    pub fn as_dict(&self) -> Option<&Dict> {
        match &self.body {
            Body::Dict(dict) => Some(dict),
            _ => None,
        }
    }

    /// The `key: value` lines for editing, if this is a dictionary block.
    pub fn as_dict_mut(&mut self) -> Option<&mut Dict> {
        match &mut self.body {
            Body::Dict(dict) => Some(dict),
            _ => None,
        }
    }

    /// The text, if this is a text block.
    pub fn as_text(&self) -> Option<&Text> {
        match &self.body {
            Body::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The text for editing, if this is a text block.
    pub fn as_text_mut(&mut self) -> Option<&mut Text> {
        match &mut self.body {
            Body::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The values, if this is a list block.
    pub fn as_list(&self) -> Option<&List> {
        match &self.body {
            Body::List(list) => Some(list),
            _ => None,
        }
    }

    /// The values for editing, if this is a list block.
    pub fn as_list_mut(&mut self) -> Option<&mut List> {
        match &mut self.body {
            Body::List(list) => Some(list),
            _ => None,
        }
    }

    /// Rewrites a newly built block to use `newline`. Only called on blocks
    /// built by the constructors above, which contain plain `\n` endings.
    fn set_newline(&mut self, newline: Newline) {
        let fix = |s: &mut String| {
            if newline == Newline::CrLf && !s.contains("\r\n") {
                *s = s.replace('\n', "\r\n");
            }
        };
        fix(&mut self.header);
        fix(&mut self.footer);
        match &mut self.body {
            Body::Dict(dict) => {
                if dict.newline != newline {
                    dict.newline = newline;
                    for line in &mut dict.lines {
                        match line {
                            DictLine::Entry(entry) => {
                                entry.newline = newline;
                                for note in &mut entry.annotations {
                                    fix(&mut note.raw);
                                }
                                fix(&mut entry.eol);
                                fix(&mut entry.value_raw);
                            }
                            DictLine::Other(text) => fix(text),
                        }
                    }
                }
            }
            Body::Text(text) => {
                if text.newline != newline {
                    text.newline = newline;
                    text.lines.iter_mut().for_each(fix);
                }
            }
            Body::List(list) => {
                if list.newline != newline {
                    list.newline = newline;
                    for line in &mut list.lines {
                        match line {
                            ListLine::Item(item) => fix(&mut item.eol),
                            ListLine::Other(text) => fix(text),
                        }
                    }
                }
            }
        }
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.header)?;
        match &self.body {
            Body::Dict(dict) => {
                for line in &dict.lines {
                    match line {
                        DictLine::Entry(entry) => entry.fmt(f)?,
                        DictLine::Other(text) => f.write_str(text)?,
                    }
                }
            }
            Body::Text(text) => {
                for line in &text.lines {
                    f.write_str(line)?;
                }
            }
            Body::List(list) => {
                for line in &list.lines {
                    match line {
                        ListLine::Item(item) => {
                            f.write_str(&item.indent)?;
                            f.write_str(&item.value_raw)?;
                            f.write_str(&item.after)?;
                            f.write_str(&item.eol)?;
                        }
                        ListLine::Other(text) => f.write_str(text)?,
                    }
                }
            }
        }
        f.write_str(&self.footer)
    }
}

impl Dict {
    /// All entries in file order, enabled or not.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.lines.iter().filter_map(|line| match line {
            DictLine::Entry(entry) => Some(entry),
            DictLine::Other(_) => None,
        })
    }

    /// All entries in file order, for editing.
    pub fn entries_mut(&mut self) -> impl Iterator<Item = &mut Entry> {
        self.lines.iter_mut().filter_map(|line| match line {
            DictLine::Entry(entry) => Some(entry),
            DictLine::Other(_) => None,
        })
    }

    /// The value of the first enabled entry with this key.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries()
            .find(|entry| entry.enabled && entry.key == key)
            .map(|entry| entry.value.as_str())
    }

    /// The first entry with this key, enabled or not.
    pub fn entry(&self, key: &str) -> Option<&Entry> {
        self.entries().find(|entry| entry.key == key)
    }

    /// The first entry with this key, enabled or not, for editing.
    pub fn entry_mut(&mut self, key: &str) -> Option<&mut Entry> {
        self.entries_mut().find(|entry| entry.key == key)
    }

    /// Sets the value of the first entry with this key, or adds the entry
    /// at the end when there is none.
    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(entry) = self.entry_mut(key) {
            entry.set_value(value);
        } else {
            self.push(key, value);
        }
    }

    /// Sets a list value, such as tags, written one item a line between
    /// `[` and `]`; an empty list removes the entry.
    pub fn set_list(&mut self, key: &str, values: &[String]) {
        if values.is_empty() {
            self.remove(key);
            return;
        }
        if self.entry(key).is_none() {
            self.push(key, "");
        }
        if let Some(entry) = self.entry_mut(key) {
            entry.set_list(values);
        }
    }

    /// Adds an entry after the last one, even if the key already exists
    /// (headers, for example, may repeat).
    pub fn push(&mut self, key: &str, value: &str) -> &mut Entry {
        let indent = self
            .entries()
            .last()
            .map_or_else(|| INDENT.to_owned(), |entry| entry.indent.clone());
        let mut entry = Entry {
            annotations: Vec::new(),
            indent,
            key_raw: String::new(),
            sep: ": ".to_owned(),
            value_raw: String::new(),
            eol: self.newline.as_str().to_owned(),
            newline: self.newline,
            key: String::new(),
            value: String::new(),
            enabled: true,
        };
        entry.set_key(key);
        entry.set_value(value);
        let at = self
            .lines
            .iter()
            .rposition(|line| matches!(line, DictLine::Entry(_)))
            .map_or(0, |i| i + 1);
        self.lines.insert(at, DictLine::Entry(entry));
        match &mut self.lines[at] {
            DictLine::Entry(entry) => entry,
            DictLine::Other(_) => unreachable!("an entry was just inserted here"),
        }
    }

    /// Gives each entry the annotations of the first entry not yet used that
    /// has the key it is about to get. An entry whose new key is in none
    /// keeps its own: it is renamed.
    pub(crate) fn annotations_follow<'a>(&mut self, keys: impl Iterator<Item = &'a str>) {
        let keys: Vec<&str> = keys.collect();
        if self.entries().all(|e| e.annotations.is_empty())
            || self.entries().map(Entry::key).eq(keys.iter().copied())
        {
            return;
        }
        let mut old: Vec<Option<(String, Vec<Annotation>)>> = self
            .entries_mut()
            .map(|e| Some((e.key.clone(), std::mem::take(&mut e.annotations))))
            .collect();
        let mut new: Vec<Option<Vec<Annotation>>> = keys
            .iter()
            .map(|key| {
                old.iter_mut()
                    .find(|o| o.as_ref().is_some_and(|(k, _)| k == key))
                    .and_then(Option::take)
                    .map(|(_, notes)| notes)
            })
            .collect();
        for (ix, notes) in new.iter_mut().enumerate().filter(|(_, n)| n.is_none()) {
            *notes = old.get_mut(ix).and_then(Option::take).map(|(_, n)| n);
        }
        for (entry, notes) in self.entries_mut().zip(new) {
            entry.annotations = notes.unwrap_or_default();
        }
    }

    /// Keeps the first `len` entries and removes the rest. Lines that aren't
    /// entries, such as comments, stay.
    pub fn truncate(&mut self, len: usize) {
        let mut seen = 0;
        self.lines.retain(|line| match line {
            DictLine::Entry(_) => {
                seen += 1;
                seen <= len
            }
            DictLine::Other(_) => true,
        });
    }

    /// Removes every entry with this key and returns how many there were.
    pub fn remove(&mut self, key: &str) -> usize {
        let before = self.lines.len();
        self.lines
            .retain(|line| !matches!(line, DictLine::Entry(entry) if entry.key == key));
        before - self.lines.len()
    }
}

impl Entry {
    /// The key, without a leading `~` or quotes.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The value. For a multi-line value, its lines joined with `\n`.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Whether the entry is used. Disabled entries are written with `~`.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Changes the key, quoting it if it contains characters that need it.
    pub fn set_key(&mut self, key: &str) {
        let tilde = if self.enabled { "" } else { "~" };
        self.key_raw = format!("{tilde}{}", quote_key(key));
        key.clone_into(&mut self.key);
    }

    /// Changes the value. A value containing line breaks is written as a
    /// multi-line value between `'''` markers.
    pub fn set_value(&mut self, value: &str) {
        // A lone `[` would start a list.
        self.write_value(value, value.contains('\n') || value.trim() == "[");
    }

    /// Changes the value, written between `'''` markers even when it is
    /// one line.
    pub(crate) fn set_multiline(&mut self, value: &str) {
        self.write_value(value, true);
    }

    fn write_value(&mut self, value: &str, multiline: bool) {
        let nl = self.newline.as_str();
        if multiline {
            let inner = format!("{}{INDENT}", self.indent);
            let mut raw = format!("'''{nl}");
            for line in value.split('\n') {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if !line.is_empty() {
                    raw.push_str(&inner);
                    raw.push_str(line);
                }
                raw.push_str(nl);
            }
            raw.push_str(&self.indent);
            raw.push_str("'''");
            self.value_raw = raw;
        } else {
            value.clone_into(&mut self.value_raw);
        }
        if self.sep == ":" && !self.value_raw.is_empty() {
            ": ".clone_into(&mut self.sep);
        }
        value.clone_into(&mut self.value);
    }

    /// The items of a list value, written `[a, b]` or one a line between
    /// `[` and `]`; a plain value is a list of one.
    pub fn list(&self) -> Vec<String> {
        let raw = self.value_raw.trim();
        let inner = raw
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .unwrap_or(raw);
        inner
            .split(['\n', ','])
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Makes the value a list, one item a line between `[` and `]`.
    pub fn set_list(&mut self, values: &[String]) {
        let nl = self.newline.as_str();
        let mut raw = format!("[{nl}");
        for value in values {
            raw.push_str(&self.indent);
            raw.push_str(INDENT);
            raw.push_str(value.trim());
            raw.push_str(nl);
        }
        raw.push_str(&self.indent);
        raw.push(']');
        self.value_raw = raw;
        ": ".clone_into(&mut self.sep);
        self.value = values.join("\n");
    }

    /// What its `@description` line says; empty without one.
    pub fn description(&self) -> &str {
        self.annotations
            .iter()
            .find(|a| a.is_description())
            .and_then(|a| a.value.as_deref())
            .unwrap_or_default()
    }

    /// Changes its `@description` line; an empty text removes it.
    pub fn set_description(&mut self, text: &str) {
        if self.description() == text {
            return;
        }
        let at = self.annotations.iter().position(Annotation::is_description);
        if let Some(at) = at {
            self.annotations.remove(at);
        }
        if !text.is_empty() {
            let note = Annotation::description(text, &self.indent, self.newline);
            self.annotations.insert(at.unwrap_or(0), note);
        }
    }

    /// Enables or disables the entry.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if enabled {
                self.key_raw.remove(0);
            } else {
                self.key_raw.insert(0, '~');
            }
        }
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for note in &self.annotations {
            f.write_str(&note.raw)?;
        }
        f.write_str(&self.indent)?;
        f.write_str(&self.key_raw)?;
        f.write_str(&self.sep)?;
        f.write_str(&self.value_raw)?;
        f.write_str(&self.eol)
    }
}

/// Quotes a key when it couldn't be read back otherwise.
fn quote_key(key: &str) -> String {
    let needs_quotes =
        key.is_empty() || key.contains(':') || key.starts_with(['~', '"']) || key.trim() != key;
    if needs_quotes {
        format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        key.to_owned()
    }
}

impl Text {
    /// The text, without the block's indentation, lines joined with `\n`.
    pub fn get(&self) -> String {
        let lines: Vec<&str> = self
            .lines
            .iter()
            .map(|line| {
                let line = line.strip_suffix('\n').unwrap_or(line);
                let line = line.strip_suffix('\r').unwrap_or(line);
                line.strip_prefix(INDENT).unwrap_or(line)
            })
            .collect();
        lines.join("\n")
    }

    /// Replaces the text. Lines are indented as the format requires.
    pub fn set(&mut self, text: &str) {
        let nl = self.newline.as_str();
        self.lines = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\n')
                .map(|line| {
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    if line.is_empty() {
                        nl.to_owned()
                    } else {
                        format!("{INDENT}{line}{nl}")
                    }
                })
                .collect()
        };
    }
}

impl List {
    /// All values in file order, enabled or not.
    pub fn items(&self) -> impl Iterator<Item = &ListItem> {
        self.lines.iter().filter_map(|line| match line {
            ListLine::Item(item) => Some(item),
            ListLine::Other(_) => None,
        })
    }

    /// The enabled values, in file order.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.items()
            .filter(|item| item.enabled)
            .map(|item| item.value.as_str())
    }

    /// Whether an enabled value equal to `value` is in the list.
    pub fn contains(&self, value: &str) -> bool {
        self.values().any(|v| v == value)
    }

    /// Adds a value at the end, putting a comma after the previous one.
    pub fn push(&mut self, value: &str) {
        let indent = match self.last_item_mut() {
            Some(last) => {
                if !last.after.contains(',') {
                    last.after.insert(0, ',');
                }
                last.indent.clone()
            }
            None => INDENT.to_owned(),
        };
        let item = ListItem {
            indent,
            value_raw: value.to_owned(),
            after: String::new(),
            eol: self.newline.as_str().to_owned(),
            value: value.trim_start_matches('~').to_owned(),
            enabled: !value.starts_with('~'),
        };
        let at = self
            .lines
            .iter()
            .rposition(|line| matches!(line, ListLine::Item(_)))
            .map_or(0, |i| i + 1);
        self.lines.insert(at, ListLine::Item(item));
    }

    /// Removes every occurrence of `value` and returns how many there were.
    /// The comma after the new last value is removed, unless every value in
    /// the list had one.
    pub fn remove(&mut self, value: &str) -> usize {
        let removed_last_without_comma = self
            .items()
            .last()
            .is_some_and(|last| last.value == value && !last.after.contains(','));
        let before = self.lines.len();
        self.lines
            .retain(|line| !matches!(line, ListLine::Item(item) if item.value == value));
        let count = before - self.lines.len();
        if count > 0
            && removed_last_without_comma
            && let Some(last) = self.last_item_mut()
            && let Some(i) = last.after.find(',')
        {
            last.after.remove(i);
        }
        count
    }

    /// Switches every occurrence of `value` on or off, writing a leading `~`
    /// for one that is off. Returns how many there were.
    pub fn set_enabled(&mut self, value: &str, enabled: bool) -> usize {
        let mut count = 0;
        for line in &mut self.lines {
            if let ListLine::Item(item) = line
                && item.value == value
            {
                count += 1;
                if item.enabled != enabled {
                    item.enabled = enabled;
                    item.value_raw = if enabled {
                        item.value.clone()
                    } else {
                        format!("~{}", item.value)
                    };
                }
            }
        }
        count
    }

    fn last_item_mut(&mut self) -> Option<&mut ListItem> {
        self.lines.iter_mut().rev().find_map(|line| match line {
            ListLine::Item(item) => Some(item),
            ListLine::Other(_) => None,
        })
    }
}

impl ListItem {
    /// The value, without a leading `~`.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Whether the value is used. Disabled values are written with `~`.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}
