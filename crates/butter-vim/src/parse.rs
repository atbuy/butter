//! Normal and visual mode commands, read from the keys typed so far.
//!
//! The keys of a command are kept until it is complete and read again from
//! the start on each key, so a count, a register, an operator and its
//! motion, and a `/` search typed under an operator all come out of one
//! grammar.

use crate::key::Key;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordFwd {
        big: bool,
    },
    WordBack {
        big: bool,
    },
    WordEnd {
        big: bool,
    },
    WordEndBack {
        big: bool,
    },
    LineStart,
    FirstNonBlank,
    LineEnd,
    LastNonBlank,
    /// `gg`, or line `count`.
    FirstLine,
    /// `G`, or line `count`.
    LastLine,
    Find {
        kind: char,
        ch: char,
    },
    RepeatFind {
        reverse: bool,
    },
    MatchBracket,
    ParagraphFwd,
    ParagraphBack,
    /// `+` and Enter.
    NextLine,
    /// `-`.
    PrevLine,
    /// `_`.
    CurrentLine,
    Column,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    Search {
        pattern: String,
        forward: bool,
    },
    SearchNext {
        reverse: bool,
    },
    SearchWord {
        forward: bool,
        whole: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    Word { big: bool },
    Paragraph,
    Pair(char, char),
    Quote(char),
    Tag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lower,
    Upper,
    Toggle,
    Rot13,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Motion(Motion),
    Object {
        object: Object,
        around: bool,
    },
    /// The operator doubled: `dd`, `>>`, `gUU`.
    Lines,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertAt {
    /// `i`
    Cursor,
    /// `a`
    After,
    /// `I`
    FirstNonBlank,
    /// `gI`
    LineStart,
    /// `A`
    LineEnd,
    /// `o`
    Below,
    /// `O`
    Above,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    /// `zz`, `zt`, `zb`.
    CursorTo(char),
    /// Control-E and Control-Y: lines, down when positive.
    Lines(isize),
    /// Control-D and Control-U: half pages.
    HalfPage(isize),
    /// Control-F and Control-B: pages.
    Page(isize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Move(Motion),
    Operate {
        op: Op,
        target: Target,
    },
    Insert(InsertAt),
    ReplaceMode,
    /// `x` and `X`.
    DeleteChar {
        before: bool,
    },
    /// `s`.
    SubstituteChar,
    /// `C`, `D` and `Y` (Neovim's `y$`).
    ToEnd(Op),
    Paste {
        before: bool,
        move_after: bool,
    },
    Join {
        spaces: bool,
    },
    ReplaceChar(Key),
    ToggleCaseChar,
    Undo,
    Redo,
    Repeat,
    Record(char),
    /// `@x`; `@@` plays the last one.
    Play(char),
    Visual {
        line: bool,
    },
    Reselect,
    /// Visual `o`.
    SwapEnds,
    Ex(String),
    Increment(i64),
    Scroll(Scroll),
    Escape,
    // Visual mode only.
    VisualOp(Op),
    /// `X`, `D`, `Y`, `C`, `S`, `R` in visual mode act on whole lines.
    VisualLinesOp(Op),
    VisualObject {
        object: Object,
        around: bool,
    },
    VisualReplace(Key),
    VisualInsert {
        append: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cmd {
    pub register: Option<char>,
    pub count: Option<usize>,
    pub command: Command,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parse {
    Done(Cmd),
    /// More keys are needed; the command line being typed, if any.
    Pending(Option<String>),
    Invalid,
}

enum Stop {
    Incomplete(Option<String>),
    Invalid,
}

type R<T> = Result<T, Stop>;

struct Reader<'a> {
    keys: &'a [Key],
    at: usize,
    /// Reads a register, for Control-R on the command line.
    register: &'a dyn Fn(char) -> Option<String>,
}

impl Reader<'_> {
    fn next(&mut self) -> R<Key> {
        let key = *self.keys.get(self.at).ok_or(Stop::Incomplete(None))?;
        self.at += 1;
        Ok(key)
    }

    fn char(&mut self) -> R<char> {
        match self.next()? {
            Key::Char(c) => Ok(c),
            Key::Tab => Ok('\t'),
            _ => Err(Stop::Invalid),
        }
    }

    fn count(&mut self, first: Key, count: &mut Option<usize>) -> R<Key> {
        let mut key = first;
        loop {
            match key.digit() {
                Some(d) if d > 0 || count.is_some() => {
                    *count = Some(count.unwrap_or(0).saturating_mul(10).saturating_add(d));
                    key = self.next()?;
                }
                _ => return Ok(key),
            }
        }
    }

    /// A command line after `:`, `/` or `?`, up to Enter.
    fn line(&mut self, prompt: char, initial: &str) -> R<String> {
        let mut text = initial.to_owned();
        loop {
            let Some(&key) = self.keys.get(self.at) else {
                return Err(Stop::Incomplete(Some(format!("{prompt}{text}"))));
            };
            self.at += 1;
            match key {
                Key::Enter | Key::Ctrl('j' | 'm') => return Ok(text),
                k if k.is_escape() => return Err(Stop::Invalid),
                Key::Backspace | Key::Ctrl('h') => {
                    if text.pop().is_none() {
                        return Err(Stop::Invalid);
                    }
                }
                Key::Ctrl('u') => text.clear(),
                Key::Ctrl('w') => {
                    let trimmed = text.trim_end_matches(' ').len();
                    let word = text[..trimmed]
                        .char_indices()
                        .rev()
                        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
                        .last()
                        .map_or(trimmed.saturating_sub(1), |(i, _)| i);
                    text.truncate(word.min(trimmed));
                }
                Key::Ctrl('r') => {
                    let Some(&Key::Char(reg)) = self.keys.get(self.at) else {
                        if self.at >= self.keys.len() {
                            return Err(Stop::Incomplete(Some(format!("{prompt}{text}\""))));
                        }
                        self.at += 1;
                        continue;
                    };
                    self.at += 1;
                    if let Some(value) = (self.register)(reg) {
                        text.push_str(value.trim_end_matches('\n'));
                    }
                }
                Key::Char(c) => text.push(c),
                Key::Tab => text.push('\t'),
                _ => {}
            }
        }
    }
}

/// Reads the keys typed so far.
pub fn parse(keys: &[Key], visual: bool, register: &dyn Fn(char) -> Option<String>) -> Parse {
    let mut reader = Reader {
        keys,
        at: 0,
        register,
    };
    match command(&mut reader, visual) {
        Ok(cmd) if reader.at == keys.len() => Parse::Done(cmd),
        Ok(_) | Err(Stop::Invalid) => Parse::Invalid,
        Err(Stop::Incomplete(line)) => Parse::Pending(line),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per command key")]
fn command(r: &mut Reader<'_>, visual: bool) -> R<Cmd> {
    let mut register = None;
    let mut count = None;
    let key = loop {
        let key = r.next()?;
        let key = r.count(key, &mut count)?;
        if key == Key::Char('"') {
            let reg = r.char()?;
            if !is_register(reg) {
                return Err(Stop::Invalid);
            }
            register = Some(reg);
            continue;
        }
        break key;
    };
    let done = |command| {
        Ok(Cmd {
            register,
            count,
            command,
        })
    };

    if let Some(op) = operator(r, key)? {
        if visual {
            return done(Command::VisualOp(op));
        }
        let mut count2 = None;
        let first = r.next()?;
        let key = r.count(first, &mut count2)?;
        let count = match (count, count2) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1))),
        };
        let target = if doubles(r, op, key)? {
            Target::Lines
        } else if key == Key::Char('i') || key == Key::Char('a') {
            Target::Object {
                object: object(r.next()?)?,
                around: key == Key::Char('a'),
            }
        } else if let Some(motion) = motion(r, key)? {
            Target::Motion(motion)
        } else {
            return Err(Stop::Invalid);
        };
        return Ok(Cmd {
            register,
            count,
            command: Command::Operate { op, target },
        });
    }

    if let Some(motion) = motion(r, key)? {
        return done(Command::Move(motion));
    }

    let command = match key {
        Key::Char(c) if visual => match c {
            'x' => Command::VisualOp(Op::Delete),
            's' => Command::VisualOp(Op::Change),
            'X' | 'D' => Command::VisualLinesOp(Op::Delete),
            'Y' => Command::VisualLinesOp(Op::Yank),
            'C' | 'S' | 'R' => Command::VisualLinesOp(Op::Change),
            '~' => Command::VisualOp(Op::Toggle),
            'u' => Command::VisualOp(Op::Lower),
            'U' => Command::VisualOp(Op::Upper),
            'r' => Command::VisualReplace(r.next()?),
            'J' => Command::Join { spaces: true },
            'p' | 'P' => Command::Paste {
                before: c == 'P',
                move_after: false,
            },
            'o' | 'O' => Command::SwapEnds,
            'I' => Command::VisualInsert { append: false },
            'A' => Command::VisualInsert { append: true },
            'v' => Command::Visual { line: false },
            'V' => Command::Visual { line: true },
            'i' | 'a' => Command::VisualObject {
                object: object(r.next()?)?,
                around: c == 'a',
            },
            ':' => Command::Ex(r.line(':', "'<,'>")?),
            'g' => match r.next()? {
                Key::Char('v') => Command::Reselect,
                Key::Char('J') => Command::Join { spaces: false },
                _ => return Err(Stop::Invalid),
            },
            _ => return Err(Stop::Invalid),
        },
        Key::Delete if visual => Command::VisualOp(Op::Delete),
        Key::Char(c) => match c {
            'i' => Command::Insert(InsertAt::Cursor),
            'a' => Command::Insert(InsertAt::After),
            'I' => Command::Insert(InsertAt::FirstNonBlank),
            'A' => Command::Insert(InsertAt::LineEnd),
            'o' => Command::Insert(InsertAt::Below),
            'O' => Command::Insert(InsertAt::Above),
            'R' => Command::ReplaceMode,
            'x' => Command::DeleteChar { before: false },
            'X' => Command::DeleteChar { before: true },
            's' => Command::SubstituteChar,
            'S' => Command::Operate {
                op: Op::Change,
                target: Target::Lines,
            },
            'C' => Command::ToEnd(Op::Change),
            'D' => Command::ToEnd(Op::Delete),
            'Y' => Command::ToEnd(Op::Yank),
            'p' => Command::Paste {
                before: false,
                move_after: false,
            },
            'P' => Command::Paste {
                before: true,
                move_after: false,
            },
            'J' => Command::Join { spaces: true },
            'r' => Command::ReplaceChar(r.next()?),
            '~' => Command::ToggleCaseChar,
            'u' => Command::Undo,
            '.' => Command::Repeat,
            'q' => Command::Record(r.char().and_then(|c| {
                if c.is_ascii_alphanumeric() || c == '"' {
                    Ok(c)
                } else {
                    Err(Stop::Invalid)
                }
            })?),
            '@' => Command::Play(r.char()?),
            'v' => Command::Visual { line: false },
            'V' => Command::Visual { line: true },
            ':' => {
                let initial = match count {
                    Some(1) => ".".to_owned(),
                    Some(n) => format!(".,.+{}", n - 1),
                    None => String::new(),
                };
                return Ok(Cmd {
                    register,
                    count: None,
                    command: Command::Ex(r.line(':', &initial)?),
                });
            }
            '&' => Command::Ex("&&".to_owned()),
            'g' => match r.next()? {
                Key::Char('v') => Command::Reselect,
                Key::Char('J') => Command::Join { spaces: false },
                Key::Char('I') => Command::Insert(InsertAt::LineStart),
                Key::Char('p') => Command::Paste {
                    before: false,
                    move_after: true,
                },
                Key::Char('P') => Command::Paste {
                    before: true,
                    move_after: true,
                },
                _ => return Err(Stop::Invalid),
            },
            'z' => match r.next()? {
                Key::Char(c @ ('z' | 't' | 'b')) => Command::Scroll(Scroll::CursorTo(c)),
                Key::Char('.') => Command::Scroll(Scroll::CursorTo('z')),
                Key::Enter => Command::Scroll(Scroll::CursorTo('t')),
                Key::Char('-') => Command::Scroll(Scroll::CursorTo('b')),
                _ => return Err(Stop::Invalid),
            },
            'Z' => match r.next()? {
                Key::Char('Z') => Command::Ex("x".to_owned()),
                Key::Char('Q') => Command::Ex("q!".to_owned()),
                _ => return Err(Stop::Invalid),
            },
            _ => return Err(Stop::Invalid),
        },
        Key::Ctrl(c) => match c {
            'r' => Command::Redo,
            'a' => Command::Increment(1),
            'x' => Command::Increment(-1),
            'e' => Command::Scroll(Scroll::Lines(1)),
            'y' => Command::Scroll(Scroll::Lines(-1)),
            'd' => Command::Scroll(Scroll::HalfPage(1)),
            'u' => Command::Scroll(Scroll::HalfPage(-1)),
            'f' => Command::Scroll(Scroll::Page(1)),
            'b' => Command::Scroll(Scroll::Page(-1)),
            'c' | '[' => Command::Escape,
            _ => return Err(Stop::Invalid),
        },
        Key::Esc => Command::Escape,
        Key::Delete => Command::DeleteChar { before: false },
        _ => return Err(Stop::Invalid),
    };
    done(command)
}

fn is_register(c: char) -> bool {
    c.is_ascii_alphanumeric() || "\"-_+*.:/".contains(c)
}

/// An operator starting with `key`, reading the `g` of `gu` and the like.
fn operator(r: &mut Reader<'_>, key: Key) -> R<Option<Op>> {
    Ok(Some(match key {
        Key::Char('d') => Op::Delete,
        Key::Char('c') => Op::Change,
        Key::Char('y') => Op::Yank,
        Key::Char('>') => Op::Indent,
        Key::Char('<') => Op::Outdent,
        Key::Char('g') => {
            let op = match r.keys.get(r.at) {
                None => return Err(Stop::Incomplete(None)),
                Some(Key::Char('u')) => Op::Lower,
                Some(Key::Char('U')) => Op::Upper,
                Some(Key::Char('~')) => Op::Toggle,
                Some(Key::Char('?')) => Op::Rot13,
                _ => return Ok(None),
            };
            r.at += 1;
            op
        }
        _ => return Ok(None),
    }))
}

/// Whether `key` doubles the operator: `dd`, `cc`, `>>`, `guu`, `gugu`.
fn doubles(r: &mut Reader<'_>, op: Op, key: Key) -> R<bool> {
    let own = match op {
        Op::Delete => 'd',
        Op::Change => 'c',
        Op::Yank => 'y',
        Op::Indent => '>',
        Op::Outdent => '<',
        Op::Lower => 'u',
        Op::Upper => 'U',
        Op::Toggle => '~',
        Op::Rot13 => '?',
    };
    if key == Key::Char(own) {
        return Ok(true);
    }
    let is_g_op = matches!(op, Op::Lower | Op::Upper | Op::Toggle | Op::Rot13);
    if is_g_op && key == Key::Char('g') {
        match r.keys.get(r.at) {
            None => return Err(Stop::Incomplete(None)),
            Some(&k) if k == Key::Char(own) => {
                r.at += 1;
                return Ok(true);
            }
            _ => {}
        }
    }
    Ok(false)
}

fn object(key: Key) -> R<Object> {
    Ok(match key {
        Key::Char('w') => Object::Word { big: false },
        Key::Char('W') => Object::Word { big: true },
        Key::Char('p') => Object::Paragraph,
        Key::Char('(' | ')' | 'b') => Object::Pair('(', ')'),
        Key::Char('{' | '}' | 'B') => Object::Pair('{', '}'),
        Key::Char('[' | ']') => Object::Pair('[', ']'),
        Key::Char('<' | '>') => Object::Pair('<', '>'),
        Key::Char(q @ ('"' | '\'' | '`')) => Object::Quote(q),
        Key::Char('t') => Object::Tag,
        _ => return Err(Stop::Invalid),
    })
}

/// A motion starting with `key`. A `0` after a count was read as a digit.
fn motion(r: &mut Reader<'_>, key: Key) -> R<Option<Motion>> {
    Ok(Some(match key {
        Key::Char('h') | Key::Left | Key::Backspace | Key::Ctrl('h') => Motion::Left,
        Key::Char('l' | ' ') | Key::Right => Motion::Right,
        Key::Char('j') | Key::Down | Key::Ctrl('j' | 'n') => Motion::Down,
        Key::Char('k') | Key::Up | Key::Ctrl('p') => Motion::Up,
        Key::Char('w') => Motion::WordFwd { big: false },
        Key::Char('W') => Motion::WordFwd { big: true },
        Key::Char('b') => Motion::WordBack { big: false },
        Key::Char('B') => Motion::WordBack { big: true },
        Key::Char('e') => Motion::WordEnd { big: false },
        Key::Char('E') => Motion::WordEnd { big: true },
        Key::Char('0') | Key::Home => Motion::LineStart,
        Key::Char('^') => Motion::FirstNonBlank,
        Key::Char('$') | Key::End => Motion::LineEnd,
        Key::Char('G') => Motion::LastLine,
        Key::Char(kind @ ('f' | 'F' | 't' | 'T')) => Motion::Find {
            kind,
            ch: r.char()?,
        },
        Key::Char(';') => Motion::RepeatFind { reverse: false },
        Key::Char(',') => Motion::RepeatFind { reverse: true },
        Key::Char('%') => Motion::MatchBracket,
        Key::Char('}') => Motion::ParagraphFwd,
        Key::Char('{') => Motion::ParagraphBack,
        Key::Char('+') | Key::Enter | Key::Ctrl('m') => Motion::NextLine,
        Key::Char('-') => Motion::PrevLine,
        Key::Char('_') => Motion::CurrentLine,
        Key::Char('|') => Motion::Column,
        Key::Char('H') => Motion::ScreenTop,
        Key::Char('M') => Motion::ScreenMiddle,
        Key::Char('L') => Motion::ScreenBottom,
        Key::Char(c @ ('/' | '?')) => Motion::Search {
            pattern: r.line(c, "")?,
            forward: c == '/',
        },
        Key::Char('n') => Motion::SearchNext { reverse: false },
        Key::Char('N') => Motion::SearchNext { reverse: true },
        Key::Char('*') => Motion::SearchWord {
            forward: true,
            whole: true,
        },
        Key::Char('#') => Motion::SearchWord {
            forward: false,
            whole: true,
        },
        Key::Char('g') => {
            let next = match r.keys.get(r.at) {
                None => return Err(Stop::Incomplete(None)),
                Some(&k) => k,
            };
            let motion = match next {
                Key::Char('g') => Motion::FirstLine,
                Key::Char('e') => Motion::WordEndBack { big: false },
                Key::Char('E') => Motion::WordEndBack { big: true },
                Key::Char('_') => Motion::LastNonBlank,
                Key::Char('j') | Key::Down => Motion::Down,
                Key::Char('k') | Key::Up => Motion::Up,
                Key::Char('0') => Motion::LineStart,
                Key::Char('$') => Motion::LineEnd,
                Key::Char('*') => Motion::SearchWord {
                    forward: true,
                    whole: false,
                },
                Key::Char('#') => Motion::SearchWord {
                    forward: false,
                    whole: false,
                },
                _ => return Ok(None),
            };
            r.at += 1;
            motion
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::parse as keys;

    fn read(notation: &str) -> Parse {
        parse(&keys(notation), false, &|_| None)
    }

    #[test]
    fn counts_multiply_and_registers_come_first() {
        let Parse::Done(cmd) = read("\"a2d3w") else {
            panic!()
        };
        assert_eq!(cmd.register, Some('a'));
        assert_eq!(cmd.count, Some(6));
        assert_eq!(
            cmd.command,
            Command::Operate {
                op: Op::Delete,
                target: Target::Motion(Motion::WordFwd { big: false })
            }
        );
        assert_eq!(read("2"), Parse::Pending(None));
        assert_eq!(read("d"), Parse::Pending(None));
        assert_eq!(read("dz"), Parse::Invalid);
    }

    #[test]
    fn doubled_operators_and_objects() {
        let Parse::Done(cmd) = read("gUgU") else {
            panic!()
        };
        assert_eq!(
            cmd.command,
            Command::Operate {
                op: Op::Upper,
                target: Target::Lines
            }
        );
        let Parse::Done(cmd) = read("ci\"") else {
            panic!()
        };
        assert_eq!(
            cmd.command,
            Command::Operate {
                op: Op::Change,
                target: Target::Object {
                    object: Object::Quote('"'),
                    around: false
                }
            }
        );
    }

    #[test]
    fn search_lines_are_typed_inside_a_command() {
        assert_eq!(read("d/fo"), Parse::Pending(Some("/fo".to_owned())));
        assert_eq!(read("d/fx<BS>o"), Parse::Pending(Some("/fo".to_owned())));
        let Parse::Done(cmd) = read("d/foo<CR>") else {
            panic!()
        };
        assert_eq!(
            cmd.command,
            Command::Operate {
                op: Op::Delete,
                target: Target::Motion(Motion::Search {
                    pattern: "foo".to_owned(),
                    forward: true
                })
            }
        );
        assert_eq!(read(":w<Esc>"), Parse::Invalid);
        let Parse::Done(cmd) = read("3:s/a/b<CR>") else {
            panic!()
        };
        assert_eq!(cmd.command, Command::Ex(".,.+2s/a/b".to_owned()));
    }
}
