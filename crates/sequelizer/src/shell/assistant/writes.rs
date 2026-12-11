//! Writes the AI drafted. At draft-writes, an INSERT, UPDATE, DELETE or
//! MERGE in an answer waits for the person: they may try it (run and
//! rolled back, not on production) and approve it, each one. It runs in
//! the window's own session, under the person's login, checked by the
//! server first (`sequelizer_pg::drafted`). Trials and runs both go to the
//! audit log, a run with who approved it.

use std::future::Future;

use gpui::Context;
use sequelizer_engine::{AiAccess, Environment, Surface};
use sequelizer_store::{Actor, Audit, Scope};

use super::{Assistant, Place};
use crate::local::Local;

/// Where one drafted write has got to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WriteStage {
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
    /// It may still run.
    pub(super) const fn open(&self) -> bool {
        matches!(self, Self::Tried { .. } | Self::Failed(_))
    }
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
    pub(super) fn write_stage(&self, turn: usize, part: usize) -> Option<&WriteStage> {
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

    /// `SEQUELIZER_DEV_APPLY=1`: once an answer is in, presses Apply to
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
            cx.emit(super::AssistantEvent::ApplySql(sql));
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
    pub(super) fn dev_write(&mut self, cx: &mut Context<Self>) {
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
        let presses: Vec<bool> = presses.split(',').map(|press| press == "run").collect();
        let mut presses = presses.into_iter();
        if let Some(first) = presses.next() {
            self.run_write(turn, part, &sql, first, cx);
        }
        if let Some(then) = presses.next() {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                this.update(cx, |assistant, cx| {
                    assistant.run_write(turn, part, &sql, then, cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// Tries the drafted write (`commit` false) or runs it, once the
    /// person pressed Approve (`commit` true). One at a time.
    pub(super) fn run_write(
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
        if self
            .write_stage(turn, part)
            .is_some_and(|stage| !stage.open())
        {
            return;
        }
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
        let ran = place.connection.drafted_write(sql, rules.access, commit);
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
