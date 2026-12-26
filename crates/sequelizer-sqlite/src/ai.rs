//! The AI's session on a file, and what holds a drafted write to being
//! one.
//!
//! It is a connection of its own, opened read-only by `SQLite` itself, so
//! no statement can change the file. While a statement is prepared,
//! `SQLite` says of each thing in it what it would touch, down to the
//! column, through views and subqueries, before anything runs
//! ([`Watch`]):
//!
//! 1. Anything but reading (another file attached, a setting, a change)
//!    is refused there and then.
//! 2. What it reads must be the file's own tables, each inside the
//!    connection's [`AiScope`], and none of the columns marked personal.
//! 3. It must be one `SELECT`, and has a time limit, a row limit and a
//!    limit on how large a value it may make.
//!
//! The file is held to one state from the check to the last row, so what
//! was checked is what runs.

use std::collections::BTreeSet;
use std::sync::mpsc;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::limits::Limit;
use rusqlite::{Connection, Statement};
use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{AiAccess, AiScope, AiVerdict, Marked, Personal, StatementKind};

use crate::catalog::text;
use crate::error::refused;
use crate::plan::{run, steps};
use crate::rows::{all_text, only_select};
use crate::{Canceller, MAIN, Result, reader, within_time};

/// What one read may do.
#[derive(Debug, Clone)]
pub struct Reading {
    pub access: AiAccess,
    pub scope: AiScope,
    pub limits: Limits,
    /// What happens to personal columns, and those marked so by people.
    pub personal: (Personal, Marked),
}

/// Something a statement touches, as `SQLite` said while preparing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Touch {
    Reads {
        table: Box<str>,
        column: Box<str>,
    },
    /// It inserts, updates or deletes the table's rows; `by_itself` when a
    /// trigger does.
    Writes {
        what: &'static str,
        table: Box<str>,
        by_itself: bool,
    },
    /// What it may not do, in words.
    Refused(Box<str>),
}

/// What a statement touches, heard as it is prepared.
#[derive(Debug)]
pub(crate) struct Watch(mpsc::Receiver<Touch>);

/// Functions that reach past the rows they are given.
const REFUSED: [&str; 2] = ["load_extension", "fts3_tokenizer"];

/// Table functions that only make rows out of what they are given.
const HARMLESS: [&str; 5] = [
    "json_each",
    "json_tree",
    "jsonb_each",
    "jsonb_tree",
    "generate_series",
];

impl Watch {
    /// Has `connection` say what each statement touches, and refuse what
    /// is neither reading nor, with `may_write`, changing rows.
    pub(crate) fn on(connection: &mut Connection, may_write: bool) -> Result<Self> {
        let (told, heard) = mpsc::channel();
        connection.authorizer(Some(move |context: AuthContext<'_>| {
            let touch = touch(&context, may_write);
            let verdict = match &touch {
                Some(Touch::Refused(_)) => Authorization::Deny,
                _ => Authorization::Allow,
            };
            if let Some(touch) = touch {
                // Nobody listens once the session is over.
                told.send(touch).ok();
            }
            verdict
        }))?;
        Ok(Self(heard))
    }

    /// Prepares with `prepare`, and says what that touches. What was
    /// refused is said in its own words, not as `SQLite`'s "not
    /// authorized".
    pub(crate) fn during<T>(&self, prepare: impl FnOnce() -> Result<T>) -> Result<(T, Vec<Touch>)> {
        // What came before was of another statement.
        while self.0.try_recv().is_ok() {}
        let prepared = prepare();
        let touched: Vec<Touch> = self.0.try_iter().collect();
        let no = touched.iter().find_map(|touch| match touch {
            // Told on, and the list let go of.
            Touch::Refused(why) => Some(why.clone()),
            _ => None,
        });
        match no {
            Some(why) => Err(refused(why)),
            None => Ok((prepared?, touched)),
        }
    }
}

fn touch(context: &AuthContext<'_>, may_write: bool) -> Option<Touch> {
    let no = |what: &str| {
        Some(Touch::Refused(
            format!("the statement {what}, which the AI never does").into(),
        ))
    };
    let elsewhere = context
        .database_name
        .is_some_and(|name| !name.is_empty() && name != MAIN);
    let writes = |what, table: &str| {
        if !may_write {
            return no("changes data");
        }
        if elsewhere || table.starts_with("sqlite_") {
            return no("changes something that isn't a table of this database");
        }
        Some(Touch::Writes {
            what,
            table: table.into(),
            by_itself: context.accessor.is_some(),
        })
    };
    match context.action {
        // A transaction is Sequelizer's own: a statement of the AI's must be a
        // SELECT, or one that changes rows, before it runs.
        // A full-text index asks whether the file changed since.
        AuthAction::Select
        | AuthAction::Recursive
        | AuthAction::Transaction { .. }
        | AuthAction::Pragma {
            pragma_name: "data_version",
            pragma_value: None,
        } => None,
        AuthAction::Read { .. } if elsewhere => {
            no("reads something that isn't a table of this database")
        }
        AuthAction::Read {
            table_name,
            column_name,
        } => Some(Touch::Reads {
            table: table_name.into(),
            column: column_name.into(),
        }),
        AuthAction::Function { function_name } => REFUSED
            .iter()
            .any(|name| function_name.eq_ignore_ascii_case(name))
            .then(|| no(&format!("calls {function_name}()")))
            .flatten(),
        AuthAction::Insert { table_name } => writes("Insert", table_name),
        AuthAction::Update { table_name, .. } => writes("Update", table_name),
        AuthAction::Delete { table_name } => writes("Delete", table_name),
        AuthAction::Attach { .. } => no("opens another file"),
        AuthAction::Pragma { .. } => no("reads or changes a setting"),
        _ => no("changes the database's structure"),
    }
}

/// Why nothing is read where the AI may only suggest.
pub(crate) fn no_reads() -> crate::Error {
    refused(
        "this connection's AI access does not let the AI run queries; it can suggest SQL for you \
         to run",
    )
}

/// A file opened for the AI: it reads, and nothing else.
#[derive(Debug)]
pub struct AiSqlite {
    connection: Connection,
    watch: Watch,
}

/// The longest value a statement may make.
const LONGEST: i32 = 64 * 1024 * 1024;

impl AiSqlite {
    /// Opens the file at `path` to read.
    pub fn open(path: &str) -> Result<Self> {
        let connection = reader(path)?;
        connection.busy_timeout(Limits::default().lock_timeout)?;
        Self::over(connection)
    }

    /// A session over `connection`, which can't write.
    pub(crate) fn over(mut connection: Connection) -> Result<Self> {
        connection.set_limit(Limit::SQLITE_LIMIT_LENGTH, LONGEST)?;
        // No other file can be attached, whatever is asked.
        connection.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        let watch = Watch::on(&mut connection, false)?;
        Ok(Self { connection, watch })
    }

    /// Stops what it runs, from any thread.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        Canceller::of(&self.connection)
    }

    /// Runs one query and returns its first rows.
    pub fn read(&self, sql: &str, reading: &Reading) -> Result<Rows> {
        self.held(reading, || {
            let mut statement = self.checked(sql, reading)?;
            let limit = usize::try_from(reading.limits.rows).unwrap_or(usize::MAX);
            let columns = statement.column_names().map(Into::into).collect();
            let mut rows = all_text(&mut statement, Some(limit.saturating_add(1)))?;
            let more = rows.len() > limit;
            rows.truncate(limit);
            Ok(Rows {
                columns,
                rows,
                more,
                withheld: Box::new([]),
            })
        })
    }

    /// How a query would run, a step a line; with `timed`, how long it
    /// took. The same checks come first: what a query takes can tell of
    /// the values it reads.
    pub fn plan(&self, sql: &str, reading: &Reading, timed: bool) -> Result<Box<[Box<str>]>> {
        self.held(reading, || {
            drop(self.checked(sql, reading)?);
            let steps = steps(&self.connection, sql)?;
            let took = if timed {
                let (rows, ms) = run(&self.connection, sql)?;
                Some(format!("ran in {ms:.2} ms, {rows} rows").into())
            } else {
                None
            };
            Ok(steps
                .iter()
                .map(|step| text(step, 3).into())
                .chain(took)
                .collect())
        })
    }

    /// Runs `work` on the file as it is now, whoever else writes to it,
    /// for no longer than the limit.
    fn held<T>(&self, reading: &Reading, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if reading.access.verdict(StatementKind::Read) != AiVerdict::Run {
            return Err(no_reads());
        }
        self.connection.execute_batch("BEGIN")?;
        let worked = within_time(&self.connection, reading.limits.statement_timeout, || {
            // The first read is what holds it.
            self.connection
                .query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
            work()
        });
        // Nothing was changed: ended either way.
        self.connection.execute_batch("ROLLBACK")?;
        worked
    }

    /// The query prepared, or why the session may not run it. Nothing has
    /// run by then.
    pub(crate) fn checked(&self, sql: &str, reading: &Reading) -> Result<Statement<'_>> {
        // A full-text index reads its own tables the first time it is met:
        // by the second, only the statement's own reads are heard.
        drop(self.watch.during(|| only_select(&self.connection, sql))?);
        let (statement, touched) = self.watch.during(|| only_select(&self.connection, sql))?;
        let own = self.own()?;
        let (treated, marked) = &reading.personal;
        for touch in &touched {
            let Touch::Reads { table, column } = touch else {
                continue;
            };
            if HARMLESS.iter().any(|name| table.eq_ignore_ascii_case(name)) {
                continue;
            }
            if !own.contains(&table.to_lowercase()) {
                return Err(refused(format!(
                    "the query reads {table}, which isn't a table of this database"
                )));
            }
            if !reading.scope.allows(MAIN, table) {
                return Err(refused(format!(
                    "the query reads {MAIN}.{table}, outside what this connection lets the AI read"
                )));
            }
            let is_personal = marked.columns().iter().any(|mark| {
                mark.table.eq_ignore_ascii_case(table) && mark.column.eq_ignore_ascii_case(column)
            });
            if *treated != Personal::Sent && is_personal {
                return Err(refused(format!(
                    "the query uses {column}, a personal column, and this connection never sends \
                     personal columns: name the columns you need and leave it out"
                )));
            }
        }
        Ok(statement)
    }

    /// The file's tables and views, and the list of them; not what
    /// `SQLite` keeps for itself, where a sample of rows may be, nor the
    /// tables behind a full-text index.
    fn own(&self) -> Result<BTreeSet<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT name, sql FROM sqlite_schema WHERE type IN ('table', 'view')")?;
        let made = all_text(&mut statement, None)?;
        let names = || made.iter().map(|row| text(row, 0).to_lowercase());
        let indexes: Vec<String> = made
            .iter()
            .filter(|row| {
                let sql = text(row, 1).get(..24).unwrap_or_default();
                sql.to_ascii_uppercase().starts_with("CREATE VIRTUAL TABLE")
            })
            .map(|row| format!("{}_", text(row, 0).to_lowercase()))
            .collect();
        Ok(names()
            .filter(|name| !name.starts_with("sqlite_"))
            .filter(|name| !indexes.iter().any(|index| name.starts_with(index)))
            .chain(["sqlite_master".to_owned(), "sqlite_schema".to_owned()])
            .collect())
    }
}
