//! The AI's reads on a server, where no session can be held to reading:
//! an auth token that changes things does so in any of them. So a query
//! runs only once three things say it reads:
//!
//! 1. `SQLite` on this Mac, preparing it against the same tables made
//!    empty, which says of each thing in it what it would touch
//!    ([`Judge`]): one `SELECT`, on tables in the connection's scope, no
//!    personal column.
//! 2. The server itself, asked to describe it.
//! 3. The transaction it runs in, which fails if the tables changed since
//!    they were read, and is rolled back whatever happened.

use std::time::Duration;

use sequelizer_engine::result::Rows;
use sequelizer_sqlite::plan::EXPLAIN;
use sequelizer_sqlite::sql::body;
use sequelizer_sqlite::{Judge, Reading, Result, Source as _, refused, too_long};
use tokio::runtime::Handle;

use crate::address::Address;
use crate::line::Whose;
use crate::server::{Canceller, Ended, Server, Structure, as_text};
use crate::timed;
use crate::wire::{Heard, Step, When};

/// As much of a query's rows as is held here for the AI.
const LARGEST: usize = 64 * 1024 * 1024;

/// A session of the AI's with a server.
#[derive(Debug)]
pub struct AiTurso {
    server: Server,
    structure: Structure,
    judge: Judge,
}

impl AiTurso {
    pub fn open(io: &Handle, address: Address, token: Option<&str>) -> Result<Self> {
        let server = Server::new(io, address, token)?;
        let structure = Structure::of(&server.read(Structure::SQL)?)?;
        let judge = Judge::new(&structure.made())?;
        Ok(Self {
            server,
            structure,
            judge,
        })
    }

    /// Stops what it runs, from any thread.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.server.canceller()
    }

    /// The tables have changed since it was opened: open it again.
    pub fn is_old(&self) -> Result<bool> {
        let now = self
            .server
            .read("SELECT schema_version FROM pragma_schema_version")?;
        let now = now.first().and_then(|row| row.first()?.as_deref());
        Ok(now != Some(&*self.structure.version.to_string()))
    }

    /// Runs one query and returns its first rows.
    pub fn read(&self, sql: &str, reading: &Reading) -> Result<Rows> {
        self.checked(sql, reading)?;
        let limit = usize::try_from(reading.limits.rows).unwrap_or(usize::MAX);
        let guard = self.structure.guard();
        let steps = [
            Step::of("BEGIN", When::Always),
            Step::of(&guard, When::Did(0)),
            Step::of(sql, When::Did(1)),
            Step::of("ROLLBACK", When::InTransaction),
        ];
        let mut read = Rows {
            columns: Box::new([]),
            rows: Vec::new(),
            more: false,
            withheld: Box::new([]),
        };
        let (mut at, mut size, mut is_whole) = (0, 0_usize, false);
        let within = reading.limits.statement_timeout;
        let ended = self
            .server
            .stream(&steps, Whose::Own, Some(within), &mut |heard| {
                match heard {
                    Heard::Began(step, said) => {
                        at = step;
                        if at == 2 {
                            read.columns = said.into_iter().map(|column| column.name).collect();
                        }
                    }
                    Heard::Row(row) if at == 2 => {
                        read.more = read.rows.len() >= limit;
                        if read.more {
                            return Ok(false);
                        }
                        let row = as_text(&row);
                        size += row.iter().flatten().map(|text| text.len()).sum::<usize>();
                        if size > LARGEST {
                            return Err(refused(
                                "the query's rows are too large: ask for less of them",
                            ));
                        }
                        read.rows.push(row);
                    }
                    Heard::Ended(_) if at == 2 => is_whole = true,
                    Heard::Failed(1, _) => return Err(changed()),
                    Heard::Failed(_, error) => return Err(error),
                    Heard::Row(_) | Heard::Ended(_) => {}
                }
                Ok(true)
            })?;
        match ended {
            Ended::TooLong => Err(too_long(within)),
            _ if is_whole || read.more => Ok(read),
            _ => Err(crate::wire::garbled()),
        }
    }

    /// How a query would run, a step a line; with `timed`, how long it
    /// took. The same checks come first.
    pub fn plan(&self, sql: &str, reading: &Reading, timed: bool) -> Result<Box<[Box<str>]>> {
        self.checked(sql, reading)?;
        let steps = self.server.read(&format!("{EXPLAIN}{}", body(sql)))?;
        let within = reading.limits.statement_timeout;
        let took = if timed {
            let (rows, ms) = self.time(sql, within)?;
            Some(format!("ran in {ms:.2} ms, {rows} rows").into())
        } else {
            None
        };
        Ok(steps
            .iter()
            .filter_map(|step| step.get(3).cloned().flatten())
            .chain(took)
            .collect())
    }

    fn time(&self, sql: &str, within: Duration) -> Result<(u32, f64)> {
        timed(&self.server, sql, Some(within))?.ok_or_else(|| too_long(within))
    }

    /// Both ask what it would do; neither runs it.
    fn checked(&self, sql: &str, reading: &Reading) -> Result<()> {
        self.judge.allows(sql, reading)?;
        if self.server.described(sql, None)?.0.only_reads {
            Ok(())
        } else {
            Err(refused(
                "the server says the query would change something, which the AI never does",
            ))
        }
    }
}

fn changed() -> sequelizer_sqlite::Error {
    refused("the database's tables changed while the query was checked: run it again")
}
