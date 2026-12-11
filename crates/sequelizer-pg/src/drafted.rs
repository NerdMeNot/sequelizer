//! Writes the AI drafted, run only once a person approves each one.
//!
//! The AI's own session ([`crate::ai`]) never writes. A drafted write runs
//! in the person's session, under their login, and only when the
//! connection's [`AiAccess`] is draft-writes. Before it runs, PostgreSQL
//! itself says what it is, not a reading of the SQL:
//!
//! 1. The statement is planned (`EXPLAIN (VERBOSE)`, nothing runs) through
//!    the extended protocol, which takes one statement only. A plan whose
//!    top is not `Insert`, `Update`, `Delete` or `Merge` is refused: schema
//!    changes and Admin operations cannot be planned at all, and a query
//!    that only reads has nothing to approve.
//! 2. A plan that calls a function acting on the server, or one defined in
//!    the database (whose body could change the schema), is refused.
//! 3. It runs in its own transaction, with `statement_timeout` and
//!    `lock_timeout`, planned and run in the same transaction. A trial run
//!    is the same, rolled back. Neither runs inside a transaction the
//!    person began: their work is theirs to finish first.
//!
//! Triggers on the table run as they would for the person: they are the
//! database's own rules.

use sequelizer_engine::{AiAccess, AiVerdict, StatementKind};
use tokio_postgres::Transaction;

use crate::ai::{Limits, Refused, server_action};
use crate::personal;
use crate::{Result, Server};

/// What a drafted write does, as the server planned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    /// `Insert`, `Update`, `Delete` or `Merge`.
    pub operation: Box<str>,
    /// The table it changes, as the plan names it (`schema.table`).
    pub table: Box<str>,
    /// The planner's estimate of the rows it touches.
    pub estimate: Option<u64>,
    /// The plan, as `EXPLAIN (VERBOSE)` writes it.
    pub plan: Box<[Box<str>]>,
}

/// A drafted write that ran: the plan it ran with, and the rows it touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wrote {
    pub write: Write,
    pub rows: u64,
}

impl Server {
    /// Plans `sql` and says what it would change. Nothing runs.
    pub async fn check_write(&mut self, sql: &str, access: AiAccess) -> Result<Write> {
        self.drafted(sql, access, Limits::default(), Finish::PlanOnly)
            .await
            .map(|wrote| wrote.write)
    }

    /// Runs `sql` and rolls it back: how many rows it would change now.
    pub async fn try_write(
        &mut self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
    ) -> Result<Wrote> {
        self.drafted(sql, access, limits, Finish::Rollback).await
    }

    /// Runs `sql` and commits it. Call only once a person approved this
    /// statement, as they saw it. With `tried`, the rows its trial
    /// changed: a run that would change another number is rolled back and
    /// refused, since the person approved what the trial showed.
    pub async fn approved_write(
        &mut self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        tried: Option<u64>,
    ) -> Result<Wrote> {
        self.drafted(sql, access, limits, Finish::Commit(tried))
            .await
    }

    async fn drafted(
        &mut self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        finish: Finish,
    ) -> Result<Wrote> {
        if access.verdict(StatementKind::Write) != AiVerdict::NeedsApproval {
            return Err(Refused::WritesNotAllowed.into());
        }
        if self.in_transaction {
            return Err(Refused::InTransaction.into());
        }
        self.close_rows().await?;
        let sql = sql.trim().trim_end_matches(';');
        let tx = self.client.transaction().await?;
        let outcome = checked_run(&tx, sql, limits, finish).await;
        match (outcome, finish) {
            (Ok(wrote), Finish::Commit(Some(tried))) if wrote.rows != tried => {
                tx.rollback().await?;
                Err(Refused::RowsMoved {
                    tried,
                    now: wrote.rows,
                }
                .into())
            }
            (Ok(wrote), Finish::Commit(_)) => {
                tx.commit().await?;
                Ok(wrote)
            }
            (Ok(wrote), Finish::PlanOnly | Finish::Rollback) => {
                tx.rollback().await?;
                Ok(wrote)
            }
            (Err(error), _) => {
                // The statement's own error is what to report.
                tx.rollback().await.ok();
                Err(error)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    PlanOnly,
    Rollback,
    /// With the rows its trial changed, if it was tried.
    Commit(Option<u64>),
}

/// Sets the limits, plans and checks the statement, then runs it unless
/// only its plan was asked for.
async fn checked_run(
    tx: &Transaction<'_>,
    sql: &str,
    limits: Limits,
    finish: Finish,
) -> Result<Wrote> {
    let settings = format!(
        "SET LOCAL statement_timeout = {}; SET LOCAL lock_timeout = {}",
        limits.statement_timeout.as_millis(),
        limits.lock_timeout.as_millis(),
    );
    let explain = format!("EXPLAIN (VERBOSE) {sql}");
    let (settings, plan, functions) = tokio::join!(
        tx.batch_execute(&settings),
        tx.query_typed(&explain, &[]),
        tx.query_typed(personal::FUNCTIONS, &[]),
    );
    settings?;
    let plan: Vec<Box<str>> = match plan {
        Ok(rows) => rows
            .iter()
            .filter_map(|line| line.try_get::<_, &str>(0).ok().map(Box::from))
            .collect(),
        // EXPLAIN takes only what plans: a schema change or an Admin
        // statement is a syntax error to it.
        Err(error) if error.code() == Some(&tokio_postgres::error::SqlState::SYNTAX_ERROR) => {
            return Err(Refused::NotAWrite.into());
        }
        Err(error) => return Err(error.into()),
    };
    let functions = personal::functions(&functions?);
    let write = written(&plan)?;
    if let Some(function) = plan.iter().find_map(|line| server_action(line)) {
        return Err(Refused::ServerAction(function.into()).into());
    }
    if let Some(function) = personal::called(&plan, &functions) {
        return Err(Refused::WriteFunction(function).into());
    }
    let rows = match finish {
        Finish::PlanOnly => 0,
        Finish::Rollback | Finish::Commit(_) => tx.execute(sql, &[]).await?,
    };
    Ok(Wrote { write, rows })
}

/// What the plan's top says the statement changes, or why it isn't a write.
fn written(plan: &[Box<str>]) -> std::result::Result<Write, Refused> {
    let top = plan.first().ok_or(Refused::NotAWrite)?;
    let (operation, rest) = ["Insert", "Update", "Delete", "Merge"]
        .into_iter()
        .find_map(|operation| {
            top.strip_prefix(operation)
                .and_then(|rest| rest.strip_prefix(" on "))
                .map(|rest| (operation, rest))
        })
        .ok_or(Refused::NotAWrite)?;
    let table = rest.split_whitespace().next().unwrap_or_default();
    let estimate = top
        .split_once(" rows=")
        .and_then(|(_, after)| after.split(' ').next())
        .and_then(|rows| rows.parse().ok());
    Ok(Write {
        operation: operation.into(),
        table: table.into(),
        estimate,
        plan: plan.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(lines: &[&str]) -> Vec<Box<str>> {
        lines.iter().map(|&line| Box::from(line)).collect()
    }

    #[test]
    fn the_plans_top_says_what_changes() {
        let write = written(&plan(&[
            "Update on public.orders  (cost=0.29..8.31 rows=1 width=46)",
            "  ->  Index Scan using orders_pkey on public.orders  (cost=0.29..8.31 rows=1 width=46)",
        ]))
        .unwrap();
        assert_eq!(
            (&*write.operation, &*write.table, write.estimate),
            ("Update", "public.orders", Some(1))
        );
        assert_eq!(
            written(&plan(&[
                "Delete on \"Odd\".\"T\"  (cost=0.00..1.00 rows=0 width=0)"
            ]))
            .unwrap()
            .table
            .as_ref(),
            "\"Odd\".\"T\""
        );
    }

    #[test]
    fn a_plan_that_only_reads_is_not_a_write() {
        for top in [
            "Seq Scan on public.orders  (cost=0.00..1.00 rows=1 width=4)",
            "CTE Scan on d  (cost=0.00..0.02 rows=1 width=4)",
            "Result  (cost=0.00..0.01 rows=1 width=4)",
            "Inserted rows",
        ] {
            assert_eq!(written(&plan(&[top])), Err(Refused::NotAWrite), "{top}");
        }
        assert_eq!(written(&[]), Err(Refused::NotAWrite));
    }
}
