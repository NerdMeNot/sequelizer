//! A query read once more to take its rows out of the app: every value
//! whole, where the grid's pages hold long ones cut. Read in one go, in
//! parts of about the same size, inside a read-only transaction (or a
//! read-only savepoint of the person's own) that is rolled back after, so
//! nothing it does stays and nothing else runs in between.

use tokio::sync::mpsc;
use tokio_postgres::{SimpleQueryMessage, SimpleQueryRow};

use crate::{Error, Result, Server};

const CURSOR: &str = "sequelizer_whole";
const SAVEPOINT: &str = "sequelizer_whole_point";

/// Rows asked for first, before their size is known.
const FIRST_ROWS: u32 = 200;
/// Never more rows than this at once, however small.
const MOST_ROWS: u32 = 20_000;
/// About how much text a part comes to.
const PART_BYTES: usize = 2 * 1024 * 1024;

/// Some of a query's rows, every value as the server wrote it.
#[derive(Debug)]
pub struct WholeRows {
    rows: Vec<SimpleQueryRow>,
}

impl WholeRows {
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Each row's values in order; `None` is NULL.
    pub fn rows(&self) -> impl Iterator<Item = Vec<Option<&str>>> {
        self.rows
            .iter()
            .map(|row| (0..row.len()).map(|at| row.get(at)).collect())
    }

    fn bytes(&self) -> usize {
        self.rows
            .iter()
            .flat_map(|row| (0..row.len()).filter_map(|at| row.get(at)))
            .map(str::len)
            .sum()
    }
}

/// How many rows to ask for after `read` rows that came to `bytes`, having
/// asked for `asked`: about [`PART_BYTES`] worth, at most four times as
/// many as before.
fn next_count(asked: u32, read: usize, bytes: usize) -> u32 {
    let per_row = bytes.checked_div(read).unwrap_or(1).max(1);
    u32::try_from(PART_BYTES / per_row)
        .unwrap_or(u32::MAX)
        .clamp(1, asked.saturating_mul(4).min(MOST_ROWS))
}

impl Server {
    /// Reads `sql`'s rows again, whole, handing each part to `parts`; how
    /// many there were. Only a query can be read so: it is a cursor's one
    /// statement, and the server refuses anything it would write. Ends
    /// early, without an error, once nobody takes the parts.
    pub async fn read_whole<P: From<WholeRows> + Send>(
        &mut self,
        sql: &str,
        parts: &mpsc::Sender<P>,
    ) -> Result<u64> {
        // A result open in the grid holds a transaction of ours, which
        // this must not end either.
        let inside = self.in_transaction || self.has_open_rows();
        let (begin, end) = if inside {
            (
                format!("SAVEPOINT {SAVEPOINT}; SET LOCAL transaction_read_only = on"),
                format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}"),
            )
        } else {
            ("BEGIN READ ONLY".to_owned(), "ROLLBACK".to_owned())
        };
        self.client.batch_execute(&begin).await?;
        let read = self.read_parts(sql, parts).await;
        // Whatever happened, back to where the person was. A cancel meant
        // for the read can land on this instead; it is spent once it has.
        if self.client.batch_execute(&end).await.is_err() {
            self.client.batch_execute(&end).await?;
        }
        read
    }

    async fn read_parts<P: From<WholeRows> + Send>(
        &self,
        sql: &str,
        parts: &mpsc::Sender<P>,
    ) -> Result<u64> {
        let declare = format!("DECLARE {CURSOR} NO SCROLL CURSOR FOR {sql}");
        self.client.execute_typed(&declare, &[]).await?;
        let mut count = FIRST_ROWS;
        let mut total = 0_u64;
        loop {
            let fetch = format!("FETCH FORWARD {count} FROM {CURSOR}");
            let part = WholeRows {
                rows: self
                    .client
                    .simple_query(&fetch)
                    .await?
                    .into_iter()
                    .filter_map(|message| match message {
                        SimpleQueryMessage::Row(row) => Some(row),
                        _ => None,
                    })
                    .collect(),
            };
            let read = part.len();
            total += u64::try_from(read)
                .map_err(|_| Error::Unexpected("a part of too many rows".into()))?;
            let last = u32::try_from(read).is_ok_and(|read| read < count);
            count = next_count(count, read, part.bytes());
            if !part.is_empty() && parts.send(part.into()).await.is_err() {
                return Ok(total);
            }
            if last {
                return Ok(total);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FIRST_ROWS, MOST_ROWS, PART_BYTES, next_count};

    #[test]
    fn parts_grow_to_a_size_and_shrink_for_large_rows() {
        // Small rows: four times as many, up to the most.
        assert_eq!(next_count(FIRST_ROWS, 200, 200 * 40), 800);
        assert_eq!(next_count(MOST_ROWS, 20_000, 800_000), MOST_ROWS);
        // Rows of a megabyte: two at a time; larger than a part: one.
        assert_eq!(next_count(FIRST_ROWS, 200, 200 * 1024 * 1024), 2);
        assert_eq!(next_count(FIRST_ROWS, 1, PART_BYTES * 3), 1);
        assert_eq!(next_count(FIRST_ROWS, 0, 0), 800);
    }
}
