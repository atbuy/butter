//! Vim keys for Butter's editors.
//!
//! Normal, insert, replace, visual and visual-line modes; motions, operators
//! and text objects with counts; registers (the system clipboard included);
//! undo and redo; `.`; macros; `/` and `?` searches; and the `:` commands an
//! editor inside an app needs, `:s` among them.
//!
//! An editor keeps a [`Vim`] per field and calls [`Vim::key`] with its text
//! and cursor for every key while the field has focus. Written from Vim's
//! documentation and checked against Neovim: the tests run each case in a
//! headless Neovim when one is installed.

pub mod key;
mod motion;
mod parse;
pub mod pattern;
mod text;
mod vim;

pub use key::Key;
pub use vim::{Buffer, Host, Mode, NoHost, Request, Response, Status, Vim, diff};
