//! The interpreter: one key at a time, against a buffer of text and a
//! cursor.
//!
//! The editor hands over its text and cursor for each key and takes back
//! whatever changed, as one edit. Vim keeps its own undo history from those
//! snapshots, so `u` undoes a whole command, `cw` and the text typed after it
//! included, and a macro replayed with `100@q` is one change for the editor
//! and one redraw.

use std::collections::HashMap;
use std::ops::Range;

use crate::key::{self, Key};
use crate::motion::{self, Kind};
use crate::parse::{self, Cmd, Command, InsertAt, Motion, Object, Op, Parse, Scroll, Target};
use crate::pattern::Pattern;
use crate::text::{
    at_column, char_at, clamp_normal, column, first_non_blank, indent, is_blank, is_last_line,
    last_char, line_count, line_end, line_of, line_start, next, prev, start_of_line,
};

/// The text being edited and the cursor, a byte offset in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub text: String,
    pub cursor: usize,
}

impl Buffer {
    pub fn new(text: impl Into<String>, cursor: usize) -> Self {
        Self {
            text: text.into(),
            cursor,
        }
    }
}

/// What the interpreter needs from the editor around it.
pub trait Host {
    /// The system clipboard, for the `+` and `*` registers.
    fn clipboard(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard(&mut self, _text: &str) {}
    /// The first and last line in view.
    fn view(&self) -> Option<(usize, usize)> {
        None
    }
    /// Scrolls so `line` is at the top (`t`), middle (`z`) or bottom (`b`).
    fn reveal(&mut self, _line: usize, _place: char) {}
    /// Scrolls by lines, down when positive.
    fn scroll_by(&mut self, _lines: isize) {}
}

/// A host with no clipboard and no view.
pub struct NoHost;
impl Host for NoHost {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    Visual,
    VisualLine,
}

/// What a `:` command asks of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// `:w`
    Save,
    /// `:wq`, `:x`, `ZZ`
    SaveAndLeave,
    /// `:q`
    Leave,
    /// `:q!`, `ZQ`
    RevertAndLeave,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    /// Not Vim's key: the editor should handle it, as typing in insert mode.
    pub pass_through: bool,
    pub request: Option<Request>,
}

/// What to show in a status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub mode: Mode,
    /// In insert mode for one command, after Control-O.
    pub one_command: bool,
    /// The keys of a command being typed, as Vim's `showcmd` shows them.
    pub keys: String,
    /// A `:`, `/` or `?` line being typed.
    pub command_line: Option<String>,
    pub recording: Option<char>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Register {
    text: String,
    linewise: bool,
}

struct UndoEntry {
    at: usize,
    /// Where the cursor was before the command that made the change, or
    /// before the selection it was made on.
    cursor: usize,
    removed: String,
    inserted: String,
}

/// Where redoing a change that turned `before` into `after` puts the cursor:
/// where it was when the change began, if that is at most a line away from
/// the changed lines, and otherwise on the first of them, in the same column.
fn redone_at(before: &str, after: &str, at: usize, began: usize, cursor: usize) -> usize {
    let same = |(a, b): &(&str, &str)| a == b;
    let first = before
        .split('\n')
        .zip(after.split('\n'))
        .take_while(same)
        .count()
        .min(line_of(before, at));
    let left = line_count(before).min(line_count(after)) - first;
    let below = before
        .rsplit('\n')
        .zip(after.rsplit('\n'))
        .take(left)
        .take_while(same)
        .count();
    // One past the last changed line.
    let end = line_count(after) - below;
    let line = line_of(before, began);
    let (line, col) = if line + 1 >= first && line <= end {
        (line, column(before, began))
    } else {
        (first, column(before, cursor))
    };
    let line = line.min(line_count(after) - 1);
    clamp_normal(after, at_column(after, start_of_line(after, line), col))
}

/// A change `.` can repeat.
#[derive(Clone, Debug)]
struct Change {
    register: Option<char>,
    count: Option<usize>,
    command: Command,
    /// The size of the selection, for a change made in visual mode.
    visual: Option<Extent>,
    /// What was typed after the command, for one that starts insert mode.
    insert: Option<Inserted>,
}

#[derive(Clone, Copy, Debug)]
enum Extent {
    Chars(usize),
    Lines(usize),
    /// Lines down, and the column the selection ends in.
    Span(usize, usize),
}

/// What was typed, in pieces when the cursor moved in between.
#[derive(Clone, Debug)]
struct Inserted {
    pieces: Vec<Piece>,
    replace: bool,
}

#[derive(Clone, Debug)]
enum Piece {
    Text {
        /// How often Backspace went back past where typing started.
        deleted_before: usize,
        text: String,
    },
    /// An arrow key, Home or End.
    Move(Key),
}

#[derive(Clone, Copy)]
struct OneCommand {
    /// The line the cursor was on, if it was at its end.
    at_end_of: Option<usize>,
    replace: bool,
}

struct InsertSession {
    /// The line and column where typing began, before any move.
    began: (usize, usize),
    start_text: String,
    start_cursor: usize,
    count: usize,
    /// For `o` and `O`: the indent of each line a count repeats.
    new_line: Option<String>,
    /// The start of a line holding only the indent `o`, `O` or Enter added,
    /// removed when leaving insert mode without typing on it.
    auto_indent: Option<usize>,
    /// In replace mode, what each typed character replaced.
    replaced: Vec<Option<char>>,
    replace: bool,
    /// What was typed before the cursor last moved.
    pieces: Vec<Piece>,
    /// The change being made, completed when insert mode ends.
    dot: Option<Change>,
    /// Typing goes on after a click or a command: the change is only one to
    /// repeat when something is typed.
    resumed: bool,
}

impl InsertSession {
    /// What was typed since the cursor last moved, and its text alone.
    fn piece(&self, text: &str, width: usize) -> (Piece, String) {
        let (from, _, to) = diff(&self.start_text, text);
        let mut deleted_before = 0;
        let mut at = self.start_cursor;
        while at > from {
            at = if self.replace {
                prev(&self.start_text, at)
            } else {
                back_from(&self.start_text, at, width)
            };
            deleted_before += 1;
        }
        let text = text[from..to].to_owned();
        let piece = Piece::Text {
            deleted_before,
            text: text.clone(),
        };
        (piece, text)
    }

    /// The change for `.` to repeat, unless there is nothing to it.
    fn finished_change(&mut self) -> Option<Change> {
        let pieces = std::mem::take(&mut self.pieces);
        let nothing = pieces.iter().all(
            |piece| matches!(piece, Piece::Text { deleted_before: 0, text } if text.is_empty()),
        );
        let mut change = self.dot.take()?;
        if self.resumed && nothing {
            return None;
        }
        change.insert = Some(Inserted {
            pieces,
            // After Control-O, `.` inserts, in replace mode as well.
            replace: self.replace && !self.resumed,
        });
        Some(change)
    }
}

/// The last `:s`, for `:s`, `:&`, `&` and `~` in a replacement.
#[derive(Clone)]
struct Substitution {
    pattern: String,
    replacement: String,
    flags: String,
}

#[derive(Clone, Copy)]
struct Region {
    start: usize,
    end: usize,
    linewise: bool,
}

#[allow(clippy::struct_excessive_bools, reason = "independent states")]
pub struct Vim {
    mode: Mode,
    pending: Vec<Key>,
    command_line: Option<String>,
    registers: HashMap<char, Register>,
    /// The column `j` and `k` aim for; `usize::MAX` after `$`.
    curswant: Option<usize>,
    /// Where the cursor was left; anywhere else means it was moved by the
    /// mouse or the editor.
    left_at: usize,
    last_find: Option<(char, char)>,
    search: Option<(String, bool)>,
    highlight: bool,
    last_change: Option<Change>,
    recording: Option<(char, Vec<Key>)>,
    last_played: Option<char>,
    anchor: usize,
    /// Where the cursor was before the selection began, for undo.
    visual_from: Option<usize>,
    last_visual: Option<(Mode, usize, usize)>,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    insert: Option<InsertSession>,
    /// The text and cursor before the change that is still being made.
    change_start: Option<(String, usize)>,
    /// A command or typing changed the text since the last undo step, maybe
    /// to what it was.
    changed: bool,
    /// A key passed on while typing, until its effect is seen.
    passed: Option<Key>,
    last_text: String,
    message: Option<String>,
    failed: bool,
    /// Above 0 while a macro or `.` plays.
    depth: usize,
    repeating: bool,
    /// Typing in insert mode is handled here rather than passed on.
    typing: bool,
    shiftwidth: usize,
    last_inserted: String,
    last_ex: Option<String>,
    last_substitution: Option<Substitution>,
    /// The one command after Control-O while typing.
    one_command: Option<OneCommand>,
    /// Control-R was typed in insert mode; the register comes next.
    insert_register: bool,
    request: Option<Request>,
}

const MAX_UNDO: usize = 1000;
const MAX_DEPTH: usize = 100;

impl Default for Vim {
    fn default() -> Self {
        Self::new()
    }
}

impl Vim {
    pub fn new() -> Self {
        Self {
            mode: Mode::Normal,
            pending: Vec::new(),
            command_line: None,
            registers: HashMap::new(),
            curswant: None,
            left_at: 0,
            last_find: None,
            search: None,
            highlight: false,
            last_change: None,
            recording: None,
            last_played: None,
            anchor: 0,
            visual_from: None,
            last_visual: None,
            undo: Vec::new(),
            redo: Vec::new(),
            insert: None,
            change_start: None,
            changed: false,
            passed: None,
            last_text: String::new(),
            message: None,
            failed: false,
            depth: 0,
            repeating: false,
            typing: false,
            shiftwidth: 2,
            last_inserted: String::new(),
            last_ex: None,
            last_substitution: None,
            one_command: None,
            insert_register: false,
            request: None,
        }
    }

    /// Handle typing in insert mode here instead of passing it on, as when
    /// there is no editor (tests).
    #[must_use]
    pub fn handle_typing(mut self, on: bool) -> Self {
        self.typing = on;
        self
    }

    #[must_use]
    pub fn shiftwidth(mut self, width: usize) -> Self {
        self.shiftwidth = width.max(1);
        self
    }

    /// Starts on a text without counting it as a change.
    pub fn start(&mut self, buf: &Buffer) {
        self.last_text.clone_from(&buf.text);
        self.left_at = buf.cursor;
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn status(&self) -> Status {
        Status {
            mode: self.mode,
            one_command: self.one_command.is_some(),
            keys: self.pending.iter().map(ToString::to_string).collect(),
            command_line: self.command_line.clone(),
            recording: self.recording.as_ref().map(|(r, _)| *r),
            message: self.message.clone(),
        }
    }

    /// The selection to show in visual mode.
    pub fn selection(&self, buf: &Buffer) -> Option<Range<usize>> {
        let r = self.visual_region(buf)?;
        Some(if r.linewise {
            r.start..r.end
        } else {
            r.start..r.end.max(r.start)
        })
    }

    /// Takes a selection made with the mouse as a visual selection.
    pub fn select(&mut self, buf: &mut Buffer, range: Range<usize>) {
        let s = &buf.text;
        let start = range.start.min(s.len());
        let end = range.end.min(s.len());
        if end <= start || !matches!(self.mode, Mode::Normal | Mode::Visual | Mode::VisualLine) {
            return;
        }
        self.pending.clear();
        self.command_line = None;
        self.mode = Mode::Visual;
        self.visual_from = None;
        self.anchor = start;
        buf.cursor = prev(s, end).max(start);
        self.left_at = buf.cursor;
        self.curswant = None;
    }

    /// The matches of the last search, while they are highlighted.
    pub fn highlights(&self, text: &str) -> Vec<Range<usize>> {
        if !self.highlight {
            return Vec::new();
        }
        self.search
            .as_ref()
            .and_then(|(p, _)| Pattern::new(p, false).ok())
            .map_or_default(|p| {
                p.matches(text)
                    .into_iter()
                    .filter(|m| !m.is_empty())
                    .collect()
            })
    }

    /// The text of a register, as `:registers` shows it.
    pub fn register(&self, name: char) -> Option<String> {
        self.registers.get(&name).map(|r| r.text.clone())
    }

    /// Handles one key.
    pub fn key(&mut self, key: Key, buf: &mut Buffer, host: &mut dyn Host) -> Response {
        self.request = None;
        self.message = None;
        self.failed = false;
        if let Some((_, keys)) = &mut self.recording {
            keys.push(key);
        }
        self.sync(buf);
        self.passed = None;
        let typing = self.is_typing();
        let pass_through = self.feed(key, buf, host);
        if pass_through {
            self.passed = Some(key);
        } else if typing && self.is_typing() && buf.text != self.last_text {
            self.changed = true;
        }
        self.keep_up(buf);
        Response {
            pass_through,
            request: self.request.take(),
        }
    }

    /// Takes in what the editor did while typing: call it when the text or
    /// the cursor changed, so a click between two words typed is noticed.
    pub fn follow(&mut self, buf: &mut Buffer) {
        if self.is_typing() {
            self.sync(buf);
            self.keep_up(buf);
        }
    }

    fn keep_up(&mut self, buf: &Buffer) {
        self.last_text.clone_from(&buf.text);
        self.left_at = buf.cursor;
    }

    fn is_typing(&self) -> bool {
        matches!(self.mode, Mode::Insert | Mode::Replace)
    }

    /// Takes in what changed outside: an edit (paste with the mouse, text
    /// reloaded from disk) becomes its own undo step; a cursor moved with
    /// the mouse forgets the column `j` and `k` aimed for, and while typing
    /// starts a new piece.
    fn sync(&mut self, buf: &mut Buffer) {
        buf.cursor = buf.cursor.min(buf.text.len());
        if self.is_typing() {
            if buf.text != self.last_text {
                self.changed = true;
                self.passed = None;
            } else if buf.cursor != self.left_at {
                match self.passed.take() {
                    Some(key) if is_move(key) => self.split_insert(self.left_at, Some(key), buf),
                    None | Some(Key::PageUp | Key::PageDown) => {
                        self.split_insert(self.left_at, None, buf);
                    }
                    // Typed over a bracket that was closed already.
                    Some(_) => {}
                }
            }
        } else if buf.text != self.last_text {
            let before = std::mem::take(&mut self.last_text);
            self.record(&before, buf, self.left_at);
            self.last_text.clone_from(&buf.text);
        }
        if buf.cursor != self.left_at {
            self.curswant = None;
        }
        if self.mode == Mode::Normal {
            buf.cursor = clamp_normal(&buf.text, buf.cursor);
        }
    }

    fn feed(&mut self, key: Key, buf: &mut Buffer, host: &mut dyn Host) -> bool {
        match self.mode {
            Mode::Insert | Mode::Replace => self.insert_key(key, buf, host),
            Mode::Normal | Mode::Visual | Mode::VisualLine => {
                self.normal_key(key, buf, host);
                false
            }
        }
    }

    fn fail(&mut self) {
        self.failed = true;
    }

    fn fail_with(&mut self, message: impl Into<String>) {
        self.failed = true;
        self.message = Some(message.into());
    }

    // ----- Normal and visual mode -----

    fn normal_key(&mut self, key: Key, buf: &mut Buffer, host: &mut dyn Host) {
        if self.pending.is_empty() && key == Key::Char('q') && self.recording.is_some() {
            self.stop_recording();
            return;
        }
        self.pending.push(key);
        let visual = self.is_visual();
        let registers = &self.registers;
        let read = |c: char| {
            registers
                .get(&c.to_ascii_lowercase())
                .map(|r| r.text.clone())
        };
        match parse::parse(&self.pending, visual, &read) {
            Parse::Pending(line) => self.command_line = line,
            Parse::Invalid => {
                self.pending.clear();
                self.command_line = None;
                if !key.is_escape() {
                    self.fail();
                }
                self.end_one_command(buf);
            }
            Parse::Done(cmd) => {
                self.pending.clear();
                self.command_line = None;
                self.execute(cmd, buf, host);
                self.end_one_command(buf);
            }
        }
    }

    fn is_visual(&self) -> bool {
        matches!(self.mode, Mode::Visual | Mode::VisualLine)
    }

    /// Back to insert mode after the one command Control-O allowed.
    fn end_one_command(&mut self, buf: &mut Buffer) {
        if self.is_typing() {
            self.one_command = None;
        }
        if self.mode != Mode::Normal || !self.pending.is_empty() {
            return;
        }
        if let Some(one) = self.one_command.take() {
            let s = &buf.text;
            let at = buf.cursor;
            let on_last = char_at(s, at).is_some() && char_at(s, next(s, at)).is_none();
            // Back past the end of the line if typing was there, or the
            // command aimed for there, as `$` does.
            if on_last
                && (one.at_end_of == Some(line_of(s, at))
                    || self.curswant.is_some_and(|want| want > column(s, at)))
            {
                buf.cursor = line_end(s, at);
            }
            self.begin_insert(buf, 1, None, one.replace);
            self.mode = if one.replace {
                Mode::Replace
            } else {
                Mode::Insert
            };
            self.resume(buf);
        }
    }

    /// Goes on typing where the cursor is now, as a change of its own.
    fn resume(&mut self, buf: &Buffer) {
        if let Some(session) = &mut self.insert {
            session.resumed = true;
            session.pieces.clear();
            session.dot = Some(Change {
                register: None,
                count: None,
                command: Command::Insert(InsertAt::Cursor),
                visual: None,
                insert: None,
            });
        }
        if self.depth == 0 {
            self.change_start = Some((buf.text.clone(), buf.cursor));
        }
    }

    fn execute(&mut self, cmd: Cmd, buf: &mut Buffer, host: &mut dyn Host) {
        let cursor_before = match self.visual_from {
            Some(from) if self.is_visual() => from,
            _ => buf.cursor,
        };
        let undoing = matches!(cmd.command, Command::Undo | Command::Redo);
        let dot = is_change(&cmd.command).then(|| Change {
            register: cmd.register,
            count: cmd.count,
            command: cmd.command.clone(),
            visual: if self.is_visual() {
                self.extent(buf)
            } else {
                None
            },
            insert: None,
        });
        let changes = dot.is_some()
            && !matches!(
                cmd.command,
                Command::Insert(_) | Command::ReplaceMode | Command::VisualInsert { .. }
            );
        self.run(cmd, buf, host);
        self.changed |= changes && !self.failed;

        let typing = self.is_typing();
        if !self.repeating
            && let Some(change) = dot
        {
            if typing {
                if let Some(session) = &mut self.insert {
                    session.dot = Some(change);
                }
            } else if !self.failed {
                self.last_change = Some(change);
            }
        }
        if self.depth == 0 {
            if typing {
                if self.change_start.is_none() {
                    self.change_start = Some((self.last_text.clone(), cursor_before));
                }
            } else if !undoing {
                let before = self.last_text.clone();
                self.record(&before, buf, cursor_before);
            }
        }
        if self.mode == Mode::Normal {
            buf.cursor = clamp_normal(&buf.text, buf.cursor);
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per command")]
    fn run(&mut self, cmd: Cmd, buf: &mut Buffer, host: &mut dyn Host) {
        let count = cmd.count.unwrap_or(1).max(1);
        let reg = cmd.register;
        match cmd.command {
            Command::Move(motion) => self.move_cursor(&motion, cmd.count, buf, host),
            Command::Operate { op, target } => {
                let Some((region, began)) = self.target_region(op, &target, cmd.count, buf, host)
                else {
                    self.fail();
                    return;
                };
                let began = (line_of(&buf.text, began), column(&buf.text, began));
                let special = matches!(
                    target,
                    Target::Motion(
                        Motion::MatchBracket
                            | Motion::Search { .. }
                            | Motion::SearchNext { .. }
                            | Motion::ParagraphFwd
                            | Motion::ParagraphBack
                    )
                );
                let times = if matches!(op, Op::Indent | Op::Outdent) {
                    1
                } else {
                    count
                };
                let _ = times;
                self.operate(op, region, reg, special, 1, buf, host);
                if changes_case(op) {
                    buf.cursor = on_line(buf, began.0, began.1);
                }
            }
            Command::Insert(at) => self.start_insert(at, count, buf),
            Command::ReplaceMode => {
                self.begin_insert(buf, count, None, true);
                self.mode = Mode::Replace;
            }
            Command::DeleteChar { before } => {
                let s = &buf.text;
                let at = buf.cursor;
                let region = if before {
                    let start = line_start(s, at);
                    if at == start {
                        return self.fail();
                    }
                    let mut from = at;
                    for _ in 0..count {
                        if from == start {
                            break;
                        }
                        from = prev(s, from);
                    }
                    Region {
                        start: from,
                        end: at,
                        linewise: false,
                    }
                } else {
                    if char_at(s, at).is_none() {
                        return self.fail();
                    }
                    let mut to = at;
                    for _ in 0..count {
                        if char_at(s, to).is_none() {
                            break;
                        }
                        to = next(s, to);
                    }
                    Region {
                        start: at,
                        end: to,
                        linewise: false,
                    }
                };
                self.operate(Op::Delete, region, reg, false, 1, buf, host);
            }
            Command::SubstituteChar => {
                let s = &buf.text;
                let mut to = buf.cursor;
                for _ in 0..count {
                    if char_at(s, to).is_none() {
                        break;
                    }
                    to = next(s, to);
                }
                let region = Region {
                    start: buf.cursor,
                    end: to,
                    linewise: false,
                };
                self.operate(Op::Change, region, reg, false, 1, buf, host);
            }
            Command::ToEnd(op) => {
                let target = Target::Motion(Motion::LineEnd);
                let Some((region, _)) = self.target_region(op, &target, cmd.count, buf, host)
                else {
                    return self.fail();
                };
                self.operate(op, region, reg, false, 1, buf, host);
            }
            Command::Paste { before, move_after } => {
                self.paste(reg, count, before, move_after, buf, host);
            }
            Command::Join { spaces } => self.join_command(count, cmd.count.is_some(), spaces, buf),
            Command::ReplaceChar(key) => self.replace_chars(key, count, buf),
            Command::ToggleCaseChar => {
                let s = &buf.text;
                let start = buf.cursor;
                if char_at(s, start).is_none() {
                    return self.fail();
                }
                let mut end = start;
                for _ in 0..count {
                    if char_at(s, end).is_none() {
                        break;
                    }
                    end = next(s, end);
                }
                let toggled = map_case(&s[start..end], Op::Toggle);
                buf.text.replace_range(start..end, &toggled);
                buf.cursor = clamp_normal(&buf.text, start + toggled.len());
                self.curswant = None;
            }
            Command::Undo => {
                for _ in 0..count {
                    if !self.undo_step(buf, true) {
                        break;
                    }
                }
            }
            Command::Redo => {
                for _ in 0..count {
                    if !self.undo_step(buf, false) {
                        break;
                    }
                }
            }
            Command::Repeat => self.repeat(cmd.count, buf, host),
            Command::Record(reg) => self.recording = Some((reg, Vec::new())),
            Command::Play(reg) => self.play(reg, count, buf, host),
            Command::Visual { line } => self.visual(line, buf),
            Command::Reselect => self.reselect(buf),
            Command::SwapEnds => std::mem::swap(&mut self.anchor, &mut buf.cursor),
            Command::Ex(line) => {
                self.leave_visual(buf);
                self.ex(&line, buf, host);
            }
            Command::Increment(delta) => {
                let delta = delta.saturating_mul(i64::try_from(count).unwrap_or(i64::MAX));
                if let Some(region) = self.visual_region(buf) {
                    self.leave_visual(buf);
                    self.increment_lines(region, delta, buf);
                } else {
                    self.increment(delta, buf);
                }
            }
            Command::Scroll(scroll) => self.scroll(scroll, count, buf, host),
            Command::Escape => {
                if self.is_visual() {
                    self.leave_visual(buf);
                }
            }
            Command::VisualOp(op) => {
                let Some(region) = self.visual_region(buf) else {
                    return;
                };
                let upwards = buf.cursor < self.anchor;
                self.leave_visual(buf);
                let times = if matches!(op, Op::Indent | Op::Outdent) {
                    count
                } else {
                    1
                };
                let began = (
                    line_of(&buf.text, buf.cursor),
                    column(&buf.text, buf.cursor),
                );
                self.operate(op, region, reg, false, times, buf, host);
                if changes_case(op) && region.linewise && upwards {
                    buf.cursor = on_line(buf, began.0, began.1);
                }
            }
            Command::VisualLinesOp(op) => {
                let Some(mut region) = self.visual_region(buf) else {
                    return;
                };
                region = Region {
                    start: line_start(&buf.text, region.start),
                    end: line_end(&buf.text, prev(&buf.text, region.end).max(region.start)),
                    linewise: true,
                };
                self.leave_visual(buf);
                self.operate(op, region, reg, false, 1, buf, host);
            }
            Command::VisualObject { object, around } => {
                self.visual_object(object, around, count, buf);
            }
            Command::VisualReplace(key) => {
                let Some(region) = self.visual_region(buf) else {
                    return;
                };
                self.leave_visual(buf);
                let Some(c) = replacement_char(key) else {
                    return;
                };
                let s = &buf.text;
                let replaced: String = s[region.start..region.end]
                    .chars()
                    .map(|ch| if ch == '\n' { ch } else { c })
                    .collect();
                buf.text.replace_range(region.start..region.end, &replaced);
                buf.cursor = region.start;
            }
            Command::VisualInsert { append } => {
                let Some(region) = self.visual_region(buf) else {
                    return;
                };
                self.leave_visual(buf);
                buf.cursor = if append {
                    let last = prev(&buf.text, region.end).max(region.start);
                    region.end.min(line_end(&buf.text, last))
                } else {
                    region.start
                };
                self.begin_insert(buf, 1, None, false);
                self.mode = Mode::Insert;
            }
        }
    }

    // ----- Motions -----

    /// The column `j` and `k` aim for.
    fn want(&self, buf: &Buffer) -> usize {
        self.curswant
            .unwrap_or_else(|| column(&buf.text, buf.cursor))
    }

    fn move_cursor(
        &mut self,
        motion: &Motion,
        count: Option<usize>,
        buf: &mut Buffer,
        host: &mut dyn Host,
    ) {
        let want = self.want(buf);
        let Some((at, _)) = self.motion(motion, count, None, buf, host) else {
            self.fail();
            return;
        };
        buf.cursor = at;
        match motion {
            Motion::Up
            | Motion::Down
            | Motion::FirstLine
            | Motion::LastLine
            | Motion::ScreenTop
            | Motion::ScreenMiddle
            | Motion::ScreenBottom => {
                self.curswant = Some(want);
            }
            Motion::LineEnd => {
                self.curswant = Some(usize::MAX);
                if self.is_visual() {
                    buf.cursor = line_end(&buf.text, at);
                }
            }
            _ => self.curswant = None,
        }
        if !self.is_visual() {
            buf.cursor = clamp_normal(&buf.text, buf.cursor);
        }
    }

    /// Where a motion goes and how its end counts. `None` when it can't move.
    #[allow(clippy::too_many_lines, reason = "one arm per motion")]
    fn motion(
        &mut self,
        motion: &Motion,
        count: Option<usize>,
        op: Option<Op>,
        buf: &Buffer,
        host: &mut dyn Host,
    ) -> Option<(usize, Kind)> {
        let s = buf.text.as_str();
        let at = buf.cursor;
        let n = count.unwrap_or(1).max(1);
        let line = line_of(s, at);
        let lines = line_count(s);
        let want = self.want(buf);
        let forward_word = |(pos, ok): (usize, bool), this: &mut Self| {
            if !ok && op.is_none() {
                this.fail();
            }
            if pos > at && char_at(s, pos).is_none() && pos != line_start(s, pos) {
                // Off the end of the line: back onto its last character.
                (prev(s, pos), Kind::Inclusive)
            } else {
                (pos, Kind::Exclusive)
            }
        };
        Some(match motion {
            Motion::Left => {
                let start = line_start(s, at);
                if at == start {
                    return None;
                }
                let mut pos = at;
                for _ in 0..n {
                    if pos == start {
                        break;
                    }
                    pos = prev(s, pos);
                }
                (pos, Kind::Exclusive)
            }
            Motion::Right => {
                let mut pos = at;
                for _ in 0..n {
                    if char_at(s, pos).is_none() {
                        break;
                    }
                    let next_pos = next(s, pos);
                    if op.is_none() && !self.is_visual() && char_at(s, next_pos).is_none() {
                        break;
                    }
                    if self.is_visual() && char_at(s, next_pos).is_none() {
                        break;
                    }
                    pos = next_pos;
                }
                if pos == at {
                    return None;
                }
                (pos, Kind::Exclusive)
            }
            Motion::Up | Motion::Down => {
                let target = if *motion == Motion::Down {
                    if line + 1 >= lines {
                        return None;
                    }
                    (line + n).min(lines - 1)
                } else {
                    if line == 0 {
                        return None;
                    }
                    line.saturating_sub(n)
                };
                (on_line(buf, target, want), Kind::Linewise)
            }
            Motion::WordFwd { big } => {
                let result = motion::word_fwd(s, at, n, *big, op.is_some());
                forward_word(result, self)
            }
            Motion::WordEnd { big } => {
                let (pos, ok) = motion::word_end(s, at, n, *big, false, false);
                if !ok && op.is_none() {
                    self.fail();
                }
                (pos, Kind::Inclusive)
            }
            Motion::WordBack { big } => {
                let (pos, ok) = motion::word_back(s, at, n, *big);
                if !ok {
                    return None;
                }
                (pos, Kind::Exclusive)
            }
            Motion::WordEndBack { big } => {
                let (pos, ok) = motion::word_end_back(s, at, n, *big);
                if !ok {
                    return None;
                }
                (pos, Kind::Inclusive)
            }
            Motion::LineStart => (line_start(s, at), Kind::Exclusive),
            Motion::FirstNonBlank => (first_non_blank(s, at), Kind::Exclusive),
            Motion::LineEnd | Motion::LastNonBlank => {
                if line + n > lines {
                    return None;
                }
                let start = start_of_line(s, line + n - 1);
                let end = line_end(s, start);
                let pos = if *motion == Motion::LastNonBlank {
                    let trimmed = s[start..end].trim_end_matches(is_blank).len();
                    if trimmed == 0 {
                        start
                    } else {
                        prev(s, start + trimmed)
                    }
                } else if end > start {
                    prev(s, end)
                } else {
                    start
                };
                (pos, Kind::Inclusive)
            }
            Motion::FirstLine | Motion::LastLine => {
                let target = match count {
                    Some(c) => c.clamp(1, lines) - 1,
                    None if *motion == Motion::FirstLine => 0,
                    None => lines - 1,
                };
                (on_line(buf, target, want), Kind::Linewise)
            }
            Motion::Find { kind, ch } => {
                self.last_find = Some((*kind, *ch));
                let pos = motion::find_char(s, at, *kind, *ch, n, false)?;
                (
                    pos,
                    if *kind == 'f' || *kind == 't' {
                        Kind::Inclusive
                    } else {
                        Kind::Exclusive
                    },
                )
            }
            Motion::RepeatFind { reverse } => {
                let (kind, ch) = self.last_find?;
                let kind = if *reverse { flip_find(kind) } else { kind };
                let pos = motion::find_char(s, at, kind, ch, n, true)?;
                (
                    pos,
                    if kind == 'f' || kind == 't' {
                        Kind::Inclusive
                    } else {
                        Kind::Exclusive
                    },
                )
            }
            Motion::MatchBracket => {
                if let Some(percent) = count {
                    if percent > 100 {
                        return None;
                    }
                    let target = (percent * lines).div_ceil(100).max(1) - 1;
                    (first_non_blank(s, start_of_line(s, target)), Kind::Linewise)
                } else {
                    (motion::match_bracket(s, at)?, Kind::Inclusive)
                }
            }
            Motion::ParagraphFwd | Motion::ParagraphBack => {
                let (pos, inclusive) =
                    motion::paragraph(s, at, n, *motion == Motion::ParagraphFwd)?;
                (
                    pos,
                    if inclusive {
                        Kind::Inclusive
                    } else {
                        Kind::Exclusive
                    },
                )
            }
            Motion::NextLine => (
                motion::line_first_non_blank(s, at, signed(n))?,
                Kind::Linewise,
            ),
            Motion::PrevLine => (
                motion::line_first_non_blank(s, at, -signed(n))?,
                Kind::Linewise,
            ),
            Motion::CurrentLine => (
                motion::line_first_non_blank(s, at, signed(n - 1))?,
                Kind::Linewise,
            ),
            Motion::Column => {
                let start = line_start(s, at);
                let pos = at_column(s, start, n - 1);
                (
                    if op.is_none() {
                        clamp_normal(s, pos)
                    } else {
                        pos
                    },
                    Kind::Exclusive,
                )
            }
            Motion::ScreenTop | Motion::ScreenMiddle | Motion::ScreenBottom => {
                let (top, bottom) = host.view().unwrap_or((0, lines - 1));
                let bottom = bottom.min(lines - 1);
                let target = match motion {
                    Motion::ScreenTop => (top + n - 1).min(bottom),
                    Motion::ScreenBottom => bottom.saturating_sub(n - 1).max(top),
                    _ => top + (bottom - top) / 2,
                };
                (on_line(buf, target, want), Kind::Linewise)
            }
            Motion::Search { pattern, forward } => {
                let pattern = if pattern.is_empty() {
                    self.search.as_ref()?.0.clone()
                } else {
                    pattern.clone()
                };
                self.search = Some((pattern.clone(), *forward));
                self.highlight = true;
                (
                    self.find_pattern(s, at, &pattern, *forward, n)?,
                    Kind::Exclusive,
                )
            }
            Motion::SearchNext { reverse } => {
                let Some((pattern, forward)) = self.search.clone() else {
                    self.message = Some("E35: No previous regular expression".to_owned());
                    return None;
                };
                self.highlight = true;
                (
                    self.find_pattern(s, at, &pattern, forward != *reverse, n)?,
                    Kind::Exclusive,
                )
            }
            Motion::SearchWord { forward, whole } => {
                let (word, keyword) = word_under(s, at)?;
                let escaped = escape_pattern(word);
                let pattern = if *whole && keyword {
                    format!("\\<{escaped}\\>")
                } else {
                    escaped
                };
                self.search = Some((pattern.clone(), *forward));
                self.highlight = true;
                // Search from the start of the word, so `#` skips this one.
                let from = word.as_ptr() as usize - s.as_ptr() as usize;
                (
                    self.find_pattern(s, from, &pattern, *forward, n)?,
                    Kind::Exclusive,
                )
            }
        })
    }

    /// The `count`th match of `pattern` after (or before) `at`, wrapping
    /// around the end of the text.
    fn find_pattern(
        &mut self,
        s: &str,
        at: usize,
        pattern: &str,
        forward: bool,
        count: usize,
    ) -> Option<usize> {
        let compiled = match Pattern::new(pattern, false) {
            Ok(p) => p,
            Err(err) => {
                self.message = Some(err);
                return None;
            }
        };
        let starts: Vec<usize> = compiled.matches(s).into_iter().map(|m| m.start).collect();
        if starts.is_empty() {
            self.message = Some(format!("E486: Pattern not found: {pattern}"));
            return None;
        }
        let mut pos = at;
        for _ in 0..count {
            pos = if forward {
                if let Some(&p) = starts.iter().find(|&&p| p > pos) {
                    p
                } else {
                    self.message = Some("search hit BOTTOM, continuing at TOP".to_owned());
                    starts[0]
                }
            } else if let Some(&p) = starts.iter().rev().find(|&&p| p < pos) {
                p
            } else {
                self.message = Some("search hit TOP, continuing at BOTTOM".to_owned());
                starts[starts.len() - 1]
            };
        }
        Some(pos)
    }

    // ----- Operators -----

    /// What an operator acts on.
    /// What an operator covers, and where it begins: for whole lines, that
    /// isn't the start of the first one.
    fn target_region(
        &mut self,
        op: Op,
        target: &Target,
        count: Option<usize>,
        buf: &Buffer,
        host: &mut dyn Host,
    ) -> Option<(Region, usize)> {
        let s = buf.text.as_str();
        let at = buf.cursor;
        let n = count.unwrap_or(1).max(1);
        match target {
            Target::Lines => {
                if n > 1 && is_last_line(s, at) {
                    return None;
                }
                let first = line_of(s, at);
                let last = (first + n - 1).min(line_count(s) - 1);
                let region = Region {
                    start: line_start(s, at),
                    end: line_end(s, start_of_line(s, last)),
                    linewise: true,
                };
                let began = if n == 1 {
                    at.min(first_non_blank(s, at))
                } else {
                    at
                };
                Some((region, began))
            }
            Target::Motion(Motion::WordFwd { big })
                if op == Op::Change && char_at(s, at).is_some_and(|c| !c.is_whitespace()) =>
            {
                // `cw` changes to the end of the word, like `ce`.
                let (end, _) = motion::word_end(s, at, n, *big, true, false);
                Some((region_between(s, at, end, Kind::Inclusive), at))
            }
            Target::Motion(m) => {
                let (to, kind) = self.motion(m, count, Some(op), buf, host)?;
                Some((region_between(s, at, to, kind), at.min(to)))
            }
            Target::Object { object, around } => {
                let (start, end, kind) = Self::object(*object, *around, n, buf)?;
                Some((region_between(s, start, end, kind), start))
            }
        }
    }

    /// A text object as a start, an end and how the end counts.
    fn object(
        object: Object,
        around: bool,
        count: usize,
        buf: &Buffer,
    ) -> Option<(usize, usize, Kind)> {
        let s = buf.text.as_str();
        let at = buf.cursor;
        match object {
            Object::Word { big } => {
                let o = motion::word_object(s, at, count, around, big)?;
                Some((o.start, o.end, o.kind))
            }
            Object::Pair(open, close) => {
                let o = motion::pair_object(s, at, open, close, around, count)?;
                Some((o.start, o.end, o.kind))
            }
            Object::Quote(q) => {
                let o = motion::quote_object(s, at, q, around)?;
                Some((o.start, o.end, o.kind))
            }
            Object::Tag => {
                let o = motion::tag_object(s, at, around, count)?;
                Some((o.start, o.end, o.kind))
            }
            Object::Paragraph => {
                let (first, last) = motion::paragraph_object(s, at, count, around)?;
                Some((
                    start_of_line(s, first),
                    start_of_line(s, last),
                    Kind::Linewise,
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn operate(
        &mut self,
        op: Op,
        region: Region,
        reg: Option<char>,
        special: bool,
        times: usize,
        buf: &mut Buffer,
        host: &mut dyn Host,
    ) {
        let s = buf.text.clone();
        let Region {
            start,
            end,
            linewise,
        } = region;
        let text = if linewise {
            format!("{}\n", &s[start..end])
        } else {
            s[start..end].to_owned()
        };
        match op {
            Op::Yank => {
                self.store(reg, text, linewise, Store::Yank, host);
                if linewise {
                    if line_of(&s, start) != line_of(&s, buf.cursor) {
                        let want = self.want(buf);
                        buf.cursor = on_line(buf, line_of(&s, start), want);
                    }
                } else {
                    buf.cursor = start;
                }
            }
            Op::Delete => {
                let small = !linewise && !text.contains('\n') && !special;
                self.store(reg, text, linewise, Store::Delete { small }, host);
                if linewise {
                    let want = self.want(buf);
                    let line = line_of(&s, start);
                    let range = if end < s.len() {
                        start..end + 1
                    } else if start > 0 {
                        start - 1..end
                    } else {
                        start..end
                    };
                    buf.text.replace_range(range, "");
                    let line = line.min(line_count(&buf.text) - 1);
                    buf.cursor = on_line(buf, line, want);
                } else {
                    buf.text.replace_range(start..end, "");
                    buf.cursor = clamp_normal(&buf.text, start);
                }
            }
            Op::Change => {
                let small = !linewise && !text.contains('\n') && !special;
                self.store(reg, text, linewise, Store::Delete { small }, host);
                if linewise {
                    let ind = indent(&s, start).to_owned();
                    buf.text.replace_range(start..end, &ind);
                    buf.cursor = start + ind.len();
                } else {
                    buf.text.replace_range(start..end, "");
                    buf.cursor = start;
                }
                self.begin_insert(buf, 1, None, false);
                self.mode = Mode::Insert;
            }
            Op::Indent | Op::Outdent => {
                let first = line_start(&s, start);
                let last_end = line_end(
                    &s,
                    if end > start && !linewise && end == line_start(&s, end) {
                        end - 1
                    } else {
                        end
                    },
                );
                let shifted = shift_lines(
                    &s[first..last_end],
                    op == Op::Indent,
                    self.shiftwidth * times,
                );
                let want = self.want(buf);
                buf.text.replace_range(first..last_end, &shifted);
                // Without 'startofline', on the first line in the same column.
                buf.cursor = on_line(buf, line_of(&buf.text, first), want);
            }
            Op::Lower | Op::Upper | Op::Toggle | Op::Rot13 => {
                let mapped = map_case(&s[start..end], op);
                buf.text.replace_range(start..end, &mapped);
                buf.cursor = start;
            }
        }
        if op != Op::Change {
            self.curswant = None;
        }
    }

    // ----- Registers -----

    fn store(
        &mut self,
        reg: Option<char>,
        text: String,
        linewise: bool,
        kind: Store,
        host: &mut dyn Host,
    ) {
        let value = Register { text, linewise };
        match reg {
            Some('_') => return,
            Some('+' | '*') => host.set_clipboard(&value.text),
            Some(c) if c.is_ascii_uppercase() => {
                let lower = c.to_ascii_lowercase();
                let old = self.registers.remove(&lower).unwrap_or_default();
                let joined = append_register(old, value.clone());
                self.registers.insert(lower, joined.clone());
                self.registers.insert('"', joined);
                return;
            }
            Some(c) if c.is_ascii_alphanumeric() => {
                self.registers.insert(c, value.clone());
            }
            _ => match kind {
                Store::Yank => {
                    self.registers.insert('0', value.clone());
                }
                Store::Delete { small: true } => {
                    self.registers.insert('-', value.clone());
                }
                Store::Delete { small: false } => {
                    for n in (1..9).rev() {
                        let from = char::from_digit(n, 10).unwrap_or('1');
                        let to = char::from_digit(n + 1, 10).unwrap_or('9');
                        if let Some(r) = self.registers.remove(&from) {
                            self.registers.insert(to, r);
                        }
                    }
                    self.registers.insert('1', value.clone());
                }
            },
        }
        self.registers.insert('"', value);
    }

    fn read_register(&self, reg: char, host: &mut dyn Host) -> Option<Register> {
        match reg {
            '+' | '*' => host.clipboard().map(|text| Register {
                linewise: text.ends_with('\n'),
                text,
            }),
            '.' => Some(Register {
                text: self.last_inserted.clone(),
                linewise: false,
            }),
            ':' => self.last_ex.clone().map(|text| Register {
                text,
                linewise: false,
            }),
            '/' => self.search.as_ref().map(|(p, _)| Register {
                text: p.clone(),
                linewise: false,
            }),
            '_' => None,
            c => self.registers.get(&c.to_ascii_lowercase()).cloned(),
        }
    }

    #[allow(clippy::too_many_lines, reason = "over a selection and without one")]
    fn paste(
        &mut self,
        reg: Option<char>,
        count: usize,
        before: bool,
        move_after: bool,
        buf: &mut Buffer,
        host: &mut dyn Host,
    ) {
        let Some(value) = self.read_register(reg.unwrap_or('"'), host) else {
            return self.fail_with(format!("E353: Nothing in register {}", reg.unwrap_or('"')));
        };
        if self.is_visual() {
            let Some(region) = self.visual_region(buf) else {
                return;
            };
            self.leave_visual(buf);
            let s = buf.text.clone();
            let old = if region.linewise {
                format!("{}\n", &s[region.start..region.end])
            } else {
                s[region.start..region.end].to_owned()
            };
            let mut text = value.text.repeat(count);
            if region.linewise && !value.linewise {
                text.push('\n');
            }
            let (from, to) = if region.linewise {
                let end = if region.end < s.len() {
                    region.end + 1
                } else {
                    region.end
                };
                if value.linewise || end > region.end {
                    (region.start, end)
                } else {
                    (region.start, region.end)
                }
            } else if value.linewise {
                text.insert(0, '\n');
                (region.start, region.end)
            } else {
                (region.start, region.end)
            };
            // The last line has no line break to replace.
            if region.linewise && to == region.end && text.ends_with('\n') {
                text.pop();
            }
            buf.text.replace_range(from..to, &text);
            buf.cursor = if value.linewise || region.linewise {
                first_non_blank(
                    &buf.text,
                    from + usize::from(!region.linewise && value.linewise),
                )
            } else {
                clamp_normal(&buf.text, prev(&buf.text, from + text.len()).max(from))
            };
            buf.cursor = clamp_normal(&buf.text, line_start(&buf.text, buf.cursor).max(buf.cursor));
            if !before {
                self.store(
                    None,
                    old,
                    region.linewise,
                    Store::Delete {
                        small: !region.linewise,
                    },
                    host,
                );
            }
            return;
        }
        let s = &buf.text;
        let at = buf.cursor;
        if value.linewise {
            let body = value.text.repeat(count);
            let (insert_at, insert) = if before {
                (line_start(s, at), body.clone())
            } else {
                let end = line_end(s, at);
                (
                    end,
                    format!("\n{}", body.strip_suffix('\n').unwrap_or(&body)),
                )
            };
            buf.text.insert_str(insert_at, &insert);
            let first = if before { insert_at } else { insert_at + 1 };
            buf.cursor = if move_after {
                let after = first + body.len();
                if after >= buf.text.len() {
                    line_start(&buf.text, buf.text.len())
                } else {
                    after
                }
            } else {
                first_non_blank(&buf.text, first)
            };
        } else {
            let body = value.text.repeat(count);
            let insert_at = if before || char_at(s, at).is_none() {
                at
            } else {
                next(s, at)
            };
            buf.text.insert_str(insert_at, &body);
            buf.cursor = if move_after {
                insert_at + body.len()
            } else if body.contains('\n') {
                insert_at
            } else {
                prev(&buf.text, insert_at + body.len()).max(insert_at)
            };
        }
        self.curswant = None;
    }

    fn stop_recording(&mut self) {
        let Some((reg, mut keys)) = self.recording.take() else {
            return;
        };
        // The `q` that stopped it.
        keys.pop();
        let text = key::to_register(&keys);
        if reg.is_ascii_uppercase() {
            let lower = reg.to_ascii_lowercase();
            let old = self.registers.remove(&lower).unwrap_or_default();
            self.registers.insert(
                lower,
                Register {
                    text: old.text + &text,
                    linewise: false,
                },
            );
        } else {
            self.registers.insert(
                reg,
                Register {
                    text,
                    linewise: false,
                },
            );
        }
    }

    fn play(&mut self, reg: char, count: usize, buf: &mut Buffer, host: &mut dyn Host) {
        if self.depth >= MAX_DEPTH {
            return self.fail();
        }
        let reg = if reg == '@' {
            match self.last_played {
                Some(r) => r,
                None => return self.fail_with("E748: No previously used register"),
            }
        } else {
            reg
        };
        self.last_played = Some(reg);
        if reg == ':' {
            let Some(line) = self.last_ex.clone() else {
                return self.fail_with("E30: No previous command line");
            };
            for _ in 0..count {
                self.ex(&line, buf, host);
            }
            return;
        }
        let Some(value) = self.read_register(reg, host) else {
            return self.fail();
        };
        let keys = key::from_register(&value.text);
        self.depth += 1;
        'outer: for _ in 0..count {
            for &k in &keys {
                self.feed(k, buf, host);
                if self.failed {
                    break 'outer;
                }
            }
        }
        self.depth -= 1;
        self.failed = false;
    }

    // ----- Insert mode -----

    fn start_insert(&mut self, at: InsertAt, count: usize, buf: &mut Buffer) {
        let s = &buf.text;
        let cur = buf.cursor;
        let mut new_line = None;
        let mut auto = None;
        match at {
            InsertAt::Cursor => {}
            InsertAt::After => {
                if char_at(s, cur).is_some() {
                    buf.cursor = next(s, cur);
                }
            }
            InsertAt::FirstNonBlank => {
                let start = line_start(s, cur);
                let end = line_end(s, cur);
                buf.cursor = start + s[start..end].find(|c| !is_blank(c)).unwrap_or(end - start);
            }
            InsertAt::LineStart => buf.cursor = line_start(s, cur),
            InsertAt::LineEnd => buf.cursor = line_end(s, cur),
            InsertAt::Below => {
                let ind = indent(s, cur).to_owned();
                let end = line_end(s, cur);
                buf.text.insert_str(end, &format!("\n{ind}"));
                buf.cursor = end + 1 + ind.len();
                if !ind.is_empty() {
                    auto = Some(end + 1);
                }
                new_line = Some(ind);
            }
            InsertAt::Above => {
                let ind = indent(s, cur).to_owned();
                let start = line_start(s, cur);
                buf.text.insert_str(start, &format!("{ind}\n"));
                buf.cursor = start + ind.len();
                if !ind.is_empty() {
                    auto = Some(start);
                }
                new_line = Some(ind);
            }
        }
        self.begin_insert(buf, count, new_line, false);
        if let Some(session) = &mut self.insert {
            session.auto_indent = auto;
        }
        self.mode = Mode::Insert;
    }

    fn begin_insert(
        &mut self,
        buf: &Buffer,
        count: usize,
        new_line: Option<String>,
        replace: bool,
    ) {
        self.insert = Some(InsertSession {
            began: (
                line_of(&buf.text, buf.cursor),
                column(&buf.text, buf.cursor),
            ),
            start_text: buf.text.clone(),
            start_cursor: buf.cursor,
            count,
            new_line,
            auto_indent: None,
            replaced: Vec::new(),
            replace,
            pieces: Vec::new(),
            dot: None,
            resumed: false,
        });
        self.curswant = None;
    }

    #[allow(clippy::too_many_lines, reason = "one arm per key")]
    fn insert_key(&mut self, key: Key, buf: &mut Buffer, host: &mut dyn Host) -> bool {
        let own = self.typing || self.depth > 0 || self.mode == Mode::Replace;
        if self.insert_register {
            self.insert_register = false;
            if let Some(c) = key.char()
                && let Some(value) = self.read_register(c, host)
            {
                self.type_text(&value.text, buf);
            }
            return false;
        }
        if key.is_escape() {
            self.finish_insert(buf, key == Key::Ctrl('c'));
            return false;
        }
        let s = &buf.text;
        let at = buf.cursor;
        match key {
            Key::Ctrl('o') => {
                let at_end = char_at(s, at).is_none() && at != line_start(s, at);
                let length = s.len();
                let replace = self.mode == Mode::Replace;
                if let Some(session) = &mut self.insert {
                    session.count = 1;
                }
                self.finish_insert(buf, false);
                // Less an indent nothing was typed after.
                let at = at - (length - buf.text.len());
                buf.cursor = clamp_normal(&buf.text, at);
                self.one_command = Some(OneCommand {
                    at_end_of: at_end.then(|| line_of(&buf.text, buf.cursor)),
                    replace,
                });
            }
            Key::Ctrl('w') => {
                let start = line_start(s, at);
                if at == start {
                    if at > 0 {
                        buf.text.replace_range(at - 1..at, "");
                        buf.cursor = at - 1;
                    }
                } else {
                    let mut from = at;
                    while from > start && char_at(s, prev(s, from)).is_some_and(is_blank) {
                        from = prev(s, from);
                    }
                    if from > start {
                        let c = class_char(char_at(s, prev(s, from)).unwrap_or(' '));
                        while from > start
                            && char_at(s, prev(s, from))
                                .is_some_and(|ch| !is_blank(ch) && class_char(ch) == c)
                        {
                            from = prev(s, from);
                        }
                    }
                    buf.text.replace_range(from..at, "");
                    buf.cursor = from;
                }
            }
            Key::Ctrl('u') => {
                let start = line_start(s, at);
                let typed_from = self
                    .insert
                    .as_ref()
                    .filter(|i| i.began.0 == line_of(s, at))
                    .map(|i| at_column(s, start, i.began.1))
                    .filter(|&p| p > start && p < at);
                let from = typed_from.unwrap_or_else(|| {
                    let ind = start + indent(s, at).len();
                    if at > ind { ind } else { start }
                });
                if from < at {
                    buf.text.replace_range(from..at, "");
                    buf.cursor = from;
                } else if at == start && at > 0 {
                    buf.text.replace_range(at - 1..at, "");
                    buf.cursor = at - 1;
                }
            }
            Key::Ctrl('h') => self.backspace(buf),
            // The editor's own removes one character.
            Key::Backspace if own || back_from(s, at, self.shiftwidth) != prev(s, at) => {
                self.backspace(buf);
            }
            Key::Ctrl('r') => self.insert_register = true,
            Key::Ctrl('t' | 'd') => {
                let start = line_start(s, at);
                let end = line_end(s, at);
                let shifted = shift_lines(&s[start..end], key == Key::Ctrl('t'), self.shiftwidth);
                let delta = signed(shifted.len()) - signed(end - start);
                buf.text.replace_range(start..end, &shifted);
                buf.cursor = at.saturating_add_signed(delta).max(start);
            }
            Key::Ctrl('a') => {
                let text = self.last_inserted.clone();
                self.type_text(&text, buf);
            }
            Key::Ctrl('e' | 'y') => {
                let line = line_of(s, at);
                let other = if key == Key::Ctrl('e') {
                    line.checked_add(1)
                } else {
                    line.checked_sub(1)
                };
                if let Some(other) = other.filter(|&l| l < line_count(s)) {
                    let pos = at_column(s, start_of_line(s, other), column(s, at));
                    if let Some(c) = char_at(s, pos) {
                        self.type_char(c, buf);
                    }
                }
            }
            Key::Ctrl(_) | Key::Alt(_) => {}
            _ if !own => return true,
            Key::Char(c) => self.type_char(c, buf),
            Key::Tab => self.type_text(&" ".repeat(self.shiftwidth), buf),
            Key::Enter => {
                let ind = indent(s, at).to_owned();
                let ind = if at < line_start(s, at) + ind.len() {
                    String::new()
                } else {
                    ind
                };
                buf.text.insert_str(at, &format!("\n{ind}"));
                buf.cursor = at + 1 + ind.len();
                if let Some(session) = &mut self.insert
                    && !ind.is_empty()
                {
                    session.auto_indent = Some(at + 1);
                }
            }
            Key::Delete => {
                if at < s.len() {
                    buf.text.replace_range(at..next(s, at).max(at + 1), "");
                }
            }
            _ if is_move(key) => {
                if let Some(to) = moved(s, at, key) {
                    buf.cursor = to;
                    self.split_insert(at, Some(key), buf);
                }
            }
            _ => {}
        }
        false
    }

    fn type_char(&mut self, c: char, buf: &mut Buffer) {
        let at = buf.cursor;
        self.changed = true;
        if self.mode == Mode::Replace && char_at(&buf.text, at).is_some() {
            let old = char_at(&buf.text, at);
            let end = next(&buf.text, at);
            buf.text.replace_range(at..end, c.encode_utf8(&mut [0; 4]));
            if let Some(session) = &mut self.insert {
                session.replaced.push(old);
            }
        } else {
            buf.text.insert(at, c);
            if let Some(session) = &mut self.insert {
                if self.mode == Mode::Replace {
                    session.replaced.push(None);
                }
                if session.auto_indent == Some(line_start(&buf.text, at)) && !is_blank(c) {
                    session.auto_indent = None;
                }
            }
        }
        buf.cursor = at + c.len_utf8();
    }

    fn type_text(&mut self, text: &str, buf: &mut Buffer) {
        for c in text.chars() {
            if c == '\n' {
                buf.text.insert(buf.cursor, '\n');
                buf.cursor += 1;
            } else {
                self.type_char(c, buf);
            }
        }
    }

    fn backspace(&mut self, buf: &mut Buffer) {
        let at = buf.cursor;
        if at == 0 {
            return;
        }
        if self.mode == Mode::Replace {
            let restored = self.insert.as_mut().and_then(|s| s.replaced.pop());
            let from = prev(&buf.text, at);
            match restored {
                Some(Some(old)) => buf
                    .text
                    .replace_range(from..at, old.encode_utf8(&mut [0; 4])),
                Some(None) => buf.text.replace_range(from..at, ""),
                None => {}
            }
            buf.cursor = from;
            return;
        }
        let from = back_from(&buf.text, at, self.shiftwidth);
        buf.text.replace_range(from..at, "");
        buf.cursor = from;
    }

    /// The cursor moved from `from` while typing: what was typed until now is a step to
    /// undo, and typing goes on where the cursor is. `.` moves the same way
    /// for a key, and otherwise repeats only what comes next.
    fn split_insert(&mut self, from: usize, key: Option<Key>, buf: &mut Buffer) {
        let Some(session) = &mut self.insert else {
            return;
        };
        let (piece, typed) = session.piece(&buf.text, self.shiftwidth);
        session.pieces.push(piece);
        // A count repeats nothing once the cursor moved.
        session.count = 1;
        session.new_line = None;
        session.replaced.clear();
        if let Some(start) = session.auto_indent.take()
            && line_start(&buf.text, from) == start
            && line_start(&buf.text, buf.cursor) != start
        {
            strip_indent(start, buf);
        }
        session.start_text.clone_from(&buf.text);
        session.start_cursor = buf.cursor;
        if !typed.is_empty() {
            self.last_inserted = typed;
        }
        if let Some(key) = key {
            session.pieces.push(Piece::Move(key));
        } else if let Some(change) = session.finished_change()
            && !self.repeating
        {
            self.last_change = Some(change);
        }
        if self.depth == 0
            && let Some((before, cursor)) = self.change_start.take()
        {
            // Undo goes back past a move nothing was typed before.
            let began = if self.changed || before != buf.text {
                buf.cursor
            } else {
                cursor
            };
            self.record(&before, buf, cursor);
            self.change_start = Some((buf.text.clone(), began));
            self.last_text.clone_from(&buf.text);
        }
        if key.is_none() {
            self.resume(buf);
        }
    }

    fn finish_insert(&mut self, buf: &mut Buffer, interrupted: bool) {
        self.one_command = None;
        let Some(mut session) = self.insert.take() else {
            self.mode = Mode::Normal;
            return;
        };
        let (piece, inserted) = session.piece(&buf.text, self.shiftwidth);
        session.pieces.push(piece);
        if !interrupted && session.count > 1 && !session.replace {
            let piece = match &session.new_line {
                Some(ind) => format!("\n{ind}{inserted}"),
                None => inserted.clone(),
            };
            let repeated = piece.repeat(session.count - 1);
            buf.text.insert_str(buf.cursor, &repeated);
            buf.cursor += repeated.len();
        }
        if !interrupted && session.count > 1 && session.replace {
            for c in inserted.repeat(session.count - 1).chars() {
                self.type_char(c, buf);
            }
        }
        if let Some(start) = session.auto_indent
            && line_start(&buf.text, buf.cursor) == start
        {
            strip_indent(start, buf);
        }
        if buf.cursor > line_start(&buf.text, buf.cursor) {
            buf.cursor = prev(&buf.text, buf.cursor);
        }
        buf.cursor = clamp_normal(&buf.text, buf.cursor);
        self.mode = Mode::Normal;
        if !(inserted.is_empty() && (session.resumed || session.pieces.len() > 1)) {
            self.last_inserted = inserted;
        }
        if let Some(change) = session.finished_change()
            && !self.repeating
        {
            self.last_change = Some(change);
        }
        if self.depth == 0
            && let Some((before, cursor)) = self.change_start.take()
        {
            self.record(&before, buf, cursor);
        }
    }

    // ----- Repeat -----

    fn repeat(&mut self, count: Option<usize>, buf: &mut Buffer, host: &mut dyn Host) {
        let Some(change) = self.last_change.clone() else {
            return self.fail();
        };
        if self.depth >= MAX_DEPTH {
            return self.fail();
        }
        self.repeating = true;
        self.depth += 1;
        if let Some(extent) = change.visual {
            self.anchor = buf.cursor;
            let (mode, end) = extent_end(&buf.text, buf.cursor, extent);
            self.mode = mode;
            buf.cursor = end;
        }
        // `"1p` repeated pastes `"2`, then `"3`, as when going back through
        // deletions for the one wanted.
        let register = match (&change.command, change.register) {
            (Command::Paste { .. }, Some(r @ '1'..='8')) => {
                let next = char::from(r as u8 + 1);
                if let Some(last) = &mut self.last_change {
                    last.register = Some(next);
                }
                Some(next)
            }
            (_, r) => r,
        };
        let cmd = Cmd {
            register,
            count: count.or(change.count),
            command: change.command.clone(),
        };
        self.run(cmd, buf, host);
        self.changed |= !self.failed;
        if let Some(ins) = &change.insert
            && matches!(self.mode, Mode::Insert | Mode::Replace)
        {
            for piece in &ins.pieces {
                match piece {
                    Piece::Text {
                        deleted_before,
                        text,
                    } => {
                        for _ in 0..*deleted_before {
                            self.backspace(buf);
                        }
                        if ins.replace {
                            for c in text.chars() {
                                self.type_char(c, buf);
                            }
                        } else {
                            buf.text.insert_str(buf.cursor, text);
                            buf.cursor += text.len();
                        }
                    }
                    Piece::Move(key) => {
                        let from = buf.cursor;
                        if let Some(to) = moved(&buf.text, from, *key) {
                            buf.cursor = to;
                            self.split_insert(from, Some(*key), buf);
                        }
                    }
                }
            }
            self.finish_insert(buf, false);
        }
        self.depth -= 1;
        self.repeating = false;
        if let (Some(c), Some(last)) = (count, &mut self.last_change) {
            last.count = Some(c);
        }
    }

    // ----- Undo -----

    fn record(&mut self, before: &str, buf: &Buffer, cursor: usize) {
        if self.depth > 0 {
            return;
        }
        // As in Vim, pasting over the same text is a step too.
        let changed = std::mem::take(&mut self.changed);
        let after = buf.text.as_str();
        if before == after && !changed {
            return;
        }
        let (p, old_end, new_end) = diff(before, after);
        self.undo.push(UndoEntry {
            at: if before == after { buf.cursor } else { p },
            cursor,
            removed: before[p..old_end].to_owned(),
            inserted: after[p..new_end].to_owned(),
        });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Undoes (or redoes) one change; false when there is none.
    fn undo_step(&mut self, buf: &mut Buffer, undo: bool) -> bool {
        let entry = if undo {
            self.undo.pop()
        } else {
            self.redo.pop()
        };
        let Some(entry) = entry else {
            self.message = Some(
                if undo {
                    "Already at oldest change"
                } else {
                    "Already at newest change"
                }
                .to_owned(),
            );
            return false;
        };
        let (now, then) = if undo {
            (&entry.inserted, &entry.removed)
        } else {
            (&entry.removed, &entry.inserted)
        };
        let end = entry.at + now.len();
        if buf.text.get(entry.at..end) != Some(now.as_str()) {
            self.message = Some("Can't undo: the text changed".to_owned());
            return false;
        }
        if undo {
            buf.text.replace_range(entry.at..end, then);
            let cursor = buf.text.floor_char_boundary(entry.cursor);
            buf.cursor = clamp_normal(&buf.text, cursor);
        } else {
            let before = buf.text.clone();
            buf.text.replace_range(entry.at..end, then);
            let began = before.floor_char_boundary(entry.cursor);
            buf.cursor = redone_at(&before, &buf.text, entry.at, began, buf.cursor);
        }
        self.curswant = None;
        if undo {
            self.redo.push(entry);
        } else {
            self.undo.push(entry);
        }
        true
    }

    // ----- Visual mode -----

    fn visual(&mut self, line: bool, buf: &mut Buffer) {
        let wanted = if line { Mode::VisualLine } else { Mode::Visual };
        if self.mode == wanted {
            self.leave_visual(buf);
        } else {
            if !self.is_visual() {
                self.anchor = buf.cursor;
                self.visual_from = Some(buf.cursor);
            }
            self.mode = wanted;
        }
    }

    fn leave_visual(&mut self, buf: &mut Buffer) {
        if self.is_visual() {
            self.last_visual = Some((self.mode, self.anchor, buf.cursor));
            self.mode = Mode::Normal;
            buf.cursor = clamp_normal(&buf.text, buf.cursor);
        }
    }

    fn reselect(&mut self, buf: &mut Buffer) {
        let Some((mode, anchor, cursor)) = self.last_visual else {
            return self.fail();
        };
        if self.is_visual() {
            self.last_visual = Some((self.mode, self.anchor, buf.cursor));
        } else {
            self.visual_from = Some(buf.cursor);
        }
        self.mode = mode;
        self.anchor = buf.text.floor_char_boundary(anchor);
        buf.cursor = buf.text.floor_char_boundary(cursor);
    }

    /// The selection as a region: inclusive of the character under its end.
    fn visual_region(&self, buf: &Buffer) -> Option<Region> {
        if !self.is_visual() {
            return None;
        }
        let s = &buf.text;
        let (a, b) = if self.anchor <= buf.cursor {
            (self.anchor, buf.cursor)
        } else {
            (buf.cursor, self.anchor)
        };
        // The text may have changed since the selection began.
        let (a, b) = (s.floor_char_boundary(a), s.floor_char_boundary(b));
        Some(if self.mode == Mode::VisualLine {
            Region {
                start: line_start(s, a),
                end: line_end(s, b),
                linewise: true,
            }
        } else {
            let end = if char_at(s, b).is_some() {
                next(s, b)
            } else if b < s.len() {
                b + 1
            } else {
                b
            };
            Region {
                start: a,
                end,
                linewise: false,
            }
        })
    }

    /// The size of the selection, for `.` to make one the same size.
    fn extent(&self, buf: &Buffer) -> Option<Extent> {
        let r = self.visual_region(buf)?;
        let s = &buf.text;
        let lines = line_of(s, r.end.max(r.start)) - line_of(s, r.start);
        Some(if r.linewise {
            Extent::Lines(lines + 1)
        } else if lines == 0 {
            Extent::Chars(s[r.start..r.end].chars().count())
        } else {
            Extent::Span(lines, column(s, prev(s, r.end)))
        })
    }

    fn visual_object(&mut self, object: Object, around: bool, count: usize, buf: &mut Buffer) {
        let Some((start, end, kind)) = Self::object(object, around, count, buf) else {
            return self.fail();
        };
        let s = &buf.text;
        match kind {
            Kind::Linewise => {
                self.mode = Mode::VisualLine;
                self.anchor = start;
                buf.cursor = end;
            }
            Kind::Inclusive => {
                self.anchor = start;
                buf.cursor = end;
            }
            Kind::Exclusive => {
                self.anchor = start;
                buf.cursor = if end > start {
                    if end == line_start(s, end) {
                        end - 1
                    } else {
                        prev(s, end)
                    }
                } else {
                    start
                };
            }
        }
    }

    // ----- Other commands -----

    fn join_command(&mut self, count: usize, counted: bool, spaces: bool, buf: &mut Buffer) {
        let (first, lines) = if let Some(r) = self.visual_region(buf) {
            let s = &buf.text;
            let first = line_of(s, r.start);
            let last = line_of(
                s,
                r.end
                    .saturating_sub(usize::from(!r.linewise && r.end > r.start))
                    .max(r.start),
            );
            self.leave_visual(buf);
            (first, (last - first + 1).max(2))
        } else {
            (
                line_of(&buf.text, buf.cursor),
                if counted { count.max(2) } else { 2 },
            )
        };
        let total = line_count(&buf.text);
        if first + 1 >= total {
            return self.fail();
        }
        let lines = lines.min(total - first);
        let mut cursor = 0;
        for _ in 1..lines {
            let s = &buf.text;
            let start = start_of_line(s, first);
            let end = line_end(s, start);
            let next_start = end + 1;
            let next_end = line_end(s, next_start);
            let next_text = &s[next_start..next_end];
            if spaces {
                let trimmed = next_text.trim_start_matches(is_blank);
                let current = &s[start..end];
                let add_space = !trimmed.is_empty()
                    && !trimmed.starts_with(')')
                    && !current.is_empty()
                    && !current.ends_with('\t')
                    && !current.ends_with(' ');
                let replacement = if add_space {
                    format!(" {trimmed}")
                } else {
                    trimmed.to_owned()
                };
                cursor = end;
                buf.text.replace_range(end..next_end, &replacement);
            } else {
                cursor = end;
                buf.text.replace_range(end..next_start, "");
            }
        }
        buf.cursor = clamp_normal(&buf.text, cursor);
    }

    fn replace_chars(&mut self, key: Key, count: usize, buf: &mut Buffer) {
        let s = &buf.text;
        let at = buf.cursor;
        let mut end = at;
        for _ in 0..count {
            if char_at(s, end).is_none() {
                return self.fail();
            }
            end = next(s, end);
        }
        if key == Key::Enter {
            buf.text.replace_range(at..end, "\n");
            buf.cursor = at + 1;
            return;
        }
        let Some(c) = replacement_char(key) else {
            return;
        };
        let replaced = c.to_string().repeat(count);
        buf.text.replace_range(at..end, &replaced);
        buf.cursor = prev(&buf.text, at + replaced.len());
    }

    /// Control-A over a selection: the first number in it on each line.
    fn increment_lines(&mut self, region: Region, delta: i64, buf: &mut Buffer) {
        let first = line_of(&buf.text, region.start);
        let last = line_of(&buf.text, region.end.saturating_sub(1).max(region.start));
        let mut changed = false;
        for line in first..=last {
            let s = &buf.text;
            let start = start_of_line(s, line);
            let from = if line == first && !region.linewise {
                region.start
            } else {
                start
            };
            let end = line_end(s, start);
            let Some(digit) = s[from..end].find(|c: char| c.is_ascii_digit()) else {
                continue;
            };
            let mut cursor = Buffer::new(std::mem::take(&mut buf.text), from + digit);
            self.increment(delta, &mut cursor);
            buf.text = cursor.text;
            changed = true;
        }
        if changed {
            self.failed = false;
        } else {
            self.fail();
        }
        buf.cursor = clamp_normal(&buf.text, region.start);
    }

    fn increment(&mut self, delta: i64, buf: &mut Buffer) {
        let s = &buf.text;
        let at = buf.cursor;
        let start = line_start(s, at);
        let end = line_end(s, at);
        let line = &s[start..end];
        let col = at - start;
        let bytes = line.as_bytes();
        // A hexadecimal number around or after the cursor.
        let hex = find_hex(line, col);
        let (from, to, value, radix) = if let Some((from, to)) = hex {
            let Ok(v) = i64::from_str_radix(&line[from + 2..to], 16) else {
                return self.fail();
            };
            (from, to, v, 16)
        } else {
            let mut from = col;
            if bytes.get(from).is_some_and(u8::is_ascii_digit) {
                while from > 0 && bytes[from - 1].is_ascii_digit() {
                    from -= 1;
                }
            } else {
                match bytes[col..].iter().position(u8::is_ascii_digit) {
                    Some(p) => from = col + p,
                    None => return self.fail(),
                }
            }
            let mut to = from;
            while to < bytes.len() && bytes[to].is_ascii_digit() {
                to += 1;
            }
            let negative = from > 0 && bytes[from - 1] == b'-';
            let from = if negative { from - 1 } else { from };
            let Ok(v) = line[from..to].parse::<i64>() else {
                return self.fail();
            };
            (from, to, v, 10)
        };
        let new = value.saturating_add(delta);
        let text = if radix == 16 {
            let digits = to - from - 2;
            let upper = line[from + 2..to].chars().any(|c| c.is_ascii_uppercase());
            let body = if upper {
                format!("{new:0digits$X}")
            } else {
                format!("{new:0digits$x}")
            };
            format!("{}{body}", &line[from..from + 2])
        } else {
            new.to_string()
        };
        buf.text.replace_range(start + from..start + to, &text);
        buf.cursor = start + from + text.len() - 1;
    }

    fn scroll(&mut self, scroll: Scroll, count: usize, buf: &mut Buffer, host: &mut dyn Host) {
        let s = &buf.text;
        let line = line_of(s, buf.cursor);
        let (top, bottom) = host.view().unwrap_or((0, 40.min(line_count(s) - 1)));
        let height = (bottom - top + 1).max(1);
        match scroll {
            Scroll::CursorTo(place) => {
                host.reveal(line, place);
            }
            Scroll::Lines(n) => host.scroll_by(n * signed(count)),
            Scroll::HalfPage(dir) | Scroll::Page(dir) => {
                let amount = if matches!(scroll, Scroll::HalfPage(_)) {
                    (height / 2).max(1)
                } else {
                    height.saturating_sub(2).max(1) * count
                };
                let target = if dir > 0 {
                    (line + amount).min(line_count(s) - 1)
                } else {
                    line.saturating_sub(amount)
                };
                if target == line {
                    return self.fail();
                }
                host.scroll_by(dir * signed(amount));
                let want = self.want(buf);
                buf.cursor = on_line(buf, target, want);
            }
        }
    }

    // ----- Command line -----

    fn ex(&mut self, line: &str, buf: &mut Buffer, host: &mut dyn Host) {
        self.last_ex = Some(line.to_owned());
        let line = line.trim_start_matches([' ', ':']);
        let (range, rest) = match self.ex_range(line, buf) {
            Ok(r) => r,
            Err(err) => return self.fail_with(err),
        };
        let rest = rest.trim_start();
        let name: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        let after = &rest[name.len()..];
        let bang = after.starts_with('!');
        match (name.as_str(), bang) {
            ("", _) if rest.is_empty() => {
                if let Some((_, last)) = range {
                    let s = &buf.text;
                    let target = last.min(line_count(s) - 1);
                    buf.cursor = first_non_blank(s, start_of_line(s, target));
                }
            }
            ("w" | "write", _) if after.trim_start_matches('!').trim().is_empty() => {
                self.request = Some(Request::Save);
            }
            ("wq" | "x" | "xit" | "exit" | "wqa" | "xa", _) => {
                self.request = Some(Request::SaveAndLeave);
            }
            ("q" | "quit" | "close", false) => self.request = Some(Request::Leave),
            ("q" | "quit", true) => self.request = Some(Request::RevertAndLeave),
            ("noh" | "nohl" | "nohlsearch", _) => self.highlight = false,
            ("s" | "su" | "substitute", _) => self.substitute(range, after, buf),
            ("", _) if rest.starts_with('&') => {
                let flags = rest.trim_start_matches('&');
                let keep = rest.starts_with("&&");
                self.repeat_substitute(range, keep, flags, buf);
            }
            ("", _) if rest.starts_with('~') => {
                self.repeat_substitute(range, false, &rest[1..], buf);
            }
            ("d" | "de" | "del" | "delete", _) => {
                let (first, last) = range.unwrap_or_else(|| {
                    let l = line_of(&buf.text, buf.cursor);
                    (l, l)
                });
                let s = &buf.text;
                let region = Region {
                    start: start_of_line(s, first),
                    end: line_end(s, start_of_line(s, last)),
                    linewise: true,
                };
                self.operate(Op::Delete, region, None, false, 1, buf, host);
            }
            _ => self.fail_with(format!("E492: Not an editor command: {line}")),
        }
    }

    /// A range of lines before a command, from 0: `%`, `.`, `$`, numbers,
    /// `'<` and `'>`, with `+n` and `-n`.
    fn ex_range<'a>(
        &self,
        line: &'a str,
        buf: &Buffer,
    ) -> Result<(Option<Lines>, &'a str), String> {
        let s = &buf.text;
        let current = line_of(s, buf.cursor);
        let last = line_count(s) - 1;
        if let Some(rest) = line.strip_prefix('%') {
            return Ok((Some((0, last)), rest));
        }
        let mut rest = line;
        let mut addresses = Vec::new();
        let mut current = current;
        loop {
            let (address, after) = self.address(rest, current, last)?;
            let Some(address) = address else { break };
            addresses.push(address);
            rest = after;
            if let Some(after) = rest.strip_prefix(';') {
                // After `;` the next address counts from this one.
                current = address;
                rest = after;
            } else if let Some(after) = rest.strip_prefix(',') {
                rest = after;
            } else {
                break;
            }
        }
        Ok(match addresses.as_slice() {
            [] => (None, rest),
            [one] => (Some((*one, *one)), rest),
            [.., a, b] => (Some(((*a).min(*b), (*a).max(*b))), rest),
        })
    }

    fn address<'a>(
        &self,
        text: &'a str,
        current: usize,
        last: usize,
    ) -> Result<(Option<usize>, &'a str), String> {
        let mut rest = text;
        let mut base = if let Some(r) = rest.strip_prefix('.') {
            rest = r;
            Some(current)
        } else if let Some(r) = rest.strip_prefix('$') {
            rest = r;
            Some(last)
        } else if let Some(r) = rest.strip_prefix("'<").or_else(|| rest.strip_prefix("'>")) {
            let start = rest.starts_with("'<");
            rest = r;
            let (_, anchor, cursor) = self.last_visual.ok_or("E20: Mark not set")?;
            let s = &self.last_text;
            let (a, b) = (
                line_of(s, anchor.min(s.len())),
                line_of(s, cursor.min(s.len())),
            );
            Some(if start { a.min(b) } else { a.max(b) })
        } else {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.is_empty() {
                None
            } else {
                rest = &rest[digits.len()..];
                Some(digits.parse::<usize>().unwrap_or(1).saturating_sub(1))
            }
        };
        while let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
            let digits: String = rest[1..].chars().take_while(char::is_ascii_digit).collect();
            let n = if digits.is_empty() {
                1
            } else {
                digits.parse::<usize>().unwrap_or(1)
            };
            rest = &rest[1 + digits.len()..];
            let b = base.unwrap_or(current);
            base = Some(if sign == '+' {
                b + n
            } else {
                b.saturating_sub(n)
            });
        }
        if let Some(b) = base
            && b > last
        {
            return Err("E16: Invalid range".to_owned());
        }
        Ok((base, rest))
    }

    fn substitute(&mut self, range: Option<Lines>, args: &str, buf: &mut Buffer) {
        let Some(delim) = args
            .chars()
            .next()
            .filter(|c| !c.is_alphanumeric() && *c != ' ' && *c != '"' && *c != '|')
        else {
            // `:s` alone, or `:s g`: the last substitution again.
            return self.repeat_substitute(range, false, args.trim(), buf);
        };
        let body = &args[delim.len_utf8()..];
        let (pattern, rest) = split_unescaped(body, delim);
        let (replacement, flags) = match rest {
            Some(rest) => {
                let (replacement, flags) = split_unescaped(rest, delim);
                (replacement, flags.unwrap_or(""))
            }
            None => (String::new(), ""),
        };
        let pattern = if pattern.is_empty() {
            match &self.search {
                Some((p, _)) => p.clone(),
                None => return self.fail_with("E35: No previous regular expression"),
            }
        } else {
            pattern
        };
        let previous = self
            .last_substitution
            .as_ref()
            .map_or_default(|s| s.replacement.clone());
        let replacement = expand_tilde(&replacement, &previous);
        let sub = Substitution {
            pattern,
            replacement,
            flags: flags.trim().to_owned(),
        };
        self.apply_substitution(range, &sub, buf);
        self.last_substitution = Some(sub);
    }

    fn repeat_substitute(
        &mut self,
        range: Option<Lines>,
        keep_flags: bool,
        flags: &str,
        buf: &mut Buffer,
    ) {
        let Some(mut sub) = self.last_substitution.clone() else {
            return self.fail_with("E35: No previous regular expression");
        };
        let flags = flags.trim().trim_start_matches('&');
        sub.flags = if keep_flags {
            format!("{}{flags}", sub.flags)
        } else {
            flags.to_owned()
        };
        self.apply_substitution(range, &sub, buf);
    }

    fn apply_substitution(&mut self, range: Option<Lines>, sub: &Substitution, buf: &mut Buffer) {
        let flags = &sub.flags;
        let all = flags.contains('g');
        let ignore_case = flags.contains('i') && !flags.contains('I');
        let count_only = flags.contains('n');
        let quiet = flags.contains('e');
        let pattern = match Pattern::new(&sub.pattern, ignore_case) {
            Ok(p) => p,
            Err(err) => return self.fail_with(err),
        };
        self.search = Some((sub.pattern.clone(), true));
        self.highlight = true;
        let s = buf.text.clone();
        let (first, last) = range.unwrap_or_else(|| {
            let l = line_of(&s, buf.cursor);
            (l, l)
        });
        let from = start_of_line(&s, first);
        let to = line_end(&s, start_of_line(&s, last));
        let mut out = String::with_capacity(s.len());
        out.push_str(&s[..from]);
        let mut copied = from;
        let mut done_lines = Vec::new();
        let mut substitutions = 0usize;
        let mut last_line_start = None;
        for (span, groups) in pattern.captures(&s) {
            if span.start < from || span.start > to || span.start < copied {
                continue;
            }
            let line = line_of(&s, span.start);
            if !all && done_lines.last() == Some(&line) {
                continue;
            }
            if done_lines.last() != Some(&line) {
                done_lines.push(line);
            }
            substitutions += 1;
            out.push_str(&s[copied..span.start]);
            if count_only {
                out.push_str(&s[span.clone()]);
            } else {
                out.push_str(&expand_replacement(&sub.replacement, &groups));
            }
            copied = span.end;
            last_line_start = Some(out.rfind('\n').map_or(0, |i| i + 1));
        }
        if substitutions == 0 {
            if !quiet {
                self.fail_with(format!("E486: Pattern not found: {}", sub.pattern));
            }
            return;
        }
        let lines = done_lines.len();
        if count_only {
            self.message = Some(format!(
                "{substitutions} match{} on {lines} line{}",
                plural_es(substitutions),
                plural(lines)
            ));
            return;
        }
        out.push_str(&s[copied..]);
        buf.text = out;
        self.changed = true;
        if lines > 2 || substitutions > 2 {
            self.message = Some(format!(
                "{substitutions} substitution{} on {lines} line{}",
                plural(substitutions),
                plural(lines)
            ));
        }
        let at = last_line_start.unwrap_or(from).min(buf.text.len());
        buf.cursor = first_non_blank(&buf.text, line_start(&buf.text, at));
    }
}

#[derive(Clone, Copy)]
enum Store {
    Yank,
    Delete { small: bool },
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn plural_es(n: usize) -> &'static str {
    if n == 1 { "" } else { "es" }
}

/// Whether `.` repeats the command.
fn is_change(command: &Command) -> bool {
    match command {
        Command::Operate { op, .. }
        | Command::VisualOp(op)
        | Command::VisualLinesOp(op)
        | Command::ToEnd(op) => *op != Op::Yank,
        Command::Insert(_)
        | Command::ReplaceMode
        | Command::DeleteChar { .. }
        | Command::SubstituteChar
        | Command::Paste { .. }
        | Command::Join { .. }
        | Command::ReplaceChar(_)
        | Command::ToggleCaseChar
        | Command::Increment(_)
        | Command::VisualReplace(_)
        | Command::VisualInsert { .. } => true,
        _ => false,
    }
}

/// The region an operator covers going from `from` to `to`, with Vim's
/// adjustments for an exclusive motion that ends at the start of a line.
fn region_between(s: &str, from: usize, to: usize, kind: Kind) -> Region {
    let (a, b) = if to < from { (to, from) } else { (from, to) };
    match kind {
        Kind::Linewise => Region {
            start: line_start(s, a),
            end: line_end(s, b),
            linewise: true,
        },
        Kind::Inclusive => Region {
            start: a,
            end: if char_at(s, b).is_some() {
                next(s, b)
            } else {
                b
            },
            linewise: false,
        },
        Kind::Exclusive => {
            if b > a && b == line_start(s, b) && line_of(s, b) > line_of(s, a) {
                if motion::in_indent(s, a, 0) {
                    return Region {
                        start: line_start(s, a),
                        end: b - 1,
                        linewise: true,
                    };
                }
                return Region {
                    start: a,
                    end: b - 1,
                    linewise: false,
                };
            }
            Region {
                start: a,
                end: b,
                linewise: false,
            }
        }
    }
}

/// The cursor on line `line` at the column aimed for.
fn on_line(buf: &Buffer, line: usize, want: usize) -> usize {
    let s = &buf.text;
    let start = start_of_line(s, line);
    if want == usize::MAX {
        return last_char(s, start);
    }
    clamp_normal(s, at_column(s, start, want))
}

/// A count as a signed number of lines.
fn signed(n: usize) -> isize {
    isize::try_from(n).unwrap_or(isize::MAX)
}

/// A range of lines, from 0.
type Lines = (usize, usize);

/// Where the selection `.` recreates ends, and its mode.
fn extent_end(s: &str, at: usize, extent: Extent) -> (Mode, usize) {
    match extent {
        Extent::Lines(n) => {
            let line = (line_of(s, at) + n - 1).min(line_count(s) - 1);
            (Mode::VisualLine, start_of_line(s, line))
        }
        Extent::Chars(n) => {
            let mut end = at;
            for _ in 1..n {
                if char_at(s, end).is_none() {
                    break;
                }
                end = next(s, end);
            }
            (Mode::Visual, end)
        }
        Extent::Span(lines, col) => {
            let line = (line_of(s, at) + lines).min(line_count(s) - 1);
            (Mode::Visual, at_column(s, start_of_line(s, line), col))
        }
    }
}

fn changes_case(op: Op) -> bool {
    matches!(op, Op::Lower | Op::Upper | Op::Toggle | Op::Rot13)
}

/// Whether a key moves the cursor while typing.
fn is_move(key: Key) -> bool {
    matches!(
        key,
        Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End
    )
}

/// Where such a key goes, or `None` when it can't.
fn moved(s: &str, at: usize, key: Key) -> Option<usize> {
    let line = line_of(s, at);
    let to_line = |line| at_column(s, start_of_line(s, line), column(s, at));
    match key {
        Key::Left => (at > line_start(s, at)).then(|| prev(s, at)),
        Key::Right => char_at(s, at).map(|_| next(s, at)),
        Key::Up => line.checked_sub(1).map(to_line),
        Key::Down => (line + 1 < line_count(s)).then(|| to_line(line + 1)),
        Key::Home => Some(line_start(s, at)),
        Key::End => Some(line_end(s, at)),
        _ => None,
    }
}

/// Where Backspace goes back to: a level of indent in the spaces a line
/// starts with, and otherwise one character.
fn back_from(s: &str, at: usize, width: usize) -> usize {
    let before = &s[line_start(s, at)..at];
    let spaces = before.len() - before.trim_end_matches(' ').len();
    if spaces == 0 || !before.chars().all(is_blank) {
        return prev(s, at);
    }
    at - ((spaces - 1) % width.max(1) + 1)
}

/// Empties a line that holds only the indent it was given.
fn strip_indent(start: usize, buf: &mut Buffer) {
    let end = line_end(&buf.text, start);
    if buf.text[start..end].chars().all(is_blank) {
        buf.text.replace_range(start..end, "");
        if buf.cursor >= end {
            buf.cursor -= end - start;
        } else if buf.cursor > start {
            buf.cursor = start;
        }
    }
}

fn flip_find(kind: char) -> char {
    match kind {
        'f' => 'F',
        'F' => 'f',
        't' => 'T',
        _ => 't',
    }
}

fn class_char(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if crate::text::is_word_char(c) {
        2
    } else {
        1
    }
}

fn replacement_char(key: Key) -> Option<char> {
    match key {
        Key::Char(c) => Some(c),
        Key::Tab => Some('\t'),
        _ => None,
    }
}

/// The keyword under or after the cursor on its line, for `*` and `#`, and
/// whether it is made of word characters.
fn word_under(s: &str, at: usize) -> Option<(&str, bool)> {
    let start = line_start(s, at);
    let end = line_end(s, at);
    let line = &s[start..end];
    let col = at - start;
    let is_word = crate::text::is_word_char;
    let word = line[col..].char_indices().find(|(_, c)| is_word(*c));
    let (from, keyword) = if let Some((i, _)) = word {
        // Back to the start of the keyword under the cursor.
        let mut from = col + i;
        if i == 0 {
            while let Some(c) = line[..from].chars().next_back().filter(|c| is_word(*c)) {
                from -= c.len_utf8();
            }
        }
        (from, true)
    } else {
        let i = line[col..].find(|c: char| !c.is_whitespace())?;
        (col + i, false)
    };
    let rest = &line[from..];
    let len = rest
        .char_indices()
        .find(|(_, c)| {
            if keyword {
                !is_word(*c)
            } else {
                c.is_whitespace()
            }
        })
        .map_or(rest.len(), |(i, _)| i);
    Some((&s[start + from..start + from + len], keyword))
}

/// A literal string as a Vim pattern.
fn escape_pattern(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if "\\/.*$^~[]".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Splits at the first `delim` not escaped by a backslash; an escaped
/// `delim` becomes the delimiter itself.
fn split_unescaped(text: &str, delim: char) -> (String, Option<&str>) {
    let mut out = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            if let Some((_, n)) = chars.next() {
                if n != delim {
                    out.push('\\');
                }
                out.push(n);
            } else {
                out.push('\\');
            }
        } else if c == delim {
            return (out, Some(&text[i + c.len_utf8()..]));
        } else {
            out.push(c);
        }
    }
    (out, None)
}

/// `~` in a replacement is the previous replacement.
fn expand_tilde(replacement: &str, previous: &str) -> String {
    let mut out = String::new();
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('\\');
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '~' => out.push_str(previous),
            c => out.push(c),
        }
    }
    out
}

/// A replacement with `&`, `\0`-`\9`, `\r`, `\n`, `\t` and the case changes
/// `\u`, `\U`, `\l`, `\L`, `\e`, `\E`.
fn expand_replacement(replacement: &str, groups: &[Option<&str>]) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Case {
        None,
        Upper,
        Lower,
    }
    let mut out = String::new();
    let mut lasting = Case::None;
    let mut once = Case::None;
    let push = |text: &str, lasting: Case, once: &mut Case, out: &mut String| {
        for c in text.chars() {
            let case = if *once == Case::None { lasting } else { *once };
            *once = Case::None;
            match case {
                Case::Upper => out.extend(c.to_uppercase()),
                Case::Lower => out.extend(c.to_lowercase()),
                Case::None => out.push(c),
            }
        }
    };
    let mut chars = replacement.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => push(
                groups.first().copied().flatten().unwrap_or(""),
                lasting,
                &mut once,
                &mut out,
            ),
            '\\' => match chars.next() {
                Some(d @ '0'..='9') => {
                    let ix = d as usize - '0' as usize;
                    push(
                        groups.get(ix).copied().flatten().unwrap_or(""),
                        lasting,
                        &mut once,
                        &mut out,
                    );
                }
                Some('r' | 'n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => once = Case::Upper,
                Some('l') => once = Case::Lower,
                Some('U') => lasting = Case::Upper,
                Some('L') => lasting = Case::Lower,
                Some('e' | 'E') => lasting = Case::None,
                Some(other) => push(&other.to_string(), lasting, &mut once, &mut out),
                None => out.push('\\'),
            },
            c => push(&c.to_string(), lasting, &mut once, &mut out),
        }
    }
    out
}

fn append_register(old: Register, new: Register) -> Register {
    if old.text.is_empty() {
        return new;
    }
    if old.linewise || new.linewise {
        let mut text = old.text;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&new.text);
        if !text.ends_with('\n') {
            text.push('\n');
        }
        Register {
            text,
            linewise: true,
        }
    } else {
        Register {
            text: old.text + &new.text,
            linewise: false,
        }
    }
}

/// Indents (or outdents) every non-empty line by `width` spaces.
fn shift_lines(text: &str, indent_more: bool, width: usize) -> String {
    text.split('\n')
        .map(|line| {
            if indent_more {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("{}{line}", " ".repeat(width))
                }
            } else {
                let mut removed = 0;
                let mut rest = line;
                while removed < width {
                    if let Some(r) = rest.strip_prefix(' ') {
                        rest = r;
                        removed += 1;
                    } else if let Some(r) = rest.strip_prefix('\t') {
                        rest = r;
                        removed = width;
                    } else {
                        break;
                    }
                }
                rest.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn map_case(text: &str, op: Op) -> String {
    text.chars()
        .flat_map(|c| -> Vec<char> {
            match op {
                Op::Lower => c.to_lowercase().collect(),
                Op::Upper => c.to_uppercase().collect(),
                Op::Rot13 => vec![match c {
                    'a'..='m' | 'A'..='M' => char::from(c as u8 + 13),
                    'n'..='z' | 'N'..='Z' => char::from(c as u8 - 13),
                    c => c,
                }],
                _ => {
                    if c.is_lowercase() {
                        c.to_uppercase().collect()
                    } else {
                        c.to_lowercase().collect()
                    }
                }
            }
        })
        .collect()
}

/// A `0x` number around or after byte `col` of `line`.
fn find_hex(line: &str, col: usize) -> Option<(usize, usize)> {
    let lower = line.to_ascii_lowercase();
    let mut search = 0;
    while let Some(p) = lower[search..].find("0x").map(|p| search + p) {
        let digits = lower[p + 2..]
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .count();
        let end = p + 2 + digits;
        if digits > 0 && end > col {
            return Some((p, end));
        }
        search = p + 2;
    }
    None
}

/// Where two texts differ: the common start, and the end of the differing
/// part in each.
pub fn diff(old: &str, new: &str) -> (usize, usize, usize) {
    let mut p = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(p) || !new.is_char_boundary(p) {
        p -= 1;
    }
    let max_suffix = (old.len() - p).min(new.len() - p);
    let mut suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    (p, old.len() - suffix, new.len() - suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diffs_find_the_changed_part() {
        assert_eq!(diff("abcdef", "abXYef"), (2, 4, 4));
        assert_eq!(diff("aaa", "aaaa"), (3, 3, 4));
        assert_eq!(diff("é", "è"), (0, 2, 2));
    }

    #[test]
    fn replacements_expand_groups_and_cases() {
        let groups = [Some("id=42"), Some("id"), Some("42")];
        assert_eq!(
            expand_replacement(r"\u\1: \2 (&)", &groups),
            "Id: 42 (id=42)"
        );
        assert_eq!(expand_replacement(r"\U\1\E-\1", &groups), "ID-id");
        assert_eq!(expand_replacement(r"a\rb\\c", &groups), "a\nb\\c");
    }
}
