//! What the window draws that the system doesn't provide, compiled into
//! the binary so nothing is read from disk at run time: the icons and the
//! code font.
//!
//! The icons are one family: a 16 px grid, 1.5 px round strokes, the same
//! optical weight at every size they are drawn. GPUI paints an SVG as a
//! mask in the text colour, so each is drawn in white and coloured where
//! it is used.

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};

/// The opening every stroked icon shares.
macro_rules! stroked {
    ($body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="white" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">"#,
            $body,
            "</svg>"
        )
    };
}

/// A filled icon on the same grid.
macro_rules! filled {
    ($body:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="white">"#,
            $body,
            "</svg>"
        )
    };
}

/// Every icon, by the path views name it with (see [`Icon`]).
const ICONS: &[(&str, &str)] = &[
    // A database: three stacked discs.
    (
        "icons/database.svg",
        stroked!(
            r#"<ellipse cx="8" cy="3.75" rx="5.25" ry="2"/><path d="M2.75 3.75v4.25c0 1.1 2.35 2 5.25 2s5.25-.9 5.25-2V3.75"/><path d="M2.75 8v4.25c0 1.1 2.35 2 5.25 2s5.25-.9 5.25-2V8"/>"#
        ),
    ),
    // SQL: code brackets.
    (
        "icons/code.svg",
        stroked!(
            r#"<path d="M5.25 4.25 1.75 8l3.5 3.75"/><path d="M10.75 4.25 14.25 8l-3.5 3.75"/><path d="M9.25 2.75 6.75 13.25"/>"#
        ),
    ),
    (
        "icons/sun.svg",
        stroked!(
            r#"<circle cx="8" cy="8" r="2.75"/><path d="M8 1.5v1.25M8 13.25v1.25M1.5 8h1.25M13.25 8h1.25M3.4 3.4l.9.9M11.7 11.7l.9.9M3.4 12.6l.9-.9M11.7 4.3l.9-.9"/>"#
        ),
    ),
    (
        "icons/moon.svg",
        stroked!(r#"<path d="M13.25 9.6A5.5 5.5 0 0 1 6.4 2.75a5.5 5.5 0 1 0 6.85 6.85z"/>"#),
    ),
    // The list beside the rail: a panel with its left part marked.
    (
        "icons/sidebar.svg",
        stroked!(
            r#"<rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2"/><path d="M6.25 2.75v10.5"/>"#
        ),
    ),
    (
        "icons/close.svg",
        stroked!(r#"<path d="M4.5 4.5l7 7M11.5 4.5l-7 7"/>"#),
    ),
    (
        "icons/plus.svg",
        stroked!(r#"<path d="M8 3.25v9.5M3.25 8h9.5"/>"#),
    ),
    (
        "icons/chevron-down.svg",
        stroked!(r#"<path d="M4.5 6.25 8 9.75l3.5-3.5"/>"#),
    ),
    (
        "icons/chevron-left.svg",
        stroked!(r#"<path d="M9.75 4.5 6.25 8l3.5 3.5"/>"#),
    ),
    // A pencil: change this saved connection.
    (
        "icons/pencil.svg",
        stroked!(
            r#"<path d="M10.25 3.25l2.5 2.5L6 12.5l-3.25.75L3.5 10z"/><path d="M9 4.5l2.5 2.5"/>"#
        ),
    ),
    // Run: a triangle, its corners eased.
    (
        "icons/play.svg",
        filled!(
            r#"<path d="M5 3.4c0-.6.65-.95 1.15-.63l6.6 4.24c.46.3.46.98 0 1.28l-6.6 4.24A.75.75 0 0 1 5 11.9z"/>"#
        ),
    ),
    (
        "icons/stop.svg",
        filled!(r#"<rect x="4" y="4" width="8" height="8" rx="1.5"/>"#),
    ),
    (
        "icons/check.svg",
        stroked!(r#"<path d="M3.5 8.5 6.5 11.5 12.5 4.5"/>"#),
    ),
    // Something to look at: a triangle with a mark.
    (
        "icons/alert.svg",
        stroked!(
            r#"<path d="M7.13 2.5a1 1 0 0 1 1.74 0l5.4 9.5a1 1 0 0 1-.87 1.5H2.6a1 1 0 0 1-.87-1.5z"/><path d="M8 6.25v2.75M8 11.25v.01"/>"#
        ),
    ),
];

/// The icons by name, so a missing one is a compile error, not a blank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Database,
    Code,
    Sun,
    Moon,
    Sidebar,
    Close,
    Plus,
    ChevronDown,
    ChevronLeft,
    Pencil,
    Play,
    Stop,
    Check,
    Alert,
}

impl Icon {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Database => "icons/database.svg",
            Self::Code => "icons/code.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
            Self::Sidebar => "icons/sidebar.svg",
            Self::Close => "icons/close.svg",
            Self::Plus => "icons/plus.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::Pencil => "icons/pencil.svg",
            Self::Play => "icons/play.svg",
            Self::Stop => "icons/stop.svg",
            Self::Check => "icons/check.svg",
            Self::Alert => "icons/alert.svg",
        }
    }
}

/// `JetBrains Mono NL` 2.304 (OFL-1.1, `assets/fonts/JetBrainsMono-OFL.txt`),
/// the release's static files: the weights and the italic the type table
/// uses, whole, so data in any script the face covers draws in it.
const FONTS: [&[u8]; 3] = [
    include_bytes!("../assets/fonts/JetBrainsMonoNL-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNL-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNL-SemiBold.ttf"),
];

/// Registers the code font with the text system. Done once, at start.
pub fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system()
        .add_fonts(FONTS.iter().map(|bytes| Cow::Borrowed(*bytes)).collect())
}

/// The icons, handed to GPUI at start.
#[derive(Debug, Clone, Copy)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::new_static(name))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_named_and_loads() {
        let all = [
            Icon::Database,
            Icon::Code,
            Icon::Sun,
            Icon::Moon,
            Icon::Sidebar,
            Icon::Close,
            Icon::Plus,
            Icon::ChevronDown,
            Icon::ChevronLeft,
            Icon::Pencil,
            Icon::Play,
            Icon::Stop,
            Icon::Check,
            Icon::Alert,
        ];
        assert_eq!(all.len(), ICONS.len());
        for icon in all {
            let bytes = Assets.load(icon.path()).unwrap().unwrap();
            assert!(bytes.starts_with(b"<svg"), "{icon:?}");
            assert!(bytes.ends_with(b"</svg>"), "{icon:?}");
        }
        assert!(Assets.load("icons/missing.svg").unwrap().is_none());
    }

    #[test]
    fn the_fonts_are_truetype() {
        for bytes in FONTS {
            assert!(bytes.starts_with(&[0, 1, 0, 0]));
        }
    }
}
