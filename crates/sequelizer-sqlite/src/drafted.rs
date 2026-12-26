//! Writes the AI drafted, run only once a person approves each one.
//!
//! The AI's own session ([`crate::AiSqlite`]) never writes. A drafted
//! write runs only when the connection's [`AiAccess`] is draft-writes, on
//! a connection opened for it alone, where `SQLite` itself says what the
//! statement touches before it runs: rows of the file's own tables, and
//! nothing else ([`Watch`]). It runs in a transaction of its own, with a
//! time limit; a trial is the same, rolled back.

use rusqlite::Connection;
pub use sequelizer_engine::drafted::Finish;
use sequelizer_engine::drafted::{Write, Wrote};
use sequelizer_engine::result::Limits;
use sequelizer_engine::{AiAccess, AiVerdict, Dialect, StatementKind, Transaction};

use crate::ai::{Touch, Watch};
use crate::catalog::text;
use crate::error::refused;
use crate::plan::{run, steps};
use crate::sql::body;
use crate::{Error, MAIN, Result, Sqlite, connected, within_time};

impl Sqlite {
    /// Checks a drafted write, and runs it as `finish` says.
    pub fn drafted_write(
        &self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        finish: Finish,
    ) -> Result<Wrote> {
        may_write(access, self.transaction())?;
        let mut own = connected(
            &self.source.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        let write = Write {
            plan: steps(&own, body(sql))?
                .iter()
                .map(|step| text(step, 3).into())
                .collect(),
            ..checked(&mut own, sql)?
        };
        let sql = body(sql);
        if finish == Finish::PlanOnly {
            return Ok(Wrote { write, rows: 0 });
        }
        own.execute_batch("BEGIN IMMEDIATE")?;
        // Dropped on the way out, it undoes what isn't kept.
        let (rows, _) = within_time(&own, limits.statement_timeout, || run(&own, sql))?;
        // What it gives back with RETURNING is what it changed.
        let rows = own.changes().max(rows.into());
        if let Finish::Commit(tried) = finish {
            as_tried(tried, rows)?;
            own.execute_batch("COMMIT")?;
        } else {
            own.execute_batch("ROLLBACK")?;
        }
        Ok(Wrote { write, rows })
    }
}

/// Whether a write may run at all: the connection's AI access allows it, and
/// the person has nothing open it would get into.
pub fn may_write(access: AiAccess, theirs: Transaction) -> Result<()> {
    if access.verdict(StatementKind::Write) != AiVerdict::NeedsApproval {
        return Err(refused(
            "this connection's AI access does not let the AI draft writes to run; it can suggest \
             SQL for you to run",
        ));
    }
    if theirs.is_open() {
        return Err(refused(
            "your session has a transaction open: commit or roll it back first",
        ));
    }
    Ok(())
}

/// Whether it changes as many rows as its trial did, if it had one.
pub fn as_tried(tried: Option<u64>, rows: u64) -> Result<()> {
    match tried {
        Some(tried) if tried != rows => Err(refused(format!(
            "it would now change {rows} rows, not the {tried} its trial changed, so nothing was \
             kept; try it again to see what changed"
        ))),
        _ => Ok(()),
    }
}

/// What the one statement of `sql` changes, as `SQLite` says while
/// preparing it on `own`; an error where it is no such statement.
pub(crate) fn checked(own: &mut Connection, sql: &str) -> Result<Write> {
    if sequelizer_sql::statements(Dialect::Sqlite, sql).len() != 1 {
        return Err(not_a_write());
    }
    let sql = body(sql);
    let watch = Watch::on(own, true)?;
    let (read_only, touched) = watch.during(|| Ok(own.prepare(sql)?.readonly()))?;
    if read_only {
        return Err(not_a_write());
    }
    written(sql, &touched)
}

fn not_a_write() -> Error {
    refused(
        "only one INSERT, UPDATE or DELETE can be approved to run; anything else the AI drafts \
         is yours to copy and run",
    )
}

/// What the statement changes by itself, from what it touches.
fn written(sql: &str, touched: &[Touch]) -> Result<Write> {
    let own = |wanted: &str| {
        touched.iter().find_map(|touch| match touch {
            Touch::Writes {
                what,
                table,
                by_itself: false,
            } if *what == wanted => Some((*what, table)),
            _ => None,
        })
    };
    // An insert that may meet rows there already updates them too.
    let (operation, table) = ["Insert", "Update", "Delete"]
        .into_iter()
        .find_map(own)
        .ok_or_else(not_a_write)?;
    let table = sequelizer_sql::changed_table(Dialect::Sqlite, sql)
        .unwrap_or_else(|| format!("{MAIN}.{table}").into());
    Ok(Write {
        operation: operation.into(),
        table,
        estimate: None,
        plan: Box::new([]),
    })
}
