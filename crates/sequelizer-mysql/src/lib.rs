//! `MySQL` and `MariaDB` for Sequelizer, over their own wire protocol.
//!
//! What they call a database is a schema by another name, and a connection
//! is to one: it is called [`MAIN`] here and never written in SQL. The
//! server's other databases are other connections.
//!
//! A [`MySql`] holds two connections: the person's, with their
//! transaction, and one that only reads, for what Sequelizer looks up
//! itself. Everything here blocks: use it from a thread of its own.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sequelizer_engine::address::is_socket;
use sequelizer_engine::way::Way;
use sequelizer_engine::{
    Capabilities, Checked, Engine, HostKey, Level, Reach, Step, Transaction, Version,
};
use sequelizer_net::helper::Helpers;
use sequelizer_net::tls::{Tls, TlsFiles};
use sequelizer_net::{Report, Road, finish};
use tokio::runtime::Handle;
use tokio::sync::watch;

mod ai;
mod catalog;
mod door;
mod drafted;
mod error;
mod health;
pub mod import;
mod keys;
mod line;
mod lists;
pub mod monitor;
mod object;
pub mod optimise;
mod plan;
mod rows;
mod sign;
mod socket;
pub mod sql;
pub mod table;
mod tidy;
mod url;
mod wants;
mod whole;
mod wire;

pub use door::Fresh;

use door::Door;
use line::Line;

pub use ai::{AiMySql, Reading};
pub use catalog::Mention;
pub use drafted::Finish;
pub use error::{Error, Result, refused};
pub use line::{Canceller, Row};
pub use rows::{Found, OpenRows, Ran};
pub use url::read_url;
pub use whole::WholeRows;

/// The one schema a connection has.
pub const MAIN: &str = "main";

/// How to reach a server and sign in. What is secret is only borrowed.
#[derive(Clone, Copy)]
pub struct ConnectOptions<'a> {
    /// Its name or address, or its socket's path.
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub password: Option<&'a str>,
    /// Makes one again for each connection after the first, where the
    /// password is good for a while only.
    pub fresh: Option<&'a Fresh>,
    pub database: &'a str,
    pub tls: Tls,
    /// The CA file and client certificate chosen for TLS, if any.
    pub tls_files: Option<&'a TlsFiles>,
    /// What it goes through, if anything.
    pub way: Option<&'a Way>,
    /// The helper programs that run already, to share one with.
    pub helpers: Option<&'a Helpers>,
    pub trusted_hosts: &'a [HostKey],
    pub ssh_passphrase: Option<&'a str>,
    pub ssh_key: Option<&'a str>,
    pub timeout: Duration,
}

impl std::fmt::Debug for ConnectOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Its secrets are never printed.
        f.debug_struct("ConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl<'a> ConnectOptions<'a> {
    /// Port 3306, certificate checked, 10 s to connect.
    #[must_use]
    pub const fn new(host: &'a str, user: &'a str, database: &'a str) -> Self {
        Self {
            host,
            port: 3306,
            user,
            password: None,
            fresh: None,
            database,
            tls: Tls::VerifyFull,
            tls_files: None,
            way: None,
            helpers: None,
            trusted_hosts: &[],
            ssh_passphrase: None,
            ssh_key: None,
            timeout: Duration::from_secs(10),
        }
    }
}

/// A connection to one database.
#[derive(Debug)]
pub struct MySql {
    /// The person's: their statements and their transaction.
    person: Line,
    /// Sequelizer's own reads. It can't write.
    side: Line,
    door: Arc<Door>,
    io: Handle,
    /// What answers, whichever of the two was asked for.
    engine: Engine,
    version: Version,
    database: Box<str>,
    /// What sets a session up as the person's.
    setup: Box<str>,
}

/// What a connection test found beyond connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tested {
    pub version: Version,
    /// "What this login can see", most basic first.
    pub reach: Vec<Reach>,
    pub took: Duration,
}

/// Modes that change how SQL is read: with them, what is a text and what a
/// name isn't what Sequelizer takes it for.
const READS_OTHERWISE: [&str; 9] = [
    "ANSI",
    "ANSI_QUOTES",
    "NO_BACKSLASH_ESCAPES",
    "ORACLE",
    "MSSQL",
    "DB2",
    "POSTGRESQL",
    "MAXDB",
    "MYSQL40",
];

/// How long the server waits for a result to be read on.
const UNREAD: u32 = 86_400;

/// Sets a person's session up: their server's own ways, but for
/// [`READS_OTHERWISE`].
fn person_setup(mode: &str) -> String {
    let modes: Vec<&str> = mode
        .split(',')
        .filter(|mode| !READS_OTHERWISE.contains(mode))
        .collect();
    format!(
        "SET SESSION sql_mode = {}, net_write_timeout = {UNREAD}, \
         wait_timeout = CAST(GREATEST(@@SESSION.wait_timeout, 28800) AS SIGNED)",
        sql::literal(&modes.join(","))
    )
}

/// A session of Sequelizer's own.
fn own_setup() -> String {
    format!(
        "SET SESSION sql_mode = '', net_write_timeout = {UNREAD}, \
         wait_timeout = CAST(GREATEST(@@SESSION.wait_timeout, 28800) AS SIGNED)"
    )
}

/// Which of the two answers, and its version: `8.4.13`,
/// `5.5.5-10.6.22-MariaDB-ubu2004`.
fn read_version(said: &str) -> (Engine, Version) {
    let engine = if said.to_ascii_lowercase().contains("mariadb") {
        Engine::MariaDb
    } else {
        Engine::MySql
    };
    // MariaDB called itself 5.5.5 for clients that knew no two digits.
    let said = said.strip_prefix("5.5.5-").unwrap_or(said);
    let mut parts = said
        .split(|c: char| !c.is_ascii_digit())
        .map(|part| part.parse().unwrap_or(0));
    let version = Version::new(parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    (engine, version)
}

/// Takes every step of connecting, reporting each to `report`.
async fn open(options: &ConnectOptions<'_>, report: Report<'_>) -> Result<(Door, door::In)> {
    let tls = match options.tls {
        // Nobody but its machine can read a socket.
        _ if is_socket(options.host) => None,
        Tls::Off => None,
        Tls::Require | Tls::VerifyFull => Some(
            sequelizer_net::tls::config(options.tls == Tls::VerifyFull, options.tls_files)
                .map_err(|error| Error::Tls(error.to_string().into()))?,
        ),
    };
    let road = Road {
        host: options.host,
        port: options.port,
        way: options.way,
        helpers: options.helpers,
        trusted_hosts: options.trusted_hosts,
        ssh_passphrase: options.ssh_passphrase,
        ssh_key: options.ssh_key,
        timeout: options.timeout,
    };
    let (stream, dialer) = road.reach(report).await?;
    // The connection's own copies: it lets others in after this one.
    let door = Door {
        dialer,
        host: options.host.into(),
        user: options.user.into(),
        password: options.password.map(Box::from),
        fresh: options.fresh.map(Arc::clone),
        database: options.database.into(),
        tls,
        is_sure: options.tls == Tls::VerifyFull,
        patience: options.timeout,
    };
    // PostgreSQL waits to be spoken to, as this does.
    let entering = door
        .dialer
        .unless_another(Engine::MySql, door.enter(stream, report));
    let entered = entering
        .await
        .unwrap_or_else(|why| Err(Error::Way(Box::new(why))));
    let opened = match entered {
        Ok(opened) => opened,
        Err(error) => {
            let better = door
                .dialer
                .knows_why(error.connect_problem(), Engine::MySql)
                .await;
            return Err(better.map_or(error, |why| Error::Way(Box::new(why))));
        }
    };
    let started = Instant::now();
    let (engine, version) = read_version(&opened.hello.version);
    let checked = engine.check(version).map_err(Error::from);
    let words = (String::new, ToString::to_string);
    finish(report, Step::Version, started, checked, words, |()| {
        (Level::Ok, format!("{engine} {version}"))
    })?;
    Ok((door, opened))
}

/// Connects as [`MySql::connect`] does, then checks what the login can
/// see and the server's clock; then disconnects.
pub fn test(io: &Handle, options: &ConnectOptions<'_>, report: Report<'_>) -> Result<Tested> {
    let started = Instant::now();
    let (door, opened) = io.block_on(open(options, report))?;
    let (engine, version) = read_version(&opened.hello.version);
    let line = Line::over(io, opened, Arc::new(door));
    let begun = Instant::now();
    let read = line.rows(
        "SELECT (SELECT count(*) FROM information_schema.USER_PRIVILEGES \
           WHERE PRIVILEGE_TYPE = 'PROCESS'), \
         @@performance_schema, \
         (SELECT count(*) FROM information_schema.SCHEMA_PRIVILEGES \
           WHERE TABLE_SCHEMA = DATABASE() AND PRIVILEGE_TYPE = 'CREATE') \
         + (SELECT count(*) FROM information_schema.USER_PRIVILEGES \
           WHERE PRIVILEGE_TYPE = 'CREATE')",
    );
    let has = |row: &Row, at: usize| row.get(at).and_then(Option::as_deref) != Some("0");
    let found = read.map(|rows| {
        rows.first()
            .map_or((false, false, false), |r| (has(r, 0), has(r, 1), has(r, 2)))
    });
    let words = (String::new, ToString::to_string);
    let yes = |b: bool| if b { "yes" } else { "no" };
    let (sees_all, counts, creates) = finish(
        report,
        Step::Privileges,
        begun,
        found,
        words,
        |(all, _, create)| {
            let text = format!("PROCESS → {} · CREATE → {}", yes(*all), yes(*create));
            (Level::Ok, text)
        },
    )?;
    let reach = |ok, what: &str, because: &str| Reach {
        level: if ok { Level::Ok } else { Level::Note },
        what: what.into(),
        because: because.into(),
    };
    Ok(Tested {
        version,
        reach: vec![
            reach(
                true,
                "Sizes, columns, indexes, constraints",
                "information_schema",
            ),
            reach(
                sees_all,
                "Every login's queries and sessions",
                if sees_all {
                    "PROCESS"
                } else {
                    "only your own: every login's needs PROCESS"
                },
            ),
            reach(
                counts,
                "Query statistics",
                if counts {
                    "performance_schema is on"
                } else if engine == Engine::MariaDb {
                    "performance_schema is off, as MariaDB starts: Optimise can't rank queries"
                } else {
                    "performance_schema is off: Optimise can't rank queries"
                },
            ),
            reach(
                creates,
                "Create and alter objects",
                if creates { "CREATE" } else { "no CREATE here" },
            ),
        ],
        took: started.elapsed(),
    })
}

/// What a connection let in is to: the server, its version and the
/// database.
type Connected = (Line, Arc<Door>, (Engine, Version), Box<str>);

fn connected(io: &Handle, options: &ConnectOptions<'_>, report: Report<'_>) -> Result<Connected> {
    let (door, opened) = io.block_on(open(options, report))?;
    let server = read_version(&opened.hello.version);
    let door = Arc::new(door);
    let line = Line::over(io, opened, Arc::clone(&door));
    let said = line.rows("SELECT DATABASE()")?;
    match said.first().and_then(|row| row.first()?.as_deref()) {
        Some(database) => {
            let database = database.into();
            Ok((line, door, server, database))
        }
        None => Err(MySql::no_database(&line)),
    }
}

impl MySql {
    /// Connects, saying how each step went. An empty database name is
    /// refused with the names there are.
    pub fn connect(
        io: &Handle,
        options: &ConnectOptions<'_>,
        report: &mut (dyn FnMut(Checked) + Send),
    ) -> Result<Self> {
        let (person, door, (engine, version), database) = connected(io, options, report)?;
        let said = person.rows("SELECT @@GLOBAL.sql_mode")?;
        let mode = said.first().and_then(|row| row.first()?.as_deref());
        let setup = person_setup(mode.unwrap_or_default());
        person.run(&setup)?;
        let side = io.block_on(door.again())?;
        let side = Line::over(io, side, Arc::clone(&door));
        side.run(&own_setup())?;
        if engine == Engine::MySql {
            // Sizes and rows as they are, not as a day ago.
            side.run("SET SESSION information_schema_stats_expiry = 0")?;
        }
        side.run("SET SESSION TRANSACTION READ ONLY")?;
        Ok(Self {
            person,
            side,
            door,
            io: io.clone(), // a handle
            engine,
            version,
            database,
            setup: setup.into(),
        })
    }

    /// Another session of the same login that takes SQL as the person's
    /// does.
    fn as_person(&self) -> Result<Line> {
        let line = self.another()?;
        line.run(&self.setup)?;
        Ok(line)
    }

    fn no_database(line: &Line) -> Error {
        // Without them it is said all the same.
        let databases = line.rows(DATABASES).unwrap_or_default();
        let names: Vec<&str> = databases
            .iter()
            .filter_map(|row| row.first()?.as_deref())
            .collect();
        let why = if names.is_empty() {
            "Say which database: a connection is to one. This login sees none yet".to_owned()
        } else {
            format!(
                "Say which database: a connection is to one. This login sees {}",
                names.join(", ")
            )
        };
        Error::SignIn {
            why: why.into(),
            problem: sequelizer_engine::ConnectProblem::NoSuchDatabase,
        }
    }

    /// What the database is called.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.database
    }

    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    #[must_use]
    pub const fn engine(&self) -> Engine {
        self.engine
    }

    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        self.engine.capabilities(self.version)
    }

    /// Stops what runs: the person's statement, or a read beside it (a
    /// question's, a tile's).
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        self.person.canceller().and(self.side.canceller())
    }

    /// Becomes true once the person's connection has ended.
    #[must_use]
    pub fn ended(&self) -> watch::Receiver<bool> {
        self.person.ended()
    }

    /// Whether the person has a transaction open.
    #[must_use]
    pub fn transaction(&self) -> Transaction {
        if self.person.is_open() {
            Transaction::Open
        } else {
            Transaction::Idle
        }
    }

    /// The databases this login may connect to.
    pub fn databases(&self) -> Result<Vec<Box<str>>> {
        let rows = self.side.rows(DATABASES)?;
        Ok(rows
            .into_iter()
            .filter_map(|row| row.into_iter().next().flatten())
            .collect())
    }

    /// The person's own connection where they have a transaction open, so
    /// they see what they changed; else the one that only reads.
    fn reading(&self) -> &Line {
        if self.person.is_open() {
            &self.person
        } else {
            &self.side
        }
    }

    /// Another session of the same login, for one job.
    fn another(&self) -> Result<Line> {
        let opened = self.io.block_on(self.door.again())?;
        let line = Line::over(&self.io, opened, Arc::clone(&self.door));
        line.run(&own_setup())?;
        Ok(line)
    }
}

const DATABASES: &str = "SELECT SCHEMA_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME \
     NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') ORDER BY 1";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_is_told_by_what_it_says() {
        let read = |said| read_version(said);
        assert_eq!(read("8.4.13"), (Engine::MySql, Version::new(8, 4)));
        assert_eq!(
            read("5.5.5-10.6.22-MariaDB-ubu2004-log"),
            (Engine::MariaDb, Version::new(10, 6))
        );
        assert_eq!(
            read("11.8.10-MariaDB"),
            (Engine::MariaDb, Version::new(11, 8))
        );
        assert_eq!(read("odd"), (Engine::MySql, Version::new(0, 0)));
    }

    #[test]
    fn a_session_reads_sql_as_sequelizer_does() {
        let setup = person_setup("ANSI_QUOTES,STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES");
        assert!(
            setup.contains("sql_mode = 'STRICT_TRANS_TABLES'"),
            "{setup}"
        );
    }
}
