//! What the window draws that the system doesn't provide, compiled into
//! the binary so nothing is read from disk at run time: the icons and the
//! code font.
//!
//! The icons are Phosphor's (MIT, `assets/icons/Phosphor-MIT.txt`), one
//! family drawn on a 256 grid, in the regular weight at every size: a
//! line of 0.75 to 1.25 px, quiet beside the text. Run and Stop are filled.
//! GPUI paints an SVG as a mask in the text colour, so each is drawn in
//! white and coloured where it is used.

use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};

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
    icon!("wrench.svg"),
    icon!("history.svg"),
    icon!("chats.svg"),
    icon!("trash.svg"),
    icon!("arrow-up.svg"),
    icon!("arrow-down.svg"),
    icon!("copy.svg"),
    icon!("table.svg"),
    icon!("eye.svg"),
    icon!("stack.svg"),
    icon!("function.svg"),
    icon!("list-numbers.svg"),
    icon!("brackets-curly.svg"),
    icon!("squares-four.svg"),
    icon!("chat-circle-text.svg"),
    icon!("pencil-simple.svg"),
    icon!("arrow-clockwise.svg"),
    icon!("file.svg"),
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
    /// The rail's History: statements run before.
    History,
    /// Delete one thing from a list.
    Trash,
    /// The rail's Conversations with the assistant.
    Chats,
    /// Send: the assistant's question goes.
    ArrowUp,
    ArrowDown,
    /// Copy what it sits beside.
    Copy,
    /// Tabs, by what they show: a table, a view, a materialized view (a
    /// view kept), a function, a sequence, a type, the Overview, and a
    /// conversation with the assistant.
    Table,
    View,
    Stack,
    Function,
    Sequence,
    Type,
    Overview,
    Chat,
    Edit,
    Retry,
    /// A file chosen and copied into Sequelizer.
    File,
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
            Self::History => "icons/history.svg",
            Self::Chats => "icons/chats.svg",
            Self::Trash => "icons/trash.svg",
            Self::ArrowUp => "icons/arrow-up.svg",
            Self::ArrowDown => "icons/arrow-down.svg",
            Self::Copy => "icons/copy.svg",
            Self::Table => "icons/table.svg",
            Self::View => "icons/eye.svg",
            Self::Stack => "icons/stack.svg",
            Self::Function => "icons/function.svg",
            Self::Sequence => "icons/list-numbers.svg",
            Self::Type => "icons/brackets-curly.svg",
            Self::Overview => "icons/squares-four.svg",
            Self::Chat => "icons/chat-circle-text.svg",
            Self::Edit => "icons/pencil-simple.svg",
            Self::Retry => "icons/arrow-clockwise.svg",
            Self::File => "icons/file.svg",
        }
    }
}

/// `Inter` 4.1 (OFL-1.1, `assets/fonts/Inter-OFL.txt`) and `JetBrains Mono NL`
/// 2.304, the cut without ligatures (OFL-1.1, `assets/fonts/JetBrainsMono-OFL.txt`),
/// the releases' static files: the weights and the italic the type table
/// uses, whole, so data in any script the faces cover draws in them.
const FONTS: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNL-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNL-Italic.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMonoNL-SemiBold.ttf"),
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
            Icon::History,
            Icon::Trash,
            Icon::Chats,
            Icon::ArrowUp,
            Icon::ArrowDown,
            Icon::Copy,
            Icon::Table,
            Icon::View,
            Icon::Stack,
            Icon::Function,
            Icon::Sequence,
            Icon::Type,
            Icon::Overview,
            Icon::Chat,
            Icon::Edit,
            Icon::Retry,
            Icon::File,
        ];
        let paths: std::collections::BTreeSet<_> = all.iter().map(|icon| icon.path()).collect();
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
