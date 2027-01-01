//! Engine-neutral facts about the databases Sequelizer talks to.
//!
//! PostgreSQL is the first engine. MySQL, MariaDB, SQLite, Turso, Snowflake,
//! ClickHouse and others may follow, and perhaps engines that are not SQL at
//! all. So screens never ask *which* engine a connection is; they ask for its
//! [`Capabilities`], and hide or explain what it lacks. Adding an
//! engine means adding a variant here and a driver crate, not touching views.
//!
//! Each screen belongs to one [`Surface`]. None changes the server itself:
//! roles, settings and vacuum are SQL a person runs in Query.
//!
//! How far the AI may touch a database is [`AiAccess`], chosen per connection.
//! The checks here decide what to *offer*; the driver enforces it in the
//! database (a read-only session, timeouts, plan checks), because a model
//! that is wrong or manipulated must still be unable to write.

use std::fmt;

pub mod address;
pub mod arrival;
pub mod chart;
mod check;
pub mod cloud;
pub mod compare;
pub mod dashboard;
pub mod drafted;
pub mod sessions;
pub mod storage;
pub mod trouble;
pub mod way;
pub mod why;
pub use session::Transaction;
mod session;
pub use check::{Checked, HostKey, Jump, Level, Reach, Route, SshKey, Step};
mod environment;
mod objects;
mod privacy;
pub use environment::{Hue, Protection, STARTING_ENVIRONMENTS, told_by};
pub use objects::{Care, DatabaseObject, Found, Listing, Object, Schema};
pub use privacy::{AiPrivacy, Marked, MarkedColumn, Personal, SAMPLE_ROWS};
mod scope;
mod switches;
pub use scope::{AiScope, ScopeEntry, ScopeError};
pub use switches::AiSwitches;
pub mod diagram;
pub mod document;
pub mod edit;
pub mod export;
pub mod filter;
pub mod health;
pub mod import;
pub mod json;
pub mod kept;
pub mod lake;
pub mod monitor;
mod object;
pub mod optimise;
pub mod overview;
pub mod pasted;
pub mod plan;
pub mod profile;
pub mod question;
pub mod result;
pub mod rows;
pub mod rows_file;
pub mod search;
pub use object::{
    Calls, EventDetails, Exposure, FunctionDetails, IndexDetails, MatviewDetails, ObjectDetails,
    SearchPath, SequenceInfo, Similar, TriggerDetails, TypeDetails, TypeShape, ViewColumn,
    ViewDetails, Volatility,
};
mod table;
pub mod xlsx;
pub use table::{
    About, ColumnDefault, ColumnDetail, Constraint, ConstraintKind, DdlOptions, DdlSection,
    Dependency, Distinct, Fires, Grant, Index, IndexKind, Maintained, PartOf, Partition,
    Partitions, Policy, Privileges, Reference, Script, Shape, TabCounts, TableDetails, Trigger,
    TriggerState, Writes, short_type,
};

/// A database engine Sequelizer can connect to.
///
/// `non_exhaustive` so that code outside this crate already handles engines
/// that do not exist yet.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    Postgres,
    /// Tables in Parquet files, listed in a SQL database, read by `DuckDB`.
    DuckLake,
    /// A `DuckDB` file.
    DuckDb,
    /// An `SQLite` file.
    Sqlite,
    /// `SQLite` on a server: Turso, or any other of libSQL.
    Turso,
    MySql,
    /// `MySQL`'s wire and nearly its SQL, with a catalog and statistics of
    /// its own.
    MariaDb,
}

impl Engine {
    /// Every engine this build supports.
    pub const ALL: [Self; 7] = [
        Self::Postgres,
        Self::MySql,
        Self::MariaDb,
        Self::Sqlite,
        Self::Turso,
        Self::DuckDb,
        Self::DuckLake,
    ];

    /// Whether a database is a file on this computer: no server, login or
    /// encryption.
    #[must_use]
    pub const fn is_file(self) -> bool {
        matches!(self, Self::DuckDb | Self::Sqlite)
    }

    /// Whether it speaks `MySQL`'s wire protocol: one driver is both's.
    #[must_use]
    pub const fn is_mysql(self) -> bool {
        matches!(self, Self::MySql | Self::MariaDb)
    }

    /// The database nearly every server of it has, opened where none is
    /// named: from there the others are a press away.
    #[must_use]
    pub const fn usual_database(self) -> Option<&'static str> {
        match self {
            Self::Postgres => Some("postgres"),
            _ => None,
        }
    }

    /// Whether a login that names no database is taken to the one called
    /// after it.
    #[must_use]
    pub const fn is_named_after_login(self) -> bool {
        matches!(self, Self::Postgres | Self::DuckLake)
    }

    /// Whether a database is at an address of its own, signed in to with a
    /// token: no login, port or encryption to pick.
    #[must_use]
    pub const fn takes_token(self) -> bool {
        matches!(self, Self::Turso)
    }

    /// Whether it reads files in a store in the cloud, or on the web.
    #[must_use]
    pub const fn reads_stores(self) -> bool {
        matches!(self, Self::DuckDb | Self::DuckLake)
    }

    /// The name people know it by.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::DuckLake => "DuckLake",
            Self::DuckDb => "DuckDB",
            Self::Sqlite => "SQLite",
            Self::Turso => "Turso",
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
        }
    }

    /// The scheme of its connection URLs: "postgres".
    #[must_use]
    pub const fn url_scheme(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::DuckLake => "ducklake",
            Self::DuckDb => "duckdb",
            Self::Sqlite => "sqlite",
            Self::Turso => "libsql",
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
        }
    }

    /// The short name in tight places, before a version: "PG 16.4".
    #[must_use]
    pub const fn short_name(self) -> &'static str {
        match self {
            Self::Postgres => "PG",
            Self::DuckLake => "DuckLake",
            Self::DuckDb => "DuckDB",
            Self::Sqlite => "SQLite",
            Self::Turso => "Turso",
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
        }
    }

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::DuckLake => "ducklake",
            Self::DuckDb => "duckdb",
            Self::Sqlite => "sqlite",
            Self::Turso => "turso",
            Self::MySql => "mysql",
            Self::MariaDb => "mariadb",
        }
    }

    /// The engine saved under `key`, if this build knows it.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|engine| engine.key() == key)
    }

    /// The port a server of this engine listens on unless told otherwise.
    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            // A lake's is its catalog's, when that is a PostgreSQL database.
            Self::Postgres | Self::DuckLake => 5432,
            Self::MySql | Self::MariaDb => 3306,
            Self::Turso => 443,
            Self::DuckDb | Self::Sqlite => 0,
        }
    }

    /// The oldest server version supported. Older servers are refused at
    /// connect time with this reason, never half-supported.
    #[must_use]
    pub const fn oldest_supported(self) -> Version {
        match self {
            Self::Postgres => Version::new(14, 0),
            // DuckDB 2.0 reads every format since the first stable one.
            Self::DuckLake => Version::new(0, 1),
            // The version linked in, which reads the files of all before it.
            Self::DuckDb => Version::new(1, 0),
            // The one linked in reads every SQLite 3 file, and libSQL is one
            // of its later versions.
            Self::Sqlite | Self::Turso => Version::new(3, 0),
            // The first with window functions and `WITH`, in MySQL's line.
            Self::MySql => Version::new(8, 0),
            Self::MariaDb => Version::new(10, 6),
        }
    }

    /// Whether `version` of this engine is supported.
    pub fn check(self, version: Version) -> Result<(), Unsupported> {
        let oldest = self.oldest_supported();
        if version >= oldest {
            Ok(())
        } else {
            Err(Unsupported {
                engine: self,
                found: version,
                oldest,
            })
        }
    }

    /// The SQL its statements are written in, whatever its version.
    #[must_use]
    pub const fn dialect(self) -> Dialect {
        self.capabilities(self.oldest_supported()).dialect
    }

    /// What `version` of this engine can do. Version-dependent features are
    /// decided here once, not in each screen.
    #[must_use]
    pub const fn capabilities(self, version: Version) -> Capabilities {
        match self {
            Self::Postgres => Capabilities {
                dialect: Dialect::Postgres,
                containers: &[Container::Database, Container::Schema],
                object_kinds: &[
                    ObjectKind::Table,
                    ObjectKind::View,
                    ObjectKind::MaterializedView,
                    ObjectKind::Function,
                    ObjectKind::Trigger,
                    ObjectKind::Index,
                    ObjectKind::Sequence,
                    ObjectKind::Type,
                    ObjectKind::ForeignTable,
                    ObjectKind::Aggregate,
                    ObjectKind::EventTrigger,
                    ObjectKind::Extension,
                    ObjectKind::Publication,
                    ObjectKind::Subscription,
                    ObjectKind::ForeignServer,
                ],
                cheap_row_estimates: true,
                roles: true,
                row_security: true,
                transactional_ddl: true,
                explain_analyze: true,
                generic_plan: version.major >= 16,
                extensions: true,
                live_sessions: true,
                end_session: true,
                vacuum: true,
                replication: true,
                io_stats: version.major >= 16,
                index_last_used: version.major >= 16,
                view_security_invoker: version.major >= 15,
                keys: true,
                indexes: true,
                comments: true,
                statement_stats: true,
                snapshots: false,
            },
            Self::DuckLake => Capabilities {
                dialect: Dialect::DuckDb,
                containers: &[Container::Database, Container::Schema],
                object_kinds: &[ObjectKind::Table, ObjectKind::View, ObjectKind::Function],
                cheap_row_estimates: true,
                roles: false,
                row_security: false,
                transactional_ddl: true,
                explain_analyze: true,
                generic_plan: false,
                extensions: false,
                live_sessions: false,
                end_session: false,
                vacuum: false,
                replication: false,
                io_stats: false,
                index_last_used: false,
                view_security_invoker: false,
                keys: false,
                indexes: false,
                comments: true,
                statement_stats: false,
                snapshots: true,
            },
            Self::DuckDb => IN_A_FILE,
            // The same database, on a server that says little of itself.
            Self::Sqlite | Self::Turso => Capabilities {
                dialect: Dialect::Sqlite,
                containers: &[Container::Database],
                object_kinds: &[
                    ObjectKind::Table,
                    ObjectKind::View,
                    ObjectKind::Trigger,
                    ObjectKind::Index,
                ],
                cheap_row_estimates: false,
                comments: false,
                ..IN_A_FILE
            },
            Self::MySql => MYSQL,
            Self::MariaDb => Capabilities {
                dialect: Dialect::MariaDb,
                object_kinds: &[
                    ObjectKind::Table,
                    ObjectKind::View,
                    ObjectKind::Function,
                    ObjectKind::Trigger,
                    ObjectKind::Index,
                    ObjectKind::Sequence,
                    ObjectKind::Event,
                ],
                ..MYSQL
            },
        }
    }
}

/// `MySQL`'s, and all but a few of `MariaDB`'s.
const MYSQL: Capabilities = Capabilities {
    dialect: Dialect::MySql,
    // What it calls a database is a schema by another name: a connection is
    // to one, and others are other connections.
    containers: &[Container::Database],
    object_kinds: &[
        ObjectKind::Table,
        ObjectKind::View,
        ObjectKind::Function,
        ObjectKind::Trigger,
        ObjectKind::Index,
        ObjectKind::Event,
    ],
    cheap_row_estimates: true,
    roles: true,
    row_security: false,
    // A CREATE or ALTER ends the transaction it is in.
    transactional_ddl: false,
    explain_analyze: true,
    generic_plan: false,
    extensions: false,
    live_sessions: true,
    end_session: true,
    vacuum: false,
    replication: true,
    io_stats: false,
    index_last_used: false,
    view_security_invoker: false,
    keys: true,
    indexes: true,
    comments: true,
    statement_stats: true,
    snapshots: false,
};

/// What a database in a file of its own can do: `DuckDB`'s.
const IN_A_FILE: Capabilities = Capabilities {
    dialect: Dialect::DuckDb,
    containers: &[Container::Database, Container::Schema],
    object_kinds: &[
        ObjectKind::Table,
        ObjectKind::View,
        ObjectKind::Function,
        ObjectKind::Index,
        ObjectKind::Sequence,
        ObjectKind::Type,
    ],
    cheap_row_estimates: true,
    roles: false,
    row_security: false,
    transactional_ddl: true,
    explain_analyze: true,
    generic_plan: false,
    extensions: false,
    live_sessions: false,
    end_session: false,
    vacuum: false,
    replication: false,
    io_stats: false,
    index_last_used: false,
    view_security_invoker: false,
    keys: true,
    indexes: true,
    comments: true,
    statement_stats: false,
    snapshots: false,
};

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

/// A server version, compared by major then minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}

impl Version {
    #[must_use]
    pub const fn new(major: u16, minor: u16) -> Self {
        Self { major, minor }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// A server older than Sequelizer supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{engine} {found} is older than {oldest}, the oldest version Sequelizer supports")]
pub struct Unsupported {
    pub engine: Engine,
    pub found: Version,
    pub oldest: Version,
}

/// What a connected engine can do. Screens read these instead of matching
/// on [`Engine`]; a `false` hides the feature or shows why it is missing.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent yes/no facts about an engine, read one at a time by screens"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// The SQL the engine reads: the editor highlights, splits and
    /// completes in it.
    pub dialect: Dialect,
    /// The levels the explorer's scope bar picks, outermost first: Postgres
    /// has database then schema; an engine without schemas has one level.
    pub containers: &'static [Container],
    /// The kinds of object the catalog has, in the order the explorer offers
    /// them. Kinds an engine lacks are absent, so their tabs never appear.
    pub object_kinds: &'static [ObjectKind],
    /// Row counts can be estimated from the catalog without scanning
    /// (`pg_class.reltuples`). Without this, the explorer shows no counts:
    /// a `COUNT(*)` per table is never worth it for a list.
    pub cheap_row_estimates: bool,
    /// Login and group roles with grants.
    pub roles: bool,
    /// Row-level security policies.
    pub row_security: bool,
    /// DDL inside a transaction that can be rolled back.
    pub transactional_ddl: bool,
    /// Run a statement and report the plan with actual timings.
    pub explain_analyze: bool,
    /// A plan for a parameterised statement without values (PG 16+).
    pub generic_plan: bool,
    /// Installable extensions.
    pub extensions: bool,
    /// See other sessions and what they wait on.
    pub live_sessions: bool,
    /// Cancel or end another session.
    pub end_session: bool,
    /// Manual vacuum and analyze.
    pub vacuum: bool,
    /// Streaming replication status.
    pub replication: bool,
    /// Per-backend IO statistics (`pg_stat_io`, PG 16+).
    pub io_stats: bool,
    /// When each index was last scanned (`last_idx_scan`, PG 16+).
    pub index_last_used: bool,
    /// A view can run with its reader's rights rather than its owner's
    /// (`security_invoker`, PG 15+).
    pub view_security_invoker: bool,
    /// Primary, foreign and unique keys.
    pub keys: bool,
    pub indexes: bool,
    /// Tables and columns take a comment (`COMMENT ON`).
    pub comments: bool,
    /// The engine keeps statistics of the statements it ran, for Optimise.
    pub statement_stats: bool,
    /// Every change is a snapshot: a table can be read as it was, and what
    /// changed between two can be listed.
    pub snapshots: bool,
}

impl Capabilities {
    /// The word for the level a table sits in directly (a catalog name's
    /// `schema` part): "schema" in Postgres, "database" in MySQL.
    #[must_use]
    pub fn table_container(self) -> Container {
        self.containers
            .last()
            .copied()
            .unwrap_or(Container::Database)
    }

    /// Whether objects are grouped in schemas inside a database.
    #[must_use]
    pub fn has_schemas(self) -> bool {
        self.containers.contains(&Container::Schema)
    }

    /// The object kinds the explorer lists, in order.
    pub fn work_kinds(self) -> impl Iterator<Item = ObjectKind> {
        self.object_kinds.iter().copied()
    }

    /// Whether a server of this engine says what it is doing now, for
    /// Monitor.
    #[must_use]
    pub const fn has_monitor(self) -> bool {
        self.live_sessions || self.replication
    }
}

/// A dialect of SQL: how text is quoted, commented, split into statements,
/// and which keywords and functions it has.
///
/// Separate from [`Engine`] because engines share dialects (MariaDB reads
/// MySQL's) and a dialect can be ready before its engine's driver: SQLite's
/// and `DuckDB`'s are here ahead of theirs. Exhaustive on purpose: a new
/// dialect must not compile until the SQL crate has its rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    #[default]
    Postgres,
    Sqlite,
    /// `DuckDB`'s, which a `DuckLake` is read in.
    DuckDb,
    MySql,
    /// `MySQL`'s but for a few forms: it has no `->`, and says its own name.
    MariaDb,
}

impl Dialect {
    /// Every dialect the editor knows.
    pub const ALL: [Self; 5] = [
        Self::Postgres,
        Self::Sqlite,
        Self::DuckDb,
        Self::MySql,
        Self::MariaDb,
    ];

    /// Whether a view, and its columns, can have comments.
    #[must_use]
    pub const fn comments_on_views(self) -> bool {
        !self.is_mysql()
    }

    /// `MySQL`'s SQL, on either of its servers.
    #[must_use]
    pub const fn is_mysql(self) -> bool {
        matches!(self, Self::MySql | Self::MariaDb)
    }

    /// The name people know it by.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Sqlite => "SQLite",
            Self::DuckDb => "DuckDB",
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
        }
    }

    /// The schema a new database starts with, where a name without one is
    /// looked for. `MySQL` has none: there it stands for the database the
    /// connection is to, and is never written in SQL.
    #[must_use]
    pub const fn home_schema(self) -> &'static str {
        match self {
            Self::Postgres => "public",
            Self::Sqlite | Self::DuckDb | Self::MySql | Self::MariaDb => "main",
        }
    }

    /// An object as people read it, its schema first; by its name alone
    /// where the schema only stands for the database.
    #[must_use]
    pub fn called(self, schema: &str, name: &str) -> String {
        if self.is_mysql() {
            name.to_owned()
        } else {
            format!("{schema}.{name}")
        }
    }

    /// The same of one written `schema.name`.
    #[must_use]
    pub fn said(self, path: &str) -> &str {
        let bare = path
            .strip_prefix(self.home_schema())
            .and_then(|rest| rest.strip_prefix('.'));
        bare.filter(|_| self.is_mysql()).unwrap_or(path)
    }

    /// What follows a table's name to read about `percent` of it, in
    /// blocks: quick, however large it is. Nothing where the engine can't.
    #[must_use]
    pub fn sample(self, percent: u8) -> String {
        match self {
            Self::Postgres => format!(" TABLESAMPLE SYSTEM ({percent})"),
            // A bare number there is a count of rows.
            Self::DuckDb => format!(" TABLESAMPLE SYSTEM ({percent} PERCENT)"),
            Self::Sqlite | Self::MySql | Self::MariaDb => String::new(),
        }
    }
}

/// A level of the explorer's scope bar.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Container {
    Database,
    Schema,
}

impl Container {
    /// The word for it on screen.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Database => "database",
            Self::Schema => "schema",
        }
    }
}

/// A kind of object in an engine's catalog.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    Function,
    Sequence,
    Type,
    ForeignTable,
    Aggregate,
    EventTrigger,
    Extension,
    Publication,
    Subscription,
    ForeignServer,
    /// What runs by itself when a table changes, called `stamp on orders`:
    /// two tables may each have a `stamp`.
    Trigger,
    Index,
    /// What the server runs by itself at a time of day (`MySQL`).
    Event,
}

impl ObjectKind {
    /// The plural heading for a list of them.
    #[must_use]
    pub const fn plural(self) -> &'static str {
        match self {
            Self::Table => "Tables",
            Self::View => "Views",
            Self::MaterializedView => "Materialized views",
            Self::Function => "Functions",
            Self::Sequence => "Sequences",
            Self::Type => "Types",
            Self::ForeignTable => "Foreign tables",
            Self::Aggregate => "Aggregates",
            Self::EventTrigger => "Event triggers",
            Self::Extension => "Extensions",
            Self::Publication => "Publications",
            Self::Subscription => "Subscriptions",
            Self::ForeignServer => "Foreign servers",
            Self::Trigger => "Triggers",
            Self::Index => "Indexes",
            Self::Event => "Events",
        }
    }

    /// The scope level it is listed under: most kinds live in a schema;
    /// event triggers and the server's own arrangements belong to the whole database.
    #[must_use]
    pub const fn container(self) -> Container {
        match self {
            Self::EventTrigger
            | Self::Extension
            | Self::Publication
            | Self::Subscription
            | Self::ForeignServer => Container::Database,
            _ => Container::Schema,
        }
    }
}

/// Where a screen lives: which page of the window. None changes the server
/// itself: that is SQL a person runs in Query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// Browse, query, chart, explain: reading and ordinary edits.
    Work,
    /// Conversations about the database, a page of their own: questions,
    /// their answers as live previews, and the ways on from each.
    Converse,
    /// Queries worth keeping, with filters to fill in and a chart. Reads
    /// only, in a session of its own.
    Questions,
    /// Questions side by side, with filters they share. Reads only, when a
    /// person opens one or refreshes it, in Questions' session.
    Dashboards,
    /// The server as it is now: sessions, waits and copies. Reads its
    /// statistics while a person looks, and changes nothing.
    Monitor,
    /// A lake's changes, and what would tidy it. Reads its catalog, and
    /// changes nothing.
    Lake,
    /// What is worth changing, tried where nothing depends on it before a
    /// person runs it. Reads statistics and plans; a trial is rolled back.
    Optimise,
}

/// How a connection is secured on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TlsMode {
    /// No encryption. Only for a server on this Mac or a trusted network.
    Off,
    /// Encrypted, but the server's certificate is not checked.
    Require,
    /// Encrypted, and the certificate must be valid for the host name.
    #[default]
    Verify,
}

impl TlsMode {
    /// Strongest first: the order a person picks from.
    pub const ALL: [Self; 3] = [Self::Verify, Self::Require, Self::Off];

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Require => "Encrypted, certificate not checked",
            Self::Verify => "Encrypted and verified (recommended)",
        }
    }

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Require => "require",
            Self::Verify => "verify",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key() == key)
    }
}

/// Why a connection could not be opened, in terms that hold for every
/// engine. Drivers sort their own errors into these, so the connection
/// screens can say what went wrong and what to try, without knowing the
/// engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectProblem {
    /// The host name could not be found.
    UnknownHost,
    /// Nothing is listening there, or the network refused.
    Unreachable,
    /// No answer within the connect timeout.
    TimedOut,
    /// It answered, and closed the connection before a word from the server.
    HungUp,
    /// Another kind of server than the one meant answers there: this one,
    /// or none that is known.
    OtherServer(Option<Engine>),
    /// The secure connection could not be made or the certificate failed.
    Tls,
    /// The server offers no encryption, and it was asked for.
    NoTls,
    /// The server turned an unencrypted connection away, and may take an
    /// encrypted one.
    TlsWanted,
    /// The login's password is only sent to a server whose certificate was
    /// checked.
    VerifyFirst,
    /// The server asked for a password and none was given.
    PasswordNeeded,
    /// The server checked the password and refused it.
    PasswordRefused,
    /// The server does not let this login in from here, or at all.
    NotAllowed,
    /// The login worked but the database does not exist.
    NoSuchDatabase,
    /// The server is older than Sequelizer supports.
    TooOld(Unsupported),
    /// The cloud gave no login to connect with: nobody is signed in to
    /// it here, or it said no.
    NoLogin,
    /// The cloud vouched for the login, and the server didn't let it in.
    LoginRefused,
    /// The bastion's host key isn't one trusted in Sequelizer yet: the
    /// person must check its fingerprint.
    SshHostUnknown,
    /// The bastion's host key differs from the one trusted for it: rebuilt,
    /// or someone may be in the middle. Trusted again only by the person,
    /// warned.
    SshHostChanged,
    /// The bastion refused every key offered.
    SshRefused,
    /// No ssh-agent to ask, or it holds no keys.
    SshNoKeys,
    /// The key file is locked with a passphrase and none was given.
    SshPassphraseNeeded,
    /// The passphrase given does not unlock the key file.
    SshPassphraseRefused,
    /// The bastion wants the login's password and none was given.
    SshPasswordNeeded,
    /// The bastion turned the password down.
    SshPasswordRefused,
    /// The bastion takes no password from this login.
    SshKeysOnly,
    /// The bastion asks for more than a password: a code from a phone.
    SshCodeNeeded,
    /// The first bastion could not reach the second.
    SshJump,
    /// The bastion could not open the tunnel to the database's host.
    SshTunnel,
    /// The proxy asks for a user and a password, or turned them down.
    ProxyRefused,
    /// The proxy could not reach the database, or isn't one.
    ProxyFailed,
    /// The program that opens the way isn't on this machine.
    HelperMissing,
    /// It didn't open the way; its own words say why.
    HelperFailed,
    /// The database is there, or its file isn't yet, and no lake is in it.
    NoLake,
    /// The database, or a lake's catalog, is a file another program has
    /// open, and only one can.
    HeldElsewhere,
    /// There is no file there.
    NoFile,
    /// There is a file there, and it isn't a database of this engine's.
    NotThatFile,
    /// The lake's catalog opened; its store of files refused the keys.
    FilesRefused,
    /// The lake's catalog opened; its files can't be found or reached.
    FilesUnreachable,
    /// Something else; the driver's message says what.
    Other,
}

/// What a statement does, as the driver classifies it before running it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatementKind {
    /// Reads rows or the catalog and changes nothing.
    Read,
    /// Inserts, updates or deletes rows.
    Write,
    /// Changes the schema: CREATE, ALTER, DROP, TRUNCATE, GRANT.
    Ddl,
    /// Acts on the server or other sessions: VACUUM, ending a session,
    /// settings.
    Admin,
}

/// How far the AI may go on one connection. Ordered: each level allows
/// everything the one before it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AiAccess {
    /// The AI writes SQL text; only a person runs it.
    SuggestOnly,
    /// The AI may run reads itself, in a read-only session.
    Read,
    /// The AI may also prepare writes; each one waits for a person to approve it.
    DraftWrites,
}

/// What the AI may do with one statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiVerdict {
    /// Run it now, in the read-only session.
    Run,
    /// Show it; a person decides whether it runs.
    NeedsApproval,
    /// Show the SQL as text only. It cannot be run from the AI's side.
    SuggestOnly,
}

impl AiAccess {
    pub const ALL: [Self; 3] = [Self::SuggestOnly, Self::Read, Self::DraftWrites];

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::SuggestOnly => "suggest",
            Self::Read => "read",
            Self::DraftWrites => "draft-writes",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|access| access.key() == key)
    }

    /// The level a new connection starts at. A protected environment
    /// starts at the bottom.
    #[must_use]
    pub const fn default_for(protection: Protection) -> Self {
        match protection {
            Protection::Protected => Self::SuggestOnly,
            Protection::Shared | Protection::Personal => Self::Read,
        }
    }

    /// Whether moving to `self` must be confirmed by typing the database's
    /// name: any step up from suggest-only on a protected environment.
    #[must_use]
    pub fn needs_typed_confirmation(self, protection: Protection) -> bool {
        protection == Protection::Protected && self > Self::SuggestOnly
    }

    /// What the AI may do with a statement of `kind` at this level. Schema
    /// changes and server operations are never run from the AI's side, at any
    /// level.
    #[must_use]
    pub const fn verdict(self, kind: StatementKind) -> AiVerdict {
        match (self, kind) {
            (Self::Read | Self::DraftWrites, StatementKind::Read) => AiVerdict::Run,
            (Self::DraftWrites, StatementKind::Write) => AiVerdict::NeedsApproval,
            _ => AiVerdict::SuggestOnly,
        }
    }
}

/// Who starts the queries the AI writes on one connection. Ordered: each
/// leaves the person out of more than the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Running {
    /// The AI writes them; the person runs them, in Query.
    ByYou,
    /// Each one waits for the person.
    Ask,
    /// Reads run as soon as they are written and checked.
    Reads,
}

impl Running {
    pub const ALL: [Self; 3] = [Self::ByYou, Self::Ask, Self::Reads];

    /// What a connection's access level, and whether its reads run
    /// `unasked`, come to.
    #[must_use]
    pub const fn of(access: AiAccess, unasked: bool) -> Self {
        match (access, unasked) {
            (AiAccess::SuggestOnly, _) => Self::ByYou,
            (AiAccess::Read | AiAccess::DraftWrites, false) => Self::Ask,
            (AiAccess::Read | AiAccess::DraftWrites, true) => Self::Reads,
        }
    }

    /// The access level this needs, on a connection at `now`: one that
    /// drafts writes goes on drafting them.
    #[must_use]
    pub const fn access(self, now: AiAccess) -> AiAccess {
        match (self, now) {
            (Self::ByYou, _) => AiAccess::SuggestOnly,
            (_, AiAccess::DraftWrites) => AiAccess::DraftWrites,
            _ => AiAccess::Read,
        }
    }

    /// Whether moving to `self` from `now` must be confirmed by typing the
    /// database's name: any step further on a protected environment.
    #[must_use]
    pub fn needs_typed_confirmation(self, now: Self, protection: Protection) -> bool {
        protection == Protection::Protected && self > now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_called_by_its_schema_only_where_there_are_schemas() {
        assert_eq!(Dialect::Postgres.called("main", "orders"), "main.orders");
        assert_eq!(Dialect::Postgres.said("main.orders"), "main.orders");
        for dialect in [Dialect::MySql, Dialect::MariaDb] {
            assert_eq!(dialect.called("main", "orders"), "orders");
            assert_eq!(dialect.said("main.orders"), "orders");
            // A table of its own called so.
            assert_eq!(dialect.said("main"), "main");
            assert_eq!(dialect.said("mainly"), "mainly");
        }
    }

    #[test]
    fn who_starts_the_ais_queries_follows_its_access() {
        use {AiAccess as A, Running as R};
        // Left over from before it was lowered, it runs nothing.
        assert_eq!(R::of(A::SuggestOnly, true), R::ByYou);
        for (running, access) in [
            (R::ByYou, A::SuggestOnly),
            (R::Ask, A::Read),
            (R::Reads, A::Read),
        ] {
            assert_eq!(running.access(A::Read), access);
            assert_eq!(R::of(running.access(A::Read), running == R::Reads), running);
        }
        // Drafting writes isn't lost by choosing when reads run.
        assert_eq!(R::Reads.access(A::DraftWrites), A::DraftWrites);
        assert_eq!(R::ByYou.access(A::DraftWrites), A::SuggestOnly);
    }

    #[test]
    fn letting_the_ai_go_further_on_production_is_typed() {
        use Protection::{Protected, Shared};
        assert!(Running::Ask.needs_typed_confirmation(Running::ByYou, Protected));
        assert!(Running::Reads.needs_typed_confirmation(Running::Ask, Protected));
        assert!(!Running::Ask.needs_typed_confirmation(Running::Reads, Protected));
        assert!(!Running::Reads.needs_typed_confirmation(Running::ByYou, Shared));
    }

    #[test]
    fn saved_keys_round_trip_and_unknown_keys_are_none() {
        for engine in Engine::ALL {
            assert_eq!(Engine::from_key(engine.key()), Some(engine));
        }
        for mode in TlsMode::ALL {
            assert_eq!(TlsMode::from_key(mode.key()), Some(mode));
        }
        for access in AiAccess::ALL {
            assert_eq!(AiAccess::from_key(access.key()), Some(access));
        }
        assert_eq!(Engine::from_key("oracle"), None);
        assert_eq!(TlsMode::from_key(""), None);
    }

    #[test]
    fn postgres_13_is_refused_with_the_reason() {
        let error = Engine::Postgres.check(Version::new(13, 15)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "PostgreSQL 13.15 is older than 14.0, the oldest version Sequelizer supports"
        );
    }

    #[test]
    fn postgres_14_through_18_are_supported() {
        for major in 14..=18 {
            assert!(Engine::Postgres.check(Version::new(major, 0)).is_ok());
        }
    }

    #[test]
    fn version_dependent_features_follow_the_server() {
        let pg14 = Engine::Postgres.capabilities(Version::new(14, 12));
        let pg16 = Engine::Postgres.capabilities(Version::new(16, 4));
        assert!(!pg14.generic_plan && !pg14.io_stats && !pg14.index_last_used);
        assert!(pg16.generic_plan && pg16.io_stats && pg16.index_last_used);
        assert!(!pg14.view_security_invoker);
        assert!(
            Engine::Postgres
                .capabilities(Version::new(15, 0))
                .view_security_invoker
        );
    }

    #[test]
    fn postgres_reads_its_own_dialect_and_names_schemas() {
        let pg = Engine::Postgres.capabilities(Version::new(17, 0));
        assert_eq!(pg.dialect, Dialect::Postgres);
        assert_eq!(pg.table_container().word(), "schema");
    }

    #[test]
    fn postgres_scope_is_database_then_schema() {
        let caps = Engine::Postgres.capabilities(Version::new(16, 4));
        assert_eq!(caps.containers, [Container::Database, Container::Schema]);
        assert!(caps.has_schemas());
        assert!(caps.cheap_row_estimates);
    }

    #[test]
    fn every_kind_lives_in_a_level_the_engine_has() {
        for engine in Engine::ALL {
            let caps = engine.capabilities(engine.oldest_supported());
            for kind in caps.object_kinds {
                // An engine without schemas keeps them in the database.
                let level = if caps.has_schemas() {
                    kind.container()
                } else {
                    Container::Database
                };
                assert!(
                    caps.containers.contains(&level),
                    "{engine}: {kind:?} sits in a level the scope bar lacks"
                );
            }
        }
    }

    #[test]
    fn the_explorer_lists_what_a_database_holds() {
        let caps = Engine::Postgres.capabilities(Version::new(16, 4));
        let work: Vec<ObjectKind> = caps.work_kinds().collect();
        assert_eq!(work.first(), Some(&ObjectKind::Table));
        assert!(work.contains(&ObjectKind::Publication));
        // What is installed is for anyone to see.
        assert!(work.contains(&ObjectKind::Extension));
    }

    #[test]
    fn production_starts_at_suggest_only() {
        assert_eq!(
            AiAccess::default_for(Protection::Protected),
            AiAccess::SuggestOnly
        );
        assert_eq!(AiAccess::default_for(Protection::Shared), AiAccess::Read);
    }

    #[test]
    fn raising_production_needs_the_typed_name() {
        let prod = Protection::Protected;
        assert!(!AiAccess::SuggestOnly.needs_typed_confirmation(prod));
        assert!(AiAccess::Read.needs_typed_confirmation(prod));
        assert!(AiAccess::DraftWrites.needs_typed_confirmation(prod));
        assert!(!AiAccess::DraftWrites.needs_typed_confirmation(Protection::Shared));
    }

    #[test]
    fn the_ai_never_runs_schema_or_admin_statements() {
        let levels = [AiAccess::SuggestOnly, AiAccess::Read, AiAccess::DraftWrites];
        for level in levels {
            assert_eq!(level.verdict(StatementKind::Ddl), AiVerdict::SuggestOnly);
            assert_eq!(level.verdict(StatementKind::Admin), AiVerdict::SuggestOnly);
        }
    }

    #[test]
    fn writes_always_wait_for_a_person() {
        assert_eq!(
            AiAccess::DraftWrites.verdict(StatementKind::Write),
            AiVerdict::NeedsApproval
        );
        assert_eq!(
            AiAccess::Read.verdict(StatementKind::Write),
            AiVerdict::SuggestOnly
        );
        assert_eq!(
            AiAccess::SuggestOnly.verdict(StatementKind::Read),
            AiVerdict::SuggestOnly
        );
        assert_eq!(AiAccess::Read.verdict(StatementKind::Read), AiVerdict::Run);
    }

    #[test]
    fn versions_compare_by_major_then_minor() {
        assert!(Version::new(16, 4) > Version::new(16, 0));
        assert!(Version::new(16, 0) > Version::new(15, 9));
    }
}
