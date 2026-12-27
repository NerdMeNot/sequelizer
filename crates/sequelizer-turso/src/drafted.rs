//! Writes the AI drafted, run only once a person approves each one: the
//! same checks as in a file, made against its tables empty on this Mac,
//! and run in one trip that undoes itself unless all of it held.

use sequelizer_engine::AiAccess;
use sequelizer_engine::drafted::{Finish, Write, Wrote};
use sequelizer_engine::result::Limits;
use sequelizer_sqlite::drafted::{as_tried, may_write};
use sequelizer_sqlite::plan::EXPLAIN;
use sequelizer_sqlite::sql::body;
use sequelizer_sqlite::{Result, Source as _, change, refused, too_long};

use crate::line::Whose;
use crate::server::Structure;
use crate::wire::{Step, When};
use crate::{Turso, step};

impl Turso {
    /// Checks a drafted write, and runs it as `finish` says.
    pub fn drafted_write(
        &self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        finish: Finish,
    ) -> Result<Wrote> {
        may_write(access, self.transaction())?;
        let structure = Structure::of(&self.server().read(Structure::SQL)?)?;
        let checked = change(&structure.made(), sql)?;
        let sql = body(sql);
        let steps = self.server().read(&format!("{EXPLAIN}{sql}"))?;
        let write = Write {
            plan: steps
                .iter()
                .filter_map(|step| step.get(3).cloned().flatten())
                .collect(),
            ..checked
        };
        let (commits, tried) = match finish {
            Finish::PlanOnly => return Ok(Wrote { write, rows: 0 }),
            Finish::Rollback => (false, None),
            Finish::Commit(tried) => (true, tried),
        };
        let guard = structure.guard();
        let as_many = tried.map(|tried| {
            format!("SELECT CASE WHEN changes() = {tried} THEN 1 ELSE json('changed') END")
        });
        let steps = [
            Step::of("BEGIN IMMEDIATE", When::Always),
            Step::of(&guard, When::Did(0)),
            Step::of(sql, When::Did(1)),
            Step::of(as_many.as_deref().unwrap_or("SELECT 1"), When::Did(2)),
            Step::of(if commits { "COMMIT" } else { "ROLLBACK" }, When::Did(3)),
            Step::of("ROLLBACK", When::InTransaction),
        ];
        let within = limits.statement_timeout;
        let did = self
            .server()
            .together(&steps, Whose::Own, Some(within))?
            .ok_or_else(|| {
                if commits {
                    // Not waited for any longer, but it may go on there.
                    crate::Error::Unanswered(
                        format!(
                            "the server hadn't said how that went after {} seconds",
                            within.as_secs()
                        )
                        .into(),
                    )
                } else {
                    too_long(within)
                }
            })?;
        let mut did = did.into_iter();
        step(&mut did)?;
        step(&mut did).map_err(|_| {
            refused("the database's tables changed while the write was checked: run it again")
        })?;
        let gave = step(&mut did)?;
        // What it gives back with RETURNING is what it changed.
        let rows = gave
            .changed
            .max(u64::try_from(gave.rows.len()).unwrap_or(u64::MAX));
        if commits {
            as_tried(tried, rows)?;
        }
        step(&mut did)?;
        step(&mut did)?;
        Ok(Wrote { write, rows })
    }
}
