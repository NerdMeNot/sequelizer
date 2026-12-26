//! Running a statement and reading its rows a page at a time.
//!
//! A statement left open keeps every other program from writing to the
//! file, so none is: each read goes a little further than was asked, keeps
//! what it saw and lets the file go. Most results are whole after the
//! first; for the rest the query runs again and skips what is known.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension as _, Statement};
use sequelizer_context::Name;
use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;
use sequelizer_engine::result::{Cell, Origin, Page, ResultColumn};

use crate::catalog::Row;
use crate::error::refused;
use crate::sql::{ANY, body, first_word};
use crate::value::text;
use crate::{Error, MAIN, Result, Sqlite};

/// Text of rows already read, kept for going back.
const KEPT_BYTES: usize = 32 * 1024 * 1024;

/// How far a read goes on past what was asked: whichever comes first.
const AHEAD: Duration = Duration::from_millis(100);
const AHEAD_BYTES: usize = 8 * 1024 * 1024;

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
    connection: &'c Connection,
    columns: Box<[ResultColumn]>,
    /// The query, to run again; `None` for a statement that may run once.
    query: Option<Box<str>>,
    kept: VecDeque<Page>,
    kept_bytes: usize,
    /// Rows read so far, from the first.
    taken: u64,
    len: Option<u64>,
}

impl std::fmt::Debug for OpenRows<'_> {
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
        open(&self.person, sql)
    }

    /// A query's columns and first rows, read where nothing can be written
    /// and apart from the person's transaction.
    pub fn read_only_rows(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        let query = only_select(&self.side, sql)?;
        let mut rows = OpenRows::of_query(&self.side, sql, query)?;
        let page = rows.fetch(0, count)?;
        Ok((rows.columns, page))
    }
}

/// A result's column found: its numbers, its table and its name there.
pub type Named = (Origin, Name, Box<str>);

impl Sqlite {
    /// The names of `origins`, those still there.
    pub fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>> {
        let mut named = self.side.prepare(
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

fn open<'c>(connection: &'c Connection, sql: &str) -> Result<Ran<'c>> {
    let mut statement = prepared(connection, sql)?;
    if is_query(&statement, sql) {
        return OpenRows::of_query(connection, sql, statement)
            .map(|rows| Ran::Rows(Box::new(rows)));
    }
    if statement.column_count() == 0 {
        let rows = statement.execute([])?;
        let changes = matches!(
            &*first_word(sql),
            "INSERT" | "UPDATE" | "DELETE" | "REPLACE" | "WITH"
        );
        // Of any other statement it is what the last change changed.
        return Ok(Ran::Done {
            rows: changes.then(|| rows.try_into().unwrap_or(u64::MAX)),
        });
    }
    // It ran once, whatever it did: its rows are all kept.
    let mut rows = OpenRows::blank(connection, None);
    rows.take(statement, u64::MAX)?;
    Ok(Ran::Rows(Box::new(rows)))
}

/// A result's columns as the statement says them. One that is worked out
/// has no type yet.
fn columns_of(connection: &Connection, statement: &Statement<'_>) -> Result<Box<[ResultColumn]>> {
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

impl<'c> OpenRows<'c> {
    fn blank(connection: &'c Connection, query: Option<Box<str>>) -> Self {
        Self {
            connection,
            columns: Box::new([]),
            query,
            kept: VecDeque::new(),
            kept_bytes: 0,
            taken: 0,
            len: None,
        }
    }

    fn of_query(connection: &'c Connection, sql: &str, statement: Statement<'_>) -> Result<Self> {
        let mut rows = Self::blank(connection, Some(body(sql).into()));
        // A page's worth, and as far past it as is quick.
        rows.take(statement, 1)?;
        Ok(rows)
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
        if self.kept.front().map_or(self.taken, |page| page.start) > start {
            self.kept.clear();
            self.kept_bytes = 0;
            self.taken = 0;
        }
        while self.taken < end && self.len.is_none_or(|len| self.taken < len) {
            let Some(query) = &self.query else { break };
            let statement = self.connection.prepare(query)?;
            self.forget_before(start);
            self.take(statement, end)?;
        }
        let cells = (start..end.min(self.taken)).flat_map(|row| self.row(row));
        Ok(Page::from_cells(start, self.columns.len(), cells)?)
    }

    /// One row already read.
    fn row(&self, row: u64) -> impl Iterator<Item = Option<&str>> {
        let at = self
            .kept
            .partition_point(|page| page.start.saturating_add(rows_in(page)) <= row);
        let page = self.kept.get(at);
        let within = page.and_then(|page| usize::try_from(row.checked_sub(page.start)?).ok());
        (0..self.columns.len()).map(move |column| match page?.cell(within?, column)? {
            // One character past the limit still says it was cut.
            Cell::Text { text, .. } => Some(text),
            Cell::Null => None,
        })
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
    /// that is quick. The statement ends here, and the file is free again.
    fn take(&mut self, mut statement: Statement<'_>, end: u64) -> Result<()> {
        let first = self.columns.is_empty();
        if first {
            self.columns = columns_of(self.connection, &statement)?;
        }
        let width = self.columns.len();
        let mut seen = vec![Seen::Nothing; if first { width } else { 0 }];
        let started = Instant::now();
        let (mut spare, mut read) = (String::new(), 0_usize);
        let mut page = Page::new(self.taken, width);
        let mut at = 0_u64;
        let mut rows = statement.raw_query();
        let ended = loop {
            let Some(row) = rows.next()? else { break true };
            at += 1;
            if at <= self.taken {
                continue;
            }
            for column in 0..width {
                let value = row.get_ref(column)?;
                let shown = text(value, false, &mut spare);
                if let Some(seen) = seen.get_mut(column) {
                    *seen = seen.and(Seen::of(value.data_type(), shown.unwrap_or_default()));
                }
                page.push(shown)?;
            }
            self.taken = at;
            if rows_in(&page) < PIECE {
                continue;
            }
            read = read.saturating_add(page.weight());
            self.keep(std::mem::replace(&mut page, Page::new(at, width)));
            if at >= end && (started.elapsed() > AHEAD || read > AHEAD_BYTES) {
                break false;
            }
        };
        self.keep(page);
        if ended {
            self.len = Some(self.taken);
        }
        for (column, seen) in self.columns.iter_mut().zip(seen) {
            if column.type_name.is_empty() {
                column.type_name = seen.type_name().into();
                column.numeric = matches!(seen, Seen::Integers | Seen::Numbers);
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
        let counted: i64 = self.connection.query_row(&sql, [], |row| row.get(0))?;
        let counted = u64::try_from(counted).unwrap_or(0);
        self.len = Some(counted);
        Ok(counted)
    }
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
