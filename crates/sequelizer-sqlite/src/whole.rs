//! A query read once more to take its rows out of the app: every value
//! whole, where a page holds long ones cut, a part at a time.

use std::ops::Range;

use sequelizer_engine::result::ResultColumn;

use crate::here::give;
use crate::rows::only_select;
use crate::source::{Takes, Values};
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

/// Hands a query's rows on a part at a time as they arrive.
pub struct Parts<'t> {
    part: WholeRows,
    total: u64,
    spare: String,
    take: &'t mut dyn FnMut(WholeRows) -> bool,
}

impl std::fmt::Debug for Parts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parts")
            .field("total", &self.total)
            .finish_non_exhaustive()
    }
}

impl<'t> Parts<'t> {
    pub fn new(take: &'t mut dyn FnMut(WholeRows) -> bool) -> Self {
        Self {
            part: WholeRows::default(),
            total: 0,
            spare: String::new(),
            take,
        }
    }

    /// The last part, once the query's end was seen; how many rows there
    /// were.
    #[must_use]
    pub fn end(self) -> u64 {
        if !self.part.is_empty() {
            (self.take)(self.part);
        }
        self.total
    }
}

impl Takes for Parts<'_> {
    fn columns(&mut self, columns: Vec<ResultColumn>) {
        self.part = WholeRows::new(columns.len());
    }

    fn row(&mut self, values: &dyn Values) -> Result<bool> {
        for at in 0..self.part.width {
            self.part
                .push(text(values.value(at)?, true, &mut self.spare));
        }
        self.total += 1;
        if self.part.len() < ROWS && self.part.text.len() < BYTES {
            return Ok(true);
        }
        let next = WholeRows::new(self.part.width);
        Ok((self.take)(std::mem::replace(&mut self.part, next)))
    }
}

impl Sqlite {
    /// Reads `sql`'s rows again, whole, handing each part to `take`; how
    /// many there were. Only a query can be read so. Ends early, without
    /// an error, once `take` says it wants no more.
    pub fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64> {
        let connection = self.source.reading();
        let mut statement = only_select(connection, sql)?;
        let mut parts = Parts::new(take);
        give(connection, &mut statement, 0, &mut parts)?;
        Ok(parts.end())
    }
}
