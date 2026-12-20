//! Vim keys in the code editors, when switched on in the settings.
//!
//! Keys reach Vim before any key binding. While a code editor has focus,
//! every key is Vim's, Control-W included, so the app's shortcuts wait until
//! the editor is left with `:q` or a click elsewhere. In insert mode, plain
//! typing goes on to the editor, which keeps completion, closing brackets
//! and indentation.

use butter_vim::{Key, Status};
use gpui::{
    App, Context, EntityId, Global, Keystroke, KeystrokeEvent, Subscription, WeakEntity, Window,
};

use crate::code_editor::CodeEditor;

struct VimMode {
    on: bool,
    /// Every code editor, to find the one with focus.
    editors: Vec<WeakEntity<CodeEditor>>,
    /// The status of the editor with focus, for the status bar.
    shown: Option<(EntityId, Status)>,
}

impl Global for VimMode {}

/// Switches Vim keys on or off and starts listening for keys.
pub fn init(on: bool, cx: &mut App) {
    cx.set_global(VimMode {
        on,
        editors: Vec::new(),
        shown: None,
    });
    cx.intercept_keystrokes(route).detach();
}

/// Switches Vim keys on or off in every code editor, open ones included.
pub fn set_on(on: bool, cx: &mut App) {
    let Some(mode) = cx.try_global::<VimMode>() else {
        return;
    };
    if mode.on == on {
        return;
    }
    let editors = mode.editors.clone();
    let mode = cx.global_mut::<VimMode>();
    mode.on = on;
    mode.shown = None;
    for editor in editors.iter().filter_map(WeakEntity::upgrade) {
        editor.update(cx, CodeEditor::vim_switched);
    }
}

pub fn is_on(cx: &App) -> bool {
    cx.try_global::<VimMode>().is_some_and(|mode| mode.on)
}

/// Puts an editor's status in the status bar, or takes it away (`None`)
/// when the editor loses focus.
pub fn show(editor: EntityId, status: Option<Status>, cx: &mut App) {
    let Some(mode) = cx.try_global::<VimMode>() else {
        return;
    };
    let shown = match status {
        Some(status) => Some((editor, status)),
        None if mode.shown.as_ref().is_some_and(|(id, _)| *id == editor) => None,
        None => return,
    };
    if mode.shown != shown {
        cx.global_mut::<VimMode>().shown = shown;
    }
}

/// The status of the code editor with focus.
pub fn shown(cx: &App) -> Option<&Status> {
    cx.try_global::<VimMode>()?
        .shown
        .as_ref()
        .map(|(_, status)| status)
}

/// Redraws `T` when the status to show changes.
pub fn observe<T: 'static>(cx: &mut Context<T>) -> Subscription {
    cx.observe_global::<VimMode>(|_, cx| cx.notify())
}

/// Lists a code editor, so keys reach it while it has focus.
pub fn register(editor: WeakEntity<CodeEditor>, cx: &mut App) {
    if let Some(mode) = cx.try_global::<VimMode>() {
        let mut editors: Vec<_> = mode
            .editors
            .iter()
            .filter(|e| e.upgrade().is_some())
            .cloned()
            .collect();
        editors.push(editor);
        cx.global_mut::<VimMode>().editors = editors;
    }
}

/// What a key is to Vim.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    Key(Key),
    /// A key Vim has no use for: nothing happens, in normal mode as in
    /// insert mode.
    Swallow,
    /// Not Vim's at all, such as a key held for a shortcut or a function key.
    Pass,
    /// A key the editor may need while typing, such as a dead key that
    /// starts an accented letter.
    Typing,
}

fn route(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    if !is_on(cx) {
        return;
    }
    let editors = cx.global::<VimMode>().editors.clone();
    let Some(editor) = editors
        .iter()
        .filter_map(WeakEntity::upgrade)
        .find(|e| e.read(cx).focus_handle(cx).is_focused(window))
    else {
        return;
    };
    let key = match translate(&event.keystroke) {
        Route::Key(key) => key,
        Route::Swallow => {
            cx.stop_propagation();
            return;
        }
        Route::Typing => {
            if !editor.read(cx).is_typing(cx) {
                cx.stop_propagation();
            }
            return;
        }
        Route::Pass => return,
    };
    let handled = editor.update(cx, |editor, cx| editor.vim_key(key, window, cx));
    if handled {
        cx.stop_propagation();
    }
}

fn translate(keystroke: &Keystroke) -> Route {
    let m = &keystroke.modifiers;
    if m.platform || m.function {
        return Route::Pass;
    }
    let named = match keystroke.key.as_str() {
        "escape" => Some(Key::Esc),
        "enter" => Some(Key::Enter),
        "backspace" => Some(Key::Backspace),
        "tab" => Some(Key::Tab),
        "delete" => Some(Key::Delete),
        "up" => Some(Key::Up),
        "down" => Some(Key::Down),
        "left" => Some(Key::Left),
        "right" => Some(Key::Right),
        "home" => Some(Key::Home),
        "end" => Some(Key::End),
        "pageup" => Some(Key::PageUp),
        "pagedown" => Some(Key::PageDown),
        "space" if !m.control && !m.alt => Some(Key::Char(' ')),
        "shift" | "control" | "alt" | "platform" | "function" | "capslock" => {
            return Route::Pass;
        }
        key if key.len() > 1 && key.starts_with('f') && key[1..].parse::<u8>().is_ok() => {
            return Route::Pass;
        }
        _ => None,
    };
    if let Some(key) = named {
        let shift_is_fine = matches!(key, Key::Esc | Key::Enter | Key::Backspace | Key::Delete)
            || key == Key::Char(' ');
        return if m.control || m.alt || (m.shift && !shift_is_fine) {
            Route::Swallow
        } else {
            Route::Key(key)
        };
    }
    let mut chars = keystroke.key.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    if m.control {
        return match single {
            Some(c) if !m.alt && !m.shift => Route::Key(Key::Ctrl(c.to_ascii_lowercase())),
            _ => Route::Swallow,
        };
    }
    if m.alt {
        return match keystroke
            .key_char
            .as_deref()
            .map(str::chars)
            .and_then(|mut c| {
                let first = c.next();
                first.filter(|_| c.next().is_none())
            }) {
            Some(c) => Route::Key(Key::Alt(c)),
            None => single.map_or(Route::Swallow, |c| Route::Key(Key::Alt(c))),
        };
    }
    let typed = keystroke.key_char.as_deref().unwrap_or_default();
    let mut typed_chars = typed.chars();
    match (typed_chars.next(), typed_chars.next()) {
        (Some(c), None) => Route::Key(Key::Char(c)),
        _ => Route::Typing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route_of(keys: &'static str) -> Route {
        translate(&Keystroke::parse(keys).unwrap())
    }

    #[test]
    fn keys_become_vim_keys() {
        assert_eq!(route_of("escape"), Route::Key(Key::Esc));
        assert_eq!(route_of("ctrl-w"), Route::Key(Key::Ctrl('w')));
        assert_eq!(route_of("ctrl-["), Route::Key(Key::Ctrl('[')));
        assert_eq!(route_of("space"), Route::Key(Key::Char(' ')));
        assert_eq!(route_of("shift-enter"), Route::Key(Key::Enter));
        // Held for a shortcut, or not a key Vim knows.
        assert_eq!(route_of("ctrl-enter"), Route::Swallow);
        assert_eq!(route_of("ctrl-shift-f"), Route::Swallow);
        assert_eq!(route_of("shift-tab"), Route::Swallow);
        assert_eq!(route_of("f5"), Route::Pass);
        assert_eq!(route_of("super-a"), Route::Pass);
    }
}
