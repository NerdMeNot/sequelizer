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

/// The height of a button, a field, a switch or an icon button, so any of
/// them side by side line up; and the small kind in lists and bars.
pub const CONTROL: f32 = 28.;
pub const CONTROL_SMALL: f32 = 22.;
/// A square icon button.
pub const ICON_BUTTON: f32 = 28.;

/// Icons are drawn on a 16 px grid; the rail's are larger.
pub const ICON: f32 = 16.;
pub const ICON_SMALL: f32 = 12.;
pub const ICON_RAIL: f32 = 20.;

/// Corners: chips and what lies inside a control; controls; cards and
/// panels. Tight, and a thing inside another is never rounder than it.
/// Only dots, progress bars and avatars are round.
pub const RADIUS_SMALL: f32 = 2.;
pub const RADIUS: f32 = 4.;
pub const RADIUS_LARGE: f32 = 6.;

/// The room between things: half steps inside a control, the 4 px steps
/// outside it, `PAGE` at a page's sides. What belongs together is closer
/// than what doesn't, so each step out is a larger one
/// (`tests::no_odd_room` holds the views to these).
pub const HAIR: f32 = 2.;
pub const TIGHT: f32 = 6.;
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// The number in `(px(…))` where a line calls `method` with a bare one.
    fn bare<'a>(line: &'a str, method: &str) -> Option<&'a str> {
        let (_, rest) = line.split_once(method)?;
        let (number, _) = rest.split_once("))")?;
        number
            .starts_with(|c: char| c.is_ascii_digit())
            .then_some(number)
    }

    /// Views take the room between things, and their corners, from this
    /// table: no measures of their own to drift from the page around them.
    /// A pixel to line something up, and the wide margins that place a page
    /// in its window, are theirs.
    #[test]
    fn no_odd_room() {
        let kinds = ["gap", "p", "px", "py", "pt", "pb", "pl", "pr"];
        let spaces = kinds.map(|kind| format!(".{kind}(px("));
        let corners = ["", "_t", "_b", "_l", "_r"].map(|side| format!(".rounded{side}(px("));
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (number, line) in text.lines().enumerate() {
                    let odd_room = spaces.iter().any(|method| {
                        bare(line, method)
                            .and_then(|n| n.parse::<f32>().ok())
                            .is_some_and(|n| n > 1. && n < 72.)
                    });
                    let odd_corner = corners.iter().any(|m| bare(line, m).is_some());
                    if odd_room || odd_corner {
                        found.push(format!(
                            "{}:{}: {}",
                            path.strip_prefix(&root).unwrap().display(),
                            number + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
        assert!(found.is_empty(), "odd room:\n{}", found.join("\n"));
    }
}
