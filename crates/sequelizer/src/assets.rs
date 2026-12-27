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
use sequelizer_engine::Engine;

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
    icon!("gear-six.svg"),
    icon!("folder-simple.svg"),
    icon!("magnifying-glass.svg"),
    icon!("close.svg"),
    icon!("plus.svg"),
    icon!("chevron-down.svg"),
    icon!("chevron-left.svg"),
    icon!("chevron-right.svg"),
    icon!("play.svg"),
    icon!("stop.svg"),
    icon!("check.svg"),
    icon!("alert.svg"),
    icon!("bookmark.svg"),
    icon!("scales.svg"),
    icon!("sparkle.svg"),
    icon!("history.svg"),
    icon!("trash.svg"),
    icon!("arrow-up.svg"),
    icon!("arrow-down.svg"),
    icon!("copy.svg"),
    icon!("tree-structure.svg"),
    icon!("arrow-square-out.svg"),
    icon!("download-simple.svg"),
    icon!("table.svg"),
    icon!("question.svg"),
    icon!("star.svg"),
    icon!("chart-line.svg"),
    icon!("chart-line-up.svg"),
    icon!("flag.svg"),
    icon!("chart-bar-horizontal.svg"),
    icon!("chart-pie-slice.svg"),
    icon!("grid-nine.svg"),
    icon!("grid-four.svg"),
    icon!("chart-scatter.svg"),
    icon!("funnel.svg"),
    icon!("eye.svg"),
    icon!("pulse.svg"),
    icon!("cpu.svg"),
    icon!("key.svg"),
    icon!("lock-simple.svg"),
    icon!("stack.svg"),
    icon!("function.svg"),
    icon!("list-numbers.svg"),
    icon!("brackets-curly.svg"),
    icon!("squares-four.svg"),
    icon!("chat-circle-text.svg"),
    icon!("pencil-simple.svg"),
    icon!("arrow-clockwise.svg"),
    icon!("arrow-u-up-left.svg"),
    icon!("file.svg"),
    icon!("chart-bar.svg"),
    icon!("at.svg"),
    icon!("hash.svg"),
    icon!("text-aa.svg"),
    icon!("calendar-blank.svg"),
    icon!("dots-three.svg"),
    icon!("dots-six-vertical.svg"),
    icon!("text-h.svg"),
    icon!("text-t.svg"),
    icon!("gauge.svg"),
    icon!("flask.svg"),
];

/// Sequelizer's own mark, the striped swift: with its bars, and solid for
/// sizes at which they would run together.
const MARK: &[(&str, &str)] = &[icon!("sequelizer.svg"), icon!("sequelizer-small.svg")];

/// The mark's path for a height of `size` points.
pub fn mark(size: f32) -> &'static str {
    const BARS_FROM: f32 = 40.;
    if size < BARS_FROM {
        "icons/sequelizer-small.svg"
    } else {
        "icons/sequelizer.svg"
    }
}

/// The engines' own logos, kept apart from the icons: they are not
/// Phosphor's and no [`Icon`] names them (see [`engine_logo`]).
const ENGINES: &[(&str, &str)] = &[
    icon!("engine-postgres.svg"),
    icon!("engine-ducklake.svg"),
    icon!("engine-duckdb.svg"),
    icon!("engine-sqlite.svg"),
    icon!("engine-libsql.svg"),
    icon!("engine-mariadb.svg"),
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
    ChevronRight,
    Play,
    Stop,
    Check,
    Alert,
    Bookmark,
    Scales,
    Sparkle,
    /// The settings.
    /// The rail's History: statements run before.
    History,
    /// Delete one thing from a list.
    Trash,
    /// Send: the assistant's question goes.
    ArrowUp,
    ArrowDown,
    /// Copy what it sits beside.
    Copy,
    /// A statement\'s plan, step by step.
    Steps,
    /// Rows taken out of the app.
    Out,
    Download,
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
    Question,
    Star,
    Line,
    Trend,
    Flag,
    BarsAcross,
    Slice,
    Cells,
    /// A pivot table.
    Crossing,
    Scatter,
    Funnel,
    /// Hold here to move it.
    Grip,
    Heading,
    Text,
    /// Optimise, and trying one of its changes.
    Gauge,
    Flask,
    /// Monitor, and a session on the server.
    Pulse,
    Chip,
    /// Kept from this login.
    Key,
    Lock,
    Edit,
    Retry,
    /// Back to where the person came from.
    Back,
    /// A file chosen and copied into Sequelizer.
    File,
    /// An answer drawn: a figure, a breakdown or a series.
    Bars,
    /// Something added to a question.
    At,
    Hash,
    Letters,
    Calendar,
    /// What else can be done with this.
    More,
    Gear,
    Search,
    /// A schema: what holds a database's objects.
    Folder,
}

impl Icon {
    pub const fn path(self) -> &'static str {
        match self {
            Self::Database => "icons/database.svg",
            Self::Folder => "icons/folder-simple.svg",
            Self::Code => "icons/code.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
            Self::Sidebar => "icons/sidebar.svg",
            Self::Close => "icons/close.svg",
            Self::Plus => "icons/plus.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Play => "icons/play.svg",
            Self::Stop => "icons/stop.svg",
            Self::Check => "icons/check.svg",
            Self::Alert => "icons/alert.svg",
            Self::Bookmark => "icons/bookmark.svg",
            Self::Scales => "icons/scales.svg",
            Self::Sparkle => "icons/sparkle.svg",
            Self::History => "icons/history.svg",
            Self::Trash => "icons/trash.svg",
            Self::ArrowUp => "icons/arrow-up.svg",
            Self::ArrowDown => "icons/arrow-down.svg",
            Self::Copy => "icons/copy.svg",
            Self::Steps => "icons/tree-structure.svg",
            Self::Out => "icons/arrow-square-out.svg",
            Self::Download => "icons/download-simple.svg",
            Self::Table => "icons/table.svg",
            Self::View => "icons/eye.svg",
            Self::Stack => "icons/stack.svg",
            Self::Function => "icons/function.svg",
            Self::Sequence => "icons/list-numbers.svg",
            Self::Type => "icons/brackets-curly.svg",
            Self::Overview => "icons/squares-four.svg",
            Self::Chat => "icons/chat-circle-text.svg",
            Self::Question => "icons/question.svg",
            Self::Star => "icons/star.svg",
            Self::Line => "icons/chart-line.svg",
            Self::Trend => "icons/chart-line-up.svg",
            Self::Flag => "icons/flag.svg",
            Self::BarsAcross => "icons/chart-bar-horizontal.svg",
            Self::Slice => "icons/chart-pie-slice.svg",
            Self::Cells => "icons/grid-nine.svg",
            Self::Crossing => "icons/grid-four.svg",
            Self::Scatter => "icons/chart-scatter.svg",
            Self::Funnel => "icons/funnel.svg",
            Self::Grip => "icons/dots-six-vertical.svg",
            Self::Heading => "icons/text-h.svg",
            Self::Text => "icons/text-t.svg",
            Self::Gauge => "icons/gauge.svg",
            Self::Flask => "icons/flask.svg",
            Self::Pulse => "icons/pulse.svg",
            Self::Chip => "icons/cpu.svg",
            Self::Key => "icons/key.svg",
            Self::Lock => "icons/lock-simple.svg",
            Self::Edit => "icons/pencil-simple.svg",
            Self::Back => "icons/arrow-u-up-left.svg",
            Self::Retry => "icons/arrow-clockwise.svg",
            Self::File => "icons/file.svg",
            Self::Bars => "icons/chart-bar.svg",
            Self::At => "icons/at.svg",
            Self::Hash => "icons/hash.svg",
            Self::Letters => "icons/text-aa.svg",
            Self::Calendar => "icons/calendar-blank.svg",
            Self::More => "icons/dots-three.svg",
            Self::Gear => "icons/gear-six.svg",
            Self::Search => "icons/magnifying-glass.svg",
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
            .chain(ENGINES)
            .chain(MARK)
            .find(|(name, _)| *name == path)
            .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .chain(ENGINES)
            .chain(MARK)
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::new_static(name))
            .collect())
    }
}

/// An engine's own logo, by the path a view draws it with:
/// `engine-<url scheme>.svg` (see `assets/icons/Engines.txt`). People know a
/// database by its engine's logo (the person asked, 2026-12-22); these are
/// the one exception to Phosphor. An engine whose logo may not be used
/// without its owner's leave has none here, and gets the plain database.
pub fn engine_logo(engine: Engine) -> &'static str {
    ENGINES
        .iter()
        .map(|(name, _)| *name)
        .find(|name| {
            name.strip_prefix("icons/engine-")
                .and_then(|rest| rest.strip_suffix(".svg"))
                == Some(engine.url_scheme())
        })
        .unwrap_or(Icon::Database.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_loads_at_every_size() {
        for size in [16., 40., 64.] {
            let found = Assets.load(mark(size)).unwrap();
            assert!(found.is_some(), "{size}");
        }
    }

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
            Icon::ChevronRight,
            Icon::Play,
            Icon::Stop,
            Icon::Check,
            Icon::Alert,
            Icon::Bookmark,
            Icon::Scales,
            Icon::Sparkle,
            Icon::History,
            Icon::Trash,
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
            Icon::Question,
            Icon::Star,
            Icon::Line,
            Icon::Trend,
            Icon::Flag,
            Icon::BarsAcross,
            Icon::Slice,
            Icon::Cells,
            Icon::Crossing,
            Icon::Scatter,
            Icon::Funnel,
            Icon::Grip,
            Icon::Heading,
            Icon::Text,
            Icon::Gauge,
            Icon::Flask,
            Icon::Pulse,
            Icon::Chip,
            Icon::Key,
            Icon::Lock,
            Icon::Edit,
            Icon::Retry,
            Icon::Back,
            Icon::Steps,
            Icon::Out,
            Icon::Download,
            Icon::File,
            Icon::Bars,
            Icon::At,
            Icon::Hash,
            Icon::Letters,
            Icon::Calendar,
            Icon::More,
            Icon::Gear,
            Icon::Search,
            Icon::Folder,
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

    #[test]
    fn every_engine_has_a_mark() {
        for engine in Engine::ALL {
            let path = engine_logo(engine);
            let bytes = Assets.load(path).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap().trim_end();
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"), "{path}");
            // A mask, like the icons: drawn in white, coloured where used.
            assert!(svg.contains(r#"fill="white""#), "{path}");
            // Oracle's dolphin needs Oracle's written leave.
            let plain = path == Icon::Database.path();
            assert_eq!(plain, engine == Engine::MySql, "{path}");
        }
    }
}
