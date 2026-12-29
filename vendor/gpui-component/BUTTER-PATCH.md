# gpui-component 1.0.0, patched for Butter

An unmodified copy of [gpui-component](https://crates.io/crates/gpui-component)
1.0.0 (Apache-2.0, see `LICENSE-APACHE`), with a few changes, used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

Menus: menu items that can be chosen show the pointer cursor
(`MenuItemElement::render` in `src/menu/menu_item.rs`). Upstream leaves the
arrow, and the items are private to the crate, so the app can't set it.
Separators, labels and disabled items keep the arrow.

Dialogs: a press on the backdrop can close an alert too, with
`AlertDialog::overlay_closable` (`src/dialog/alert_dialog.rs`), which upstream
ignores, as does gpui-base: `Dialog::render` (`src/dialog/dialog.rs`) listens on
the backdrop itself. A press at the very top of the window counts as well:
upstream leaves out the height of a title bar, which Butter doesn't draw.

To upgrade: copy the new release over this folder, reapply the changes, and
update the version in `crates/butter-app/Cargo.toml`.
