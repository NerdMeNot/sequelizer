//! The assistant's threads: each question, what the AI did on the way
//! (the catalog looks and statements, not the rows it saw) and its answer,
//! with the rows on its card, kept so a thread can be read again and
//! continued. Only on this Mac, in Sequelizer's own file, like history.

use std::time::SystemTime;

use rusqlite::{OptionalExtension as _, Row, Transaction, params};

pub use crate::rows_kept::ThreadRows;
use crate::{Error, Result, Scope, Store, rows_kept, seconds, stored, time};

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

/// Who wrote a turn's query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Whose {
    /// The AI, from the person's question.
    #[default]
    Written,
    /// The person, typed where a question goes.
    Typed,
    /// The person, from the query of the answer before.
    Changed,
}

impl Whose {
    const ALL: [Self; 3] = [Self::Written, Self::Typed, Self::Changed];

    const fn key(self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Typed => "typed",
            Self::Changed => "changed",
        }
    }

    fn from_key(key: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|whose| whose.key() == key)
            .ok_or_else(|| Error::Unreadable(format!("unknown query writer {key}").into()))
    }
}

/// The query of an answer, its values filled in, to read it again. Kept on
/// this Mac and never told to a model, and nor are its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadQuery {
    pub sql: Box<str>,
    /// What its card is called.
    pub name: Box<str>,
    pub whose: Whose,
    /// When its rows were read; `None` for one that never ran.
    pub read_at: Option<SystemTime>,
    /// The chart its rows are drawn as, by its key, where one was asked for.
    pub chart: Option<Box<str>>,
    /// Its rows as they were read; `None` where there were too many to keep.
    pub rows: Option<ThreadRows>,
}

/// What a question was about, beside the tables it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadAbout {
    pub name: Box<str>,
    pub sql: Box<str>,
    pub from: AboutFrom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AboutFrom {
    Query,
    /// The saved question with this id.
    Question(i64),
    Tile {
        board: i64,
        tile: u32,
        /// The dashboard's name, and the dates it held the tile to.
        on: Box<str>,
        since: Option<Box<str>>,
    },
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
    pub query: Option<ThreadQuery>,
    pub about: Option<ThreadAbout>,
    /// Asked on the side: what is asked after it doesn't go on from it.
    pub aside: bool,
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
            "INSERT INTO thread_turn (thread, question, answer, model, input_tokens, output_tokens, cost_usd,
                                      sql, name, whose, read_at, aside, chart)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?
        .execute(params![
            thread,
            &*turn.question,
            &*turn.answer,
            &*turn.model,
            turn.input_tokens.map(stored),
            turn.output_tokens.map(stored),
            turn.cost_usd,
            turn.query.as_ref().map(|query| &*query.sql),
            turn.query.as_ref().map(|query| &*query.name),
            turn.query.as_ref().map(|query| query.whose.key()),
            read_at(turn),
            turn.aside,
            chart(turn),
        ])?;
        let id = tx.last_insert_rowid();
        add_steps(&tx, id, turn)?;
        add_about(&tx, id, turn)?;
        rows_kept::put(&tx, id, rows(turn))?;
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
                 input_tokens = ?5, output_tokens = ?6, cost_usd = ?7,
                 sql = ?8, name = ?9, whose = ?10, read_at = ?11, aside = ?12,
                 chart = ?13 WHERE id = ?1",
            )?
            .execute(params![
                id,
                &*turn.question,
                &*turn.answer,
                &*turn.model,
                turn.input_tokens.map(stored),
                turn.output_tokens.map(stored),
                turn.cost_usd,
                turn.query.as_ref().map(|query| &*query.sql),
                turn.query.as_ref().map(|query| &*query.name),
                turn.query.as_ref().map(|query| query.whose.key()),
                read_at(turn),
                turn.aside,
                chart(turn),
            ])?;
        if changed == 0 {
            return Ok(false);
        }
        tx.prepare("DELETE FROM thread_step WHERE turn = ?1")?
            .execute(params![id])?;
        tx.prepare("DELETE FROM thread_about WHERE turn = ?1")?
            .execute(params![id])?;
        add_steps(&tx, id, turn)?;
        add_about(&tx, id, turn)?;
        rows_kept::put(&tx, id, rows(turn))?;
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

    /// The threads of `scope` where every one of `words` is somewhere: in
    /// its name, a question, an answer or a query.
    pub fn threads_saying(&self, scope: Scope<'_>, words: &[String]) -> Result<Vec<i64>> {
        /// Past these a search is no narrower.
        const WORDS: usize = 8;
        let said = "AND (t.title LIKE ? ESCAPE '\\' OR EXISTS (
                        SELECT 1 FROM thread_turn u WHERE u.thread = t.id AND (
                            u.question LIKE ? ESCAPE '\\' OR u.answer LIKE ? ESCAPE '\\'
                            OR u.name LIKE ? ESCAPE '\\' OR u.sql LIKE ? ESCAPE '\\')))";
        let words = words.get(..WORDS).unwrap_or(words);
        let like = words.iter().map(|word| {
            let plain = word.replace('\\', "\\\\");
            format!("%{}%", plain.replace('%', "\\%").replace('_', "\\_"))
        });
        let held = [scope.connection.to_owned(), scope.database.to_owned()];
        let held = held
            .into_iter()
            .chain(like.flat_map(|word| std::iter::repeat_n(word, 5)));
        let mut found = self.db.prepare(&format!(
            "SELECT t.id FROM thread t WHERE t.connection = ? AND t.database = ? {}",
            said.repeat(words.len())
        ))?;
        let found = found.query_map(rusqlite::params_from_iter(held), |row| row.get(0))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// The newest questions of `scope` that opened a conversation and were
    /// answered by a query the AI wrote and that ran: each once, with that
    /// query. A follow-up means nothing on its own, nor does one asked
    /// about something shown beside it.
    pub fn asked_before(&self, scope: Scope<'_>, limit: u32) -> Result<Vec<(Box<str>, Box<str>)>> {
        let mut statement = self.db.prepare(
            "SELECT u.question, u.sql, max(u.id) AS newest
             FROM thread_turn u JOIN thread t ON t.id = u.thread
             WHERE t.connection = ?1 AND t.database = ?2
               AND u.sql IS NOT NULL AND u.read_at IS NOT NULL
               AND coalesce(u.whose, 'written') = 'written'
               AND NOT EXISTS (SELECT 1 FROM thread_turn e
                               WHERE e.thread = u.thread AND e.id < u.id)
               AND NOT EXISTS (SELECT 1 FROM thread_about a WHERE a.turn = u.id)
             GROUP BY lower(trim(u.question))
             ORDER BY newest DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database, limit], |r| {
            Ok((r.get::<_, String>(0)?.into(), r.get::<_, String>(1)?.into()))
        })?;
        rows.map(|row| Ok(row?)).collect()
    }

    /// Thread `thread`'s turns, in order.
    pub fn thread(&self, thread: i64) -> Result<Vec<ThreadTurn>> {
        let rows = self.thread_rows(thread)?;
        Ok(rows.into_iter().map(|(_, turn)| turn).collect())
    }

    /// The same, each with the row it is kept in, to be written again.
    pub fn thread_rows(&self, thread: i64) -> Result<Vec<(i64, ThreadTurn)>> {
        let mut turns = self.db.prepare(
            "SELECT id, question, answer, model, input_tokens, output_tokens, cost_usd,
                    sql, name, whose, read_at, aside, chart
             FROM thread_turn WHERE thread = ?1 ORDER BY id",
        )?;
        let mut abouts = self.db.prepare(
            "SELECT name, sql, question, board, tile, board_name, since
             FROM thread_about WHERE turn = ?1",
        )?;
        let mut steps = self.db.prepare(
            "SELECT kind, name, text, said, ok FROM thread_step WHERE turn = ?1 ORDER BY id",
        )?;
        let read = turns.query_map([thread], |r| {
            let sql: Option<String> = r.get(7)?;
            let query = match sql {
                Some(sql) => Some((
                    ThreadQuery {
                        sql: sql.into(),
                        name: r.get::<_, Option<String>>(8)?.unwrap_or_default().into(),
                        whose: Whose::Written,
                        read_at: r.get::<_, Option<i64>>(10)?.map(time),
                        chart: r.get::<_, Option<String>>(12)?.map(Into::into),
                        rows: None,
                    },
                    r.get::<_, Option<String>>(9)?,
                )),
                None => None,
            };
            Ok((
                r.get::<_, i64>(0)?,
                query,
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
                    query: None,
                    about: None,
                    aside: r.get(11)?,
                },
            ))
        })?;
        read.map(|row| {
            let (id, query, turn) = row?;
            let query = query
                .map(|(query, whose)| {
                    let whose = whose
                        .as_deref()
                        .map_or(Ok(Whose::Written), Whose::from_key)?;
                    let rows = rows_kept::of(&self.db, id)?;
                    Ok::<_, Error>(ThreadQuery {
                        whose,
                        rows,
                        ..query
                    })
                })
                .transpose()?;
            let about = abouts.query_row([id], about_of).optional()?;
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
            let turn = ThreadTurn {
                steps,
                query,
                about,
                ..turn
            };
            Ok((id, turn))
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

fn chart(turn: &ThreadTurn) -> Option<&str> {
    turn.query.as_ref()?.chart.as_deref()
}

fn rows(turn: &ThreadTurn) -> Option<&ThreadRows> {
    turn.query.as_ref()?.rows.as_ref()
}

fn read_at(turn: &ThreadTurn) -> Option<i64> {
    turn.query.as_ref()?.read_at.map(seconds)
}

fn add_about(tx: &Transaction<'_>, id: i64, turn: &ThreadTurn) -> Result<()> {
    let Some(about) = &turn.about else {
        return Ok(());
    };
    let (question, tile) = match &about.from {
        AboutFrom::Query => (None, None),
        AboutFrom::Question(id) => (Some(*id), None),
        AboutFrom::Tile {
            board,
            tile,
            on,
            since,
        } => (None, Some((*board, *tile, &**on, since.as_deref()))),
    };
    tx.prepare(
        "INSERT INTO thread_about (turn, name, sql, question, board, tile, board_name, since)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        id,
        &*about.name,
        &*about.sql,
        question,
        tile.map(|(board, ..)| board),
        tile.map(|(_, tile, ..)| tile),
        tile.map(|(_, _, on, _)| on),
        tile.and_then(|(.., since)| since),
    ])?;
    Ok(())
}

fn about_of(r: &Row<'_>) -> rusqlite::Result<ThreadAbout> {
    let question: Option<i64> = r.get(2)?;
    let board: Option<i64> = r.get(3)?;
    let tile: Option<u32> = r.get(4)?;
    let from = match (question, board.zip(tile)) {
        (Some(id), _) => AboutFrom::Question(id),
        (None, Some((board, tile))) => AboutFrom::Tile {
            board,
            tile,
            on: r.get::<_, Option<String>>(5)?.unwrap_or_default().into(),
            since: r.get::<_, Option<String>>(6)?.map(Into::into),
        },
        (None, None) => AboutFrom::Query,
    };
    Ok(ThreadAbout {
        name: r.get::<_, String>(0)?.into(),
        sql: r.get::<_, String>(1)?.into(),
        from,
    })
}

/// Writes `turn`'s steps under kept turn `id`.
fn add_steps(tx: &Transaction<'_>, id: i64, turn: &ThreadTurn) -> Result<()> {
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
