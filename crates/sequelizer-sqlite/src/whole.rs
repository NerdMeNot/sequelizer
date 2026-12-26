//! A query read once more to take its rows out of the app: every value
//! whole, where a page holds long ones cut, a part at a time.

use std::ops::Range;

use crate::rows::only_select;
use crate::value::text;
use crate::{Result, Sqlite};

/// A part holds this many rows, or this much text.
const ROWS: usize = 2048;
const BYTES: usize = 1024 * 1024;

/// Some of a query's rows, every value as it is kept.
#[derive(Debug, Default)]
pub struct WholeRows {
    text: String,
    /// Where each value is in `text`, row after row; `None` is NULL.
    cells: Vec<Option<Range<usize>>>,
    width: usize,
}

impl WholeRows {
    fn new(width: usize) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.len().checked_div(self.width).unwrap_or(0)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    fn push(&mut self, value: Option<&str>) {
        self.cells.push(value.map(|value| {
            let start = self.text.len();
            self.text.push_str(value);
            start..self.text.len()
        }));
    }

    /// Each row's values in order; `None` is NULL.
    pub fn rows(&self) -> impl Iterator<Item = Vec<Option<&str>>> {
        self.cells.chunks(self.width.max(1)).map(|row| {
            row.iter()
                // A range is copied to be used.
                .map(|cell| self.text.get(cell.clone()?))
                .collect()
        })
    }
}

impl Sqlite {
    /// Reads `sql`'s rows again, whole, handing each part to `take`; how
    /// many there were. Only a query can be read so. Ends early, without
    /// an error, once `take` says it wants no more.
    pub fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64> {
        let mut statement = only_select(self.reading(), sql)?;
        let width = statement.column_count();
        let mut rows = statement.raw_query();
        let (mut total, mut spare) = (0_u64, String::new());
        let mut part = WholeRows::new(width);
        while let Some(row) = rows.next()? {
            for at in 0..width {
                part.push(text(row.get_ref(at)?, true, &mut spare));
            }
            total += 1;
            if (part.len() >= ROWS || part.text.len() >= BYTES)
                && !take(std::mem::replace(&mut part, WholeRows::new(width)))
            {
                return Ok(total);
            }
        }
        if !part.is_empty() {
            take(part);
        }
        Ok(total)
    }
}
