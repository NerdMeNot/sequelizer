//! The type: every face, size, line height and weight the app draws text
//! in. Views name these through [`Type`]; nothing else names a raw size,
//! weight or family (`tests::no_raw_type` holds the views to that).
//!
//! Each size has one job, so a size says what a thing is wherever it is
//! drawn: a page's name is `heading` on every page, a card's is `title`,
//! what is read is `body`, what is pressed is `small`, what is said beside
//! it is `caption`, and only a number that is the answer is a `figure`.
//! Neighbouring sizes are a pixel or two apart and weight does the rest:
//! nothing on a page is more than half as large again as its words.
//!
//! The interface is `Inter`; code and data are `JetBrains Mono NL`
//! (both bundled, `assets.rs`). The NL cut has no ligatures, so `!=`, `>=`
//! and `->` show exactly what was typed. A variable font loaded from memory
//! answers every weight with its default, so each weight used is its own
//! static file: the release's own, whole, so data in any script the faces
//! cover draws in them.

use gpui::{FontFeatures, FontWeight, Styled, px};

/// The interface's face. Set on each window's root ([`Type::ui`]); what is
/// drawn inside inherits it.
pub const UI: &str = "Inter";
/// Code and data.
pub const MONO: &str = "JetBrains Mono NL";

// ── Sizes, px ──

/// Rail labels and key chips.
pub const MICRO: f32 = 10.;
/// Uppercase headings, the status bar, a row's second line.
pub const CAPTION: f32 = 11.;
/// Buttons, tabs, fields' notes, the toolbar.
pub const SMALL: f32 = 12.;
/// Names in lists, a form's text: the window's body.
pub const BODY: f32 = 13.;
/// A card's, a section's or a dialog's title: a step over the words in it.
pub const TITLE: f32 = 14.;
/// A page's name over it, the same on every page: a table's, a
/// question's, the database's, Settings'.
pub const HEADING: f32 = 17.;
/// A number that is the answer: rows, sessions, a chart's total. Never
/// words.
pub const FIGURE: f32 = 20.;
/// An empty page that asks one thing.
pub const GREETING: f32 = 22.;
/// The SQL editor's text: the same size as data, so a value reads the
/// same in the statement and in its result (the `UXComponents` board: "Data and SQL 12").
pub const CODE: f32 = 12.;
/// Result cells, typed values in forms and lists.
pub const DATA: f32 = 12.;

// ── Line heights, px ──

/// One line of `MICRO` or `CAPTION`.
pub const LH_TIGHT: f32 = 14.;
/// One line of `SMALL`.
pub const LH_SMALL: f32 = 16.;
/// One line of `BODY`: the window's line.
pub const LH: f32 = 18.;
pub const LH_TITLE: f32 = 20.;
pub const LH_HEADING: f32 = 24.;
/// One line of `BODY` in something to read rather than scan: an answer,
/// a table's description. Room between lines so a paragraph reads easily.
pub const LH_PROSE: f32 = 20.;
pub const LH_FIGURE: f32 = 26.;
pub const LH_GREETING: f32 = 28.;
/// The editor's line: room between lines of code to find the cursor.
pub const LH_CODE: f32 = 21.;
/// A result row's height, its line centred in it: the boards' comfortable
/// density (compact, 22, comes with the density setting).
pub const ROW_DATA: f32 = 28.;

// ── Weights ── Inter is bundled as Regular, Medium and SemiBold; JetBrains
// Mono NL as Regular, Italic and SemiBold.

pub const REGULAR: FontWeight = FontWeight(400.);
/// Buttons, tabs, column heads in the interface.
pub const MEDIUM: FontWeight = FontWeight(500.);
/// Names, the active tab, headings, result column heads.
pub const SEMIBOLD: FontWeight = FontWeight(600.);

/// Figures all one width, so a count or a time that changes does not
/// shift what follows it.
pub fn tabular_figures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// The type scale on any element: `div().small().medium()`.
pub trait Type: Styled + Sized {
    fn micro(self) -> Self {
        self.text_size(px(MICRO)).line_height(px(LH_TIGHT))
    }
    fn caption(self) -> Self {
        self.text_size(px(CAPTION)).line_height(px(LH_TIGHT))
    }
    fn small(self) -> Self {
        self.text_size(px(SMALL)).line_height(px(LH_SMALL))
    }
    fn body(self) -> Self {
        self.text_size(px(BODY)).line_height(px(LH))
    }
    /// `BODY` set for reading: the same size, more room between lines.
    fn prose(self) -> Self {
        self.text_size(px(BODY)).line_height(px(LH_PROSE))
    }
    fn title(self) -> Self {
        self.text_size(px(TITLE))
            .line_height(px(LH_TITLE))
            .font_weight(SEMIBOLD)
    }
    /// A page's name over it.
    fn heading(self) -> Self {
        self.text_size(px(HEADING))
            .line_height(px(LH_HEADING))
            .font_weight(SEMIBOLD)
    }
    /// A number that is the answer, in figures of one width.
    fn figure(self) -> Self {
        self.text_size(px(FIGURE))
            .line_height(px(LH_FIGURE))
            .font_weight(SEMIBOLD)
            .tabular()
    }
    /// Over an empty page that asks one thing.
    fn greeting(self) -> Self {
        self.text_size(px(GREETING))
            .line_height(px(LH_GREETING))
            .font_weight(SEMIBOLD)
    }
    /// The interface's face, on a window's root and on what is drawn
    /// outside it (tooltips).
    fn ui(self) -> Self {
        self.font_family(UI)
    }
    /// Code and values in `JetBrains Mono NL`, a size under the text around it
    /// so the two read as one line.
    fn mono(self) -> Self {
        self.font_family(MONO).text_size(px(DATA))
    }
    /// Text on a drawing seen from nearer or further: `size` is one of the
    /// sizes above times how near it is.
    fn scaled(self, size: f32) -> Self {
        self.text_size(px(size)).line_height(px(size * 1.4))
    }
    fn medium(self) -> Self {
        self.font_weight(MEDIUM)
    }
    fn semibold(self) -> Self {
        self.font_weight(SEMIBOLD)
    }
    /// Figures one width: counts, times, positions.
    fn tabular(self) -> Self {
        let mut this = self;
        this.text_style().font_features = Some(tabular_figures());
        this
    }
}

impl<T: Styled> Type for T {}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Views take their type from this table: no raw size, weight or
    /// family outside `theme/`.
    #[test]
    fn no_raw_type() {
        let banned = [
            "text_size(px(",
            ".text_xs()",
            ".text_sm()",
            ".text_base()",
            ".text_lg()",
            ".text_xl()",
            "FontWeight::",
            "font_family(\"",
            "FontWeight(",
        ];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if !path.ends_with("theme") {
                        dirs.push(path);
                    }
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                for (number, line) in text.lines().enumerate() {
                    for pattern in banned {
                        // A size built from the table is fine: `px(ty::…)`.
                        if line.contains(pattern) && !line.contains("ty::") {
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
        }
        assert!(found.is_empty(), "raw type:\n{}", found.join("\n"));
    }
}
