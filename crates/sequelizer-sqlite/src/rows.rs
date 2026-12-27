//! Running a statement and reading its rows a page at a time.
//!
//! A statement left open keeps every other program from writing to the
//! file, so none is: each read goes a little further than was asked, keeps
//! what it saw and lets the file go. Most results are whole after the
//! first; for the rest the query runs again and skips what is known. A
//! server elsewhere is read the same way ([`Source::stream`]).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rusqlite::types::{Type, ValueRef};
use rusqlite::{Connection, OptionalExtension as _, Statement};
use sequelizer_context::Name;
use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;
use sequelizer_engine::result::{Cell, KEPT_ONCE, Origin, Page, ResultColumn, past_kept};

use crate::error::refused;
use crate::here::give;
use crate::keys::count;
use crate::source::{Row, Source, Takes, Values};
use crate::sql::{ANY, body, first_word};
use crate::value::text;
use crate::{Error, File, MAIN, Result, Sqlite};

/// Text of rows already read, kept for going back.
const KEPT_BYTES: usize = 32 * 1024 * 1024;

/// How far a read goes on past what was asked: whichever comes first.
const AHEAD: Duration = Duration::from_millis(100);
const AHEAD_BYTES: usize = 8 * 1024 * 1024;

/// Rows in a piece of what is kept.
const PIECE: u64 = 1024;

/// What running a statement gave.
#[derive(Debug)]
pub enum Ran<'c, S = File> {
    Rows(Box<OpenRows<'c, S>>),
    /// No rows: how many the statement changed, when it changes any.
    Done {
        rows: Option<u64>,
    },
}

/// A result being browsed.
pub struct OpenRows<'c, S = File> {
    source: &'c S,
    columns: Box<[ResultColumn]>,
    /// The query, to run again; `None` for a statement that may run once.
    query: Option<Box<str>>,
    kept: VecDeque<Page>,
    kept_bytes: usize,
    /// Rows read so far, from the first.
    taken: u64,
    /// How many of them were kept, where it was too much for all.
    held: Option<u64>,
    len: Option<u64>,
}

impl<S> std::fmt::Debug for OpenRows<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRows")
            .field("columns", &self.columns.len())
            .field("taken", &self.taken)
            .finish_non_exhaustive()
    }
}

impl Sqlite {
    /// Runs one statement as the person.
    pub fn run(&self, sql: &str) -> Result<Ran<'_>> {
        open(&self.source, sql)
    }

    /// A query's columns and first rows, read where nothing can be written
    /// and apart from the person's transaction.
    pub fn read_only_rows(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        let side = &self.source.side;
        let mut query = only_select(side, sql)?;
        OpenRows::once(&self.source, count.into(), |takes| {
            give(side, &mut query, 0, takes)
        })?
        .first(count)
    }
}

/// A result's column found: its numbers, its table and its name there.
pub type Found = (Origin, Name, Box<str>);

impl Sqlite {
    /// The names of `origins`, those still there.
    pub fn origins(&self, origins: &[Origin]) -> Result<Vec<Found>> {
        let mut named = self.source.side.prepare(
            "SELECT s.name, c.name FROM sqlite_schema s, pragma_table_xinfo(s.name) c \
             WHERE s.rowid = ?1 AND c.cid = ?2",
        )?;
        let mut found = Vec::new();
        for origin in origins {
            let read = |row: &rusqlite::Row<'_>| {
                let table: String = row.get(0)?;
                Ok((*origin, Name::new(MAIN, &table), row.get(1)?))
            };
            found.extend(named.query_row(*origin, read).optional()?);
        }
        Ok(found)
    }
}

/// `sql` prepared, if it is one query and changes nothing.
pub(crate) fn only_select<'c>(connection: &'c Connection, sql: &str) -> Result<Statement<'c>> {
    let not_one = || refused("only one SELECT can be read here");
    if sequelizer_sql::statements(Dialect::Sqlite, sql).len() != 1 {
        return Err(not_one());
    }
    let statement = prepared(connection, sql)?;
    if is_query(&statement, sql) {
        Ok(statement)
    } else {
        Err(not_one())
    }
}

fn is_query(statement: &Statement<'_>, sql: &str) -> bool {
    statement.readonly()
        && statement.column_count() > 0
        && matches!(&*first_word(sql), "SELECT" | "WITH" | "VALUES")
}

fn prepared<'c>(connection: &'c Connection, sql: &str) -> Result<Statement<'c>> {
    let statement = connection.prepare(sql)?;
    if statement.parameter_count() > 0 {
        // SQLite would take each for NULL without a word.
        return Err(Error::Unexpected(
            "the statement has parameters: put values in their place to run it".into(),
        ));
    }
    Ok(statement)
}

fn open<'c>(file: &'c File, sql: &str) -> Result<Ran<'c>> {
    let mut statement = prepared(&file.person, sql)?;
    if is_query(&statement, sql) {
        let rows = OpenRows::start(file, sql, |takes| {
            give(&file.person, &mut statement, 0, takes)
        });
        return rows.map(|rows| Ran::Rows(Box::new(rows)));
    }
    if statement.column_count() == 0 {
        let rows = statement.execute([])?;
        // Of any other statement it is what the last change changed.
        return Ok(Ran::Done {
            rows: changes(sql).then(|| rows.try_into().unwrap_or(u64::MAX)),
        });
    }
    // It ran once, whatever it did: its rows are kept, up to `KEPT_ONCE`.
    let rows = OpenRows::once(file, u64::MAX, |takes| {
        give(&file.person, &mut statement, 0, takes)
    })?;
    Ok(Ran::Rows(Box::new(rows)))
}

/// Whether the statement is one that changes rows, and says how many.
#[must_use]
pub fn changes(sql: &str) -> bool {
    matches!(
        &*first_word(sql),
        "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH"
    )
}

/// A result's columns as the statement says them. One that is worked out
/// has no type yet.
pub(crate) fn columns_of(
    connection: &Connection,
    statement: &Statement<'_>,
) -> Result<Vec<ResultColumn>> {
    let mut place = connection.prepare(PLACE)?;
    statement
        .columns_with_metadata()
        .zip(statement.columns())
        .map(|(from, column)| {
            let type_name = column.decl_type().unwrap_or_default();
            let from = match (from.database_name(), from.table_name(), from.origin_name()) {
                (Some(MAIN), Some(table), Some(column)) => place
                    .query_row([table, column], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()?,
                _ => None,
            };
            Ok(ResultColumn {
                name: column.name().into(),
                numeric: Family::of(type_name) == Family::Number,
                type_name: type_name.into(),
                from,
            })
        })
        .collect()
}

/// A column's numbers: its table's row in the file's own list, and its
/// place in the table.
const PLACE: &str = "SELECT s.rowid, c.cid FROM sqlite_schema s, pragma_table_xinfo(s.name) c \
     WHERE s.type = 'table' AND s.name = ?1 AND c.name = ?2";

/// What the values of a column without a type are, from those seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    Nothing,
    Integers,
    Numbers,
    Days,
    Times,
    Words,
    Bytes,
}

impl Seen {
    fn and(self, value: Self) -> Self {
        match (self, value) {
            (one, Self::Nothing) | (Self::Nothing, one) => one,
            (one, other) if one == other => one,
            (Self::Integers | Self::Numbers, Self::Integers | Self::Numbers) => Self::Numbers,
            (Self::Days | Self::Times, Self::Days | Self::Times) => Self::Times,
            _ => Self::Words,
        }
    }

    fn of(kind: Type, text: &str) -> Self {
        match kind {
            Type::Null => Self::Nothing,
            Type::Integer => Self::Integers,
            Type::Real => Self::Numbers,
            Type::Blob => Self::Bytes,
            Type::Text if is_day(text) => Self::Days,
            Type::Text if is_time(text) => Self::Times,
            Type::Text => Self::Words,
        }
    }

    const fn type_name(self) -> &'static str {
        match self {
            Self::Nothing => ANY,
            Self::Integers => "INTEGER",
            Self::Numbers => "REAL",
            Self::Days => "DATE",
            Self::Times => "DATETIME",
            Self::Words => "TEXT",
            Self::Bytes => "BLOB",
        }
    }
}

/// `2026-01-31`.
pub(crate) fn is_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(at, byte)| match at {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// `2026-01-31 08:00`, or with a `T`, and whatever follows.
pub(crate) fn is_time(text: &str) -> bool {
    text.get(..10).is_some_and(is_day)
        && matches!(text.as_bytes().get(10), Some(b' ' | b'T'))
        && text.as_bytes().get(13) == Some(&b':')
}

/// A read under way: rows go into pages until there are enough.
struct Reading {
    /// `None` until the query has said them.
    columns: Option<Vec<ResultColumn>>,
    seen: Vec<Seen>,
    page: Page,
    pages: Vec<Page>,
    /// Rows read, from the query's first.
    at: u64,
    /// Read at least this far.
    end: u64,
    read: usize,
    /// It may run only once: read to its end, keeping what there is room for.
    is_once: bool,
    held: Option<u64>,
    started: Instant,
    spare: String,
}

impl Takes for Reading {
    fn columns(&mut self, columns: Vec<ResultColumn>) {
        self.page = Page::new(self.at, columns.len());
        self.seen = vec![Seen::Nothing; columns.len()];
        self.columns = Some(columns);
    }

    fn row(&mut self, values: &dyn Values) -> Result<bool> {
        if self.held.is_some() {
            self.at += 1;
            return Ok(self.at < self.end);
        }
        for (column, seen) in self.seen.iter_mut().enumerate() {
            let value = values.value(column)?;
            let shown = text(value, false, &mut self.spare);
            *seen = seen.and(Seen::of(value.data_type(), shown.unwrap_or_default()));
            self.page.push(shown)?;
        }
        self.at += 1;
        let is_enough = self.at >= self.end;
        if rows_in(&self.page) < PIECE {
            // A read that waits on a server is slow in the middle of a piece.
            return Ok(!(is_enough && self.started.elapsed() > AHEAD));
        }
        self.read = self.read.saturating_add(self.page.weight());
        let next = Page::new(self.at, self.seen.len());
        self.pages.push(std::mem::replace(&mut self.page, next));
        if self.is_once && self.read > KEPT_ONCE {
            self.held = Some(self.at);
        }
        Ok(!(is_enough && (self.started.elapsed() > AHEAD || self.read > AHEAD_BYTES)))
    }
}

impl<'c, S: Source> OpenRows<'c, S> {
    fn blank(source: &'c S, query: Option<Box<str>>) -> Self {
        Self {
            source,
            columns: Box::new([]),
            query,
            kept: VecDeque::new(),
            kept_bytes: 0,
            taken: 0,
            held: None,
            len: None,
        }
    }

    /// A query's rows, `read` being its first run: a page's worth, and as
    /// far past it as is quick.
    pub fn start(
        source: &'c S,
        sql: &str,
        read: impl FnOnce(&mut dyn Takes) -> Result<bool>,
    ) -> Result<Self> {
        let mut rows = Self::blank(source, Some(body(sql).into()));
        rows.take(1, read)?;
        Ok(rows)
    }

    /// The rows of a statement that may run only once: `end` of them.
    pub fn once(
        source: &'c S,
        end: u64,
        read: impl FnOnce(&mut dyn Takes) -> Result<bool>,
    ) -> Result<Self> {
        let mut rows = Self::blank(source, None);
        rows.take(end, read)?;
        Ok(rows)
    }

    /// The columns and the first `count` rows, for who wants no more.
    pub fn first(mut self, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        let page = self.fetch(0, count)?;
        Ok((self.columns, page))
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

    /// Rows `start..start + count`: fewer at the end.
    pub fn fetch(&mut self, start: u64, count: u32) -> Result<Page> {
        let end = start.saturating_add(count.into());
        if let Some(held) = self.held.filter(|held| end.min(self.taken) > *held) {
            return Err(Error::Unexpected(past_kept(held)));
        }
        if self.kept.front().map_or(self.taken, |page| page.start) > start {
            self.kept.clear();
            self.kept_bytes = 0;
            self.taken = 0;
        }
        while self.taken < end && self.len.is_none_or(|len| self.taken < len) {
            let Some(query) = &self.query else { break };
            // The rows are let go of meanwhile, and the query with them.
            let (source, query, skip) = (self.source, query.clone(), self.taken);
            self.forget_before(start);
            self.take(end, |takes| source.stream(&query, skip, takes))?;
        }
        let cells = (start..end.min(self.taken)).flat_map(|row| self.row(row));
        Ok(Page::of_held(start, self.columns.len(), cells)?)
    }

    /// One row already read.
    fn row(&self, row: u64) -> impl Iterator<Item = Cell<'_>> {
        let at = self
            .kept
            .partition_point(|page| page.start.saturating_add(rows_in(page)) <= row);
        let page = self.kept.get(at);
        let within = page.and_then(|page| usize::try_from(row.checked_sub(page.start)?).ok());
        (0..self.columns.len()).map_while(move |column| page?.cell(within?, column))
    }

    /// Lets go of what is before `start`, while there is too much.
    fn forget_before(&mut self, start: u64) {
        while self.kept_bytes > KEPT_BYTES
            && self
                .kept
                .front()
                .is_some_and(|page| page.start.saturating_add(rows_in(page)) <= start)
        {
            if let Some(page) = self.kept.pop_front() {
                self.kept_bytes = self.kept_bytes.saturating_sub(page.weight());
            }
        }
    }

    /// Reads on from what is known until `end`, and past it for as long as
    /// that is quick. Nothing is held by the end of it.
    fn take(&mut self, end: u64, read: impl FnOnce(&mut dyn Takes) -> Result<bool>) -> Result<()> {
        let mut reading = Reading {
            columns: None,
            seen: Vec::new(),
            page: Page::new(self.taken, 0),
            pages: Vec::new(),
            at: self.taken,
            end,
            read: 0,
            is_once: self.query.is_none(),
            held: None,
            started: Instant::now(),
            spare: String::new(),
        };
        let ended = read(&mut reading)?;
        for page in reading.pages {
            self.keep(page);
        }
        self.keep(reading.page);
        self.taken = reading.at;
        self.held = reading.held;
        if ended {
            self.len = Some(self.taken);
        }
        if let Some(columns) = reading.columns.filter(|_| self.columns.is_empty()) {
            self.columns = columns.into();
            for (column, seen) in self.columns.iter_mut().zip(reading.seen) {
                if column.type_name.is_empty() {
                    column.type_name = seen.type_name().into();
                    column.numeric = matches!(seen, Seen::Integers | Seen::Numbers);
                }
            }
        }
        Ok(())
    }

    fn keep(&mut self, page: Page) {
        if page.rows() > 0 {
            self.kept_bytes = self.kept_bytes.saturating_add(page.weight());
            self.kept.push_back(page);
        }
    }

    /// Every row, counted by `SQLite` rather than read here.
    pub fn count(&mut self) -> Result<u64> {
        if let Some(len) = self.len {
            return Ok(len);
        }
        let Some(query) = &self.query else {
            return Ok(self.taken);
        };
        let sql = format!("SELECT count(*) FROM (\n{query}\n)");
        let counted = count(&self.source.read_theirs(&sql)?);
        self.len = Some(counted);
        Ok(counted)
    }
}

/// A value whole, as text; `None` is NULL.
#[must_use]
pub fn value_text(value: ValueRef<'_>) -> Option<Box<str>> {
    text(value, true, &mut String::new()).map(Box::from)
}

/// A value as the grid shows it: a long one cut. `spare` is room to write
/// one in, used again for the next.
pub fn value_shown<'v>(value: ValueRef<'v>, spare: &'v mut String) -> Option<&'v str> {
    text(value, false, spare)
}

fn rows_in(page: &Page) -> u64 {
    u64::try_from(page.rows()).unwrap_or(u64::MAX)
}

/// Every row of a short read of Sequelizer's own, or of a query's first
/// `limit` rows, whole values as text.
pub(crate) fn read_text(
    connection: &Connection,
    sql: &str,
    limit: Option<usize>,
) -> Result<Vec<Row>> {
    let mut statement = connection.prepare(sql)?;
    all_text(&mut statement, limit)
}

pub(crate) fn all_text(statement: &mut Statement<'_>, limit: Option<usize>) -> Result<Vec<Row>> {
    let width = statement.column_count();
    let mut rows = statement.raw_query();
    let (mut read, mut spare) = (Vec::new(), String::new());
    while limit.is_none_or(|limit| read.len() < limit) {
        let Some(row) = rows.next()? else { break };
        read.push(
            (0..width)
                .map(|at| Ok(text(row.get_ref(at)?, true, &mut spare).map(Box::from)))
                .collect::<Result<Row>>()?,
        );
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_times_are_told_from_words() {
        assert!(is_day("2026-01-31") && !is_day("2026-1-31") && !is_day("2026-01-31 "));
        assert!(is_time("2026-01-31T08:00:00Z") && is_time("2026-01-31 08:00"));
        assert!(!is_time("2026-01-31, a Saturday") && !is_time("é026-01-31 08:00"));
        let of = |texts: &[&str]| {
            texts
                .iter()
                .fold(Seen::Nothing, |seen, t| seen.and(Seen::of(Type::Text, t)))
        };
        assert_eq!(of(&["2026-01-31", "2026-01-31 08:00"]), Seen::Times);
        assert_eq!(of(&["2026-01-31", "soon"]), Seen::Words);
        assert_eq!(Seen::Integers.and(Seen::Numbers), Seen::Numbers);
    }
}
