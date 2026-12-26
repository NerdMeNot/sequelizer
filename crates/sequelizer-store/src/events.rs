//! What happened on a day, as the team says it ("prices went up"), marked
//! on every chart over time of its database.

use rusqlite::params;

use crate::{Result, Scope, Store};

/// Something that happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub id: i64,
    /// Its first day, and its last: `2026-10-01`.
    pub from: Box<str>,
    pub last: Box<str>,
    pub words: Box<str>,
}

impl Store {
    /// A database's events, oldest first.
    pub fn events(&self, scope: Scope<'_>) -> Result<Vec<Event>> {
        let mut read = self.db.prepare(
            "SELECT id, starts, ends, words FROM event
             WHERE connection = ?1 AND database = ?2 ORDER BY starts, ends, id",
        )?;
        let events = read.query_map(params![scope.connection, scope.database], |row| {
            Ok(Event {
                id: row.get(0)?,
                from: row.get(1)?,
                last: row.get(2)?,
                words: row.get(3)?,
            })
        })?;
        Ok(events.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps `event`, in place of the one of its number; a new one where
    /// there is none.
    pub fn keep_event(&mut self, scope: Scope<'_>, event: &Event) -> Result<()> {
        let Event {
            id,
            from,
            last,
            words,
        } = event;
        let changed = self.db.execute(
            "UPDATE event SET starts = ?4, ends = ?5, words = ?6
             WHERE id = ?1 AND connection = ?2 AND database = ?3",
            params![id, scope.connection, scope.database, from, last, words],
        )?;
        if changed == 0 {
            self.db.execute(
                "INSERT INTO event (connection, database, starts, ends, words)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![scope.connection, scope.database, from, last, words],
            )?;
        }
        Ok(())
    }

    pub fn forget_event(&mut self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM event WHERE id = ?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_kept_changed_and_forgotten() {
        let mut store = Store::open_in_memory().unwrap();
        let here = Scope {
            connection: "group:1",
            database: "",
        };
        let event = |id, from: &str, words: &str| Event {
            id,
            from: from.into(),
            last: from.into(),
            words: words.into(),
        };
        store
            .keep_event(here, &event(0, "2026-10-04", "Outage"))
            .unwrap();
        store
            .keep_event(here, &event(0, "2026-10-01", "Prices up"))
            .unwrap();
        let kept = store.events(here).unwrap();
        let words: Vec<&str> = kept.iter().map(|event| &*event.words).collect();
        assert_eq!(words, ["Prices up", "Outage"]);
        let changed = event(kept[1].id, "2026-09-30", "Outage, one hour");
        store.keep_event(here, &changed).unwrap();
        assert_eq!(store.events(here).unwrap()[0], changed);
        store.forget_event(changed.id).unwrap();
        assert_eq!(store.events(here).unwrap().len(), 1);
        let there = Scope {
            connection: "group:2",
            ..here
        };
        assert_eq!(store.events(there).unwrap(), []);
    }
}
