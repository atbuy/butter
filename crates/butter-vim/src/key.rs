//! Keys as Vim sees them, written the way Vim's documentation writes them
//! (`<Esc>`, `<C-r>`) and stored the way Vim stores them in registers.

use std::fmt;

/// One key press. Shift is part of the character: `A`, not shift-`a`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    /// Control and a letter or one of `[ ] \ ^ _ @`, lower case.
    Ctrl(char),
    /// Alt (Meta) and a character.
    Alt(char),
    Esc,
    Enter,
    Backspace,
    Tab,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
}

impl Key {
    /// The character typed, for a key without Control or Alt.
    pub fn char(self) -> Option<char> {
        match self {
            Key::Char(c) => Some(c),
            _ => None,
        }
    }

    /// The digit typed, for counts.
    pub(crate) fn digit(self) -> Option<usize> {
        match self {
            Key::Char(c) => c.to_digit(10).map(|d| d as usize),
            _ => None,
        }
    }

    /// Escape, or what works as Escape: `<C-[>` and `<C-c>`.
    pub(crate) fn is_escape(self) -> bool {
        matches!(self, Key::Esc | Key::Ctrl('[' | 'c'))
    }
}

/// Keys written as in Vim's documentation: `ciw<C-r>"<Esc>`. `<lt>` is a
/// `<`, as is a `<` that doesn't start a key name.
pub fn parse(notation: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut rest = notation;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(end) = rest.find('>') {
                if let Some(key) = named(&rest[1..end]) {
                    keys.push(key);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
        }
        keys.push(Key::Char(c));
        rest = &rest[c.len_utf8()..];
    }
    keys
}

fn named(name: &str) -> Option<Key> {
    let lower = name.to_ascii_lowercase();
    if let Some(c) = lower.strip_prefix("c-").and_then(single) {
        return Some(match c {
            'h' => Key::Ctrl('h'),
            'i' => Key::Tab,
            'm' => Key::Enter,
            '[' => Key::Esc,
            c => Key::Ctrl(c),
        });
    }
    for prefix in ["a-", "m-"] {
        if lower.starts_with(prefix) {
            return single(&name[2..]).map(Key::Alt);
        }
    }
    Some(match lower.as_str() {
        "esc" => Key::Esc,
        "cr" | "enter" | "return" => Key::Enter,
        "bs" => Key::Backspace,
        "tab" => Key::Tab,
        "del" => Key::Delete,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "lt" => Key::Char('<'),
        "space" => Key::Char(' '),
        "bar" => Key::Char('|'),
        "bslash" => Key::Char('\\'),
        _ => return None,
    })
}

fn single(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

impl fmt::Display for Key {
    /// The key in Vim's notation.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Char('<') => f.write_str("<lt>"),
            Key::Char(' ') => f.write_str("<Space>"),
            Key::Char(c) => write!(f, "{c}"),
            Key::Ctrl(c) => write!(f, "<C-{c}>"),
            Key::Alt(c) => write!(f, "<A-{c}>"),
            Key::Esc => f.write_str("<Esc>"),
            Key::Enter => f.write_str("<CR>"),
            Key::Backspace => f.write_str("<BS>"),
            Key::Tab => f.write_str("<Tab>"),
            Key::Delete => f.write_str("<Del>"),
            Key::Up => f.write_str("<Up>"),
            Key::Down => f.write_str("<Down>"),
            Key::Left => f.write_str("<Left>"),
            Key::Right => f.write_str("<Right>"),
            Key::Home => f.write_str("<Home>"),
            Key::End => f.write_str("<End>"),
            Key::PageUp => f.write_str("<PageUp>"),
            Key::PageDown => f.write_str("<PageDown>"),
        }
    }
}

/// Keys that have no character of their own are kept in registers as
/// characters of the Private Use Area, so a recorded macro is plain text.
const SPECIAL: [Key; 10] = [
    Key::Delete,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::Backspace,
];
const SPECIAL_BASE: u32 = 0xE000;
#[allow(clippy::cast_possible_truncation, reason = "a short table")]
const SPECIAL_END: u32 = SPECIAL_BASE + SPECIAL.len() as u32;
const ALT_BASE: u32 = 0xF0000;

/// Keys as a register holds them, the way Vim keeps a recorded macro:
/// Escape is `^[`, Enter is `^M`, Control-R is `^R`.
pub fn to_register(keys: &[Key]) -> String {
    keys.iter()
        .map(|&key| match key {
            Key::Char(c) => c,
            Key::Esc => '\x1b',
            Key::Enter => '\r',
            Key::Tab => '\t',
            Key::Ctrl(c) => control(c).unwrap_or(c),
            Key::Alt(c) => char::from_u32(ALT_BASE + c as u32).unwrap_or(c),
            special => {
                let ix = SPECIAL.iter().position(|k| *k == special).unwrap_or(0);
                #[allow(clippy::cast_possible_truncation)]
                char::from_u32(SPECIAL_BASE + ix as u32).unwrap_or(' ')
            }
        })
        .collect()
}

fn control(c: char) -> Option<char> {
    let code = match c {
        'a'..='z' => c as u32 - 'a' as u32 + 1,
        '@' => 0,
        '[' => 0x1b,
        '\\' => 0x1c,
        ']' => 0x1d,
        '^' => 0x1e,
        '_' => 0x1f,
        _ => return None,
    };
    char::from_u32(code)
}

/// The keys a register's text stands for, to play it as a macro.
pub fn from_register(text: &str) -> Vec<Key> {
    text.chars()
        .map(|c| match c as u32 {
            0x1b => Key::Esc,
            0x0d => Key::Enter,
            0x09 => Key::Tab,
            // A yanked line ends in a newline, which is Control-J: `j`.
            0x0a => Key::Ctrl('j'),
            code @ 0x01..=0x1a => Key::Ctrl(char::from_u32('a' as u32 + code - 1).unwrap_or('a')),
            0x1c => Key::Ctrl('\\'),
            0x1d => Key::Ctrl(']'),
            0x1e => Key::Ctrl('^'),
            0x1f => Key::Ctrl('_'),
            code if (SPECIAL_BASE..SPECIAL_END).contains(&code) => {
                SPECIAL[(code - SPECIAL_BASE) as usize]
            }
            code if code >= ALT_BASE => Key::Alt(char::from_u32(code - ALT_BASE).unwrap_or(c)),
            _ => Key::Char(c),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notation_reads_names_and_leaves_other_angles_alone() {
        assert_eq!(
            parse("ci<<C-r>a<Esc><lt>x<CR>"),
            [
                Key::Char('c'),
                Key::Char('i'),
                Key::Char('<'),
                Key::Ctrl('r'),
                Key::Char('a'),
                Key::Esc,
                Key::Char('<'),
                Key::Char('x'),
                Key::Enter,
            ]
        );
        assert_eq!(parse("<C-[>"), [Key::Esc]);
    }

    #[test]
    fn macros_go_through_a_register_unchanged() {
        let keys = parse("0f\"ci\"new<Esc><Down><C-a><A-x>j");
        let text = to_register(&keys);
        assert!(text.contains('\x1b'));
        assert_eq!(from_register(&text), keys);
    }
}
