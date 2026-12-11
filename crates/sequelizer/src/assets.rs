//! What the window draws that the system doesn't provide, compiled into
//! the binary so nothing is read from disk at run time: the icons and the
//! code font.
//!
//! The icons are Phosphor's (MIT, `assets/icons/Phosphor-MIT.txt`), one
//! family drawn on a 256 grid. They are sized optically: the bold weight
//! at 12 and 16 px gives a 1.1 to 1.5 px line, and at the rail's 20 px the
//! regular weight keeps the same line (1.25 px). Run and Stop are filled.
//! GPUI paints an SVG as a mask in the text colour, so each is drawn in
//! white and coloured where it is used.

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};

use crate::theme::size::ICON_RAIL;

/// One icon file, compiled in under the path views name it by.
macro_rules! icon {
    ($file:literal) => {
        (
            concat!("icons/", $file),
            include_str!(concat!("../assets/icons/", $file)),
        )
    };
}

/// Every icon, by the path views name it with (see [`Icon`]).
const ICONS: &[(&str, &str)] = &[
    icon!("database.svg"),
    icon!("code.svg"),
    icon!("sun.svg"),
    icon!("moon.svg"),
    icon!("sidebar.svg"),
    icon!("close.svg"),
    icon!("plus.svg"),
    icon!("chevron-down.svg"),
    icon!("chevron-left.svg"),
    icon!("play.svg"),
    icon!("stop.svg"),
    icon!("check.svg"),
    icon!("alert.svg"),
    icon!("bookmark.svg"),
    icon!("sparkle.svg"),
    icon!("light/database.svg"),
    icon!("light/code.svg"),
    icon!("light/sun.svg"),
    icon!("light/moon.svg"),
    icon!("light/sidebar.svg"),
    icon!("light/bookmark.svg"),
    icon!("light/sparkle.svg"),
    icon!("wrench.svg"),
    icon!("light/wrench.svg"),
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
    Play,
    Stop,
    Check,
    Alert,
    Bookmark,
    Sparkle,
    /// Admin: the server itself.
    Wrench,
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
            Self::Play => "icons/play.svg",
            Self::Stop => "icons/stop.svg",
            Self::Check => "icons/check.svg",
            Self::Alert => "icons/alert.svg",
            Self::Bookmark => "icons/bookmark.svg",
            Self::Sparkle => "icons/sparkle.svg",
            Self::Wrench => "icons/wrench.svg",
        }
    }

    /// The file to draw at `size`: from the rail's size up, the regular
    /// weight where there is one, so the line stays as thin as at 16 px.
    pub const fn path_at(self, size: f32) -> &'static str {
        if size < ICON_RAIL {
            return self.path();
        }
        match self {
            Self::Database => "icons/light/database.svg",
            Self::Code => "icons/light/code.svg",
            Self::Sun => "icons/light/sun.svg",
            Self::Moon => "icons/light/moon.svg",
            Self::Sidebar => "icons/light/sidebar.svg",
            Self::Bookmark => "icons/light/bookmark.svg",
            Self::Sparkle => "icons/light/sparkle.svg",
            Self::Wrench => "icons/light/wrench.svg",
            other => other.path(),
        }
    }
}

/// `IBM Plex Sans` 1.3.6 and `IBM Plex Mono` (OFL-1.1, `assets/fonts/IBMPlex-OFL.txt`),
/// the release's static files: the weights and the italic the type table
/// uses, whole, so data in any script the faces cover draws in them.
const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf"),
    include_bytes!("../assets/fonts/IBMPlexMono-SemiBold.ttf"),
];

/// Registers the interface's and the code's faces with the text system.
/// Done once, at start.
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
            Icon::Play,
            Icon::Stop,
            Icon::Check,
            Icon::Alert,
            Icon::Bookmark,
            Icon::Sparkle,
            Icon::Wrench,
        ];
        let paths: std::collections::BTreeSet<_> = all
            .iter()
            .flat_map(|icon| [icon.path(), icon.path_at(ICON_RAIL)])
            .collect();
        assert_eq!(paths.len(), ICONS.len(), "every file is named by an icon");
        for path in paths {
            let bytes = Assets.load(path).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap().trim_end();
            assert!(svg.starts_with("<svg"), "{path}");
            assert!(svg.ends_with("</svg>"), "{path}");
            // A mask: anything but white would draw some icons fainter.
            assert!(svg.contains(r#"fill="white""#), "{path}");
            assert!(!svg.contains("currentColor"), "{path}");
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
