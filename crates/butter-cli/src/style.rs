//! The colours of Butter's output: the 16 standard terminal colours, so they
//! follow the terminal's theme, with methods coloured as in the app.

use anstyle::{AnsiColor, Color, Style};

const fn fg(color: AnsiColor) -> Style {
    Style::new().fg_color(Some(Color::Ansi(color)))
}

pub const BOLD: Style = Style::new().bold();
pub const DIM: Style = Style::new().dimmed();
pub const TITLE: Style = fg(AnsiColor::Yellow).bold();
pub const PASS: Style = fg(AnsiColor::Green);
pub const FAIL: Style = fg(AnsiColor::Red);
pub const WARN: Style = fg(AnsiColor::Yellow);
pub const ERROR: Style = fg(AnsiColor::Red).bold();
/// Times that took a second or more.
pub const SLOW: Style = fg(AnsiColor::Yellow);

pub fn method(method: &str) -> Style {
    match method.to_ascii_uppercase().as_str() {
        "GET" => fg(AnsiColor::Green),
        "POST" => fg(AnsiColor::Yellow),
        "PUT" => fg(AnsiColor::Blue),
        "PATCH" => fg(AnsiColor::Magenta),
        "DELETE" => fg(AnsiColor::Red),
        _ => fg(AnsiColor::Cyan),
    }
}

pub fn status(code: u16) -> Style {
    match code {
        200..=299 => fg(AnsiColor::Green),
        300..=399 => fg(AnsiColor::Cyan),
        400..=499 => fg(AnsiColor::Yellow),
        500..=599 => fg(AnsiColor::Red),
        _ => Style::new(),
    }
}
