//! Writes the AI drafted. At draft-writes, an INSERT, UPDATE, DELETE or
//! MERGE in an answer waits for the person: they may try it (run and
//! rolled back, not on production) and approve it, each one. Approving
//! plans it first and says what it changes and about how many rows; Run
//! it then runs it, on production only once the database's name is
//! typed. A write that was tried must change as many rows as its trial
//! did, or it is rolled back. It runs in the window's own session, under
//! the person's login, checked by the server first
//! (`sequelizer_pg::drafted`). Trials and runs both go to the audit log, a
//! run with who approved it.

use std::future::Future;

use gpui::{AppContext as _, Context, Entity};
use sequelizer_engine::{AiAccess, Environment, Surface};
use sequelizer_pg::Write;
use sequelizer_store::{Actor, Audit, Scope};

use super::{Assistant, Place};
use crate::db::Drafted;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;

/// Where one drafted write has got to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) enum WriteStage {
    /// Approve was pressed: the server is planning it. With the rows its
    /// trial changed, if it was tried.
    Planning {
        tried: Option<u64>,
    },
    /// Planned: what it changes, said for the person, waiting for Run it.
    Confirm {
        said: Box<str>,
        tried: Option<u64>,
    },
    Trying,
    /// Run and rolled back: it changed this many rows.
    Tried {
        rows: u64,
    },
    Running,
    /// Committed.
    Ran {
        rows: u64,
    },
    Discarded,
    /// The server refused it, or it failed; nothing was kept.
    Failed(Box<str>),
}

impl WriteStage {
    /// It may still be tried or approved.
    pub(super) const fn open(&self) -> bool {
        matches!(self, Self::Tried { .. } | Self::Failed(_))
    }

    /// The rows a trial changed, while that is what the stage stands on.
    const fn tried(&self) -> Option<u64> {
        match self {
            Self::Tried { rows } => Some(*rows),
            Self::Planning { tried } | Self::Confirm { tried, .. } => *tried,
            _ => None,
        }
    }
}

/// What a planned write changes, for the person: "Updates public.orders:
/// about 120 rows, by the planner's estimate."
pub(super) fn plan_said(write: &Write, tried: Option<u64>) -> String {
    let verb = match &*write.operation {
        "Insert" => "Inserts into",
        "Update" => "Updates",
        "Delete" => "Deletes from",
        "Merge" => "Merges into",
        other => other,
    };
    let estimate = write.estimate.map_or_else(
        || "the planner gives no estimate of the rows".to_owned(),
        |rows| format!("about {}, by the planner's estimate", rows_said(rows)),
    );
    let trial = tried.map_or_else(String::new, |rows| {
        format!(
            " Its trial changed {}; it runs only if it still changes that many.",
            rows_said(rows)
        )
    });
    format!("{verb} {}: {estimate}.{trial}", write.table)
}

impl Assistant {
    /// Whether `sql`, in an answer, waits for the person's approval here.
    /// What it offers, not what is safe: the server decides that.
    pub(super) fn awaits_approval(&self, sql: &str) -> bool {
        let (Some(place), Some(rules)) = (&self.place, &self.rules) else {
            return false;
        };
        rules.access == AiAccess::DraftWrites
            && sequelizer_sql::changes_rows(place.connection.capabilities().dialect, sql)
    }

    /// Whether a trial run is offered: not on production, where it would
    /// take real locks.
    pub(super) fn may_try(&self) -> bool {
        self.place
            .as_ref()
            .is_some_and(|place| place.environment() != Environment::Production)
    }

    /// Where the drafted write in part `part` of turn `turn` has got to.
    pub(in crate::shell) fn write_stage(&self, turn: usize, part: usize) -> Option<&WriteStage> {
        self.turns
            .get(turn)?
            .writes
            .iter()
            .find(|(at, _)| *at == part)
            .map(|(_, stage)| stage)
    }

    /// Sets the stage of part `part` of the turn with id `turn`, if the
    /// panel still shows it.
    fn set_stage(&mut self, turn: u64, part: usize, stage: WriteStage, cx: &mut Context<Self>) {
        let Some(turn) = self.turns.iter_mut().find(|shown| shown.id == turn) else {
            return;
        };
        match turn.writes.iter_mut().find(|(at, _)| *at == part) {
            Some((_, kept)) => *kept = stage,
            None => turn.writes.push((part, stage)),
        }
        cx.notify();
    }

    pub(super) fn discard_write(&mut self, turn: usize, part: usize, cx: &mut Context<Self>) {
        let Some(id) = self.turns.get(turn).map(|turn| turn.id) else {
            return;
        };
        if self.write_stage(turn, part).is_none_or(WriteStage::open) {
            self.set_stage(id, part, WriteStage::Discarded, cx);
        }
    }

    /// `SEQUELIZER_DEV_APPLY=1`: once an answer is in, presses Add to
    /// Query N on its first SQL, as the person would.
    pub(super) fn dev_apply(&self, cx: &mut Context<Self>) {
        if std::env::var("SEQUELIZER_DEV_APPLY").is_err() || self.target.is_none() {
            return;
        }
        let sql = self.turns.last().and_then(|shown| {
            sequelizer_context::parts(&shown.answer)
                .into_iter()
                .find_map(|part| match part {
                    sequelizer_context::Part::Sql(sql) => Some(Box::<str>::from(sql)),
                    sequelizer_context::Part::Go(_) | sequelizer_context::Part::Text(_) => None,
                })
        });
        if let Some(sql) = sql {
            cx.emit(super::AssistantEvent::AddSql(sql));
        }
    }

    /// `SEQUELIZER_DEV_GO=1`: once an answer is in, presses the button of
    /// its first link to a place, as the person would.
    pub(super) fn dev_go(&self, cx: &mut Context<Self>) {
        if std::env::var("SEQUELIZER_DEV_GO").is_err() {
            return;
        }
        let going = self.turns.last().and_then(|shown| {
            sequelizer_context::parts(&shown.answer)
                .into_iter()
                .find_map(|part| match part {
                    sequelizer_context::Part::Go(place) => self.going(place),
                    sequelizer_context::Part::Sql(_) | sequelizer_context::Part::Text(_) => None,
                })
        });
        if let Some(going) = going {
            cx.emit(super::AssistantEvent::Go(going));
        }
    }

    /// `SEQUELIZER_DEV_WRITE=try|run|try,run`: once an answer is in,
    /// presses Try it, Approve and run, or both in turn, on its first
    /// drafted write. Run touches the database: use a scratch one.
    pub(super) fn dev_write(&self, cx: &Context<Self>) {
        let Ok(presses) = std::env::var("SEQUELIZER_DEV_WRITE") else {
            return;
        };
        let turn = self.turns.len().saturating_sub(1);
        // The statement is the task's own: it presses after this returns.
        let found = self.turns.get(turn).and_then(|shown| {
            sequelizer_context::parts(&shown.answer)
                .into_iter()
                .enumerate()
                .find_map(|(at, part)| match part {
                    sequelizer_context::Part::Sql(sql) if self.awaits_approval(sql) => {
                        Some((at, Box::<str>::from(sql)))
                    }
                    sequelizer_context::Part::Sql(_)
                    | sequelizer_context::Part::Text(_)
                    | sequelizer_context::Part::Go(_) => None,
                })
        });
        let Some((part, sql)) = found else {
            return;
        };
        // Run is two presses, Approve then Run it; each press waits for
        // the one before to come back.
        let steps: Vec<Press> = presses
            .split(',')
            .flat_map(|press| match press {
                "run" => [Some(Press::Approve), Some(Press::Run)],
                _ => [Some(Press::Try), None],
            })
            .flatten()
            .collect();
        cx.spawn(async move |this, cx| {
            for (at, step) in steps.into_iter().enumerate() {
                if at > 0 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(1500))
                        .await;
                }
                this.update(cx, |assistant, cx| match step {
                    Press::Try => assistant.run_write(turn, part, &sql, false, cx),
                    Press::Approve => assistant.approve(turn, part, &sql, cx),
                    Press::Run => assistant.run_write(turn, part, &sql, true, cx),
                })
                .ok();
            }
        })
        .detach();
    }

    /// The typed name a production write waits for, while one does.
    pub(in crate::shell) fn confirm_field(&self) -> Option<&Entity<TextField>> {
        self.confirm.as_ref().map(|(field, _)| field)
    }

    /// Whether Run it may be pressed: off production, or with the
    /// database's name typed.
    pub(super) fn may_run(&self, cx: &gpui::App) -> bool {
        let Some(place) = &self.place else {
            return false;
        };
        place.environment() != Environment::Production
            || self
                .confirm_field()
                .is_some_and(|field| field.read(cx).text().trim() == &*place.database)
    }

    /// Approve: plans the write (nothing runs) and shows what it changes,
    /// waiting for Run it. On production, a field for the database's
    /// name comes with it.
    pub(in crate::shell) fn approve(
        &mut self,
        turn: usize,
        part: usize,
        sql: &str,
        cx: &mut Context<Self>,
    ) {
        if self.writing.is_some() || !self.awaits_approval(sql) {
            return;
        }
        let stage = self.write_stage(turn, part);
        if stage.is_some_and(|stage| !stage.open()) {
            return;
        }
        let tried = stage.and_then(WriteStage::tried);
        let (Some(place), Some(rules), Some(id)) = (
            &self.place,
            &self.rules,
            self.turns.get(turn).map(|turn| turn.id),
        ) else {
            return;
        };
        let planning = place
            .connection
            .drafted_write(sql, rules.access, Drafted::Plan);
        if place.environment() == Environment::Production {
            let name = place.database.to_string();
            let appearance = self.appearance;
            let field = cx.new(|cx| {
                TextField::new("", cx)
                    .mono()
                    .with_placeholder(name)
                    .with_appearance(appearance)
            });
            // Run it is enabled as the name is typed.
            let typing = cx.subscribe(&field, |_, _, _: &FieldEvent, cx| cx.notify());
            self.confirm = Some((field, typing));
        }
        self.set_stage(id, part, WriteStage::Planning { tried }, cx);
        self.writing = Some(cx.spawn(async move |this, cx| {
            let planned = planning.await;
            this.update(cx, |assistant, cx| {
                assistant.writing = None;
                let stage = match planned {
                    Ok(wrote) => WriteStage::Confirm {
                        said: plan_said(&wrote.write, tried).into(),
                        tried,
                    },
                    Err(error) => {
                        assistant.confirm = None;
                        WriteStage::Failed(error.to_string().into())
                    }
                };
                assistant.set_stage(id, part, stage, cx);
            })
            .ok();
        }));
    }

    /// Cancel on a planned write: back to where it was before Approve.
    pub(super) fn cancel_write(&mut self, turn: usize, part: usize, cx: &mut Context<Self>) {
        let Some(id) = self.turns.get(turn).map(|turn| turn.id) else {
            return;
        };
        let Some(WriteStage::Confirm { tried, .. }) = self.write_stage(turn, part) else {
            return;
        };
        let back = tried.map(|rows| WriteStage::Tried { rows });
        self.confirm = None;
        match back {
            Some(stage) => self.set_stage(id, part, stage, cx),
            None => self.clear_stage(id, part, cx),
        }
    }

    fn clear_stage(&mut self, turn: u64, part: usize, cx: &mut Context<Self>) {
        if let Some(turn) = self.turns.iter_mut().find(|shown| shown.id == turn) {
            turn.writes.retain(|(at, _)| *at != part);
        }
        cx.notify();
    }

    /// Tries the drafted write (`commit` false) or runs it, once the
    /// person approved it and pressed Run it (`commit` true). One at a
    /// time.
    pub(in crate::shell) fn run_write(
        &mut self,
        turn: usize,
        part: usize,
        sql: &str,
        commit: bool,
        cx: &mut Context<Self>,
    ) {
        if self.writing.is_some() || !self.awaits_approval(sql) {
            return;
        }
        let stage = self.write_stage(turn, part);
        // A trial while it may still be tried; a run only once approved.
        let allowed = if commit {
            matches!(stage, Some(WriteStage::Confirm { .. })) && self.may_run(cx)
        } else {
            stage.is_none_or(WriteStage::open)
        };
        if !allowed {
            return;
        }
        let tried = stage.and_then(WriteStage::tried);
        let (Some(place), Some(rules), Some((id, question))) = (
            &self.place,
            &self.rules,
            self.turns.get(turn).map(|turn| (turn.id, &turn.question)),
        ) else {
            return;
        };
        if !commit && !self.may_try() {
            return;
        }
        let how = if commit {
            Drafted::Commit(tried)
        } else {
            Drafted::Try
        };
        let ran = place.connection.drafted_write(sql, rules.access, how);
        self.confirm = None;
        let audit = Audited::new(place, question, sql, commit);
        let stage = if commit {
            WriteStage::Running
        } else {
            WriteStage::Trying
        };
        self.set_stage(id, part, stage, cx);
        self.writing = Some(cx.spawn(async move |this, cx| {
            let result = ran.await;
            let (stage, outcome) = match &result {
                Ok(wrote) if commit => (
                    WriteStage::Ran { rows: wrote.rows },
                    format!("ok, {} changed", rows_said(wrote.rows)),
                ),
                Ok(wrote) => (
                    WriteStage::Tried { rows: wrote.rows },
                    format!("trial, rolled back: {} would change", rows_said(wrote.rows)),
                ),
                Err(error) => (
                    WriteStage::Failed(error.to_string().into()),
                    format!("refused or failed: {error}"),
                ),
            };
            cx.update(|cx| audit.record(outcome, cx)).await;
            this.update(cx, |assistant, cx| {
                assistant.writing = None;
                assistant.set_stage(id, part, stage, cx);
            })
            .ok();
        }));
    }
}

/// A press `SEQUELIZER_DEV_WRITE` makes.
#[derive(Debug, Clone, Copy)]
enum Press {
    Try,
    Approve,
    Run,
}

/// "1 row", "3 rows".
pub(super) fn rows_said(rows: u64) -> String {
    match rows {
        1 => "1 row".to_owned(),
        n => format!("{n} rows"),
    }
}

/// An audit entry for one drafted write, its outcome to come.
struct Audited {
    label: Box<str>,
    database: Box<str>,
    question: Box<str>,
    sql: Box<str>,
    /// The person's login, for a write they approved.
    approved_by: Option<Box<str>>,
}

impl Audited {
    fn new(place: &Place, question: &str, sql: &str, commit: bool) -> Self {
        // The entry is written on the store's thread: its own copies.
        Self {
            label: place.label.clone(),
            database: place.database.clone(),
            question: question.into(),
            sql: sql.into(),
            approved_by: commit.then(|| place.connection.user().into()),
        }
    }

    fn record(
        self,
        outcome: String,
        cx: &gpui::App,
    ) -> impl Future<Output = Option<Option<i64>>> + use<> {
        cx.global::<Local>().ask(move |store| {
            store
                .audit(&Audit {
                    scope: Scope {
                        connection: &self.label,
                        database: &self.database,
                    },
                    actor: Actor::Ai,
                    surface: Surface::Work,
                    sql: &self.sql,
                    question: Some(&self.question),
                    approved_by: self.approved_by.as_deref(),
                    outcome: &outcome,
                })
                // The write's own outcome is shown either way; a failed
                // entry is the store's trouble, not the write's.
                .ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planned_write_says_what_it_changes_and_what_its_trial_did() {
        let write = |operation: &str, estimate| Write {
            operation: operation.into(),
            table: "public.orders".into(),
            estimate,
            plan: Box::default(),
        };
        assert_eq!(
            plan_said(&write("Update", Some(120)), None),
            "Updates public.orders: about 120 rows, by the planner's estimate."
        );
        assert_eq!(
            plan_said(&write("Delete", Some(1)), Some(1)),
            "Deletes from public.orders: about 1 row, by the planner's estimate. Its trial changed 1 row; it runs only if it still changes that many."
        );
        assert!(plan_said(&write("Insert", None), None).contains("no estimate"));
    }
}
