//! Readings of a server's statement totals, kept for Admin's Health so it
//! can tell what happened over a day, a week or a month. A reading holds
//! each statement's id, calls and time, never its text. `server` is the
//! server and database it was read from (`host:port/database`).

use rusqlite::{OptionalExtension, params};
use sequelizer_engine::health::{Counter, Reading};

use crate::{Result, Store, stored, unsigned};

impl Store {
    /// When each reading of `server` was taken, oldest first.
    pub fn health_readings(&self, server: &str) -> Result<Vec<i64>> {
        let mut statement = self
            .db
            .prepare("SELECT taken FROM health_reading WHERE server = ?1 ORDER BY taken")?;
        let taken = statement
            .query_map([server], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        Ok(taken)
    }

    /// The reading of `server` taken at `taken`, if it is kept.
    pub fn health_reading(&self, server: &str, taken: i64) -> Result<Option<Reading>> {
        let head = self
            .db
            .query_row(
                "SELECT reset, calls, total_ms, count, hidden_calls, hidden_ms, hidden_count
                 FROM health_reading WHERE server = ?1 AND taken = ?2",
                params![server, taken],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        Counter {
                            calls: unsigned(row.get(1)?),
                            total_ms: row.get(2)?,
                            count: unsigned(row.get(3)?),
                        },
                        Counter {
                            calls: unsigned(row.get(4)?),
                            total_ms: row.get(5)?,
                            count: unsigned(row.get(6)?),
                        },
                    ))
                },
            )
            .optional()?;
        let Some((reset, all, hidden)) = head else {
            return Ok(None);
        };
        let mut statement = self.db.prepare(
            "SELECT id, calls, total_ms FROM health_statement WHERE server = ?1 AND taken = ?2",
        )?;
        let statements = statement
            .query_map(params![server, taken], |row| {
                Ok((row.get(0)?, unsigned(row.get(1)?), row.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(Reading {
            taken,
            reset,
            all,
            hidden,
            statements,
        }))
    }

    /// Keeps `reading` of `server` and forgets those taken at `stale`, in
    /// one transaction.
    pub fn keep_health_reading(
        &mut self,
        server: &str,
        reading: &Reading,
        stale: &[i64],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.prepare(
            "INSERT OR REPLACE INTO health_reading
               (server, taken, reset, calls, total_ms, count, hidden_calls, hidden_ms, hidden_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            server,
            reading.taken,
            reading.reset,
            stored(reading.all.calls),
            reading.all.total_ms,
            stored(reading.all.count),
            stored(reading.hidden.calls),
            reading.hidden.total_ms,
            stored(reading.hidden.count),
        ])?;
        {
            let mut each = tx.prepare(
                "INSERT OR REPLACE INTO health_statement (server, taken, id, calls, total_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for &(id, calls, total_ms) in &reading.statements {
                each.execute(params![server, reading.taken, id, stored(calls), total_ms])?;
            }
            let mut forget =
                tx.prepare("DELETE FROM health_reading WHERE server = ?1 AND taken = ?2")?;
            for taken in stale {
                forget.execute(params![server, taken])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
