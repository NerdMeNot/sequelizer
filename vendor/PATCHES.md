# Patched upstream crates

Each crate here is an unchanged copy of its crates.io release with the patches listed below, wired in by
`[patch.crates-io]` in the workspace's `Cargo.toml`. They are excluded from the workspace, so our lints,
`cargo fmt` and `unsafe_code = "forbid"` don't apply to them; their own licences do (`LICENSE-APACHE` in each).

To move to a new release: copy the release from `~/.cargo/registry/src/*/<crate>-<version>/` over the folder
(without `.cargo-ok`), apply each patch again, and bump the version pinned in `Cargo.toml`.

## gpui-pre-apple 0.3.16 (Apache-2.0)

GPUI's Core Text and Metal code for macOS.

### 1. No Core Graphics font smoothing (`src/text_system.rs`)

Core Graphics "font smoothing" thickens every glyph's stems, a holdover from low-resolution screens. GPUI never
turns it off, so text drew heavier than its face: about 12 % more ink than the same text without it. Browsers
draw without it (`-webkit-font-smoothing: antialiased`), and the faces (IBM Plex Sans and Mono) are drawn to be seen
that way.

- `rasterize_glyph`: `set_allows_font_smoothing(false)` and `set_should_smooth_fonts(false)` before drawing.
- `glyph_dilation_for_color`: always 0 on macOS. Upstream thickens light text further to match smoothing; with
  smoothing off there is nothing to match.

Glyphs keep their grayscale antialiasing. Nothing else changes.
