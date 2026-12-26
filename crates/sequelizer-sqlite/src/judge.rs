//! What a query would touch in a database that is somewhere else, told
//! without asking there: a server that speaks `SQLite`'s SQL doesn't say
//! which columns a statement reads.
//!
//! The tables and views are made here in memory, empty, from their own
//! SQL, and the query is prepared against them, so it is held to what the
//! AI's session on a file is held to. What can't be made here isn't there
//! for the query either, which is then refused: never let through unseen.
//!
//! It judges and runs nothing. Whoever runs the query sends the very text
//! judged, and only while the database's structure is still the one given.

use rusqlite::Connection;
use rusqlite::config::DbConfig;
use sequelizer_engine::drafted::Write;
use sequelizer_engine::{AiVerdict, StatementKind};

use crate::ai::{AiSqlite, Reading, no_reads};
use crate::{Result, drafted};

/// One table or view, as the database's own list has it.
#[derive(Debug, Clone, Copy)]
pub struct Made<'a> {
    pub name: &'a str,
    pub sql: &'a str,
}

/// Judges what the AI wrote against one structure.
#[derive(Debug)]
pub struct Judge(AiSqlite);

impl Judge {
    /// For a database whose tables and views are `made`.
    pub fn new(made: &[Made<'_>]) -> Result<Self> {
        let connection = empty(made)?;
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
        connection.pragma_update(None, "query_only", true)?;
        AiSqlite::over(connection).map(Self)
    }

    /// Whether the AI may run `sql`, as `reading` has it; the error is why
    /// not, in words.
    pub fn allows(&self, sql: &str, reading: &Reading) -> Result<()> {
        if reading.access.verdict(StatementKind::Read) != AiVerdict::Run {
            return Err(no_reads());
        }
        self.0.checked(sql, reading).map(drop)
    }
}

/// What a write the AI drafted changes in a database whose tables are
/// `made`; the error is why it may not run, whoever approves it.
pub fn change(made: &[Made<'_>], sql: &str) -> Result<Write> {
    drafted::checked(&mut empty(made)?, sql)
}

/// The tables and views, empty.
fn empty(made: &[Made<'_>]) -> Result<Connection> {
    let connection = Connection::open_in_memory()?;
    make(&connection, made);
    Ok(connection)
}

/// Makes the tables and views, those that can be.
pub(crate) fn make(connection: &Connection, made: &[Made<'_>]) {
    let (indexes, others): (Vec<&Made<'_>>, Vec<&Made<'_>>) = made
        .iter()
        .filter(|one| !is_kept_by_the_database(one.name))
        .partition(|one| starts(one.sql, "CREATE VIRTUAL TABLE"));
    // The tables behind a full-text index hold its words. Made here, it
    // makes its own; where it can't be, they are left out with it.
    let behind: Box<[String]> = indexes
        .iter()
        .map(|one| format!("{}_", one.name.to_lowercase()))
        .collect();
    for one in indexes.iter().chain(&others) {
        let name = one.name.to_lowercase();
        if behind.iter().any(|index| name.starts_with(index.as_str())) {
            continue;
        }
        let is_table_or_view = ["CREATE TABLE", "CREATE VIEW", "CREATE VIRTUAL TABLE"]
            .iter()
            .any(|start| starts(one.sql, start));
        // One statement or none: two together aren't prepared.
        if is_table_or_view {
            // One that can't be made is missing, and so is refused.
            connection.execute(one.sql, []).ok();
        }
    }
}

/// Whether it is the engine's own, where a sample of rows may be.
fn is_kept_by_the_database(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("sqlite_") || name.starts_with("libsql_")
}

fn starts(sql: &str, with: &str) -> bool {
    let mut words = sql.split_ascii_whitespace();
    with.split(' ')
        .all(|word| words.next().is_some_and(|w| w.eq_ignore_ascii_case(word)))
}
