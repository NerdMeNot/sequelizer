//! `SQLite` for Sequelizer: a database that is one file, which other apps
//! often have open too.
//!
//! So nothing is kept from them: a query's rows are read and the file let
//! go at once ([`OpenRows`]), rather than held by a statement left open,
//! which would keep every other program from writing.
//!
//! A [`Sqlite`] holds two connections: the person's, with their
//! transaction, and one that only reads, for what Sequelizer looks up
//! itself. Everything here blocks: use it from a thread of its own.

use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use sequelizer_engine::{Capabilities, Engine, Transaction, Version};

mod ai;
mod catalog;
pub mod drafted;
mod empty;
mod error;
mod here;
pub mod import;
mod judge;
mod keys;
mod parse;
pub mod plan;
mod rows;
mod source;
pub mod sql;
pub mod table;
mod value;
mod whole;

pub use ai::{AiSqlite, Reading};
pub use catalog::Mention;
pub use empty::Empty;
pub use error::{Error, Result, refused};
pub use judge::{Judge, Made, change};
pub use rows::{Found, OpenRows, Ran, changes, value_shown, value_text};
pub use source::{Database, Named, Row, Source, Takes, Values};
pub use whole::{Parts, WholeRows};

/// The one schema a file has.
pub const MAIN: &str = "main";

/// How long to wait for another program that is writing.
const PATIENCE: Duration = Duration::from_secs(5);

/// A database that is a file on this Mac.
pub type Sqlite = Database<File>;

/// An open file.
pub struct File {
    /// The person's: their statements and their transaction.
    person: Connection,
    /// Sequelizer's own reads. It can't write.
    side: Connection,
    path: Box<str>,
}

impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("File").finish_non_exhaustive()
    }
}

/// Stops what a connection is running, from any thread.
#[derive(Clone)]
pub struct Canceller(Box<[Arc<InterruptHandle>]>);

impl std::fmt::Debug for Canceller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Canceller")
    }
}

impl Canceller {
    fn of(connection: &Connection) -> Self {
        Self([Arc::new(connection.get_interrupt_handle())].into())
    }

    pub fn cancel(&self) {
        for one in &self.0 {
            one.interrupt();
        }
    }
}

fn connected(path: &str, flags: OpenFlags) -> Result<Connection> {
    // One thread uses it at a time, and its path is a path: a file called
    // `a?mode=ro` is that file.
    let connection = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    connection.busy_timeout(PATIENCE)?;
    Ok(connection)
}

/// A connection that only reads, and in which `"a word"` is never taken for
/// a text: a column that isn't there is said not to be.
fn reader(path: &str) -> Result<Connection> {
    let connection = connected(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
    connection.pragma_update(None, "query_only", true)?;
    Ok(connection)
}

impl Sqlite {
    /// Opens the file at `path`; with `make`, makes it where there is none.
    pub fn open(path: &str, make: bool) -> Result<Self> {
        let is_new = !Path::new(path).exists();
        if is_new && !make {
            return Err(Error::NoFile(path.into()));
        }
        let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
        if make {
            flags |= OpenFlags::SQLITE_OPEN_CREATE;
        }
        let person = connected(path, flags)?;
        // Opening reads nothing: a file that isn't a database, or is
        // encrypted, is found out here.
        person.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        Ok(Self::over(File {
            person,
            side: reader(path)?,
            path: path.into(),
        }))
    }

    /// What the file is called, without its folder and ending.
    #[must_use]
    pub fn name(&self) -> &str {
        Path::new(&*self.source.path)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or(MAIN)
    }

    /// The version of the `SQLite` inside this program.
    #[must_use]
    pub fn version(&self) -> Version {
        let mut parts = rusqlite::version()
            .split('.')
            .map(|part| part.parse().unwrap_or(0));
        Version::new(parts.next().unwrap_or(0), parts.next().unwrap_or(0))
    }

    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        Engine::Sqlite.capabilities(self.version())
    }

    /// Stops what runs: the person's statement, or a read beside it (a
    /// question's, a tile's).
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        let of = |connection: &Connection| Arc::new(connection.get_interrupt_handle());
        Canceller([of(&self.source.person), of(&self.source.side)].into())
    }

    /// Whether the person has a transaction open.
    #[must_use]
    pub fn transaction(&self) -> Transaction {
        self.source.transaction()
    }
}

impl File {
    fn transaction(&self) -> Transaction {
        if self.person.is_autocommit() {
            Transaction::Idle
        } else {
            Transaction::Open
        }
    }

    /// The person's own connection where they have a transaction open, so
    /// they see what they changed; else the one that only reads.
    fn reading(&self) -> &Connection {
        if self.transaction().is_open() {
            &self.person
        } else {
            &self.side
        }
    }
}

/// Runs `work` on `connection`, stopped once it has taken `limit`; `None`
/// when it was.
fn within<T>(
    connection: &Connection,
    limit: Duration,
    work: impl FnOnce() -> Result<T>,
) -> Result<Option<T>> {
    let handle = connection.get_interrupt_handle();
    let (done, waiting) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let clock = scope.spawn(move || {
            let timed_out =
                |wait| waiting.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout);
            let over = timed_out(limit);
            if over {
                handle.interrupt();
                // One that fell between two statements stopped neither.
                while timed_out(AGAIN) {
                    handle.interrupt();
                }
            }
            over
        });
        let worked = work();
        drop(done);
        match (worked, clock.join()) {
            (Err(error), Ok(true)) if error.interrupted() => Ok(None),
            (worked, _) => worked.map(Some),
        }
    })
}

/// How soon a statement that is still running is stopped again.
const AGAIN: Duration = Duration::from_millis(50);

/// The same, a refusal that says how long it had.
fn within_time<T>(
    connection: &Connection,
    limit: Duration,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    within(connection, limit, work)?.ok_or_else(|| too_long(limit))
}

/// What is said of a statement stopped at its time limit.
#[must_use]
pub fn too_long(limit: Duration) -> Error {
    refused(format!(
        "the query took more than {} seconds and was stopped",
        limit.as_secs()
    ))
}
