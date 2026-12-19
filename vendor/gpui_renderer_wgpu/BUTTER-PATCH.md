# gpui_renderer_wgpu 0.3.0, patched for Butter

An unmodified copy of [gpui_renderer_wgpu](https://crates.io/crates/gpui_renderer_wgpu)
0.3.0 (Apache-2.0, see `LICENSE-APACHE`), with one change, used through
`[patch.crates-io]` in the workspace `Cargo.toml`.

The change: windows get a Vulkan-only wgpu instance whenever Vulkan finds an
adapter, and Vulkan plus OpenGL only when it finds none
(`WgpuContext::preferred_instance` in `src/wgpu_context.rs`, called from
`src/wgpu_renderer.rs`). Upstream always asks for both. Opening the OpenGL
backend creates an EGL display, and glvnd then loads every installed EGL
vendor, so on a system with an NVIDIA card and Mesa installed each window's
process carries about 95 MB of Mesa libraries it never uses. `WGPU_BACKEND`
(for example `WGPU_BACKEND=gl`) still selects the backends explicitly.

To upgrade: copy the new release over this folder, reapply the change, and
update the version in the workspace `Cargo.toml`.
