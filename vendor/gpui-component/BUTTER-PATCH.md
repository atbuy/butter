# gpui-component 1.0.0, patched for Butter

An unmodified copy of [gpui-component](https://crates.io/crates/gpui-component)
1.0.0 (Apache-2.0, see `LICENSE-APACHE`), with one change, used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The change: menu items that can be chosen show the pointer cursor
(`MenuItemElement::render` in `src/menu/menu_item.rs`). Upstream leaves the
arrow, and the items are private to the crate, so the app can't set it.
Separators, labels and disabled items keep the arrow.

To upgrade: copy the new release over this folder, reapply the change, and
update the version in `crates/butter-app/Cargo.toml`.
