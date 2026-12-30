# gpui 0.3.0, patched for Butter

A copy of [gpui](https://crates.io/crates/gpui) 0.3.0 (Apache-2.0, see
`LICENSE-APACHE`) without its examples, with one change, used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The change: a window can be zoomed, as a browser zooms a page, with
`Window::set_zoom` and `Window::zoom`. Upstream has only the size of a rem,
which doesn't reach sizes given in pixels. The window's scale factor is the
display's times the zoom, and its viewport is the platform window's content
divided by it, so all layout, text and drawing follow.

The platform window knows nothing of the zoom. What passes between the two is
converted where it does:

- `src/window.rs`: `bounds_changed`, the `on_input` and
  `on_hit_test_native_view` callbacks, `insets`, `visual_viewport_bounds`,
  `resize`, `show_window_menu`, `set_client_inset`,
  `set_client_corner_radii`, `set_input_region` and
  `invalidate_character_coordinates`.
- `src/interactive.rs`: `PlatformInput::unzoomed`, for the positions of events.
- `src/platform.rs`: `PlatformInputHandler`, for where text is, which places
  the windows of input methods.

`Window::bounds` and `window_bounds` stay in the screen's pixels.

To upgrade: copy the new release over this folder, remove its examples from
`Cargo.toml`, reapply the change, and update the version in
`crates/butter-app/Cargo.toml`.
