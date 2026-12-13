//! What people (and the AI, with a person's say) have written about a
//! database and its tables: one text each, every version kept with who
//! changed it and how. A change the AI proposes waits here, one per
//! table, until a person keeps or undoes it. Only on this Mac, in
//! Sequelizer's own file; nothing here comes from or goes to a database.

use std::time::SystemTime;

use rusqlite::{OptionalExtension, params};
use sequelizer_context::Name;

use crate::{Result, Scope, Store, seconds, time};

/// Versions kept per text; older ones go as new ones come.
pub const KNOWLEDGE_VERSIONS: u32 = 100;

/// One version of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Knowledge {
    pub id: i64,
    pub text: Box<str>,
    /// The table's columns the text was written against
    /// (`sequelizer_context::knowledge::shape`); `None` for the database's
    /// own text, and for texts from before columns were kept.
    pub shape: Option<Box<str>>,
    /// The change came from the AI, kept by a person.
    pub by_ai: bool,
    /// One line on the change: "You edited", "You kept 2 changes from
    /// your note".
    pub what: Box<str>,
    pub at: SystemTime,
}

/// A new version, as written.
#[derive(Debug, Clone, Copy)]
pub struct Write<'a> {
    pub text: &'a str,
    pub shape: Option<&'a str>,
    pub by_ai: bool,
    pub what: &'a str,
    pub at: SystemTime,
}

/// A change the AI proposes, waiting for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The version it changes; `None` for a first draft.
    pub base: Option<i64>,
    /// The whole text as it would read with every change kept.
    pub text: Box<str>,
    /// Why: "From your note: …", "After the table changed".
    pub why: Box<str>,
    pub at: SystemTime,
}

/// The newest text about each table of a database (and the database's
/// own, with `table` `None`), for the assistant and the database's
/// Knowledge page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub table: Option<Name>,
    /// Empty when nothing is kept yet and only a proposal waits.
    pub text: Box<str>,
    pub shape: Option<Box<str>>,
    /// When the newest version was kept, if one was.
    pub at: Option<SystemTime>,
    /// A proposal waits for a person.
    pub waiting: bool,
}

/// The table's place in the store's rows: the database's own text sits
/// at schema `''`, table `''`.
fn keys(table: Option<&Name>) -> (&str, &str) {
    table.map_or(("", ""), |name| (&name.schema, &name.table))
}

fn name(schema: &str, table: &str) -> Option<Name> {
    (!schema.is_empty() || !table.is_empty()).then(|| Name::new(schema, table))
}

fn knowledge(r: &rusqlite::Row<'_>) -> rusqlite::Result<Knowledge> {
    Ok(Knowledge {
        id: r.get(0)?,
        text: r.get::<_, String>(1)?.into(),
        shape: r.get::<_, Option<String>>(2)?.map(Into::into),
        by_ai: r.get(3)?,
        what: r.get::<_, String>(4)?.into(),
        at: time(r.get(5)?),
    })
}

impl Store {
    /// The newest version of the text about `table` (`None`: the
    /// database's own), if one was ever kept.
    pub fn knowledge(&self, scope: Scope<'_>, table: Option<&Name>) -> Result<Option<Knowledge>> {
        let (schema, tbl) = keys(table);
        Ok(self
            .db
            .prepare(
                "SELECT id, text, shape, by_ai, what, at FROM knowledge
                 WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4
                 ORDER BY id DESC LIMIT 1",
            )?
            .query_row(
                params![scope.connection, scope.database, schema, tbl],
                knowledge,
            )
            .optional()?)
    }

    /// Every kept version of the text about `table`, newest first.
    pub fn knowledge_versions(
        &self,
        scope: Scope<'_>,
        table: Option<&Name>,
    ) -> Result<Vec<Knowledge>> {
        let (schema, tbl) = keys(table);
        let mut statement = self.db.prepare(
            "SELECT id, text, shape, by_ai, what, at FROM knowledge
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4
             ORDER BY id DESC",
        )?;
        let rows = statement.query_map(
            params![scope.connection, scope.database, schema, tbl],
            knowledge,
        )?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// The newest versions kept across the database, newest first, with
    /// the table each is about (`None`: the database's own; a schema's
    /// has an empty table name).
    pub fn knowledge_history(
        &self,
        scope: Scope<'_>,
        limit: u32,
    ) -> Result<Vec<(Option<Name>, Knowledge)>> {
        let mut statement = self.db.prepare(
            "SELECT schema, tbl, id, text, shape, by_ai, what, at FROM knowledge
             WHERE connection = ?1 AND database = ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database, limit], |r| {
            let table = name(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
            Ok((
                table,
                Knowledge {
                    id: r.get(2)?,
                    text: r.get::<_, String>(3)?.into(),
                    shape: r.get::<_, Option<String>>(4)?.map(Into::into),
                    by_ai: r.get(5)?,
                    what: r.get::<_, String>(6)?.into(),
                    at: time(r.get(7)?),
                },
            ))
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// How many versions of the text about `table` are kept.
    pub fn knowledge_version_count(&self, scope: Scope<'_>, table: Option<&Name>) -> Result<u32> {
        let (schema, tbl) = keys(table);
        Ok(self.db.query_row(
            "SELECT count(*) FROM knowledge
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4",
            params![scope.connection, scope.database, schema, tbl],
            |r| r.get(0),
        )?)
    }

    /// Keeps `write` as the newest version of the text about `table`,
    /// and lets go of any proposal for it: what was kept answers it.
    /// Returns the version's id.
    pub fn write_knowledge(
        &mut self,
        scope: Scope<'_>,
        table: Option<&Name>,
        write: Write<'_>,
    ) -> Result<i64> {
        let (schema, tbl) = keys(table);
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO knowledge (connection, database, schema, tbl, text, shape, by_ai, what, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                scope.connection,
                scope.database,
                schema,
                tbl,
                write.text,
                write.shape,
                write.by_ai,
                write.what,
                seconds(write.at)
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM knowledge WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4
             AND id NOT IN (SELECT id FROM knowledge
                 WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4
                 ORDER BY id DESC LIMIT ?5)",
            params![scope.connection, scope.database, schema, tbl, KNOWLEDGE_VERSIONS],
        )?;
        tx.execute(
            "DELETE FROM knowledge_proposal
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4",
            params![scope.connection, scope.database, schema, tbl],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Keeps `proposal` as the change waiting for a person on `table`'s
    /// text, in place of any earlier one.
    pub fn propose_knowledge(
        &self,
        scope: Scope<'_>,
        table: Option<&Name>,
        proposal: &Proposal,
    ) -> Result<()> {
        let (schema, tbl) = keys(table);
        self.db.execute(
            "INSERT OR REPLACE INTO knowledge_proposal (connection, database, schema, tbl, base, text, why, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                scope.connection,
                scope.database,
                schema,
                tbl,
                proposal.base,
                &*proposal.text,
                &*proposal.why,
                seconds(proposal.at)
            ],
        )?;
        Ok(())
    }

    /// The change waiting for a person on `table`'s text, if one is.
    pub fn knowledge_proposal(
        &self,
        scope: Scope<'_>,
        table: Option<&Name>,
    ) -> Result<Option<Proposal>> {
        let (schema, tbl) = keys(table);
        Ok(self
            .db
            .prepare(
                "SELECT base, text, why, at FROM knowledge_proposal
                 WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4",
            )?
            .query_row(
                params![scope.connection, scope.database, schema, tbl],
                |r| {
                    Ok(Proposal {
                        base: r.get(0)?,
                        text: r.get::<_, String>(1)?.into(),
                        why: r.get::<_, String>(2)?.into(),
                        at: time(r.get(3)?),
                    })
                },
            )
            .optional()?)
    }

    /// Every change waiting for a person on a table's text (not the
    /// database's or a schema's), in name order.
    pub fn all_proposals(&self, scope: Scope<'_>) -> Result<Vec<(Name, Proposal)>> {
        let mut statement = self.db.prepare(
            "SELECT schema, tbl, base, text, why, at FROM knowledge_proposal
             WHERE connection = ?1 AND database = ?2 AND tbl <> ''
             ORDER BY schema, tbl",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |r| {
            Ok((
                Name::new(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?),
                Proposal {
                    base: r.get(2)?,
                    text: r.get::<_, String>(3)?.into(),
                    why: r.get::<_, String>(4)?.into(),
                    at: time(r.get(5)?),
                },
            ))
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Lets go of the change waiting on `table`'s text, undone in full.
    pub fn drop_knowledge_proposal(&self, scope: Scope<'_>, table: Option<&Name>) -> Result<bool> {
        let (schema, tbl) = keys(table);
        let changed = self.db.execute(
            "DELETE FROM knowledge_proposal
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4",
            params![scope.connection, scope.database, schema, tbl],
        )?;
        Ok(changed > 0)
    }

    /// The newest text about every table of `scope` that has one or a
    /// proposal waiting, and the database's own: in name order, the
    /// database first. Texts emptied by a person are left out unless a
    /// proposal waits.
    pub fn all_knowledge(&self, scope: Scope<'_>) -> Result<Vec<Written>> {
        let mut statement = self.db.prepare(
            "WITH newest AS (
                 SELECT schema, tbl, max(id) AS id FROM knowledge
                 WHERE connection = ?1 AND database = ?2 GROUP BY schema, tbl),
             tables AS (
                 SELECT schema, tbl FROM newest
                 UNION
                 SELECT schema, tbl FROM knowledge_proposal WHERE connection = ?1 AND database = ?2)
             SELECT t.schema, t.tbl, coalesce(k.text, ''), k.shape, k.at, p.tbl IS NOT NULL
             FROM tables t
             LEFT JOIN newest n ON n.schema = t.schema AND n.tbl = t.tbl
             LEFT JOIN knowledge k ON k.id = n.id
             LEFT JOIN knowledge_proposal p
                 ON p.connection = ?1 AND p.database = ?2 AND p.schema = t.schema AND p.tbl = t.tbl
             WHERE coalesce(k.text, '') <> '' OR p.tbl IS NOT NULL
             ORDER BY t.schema, t.tbl",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |r| {
            Ok(Written {
                table: name(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?),
                text: r.get::<_, String>(2)?.into(),
                shape: r.get::<_, Option<String>>(3)?.map(Into::into),
                at: r.get::<_, Option<i64>>(4)?.map(time),
                waiting: r.get(5)?,
            })
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;

    const SCOPE: Scope<'static> = Scope {
        connection: "prod-orders",
        database: "shop",
    };

    fn at(s: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000 + s)
    }

    fn write(text: &str, s: u64) -> Write<'_> {
        Write {
            text,
            shape: Some("id\tbigint\n"),
            by_ai: false,
            what: "You edited",
            at: at(s),
        }
    }

    #[test]
    fn versions_are_kept_newest_first_and_the_newest_is_the_text() {
        let mut store = Store::open_in_memory().unwrap();
        let orders = Name::new("public", "orders");
        assert_eq!(store.knowledge(SCOPE, Some(&orders)).unwrap(), None);
        let first = store
            .write_knowledge(SCOPE, Some(&orders), write("one", 1))
            .unwrap();
        store
            .write_knowledge(
                SCOPE,
                Some(&orders),
                Write {
                    by_ai: true,
                    what: "You kept 1 change",
                    ..write("two", 2)
                },
            )
            .unwrap();
        let newest = store.knowledge(SCOPE, Some(&orders)).unwrap().unwrap();
        assert_eq!(
            (&*newest.text, newest.by_ai, &*newest.what),
            ("two", true, "You kept 1 change")
        );
        assert_eq!(newest.shape.as_deref(), Some("id\tbigint\n"));
        assert_eq!(newest.at, at(2));
        let versions = store.knowledge_versions(SCOPE, Some(&orders)).unwrap();
        assert_eq!(
            versions.iter().map(|v| &*v.text).collect::<Vec<_>>(),
            ["two", "one"]
        );
        assert_eq!(versions.last().unwrap().id, first);
        assert_eq!(
            store.knowledge_version_count(SCOPE, Some(&orders)).unwrap(),
            2
        );
        // Another database's text is its own.
        let other = Scope {
            database: "staging",
            ..SCOPE
        };
        assert_eq!(store.knowledge(other, Some(&orders)).unwrap(), None);
    }

    #[test]
    fn old_versions_go_past_the_limit() {
        let mut store = Store::open_in_memory().unwrap();
        let orders = Name::new("public", "orders");
        for n in 0..=u64::from(KNOWLEDGE_VERSIONS) {
            store
                .write_knowledge(SCOPE, Some(&orders), write("text", n))
                .unwrap();
        }
        let versions = store.knowledge_versions(SCOPE, Some(&orders)).unwrap();
        assert_eq!(versions.len(), usize::try_from(KNOWLEDGE_VERSIONS).unwrap());
        assert_eq!(versions.last().unwrap().at, at(1));
    }

    #[test]
    fn a_proposal_waits_until_kept_or_dropped() {
        let mut store = Store::open_in_memory().unwrap();
        let ships = Name::new("public", "shipments");
        let draft = Proposal {
            base: None,
            text: "## What it is".into(),
            why: "A first draft".into(),
            at: at(5),
        };
        store
            .propose_knowledge(SCOPE, Some(&ships), &draft)
            .unwrap();
        assert_eq!(
            store.knowledge_proposal(SCOPE, Some(&ships)).unwrap(),
            Some(draft.clone())
        );
        // A newer proposal takes its place.
        let newer = Proposal {
            why: "Again".into(),
            ..draft
        };
        store
            .propose_knowledge(SCOPE, Some(&ships), &newer)
            .unwrap();
        assert_eq!(
            store.knowledge_proposal(SCOPE, Some(&ships)).unwrap(),
            Some(newer.clone())
        );
        // Keeping a version answers it.
        store
            .write_knowledge(SCOPE, Some(&ships), write("## What it is", 6))
            .unwrap();
        assert_eq!(store.knowledge_proposal(SCOPE, Some(&ships)).unwrap(), None);
        store
            .propose_knowledge(SCOPE, Some(&ships), &newer)
            .unwrap();
        assert!(store.drop_knowledge_proposal(SCOPE, Some(&ships)).unwrap());
        assert!(!store.drop_knowledge_proposal(SCOPE, Some(&ships)).unwrap());
    }

    #[test]
    fn all_knowledge_lists_the_database_first_then_tables_and_waiting_drafts() {
        let mut store = Store::open_in_memory().unwrap();
        let (orders, ships, gone) = (
            Name::new("public", "orders"),
            Name::new("public", "shipments"),
            Name::new("public", "old"),
        );
        store
            .write_knowledge(SCOPE, Some(&orders), write("old text", 1))
            .unwrap();
        store
            .write_knowledge(SCOPE, Some(&orders), write("orders text", 2))
            .unwrap();
        store
            .write_knowledge(
                SCOPE,
                None,
                Write {
                    shape: None,
                    ..write("cents everywhere", 3)
                },
            )
            .unwrap();
        store
            .write_knowledge(SCOPE, Some(&gone), write("was", 4))
            .unwrap();
        store
            .write_knowledge(SCOPE, Some(&gone), write("", 5))
            .unwrap();
        store
            .propose_knowledge(
                SCOPE,
                Some(&ships),
                &Proposal {
                    base: None,
                    text: "draft".into(),
                    why: "draft".into(),
                    at: at(6),
                },
            )
            .unwrap();
        let all = store.all_knowledge(SCOPE).unwrap();
        let seen: Vec<_> = all
            .iter()
            .map(|w| {
                (
                    w.table.as_ref().map(|n| &*n.table),
                    &*w.text,
                    w.waiting,
                    w.at,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (None, "cents everywhere", false, Some(at(3))),
                (Some("orders"), "orders text", false, Some(at(2))),
                (Some("shipments"), "", true, None)
            ]
        );
    }
}
