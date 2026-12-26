//! A query read once more to take its rows out of the app: every value
//! whole, where a page holds long ones cut, a part at a time.

use crate::line::Heard;
use crate::rows::only_select;
use crate::sql::body;
use crate::{MySql, Result, Row};

/// Some of a query's rows, every value as it is kept.
#[derive(Debug, Default)]
pub struct WholeRows(Vec<Row>);

impl WholeRows {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Each row's values in order; `None` is NULL.
    pub fn rows(&self) -> impl Iterator<Item = Vec<Option<&str>>> {
        self.0
            .iter()
            .map(|row| row.iter().map(Option::as_deref).collect())
    }
}

impl MySql {
    /// Reads `sql`'s rows again, whole, handing each part to `take`; how
    /// many there were. Only a query can be read so. Ends early, without
    /// an error, once `take` says it wants no more.
    pub fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64> {
        only_select(sql)?;
        let mut answer = self.reading().ask(body(sql), None)?;
        let (mut columns, mut total, mut spare) = (Vec::new(), 0, String::new());
        loop {
            match answer.next()? {
                Heard::Columns(said) => columns = said,
                Heard::Rows(lot) => {
                    let rows = lot
                        .rows()
                        .map(|row| crate::line::texts(&columns, row, &mut spare))
                        .collect::<Result<Vec<_>>>()?;
                    total += u64::try_from(rows.len()).unwrap_or(0);
                    if !take(WholeRows(rows)) {
                        return Ok(total);
                    }
                }
                Heard::Done(_) => return Ok(total),
                Heard::LetGo => return Err(crate::line::gone()),
            }
        }
    }
}
