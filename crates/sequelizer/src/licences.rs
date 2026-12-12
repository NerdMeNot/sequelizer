//! Help › Licences: the notices of everything the app ships that others
//! made: the fonts, the icons and every open-source crate compiled in.
//!
//! The text is `assets/licences.txt`, written by `scripts/licences.py` from
//! the app's dependency graph; `licences_are_current` holds it to
//! `Cargo.lock`. It is compiled in and split into lines only when the
//! window opens; the window draws only the lines in view.

use std::ops::Range;

use gpui::{
    Context, Div, IntoElement, ParentElement as _, Render, Styled, Window, div, px, rgb,
    uniform_list,
};

use crate::theme::size::{S4, S6};
use crate::theme::ty::{LH_SMALL, Type as _};
use crate::theme::{Appearance, Palette};

/// The notices of this platform's build, as `scripts/licences.py` wrote them.
#[cfg(not(windows))]
const TEXT: &str = include_str!("../assets/licences.txt");
#[cfg(windows)]
const TEXT: &str = include_str!("../assets/licences-windows.txt");

pub struct Licences {
    appearance: Appearance,
    /// The text's lines, found once as the window opens.
    lines: Vec<&'static str>,
}

impl Licences {
    pub fn new(appearance: Appearance) -> Self {
        Self {
            appearance,
            lines: TEXT.lines().collect(),
        }
    }

    /// The rows in view.
    fn rows(&self, range: Range<usize>, palette: &Palette) -> Vec<Div> {
        self.lines
            .get(range)
            .unwrap_or_default()
            .iter()
            .map(|line| {
                div()
                    .h(px(LH_SMALL))
                    .px(px(S6))
                    .small()
                    .mono()
                    .text_color(rgb(palette.work_text))
                    .whitespace_nowrap()
                    .child(*line)
            })
            .collect()
    }
}

impl Render for Licences {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette: &Palette = self.appearance.palette();
        let view = cx.entity();
        div()
            .ui()
            .size_full()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .flex()
            .flex_col()
            // Room for the traffic lights over the drawn title bar.
            .child(
                div()
                    .h(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .body()
                    .semibold()
                    .child("Licences"),
            )
            .child(
                uniform_list("licences", self.lines.len(), move |range, _, cx| {
                    let licences = view.read(cx);
                    licences.rows(range, licences.appearance.palette())
                })
                .flex_1()
                .pb(px(S4)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::TEXT;

    /// What the app bundles is named, with its licence.
    #[test]
    fn the_fonts_icons_and_gpui_are_named() {
        for needle in [
            "IBM Plex Sans and IBM Plex Mono (fonts): SIL Open Font License 1.1",
            "Phosphor Icons (icons): MIT",
            "gpui-pre 0.3.16: Apache-2.0",
            "Copyright (c) 2023 Phosphor Icons",
        ] {
            assert!(TEXT.contains(needle), "{needle}");
        }
    }

    /// The bundled text is what `scripts/licences.py` writes from today's
    /// `Cargo.lock`: run the script after a dependency change.
    #[test]
    fn licences_are_current() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let checked = std::process::Command::new("python3")
            .arg("scripts/licences.py")
            .arg("--check")
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}{}",
            String::from_utf8_lossy(&checked.stdout),
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}
