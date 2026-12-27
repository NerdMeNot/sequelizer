//! Turso for Sequelizer, and any other server of libSQL: `SQLite`'s SQL,
//! asked over HTTP.
//!
//! What a database holds and how its rows are paged is `sequelizer-sqlite`'s,
//! the same for a file ([`Database`]). What a server makes different is
//! here:
//!
//! - Each request stands alone, so there is no connection to lose. A
//!   transaction of the person's is held by the server for a few seconds
//!   between two statements, and then undone.
//! - A query is stopped by hanging up.
//! - The auth token is what a login is elsewhere: it changes things or
//!   only reads.
//!
//! Everything here blocks on the runtime it is given: use it from a
//! thread of its own.

mod address;
mod ai;
mod drafted;
mod import;
mod line;
mod server;
mod wire;

use std::time::{Duration, Instant};

use sequelizer_context::Catalog;
use sequelizer_engine::edit::{Applied, Refusal, Statement};
use sequelizer_engine::plan::{Explain, Plan};
use sequelizer_engine::result::{Origin, Page, ResultColumn};
use sequelizer_engine::{Capabilities, Dialect, Engine, Transaction, Version};
use sequelizer_sql::statements;
use sequelizer_sqlite::plan::{EXPLAIN, plan_of};
use sequelizer_sqlite::sql::{body, first_word};
use sequelizer_sqlite::{
    Database, Found, OpenRows, Parts, Ran, Source as _, Takes as _, WholeRows, changes, refused,
};
use tokio::runtime::Handle;

pub use address::Address;
pub use ai::AiTurso;
pub use sequelizer_sqlite::{Error, Reading, Result};
pub use server::{Canceller, Server};

use line::Whose;
use server::{Ended, Structure, as_text, is_too_large, not_a_query};
use wire::{Gave, Heard, Step, When, garbled, only_reads};

/// Rows that are open.
pub type Rows<'c> = OpenRows<'c, Server>;

/// A database on a server.
#[derive(Debug)]
pub struct Turso {
    tables: Database<Server>,
    name: Box<str>,
    version: Version,
}

impl Turso {
    /// Reaches the database at `address`, over `io`.
    pub fn open(io: &Handle, address: Address, token: Option<&str>) -> Result<Self> {
        let name = address.name().into();
        let mut server = Server::new(io, address, token)?;
        let asked = [
            "SELECT sqlite_version()".to_owned(),
            Structure::SQL.to_owned(),
        ];
        let read = server.read_together(&asked)?;
        let [version, structure] = read.as_slice() else {
            return Err(garbled());
        };
        let version = version.first().and_then(|row| row.first()?.as_deref());
        let version = version_of(version.ok_or_else(garbled)?);
        server.learn(&Structure::of(structure)?)?;
        server.writes = !token.is_some_and(only_reads) && may_write(&server)?;
        Ok(Self {
            tables: Database::over(server),
            name,
            version,
        })
    }

    /// What is asked of any database whose SQL is `SQLite`'s.
    #[must_use]
    pub const fn tables(&self) -> &Database<Server> {
        &self.tables
    }

    const fn server(&self) -> &Server {
        self.tables.source()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The version of the `SQLite` the server answers as.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        Engine::Turso.capabilities(self.version)
    }

    /// Whether its auth token may change things.
    #[must_use]
    pub const fn can_write(&self) -> bool {
        self.server().writes
    }

    /// Stops the person's statement.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.server().canceller()
    }

    /// Whether the person has a transaction open.
    #[must_use]
    pub fn transaction(&self) -> Transaction {
        if self.server().is_open() {
            Transaction::Open
        } else {
            Transaction::Idle
        }
    }

    /// Tables and views with their columns. From then on a result's
    /// columns are known by them.
    pub fn catalog(&self) -> Result<Catalog> {
        let structure = Structure::of(&self.server().read(Structure::SQL)?)?;
        self.server().learn(&structure)?;
        self.tables.catalog()
    }

    /// The names of `origins`, those still there.
    pub fn origins(&self, origins: &[Origin]) -> Result<Vec<Found>> {
        self.server().empty.origins(origins)
    }

    /// Runs one statement as the person.
    pub fn run(&self, sql: &str) -> Result<Ran<'_, Server>> {
        let server = self.server();
        let mut is_query = true;
        let rows = OpenRows::start(server, sql, |takes| {
            let read = server.query(sql, 0, server.whose(), takes)?;
            is_query = read.is_some();
            Ok(read.unwrap_or(true))
        })?;
        if is_query {
            return Ok(Ran::Rows(Box::new(rows)));
        }
        let gave = server.one(sql)?;
        if gave.columns.is_empty() {
            // Of any other statement it is what the last change changed.
            return Ok(Ran::Done {
                rows: changes(sql).then_some(gave.changed),
            });
        }
        // It ran once, whatever it did: its rows are kept, up to `KEPT_ONCE`.
        let rows = OpenRows::once(server, u64::MAX, |takes| {
            takes.columns(server.columns(sql, gave.columns));
            for row in &gave.rows {
                takes.row(row)?;
            }
            Ok(true)
        })?;
        Ok(Ran::Rows(Box::new(rows)))
    }

    /// A query's columns and first rows, read apart from the person's
    /// transaction.
    pub fn read_only_rows(&self, sql: &str, count: u32) -> Result<(Box<[ResultColumn]>, Page)> {
        let server = self.server();
        let rows = OpenRows::once(server, count.into(), |takes| {
            server
                .query(sql, 0, Whose::Alone, takes)?
                .ok_or_else(not_a_query)
        })?;
        rows.first(count)
    }

    /// Reads `sql`'s rows again, whole, handing each part to `take`; how
    /// many there were. Only a query can be read so. Ends early, without
    /// an error, once `take` says it wants no more.
    pub fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64> {
        let server = self.server();
        let is_query = matches!(&*first_word(sql), "SELECT" | "VALUES" | "WITH");
        if !is_query || statements(Dialect::Sqlite, sql).len() != 1 {
            return Err(not_a_query());
        }
        let (described, _) = server.described(sql, None)?;
        if !described.only_reads {
            return Err(not_a_query());
        }
        // All of them are wanted, once each: told as they are found, it
        // runs one time and says one thing throughout.
        let mut parts = Parts::new(take);
        parts.columns(server.columns(sql, described.columns));
        server.query_as_told(sql, 0, server.whose(), &mut parts)?;
        Ok(parts.end())
    }

    /// How a statement would run, or with `Explain::Run` how long it took. A
    /// change that is timed is rolled back,
    /// unless the person has a transaction of their own open: then it is
    /// refused, not run in it.
    pub fn explain(&self, sql: &str, how: Explain) -> Result<Plan> {
        let server = self.server();
        let sql = body(sql);
        let (described, plan) = server.described(sql, Some(&format!("{EXPLAIN}{sql}")))?;
        let only_reads = described.only_reads;
        let steps: Vec<_> = plan.rows.iter().map(as_text).collect();
        if how == Explain::Plan {
            return Ok(plan_of(&steps, !only_reads, None));
        }
        if !only_reads && server.is_open() {
            return Err(refused(
                "Timing a change rolls it back, which would end your transaction. \
                 Commit or roll back first.",
            ));
        }
        let ran = timed(server, sql, None)?.ok_or_else(garbled)?;
        Ok(plan_of(&steps, !only_reads, Some(ran)))
    }

    /// Runs edits together: all of them, or none.
    pub fn apply_edits(&self, statements: &[Statement]) -> Result<Applied> {
        if self.transaction().is_open() {
            return Ok(Applied::Refused(Refusal::InTransaction));
        }
        // The server goes on to each only once the one before changed its
        // one row, so all of them are one trip.
        let mut steps = vec![Step::of("BEGIN IMMEDIATE", When::Always)];
        for statement in statements {
            steps.push(Step::of(&statement.sql, When::Did(steps.len() - 1)));
            steps.push(Step::of(CHANGED_ONE, When::Did(steps.len() - 1)));
        }
        steps.push(Step::of("COMMIT", When::Did(steps.len() - 1)));
        steps.push(Step::of("ROLLBACK", When::InTransaction));
        let did = self.server().together(&steps, Whose::Own, None)?;
        let mut did = did.unwrap_or_default().into_iter();
        did.next().flatten().ok_or_else(garbled)??;
        for at in 0..statements.len() {
            let changed = did.next().flatten().ok_or_else(garbled)?;
            let refused = match (changed, did.next().flatten()) {
                (Ok(_), Some(Ok(_))) => continue,
                (Ok(_), _) => Refusal::Stale { statement: at },
                (Err(error), _) => said(at, &error),
            };
            return Ok(Applied::Refused(refused));
        }
        match did.next().flatten().ok_or_else(garbled)? {
            Ok(_) => Ok(Applied::Done {
                rows: u64::try_from(statements.len()).unwrap_or(u64::MAX),
            }),
            // A rule that waits until the end was broken.
            Err(error) => Ok(Applied::Refused(said(
                statements.len().saturating_sub(1),
                &error,
            ))),
        }
    }
}

/// Fails unless the statement before changed one row.
const CHANGED_ONE: &str = "SELECT CASE WHEN changes() = 1 THEN 1 ELSE json('changed') END";

fn said(statement: usize, error: &Error) -> Refusal {
    Refusal::Server {
        statement,
        message: error.to_string().into(),
        detail: None,
    }
}

/// `3.47.0`.
fn version_of(text: &str) -> Version {
    let mut parts = text.split('.').map(|part| part.parse().unwrap_or(0));
    Version::new(parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

/// Whether the auth token may change things: one that only reads may not
/// even look at this setting.
fn may_write(server: &Server) -> Result<bool> {
    match server.read("PRAGMA query_only") {
        Ok(rows) => Ok(rows.first().and_then(|row| row.first()?.as_deref()) != Some("1")),
        Err(Error::Server {
            problem: sequelizer_engine::ConnectProblem::NotAllowed,
            ..
        }) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Runs `sql` to its end and undoes what it changed; how many rows it gave
/// or changed, and how long it took in milliseconds, as the server has it.
/// `None` when it took longer than `limit`.
fn timed(server: &Server, sql: &str, limit: Option<Duration>) -> Result<Option<(u32, f64)>> {
    let whose = if limit.is_none() {
        server.whose()
    } else {
        Whose::Alone
    };
    let (steps, its) = match whose {
        // Only what reads is timed in it.
        Whose::Theirs => (vec![Step::of(sql, When::Always)], 0),
        _ => (
            vec![
                Step::of("BEGIN", When::Always),
                Step::of(sql, When::Did(0)),
                Step::of("ROLLBACK", When::InTransaction),
            ],
            1,
        ),
    };
    let whose = if whose == Whose::Theirs {
        whose
    } else {
        Whose::Own
    };
    let did = match server.together(&steps, whose, limit) {
        Err(error) if is_too_large(&error) => return clocked(server, &steps, its, whose, limit),
        did => did?,
    };
    let Some(did) = did else {
        return Ok(None);
    };
    let gave = did.into_iter().nth(its).flatten().ok_or_else(garbled)??;
    let rows = if gave.columns.is_empty() {
        gave.changed
    } else {
        gave.rows.len().try_into().unwrap_or(u64::MAX)
    };
    Ok(Some((rows.try_into().unwrap_or(u32::MAX), gave.ms)))
}

/// The same for rows larger than one answer: from its start to its last
/// row here, their way included.
fn clocked(
    server: &Server,
    steps: &[Step<'_>],
    its: usize,
    whose: Whose,
    limit: Option<Duration>,
) -> Result<Option<(u32, f64)>> {
    let (mut at, mut rows, mut ms) = (0, 0_u32, 0.0);
    let mut started = Instant::now();
    let ended = server.stream(steps, whose, limit, &mut |heard| {
        match heard {
            Heard::Began(step, _) => {
                at = step;
                if at == its {
                    started = Instant::now();
                }
            }
            Heard::Row(_) => rows = rows.saturating_add(1),
            Heard::Ended(_) if at == its => ms = started.elapsed().as_secs_f64() * 1000.0,
            Heard::Ended(_) => {}
            Heard::Failed(_, error) => return Err(error),
        }
        Ok(true)
    })?;
    Ok((ended != Ended::TooLong).then_some((rows, ms)))
}

/// What a batch's step gave, or why not.
fn step(did: &mut impl Iterator<Item = Option<Result<Gave>>>) -> Result<Gave> {
    did.next().flatten().ok_or_else(garbled)?
}
