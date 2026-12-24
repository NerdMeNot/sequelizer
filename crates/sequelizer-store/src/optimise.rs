//! What a person decided about Optimise's findings on one server: those
//! set aside, with why, and the changes made, with what was expected of
//! each. How a change turned out is worked out from Health's readings of
//! the query it was for.

use rusqlite::params;
use sequelizer_engine::optimise::Made;

use crate::{Result, Store};

/// A finding set aside: it stays so until the numbers change a lot.
#[derive(Debug, Clone, PartialEq)]
pub struct Aside {
    pub key: Box<str>,
    pub title: Box<str>,
    /// Why, in the person's words; empty when they gave none.
    pub said: Box<str>,
    /// What it would have given back a day, in milliseconds.
    pub saves_ms: f64,
    pub at: i64,
}

impl Store {
    /// What was set aside on `server`, newest first.
    pub fn set_aside(&self, server: &str) -> Result<Vec<Aside>> {
        let mut statement = self.db.prepare(
            "SELECT key, title, said, saves, at FROM optimise_aside
             WHERE server = ?1 ORDER BY at DESC, key",
        )?;
        let rows = statement.query_map([server], |row| {
            Ok(Aside {
                key: row.get(0)?,
                title: row.get(1)?,
                said: row.get(2)?,
                saves_ms: row.get(3)?,
                at: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Sets a finding aside, or says why anew.
    pub fn put_aside(&mut self, server: &str, aside: &Aside) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO optimise_aside (server, key, title, said, saves, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                server,
                &*aside.key,
                &*aside.title,
                &*aside.said,
                aside.saves_ms,
                aside.at
            ],
        )?;
        Ok(())
    }

    /// Brings a finding back among those to do.
    pub fn bring_back(&mut self, server: &str, key: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM optimise_aside WHERE server = ?1 AND key = ?2",
            [server, key],
        )?;
        Ok(())
    }

    /// The changes made on `server`, newest first.
    pub fn changes_made(&self, server: &str) -> Result<Vec<Made>> {
        let mut statement = self.db.prepare(
            "SELECT key, title, at, query, before_ms, expected_ms, calls_a_day, undo
             FROM optimise_made WHERE server = ?1 ORDER BY at DESC, id DESC LIMIT 100",
        )?;
        let rows = statement.query_map([server], |row| {
            Ok(Made {
                key: row.get(0)?,
                title: row.get(1)?,
                at: row.get(2)?,
                query: row.get(3)?,
                before_ms: row.get(4)?,
                expected_ms: row.get(5)?,
                calls_a_day: row.get(6)?,
                undo: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn note_change_made(&mut self, server: &str, made: &Made) -> Result<()> {
        self.db.execute(
            "INSERT INTO optimise_made
               (server, key, title, at, query, before_ms, expected_ms, calls_a_day, undo)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                server,
                &*made.key,
                &*made.title,
                made.at,
                made.query,
                made.before_ms,
                made.expected_ms,
                made.calls_a_day,
                made.undo.as_deref()
            ],
        )?;
        Ok(())
    }

    /// Every reading of statement `id` on `server`, oldest first: when,
    /// its calls and its total milliseconds since the server's reset.
    pub fn statement_readings(&self, server: &str, id: i64) -> Result<Vec<(i64, u64, f64)>> {
        let mut statement = self.db.prepare(
            "SELECT taken, calls, total_ms FROM health_statement
             WHERE server = ?1 AND id = ?2 ORDER BY taken",
        )?;
        let rows = statement.query_map(params![server, id], |row| {
            Ok((row.get(0)?, crate::unsigned(row.get(1)?), row.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::health::{Counter, Reading};

    use super::*;

    const HERE: &str = "app@h:5432/orders";

    #[test]
    fn what_is_set_aside_comes_back_when_asked() {
        let mut store = Store::open_in_memory().unwrap();
        let aside = Aside {
            key: "vacuum:sales.payments".into(),
            title: "Vacuum payments".into(),
            said: "It is emptied every night.".into(),
            saves_ms: 0.,
            at: 5,
        };
        store.put_aside(HERE, &aside).unwrap();
        store.put_aside(HERE, &aside).unwrap();
        assert_eq!(store.set_aside(HERE).unwrap(), [aside]);
        assert_eq!(store.set_aside("elsewhere").unwrap(), []);
        store.bring_back(HERE, "vacuum:sales.payments").unwrap();
        assert_eq!(store.set_aside(HERE).unwrap(), []);
    }

    #[test]
    fn a_change_keeps_what_was_expected_and_its_query_is_followed() {
        let mut store = Store::open_in_memory().unwrap();
        let made = Made {
            key: "index:sales.orders:customer_id".into(),
            title: "Index orders by customer".into(),
            at: 100,
            query: Some(-7),
            before_ms: 31.,
            expected_ms: 0.4,
            calls_a_day: 91_204.,
            undo: Some("DROP INDEX CONCURRENTLY sales.i;".into()),
        };
        store.note_change_made(HERE, &made).unwrap();
        assert_eq!(store.changes_made(HERE).unwrap(), [made]);
        for (taken, calls) in [(20, 2_u64), (10, 1)] {
            let reading = Reading {
                taken,
                reset: None,
                all: Counter::default(),
                hidden: Counter::default(),
                statements: vec![(-7, calls, 31.), (8, 9, 9.)],
            };
            store.keep_health_reading(HERE, &reading, &[]).unwrap();
        }
        assert_eq!(
            store.statement_readings(HERE, -7).unwrap(),
            [(10, 1, 31.), (20, 2, 31.)]
        );
    }
}
