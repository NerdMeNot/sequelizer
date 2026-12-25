//! A query read once more to take its rows out of the app: every value
//! whole, where a page holds long ones cut, a batch at a time.

use duckdb::arrow::array::{Array, StringArray};

use crate::rows::{as_text, described};
use crate::{Error, Lake, Result};

/// Some of a query's rows, every value as `DuckDB` writes it. They stay
/// in the columns they came in: nothing is copied out a cell at a time.
#[derive(Debug)]
pub struct WholeRows {
    columns: Vec<StringArray>,
    len: usize,
}

impl WholeRows {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Each row's values in order; `None` is NULL.
    pub fn rows(&self) -> impl Iterator<Item = Vec<Option<&str>>> {
        (0..self.len).map(|row| {
            self.columns
                .iter()
                .map(|column| column.is_valid(row).then(|| column.value(row)))
                .collect()
        })
    }
}

impl Lake {
    /// Reads `sql`'s rows again, whole, handing each part to `take`; how
    /// many there were. Only a query can be read so. Ends early, without
    /// an error, once `take` says it wants no more.
    ///
    /// Inside the person's own transaction it sees what they have changed
    /// there, so their open rows must be paused first.
    pub fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64> {
        let connection = self.reading();
        crate::ai::only_select(connection, sql)?;
        let columns = described(connection, sql)?.len();
        let mut statement = connection.prepare(&as_text(sql, columns, None)?)?;
        drop(statement.stream_arrow([])?);
        let mut total = 0_u64;
        while let Some(batch) = statement.step()? {
            let part = WholeRows {
                len: batch.len(),
                columns: batch
                    .columns()
                    .iter()
                    .map(|column| {
                        column
                            .as_any()
                            .downcast_ref::<StringArray>()
                            // A pointer to the batch's own memory.
                            .cloned()
                            .ok_or_else(|| Error::Unexpected("a value that isn't text".into()))
                    })
                    .collect::<Result<_>>()?,
            };
            total = total.saturating_add(u64::try_from(part.len()).unwrap_or(u64::MAX));
            if !part.is_empty() && !take(part) {
                break;
            }
        }
        Ok(total)
    }
}
