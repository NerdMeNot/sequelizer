//! The assistant's threads: each question, what the AI did on the way
//! (the catalog looks and statements, not the rows it saw) and its answer,
//! kept so a thread can be read again and continued. Only on this Mac,
//! in Sequelizer's own file, like history.

use std::time::SystemTime;

use rusqlite::params;

use crate::{Error, Result, Scope, Store, seconds, stored, time};

/// A step the AI took on its way to an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStep {
    pub kind: StepKind,
    /// The tool, or the table a note is about.
    pub name: Box<str>,
    /// What it looked up, the statement it ran, or the note.
    pub text: Box<str>,
    /// What came of it: "4 rows · 50 ms", or why it was refused.
    pub said: Box<str>,
    pub ok: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// A note from the database's memory.
    Memory,
    /// A look in the catalog.
    Look,
    /// A read it ran.
    Read,
    /// A plan it asked for; `Timed` if the query ran to time it.
    Plan,
    Timed,
}

impl StepKind {
    const ALL: [Self; 5] = [
        Self::Memory,
        Self::Look,
        Self::Read,
        Self::Plan,
        Self::Timed,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Look => "look",
            Self::Read => "read",
            Self::Plan => "plan",
            Self::Timed => "timed",
        }
    }

    fn from_key(key: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.key() == key)
            .ok_or_else(|| Error::Unreadable(format!("unknown thread step {key}").into()))
    }
}

/// One question of a thread and its answer.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadTurn {
    pub question: Box<str>,
    pub steps: Vec<ThreadStep>,
    pub answer: Box<str>,
    /// `vendor/model`.
    pub model: Box<str>,
    /// `None` where the provider didn't say.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

/// A thread as the list of recent ones shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSummary {
    pub id: i64,
    pub started_at: SystemTime,
    /// Its first question, or the name the person gave it.
    pub title: Box<str>,
    pub turns: u32,
    /// Kept at the top of the list.
    pub pinned: bool,
}

impl Store {
    /// Starts a thread in `scope`, titled by its first question.
    pub fn start_thread(&self, scope: Scope<'_>, title: &str, at: SystemTime) -> Result<i64> {
        self.db
            .prepare(
                "INSERT INTO thread (connection, database, title, started_at) VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![scope.connection, scope.database, title, seconds(at)])?;
        Ok(self.db.last_insert_rowid())
    }

    /// Adds a finished turn to thread `thread`, its steps with it.
    pub fn add_thread_turn(&mut self, thread: i64, turn: &ThreadTurn) -> Result<i64> {
        let tx = self.db.transaction()?;
        tx.prepare(
            "INSERT INTO thread_turn (thread, question, answer, model, input_tokens, output_tokens, cost_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            thread,
            &*turn.question,
            &*turn.answer,
            &*turn.model,
            turn.input_tokens.map(stored),
            turn.output_tokens.map(stored),
            turn.cost_usd
        ])?;
        let id = tx.last_insert_rowid();
        add_steps(&tx, id, turn)?;
        tx.commit()?;
        Ok(id)
    }

    /// Puts `turn` in the place of kept turn `id` (asked again, or asked
    /// another way): the thread keeps the version the person last saw.
    /// Whether there was such a turn.
    pub fn replace_thread_turn(&mut self, id: i64, turn: &ThreadTurn) -> Result<bool> {
        let tx = self.db.transaction()?;
        let changed = tx
            .prepare(
                "UPDATE thread_turn SET question = ?2, answer = ?3, model = ?4,
                 input_tokens = ?5, output_tokens = ?6, cost_usd = ?7 WHERE id = ?1",
            )?
            .execute(params![
                id,
                &*turn.question,
                &*turn.answer,
                &*turn.model,
                turn.input_tokens.map(stored),
                turn.output_tokens.map(stored),
                turn.cost_usd
            ])?;
        if changed == 0 {
            return Ok(false);
        }
        tx.prepare("DELETE FROM thread_step WHERE turn = ?1")?
            .execute(params![id])?;
        add_steps(&tx, id, turn)?;
        tx.commit()?;
        Ok(true)
    }

    /// The threads of `scope`: the pinned ones, then the newest first.
    pub fn threads(&self, scope: Scope<'_>, limit: u32) -> Result<Vec<ThreadSummary>> {
        let mut statement = self.db.prepare(
            "SELECT t.id, t.started_at, t.title, count(u.id), t.pinned
             FROM thread t LEFT JOIN thread_turn u ON u.thread = t.id
             WHERE t.connection = ?1 AND t.database = ?2
             GROUP BY t.id ORDER BY t.pinned DESC, t.id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database, limit], |r| {
            Ok(ThreadSummary {
                id: r.get(0)?,
                started_at: time(r.get(1)?),
                title: r.get::<_, String>(2)?.into(),
                turns: u32::try_from(r.get::<_, i64>(3)?).unwrap_or(u32::MAX),
                pinned: r.get(4)?,
            })
        })?;
        rows.map(|row| Ok(row?)).collect()
    }

    /// Thread `thread`'s turns, in order.
    pub fn thread(&self, thread: i64) -> Result<Vec<ThreadTurn>> {
        let mut turns = self.db.prepare(
            "SELECT id, question, answer, model, input_tokens, output_tokens, cost_usd
             FROM thread_turn WHERE thread = ?1 ORDER BY id",
        )?;
        let mut steps = self.db.prepare(
            "SELECT kind, name, text, said, ok FROM thread_step WHERE turn = ?1 ORDER BY id",
        )?;
        let read = turns.query_map([thread], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                ThreadTurn {
                    question: r.get::<_, String>(1)?.into(),
                    steps: Vec::new(),
                    answer: r.get::<_, String>(2)?.into(),
                    model: r.get::<_, String>(3)?.into(),
                    input_tokens: r
                        .get::<_, Option<i64>>(4)?
                        .and_then(|n| u64::try_from(n).ok()),
                    output_tokens: r
                        .get::<_, Option<i64>>(5)?
                        .and_then(|n| u64::try_from(n).ok()),
                    cost_usd: r.get(6)?,
                },
            ))
        })?;
        read.map(|row| {
            let (id, turn) = row?;
            let found = steps.query_map([id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    ThreadStep {
                        kind: StepKind::Memory,
                        name: r.get::<_, String>(1)?.into(),
                        text: r.get::<_, String>(2)?.into(),
                        said: r.get::<_, String>(3)?.into(),
                        ok: r.get(4)?,
                    },
                ))
            })?;
            let steps = found
                .map(|step| {
                    let (kind, step) = step?;
                    Ok(ThreadStep {
                        kind: StepKind::from_key(&kind)?,
                        ..step
                    })
                })
                .collect::<Result<_>>()?;
            Ok(ThreadTurn { steps, ..turn })
        })
        .collect()
    }

    /// Names thread `thread` as the person has it. A blank name changes
    /// nothing. Whether it was named.
    pub fn rename_thread(&self, thread: i64, title: &str) -> Result<bool> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(false);
        }
        let changed = self
            .db
            .prepare("UPDATE thread SET title = ?2 WHERE id = ?1")?
            .execute(params![thread, title])?;
        Ok(changed > 0)
    }

    /// Keeps thread `thread` at the top of the list, or no longer.
    pub fn pin_thread(&self, thread: i64, pinned: bool) -> Result<bool> {
        let changed = self
            .db
            .prepare("UPDATE thread SET pinned = ?2 WHERE id = ?1")?
            .execute(params![thread, pinned])?;
        Ok(changed > 0)
    }

    /// Forgets thread `thread` and everything in it.
    pub fn forget_thread(&self, thread: i64) -> Result<bool> {
        let changed = self
            .db
            .prepare("DELETE FROM thread WHERE id = ?1")?
            .execute([thread])?;
        Ok(changed > 0)
    }
}

/// Writes `turn`'s steps under kept turn `id`.
fn add_steps(tx: &rusqlite::Transaction<'_>, id: i64, turn: &ThreadTurn) -> Result<()> {
    let mut step = tx.prepare(
        "INSERT INTO thread_step (turn, kind, name, text, said, ok) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for each in &turn.steps {
        step.execute(params![
            id,
            each.kind.key(),
            &*each.name,
            &*each.text,
            &*each.said,
            each.ok
        ])?;
    }
    Ok(())
}
