//! Copying a request as code: the "Copy as" menu shared by the tree, the
//! tabs and the request view, and the choices it offers.
//!
//! Whether variables are filled in is remembered in the settings. Secret
//! values are only put in when asked for, and only for the next copy.

use butter_core::snippet::Language;
use gpui::{Action, App, Context, Global, Window};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

use crate::actions::{
    CopyAsCurl, CopyAsFetch, CopyAsHttpie, CopyAsPython, ToggleCopySecrets, ToggleCopyVariables,
};

/// How requests are copied as code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyChoices {
    /// Fill in variables, rather than keep them as `{{name}}`.
    pub fill_variables: bool,
    /// Put secret values in the next copy.
    pub secrets_once: bool,
}

impl Global for CopyChoices {}

pub fn init(fill_variables: bool, cx: &mut App) {
    cx.set_global(CopyChoices {
        fill_variables,
        secrets_once: false,
    });
}

pub fn choices(cx: &App) -> CopyChoices {
    cx.try_global::<CopyChoices>()
        .copied()
        .unwrap_or(CopyChoices {
            fill_variables: true,
            secrets_once: false,
        })
}

/// The action that copies a request in `language`.
pub fn action(language: Language) -> Box<dyn Action> {
    match language {
        Language::Curl => Box::new(CopyAsCurl),
        Language::Httpie => Box::new(CopyAsHttpie),
        Language::Fetch => Box::new(CopyAsFetch),
        Language::Python => Box::new(CopyAsPython),
    }
}

/// `menu` with the "Copy as" submenu added.
pub fn submenu(menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    menu.submenu("Copy as", window, cx, |menu, _, cx| items(menu, cx))
}

/// The languages, then the choices, as menu items.
pub fn items(menu: PopupMenu, cx: &App) -> PopupMenu {
    let choices = choices(cx);
    Language::ALL
        .into_iter()
        .fold(menu, |menu, language| {
            menu.item(PopupMenuItem::new(language.label()).action(action(language)))
        })
        .separator()
        .item(
            PopupMenuItem::new("Fill in variables")
                .checked(choices.fill_variables)
                .action(Box::new(ToggleCopyVariables)),
        )
        .item(
            PopupMenuItem::new("Include secrets")
                .checked(choices.secrets_once && choices.fill_variables)
                .disabled(!choices.fill_variables)
                .action(Box::new(ToggleCopySecrets)),
        )
}
