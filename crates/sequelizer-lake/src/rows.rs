//! Running a statement and reading its rows a page at a time.
//!
//! `DuckDB` gives rows as they are worked out, forwards only. What was
//! read is kept, up to a budget, so going back is free; past the budget
//! the query runs again from its start. Every value comes as text, cut on
//! the way to what a page keeps.

use std::collections::VecDeque;
use std::fmt::Write as _;

use duckdb::arrow::array::{Array, ArrayRef, StringArray, StructArray};
use duckdb::arrow::util::display::{ArrayFormatter, FormatOptions};
use sequelizer_engine::filter::Family;
use sequelizer_engine::result::{CELL_LIMIT, Cell, KEPT_ONCE, Page, ResultColumn, past_kept};

use crate::catalog::Row;
use crate::sql::{body, first_word};
use crate::{Error, Lake, Result};

/// Text of rows already read, kept for going back.
const KEPT_BYTES: usize = 32 * 1024 * 1024;

/// What running a statement gave.
#[derive(Debug)]
pub enum Ran<'c> {
    /// Rows, open until this is dropped or another statement runs.
    Rows(Box<OpenRows<'c>>),
    /// No rows: how many the statement changed, when it says.
    Done { rows: Option<u64> },
}

/// A result being browsed.
pub struct OpenRows<'c> {
    /// `None` once it was let go so something else could run: a connection
    /// has one open result at a time.
    statement: Option<duckdb::Statement<'c>>,
    columns: Box<[ResultColumn]>,
    /// The query, to count or to run again; `None` for a statement that
    /// may only run once.
    query: Option<Box<str>>,
    connection: &'c duckdb::Connection,
    kept: VecDeque<Page>,
    kept_bytes: usize,
    /// Rows taken from the statement so far.
    taken: u64,
    /// How many of them were kept, where it was too much for all.
    held: Option<u64>,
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

impl Lake {
    /// Runs one statement as the person and leaves its rows open.
    pub fn run(&self, sql: &str) -> Result<Ran<'_>> {
        let word = first_word(sql);
        let ran = open(&self.person, sql, &word);
        self.note_transaction(&word, &ran);
        ran
    }
}

/// Runs `sql` on `connection`.
pub(crate) fn open<'c>(
    connection: &'c duckdb::Connection,
    sql: &str,
    word: &str,
) -> Result<Ran<'c>> {
    let reads = matches!(
        word,
        "SELECT" | "FROM" | "WITH" | "VALUES" | "TABLE" | "PIVOT" | "UNPIVOT"
    );
    if reads {
        match described(connection, sql) {
            Ok(columns) => {
                return OpenRows::of_query(connection, sql, columns)
                    .map(|rows| Ran::Rows(Box::new(rows)));
            }
            // `WITH … INSERT`: it can't be described, and runs as written.
            Err(error) if word == "WITH" && is_parser(&error) => {}
            Err(error) => return Err(error),
        }
    }
    OpenRows::of_statement(connection, sql, word)
}

fn is_parser(error: &Error) -> bool {
    error.failure().is_some_and(|f| &*f.kind == "Parser")
}

const DESCRIBE: &str = "DESCRIBE ";

/// A query's columns, by name and type; nothing runs.
pub(crate) fn described(connection: &duckdb::Connection, sql: &str) -> Result<Box<[ResultColumn]>> {
    let describe = format!("{DESCRIBE}{}", body(sql));
    let read = || -> duckdb::Result<Vec<(String, String)>> {
        connection
            .prepare(&describe)?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    };
    Ok(read()
        .map_err(|error| Error::from(error).after(DESCRIBE.len()))?
        .into_iter()
        .map(|(name, type_name)| column(&name, &type_name))
        .collect())
}

fn column(name: &str, type_name: &str) -> ResultColumn {
    ResultColumn {
        name: name.into(),
        numeric: Family::of(type_name) == Family::Number,
        type_name: type_name.into(),
        from: None,
    }
}

/// The query with every value as text, cut to one character more than a
/// page keeps, so a page knows it was cut.
pub(crate) fn as_text(sql: &str, columns: usize, limit: Option<usize>) -> Result<String> {
    let mut text = String::from("SELECT ");
    for at in 0..columns {
        let comma = if at == 0 { "" } else { ", " };
        match limit {
            Some(limit) => write!(text, "{comma}left(CAST(c{at} AS VARCHAR), {limit})"),
            None => write!(text, "{comma}CAST(c{at} AS VARCHAR)"),
        }
        .map_err(|_| unwritten())?;
    }
    let names: Vec<String> = (0..columns).map(|at| format!("c{at}")).collect();
    // On lines of its own: it may end in a comment.
    write!(text, " FROM (\n{}\n) AS q({})", body(sql), names.join(", "))
        .map_err(|_| unwritten())?;
    Ok(text)
}

fn unwritten() -> Error {
    Error::Unexpected("writing a statement".into())
}

impl<'c> OpenRows<'c> {
    fn of_query(
        connection: &'c duckdb::Connection,
        sql: &str,
        columns: Box<[ResultColumn]>,
    ) -> Result<Self> {
        Ok(Self {
            statement: Some(streaming(connection, sql, columns.len())?),
            columns,
            query: Some(body(sql).into()),
            connection,
            kept: VecDeque::new(),
            kept_bytes: 0,
            taken: 0,
            held: None,
            len: None,
        })
    }

    fn of_statement(connection: &'c duckdb::Connection, sql: &str, word: &str) -> Result<Ran<'c>> {
        let mut statement = connection.prepare(sql)?;
        if statement.parameter_count() > 0 {
            return Err(Error::Unexpected(
                "the statement has parameters: put values in their place to run it".into(),
            ));
        }
        let schema = statement.stream_arrow([])?.get_schema();
        let columns: Box<[ResultColumn]> = schema
            .fields()
            .iter()
            .map(|field| column(field.name(), &field.data_type().to_string()))
            .collect();
        let mut rows = Self {
            statement: Some(statement),
            columns,
            query: None,
            connection,
            kept: VecDeque::new(),
            kept_bytes: 0,
            taken: 0,
            held: None,
            len: None,
        };
        let only = match &*rows.columns {
            [column] => Some(&*column.name),
            [] => Some(""),
            _ => None,
        };
        let changes = matches!(
            word,
            "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "WITH" | "COPY"
        );
        match only {
            Some("Count") if changes => {
                let page = rows.fetch(0, 1)?;
                let count = match page.cell(0, 0) {
                    Some(Cell::Text { text, .. }) => text.parse().ok(),
                    _ => None,
                };
                Ok(Ran::Done { rows: count })
            }
            Some("Success" | "Count" | "") => {
                // To its end, so whatever fails there is told.
                while rows.take()? {}
                Ok(Ran::Done { rows: None })
            }
            _ => Ok(Ran::Rows(Box::new(rows))),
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

    /// Rows `start..start + count`: fewer at the end.
    pub fn fetch(&mut self, start: u64, count: u32) -> Result<Page> {
        let behind = self.kept.front().map_or(self.taken, |page| page.start) > start;
        let end = start.saturating_add(count.into());
        let ended = self.statement.is_none() && self.len.is_none_or(|len| self.taken < len);
        if behind || (ended && self.taken < end) {
            self.again()?;
        }
        while self.taken < end && self.len.is_none_or(|len| self.taken < len) {
            self.forget_before(start);
            if !self.take()? {
                break;
            }
        }
        if let Some(held) = self.held.filter(|held| end.min(self.taken) > *held) {
            return Err(Error::Unexpected(past_kept(held)));
        }
        let cells = (start..end.min(self.taken)).flat_map(|row| self.row(row));
        Ok(Page::of_held(start, self.columns.len(), cells)?)
    }

    /// One row already taken.
    fn row(&self, row: u64) -> impl Iterator<Item = Cell<'_>> {
        let at = self
            .kept
            .partition_point(|page| page.start.saturating_add(rows_in(page)) <= row);
        let page = self.kept.get(at);
        let within = page.and_then(|page| usize::try_from(row.checked_sub(page.start)?).ok());
        (0..self.columns.len()).map_while(move |column| page?.cell(within?, column))
    }

    /// Lets the connection go for something else to run on it; the rows
    /// kept stay, and the query runs again if more are asked for. `false`
    /// when it can't: a statement that may run only once is read to its
    /// end first, unless that fails.
    pub fn pause(&mut self) -> bool {
        if self.query.is_none() {
            while matches!(self.take(), Ok(true)) {}
        }
        self.statement = None;
        self.query.is_some() || self.len.is_some()
    }

    /// The query from its start, for rows no longer kept.
    fn again(&mut self) -> Result<()> {
        let Some(query) = &self.query else {
            return Err(Error::Unexpected(
                "these rows are gone: the statement ran once".into(),
            ));
        };
        // Let go first: the new one can't open while the old one is.
        self.statement = None;
        self.statement = Some(streaming(self.connection, query, self.columns.len())?);
        self.kept.clear();
        self.kept_bytes = 0;
        self.taken = 0;
        Ok(())
    }

    /// Lets go of what is before `start`, while there is too much. What a
    /// statement gave that can't run again stays, up to [`KEPT_ONCE`].
    fn forget_before(&mut self, start: u64) {
        while self.query.is_some()
            && self.kept_bytes > KEPT_BYTES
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

    /// The next rows `DuckDB` has; `false` at the end.
    fn take(&mut self) -> Result<bool> {
        let batch = match &mut self.statement {
            Some(statement) => statement.step()?,
            None => None,
        };
        let Some(batch) = batch else {
            self.len = Some(self.taken);
            self.statement = None;
            return Ok(false);
        };
        // It can't run again: read to its end all the same.
        if self.query.is_none() && self.kept_bytes > KEPT_ONCE {
            self.held.get_or_insert(self.taken);
            let more = u64::try_from(batch.len()).unwrap_or(u64::MAX);
            self.taken = self.taken.saturating_add(more);
            return Ok(true);
        }
        let page = page_of(&batch, self.taken)?;
        self.taken = self.taken.saturating_add(rows_in(&page));
        self.kept_bytes = self.kept_bytes.saturating_add(page.weight());
        self.kept.push_back(page);
        Ok(true)
    }

    /// Every row, counted by `DuckDB` rather than read here.
    pub fn count(&mut self) -> Result<u64> {
        if let Some(len) = self.len {
            return Ok(len);
        }
        let Some(query) = &self.query else {
            while self.take()? {}
            return Ok(self.taken);
        };
        let sql = format!("SELECT count(*) FROM (\n{query}\n)");
        self.statement = None;
        let counted: i64 = self.connection.query_row(&sql, [], |row| row.get(0))?;
        let counted = u64::try_from(counted).unwrap_or(0);
        self.len = Some(counted);
        Ok(counted)
    }
}

/// The query's rows as text, open to be read.
fn streaming<'c>(
    connection: &'c duckdb::Connection,
    sql: &str,
    columns: usize,
) -> Result<duckdb::Statement<'c>> {
    let mut statement = connection.prepare(&as_text(sql, columns, Some(CELL_LIMIT + 1))?)?;
    drop(statement.stream_arrow([])?);
    Ok(statement)
}

fn rows_in(page: &Page) -> u64 {
    u64::try_from(page.rows()).unwrap_or(u64::MAX)
}

/// A batch as a page: its text columns as they are, any other written the
/// way Arrow writes it.
fn page_of(batch: &StructArray, start: u64) -> Result<Page> {
    let options = FormatOptions::default();
    let columns = batch
        .columns()
        .iter()
        .map(|column| Values::of(column, &options))
        .collect::<Result<Vec<_>>>()?;
    let mut page = Page::new(start, columns.len());
    for row in 0..batch.len() {
        for column in &columns {
            match column {
                Values::Text(text) => {
                    page.push(text.is_valid(row).then(|| text.value(row)))?;
                }
                Values::Other(array, format) => {
                    if array.is_valid(row) {
                        page.push(Some(&format.value(row).to_string()))?;
                    } else {
                        page.push(None)?;
                    }
                }
            }
        }
    }
    Ok(page)
}

enum Values<'a> {
    Text(&'a StringArray),
    Other(&'a ArrayRef, ArrayFormatter<'a>),
}

impl<'a> Values<'a> {
    fn of(column: &'a ArrayRef, options: &FormatOptions<'a>) -> Result<Self> {
        if let Some(text) = column.as_any().downcast_ref::<StringArray>() {
            return Ok(Self::Text(text));
        }
        ArrayFormatter::try_new(column, options)
            .map(|format| Self::Other(column, format))
            .map_err(|error| Error::Unexpected(error.to_string().into()))
    }
}

/// Every row of a short read of Sequelizer's own, or of a query's first
/// `limit` rows, whole values as text.
pub(crate) fn read_text(
    connection: &duckdb::Connection,
    sql: &str,
    columns: usize,
    limit: Option<usize>,
) -> Result<Vec<Row>> {
    let mut statement = connection.prepare(&as_text(sql, columns, None)?)?;
    let mut rows = statement.query([])?;
    let mut read = Vec::new();
    while limit.is_none_or(|limit| read.len() < limit) {
        let Some(row) = rows.next()? else { break };
        read.push(
            (0..columns)
                .map(|at| Ok(row.get::<_, Option<String>>(at)?.map(Box::from)))
                .collect::<Result<_>>()?,
        );
    }
    Ok(read)
}

impl Lake {
    /// A query's columns and first rows, read where nothing can be written
    /// and apart from the person's transaction and open rows.
    pub fn read_only_rows(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        self.side.execute_batch("BEGIN TRANSACTION READ ONLY")?;
        let read = self.one_read(sql, count);
        self.side.execute_batch("ROLLBACK")?;
        read
    }

    fn one_read(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        // DuckDB runs the statements before the last as it prepares, so
        // one that ends the transaction could come first.
        crate::ai::only_select(&self.side, sql)?;
        let columns = described(&self.side, sql)?;
        let mut rows = OpenRows::of_query(&self.side, sql, columns)?;
        let page = rows.fetch(0, count)?;
        Ok((rows.columns, page))
    }
}
