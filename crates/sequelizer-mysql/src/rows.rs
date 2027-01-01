//! Running a statement and reading its rows a page at a time.
//!
//! A query's rows wait on the server until they are asked for, so a large
//! result never sits here. Whatever needs the connection meanwhile ends
//! it, and a page past what is kept then runs the query again.

use std::time::{Duration, Instant};

use sequelizer_context::Name;
use sequelizer_engine::Dialect;
use sequelizer_engine::kept::Kept;
use sequelizer_engine::result::{KEPT_ONCE, Origin, Page, ResultColumn, past_kept};

use crate::line::{Answer, Heard, Line, Lot};
use crate::sql::{body, first_word, is_query};
use crate::wire::{Column, garbled};
use crate::{Error, MAIN, MySql, Result, refused};

/// How far a read goes on past what was asked, to find the end of a short
/// result: whichever comes first.
const AHEAD: Duration = Duration::from_millis(100);
const AHEAD_BYTES: usize = 2 * 1024 * 1024;

/// Rows in a piece of what is kept.
const PIECE: u64 = 1024;

/// What running a statement gave.
#[derive(Debug)]
pub enum Ran<'c> {
    Rows(Box<OpenRows<'c>>),
    /// No rows: how many the statement changed, when it changes any.
    Done {
        rows: Option<u64>,
    },
}

/// A result being browsed.
pub struct OpenRows<'c> {
    server: &'c MySql,
    line: &'c Line,
    columns: Box<[ResultColumn]>,
    /// As the server describes them, for reading their values.
    said: Vec<Column>,
    /// The query, to run again; `None` for a statement that may run once.
    query: Option<Box<str>>,
    /// The rest of it, waiting.
    answer: Option<Answer<'c>>,
    /// The newest rows, until there are enough for a piece.
    filling: Page,
    kept: Kept,
    /// Rows read so far, from the first.
    taken: u64,
    /// How many of them were kept, where it was too much for all.
    held: Option<u64>,
    len: Option<u64>,
    spare: String,
}

impl std::fmt::Debug for OpenRows<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRows")
            .field("columns", &self.columns.len())
            .field("taken", &self.taken)
            .finish_non_exhaustive()
    }
}

/// A result's column found: its numbers, its table and its name there.
pub type Found = (Origin, Name, Box<str>);

/// Whether the statement is one that changes rows, and says how many.
fn changes(sql: &str) -> bool {
    matches!(
        &*first_word(sql),
        "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH" | "LOAD"
    )
}

impl MySql {
    /// Runs one statement as the person.
    pub fn run(&self, sql: &str) -> Result<Ran<'_>> {
        match &*first_word(sql) {
            "USE" => return self.stays(sql),
            "DELIMITER" => {
                return Err(refused(
                    "DELIMITER is a word of the mysql program, not of the server's. Take it out: \
                     where a procedure's body ends is found here without it",
                ));
            }
            _ => {}
        }
        let query = is_query(sql).then(|| Box::from(body(sql)));
        let mut answer = self.person.ask(body(sql), None)?;
        match answer.next().map_err(|error| error.in_statement(sql))? {
            Heard::Columns(said) => {
                let is_once = query.is_none();
                let mut rows = OpenRows::over(self, &self.person, (said, answer), query);
                if is_once {
                    // It ran once, whatever it did: its rows are kept, up to `KEPT_ONCE`.
                    rows.take(0, u64::MAX)?;
                }
                Ok(Ran::Rows(Box::new(rows)))
            }
            Heard::Done(done) => Ok(Ran::Done {
                rows: changes(sql).then_some(done.rows),
            }),
            Heard::Rows(_) | Heard::LetGo => Err(garbled()),
        }
    }

    /// `USE` of the database it is to is nothing; of another, everything
    /// this window shows would no longer be so.
    fn stays(&self, sql: &str) -> Result<Ran<'_>> {
        let named = body(sql).trim_start();
        let named = named.get(3..).unwrap_or_default();
        let named = named.trim().trim_matches('`').replace("``", "`");
        if named.eq_ignore_ascii_case(&self.database) {
            return Ok(Ran::Done { rows: None });
        }
        Err(refused(format!(
            "This window is to the database {}. Open {named} as a connection of its own, or write \
             its tables as {named}.table",
            self.database
        )))
    }

    /// A query's columns and first rows, read where nothing can be written
    /// and apart from the person's transaction.
    pub fn read_only_rows(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        only_select(sql)?;
        let mut answer = self.side.ask(body(sql), None)?;
        let Heard::Columns(said) = answer.next().map_err(|error| error.in_statement(sql))? else {
            return Err(garbled());
        };
        let mut rows = OpenRows::over(self, &self.side, (said, answer), None);
        let page = rows.fetch(0, count)?;
        Ok((rows.columns, page))
    }

    /// The names of `origins`, those still there.
    pub fn origins(&self, origins: &[Origin]) -> Result<Vec<Found>> {
        if origins.is_empty() {
            return Ok(Vec::new());
        }
        let mut tables: Vec<String> = origins.iter().map(|(table, _)| table.to_string()).collect();
        tables.sort_unstable();
        tables.dedup();
        let rows = self.side.rows(&format!(
            "SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND CRC32(TABLE_NAME) IN ({})",
            tables.join(", ")
        ))?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let (table, column) = (row.first()?.as_deref()?, row.get(1)?.as_deref()?);
                let origin = crate::wire::place(table, column);
                origins
                    .contains(&origin)
                    .then(|| (origin, Name::new(MAIN, table), column.into()))
            })
            .collect())
    }
}

/// Refuses all but one query that changes nothing.
pub(crate) fn only_select(sql: &str) -> Result<()> {
    if sequelizer_sql::statements(Dialect::MySql, sql).len() == 1 && is_query(sql) {
        Ok(())
    } else {
        Err(refused("only one SELECT can be read here"))
    }
}

impl<'c> OpenRows<'c> {
    fn over(
        server: &'c MySql,
        line: &'c Line,
        (said, answer): (Vec<Column>, Answer<'c>),
        query: Option<Box<str>>,
    ) -> Self {
        Self {
            server,
            line,
            // Both the reading and the grid keep them.
            columns: said
                .iter()
                .map(|column| column.clone().result(&server.database))
                .collect(),
            filling: Page::new(0, said.len()),
            kept: Kept::default(),
            said,
            query,
            answer: Some(answer),
            taken: 0,
            held: None,
            len: None,
            spare: String::new(),
        }
    }

    #[must_use]
    pub const fn columns(&self) -> &[ResultColumn] {
        &self.columns
    }

    /// How many rows there are, once the end was seen.
    #[must_use]
    pub const fn known_len(&self) -> Option<u64> {
        self.len
    }

    /// Lets the connection go: the next page that needs it runs the query
    /// again.
    pub fn pause(&mut self) {
        if self.query.is_some() {
            self.answer = None;
        }
    }

    /// Rows `start..start + count`: fewer at the end.
    pub fn fetch(&mut self, start: u64, count: u32) -> Result<Page> {
        let end = start.saturating_add(count.into());
        if let Some(held) = self.held.filter(|held| end.min(self.taken) > *held) {
            return Err(Error::Unexpected(past_kept(held)));
        }
        if self.kept.start().unwrap_or(self.taken) > start {
            self.kept.clear();
            self.taken = 0;
            self.filling = Page::new(0, self.said.len());
            self.answer = None;
        }
        if self.taken < end && self.len.is_none_or(|len| self.taken < len) {
            self.take(start, end)?;
        }
        let columns = self.columns.len();
        let cells = (start..end.min(self.taken)).flat_map(|row| self.kept.row(row, columns));
        Ok(Page::of_held(start, columns, cells)?)
    }

    /// Reads on from what is known until `end`, and past it for as long as
    /// that is quick, letting go of rows before `start` on the way.
    fn take(&mut self, start: u64, end: u64) -> Result<()> {
        let read = self.read_on(start, end);
        // What came before a failure is kept as well.
        self.settle();
        read
    }

    /// The rows being filled in are a piece of what is kept.
    fn settle(&mut self) {
        let next = Page::new(self.taken, self.said.len());
        self.kept.add(std::mem::replace(&mut self.filling, next));
    }

    fn read_on(&mut self, start: u64, end: u64) -> Result<()> {
        let started = Instant::now();
        let (mut ahead, mut skip) = (0, 0);
        loop {
            let mut answer = if let Some(answer) = self.answer.take() {
                answer
            } else {
                let Some(query) = &self.query else {
                    return Ok(());
                };
                let mut answer = self.line.ask(query, None)?;
                let Heard::Columns(said) = answer.next()? else {
                    return Err(garbled());
                };
                if said.len() != self.said.len() {
                    return Err(Error::Unexpected(
                        "other columns than before: the tables were changed. Run it again".into(),
                    ));
                }
                skip = self.taken;
                answer
            };
            let heard = if self.taken < end || skip > 0 {
                answer.next()?
            } else {
                let left = AHEAD.saturating_sub(started.elapsed());
                match answer.soon(left) {
                    Some(heard) if !left.is_zero() && ahead < AHEAD_BYTES => heard?,
                    Some(heard) => {
                        // Here already, so kept, and enough.
                        ahead = AHEAD_BYTES;
                        heard?
                    }
                    None => {
                        self.answer = Some(answer);
                        return Ok(());
                    }
                }
            };
            match heard {
                Heard::Rows(lot) => {
                    ahead = ahead.saturating_add(self.keep(&lot, &mut skip)?);
                    // What may run only once stays, up to `KEPT_ONCE`.
                    if self.query.is_some() {
                        self.kept.forget_before(start);
                    }
                    self.answer = Some(answer);
                    if self.taken >= end && ahead >= AHEAD_BYTES {
                        return Ok(());
                    }
                }
                Heard::Done(_) => {
                    self.len = Some(self.taken);
                    return Ok(());
                }
                // It waited too long to be read on.
                Heard::LetGo | Heard::Columns(_) => {}
            }
        }
    }

    /// Keeps a lot's rows but the first `skip`; how many bytes they were.
    fn keep(&mut self, lot: &Lot, skip: &mut u64) -> Result<usize> {
        let mut bytes = 0;
        for mut row in lot.rows() {
            if *skip > 0 {
                *skip -= 1;
                continue;
            }
            // It can't run again: read to its end all the same.
            if self.query.is_none() && self.kept.bytes() > KEPT_ONCE {
                self.held.get_or_insert(self.taken);
                self.taken += 1;
                continue;
            }
            if self.filling.row_count() >= PIECE {
                self.settle();
            }
            bytes += row.0.len();
            for column in &self.said {
                let value = row.cell().ok_or_else(garbled)?.bytes();
                self.filling
                    .push(value.map(|value| column.shown(value, &mut self.spare)))?;
            }
            self.taken += 1;
        }
        Ok(bytes)
    }

    /// Every row, counted by the server rather than read here.
    pub fn count(&mut self) -> Result<u64> {
        if let Some(len) = self.len {
            return Ok(len);
        }
        let Some(query) = &self.query else {
            return Ok(self.taken);
        };
        // Two columns may have one name in a result, and not in a table.
        let names: Vec<String> = (0..self.columns.len()).map(|at| format!("c{at}")).collect();
        let sql = format!(
            "WITH counted ({}) AS (\n{query}\n) SELECT count(*) FROM counted",
            names.join(", ")
        );
        let is_theirs = self.server.person.is_open();
        let elsewhere = (!is_theirs).then(|| self.server.side.rows(&sql));
        let rows = if let Some(Ok(rows)) = elsewhere {
            rows
        } else {
            // In their transaction, or of a table only their session has.
            self.pause();
            self.server.person.rows(&sql)?
        };
        let counted = number(&rows).ok_or_else(garbled)?;
        self.len = Some(counted);
        Ok(counted)
    }
}

/// The first column of the first row as a number, for a count.
pub(crate) fn number(rows: &[crate::Row]) -> Option<u64> {
    rows.first()?.first()?.as_deref()?.parse().ok()
}
