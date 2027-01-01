//! What a query gave, whichever engine ran it: pages of rows as text, the
//! columns they have, and how much one read may cost. Drivers fill these;
//! views read them and never a driver's own.

use std::time::Duration;

use crate::export::Kind;
use crate::filter::Family;

/// Stored text per cell, at most. Longer values are cut at a character
/// boundary and marked, so one huge JSON value cannot fill memory; the full
/// value is read on demand.
pub const CELL_LIMIT: usize = 4096;

/// Bytes kept of what a statement gave that may run only once: it can't
/// give them again. The rest is read, so it finishes, and counted.
pub const KEPT_ONCE: usize = 64 * 1024 * 1024;

/// Said of rows past [`KEPT_ONCE`], where `held` were kept.
#[must_use]
pub fn past_kept(held: u64) -> Box<str> {
    format!(
        "the statement ran once and gave more than is kept: its first {held} rows are here. \
         Give it fewer to return, or read them from the table"
    )
    .into()
}

/// What a result column's values are, for formats that tell them apart.
#[must_use]
pub fn kind(column: &ResultColumn) -> Kind {
    match Family::of(&column.type_name) {
        Family::Boolean => Kind::Bool,
        Family::Json => Kind::Json,
        _ if column.numeric => Kind::Number,
        _ => Kind::Text,
    }
}

/// A column of a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultColumn {
    pub name: Box<str>,
    /// As the engine names it (`int8`, `text`, an enum's own name).
    pub type_name: Box<str>,
    /// Numbers are right-aligned in the grid.
    pub numeric: bool,
    /// The table's column it is; `None` for a computed one.
    pub from: Option<Origin>,
}

/// What running a statement gave.
#[derive(Debug)]
pub enum Outcome {
    /// Rows, read a page at a time. The first page is already here.
    Rows(RowsOpen),
    /// No rows: how many the statement touched, when it says.
    Done { rows: Option<u64> },
}

/// A result being browsed.
#[derive(Debug)]
pub struct RowsOpen {
    pub columns: Box<[ResultColumn]>,
    /// The first rows, read together with the query.
    pub first: Page,
    /// The number of rows, once the end has been seen.
    pub len: Option<u64>,
}

/// Consecutive rows of a result, stored as one block of text with the end
/// of each cell, so a page of 50 columns is three allocations, not one per
/// cell.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    /// Row number of the first row, from 0.
    pub start: u64,
    columns: usize,
    text: String,
    /// End of each cell in `text`, row by row.
    ends: Vec<u32>,
    /// One bit per cell: NULL.
    nulls: Vec<u64>,
    /// One bit per cell: cut at [`CELL_LIMIT`].
    cut: Vec<u64>,
}

/// A cell of a [`Page`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell<'a> {
    Null,
    Text { text: &'a str, cut: bool },
}

impl Page {
    /// An empty page, to be filled with [`Self::push`].
    #[must_use]
    pub fn new(start: u64, columns: usize) -> Self {
        Self {
            start,
            columns,
            ..Self::default()
        }
    }

    /// A page from cell values, row by row; `None` is NULL. Values longer
    /// than [`CELL_LIMIT`] are cut, as when read from the server.
    pub fn from_cells<'a>(
        start: u64,
        columns: usize,
        cells: impl IntoIterator<Item = Option<&'a str>>,
    ) -> Result<Self, PageTooLarge> {
        let mut page = Self::new(start, columns);
        cells.into_iter().try_for_each(|cell| page.push(cell))?;
        Ok(page)
    }

    /// A page of cells from others: one cut there is cut here too.
    pub fn of_held<'a>(
        start: u64,
        columns: usize,
        cells: impl IntoIterator<Item = Cell<'a>>,
    ) -> Result<Self, PageTooLarge> {
        let mut page = Self::new(start, columns);
        for cell in cells {
            let index = page.ends.len();
            match cell {
                Cell::Null => page.push(None)?,
                Cell::Text { text, cut } => {
                    page.push(Some(text))?;
                    if cut {
                        set(&mut page.cut, index);
                    }
                }
            }
        }
        Ok(page.fitted())
    }

    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.ends.len().checked_div(self.columns).unwrap_or(0)
    }

    /// [`Self::rows`], to reckon with a result's row numbers.
    #[must_use]
    pub fn row_count(&self) -> u64 {
        u64::try_from(self.rows()).unwrap_or(u64::MAX)
    }

    /// Whole: the room it grew into and didn't use is given back.
    #[must_use]
    pub fn fitted(mut self) -> Self {
        self.text.shrink_to_fit();
        self.ends.shrink_to_fit();
        self.nulls.shrink_to_fit();
        self.cut.shrink_to_fit();
        self
    }

    /// Bytes this page holds, for keeping a cache within a budget.
    #[must_use]
    pub fn weight(&self) -> usize {
        self.text.capacity()
            + self.ends.capacity() * 4
            + (self.nulls.capacity() + self.cut.capacity()) * 8
    }

    /// The cell at `row` (within the page) and `column`, if both exist.
    #[must_use]
    pub fn cell(&self, row: usize, column: usize) -> Option<Cell<'_>> {
        if column >= self.columns {
            return None;
        }
        let index = row.checked_mul(self.columns)?.checked_add(column)?;
        let end = usize::try_from(*self.ends.get(index)?).ok()?;
        let start = match index.checked_sub(1) {
            Some(previous) => usize::try_from(*self.ends.get(previous)?).ok()?,
            None => 0,
        };
        if bit(&self.nulls, index) {
            return Some(Cell::Null);
        }
        Some(Cell::Text {
            text: self.text.get(start..end)?,
            cut: bit(&self.cut, index),
        })
    }

    /// The next cell, row by row; `None` is NULL.
    pub fn push(&mut self, value: Option<&str>) -> Result<(), PageTooLarge> {
        let index = self.ends.len();
        match value {
            None => set(&mut self.nulls, index),
            Some(text) if text.len() > CELL_LIMIT => {
                self.text.push_str(
                    text.get(..text.floor_char_boundary(CELL_LIMIT))
                        .unwrap_or_default(),
                );
                set(&mut self.cut, index);
            }
            Some(text) => self.text.push_str(text),
        }
        let end = u32::try_from(self.text.len()).map_err(|_| PageTooLarge)?;
        self.ends.push(end);
        Ok(())
    }
}

fn bit(bits: &[u64], index: usize) -> bool {
    bits.get(index / 64)
        .is_some_and(|word| word & (1 << (index % 64)) != 0)
}

fn set(bits: &mut Vec<u64>, index: usize) {
    let word = index / 64;
    if bits.len() <= word {
        bits.resize(word + 1, 0);
    }
    if let Some(w) = bits.get_mut(word) {
        *w |= 1 << (index % 64);
    }
}

/// More text than a page can count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a page of more than 4 GiB")]
pub struct PageTooLarge;

/// A result column's table and its place there, by the catalog's numbers.
pub type Origin = (u32, i16);

/// How much one AI read may cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub rows: u32,
    pub statement_timeout: Duration,
    pub lock_timeout: Duration,
}

impl Default for Limits {
    /// 1,000 rows, 30 s, 2 s waiting for a lock.
    fn default() -> Self {
        Self {
            rows: 1_000,
            statement_timeout: Duration::from_secs(30),
            lock_timeout: Duration::from_secs(2),
        }
    }
}

impl Limits {
    #[must_use]
    pub const fn with_rows(self, rows: u32) -> Self {
        Self { rows, ..self }
    }

    #[must_use]
    pub const fn with_statement_timeout(self, timeout: Duration) -> Self {
        Self {
            statement_timeout: timeout,
            ..self
        }
    }
}

/// What a read returned, as the server's text. At most [`Limits::rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rows {
    pub columns: Box<[Box<str>]>,
    pub rows: Vec<Box<[Option<Box<str>>]>>,
    /// The query had more rows than the limit; they were not fetched.
    pub more: bool,
    /// Personal columns the query selected, as `table.column`: left out of
    /// `columns` and `rows`, or kept with every value `<redacted>`.
    pub withheld: Box<[Box<str>]>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_keeps_nulls_empty_strings_and_cut_values_apart() {
        let mut page = Page::new(10, 2);
        let long = "é".repeat(CELL_LIMIT);
        for value in [Some("a"), None, Some(""), Some(long.as_str())] {
            page.push(value).unwrap();
        }
        assert_eq!(page.rows(), 2);
        assert_eq!(
            page.cell(0, 0),
            Some(Cell::Text {
                text: "a",
                cut: false
            })
        );
        assert_eq!(page.cell(0, 1), Some(Cell::Null));
        assert_eq!(
            page.cell(1, 0),
            Some(Cell::Text {
                text: "",
                cut: false
            })
        );
        let Some(Cell::Text { text, cut: true }) = page.cell(1, 1) else {
            panic!("the long value is cut");
        };
        assert!(text.len() <= CELL_LIMIT && text.chars().all(|c| c == 'é'));
        // Gathered into another page, it is still only the start of one.
        let cells = (0..2).filter_map(|column| page.cell(1, column));
        let held = Page::of_held(11, 2, cells).unwrap();
        assert_eq!(held.cell(0, 0), page.cell(1, 0));
        assert_eq!(held.cell(0, 1), page.cell(1, 1));
        assert_eq!(page.cell(2, 0), None);
        assert_eq!(page.cell(0, 2), None);
    }

    #[test]
    fn a_columns_kind_is_told_in_any_engines_words() {
        let kind_of = |type_name: &str, numeric| {
            kind(&ResultColumn {
                name: "a".into(),
                type_name: type_name.into(),
                numeric,
                from: None,
            })
        };
        assert_eq!(kind_of("bool", false), Kind::Bool);
        assert_eq!(kind_of("BOOLEAN", false), Kind::Bool);
        assert_eq!(kind_of("jsonb", false), Kind::Json);
        assert_eq!(kind_of("HUGEINT", true), Kind::Number);
        assert_eq!(kind_of("VARCHAR", false), Kind::Text);
    }
}
