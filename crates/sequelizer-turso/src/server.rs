//! A server as what answers `SQLite`'s SQL: every trip counts, and so does
//! every row it reads, which its owner may be billed for.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rusqlite::types::{Value, ValueRef};
use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;
use sequelizer_engine::json;
use sequelizer_engine::result::{CELL_LIMIT, Page, ResultColumn};
use sequelizer_sql::statements;
use sequelizer_sqlite::sql::{body, first_word, name};
use sequelizer_sqlite::{
    Empty, Error, Made, Named, Result, Row, Source, Takes, refused, value_shown, value_text,
};
use tokio::runtime::Handle;
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::address::Address;
use crate::line::{Asked, Cut, Line, Whose};
use crate::wire::{Cells, Gave, Heard, Said, Step, When, batch, failure, garbled, heard, steps};

/// Rows counted one by one before the count is a guess.
const COUNTED: u64 = 1_000;

/// Rows asked for first, and at most, of a query's.
const FIRST: u64 = 1_000;
const MOST: u64 = 32_000;

/// Blocks of lines that may wait to be read here.
const WAITING: usize = 4;

/// How an answer that comes as it is made ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Whole,
    /// Enough was heard.
    Left,
    /// It took longer than it was given.
    TooLong,
}

/// The tables as the server lists them, and which version of them it is.
#[derive(Debug)]
pub struct Structure {
    pub version: i64,
    /// Each one's place in the server's list, name and statement.
    tables: Vec<(u32, Box<str>, Box<str>)>,
}

impl Structure {
    /// What is read for it. An index over vectors keeps copies of them in
    /// a table beside it, which is nobody's to read.
    pub const SQL: &'static str = "SELECT (SELECT schema_version FROM pragma_schema_version), \
         s.rowid, s.name, s.sql FROM (SELECT 1) LEFT JOIN sqlite_schema s \
         ON s.type IN ('table', 'view') AND s.sql IS NOT NULL AND s.name NOT IN \
         (SELECT i.name || '_shadow' FROM sqlite_schema i WHERE i.type = 'index' \
         AND i.sql LIKE '%libsql\\_vector\\_idx%' ESCAPE '\\')";

    pub fn of(rows: &[Row]) -> Result<Self> {
        let at = |row: &Row, at: usize| row.get(at).cloned().flatten();
        let version = rows
            .first()
            .and_then(|row| at(row, 0)?.parse().ok())
            .ok_or_else(garbled)?;
        let tables = rows
            .iter()
            .filter_map(|row| Some((at(row, 1)?.parse().ok()?, at(row, 2)?, at(row, 3)?)))
            .collect();
        Ok(Self { version, tables })
    }

    pub fn made(&self) -> Vec<Made<'_>> {
        self.placed().into_iter().map(|(_, made)| made).collect()
    }

    fn placed(&self) -> Vec<(u32, Made<'_>)> {
        self.tables
            .iter()
            .map(|(id, name, sql)| (*id, Made { name, sql }))
            .collect()
    }

    /// A step that fails unless the tables are still as they were.
    pub fn guard(&self) -> String {
        format!(
            "SELECT CASE WHEN (SELECT schema_version FROM pragma_schema_version) = {} THEN 1 \
             ELSE json('changed') END",
            self.version
        )
    }
}

/// Stops what the server is running, from any thread.
#[derive(Debug, Clone)]
pub struct Canceller(Arc<Notify>);

impl Canceller {
    /// Hangs up; nothing where nothing is asked.
    pub fn cancel(&self) {
        self.0.notify_waiters();
    }
}

#[derive(Debug)]
pub struct Server {
    ask: mpsc::Sender<Asked>,
    /// Whether the person has a transaction open.
    open: watch::Receiver<bool>,
    stop: Arc<Notify>,
    /// The auth token may change things.
    pub(crate) writes: bool,
    /// Its tables, to say where a result's columns come from.
    pub(crate) empty: Empty,
}

impl Server {
    /// Nothing is asked yet.
    pub fn new(io: &Handle, address: Address, token: Option<&str>) -> Result<Self> {
        let (ask, asked) = mpsc::channel(1);
        let (told, open) = watch::channel(false);
        let stop = Arc::new(Notify::new());
        // The line hears of a stop as well.
        let line = Line::new(address, token, told, Arc::clone(&stop))?;
        // It ends once nobody can ask.
        drop(io.spawn(line.serve(asked)));
        Ok(Self {
            ask,
            open,
            stop,
            writes: false,
            empty: Empty::new()?,
        })
    }

    pub fn canceller(&self) -> Canceller {
        Canceller(Arc::clone(&self.stop))
    }

    pub fn is_open(&self) -> bool {
        *self.open.borrow()
    }

    /// Whose stream the person's reads belong in.
    pub fn whose(&self) -> Whose {
        if self.is_open() {
            Whose::Theirs
        } else {
            Whose::Alone
        }
    }

    pub fn learn(&self, structure: &Structure) -> Result<()> {
        self.empty.fill(&structure.placed())
    }

    /// Runs steps, telling `hear` as each thing arrives until it has heard
    /// enough.
    pub fn stream(
        &self,
        steps: &[Step<'_>],
        whose: Whose,
        limit: Option<Duration>,
        hear: &mut dyn FnMut(Heard) -> Result<bool>,
    ) -> Result<Ended> {
        let (lines, mut answer) = mpsc::channel(WAITING);
        let asked = Asked::Steps {
            batch: batch(steps),
            whose,
            limit,
            lines,
        };
        self.ask.blocking_send(asked).map_err(|_| gone())?;
        while let Some(lines) = answer.blocking_recv() {
            let lines = match lines {
                Ok(lines) => lines,
                Err(Cut::TooLong) => return Ok(Ended::TooLong),
                Err(Cut::Wrong(error)) => return Err(error),
                Err(Cut::Stopped) => return Err(Error::stopped("interrupted")),
            };
            for line in lines.lines().filter(|line| !line.is_empty()) {
                if let Some(heard) = heard(line)?
                    && !hear(heard)?
                {
                    return Ok(Ended::Left);
                }
            }
        }
        Ok(Ended::Whole)
    }

    /// Sends requests together; what each gave. `None` when they took
    /// longer than `limit`.
    fn requests(
        &self,
        requests: &[String],
        whose: Whose,
        limit: Option<Duration>,
    ) -> Result<Option<Vec<Result<json::Value>>>> {
        let (reply, answer) = oneshot::channel();
        let asked = Asked::Requests {
            requests: requests.join(","),
            whose,
            limit,
            reply,
        };
        self.ask.blocking_send(asked).map_err(|_| gone())?;
        let answer = match answer.blocking_recv().map_err(|_| gone())? {
            Ok(answer) => answer,
            Err(Cut::TooLong) => return Ok(None),
            Err(Cut::Wrong(error)) => return Err(error),
            Err(Cut::Stopped) => return Err(Error::stopped("interrupted")),
        };
        let json::Value::Object(members) = answer else {
            return Err(garbled());
        };
        let results = members.into_iter().find(|(key, _)| &**key == "results");
        let Some((_, json::Value::List(results))) = results else {
            return Err(garbled());
        };
        let each = results
            .into_iter()
            .take(requests.len())
            .map(|result| match result.get("error") {
                Some(error) => Err(failure(Some(error))),
                None => Ok(result),
            })
            .collect();
        Ok(Some(each))
    }

    /// Runs steps in one trip; what became of each, `None` for one that
    /// didn't run. `Ok(None)` when they took longer than `limit`.
    pub fn together(
        &self,
        asked: &[Step<'_>],
        whose: Whose,
        limit: Option<Duration>,
    ) -> Result<Option<Vec<Option<Result<Gave>>>>> {
        let request = format!(r#"{{"type":"batch","batch":{}}}"#, batch(asked));
        let Some(results) = self.requests(&[request], whose, limit)? else {
            return Ok(None);
        };
        let result = results.into_iter().next().ok_or_else(garbled)??;
        let result = result.get("response").and_then(|r| r.get("result"));
        steps(result.ok_or_else(garbled)?).map(Some)
    }

    /// Runs one statement as the person, whatever it is: a mistake in it
    /// leaves their transaction as it was.
    pub fn one(&self, sql: &str) -> Result<Gave> {
        let request = execute(sql);
        let results = self.requests(&[request], Whose::Theirs, None)?;
        gave(results.and_then(|results| results.into_iter().next()))
    }

    /// What `sql` is, as the server says without running it, and its plan
    /// where that is wanted.
    pub fn described(&self, sql: &str, explain: Option<&str>) -> Result<(Described, Gave)> {
        let requests: Vec<String> = std::iter::once(describe(sql))
            .chain(explain.map(execute))
            .collect();
        let results = self.requests(&requests, self.whose(), None)?;
        let mut results = results.unwrap_or_default().into_iter();
        let described = Described::read(results.next())?;
        let plan = match explain {
            Some(_) => gave(results.next())?,
            None => Gave::default(),
        };
        Ok((described, plan))
    }

    /// A result's columns, and where each comes from as far as is known.
    pub fn columns(&self, sql: &str, said: Vec<Said>) -> Vec<ResultColumn> {
        let places = self
            .empty
            .places(sql)
            .filter(|places| places.len() == said.len())
            .unwrap_or_else(|| vec![None; said.len()]);
        said.into_iter()
            .zip(places)
            .map(|(said, from)| ResultColumn {
                numeric: Family::of(&said.type_name) == Family::Number,
                name: said.name,
                type_name: said.type_name,
                from,
            })
            .collect()
    }

    /// Runs a query past its first `skip` rows, handing the rest on, some
    /// at a time: this server is many times slower to tell of rows one by
    /// one as it finds them. Whether its end was seen; `None` where `sql`
    /// is no query, and nothing has run.
    pub fn query(
        &self,
        sql: &str,
        skip: u64,
        whose: Whose,
        takes: &mut dyn Takes,
    ) -> Result<Option<bool>> {
        if !matches!(&*first_word(sql), "SELECT" | "VALUES" | "WITH") {
            return Ok(None);
        }
        if statements(Dialect::Sqlite, sql).len() > 1 {
            // The server would describe the first and say nothing of the rest.
            return Err(Error::said("there is more than one statement here", None));
        }
        let (mut at, mut count) = (skip, FIRST);
        let mut is_told = false;
        loop {
            let some = format!(
                "SELECT * FROM (\n{}\n) LIMIT {count} OFFSET {at}",
                body(sql)
            );
            // A change can't be read from: were it one, only the first of
            // these does anything, and says so.
            let requests: Vec<String> = (!is_told)
                .then(|| describe(sql))
                .into_iter()
                .chain([execute(&some)])
                .collect();
            let results = self.requests(&requests, whose, None)?;
            let mut results = results.unwrap_or_default().into_iter();
            if !is_told {
                let described = Described::read(results.next())?;
                if !described.only_reads {
                    return Ok(None);
                }
                takes.columns(self.columns(sql, described.columns));
                is_told = true;
            }
            let gave = match gave(results.next()) {
                Err(error) if is_too_large(&error) => {
                    return self.query_as_told(sql, at, whose, takes).map(Some);
                }
                gave => gave?,
            };
            for row in &gave.rows {
                if !takes.row(row)? {
                    return Ok(Some(false));
                }
            }
            let given = u64::try_from(gave.rows.len()).unwrap_or(u64::MAX);
            if given < count {
                return Ok(Some(true));
            }
            at += given;
            count = (count * 4).min(MOST);
        }
    }

    /// The same, the rows told one by one, for any size of them. `sql` has
    /// been described: in a transaction, one the server can't read would
    /// end it when asked this way.
    pub fn query_as_told(
        &self,
        sql: &str,
        skip: u64,
        whose: Whose,
        takes: &mut dyn Takes,
    ) -> Result<bool> {
        let past = format!("SELECT * FROM (\n{}\n) LIMIT -1 OFFSET {skip}", body(sql));
        let asked = [Step::of(if skip == 0 { sql } else { &past }, When::Always)];
        let ended = self.stream(&asked, whose, None, &mut |heard| match heard {
            Heard::Row(row) => takes.row(&row),
            Heard::Began(..) | Heard::Ended(_) => Ok(true),
            Heard::Failed(_, error) => Err(error),
        })?;
        Ok(ended == Ended::Whole)
    }

    /// One statement of Sequelizer's own, told row by row; `begin` is told
    /// how many columns there are.
    fn each(
        &self,
        sql: &str,
        begin: &mut dyn FnMut(usize),
        take: &mut dyn FnMut(&Cells) -> Result<()>,
    ) -> Result<()> {
        let whose = self.whose();
        let results = self.requests(&[execute(sql)], whose, None)?;
        match gave(results.unwrap_or_default().into_iter().next()) {
            Err(error) if is_too_large(&error) => {
                let asked = [Step::of(sql, When::Always)];
                self.stream(&asked, whose, None, &mut |heard| {
                    match heard {
                        Heard::Began(_, columns) => begin(columns.len()),
                        Heard::Row(row) => take(&row)?,
                        Heard::Ended(_) => {}
                        Heard::Failed(_, error) => return Err(error),
                    }
                    Ok(true)
                })?;
                Ok(())
            }
            gave => {
                let gave = gave?;
                begin(gave.columns.len());
                gave.rows.iter().try_for_each(take)
            }
        }
    }

    /// Reads, all of them together. `None` when they took longer than
    /// `limit`.
    fn read_all(
        &self,
        asked: &[Step<'_>],
        whose: Whose,
        limit: Option<Duration>,
    ) -> Result<Option<Vec<Vec<Row>>>> {
        let Some(read) = self.together(asked, whose, limit)? else {
            return Ok(None);
        };
        read.into_iter()
            .map(|gave| {
                Ok(gave
                    .ok_or_else(garbled)??
                    .rows
                    .iter()
                    .map(as_text)
                    .collect())
            })
            .collect::<Result<_>>()
            .map(Some)
    }
}

/// What a statement is, before it runs.
#[derive(Debug)]
pub struct Described {
    pub only_reads: bool,
    pub columns: Vec<Said>,
}

impl Described {
    fn read(result: Option<Result<json::Value>>) -> Result<Self> {
        let result = result.ok_or_else(garbled)??;
        let result = result.get("response").and_then(|r| r.get("result"));
        let result = result.ok_or_else(garbled)?;
        if !result
            .get("params")
            .map_or(&[][..], json::Value::list)
            .is_empty()
        {
            return Err(Error::Unexpected(
                "the statement has parameters: put values in their place to run it".into(),
            ));
        }
        Ok(Self {
            only_reads: result.get("is_readonly").and_then(json::Value::text) == Some("true"),
            columns: Gave::read(result)?.columns,
        })
    }
}

fn describe(sql: &str) -> String {
    format!(r#"{{"type":"describe","sql":{}}}"#, json::quoted(sql))
}

/// The rows are more than the server puts in one answer.
pub fn is_too_large(error: &Error) -> bool {
    error.to_string() == "Response is too large"
}

fn execute(sql: &str) -> String {
    format!(
        r#"{{"type":"execute","stmt":{{"sql":{}}}}}"#,
        json::quoted(sql)
    )
}

fn gave(result: Option<Result<json::Value>>) -> Result<Gave> {
    let result = result.ok_or_else(garbled)??;
    let result = result.get("response").and_then(|r| r.get("result"));
    Gave::read(result.ok_or_else(garbled)?)
}

/// A row's values whole, as text.
pub fn as_text(Cells(row): &Cells) -> Row {
    row.iter()
        .map(|value: &Value| value_text(ValueRef::from(value)))
        .collect()
}

pub fn not_a_query() -> Error {
    refused("only one SELECT can be read here")
}

fn gone() -> Error {
    Error::Unexpected("the connection has closed: open it again".into())
}

fn first(read: Option<Vec<Vec<Row>>>) -> Result<Vec<Row>> {
    read.and_then(|read| read.into_iter().next())
        .ok_or_else(garbled)
}

fn figure(rows: &[Row], at: usize) -> Option<u64> {
    rows.first()?.get(at)?.as_deref()?.parse().ok()
}

impl Source for Server {
    fn read(&self, sql: &str) -> Result<Vec<Row>> {
        first(self.read_all(&[Step::of(sql, When::Always)], Whose::Alone, None)?)
    }

    fn read_together(&self, asked: &[String]) -> Result<Vec<Vec<Row>>> {
        let asked: Vec<Step<'_>> = asked
            .iter()
            .map(|sql| Step::of(sql, When::Always))
            .collect();
        self.read_all(&asked, Whose::Alone, None)?
            .ok_or_else(garbled)
    }

    fn read_within(&self, sql: &str, limit: Duration) -> Result<Option<Vec<Row>>> {
        let asked = [Step::of(sql, When::Always)];
        match self.read_all(&asked, Whose::Alone, Some(limit))? {
            None => Ok(None),
            read => first(read).map(Some),
        }
    }

    fn read_theirs(&self, sql: &str) -> Result<Vec<Row>> {
        let mut rows = Vec::new();
        self.each(sql, &mut |_| {}, &mut |row| {
            rows.push(as_text(row));
            Ok(())
        })?;
        Ok(rows)
    }

    /// So a page never brings whole documents.
    fn cut(&self, column: &str) -> Option<String> {
        Some(format!(
            "CASE WHEN typeof({column}) IN ('text', 'blob') AND length({column}) > {CELL_LIMIT} \
             THEN substr({column}, 1, {}) ELSE {column} END",
            CELL_LIMIT + 1
        ))
    }

    fn page(&self, sql: &str, start: u64) -> Result<Page> {
        let (mut width, mut cells) = (0, Vec::new());
        self.each(sql, &mut |columns| width = columns, &mut |Cells(row)| {
            // Cut where they are kept, so a page of them is small.
            cells.extend(row.iter().cloned());
            Ok(())
        })?;
        let mut page = Page::new(start, width);
        let mut spare = String::new();
        for value in &cells {
            page.push(value_shown(ValueRef::from(value), &mut spare))?;
        }
        Ok(page)
    }

    fn stream(&self, sql: &str, skip: u64, takes: &mut dyn Takes) -> Result<bool> {
        self.query(sql, skip, self.whose(), takes)?
            .ok_or_else(not_a_query)
    }

    /// A small table's rows are counted. A larger one's are guessed from
    /// its rows' own numbers, as counting would read every one.
    fn counts(&self, tables: &[&Named]) -> Result<BTreeMap<Box<str>, u64>> {
        if tables.is_empty() {
            return Ok(BTreeMap::new());
        }
        let asked: Vec<String> = tables
            .iter()
            .map(|table| {
                let of = name(&table.name);
                let span = if table.has_rowid {
                    format!("(SELECT max(rowid) FROM {of}) - (SELECT min(rowid) FROM {of}) + 1")
                } else {
                    "NULL".to_owned()
                };
                format!(
                    "SELECT (SELECT count(*) FROM (SELECT 1 FROM {of} LIMIT {})), {span}",
                    COUNTED + 1
                )
            })
            .collect();
        let asked: Vec<Step<'_>> = asked
            .iter()
            .map(|sql| Step::of(sql, When::Always))
            .collect();
        let counted = self
            .together(&asked, Whose::Alone, None)?
            .ok_or_else(garbled)?;
        let mut counts = BTreeMap::new();
        for (table, gave) in tables.iter().zip(counted) {
            // One of a kind this server can't count fails alone.
            let Some(Ok(gave)) = gave else {
                continue;
            };
            let row: Vec<Row> = gave.rows.iter().map(as_text).collect();
            let rows = match figure(&row, 0) {
                // Numbers that aren't given in turn say nothing.
                Some(rows) if rows > COUNTED => figure(&row, 1).filter(|span| *span < 1 << 40),
                rows => rows,
            };
            if let Some(rows) = rows {
                // The listing keeps its own.
                counts.insert(table.name.clone(), rows);
            }
        }
        Ok(counts)
    }

    /// Finding out reads every page of theirs.
    fn sizes(&self, _: &str) -> BTreeMap<Box<str>, u64> {
        BTreeMap::new()
    }

    fn bytes(&self) -> u64 {
        let sql = "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size";
        // It is worth knowing, and nothing to fail over.
        let read = self.read(sql).unwrap_or_default();
        figure(&read, 0).unwrap_or(0)
    }

    fn can_write(&self) -> Result<bool> {
        Ok(self.writes)
    }
}
