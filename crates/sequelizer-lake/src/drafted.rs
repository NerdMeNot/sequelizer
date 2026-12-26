//! Writes the AI drafted, run only once a person approves each one.
//!
//! The AI's own session ([`crate::AiLake`]) never writes. A drafted write
//! runs on the person's connection, and only when the connection's
//! [`AiAccess`] is draft-writes. What it is, `DuckDB`'s own plan says: the
//! top must insert, update, delete or merge rows of the lake, and every
//! row must come from the lake or the statement itself. It runs in a
//! transaction of its own, never inside one the person began, with a time
//! limit; a trial is the same, rolled back.

use sequelizer_engine::drafted::{Write, Wrote};
use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiVerdict, Dialect, StatementKind};

use crate::ai::{may_read, refused, within_time};
use crate::plan::{Node, nodes};
use crate::sql::{body, first_word};
use crate::{Lake, Result};

/// What to do with a write once it is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    PlanOnly,
    Rollback,
    /// With the rows its trial changed, if it was tried: a run that would
    /// change another number is rolled back and refused, since the person
    /// approved what the trial showed.
    Commit(Option<u64>),
}

impl Lake {
    /// Checks a drafted write, and runs it as `finish` says.
    pub fn drafted_write(
        &self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        finish: Finish,
    ) -> Result<Wrote> {
        if access.verdict(StatementKind::Write) != AiVerdict::NeedsApproval {
            return Err(refused(
                "this connection's AI access does not let the AI draft writes to run; it can \
                 suggest SQL for you to run",
            ));
        }
        if self.transaction().is_open() {
            return Err(refused(
                "your session has a transaction open: commit or roll it back first",
            ));
        }
        // DuckDB runs every statement but the last as it prepares them.
        if sequelizer_sql::statements(Dialect::DuckDb, sql).len() != 1 {
            return Err(not_a_write());
        }
        let sql = body(sql);
        let write = self.written(sql, &nodes(&self.person, sql, Explain::Plan)?.steps)?;
        if finish == Finish::PlanOnly {
            return Ok(Wrote { write, rows: 0 });
        }
        self.person.execute_batch("BEGIN")?;
        let ran = within_time(&self.person, limits.statement_timeout, || {
            Ok(self.person.execute(sql, [])?)
        });
        let rows = match (ran, finish) {
            (Ok(rows), Finish::Commit(tried)) => {
                let rows = u64::try_from(rows).unwrap_or(u64::MAX);
                if let Some(tried) = tried.filter(|tried| *tried != rows) {
                    self.person.execute_batch("ROLLBACK")?;
                    return Err(refused(format!(
                        "it would now change {rows} rows, not the {tried} its trial changed, so \
                         nothing was kept; try it again to see what changed"
                    )));
                }
                self.person.execute_batch("COMMIT")?;
                rows
            }
            (Ok(rows), _) => {
                self.person.execute_batch("ROLLBACK")?;
                u64::try_from(rows).unwrap_or(u64::MAX)
            }
            (Err(error), _) => {
                // The statement's own error is what to report.
                self.person.execute_batch("ROLLBACK").ok();
                return Err(error);
            }
        };
        Ok(Wrote { write, rows })
    }
}

fn not_a_write() -> crate::Error {
    refused(
        "only one INSERT, UPDATE, DELETE or MERGE can be approved to run; anything else the AI \
         drafts is yours to copy and run",
    )
}

impl Lake {
    /// What a plan says the statement changes, or why it isn't a write.
    fn written(&self, sql: &str, steps: &[Node]) -> Result<Write> {
        let has = |name: &str| steps.iter().any(|step| *step.name == *name);
        let operation = match steps.first().map(|step| &*step.name) {
            // An update is planned as an insert over the rows it takes away.
            Some("DUCKLAKE_INSERT") if has("DUCKLAKE_UPDATE") => "Update",
            Some("DUCKLAKE_INSERT") => "Insert",
            Some("DUCKLAKE_UPDATE" | "UPDATE") => "Update",
            Some("DUCKLAKE_DELETE" | "DELETE") => "Delete",
            // An insert that may meet rows there already is planned as one.
            Some("INSERT" | "BATCH_INSERT" | "MERGE_INTO") if first_word(sql) != "MERGE" => {
                "Insert"
            }
            Some("MERGE_INTO") => "Merge",
            _ => return Err(not_a_write()),
        };
        for (at, step) in steps.iter().enumerate() {
            let is_leaf = steps
                .get(at + 1)
                .is_none_or(|next| next.depth <= step.depth);
            if is_leaf && !may_read(self, &step.name) && &*step.name != "MERGE_ACTION_SOURCE" {
                return Err(refused(format!(
                    "the write reads through {}, outside the lake: run it yourself if you mean to",
                    step.name.to_ascii_lowercase()
                )));
            }
        }
        // A file's plan doesn't name what it changes; the statement does.
        let named = || sequelizer_sql::changed_table(Dialect::DuckDb, sql);
        let table = steps
            .iter()
            .find_map(|step| step.extra("Table Name").next())
            .map_or_else(|| named().unwrap_or_default(), Box::from);
        let estimate = steps
            .iter()
            .find_map(|step| step.extra("Estimated Cardinality").next())
            .and_then(|rows| rows.parse().ok());
        Ok(Write {
            operation: operation.into(),
            table,
            estimate,
            plan: steps
                .iter()
                .map(|step| {
                    format!(
                        "{:indent$}{}",
                        "",
                        step.name.to_ascii_lowercase().replace('_', " "),
                        indent = step.depth * 2
                    )
                    .into()
                })
                .collect(),
        })
    }
}
