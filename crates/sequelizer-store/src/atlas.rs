//! Beside each database's facts, where each came from and where it was
//! checked (`sequelizer_context::atlas`'s `Ledger`). Only on this Mac.

use rusqlite::params;
use sequelizer_context::Name;
use sequelizer_context::atlas::{Check, Ledger, Mark, Source};

use crate::{Result, Scope, Store, seconds, time};

fn name(schema: &str, table: &str) -> Name {
    if schema.is_empty() && table.is_empty() {
        Ledger::database()
    } else {
        Name::new(schema, table)
    }
}

impl Store {
    /// Every mark and check kept for the database's facts.
    pub fn ledger(&self, scope: Scope<'_>) -> Result<Ledger> {
        let mut ledger = Ledger::default();
        let mut marks = self.db.prepare(
            "SELECT schema, tbl, field, source, by_who, at, evidence, environment
             FROM atlas_mark
             WHERE connection = ?1 AND database = ?2",
        )?;
        let rows = marks.query_map(params![scope.connection, scope.database], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<i64>>(7)?,
            ))
        })?;
        for row in rows {
            let (schema, tbl, field, source, by, at, evidence, environment) = row?;
            // A source this build doesn't know (written by a newer one)
            // is left out rather than guessed.
            let Some(source) = Source::from_key(&source) else {
                continue;
            };
            let mark = Mark {
                source,
                by: by.map(Into::into),
                at: time(at),
                evidence: evidence
                    .lines()
                    .filter(|l| !l.is_empty())
                    .map(Into::into)
                    .collect(),
                environment,
            };
            ledger.mark_fact(name(&schema, &tbl), &field, mark);
        }
        let mut checks = self.db.prepare(
            "SELECT schema, tbl, field, environment, at, ok, note FROM atlas_check
             WHERE connection = ?1 AND database = ?2",
        )?;
        let rows = checks.query_map(params![scope.connection, scope.database], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                Check {
                    environment: r.get::<_, String>(3)?.into(),
                    at: time(r.get(4)?),
                    ok: r.get(5)?,
                    note: r.get::<_, String>(6)?.into(),
                },
            ))
        })?;
        for row in rows {
            let (schema, tbl, field, check) = row?;
            ledger.check_fact(name(&schema, &tbl), &field, check);
        }
        Ok(ledger)
    }

    /// Keeps where each of `table`'s facts in `marks` came from, in place
    /// of what was kept for them.
    pub fn mark_facts(
        &mut self,
        scope: Scope<'_>,
        table: &Name,
        marks: &[(String, Mark)],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO atlas_mark
                   (connection, database, schema, tbl, field, source, by_who, at, evidence,
                    environment)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (field, mark) in marks {
                insert.execute(params![
                    scope.connection,
                    scope.database,
                    &*table.schema,
                    &*table.table,
                    field,
                    mark.source.key(),
                    mark.by.as_deref(),
                    seconds(mark.at),
                    mark.evidence.join("\n"),
                    mark.environment,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Lets go of what was kept about `table`'s facts `fields` (they were
    /// taken away): their marks and checks.
    pub fn forget_marks(
        &mut self,
        scope: Scope<'_>,
        table: &Name,
        fields: &[String],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for field in fields {
            for sql in [
                "DELETE FROM atlas_mark WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4 AND field = ?5",
                "DELETE FROM atlas_check WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4 AND field = ?5",
            ] {
                tx.execute(
                    sql,
                    params![
                        scope.connection,
                        scope.database,
                        &*table.schema,
                        &*table.table,
                        field
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Keeps each check of `table`'s facts, in place of the last one on
    /// the same environment.
    pub fn check_facts(
        &mut self,
        scope: Scope<'_>,
        table: &Name,
        checks: &[(String, Check)],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO atlas_check
                   (connection, database, schema, tbl, field, environment, at, ok, note)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for (field, check) in checks {
                insert.execute(params![
                    scope.connection,
                    scope.database,
                    &*table.schema,
                    &*table.table,
                    field,
                    &*check.environment,
                    seconds(check.at),
                    check.ok,
                    &*check.note,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
