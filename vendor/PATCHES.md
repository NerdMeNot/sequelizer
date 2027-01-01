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

## gpui-pre 0.3.16 (Apache-2.0)

GPUI itself, imported as `gpui`. The release's `examples/` (5 MB, never built) are left out, with their
`[[example]]` entries in `Cargo.toml`; nothing else differs but the patch.

### 1. `App::open_window_sync` is public (`src/app.rs`)

`open_window` returns a task that opens the window a run-loop turn later. At start that turn comes after
AppKit finishes launching: the first frame came about 25 ms later than on GPUI 0.2.2 (median 95 -> 121 ms
over alternating launches). The synchronous path already exists, crate-private; it is made `pub`, and
`windows::new_window` opens every window through it (about 104 ms since).

### 2. A press ends the wait for a tooltip (`src/elements/div.rs`)

A press hid a tooltip on show but let one still waiting its half second come up, over whatever the press had
opened: a bar's tooltip covered the title of its own menu. `clear_active_tooltip_if_not_hoverable` now
clears one that is waiting as well (its other caller, a scroll, already did). `ui.rs`'s `a_press_ends_the_wait_for_a_tooltip` holds it.

### 3. `App::on_should_quit` (`src/app.rs`, `src/platform.rs`)

The app's half of the patch below: a `Platform` method that does nothing by default, and the call that sets it.

## gpui-pre-macos 0.3.16 (Apache-2.0)

GPUI's AppKit code. Nothing differs but the patches.

### 1. The app is asked before it quits (`src/platform.rs`)

Upstream hears of a quit in `applicationWillTerminate:`, too late to stop it, so Quit in the Dock's menu, or
logging out, lost uncommitted rows that ⌘Q asks about. The delegate answers `applicationShouldTerminate:` with
what `App::on_should_quit`'s callback says; without one it quits as before. `windows::may_quit` is the callback.

### 2. A hidden or still window gives its drawables back (`src/window.rs`)

A window keeps up to three full-size drawables for as long as it lives, seen or not: about 20 MB each at 1440 by 900
on a Retina display. When AppKit says a window is hidden (covered, minimised, on another Space),
`window_did_change_occlusion_state` sets the layer's drawable size to one pixel, which lets the spare ones go; the last
frame stays on the layer, so nothing is seen to change. `draw` puts the size back before the next frame, whatever asked
for it. Measured 2027-01-01 with the first run's window: hidden, 54 MB where it was 75.

A window in view does the same once it has drawn nothing for two seconds (`release_drawables_once_still`: one timer at a
time, and none while nothing is drawn). The first frame after a pause takes 0.6 to 2 ms with them asked for again.
Measured 2027-01-01, the first run's window, still: 60 MB where it was 80 to 100 (now and then the window server keeps one more, 20 MB, whatever is asked of it). For about a second after any frame the graphics
driver holds some 140 MB more, which it gives back by itself: a bare Metal window that clears itself once costs the same,
so there is nothing of ours to save there.
