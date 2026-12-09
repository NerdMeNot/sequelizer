//! What is selected in a result: a rectangle of cells between where the
//! selection began (the anchor) and where it is now (the head), or whole
//! rows. Spreadsheet conventions: a click picks a cell, shift extends,
//! arrows move, shift-arrows grow, ⇧Space takes the rows, ⌘A takes all.

use std::ops::RangeInclusive;

/// One cell, by row in the result and column index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    pub row: u64,
    pub column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    anchor: At,
    head: At,
    /// Every column of the rows, whatever the anchor's and head's columns.
    whole_rows: bool,
}

/// How far the result goes: rows known so far and its columns. Neither is
/// zero when there is anything to select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub rows: u64,
    pub columns: usize,
}

impl Selection {
    /// Just this cell.
    pub const fn at(cell: At) -> Self {
        Self {
            anchor: cell,
            head: cell,
            whole_rows: false,
        }
    }

    /// Every cell of the result as far as it is known.
    pub const fn all(bounds: Bounds) -> Self {
        Self {
            anchor: At { row: 0, column: 0 },
            head: At {
                row: bounds.rows.saturating_sub(1),
                column: bounds.columns.saturating_sub(1),
            },
            whole_rows: true,
        }
    }

    /// Every known row of one column (a click on its header).
    pub const fn column(column: usize, bounds: Bounds) -> Self {
        Self {
            anchor: At { row: 0, column },
            head: At {
                row: bounds.rows.saturating_sub(1),
                column,
            },
            whole_rows: false,
        }
    }

    /// From the same anchor to `cell` (shift-click, a drag).
    pub const fn extended_to(self, cell: At) -> Self {
        Self { head: cell, ..self }
    }

    /// The rows the selection touches, every column of them.
    pub const fn whole_rows(self) -> Self {
        Self {
            whole_rows: true,
            ..self
        }
    }

    /// The head moved by an arrow, the selection one cell there.
    pub fn moved(self, rows: i64, columns: i64, bounds: Bounds) -> Self {
        Self::at(step(self.head, rows, columns, bounds))
    }

    /// The head moved by a shift-arrow, the anchor kept.
    pub fn grown(self, rows: i64, columns: i64, bounds: Bounds) -> Self {
        Self {
            head: step(self.head, rows, columns, bounds),
            ..self
        }
    }

    /// The cell the keyboard moves from, drawn with a ring.
    pub const fn head(&self) -> At {
        self.head
    }

    pub fn rows(&self) -> RangeInclusive<u64> {
        self.anchor.row.min(self.head.row)..=self.anchor.row.max(self.head.row)
    }

    pub fn columns(&self, columns: usize) -> RangeInclusive<usize> {
        if self.whole_rows {
            0..=columns.saturating_sub(1)
        } else {
            self.anchor.column.min(self.head.column)..=self.anchor.column.max(self.head.column)
        }
    }

    pub fn contains(&self, cell: At, columns: usize) -> bool {
        self.rows().contains(&cell.row) && self.columns(columns).contains(&cell.column)
    }

    pub fn row_count(&self) -> u64 {
        let rows = self.rows();
        rows.end() - rows.start() + 1
    }

    /// One cell only: copy gives its value alone, with no line ending.
    pub fn is_one_cell(&self) -> bool {
        self.anchor == self.head && !self.whole_rows
    }
}

/// `cell` moved by whole rows and columns, kept inside `bounds`.
fn step(cell: At, rows: i64, columns: i64, bounds: Bounds) -> At {
    let last_row = bounds.rows.saturating_sub(1);
    let last_column = bounds.columns.saturating_sub(1);
    let row = if rows < 0 {
        cell.row.saturating_sub(rows.unsigned_abs())
    } else {
        cell.row.saturating_add(rows.unsigned_abs()).min(last_row)
    };
    let by = usize::try_from(columns.unsigned_abs()).unwrap_or(usize::MAX);
    let column = if columns < 0 {
        cell.column.saturating_sub(by)
    } else {
        cell.column.saturating_add(by).min(last_column)
    };
    At { row, column }
}

/// A value as one tab-separated field: quoted, with quotes doubled, when it
/// holds a tab, a line break or a quote, as spreadsheets read it.
pub fn field(value: &str) -> std::borrow::Cow<'_, str> {
    if value.contains(['\t', '\n', '\r', '"']) {
        std::borrow::Cow::Owned(format!("\"{}\"", value.replace('"', "\"\"")))
    } else {
        std::borrow::Cow::Borrowed(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: Bounds = Bounds {
        rows: 100,
        columns: 5,
    };

    const fn at(row: u64, column: usize) -> At {
        At { row, column }
    }

    #[test]
    fn shift_click_spans_a_rectangle_either_way() {
        let s = Selection::at(at(10, 3)).extended_to(at(4, 1));
        assert_eq!(s.rows(), 4..=10);
        assert_eq!(s.columns(5), 1..=3);
        assert!(s.contains(at(7, 2), 5));
        assert!(!s.contains(at(7, 4), 5));
        assert_eq!(s.row_count(), 7);
    }

    #[test]
    fn whole_rows_take_every_column() {
        let s = Selection::at(at(2, 3)).whole_rows();
        assert_eq!(s.columns(5), 0..=4);
        assert!(!s.is_one_cell());
    }

    #[test]
    fn arrows_stop_at_the_edges() {
        let s = Selection::at(at(0, 0)).moved(-1, -1, B);
        assert_eq!(s.head(), at(0, 0));
        let s = Selection::at(at(99, 4)).moved(1, 1, B);
        assert_eq!(s.head(), at(99, 4));
        let s = Selection::at(at(5, 2)).moved(20, -1, B);
        assert_eq!(s.head(), at(25, 1));
        assert!(s.is_one_cell());
    }

    #[test]
    fn shift_arrows_keep_the_anchor() {
        let s = Selection::at(at(5, 2)).grown(2, 1, B).grown(1, 0, B);
        assert_eq!(s.rows(), 5..=8);
        assert_eq!(s.columns(5), 2..=3);
    }

    #[test]
    fn all_covers_what_is_known() {
        let s = Selection::all(B);
        assert_eq!(s.rows(), 0..=99);
        assert_eq!(s.columns(5), 0..=4);
    }

    #[test]
    fn fields_with_tabs_lines_or_quotes_are_quoted() {
        assert_eq!(field("plain"), "plain");
        assert_eq!(field("a\tb"), "\"a\tb\"");
        assert_eq!(field("two\nlines"), "\"two\nlines\"");
        assert_eq!(field(r#"say "hi""#), r#""say ""hi""""#);
    }
}
