//! The window's measures, on a 4 px grid: bars, controls, corners. Views
//! name these, so every bar and button of a kind is the same size.

/// The bars, top to bottom.
pub const TITLE_BAR: f32 = 40.;
pub const TABS: f32 = 36.;
/// The tabs under a page's name.
/// The bar over a table's rows.
pub const DATA_BAR: f32 = 46.;
pub const PAGE_TABS: f32 = 38.;
pub const TOOLBAR: f32 = 40.;
/// Under a query: Run and what else can be asked of it. Over its rows:
/// which result, how many and how long.
pub const RUN_BAR: f32 = 42.;
pub const RESULTS_BAR: f32 = 40.;
/// A row of a card's table (Structure, Indexes, Grants…), and its head.
pub const CARD_ROW: f32 = 36.;
pub const CARD_HEAD: f32 = 32.;
/// A row of a list of facts drawn straight on the page, and its head.
pub const FLAT_ROW: f32 = 34.;
/// A page's margin at the sides, its name and its tabs included.
pub const PAGE: f32 = 20.;
pub const STATUS: f32 = 26.;

/// The section rail, wide enough for the longest section's name on one
/// line, and the list beside it.
pub const RAIL: f32 = 76.;
pub const LIST: f32 = 260.;
/// A row of that list.
pub const LIST_ROW: f32 = 30.;

/// A button or field's height, and the small kind in lists and bars.
pub const CONTROL: f32 = 28.;
pub const CONTROL_SMALL: f32 = 22.;
/// A square icon button.
pub const ICON_BUTTON: f32 = 26.;

/// Icons are drawn on a 16 px grid; the rail's are larger.
pub const ICON: f32 = 16.;
pub const ICON_SMALL: f32 = 12.;
pub const ICON_RAIL: f32 = 20.;

/// Corners: chips, controls, cards.
pub const RADIUS_SMALL: f32 = 4.;
pub const RADIUS: f32 = 6.;
pub const RADIUS_LARGE: f32 = 10.;

/// The 4 px steps.
pub const S1: f32 = 4.;
pub const S2: f32 = 8.;
pub const S3: f32 = 12.;
pub const S4: f32 = 16.;
pub const S6: f32 = 24.;

/// A scroll bar's thumb: its thickness, the band along the edge that
/// takes the mouse, and its shortest length.
pub const SCROLL_THUMB: f32 = 6.;
pub const SCROLL_TRACK: f32 = 12.;
pub const SCROLL_THUMB_MIN: f32 = 28.;
