//! Writes the AI drafted, run only once a person approves each one.
//!
//! The AI's own session ([`crate::AiMySql`]) never writes. A drafted write
//! runs only when the connection's [`AiAccess`] is draft-writes, on a
//! connection opened for it alone: one `INSERT`, `UPDATE` or `DELETE` of
//! this database's rows, calling only functions that work out a value, on
//! a table whose changes can be taken back. It runs in a transaction of
//! its own, with a time limit; a trial is the same, rolled back.

pub use sequelizer_engine::drafted::Finish;
use sequelizer_engine::drafted::{Write, Wrote};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiVerdict, Dialect, StatementKind};

use crate::ai::may_change;
use crate::plan::{lines, planned};
use crate::sql::{body, first_word};
use crate::{Error, MAIN, MySql, Result, refused};

fn not_a_write() -> Error {
    refused(
        "only one INSERT, UPDATE or DELETE can be approved to run; anything else the AI drafts \
         is yours to copy and run",
    )
}

impl MySql {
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
        if self.person.is_open() {
            return Err(refused(
                "your session has a transaction open: commit or roll it back first",
            ));
        }
        let (operation, table) = changed(sql)?;
        self.may_undo(sql)?;
        may_change(&self.side, &self.database, sql)?;
        let own = self.as_person()?;
        let plan = planned(&own, self.engine, sql).map_err(|error| error.in_statement(sql))?;
        let write = Write {
            operation: operation.into(),
            table: table.into(),
            estimate: plan
                .reach()
                .and_then(|(rows, _)| format!("{rows:.0}").parse().ok()),
            plan: lines(&plan),
        };
        if finish == Finish::PlanOnly {
            return Ok(Wrote { write, rows: 0 });
        }
        let wait = limits.lock_timeout.as_secs().max(1);
        own.run(&format!(
            "SET SESSION lock_wait_timeout = {wait}, innodb_lock_wait_timeout = {wait}"
        ))?;
        own.run("START TRANSACTION")?;
        // Lost on the way out, the server undoes what isn't kept.
        let rows = own
            .each(
                body(sql),
                Some(limits.statement_timeout),
                &mut |_, _| Ok(()),
            )
            .map_err(|error| error.in_statement(sql))?
            .rows;
        if let Finish::Commit(tried) = finish {
            if let Some(tried) = tried.filter(|tried| *tried != rows) {
                return Err(refused(format!(
                    "it would now change {rows} rows, not the {tried} its trial changed, so \
                     nothing was kept; try it again to see what changed"
                )));
            }
            own.run("COMMIT")?;
        } else {
            own.run("ROLLBACK")?;
        }
        Ok(Wrote { write, rows })
    }
}

/// What the statement does, and to which table.
fn changed(sql: &str) -> Result<(&'static str, String)> {
    let is_one = sequelizer_sql::statements(Dialect::MySql, sql).len() == 1;
    let operation = match &*first_word(sql) {
        "INSERT" => "Insert",
        "UPDATE" => "Update",
        "DELETE" => "Delete",
        _ => return Err(not_a_write()),
    };
    let table = sequelizer_sql::changed_table(Dialect::MySql, sql).filter(|_| is_one);
    let table = table.ok_or_else(not_a_write)?;
    let table = table.rsplit_once('.').map_or(&*table, |(_, table)| table);
    Ok((operation, format!("{MAIN}.{table}")))
}
