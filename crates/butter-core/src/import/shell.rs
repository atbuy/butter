//! Splitting command lines into words the way a shell would: bash (and other
//! POSIX shells), Windows' `cmd` and PowerShell.
//!
//! Only what a command copied from a browser or documentation uses is
//! handled: quoting, escapes, line continuations, comments and the operators
//! that end a command. Variables aren't expanded; they are kept as
//! [`Piece::Var`] so the caller decides what they become.

use std::fmt;

/// The shell a command line was written for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// bash, zsh, sh and other POSIX shells.
    Posix,
    /// Windows' command prompt.
    Cmd,
    PowerShell,
}

impl Dialect {
    /// Guesses the shell from how lines are continued and quoted. Commands
    /// for `cmd` continue lines with `^` and escape quotes as `^"`;
    /// PowerShell continues them with a backtick.
    pub fn guess(text: &str) -> Self {
        let continued = |mark: char| {
            text.lines()
                .any(|line| line.trim_end().ends_with(mark) && line.trim_end().len() > 1)
        };
        if continued('^') || text.contains("^\"") {
            Dialect::Cmd
        } else if continued('`') || text.contains("curl.exe") && !text.contains('\\') {
            Dialect::PowerShell
        } else {
            Dialect::Posix
        }
    }
}

impl fmt::Display for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Dialect::Posix => "bash",
            Dialect::Cmd => "cmd",
            Dialect::PowerShell => "PowerShell",
        })
    }
}

/// Part of a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    /// An environment variable, such as `$TOKEN`, `${TOKEN}`, `%TOKEN%` or
    /// `$env:TOKEN`.
    Var(String),
    /// Text the shell would replace by running a command, such as `$(date)`.
    Command(String),
}

/// A word of a command: the text pieces and variables it is made of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Word {
    pub pieces: Vec<Piece>,
}

impl Word {
    fn push_char(&mut self, c: char) {
        if let Some(Piece::Text(text)) = self.pieces.last_mut() {
            text.push(c);
        } else {
            self.pieces.push(Piece::Text(c.to_string()));
        }
    }

    /// The word as plain text, variables written as the shell would show them
    /// unexpanded (`$NAME`).
    pub fn literal(&self) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Var(name) => {
                    out.push('$');
                    out.push_str(name);
                }
                Piece::Command(command) => {
                    out.push_str("$(");
                    out.push_str(command);
                    out.push(')');
                }
            }
        }
        out
    }

    /// The word with each variable written as `var(name)`.
    pub fn render(&self, mut var: impl FnMut(&str) -> String) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Var(name) => out.push_str(&var(name)),
                Piece::Command(command) => {
                    out.push_str("$(");
                    out.push_str(command);
                    out.push(')');
                }
            }
        }
        out
    }

    pub fn vars(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Var(name) => Some(name.as_str()),
            _ => None,
        })
    }

    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Command(command) => Some(command.as_str()),
            _ => None,
        })
    }

    fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }
}

/// Why a command line couldn't be split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitError {
    /// The line it happened on, from 1.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for SplitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

/// Splits `text` into commands, each a list of words. Commands end at a
/// line break that isn't continued, and at `;`, `&&`, `||`, `|` and `&`.
///
/// # Errors
///
/// Returns an error for a quote that is never closed.
pub fn split(text: &str, dialect: Dialect) -> Result<Vec<Vec<Word>>, SplitError> {
    let mut lexer = Lexer {
        chars: text.chars().collect(),
        at: 0,
        line: 1,
        commands: Vec::new(),
        words: Vec::new(),
        word: Word::default(),
        started: false,
    };
    match dialect {
        Dialect::Posix => lexer.posix()?,
        Dialect::Cmd => lexer.cmd()?,
        Dialect::PowerShell => lexer.powershell()?,
    }
    lexer.end_command();
    Ok(lexer.commands)
}

/// Marks left by cmd's pass for the program's: a variable's name between
/// the first two, and the end of a command. Private-use characters, which
/// no command line holds.
const VAR_START: char = '\u{e000}';
const VAR_END: char = '\u{e001}';
const COMMAND_END: char = '\u{e002}';

struct Lexer {
    chars: Vec<char>,
    at: usize,
    line: usize,
    commands: Vec<Vec<Word>>,
    words: Vec<Word>,
    word: Word,
    /// Whether the current word has begun, so `''` counts as an empty word.
    started: bool,
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn error(&self, message: &str) -> SplitError {
        SplitError {
            line: self.line,
            message: message.to_owned(),
        }
    }

    fn end_word(&mut self) {
        if self.started || !self.word.is_empty() {
            self.words.push(std::mem::take(&mut self.word));
        }
        self.started = false;
    }

    fn end_command(&mut self) {
        self.end_word();
        if !self.words.is_empty() {
            self.commands.push(std::mem::take(&mut self.words));
        }
    }

    /// Handles a character that ends a word or a command, in any dialect.
    /// Returns whether it did.
    fn separator(&mut self, c: char) -> bool {
        match c {
            ' ' | '\t' => {
                self.next();
                self.end_word();
            }
            '\r' => {
                self.next();
            }
            '\n' | ';' => {
                self.next();
                self.end_command();
            }
            '&' | '|' => {
                self.next();
                if self.peek() == Some(c) {
                    self.next();
                }
                self.end_command();
            }
            _ => return false,
        }
        true
    }

    /// A variable name after `$`, as in `$NAME` or `${NAME}`, or `None` when
    /// the `$` is just a dollar sign.
    fn posix_var(&mut self) -> Option<Piece> {
        match self.peek_at(1) {
            Some('{') => {
                let close = self.chars[self.at..].iter().position(|&c| c == '}')?;
                let inner: String = self.chars[self.at + 2..self.at + close].iter().collect();
                let name: String = inner
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if name.is_empty() {
                    return None;
                }
                self.at += close + 1;
                Some(Piece::Var(name))
            }
            Some('(') => {
                let mut depth = 0;
                let mut end = None;
                for (i, &c) in self.chars[self.at + 1..].iter().enumerate() {
                    match c {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                end = Some(self.at + 1 + i);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let end = end?;
                let command: String = self.chars[self.at + 2..end].iter().collect();
                for _ in self.at..=end {
                    self.next();
                }
                Some(Piece::Command(command))
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                self.at += 1;
                let mut name = String::new();
                while let Some(c) = self
                    .peek()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                {
                    name.push(c);
                    self.at += 1;
                }
                Some(Piece::Var(name))
            }
            _ => None,
        }
    }

    fn push_piece(&mut self, piece: Piece) {
        self.word.pieces.push(piece);
    }

    fn posix(&mut self) -> Result<(), SplitError> {
        while let Some(c) = self.peek() {
            if self.separator(c) {
                continue;
            }
            match c {
                '#' if !self.started && self.word.is_empty() => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.next();
                    }
                }
                '\\' => {
                    self.next();
                    match self.next() {
                        Some('\r') if self.peek() == Some('\n') => {
                            self.next();
                        }
                        Some('\n') | None => {}
                        Some(c) => self.word.push_char(c),
                    }
                }
                '\'' => {
                    self.next();
                    self.started = true;
                    loop {
                        match self.next() {
                            Some('\'') => break,
                            Some(c) => self.word.push_char(c),
                            None => return Err(self.error("a ' quote is never closed")),
                        }
                    }
                }
                '$' if self.peek_at(1) == Some('\'') => {
                    self.at += 2;
                    self.started = true;
                    self.ansi_c()?;
                }
                '$' => {
                    if let Some(piece) = self.posix_var() {
                        self.push_piece(piece);
                    } else {
                        self.next();
                        self.word.push_char('$');
                    }
                }
                '`' => {
                    self.next();
                    let mut command = String::new();
                    loop {
                        match self.next() {
                            Some('`') => break,
                            Some(c) => command.push(c),
                            None => return Err(self.error("a ` quote is never closed")),
                        }
                    }
                    self.push_piece(Piece::Command(command));
                }
                '"' => {
                    self.next();
                    self.started = true;
                    self.posix_double()?;
                }
                _ => {
                    self.next();
                    self.word.push_char(c);
                }
            }
        }
        Ok(())
    }

    /// Inside `"…"`: `\` escapes only `$`, `` ` ``, `"`, `\` and a line break.
    fn posix_double(&mut self) -> Result<(), SplitError> {
        loop {
            match self.peek() {
                None => return Err(self.error("a \" quote is never closed")),
                Some('"') => {
                    self.next();
                    return Ok(());
                }
                Some('\\') => {
                    self.next();
                    match self.next() {
                        Some('\n') => {}
                        Some(c @ ('$' | '`' | '"' | '\\')) => self.word.push_char(c),
                        Some(c) => {
                            self.word.push_char('\\');
                            self.word.push_char(c);
                        }
                        None => return Err(self.error("a \" quote is never closed")),
                    }
                }
                Some('$') => {
                    if let Some(piece) = self.posix_var() {
                        self.push_piece(piece);
                    } else {
                        self.next();
                        self.word.push_char('$');
                    }
                }
                Some('`') => {
                    self.next();
                    let mut command = String::new();
                    loop {
                        match self.next() {
                            Some('`') => break,
                            Some(c) => command.push(c),
                            None => return Err(self.error("a ` quote is never closed")),
                        }
                    }
                    self.push_piece(Piece::Command(command));
                }
                Some(c) => {
                    self.next();
                    self.word.push_char(c);
                }
            }
        }
    }

    /// Inside `$'…'`, with C escapes such as `\n` and `\u00e9`.
    fn ansi_c(&mut self) -> Result<(), SplitError> {
        let unclosed = |l: &Self| l.error("a $' quote is never closed");
        loop {
            match self.next() {
                None => return Err(unclosed(self)),
                Some('\'') => return Ok(()),
                Some('\\') => {
                    let Some(c) = self.next() else {
                        return Err(unclosed(self));
                    };
                    match c {
                        'n' => self.word.push_char('\n'),
                        't' => self.word.push_char('\t'),
                        'r' => self.word.push_char('\r'),
                        'a' => self.word.push_char('\u{7}'),
                        'b' => self.word.push_char('\u{8}'),
                        'e' | 'E' => self.word.push_char('\u{1b}'),
                        'f' => self.word.push_char('\u{c}'),
                        'v' => self.word.push_char('\u{b}'),
                        'x' => {
                            let code = self.hex_digits(2);
                            self.push_code(code, 'x');
                        }
                        'u' => {
                            let code = self.hex_digits(4);
                            self.push_code(code, 'u');
                        }
                        'U' => {
                            let code = self.hex_digits(8);
                            self.push_code(code, 'U');
                        }
                        '0'..='7' => {
                            let mut value = c.to_digit(8).unwrap_or(0);
                            for _ in 0..2 {
                                match self.peek().and_then(|c| c.to_digit(8)) {
                                    Some(d) => {
                                        value = value * 8 + d;
                                        self.next();
                                    }
                                    None => break,
                                }
                            }
                            self.push_code(Some(value), '0');
                        }
                        other => self.word.push_char(other),
                    }
                }
                Some(c) => self.word.push_char(c),
            }
        }
    }

    fn hex_digits(&mut self, most: usize) -> Option<u32> {
        let mut value = None;
        for _ in 0..most {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(d) => {
                    value = Some(value.unwrap_or(0) * 16 + d);
                    self.next();
                }
                None => break,
            }
        }
        value
    }

    fn push_code(&mut self, code: Option<u32>, escape: char) {
        if let Some(c) = code.and_then(char::from_u32) {
            self.word.push_char(c);
        } else {
            self.word.push_char('\\');
            self.word.push_char(escape);
        }
    }

    /// Windows' command prompt, in two passes as Windows runs it. First cmd
    /// itself: `^` escapes the next character and continues a line, `"`
    /// starts and ends quoting (in which `^` is plain text), `%NAME%` is a
    /// variable, and `&` and `|` end a command. Then the program splits what
    /// it was given into words: spaces separate them outside `"…"`, and `\"`
    /// is a quote mark.
    fn cmd(&mut self) -> Result<(), SplitError> {
        let mut given = Vec::with_capacity(self.chars.len());
        let mut quoted = false;
        let mut i = 0;
        let chars = std::mem::take(&mut self.chars);
        while let Some(&c) = chars.get(i) {
            i += 1;
            match c {
                '^' if !quoted => match chars.get(i) {
                    Some('\r') if chars.get(i + 1) == Some(&'\n') => i += 2,
                    Some('\n') => i += 1,
                    Some(&next) => {
                        given.push(next);
                        i += 1;
                    }
                    None => {}
                },
                '"' => {
                    quoted = !quoted;
                    given.push('"');
                }
                '%' => {
                    let rest = &chars[i..];
                    let name = rest
                        .iter()
                        .position(|&c| c == '%')
                        .map(|e| &rest[..e])
                        .filter(|n| {
                            !n.is_empty()
                                && n.iter().all(|c| c.is_ascii_alphanumeric() || *c == '_')
                        });
                    match name {
                        Some(name) => {
                            given.push(VAR_START);
                            given.extend_from_slice(name);
                            given.push(VAR_END);
                            i += name.len() + 1;
                        }
                        None => given.push('%'),
                    }
                }
                '&' | '|' | '\n' if !quoted => {
                    if c != '\n' && chars.get(i) == Some(&c) {
                        i += 1;
                    }
                    given.push(COMMAND_END);
                }
                _ => given.push(c),
            }
        }
        if quoted {
            return Err(self.error("a \" quote is never closed"));
        }
        self.chars = given;
        self.at = 0;
        self.msvc()
    }

    /// Splits a Windows program's command line into words.
    fn msvc(&mut self) -> Result<(), SplitError> {
        let mut quoted = false;
        while let Some(c) = self.next() {
            match c {
                COMMAND_END => {
                    quoted = false;
                    self.end_command();
                }
                ' ' | '\t' | '\r' | '\n' if !quoted => self.end_word(),
                '\\' => {
                    let mut count = 1;
                    while self.peek() == Some('\\') {
                        self.next();
                        count += 1;
                    }
                    if self.peek() == Some('"') {
                        for _ in 0..count / 2 {
                            self.word.push_char('\\');
                        }
                        if count % 2 == 1 {
                            self.next();
                            self.word.push_char('"');
                        }
                    } else {
                        for _ in 0..count {
                            self.word.push_char('\\');
                        }
                    }
                }
                '"' => {
                    self.started = true;
                    if quoted && self.peek() == Some('"') {
                        self.next();
                        self.word.push_char('"');
                    } else {
                        quoted = !quoted;
                    }
                }
                VAR_START => {
                    let mut name = String::new();
                    while let Some(c) = self.next() {
                        if c == VAR_END {
                            break;
                        }
                        name.push(c);
                    }
                    self.push_piece(Piece::Var(name));
                }
                _ => self.word.push_char(c),
            }
        }
        if quoted {
            return Err(self.error("a \" quote is never closed"));
        }
        Ok(())
    }

    /// PowerShell: a backtick escapes and continues lines, `'…'` is literal
    /// (`''` is a quote), `"…"` expands `$name` and `$env:NAME`.
    fn powershell(&mut self) -> Result<(), SplitError> {
        while let Some(c) = self.peek() {
            if self.separator(c) {
                continue;
            }
            match c {
                '#' if !self.started && self.word.is_empty() => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.next();
                    }
                }
                '`' => {
                    self.next();
                    self.powershell_escape();
                }
                '\'' => {
                    self.next();
                    self.started = true;
                    loop {
                        match self.next() {
                            Some('\'') if self.peek() == Some('\'') => {
                                self.next();
                                self.word.push_char('\'');
                            }
                            Some('\'') => break,
                            Some(c) => self.word.push_char(c),
                            None => return Err(self.error("a ' quote is never closed")),
                        }
                    }
                }
                '"' => {
                    self.next();
                    self.started = true;
                    loop {
                        match self.peek() {
                            None => return Err(self.error("a \" quote is never closed")),
                            Some('"') if self.peek_at(1) == Some('"') => {
                                self.at += 2;
                                self.word.push_char('"');
                            }
                            Some('"') => {
                                self.next();
                                break;
                            }
                            Some('`') => {
                                self.next();
                                self.powershell_escape();
                            }
                            Some('$') => self.powershell_var(),
                            Some(c) => {
                                self.next();
                                self.word.push_char(c);
                            }
                        }
                    }
                }
                '$' => self.powershell_var(),
                _ => {
                    self.next();
                    self.word.push_char(c);
                }
            }
        }
        Ok(())
    }

    fn powershell_escape(&mut self) {
        match self.next() {
            Some('n') => self.word.push_char('\n'),
            Some('t') => self.word.push_char('\t'),
            Some('r') => self.word.push_char('\r'),
            Some('0') => self.word.push_char('\0'),
            Some('\r') => {
                if self.peek() == Some('\n') {
                    self.next();
                }
            }
            Some('\n') | None => {}
            Some(c) => self.word.push_char(c),
        }
    }

    fn powershell_var(&mut self) {
        let rest: String = self.chars[self.at + 1..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == '_' || **c == ':')
            .collect();
        let name = rest
            .strip_prefix("env:")
            .or_else(|| rest.strip_prefix("Env:"))
            .unwrap_or(&rest);
        if name.is_empty() || name.contains(':') {
            self.next();
            self.word.push_char('$');
            return;
        }
        self.at += 1 + rest.len();
        let name = name.to_owned();
        self.push_piece(Piece::Var(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str, dialect: Dialect) -> Vec<Vec<String>> {
        split(text, dialect)
            .unwrap()
            .into_iter()
            .map(|c| c.iter().map(Word::literal).collect())
            .collect()
    }

    #[test]
    fn posix_quoting_and_continuations() {
        let text = "curl 'https://x.test/a b' \\\n  -H \"X: \\\"q\\\" \\$5\" \\\r\n  --data-raw $'a\\nb\\'c' -d ''";
        assert_eq!(
            words(text, Dialect::Posix),
            [vec![
                "curl",
                "https://x.test/a b",
                "-H",
                "X: \"q\" $5",
                "--data-raw",
                "a\nb'c",
                "-d",
                ""
            ]]
        );
    }

    #[test]
    fn posix_separators_and_comments() {
        let text = "# fetch\ncurl a.test; curl b.test && echo done | cat\ncurl c.test # trailing";
        assert_eq!(
            words(text, Dialect::Posix),
            [
                vec!["curl", "a.test"],
                vec!["curl", "b.test"],
                vec!["echo", "done"],
                vec!["cat"],
                vec!["curl", "c.test"]
            ]
        );
    }

    #[test]
    fn posix_variables() {
        let cmds = split(
            "curl -H \"Authorization: Bearer $TOKEN\" ${HOST}/x $(date) '$NOT'",
            Dialect::Posix,
        )
        .unwrap();
        let words = &cmds[0];
        assert_eq!(words[2].vars().collect::<Vec<_>>(), ["TOKEN"]);
        assert_eq!(words[3].vars().collect::<Vec<_>>(), ["HOST"]);
        assert_eq!(words[4].commands().collect::<Vec<_>>(), ["date"]);
        assert_eq!(words[5].literal(), "$NOT");
        assert_eq!(words[5].vars().count(), 0);
        assert_eq!(
            words[2].render(|n| format!("{{{{{n}}}}}")),
            "Authorization: Bearer {{TOKEN}}"
        );
    }

    #[test]
    fn ansi_c_escapes() {
        assert_eq!(
            words("x $'\\x41\\u00e9\\101\\t\\\\'", Dialect::Posix),
            [vec!["x", "A\u{e9}A\t\\"]]
        );
    }

    #[test]
    fn unclosed_quotes_are_errors() {
        let err = split("curl 'abc\n-H x", Dialect::Posix).unwrap_err();
        assert!(err.message.contains("never closed"));
        assert!(split("curl \"abc", Dialect::Cmd).is_err());
        assert!(split("curl 'abc", Dialect::PowerShell).is_err());
    }

    #[test]
    fn cmd_as_browsers_copy_it() {
        let text = "curl ^\"https://x.test/api?a=1^&b=2^\" ^\n  -H ^\"content-type: application/json^\" ^\n  --data-raw ^\"^{^\\^\"id^\\^\":1^}^\"";
        assert_eq!(
            words(text, Dialect::Cmd),
            [vec![
                "curl",
                "https://x.test/api?a=1&b=2",
                "-H",
                "content-type: application/json",
                "--data-raw",
                "{\"id\":1}"
            ]]
        );
        assert_eq!(Dialect::guess(text), Dialect::Cmd);
    }

    #[test]
    fn cmd_plain_quotes_and_variables() {
        assert_eq!(
            words(
                "curl \"https://x.test/a b\" -H \"X: %TOKEN%\" -d \"\"",
                Dialect::Cmd
            ),
            [vec![
                "curl",
                "https://x.test/a b",
                "-H",
                "X: $TOKEN",
                "-d",
                ""
            ]]
        );
    }

    #[test]
    fn powershell() {
        let text = "curl.exe 'https://x.test/it''s' `\n  -H \"Authorization: Bearer $env:TOKEN\" `\n  -d \"{`\"a`\":1}\"";
        assert_eq!(Dialect::guess(text), Dialect::PowerShell);
        assert_eq!(
            words(text, Dialect::PowerShell),
            [vec![
                "curl.exe",
                "https://x.test/it's",
                "-H",
                "Authorization: Bearer $TOKEN",
                "-d",
                "{\"a\":1}"
            ]]
        );
    }

    #[test]
    fn guesses_posix_by_default() {
        assert_eq!(
            Dialect::guess("curl -X POST https://x.test \\\n -d a"),
            Dialect::Posix
        );
        assert_eq!(Dialect::guess("curl https://x.test"), Dialect::Posix);
    }
}
