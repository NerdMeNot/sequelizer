//! Sequelizer's own store on this Mac: one SQLite file.
//!
//! It holds what Sequelizer learns and does, never the user's table rows:
//! query history (searchable), the audit log of what the AI ran and people changed,
//! notes about tables ("table memory"), and each database's cached
//! [`Catalog`] so the assistant starts warm.
//!
//! Every call blocks on file IO. Call it from a background executor, never
//! from the UI thread.
//!
//! The file is ordinary SQLite, so anyone can open it and see exactly what
//! Sequelizer keeps.

mod ai;
mod atlas;
mod catalog;
mod connection_ai;
mod dashboards;
mod environment;
mod events;
mod fits;
mod group;
mod health;
mod knowledge;
mod lake;
mod misfit;
mod open_tabs;
mod optimise;
mod own_setting;
mod questions;
mod schema;
mod shift;
mod threads;
mod uses;
mod values;
mod verified;

pub use ai::{AiProvider, AiSpend, AiUse, Check, JobSpend, KeyFrom};
pub use connection_ai::ConnectionAi;
pub use dashboards::{Dashboard, KeptView};
pub use environment::{Environment, EnvironmentProblem};
pub use events::Event;
pub use group::{Elsewhere, Group, Joining, Suggestion, database_key};
pub use knowledge::{KNOWLEDGE_VERSIONS, Knowledge, Proposal, Write, Written};
pub use misfit::{Misfit, Side};
pub use open_tabs::{KeptQuery, KeptTab, LeftOff};
pub use optimise::Aside;
pub use own_setting::OwnSetting;
pub use questions::{NewQuestion, Question, Version};
pub use shift::Unseen;
pub use threads::{
    AboutFrom, StepKind, ThreadAbout, ThreadQuery, ThreadStep, ThreadSummary, ThreadTurn, Whose,
};
pub use uses::{Kept, KeptAs};
pub use values::{KeptColumn, ValueWord};
pub use verified::Verified;

use std::borrow::Cow;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use sequelizer_context::{Catalog, Shift};
use sequelizer_engine::cloud::CloudLogin;
use sequelizer_engine::lake::LakePlace;
use sequelizer_engine::overview::{Reading, TableReading};
use sequelizer_engine::storage::StoreKeys;
use sequelizer_engine::way::Way;
use sequelizer_engine::{
    AiAccess, Engine, HostKey, Jump, ObjectKind, Route, SshKey, Surface, TlsMode,
};

/// What can go wrong with the local store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("local store: {0}")]
    Sqlite(Box<rusqlite::Error>),
    #[error(
        "the local store was written by a newer Sequelizer (schema {found}; this build knows {known})"
    )]
    TooNew { found: i64, known: i64 },
    #[error("the local store couldn't be copied before it is upgraded: {0}")]
    Copy(Box<str>),
    #[error("the local store holds a value this build cannot read: {0}")]
    Unreadable(Box<str>),
    #[error("a connection named {0:?} is already saved")]
    NameTaken(Box<str>),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(Box::new(error))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Which database something belongs to: a saved connection and a database
/// on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope<'a> {
    pub connection: &'a str,
    pub database: &'a str,
}

/// How many recently opened objects are kept per database.
pub const RECENT_OBJECTS: u32 = 8;

/// An object pinned to the top of the explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub kind: ObjectKind,
}

/// SQL the person saved by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSql {
    pub id: i64,
    pub name: Box<str>,
    pub sql: Box<str>,
    /// Seconds since the Unix epoch, when last saved.
    pub saved_at: u64,
}

/// Who ran a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Person,
    Ai,
}

impl Actor {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Ai => "ai",
        }
    }

    fn parse(text: &str) -> Result<Self> {
        match text {
            "person" => Ok(Self::Person),
            "ai" => Ok(Self::Ai),
            other => Err(Error::Unreadable(format!("actor {other:?}").into())),
        }
    }
}

/// A statement that ran, for the history.
#[derive(Debug, Clone, Copy)]
pub struct Ran<'a> {
    pub scope: Scope<'a>,
    pub sql: &'a str,
    pub actor: Actor,
    pub duration_ms: u32,
    /// Rows returned or changed, when the driver knows.
    pub rows: Option<u64>,
    /// The server's error text, if it failed.
    pub error: Option<&'a str>,
}

/// One history entry read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    /// Unix seconds.
    pub ran_at: i64,
    pub sql: Box<str>,
    pub actor: Actor,
    pub duration_ms: u32,
    pub rows: Option<u64>,
    pub error: Option<Box<str>>,
}

/// An action for the audit log: anything the AI ran, and what the
/// person did that changed something.
#[derive(Debug, Clone, Copy)]
pub struct Audit<'a> {
    pub scope: Scope<'a>,
    pub actor: Actor,
    pub surface: Surface,
    pub sql: &'a str,
    /// The question the AI was answering, when the AI ran it.
    pub question: Option<&'a str>,
    /// Who approved it, when approval was needed.
    pub approved_by: Option<&'a str>,
    /// What happened: "ok, 3 rows", or the error.
    pub outcome: &'a str,
}

/// One audit entry read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: i64,
    pub at: i64,
    pub actor: Actor,
    pub surface: Surface,
    pub sql: Box<str>,
    pub question: Option<Box<str>>,
    pub approved_by: Option<Box<str>>,
    pub outcome: Box<str>,
}

/// A connection's settings, as the person entered them. The password is
/// never part of it: it goes to the Keychain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionSettings<'a> {
    pub name: &'a str,
    pub engine: Engine,
    pub host: &'a str,
    pub port: u16,
    pub database: &'a str,
    pub user: &'a str,
    pub tls: TlsMode,
    /// The id of the environment it is in.
    pub environment: i64,
    pub ai_access: AiAccess,
    /// What it is reached through, if anything.
    pub way: Option<&'a Way>,
    /// The database it is an environment (or replica) of.
    pub joining: Joining<'a>,
    /// A read replica of another connection in its database.
    pub replica: bool,
    pub password: &'a PasswordFrom,
    /// Where the lake is, for a lake.
    pub lake: Option<&'a LakePlace>,
    /// The database's file, for an engine that keeps one in a file.
    pub file: Option<&'a str>,
    /// How its files in a store are reached, when that needs a key.
    pub keys: Option<&'a StoreKeys>,
}

/// Where a saved connection's password comes from, as the person chose.
/// Nothing outside Sequelizer is read for it, but the cloud's login they
/// picked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PasswordFrom {
    /// Kept by Sequelizer once the server accepts it.
    #[default]
    System,
    /// Asked each time the connection opens; never kept.
    Ask,
    /// Made as each connection opens, for a login a cloud vouches for.
    Cloud(CloudLogin),
}

impl PasswordFrom {
    /// As the store keeps it.
    #[must_use]
    pub fn key(&self) -> Cow<'static, str> {
        match self {
            Self::System => "system".into(),
            Self::Ask => "ask".into(),
            Self::Cloud(login) => format!("cloud:{}", login.key()).into(),
        }
    }

    /// From [`Self::key`]. A source no longer offered (libpq's files, a
    /// command) reads as [`Self::Ask`]: the password is typed in the
    /// window, never read from outside.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "system" => Some(Self::System),
            "ask" | "libpq" => Some(Self::Ask),
            _ if key.starts_with("command:") => Some(Self::Ask),
            _ => CloudLogin::from_key(key.strip_prefix("cloud:")?).map(Self::Cloud),
        }
    }
}

/// How the store marks an SSH key copied into Sequelizer, in the column
/// that otherwise holds a key file's path.
const KEPT_KEY: &str = "kept:";
/// And a bastion signed in to with a password.
const PASSWORD_KEY: &str = "password:";

/// A file the person chose, copied in: its name, as it was called, and its
/// text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptFile {
    pub name: Box<str>,
    pub pem: Box<[u8]>,
}

/// The TLS files kept for a connection. The client certificate's key is a
/// secret and is kept with the passwords, not here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsFiles {
    pub ca: Option<KeptFile>,
    pub client_cert: Option<KeptFile>,
}

/// A saved connection read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedConnection {
    pub id: i64,
    /// What its history, saved SQL and catalog are kept under: made up
    /// when it is first saved, and never shown. [`SavedConnection::title`]
    /// is what people read.
    pub name: Box<str>,
    pub engine: Engine,
    pub host: Box<str>,
    pub port: u16,
    pub database: Box<str>,
    pub user: Box<str>,
    pub tls: TlsMode,
    pub environment: Environment,
    pub ai_access: AiAccess,
    pub way: Option<Way>,
    /// The database it is an environment (or replica) of.
    pub group: Group,
    /// A read replica of another connection in its database.
    pub replica: bool,
    /// What tells it from another of its database in the same environment.
    pub apart: Option<Box<str>>,
    pub password: PasswordFrom,
    /// The server's version when it was last opened, as it reported it.
    pub server_version: Option<Box<str>>,
    /// Unix seconds, when it was last opened.
    pub last_used_at: Option<i64>,
    /// Where the lake is, for a lake.
    pub lake: Option<LakePlace>,
    /// The database's file, for an engine that keeps one in a file.
    pub file: Option<Box<str>>,
    /// How its files in a store are reached, when that needs a key.
    pub keys: Option<StoreKeys>,
}

impl SavedConnection {
    /// Which of its database's environments it is: "staging", "staging
    /// replica", or "staging (10.0.0.4)" where there is another.
    #[must_use]
    pub fn place(&self) -> String {
        let replica = if self.replica { " replica" } else { "" };
        match &self.apart {
            Some(apart) => format!("{}{replica} ({apart})", self.environment.name),
            None => format!("{}{replica}", self.environment.name),
        }
    }

    /// What people call it: "orders · staging".
    #[must_use]
    pub fn title(&self) -> String {
        format!("{} · {}", self.group.name, self.place())
    }

    /// The file it is opened from: the database's own, or a lake's catalog.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        let catalog = || self.lake.as_ref()?.catalog.path();
        self.file.as_deref().or_else(catalog)
    }
}

/// The local store. One per app; not shared across threads.
#[derive(Debug)]
pub struct Store {
    db: Connection,
    /// Why the last change nobody waited for wasn't kept, until it is told.
    unkept: Option<Box<str>>,
}

/// How a bastion's key is written in its column; an agent's is nothing.
fn key_said(key: &SshKey) -> Option<String> {
    match key {
        SshKey::Agent => None,
        SshKey::File(path) => Some(path.to_string()),
        SshKey::Kept(name) => Some(format!("{KEPT_KEY}{name}")),
        SshKey::Password => Some(PASSWORD_KEY.to_owned()),
    }
}

impl Store {
    /// Opens (or creates) the store at `path` and brings its schema up to date.
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        // WAL: readers never wait for the writer, and a crash loses at most
        // the last transaction. Returns the new mode, which we do not need.
        db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        Self::prepare(db)
    }

    /// A store that lives only in memory, for tests and previews.
    pub fn open_in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut db: Connection) -> Result<Self> {
        // A 2 MiB page cache at most (negative = KiB), so the store's memory
        // stays small however large the file grows. Each change is on the
        // disk before it counts as kept, and the file itself is only written
        // to once the disk says it has what it is written from: a power cut
        // loses nothing kept and breaks nothing. Changes come at a person's
        // pace, so waiting for the disk costs nothing anybody feels.
        db.execute_batch(
            "PRAGMA cache_size = -2048;
             PRAGMA foreign_keys = ON;
             PRAGMA synchronous = FULL;
             PRAGMA fullfsync = ON;
             PRAGMA checkpoint_fullfsync = ON;
             PRAGMA busy_timeout = 2000;",
        )?;
        // One that reads and then writes takes the file as it begins: begun as
        // a reader it would be refused at once, not wait, where another
        // copy of the app wrote meanwhile.
        db.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
        schema::migrate(&mut db)?;
        Ok(Self { db, unkept: None })
    }

    /// What `done` gave. A change that failed is remembered, to be told by
    /// whoever runs the store: for one whose asker doesn't wait.
    pub fn noted<T>(&mut self, done: Result<T>) -> Option<T> {
        match done {
            Ok(gave) => Some(gave),
            // Of a connection forgotten meanwhile: there is nothing to keep it for.
            Err(Error::Sqlite(error)) if is_of_nothing(&error) => None,
            Err(error) => {
                let why = match error {
                    Error::Sqlite(error) => error.to_string(),
                    error => error.to_string(),
                };
                self.unkept = Some(why.into());
                None
            }
        }
    }

    /// Why a change wasn't kept, once, where one wasn't since last asked.
    pub fn take_unkept(&mut self) -> Option<Box<str>> {
        self.unkept.take()
    }

    /// Adds a statement to the history. Returns its id.
    pub fn record(&self, ran: &Ran<'_>) -> Result<i64> {
        let rows =
            ran.rows.map(i64::try_from).transpose().map_err(|_| {
                Error::Unreadable("a row count larger than SQLite can store".into())
            })?;
        self.db
            .prepare(
                "INSERT INTO history (connection, database, sql, actor, duration_ms, rows, error)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                ran.scope.connection,
                ran.scope.database,
                ran.sql,
                ran.actor.as_str(),
                ran.duration_ms,
                rows,
                ran.error,
            ])?;
        let id = self.db.last_insert_rowid();
        // Looked at now and then, and at once after a long one.
        if id % 100 == 0 || ran.sql.len() > LONG_STATEMENT {
            self.trim_history(ran.scope)?;
        }
        Ok(id)
    }

    /// Lets go of what is past [`KEEP_STATEMENTS`] or [`KEEP_SQL`], the
    /// oldest first. The newest statement stays, however long it is.
    fn trim_history(&self, scope: Scope<'_>) -> Result<()> {
        self.db
            .prepare(
                "DELETE FROM history WHERE id IN (
                    SELECT id FROM (
                        SELECT id, row_number() OVER newest AS place,
                               sum(octet_length(sql)) OVER newest AS bytes
                        FROM history WHERE connection = ?1 AND database = ?2
                        WINDOW newest AS (ORDER BY ran_at DESC, id DESC ROWS UNBOUNDED PRECEDING))
                    WHERE place > ?3 OR (bytes > ?4 AND place > 1))",
            )?
            .execute(params![
                scope.connection,
                scope.database,
                KEEP_STATEMENTS,
                KEEP_SQL
            ])?;
        Ok(())
    }

    /// Deletes all history of `scope`, so that its SQL can't be read back
    /// out of the file either. The audit log keeps its own record.
    pub fn clear_history(&self, scope: Scope<'_>) -> Result<()> {
        self.db.execute(
            "DELETE FROM history WHERE connection = ?1 AND database = ?2",
            params![scope.connection, scope.database],
        )?;
        // The words stay in the search's index until it is merged, in the
        // file's free pages until it is written anew, and in the log beside
        // it until that is emptied.
        self.db.execute_batch(
            "INSERT INTO history_text (history_text) VALUES ('optimize');
             VACUUM;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        Ok(())
    }

    /// How many statements history holds for `scope`. Read from the index
    /// that orders history, so it stays quick however long history grows.
    pub fn history_count(&self, scope: Scope<'_>) -> Result<u64> {
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM history WHERE connection = ?1 AND database = ?2",
            params![scope.connection, scope.database],
            |r| r.get(0),
        )?;
        // A count is never negative.
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Removes history entry `id` of `scope`, and its search text;
    /// whether there was one. The audit log keeps its own record.
    pub fn forget_history(&self, scope: Scope<'_>, id: i64) -> Result<bool> {
        let removed = self.db.execute(
            "DELETE FROM history WHERE id = ?1 AND connection = ?2 AND database = ?3",
            params![id, scope.connection, scope.database],
        )?;
        Ok(removed > 0)
    }

    /// The newest history entries for `scope`, optionally only those whose
    /// SQL contains every word of `search` (prefix match, any case).
    pub fn history(
        &self,
        scope: Scope<'_>,
        search: Option<&str>,
        limit: u32,
    ) -> Result<Vec<HistoryEntry>> {
        let query = search.map(fts_query).filter(|q| !q.is_empty());
        let sql = if query.is_some() {
            "SELECT h.id, h.ran_at, h.sql, h.actor, h.duration_ms, h.rows, h.error
             FROM history_text t JOIN history h ON h.id = t.rowid
             WHERE history_text MATCH ?3 AND h.connection = ?1 AND h.database = ?2
             ORDER BY h.ran_at DESC, h.id DESC LIMIT ?4"
        } else {
            "SELECT id, ran_at, sql, actor, duration_ms, rows, error
             FROM history WHERE connection = ?1 AND database = ?2 AND ?3 IS NULL
             ORDER BY ran_at DESC, id DESC LIMIT ?4"
        };
        let mut statement = self.db.prepare(sql)?;
        let rows = statement.query_map(
            params![scope.connection, scope.database, query, limit],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, u32>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (id, ran_at, sql, actor, duration_ms, count, error) = row?;
            Ok(HistoryEntry {
                id,
                ran_at,
                sql: sql.into_boxed_str(),
                actor: Actor::parse(&actor)?,
                duration_ms,
                rows: count.map(non_negative).transpose()?,
                error: error.map(String::into_boxed_str),
            })
        })
        .collect()
    }

    /// Appends to the audit log. The log cannot be edited or deleted from
    /// through SQL: triggers refuse it.
    pub fn audit(&self, entry: &Audit<'_>) -> Result<i64> {
        insert_audit(&self.db, entry)
    }

    /// The newest audit entries for `scope`.
    pub fn audit_log(&self, scope: Scope<'_>, limit: u32) -> Result<Vec<AuditEntry>> {
        let mut statement = self.db.prepare(
            "SELECT id, at, actor, surface, sql, question, approved_by, outcome
             FROM audit WHERE connection = ?1 AND database = ?2
             ORDER BY at DESC, id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        rows.map(|row| {
            let (id, at, actor, surface, sql, question, approved_by, outcome) = row?;
            Ok(AuditEntry {
                id,
                at,
                actor: Actor::parse(&actor)?,
                surface: parse_surface(&surface)?,
                sql: sql.into_boxed_str(),
                question: question.map(String::into_boxed_str),
                approved_by: approved_by.map(String::into_boxed_str),
                outcome: outcome.into_boxed_str(),
            })
        })
        .collect()
    }

    /// Saves a connection: a new one when `id` is `None`, else replaces
    /// the settings of `id`. Returns its id. Names are unique.
    pub fn save_connection(
        &mut self,
        id: Option<i64>,
        settings: &ConnectionSettings<'_>,
    ) -> Result<i64> {
        let ConnectionSettings {
            name,
            engine,
            host,
            port,
            database,
            user,
            tls,
            environment,
            ai_access,
            way,
            joining,
            replica,
            password,
            lake,
            file,
            keys,
        } = *settings;
        let tx = self.db.transaction()?;
        let group = group::place(&tx, joining)?;
        let before: Option<(i64, String)> = match id {
            Some(id) => tx
                .query_row(
                    "SELECT group_id, name FROM saved_connection WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?,
            None => None,
        };
        let route = way.and_then(Way::bastion);
        let key = route.and_then(|route| key_said(&route.key));
        let values = params![
            name,
            engine.key(),
            host,
            port,
            database,
            user,
            tls.key(),
            environment,
            ai_access.key(),
            route.map(|route| &*route.host),
            route.map(|route| route.port),
            route.map(|route| &*route.user),
            key,
            id,
            group,
            replica,
            password.key(),
            file,
            route.and_then(|route| route.jump.as_ref()).map(Jump::key),
            way.and_then(Way::key),
        ];
        let saved = match id {
            None => tx
                .execute(
                    // ?14, the id, is NULL here: the next never given.
                    "INSERT INTO saved_connection
                     (id, name, engine, host, port, database, login, tls, environment_id, ai_access,
                      ssh_host, ssh_port, ssh_user, ssh_key, group_id, replica, password_from,
                      file, ssh_jump, way, created_at)
                     VALUES (ifnull(?14, (SELECT id + 1 FROM last_id WHERE of = 'saved_connection')),
                             ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?15, ?16,
                             ?17, ?18, ?19, ?20, unixepoch())",
                    values,
                )
                .map(|_| tx.last_insert_rowid()),
            Some(id) => tx
                .execute(
                    "UPDATE saved_connection SET name = ?1, engine = ?2, host = ?3, port = ?4,
                     database = ?5, login = ?6, tls = ?7, environment_id = ?8, ai_access = ?9,
                     ssh_host = ?10, ssh_port = ?11, ssh_user = ?12, ssh_key = ?13,
                     group_id = ?15, replica = ?16, password_from = ?17, file = ?18,
                     ssh_jump = ?19, way = ?20
                     WHERE id = ?14",
                    values,
                )
                .map(|_| id),
        };
        let saved = saved.map_err(|error| match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => Error::NameTaken(name.into()),
            _ => error.into(),
        })?;
        lake::write(&tx, saved, lake)?;
        lake::write_keys(&tx, saved, keys)?;
        if id.is_none() {
            connection_ai::start_new(&tx, saved, environment)?;
        }
        group::forget_empty(&tx)?;
        if let Some((before, called)) = before {
            group::carry_knowledge(&tx, before, group)?;
            if *called != *name {
                carry_name(&tx, &called, name)?;
            }
        }
        tx.commit()?;
        Ok(saved)
    }

    /// Every saved connection, the most recently used first.
    pub fn connections(&self) -> Result<Vec<SavedConnection>> {
        self.read_connections().map(group::told_apart)
    }

    fn read_connections(&self) -> Result<Vec<SavedConnection>> {
        let mut lakes = lake::all(&self.db)?;
        let mut keys = lake::all_keys(&self.db)?;
        let mut statement = self.db.prepare(
            "SELECT c.id, c.name, engine, host, port, database, login, tls, e.id, ai_access,
                    last_used_at, ssh_host, ssh_port, ssh_user, ssh_key, server_version,
                    e.name, e.protection, e.hue, g.id, g.name, c.replica, c.password_from, c.file,
                    ssh_jump, way
             FROM saved_connection c JOIN environment e ON e.id = c.environment_id
                  JOIN database_group g ON g.id = c.group_id
             ORDER BY last_used_at IS NULL, last_used_at DESC, c.name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, u16>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                (
                    row.get::<_, i64>(8)?,
                    row.get::<_, String>(16)?,
                    row.get::<_, String>(17)?,
                    row.get::<_, String>(18)?,
                ),
                row.get::<_, String>(9)?,
                row.get::<_, Option<i64>>(10)?,
                (
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<u16>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(24)?,
                    row.get::<_, Option<String>>(25)?,
                ),
                row.get::<_, Option<String>>(15)?,
                (
                    row.get::<_, i64>(19)?,
                    row.get::<_, String>(20)?,
                    row.get::<_, bool>(21)?,
                    row.get::<_, String>(22)?,
                    row.get::<_, Option<String>>(23)?,
                ),
            ))
        })?;
        rows.map(|row| {
            let (
                id,
                name,
                engine,
                host,
                port,
                database,
                user,
                tls,
                environment,
                ai_access,
                last_used_at,
                through,
                server_version,
                (group_id, group_name, replica, password, file),
            ) = row?;
            let unreadable =
                |what: &str, value: &str| Error::Unreadable(format!("{what} {value:?}").into());
            Ok(SavedConnection {
                id,
                engine: Engine::from_key(&engine).ok_or_else(|| unreadable("engine", &engine))?,
                tls: TlsMode::from_key(&tls).ok_or_else(|| unreadable("TLS mode", &tls))?,
                environment: {
                    let (id, name, protection, hue) = environment;
                    environment::read_environment(id, name, &protection, &hue)?
                },
                ai_access: AiAccess::from_key(&ai_access)
                    .ok_or_else(|| unreadable("AI access", &ai_access))?,
                name: name.into(),
                host: host.into(),
                port,
                database: database.into(),
                user: user.into(),
                way: way(through)?,
                server_version: server_version.map(String::into_boxed_str),
                last_used_at,
                group: Group {
                    id: group_id,
                    name: group_name.into(),
                },
                replica,
                apart: None,
                password: PasswordFrom::from_key(&password)
                    .ok_or_else(|| unreadable("password source", &password))?,
                lake: lakes.remove(&id),
                file: file.map(String::into_boxed_str),
                keys: keys.remove(&id),
            })
        })
        .collect()
    }

    /// Notes that `id` was just opened on a server reporting `version`, so
    /// it sorts first and the list can say what it runs.
    pub fn connection_opened(&self, id: i64, version: &str) -> Result<()> {
        self.db.execute(
            "UPDATE saved_connection SET last_used_at = unixepoch(), server_version = ?2
             WHERE id = ?1",
            params![id, version],
        )?;
        Ok(())
    }

    /// One of the app's own settings, if it was ever set.
    pub fn setting(&self, key: &str) -> Result<Option<Box<str>>> {
        let value = self
            .db
            .query_row("SELECT value FROM setting WHERE key = ?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .optional()?;
        Ok(value.map(String::into_boxed_str))
    }

    /// Forgets a setting, as if never set.
    pub fn forget_setting(&self, key: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM setting WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO setting (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Trusts the key of an SSH server, as the person confirmed it.
    pub fn trust_host_key(&self, key: &HostKey) -> Result<()> {
        let HostKey {
            host,
            port,
            fingerprint,
        } = key;
        self.db.execute(
            "INSERT OR IGNORE INTO ssh_host_key (host, port, fingerprint) VALUES (?1, ?2, ?3)",
            params![host, port, fingerprint],
        )?;
        Ok(())
    }

    /// Keeps the TLS files chosen for saved connection `id`, replacing
    /// any kept before; `None` for both forgets them.
    pub fn set_tls_files(&self, id: i64, files: &TlsFiles) -> Result<()> {
        if files.ca.is_none() && files.client_cert.is_none() {
            self.db
                .execute("DELETE FROM connection_tls WHERE connection_id = ?1", [id])?;
            return Ok(());
        }
        let (ca_name, ca) = files.ca.as_ref().map(|f| (&*f.name, &*f.pem)).unzip();
        let (client_name, client) = files
            .client_cert
            .as_ref()
            .map(|f| (&*f.name, &*f.pem))
            .unzip();
        self.db.execute(
            "INSERT INTO connection_tls (connection_id, ca, ca_name, client_cert, client_name)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (connection_id) DO UPDATE SET ca = excluded.ca,
                ca_name = excluded.ca_name, client_cert = excluded.client_cert,
                client_name = excluded.client_name",
            params![id, ca, ca_name, client, client_name],
        )?;
        Ok(())
    }

    /// The TLS files kept for saved connection `id`; none when nothing
    /// was chosen.
    pub fn tls_files(&self, id: i64) -> Result<TlsFiles> {
        let read = self
            .db
            .query_row(
                "SELECT ca, ca_name, client_cert, client_name FROM connection_tls
                 WHERE connection_id = ?1",
                [id],
                |row| {
                    let file = |pem: Option<Vec<u8>>, name: Option<String>| {
                        pem.map(|pem| KeptFile {
                            name: name.unwrap_or_default().into(),
                            pem: pem.into(),
                        })
                    };
                    Ok(TlsFiles {
                        ca: file(row.get(0)?, row.get(1)?),
                        client_cert: file(row.get(2)?, row.get(3)?),
                    })
                },
            )
            .optional()?;
        Ok(read.unwrap_or_default())
    }

    /// How many tables the catalog cached for `scope` holds; `None` when
    /// none is cached. Counted, never read whole: for Home.
    pub fn cached_tables(&self, scope: Scope<'_>) -> Result<Option<u64>> {
        let cached: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM ctx_meta WHERE connection = ?1 AND database = ?2)",
            params![scope.connection, scope.database],
            |row| row.get(0),
        )?;
        if !cached {
            return Ok(None);
        }
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM ctx_table
             WHERE connection = ?1 AND database = ?2 AND kind = 0",
            params![scope.connection, scope.database],
            |row| row.get(0),
        )?;
        Ok(Some(u64::try_from(count).unwrap_or_default()))
    }

    /// The schemas of the catalog cached for `scope`, by name: what the
    /// AI's scope is picked from. Empty when none is cached.
    pub fn cached_schemas(&self, scope: Scope<'_>) -> Result<Vec<Box<str>>> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT schema FROM ctx_table WHERE connection = ?1 AND database = ?2
             ORDER BY schema",
        )?;
        let schemas = statement
            .query_map(params![scope.connection, scope.database], |row| {
                row.get::<_, String>(0)
            })?
            .map(|schema| schema.map(String::into_boxed_str))
            .collect::<rusqlite::Result<_>>()?;
        Ok(schemas)
    }

    /// Tables of the catalog cached for `scope` whose name holds `needle`,
    /// case ignored, shortest name first, at most `limit`: ⌘P's tables on
    /// a database's other environments, found without connecting there.
    pub fn cached_tables_named(
        &self,
        scope: Scope<'_>,
        needle: &str,
        limit: u32,
    ) -> Result<Vec<(Box<str>, Box<str>)>> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT schema, tbl FROM ctx_table
             WHERE connection = ?1 AND database = ?2 AND kind = 0
                   AND instr(lower(tbl), lower(?3)) > 0
             ORDER BY length(tbl), tbl, schema LIMIT ?4",
        )?;
        let found = statement
            .query_map(
                params![scope.connection, scope.database, needle, limit],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )?
            .map(|found| found.map(|(s, t)| (s.into_boxed_str(), t.into_boxed_str())))
            .collect::<rusqlite::Result<_>>()?;
        Ok(found)
    }

    /// How far this Mac's clock is ahead of UTC now, in seconds, as the
    /// system's time zone says: SQLite reads it for us, so a time of day
    /// can be shown without a time-zone library.
    pub fn local_offset(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT CAST(strftime('%s', 'now', 'localtime') AS INTEGER)
                  - CAST(strftime('%s', 'now') AS INTEGER)",
            [],
            |row| row.get(0),
        )?)
    }

    /// How many CA certificates and client certificates are kept, across
    /// every saved connection.
    pub fn kept_certificates(&self) -> Result<(u64, u64)> {
        let (ca, client): (i64, i64) = self.db.query_row(
            "SELECT count(ca), count(client_cert) FROM connection_tls",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((
            u64::try_from(ca).unwrap_or_default(),
            u64::try_from(client).unwrap_or_default(),
        ))
    }

    /// The host keys trusted for the SSH server at `host:port`.
    pub fn trusted_host_keys(&self, host: &str, port: u16) -> Result<Vec<HostKey>> {
        let mut statement = self.db.prepare(
            "SELECT fingerprint FROM ssh_host_key WHERE host = ?1 AND port = ?2 ORDER BY trusted_at",
        )?;
        let rows = statement.query_map(params![host, port], |row| row.get::<_, String>(0))?;
        rows.map(|row| {
            Ok(HostKey {
                host: host.into(),
                port,
                fingerprint: row?.into(),
            })
        })
        .collect()
    }

    /// Saves `sql` under `name` for one database; a name saved before is
    /// replaced. Returns its id; the newest saved comes first in
    /// [`Self::saved_sql`].
    pub fn save_sql(&self, scope: Scope<'_>, name: &str, sql: &str) -> Result<i64> {
        let id = self.db.query_row(
            "INSERT INTO saved_sql (connection, database, name, sql, touched)
             VALUES (?1, ?2, ?3, ?4, (SELECT coalesce(max(touched), 0) + 1 FROM saved_sql))
             ON CONFLICT (connection, database, name) DO UPDATE
                SET sql = excluded.sql, saved_at = unixepoch(), touched = excluded.touched
             RETURNING id",
            params![scope.connection, scope.database, name, sql],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    /// The SQL saved for one database, newest first.
    pub fn saved_sql(&self, scope: Scope<'_>) -> Result<Vec<SavedSql>> {
        let mut statement = self.db.prepare(
            "SELECT id, name, sql, saved_at FROM saved_sql
             WHERE connection = ?1 AND database = ?2 ORDER BY touched DESC",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |row| {
            Ok(SavedSql {
                id: row.get(0)?,
                name: row.get::<_, String>(1)?.into_boxed_str(),
                sql: row.get::<_, String>(2)?.into_boxed_str(),
                // A time before 1970 can only be a damaged file: read as 0.
                saved_at: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
            })
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Deletes saved SQL. Returns whether it was there.
    pub fn forget_sql(&self, id: i64) -> Result<bool> {
        let changed = self
            .db
            .execute("DELETE FROM saved_sql WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Pins an object to the top of the explorer. Pinning it again keeps
    /// its place.
    pub fn pin(&self, scope: Scope<'_>, schema: &str, name: &str, kind: ObjectKind) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO pinned (connection, database, schema, name, kind)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![scope.connection, scope.database, schema, name, kind.key()],
        )?;
        Ok(())
    }

    /// Takes a pin away. Returns whether there was one.
    pub fn unpin(
        &self,
        scope: Scope<'_>,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) -> Result<bool> {
        let changed = self.db.execute(
            "DELETE FROM pinned WHERE connection = ?1 AND database = ?2 AND schema = ?3
               AND name = ?4 AND kind = ?5",
            params![scope.connection, scope.database, schema, name, kind.key()],
        )?;
        Ok(changed > 0)
    }

    /// The pins of one database, oldest first. A kind this version does
    /// not know is passed over.
    pub fn pins(&self, scope: Scope<'_>) -> Result<Vec<Pin>> {
        let mut statement = self.db.prepare(
            "SELECT schema, name, kind FROM pinned WHERE connection = ?1 AND database = ?2
             ORDER BY rowid",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.filter_map(|row| match row {
            Ok((schema, name, kind)) => ObjectKind::from_key(&kind).map(|kind| {
                Ok(Pin {
                    schema: schema.into_boxed_str(),
                    name: name.into_boxed_str(),
                    kind,
                })
            }),
            Err(error) => Some(Err(error.into())),
        })
        .collect()
    }

    /// Notes that an object was just opened, so it comes first among the
    /// recent ones. Only the newest [`RECENT_OBJECTS`] are kept.
    pub fn object_opened(
        &mut self,
        scope: Scope<'_>,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let key = params![scope.connection, scope.database, schema, name, kind.key()];
        tx.execute(
            "DELETE FROM recent_object WHERE connection = ?1 AND database = ?2 AND schema = ?3
               AND name = ?4 AND kind = ?5",
            key,
        )?;
        tx.execute(
            "INSERT INTO recent_object (connection, database, schema, name, kind)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            key,
        )?;
        tx.execute(
            "DELETE FROM recent_object WHERE connection = ?1 AND database = ?2 AND rowid NOT IN
               (SELECT rowid FROM recent_object WHERE connection = ?1 AND database = ?2
                ORDER BY rowid DESC LIMIT ?3)",
            params![scope.connection, scope.database, RECENT_OBJECTS],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The objects opened lately in one database, newest first. A kind
    /// this version does not know is passed over.
    pub fn recent_objects(&self, scope: Scope<'_>) -> Result<Vec<Pin>> {
        let mut statement = self.db.prepare(
            "SELECT schema, name, kind FROM recent_object WHERE connection = ?1 AND database = ?2
             ORDER BY rowid DESC",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.filter_map(|row| match row {
            Ok((schema, name, kind)) => ObjectKind::from_key(&kind).map(|kind| {
                Ok(Pin {
                    schema: schema.into_boxed_str(),
                    name: name.into_boxed_str(),
                    kind,
                })
            }),
            Err(error) => Some(Err(error.into())),
        })
        .collect()
    }

    /// Notes that `id` was just opened, so it sorts first.
    pub fn connection_used(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE saved_connection SET last_used_at = unixepoch() WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    /// Forgets a saved connection and what was set for it alone. Its
    /// secrets are the caller's to remove. Returns whether there was one.
    pub fn forget_connection(&mut self, id: i64) -> Result<bool> {
        let tx = self.db.transaction()?;
        let changed = tx.execute("DELETE FROM saved_connection WHERE id = ?1", [id])?;
        for own in OwnSetting::ALL {
            tx.execute("DELETE FROM setting WHERE key = ?1", [own.key(id)])?;
        }
        group::forget_empty(&tx)?;
        tx.commit()?;
        Ok(changed > 0)
    }

    pub fn save_catalog(
        &mut self,
        scope: Scope<'_>,
        fingerprint: &str,
        catalog: &Catalog,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        catalog::save(&tx, scope, fingerprint, catalog, seconds(SystemTime::now()))?;
        tx.commit()?;
        Ok(())
    }

    /// Keeps `reading` unless one was kept less than an hour before it,
    /// and forgets readings older than five weeks. Returns whether it was
    /// kept.
    pub fn keep_reading(&mut self, scope: Scope<'_>, reading: &Reading) -> Result<bool> {
        let at = seconds(reading.at);
        let tx = self.db.transaction()?;
        let recent: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM reading WHERE connection = ?1 AND database = ?2
                            AND at > ?3 - 3600)",
            params![scope.connection, scope.database, at],
            |r| r.get(0),
        )?;
        if recent {
            return Ok(false);
        }
        let id: i64 = tx.query_row(
            "INSERT INTO reading (connection, database, at, bytes, next_xid)
             VALUES (?1, ?2, ?3, ?4, ?5) RETURNING id",
            params![
                scope.connection,
                scope.database,
                at,
                stored(reading.bytes),
                reading.next_xid.map(stored)
            ],
            |r| r.get(0),
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO reading_table (reading, schema, name, bytes, inserted)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for table in &reading.tables {
                insert.execute(params![
                    id,
                    &*table.schema,
                    &*table.name,
                    stored(table.bytes),
                    table.inserted.map(stored)
                ])?;
            }
        }
        tx.execute(
            "DELETE FROM reading WHERE connection = ?1 AND database = ?2 AND at < ?3",
            params![
                scope.connection,
                scope.database,
                at - seconds_of(KEEP_READINGS)
            ],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// The earliest reading of the last eight days before `now`, to
    /// measure a week's growth against.
    pub fn baseline(&self, scope: Scope<'_>, now: SystemTime) -> Result<Option<Reading>> {
        let since = seconds(now) - seconds_of(BASELINE_WITHIN);
        let found = self
            .db
            .query_row(
                "SELECT id, at, bytes, next_xid FROM reading
                 WHERE connection = ?1 AND database = ?2 AND at >= ?3
                 ORDER BY at LIMIT 1",
                params![scope.connection, scope.database, since],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, at, bytes, next_xid)) = found else {
            return Ok(None);
        };
        let mut statement = self.db.prepare(
            "SELECT schema, name, bytes, inserted FROM reading_table WHERE reading = ?1",
        )?;
        let tables = statement
            .query_map([id], |r| {
                Ok(TableReading {
                    schema: r.get::<_, String>(0)?.into_boxed_str(),
                    name: r.get::<_, String>(1)?.into_boxed_str(),
                    bytes: unsigned(r.get(2)?),
                    inserted: r.get::<_, Option<i64>>(3)?.map(unsigned),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(Reading {
            at: time(at),
            bytes: unsigned(bytes),
            next_xid: next_xid.map(unsigned),
            tables,
        }))
    }

    /// Compares `catalog` with the one cached for `scope`, keeps what
    /// changed (one thing each) as of `at`, unseen, and caches `catalog`
    /// with its `fingerprint` when it differs. The first catalog read is
    /// only cached: there is nothing to compare it with. Returns what was
    /// kept.
    pub fn note_catalog(
        &mut self,
        scope: Scope<'_>,
        fingerprint: &str,
        catalog: &Catalog,
        at: SystemTime,
    ) -> Result<Vec<Shift>> {
        // Most often nothing changed, and the catalog kept isn't read for it.
        let same = self.db.execute(
            "UPDATE ctx_meta SET read_at = ?3
             WHERE connection = ?1 AND database = ?2 AND fingerprint = ?4",
            params![scope.connection, scope.database, seconds(at), fingerprint],
        )?;
        if same > 0 {
            return Ok(Vec::new());
        }
        let shifts = self.load_catalog(scope)?.map_or_default(|(_, before)| {
            sequelizer_context::shifts(sequelizer_context::changes(&before, catalog))
        });
        let tx = self.db.transaction()?;
        let since: Option<i64> = tx
            .query_row(
                "SELECT read_at FROM ctx_meta WHERE connection = ?1 AND database = ?2",
                params![scope.connection, scope.database],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        catalog::save(&tx, scope, fingerprint, catalog, seconds(at))?;
        shift::keep(&tx, scope, (since, seconds(at)), &shifts)?;
        tx.commit()?;
        Ok(shifts)
    }

    /// What changed in `scope` that nobody has seen; `None` when nothing
    /// did.
    pub fn unseen_changes(&self, scope: Scope<'_>) -> Result<Option<Unseen>> {
        shift::unseen(&self.db, scope)
    }

    /// A person has seen everything kept until now.
    pub fn changes_seen(&self, scope: Scope<'_>) -> Result<()> {
        self.db.execute(
            "UPDATE structure_change SET seen = 1
             WHERE connection = ?1 AND database = ?2 AND seen = 0",
            params![scope.connection, scope.database],
        )?;
        Ok(())
    }

    /// Structure changes seen in `scope`, newest first.
    pub fn structure_changes(
        &self,
        scope: Scope<'_>,
        limit: u32,
    ) -> Result<Vec<(SystemTime, Box<str>)>> {
        let mut statement = self.db.prepare(
            "SELECT at, what FROM structure_change WHERE connection = ?1 AND database = ?2
             ORDER BY at DESC, id DESC LIMIT ?3",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database, limit], |r| {
            Ok((time(r.get(0)?), r.get::<_, String>(1)?.into_boxed_str()))
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// The tables of `scope`'s cached catalog, without their columns; `None`
    /// where none was saved.
    fn cached_names(&self, scope: Scope<'_>) -> Result<Option<Catalog>> {
        let is_kept: bool = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM ctx_meta WHERE connection = ?1 AND database = ?2)",
            params![scope.connection, scope.database],
            |r| r.get(0),
        )?;
        is_kept
            .then(|| catalog::load_names(&self.db, scope))
            .transpose()
    }

    /// The cached catalog of `scope` and its fingerprint, if one was saved.
    pub fn load_catalog(&self, scope: Scope<'_>) -> Result<Option<(Box<str>, Catalog)>> {
        let fingerprint = self
            .db
            .prepare("SELECT fingerprint FROM ctx_meta WHERE connection = ?1 AND database = ?2")?
            .query_row(params![scope.connection, scope.database], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        fingerprint
            .map(|f| Ok((f.into_boxed_str(), catalog::load(&self.db, scope)?)))
            .transpose()
    }
}

/// Turns what a person typed into an FTS5 query: each word quoted (so
/// punctuation cannot break the syntax) and matched as a prefix.
fn fts_query(text: &str) -> String {
    text.split_whitespace()
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn non_negative(n: i64) -> Result<u64> {
    u64::try_from(n).map_err(|_| Error::Unreadable(format!("negative count {n}").into()))
}

const fn surface_str(surface: Surface) -> &'static str {
    match surface {
        Surface::Work => "work",
        Surface::Converse => "converse",
        Surface::Questions => "questions",
        Surface::Dashboards => "dashboards",
        Surface::Optimise => "optimise",
        Surface::Monitor => "monitor",
        Surface::Lake => "lake",
    }
}

fn parse_surface(text: &str) -> Result<Surface> {
    match text {
        // The Atlas and Admin were pages of their own once; what was done
        // there stays in the log.
        "work" | "atlas" | "admin" => Ok(Surface::Work),
        "converse" => Ok(Surface::Converse),
        "questions" => Ok(Surface::Questions),
        "dashboards" => Ok(Surface::Dashboards),
        "optimise" => Ok(Surface::Optimise),
        "monitor" => Ok(Surface::Monitor),
        "lake" => Ok(Surface::Lake),
        other => Err(Error::Unreadable(format!("surface {other:?}").into())),
    }
}

/// What a connection goes through, as saved: a bastion's host, port, user,
/// key and the one before it, or anything else as [`Way::key`] says it.
type SavedWay = (
    Option<String>,
    Option<u16>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A saved bastion, read back: all three of host, port and user, or none.
fn way((host, port, user, key, jump, other): SavedWay) -> Result<Option<Way>> {
    if let Some(text) = other {
        let unreadable = || Error::Unreadable(format!("way to the server {text:?}").into());
        return Way::from_key(&text).ok_or_else(unreadable).map(Some);
    }
    let (host, port, user) = match (host, port, user) {
        (None, None, None) => return Ok(None),
        (Some(host), Some(port), Some(user)) => (host, port, user),
        _ => {
            return Err(Error::Unreadable(
                "an SSH bastion missing its host, port or user".into(),
            ));
        }
    };
    let key = key.map_or(SshKey::Agent, |key| match key.strip_prefix(KEPT_KEY) {
        Some(name) => SshKey::Kept(name.into()),
        None if key == PASSWORD_KEY => SshKey::Password,
        None => SshKey::File(key.into()),
    });
    let jump = jump.map(|text| {
        Jump::from_key(&text)
            .ok_or_else(|| Error::Unreadable(format!("first bastion {text:?}").into()))
    });
    let route = Route::new(&host, &user).with_port(port).with_key(key);
    Ok(Some(Way::Bastion(route.with_jump(jump.transpose()?))))
}

/// How many statements history keeps for a connection and database, and how
/// much SQL.
const KEEP_STATEMENTS: u32 = 10_000;
const KEEP_SQL: u32 = 64 << 20;
/// A statement of more bytes than this has history's size looked at.
const LONG_STATEMENT: usize = 1 << 20;
/// Readings older than this are forgotten.
const KEEP_READINGS: Duration = Duration::from_hours(35 * 24);
/// Growth is measured against the earliest reading this recent.
const BASELINE_WITHIN: Duration = Duration::from_hours(8 * 24);

/// What is kept under a connection's name goes with it as it is renamed:
/// its history, saved SQL, conversations, pins and what was read of its
/// structure. The audit log says what a connection was called at the time.
fn carry_name(tx: &rusqlite::Transaction<'_>, from: &str, to: &str) -> Result<()> {
    // A table's columns and references point at it: checked at the commit.
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
    for kept in [
        "history",
        "saved_sql",
        "thread",
        "pinned",
        "recent_object",
        "reading",
        "structure_change",
        "value_column",
        "value_word",
        "ctx_meta",
        "ctx_table",
        "ctx_column",
        "ctx_reference",
    ] {
        // Left there by one forgotten that had this name before.
        if kept.starts_with("ctx_") {
            tx.execute(&format!("DELETE FROM {kept} WHERE connection = ?1"), [to])?;
        }
        tx.execute(
            &format!("UPDATE OR IGNORE {kept} SET connection = ?2 WHERE connection = ?1"),
            params![from, to],
        )?;
    }
    Ok(())
}

/// Appends `entry` to the audit log through `db`: the store's connection,
/// or a transaction on it, so a change and its entry land together.
fn insert_audit(db: &Connection, entry: &Audit<'_>) -> Result<i64> {
    db.prepare(
        "INSERT INTO audit (connection, database, actor, surface, sql, question, approved_by, outcome)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        entry.scope.connection,
        entry.scope.database,
        entry.actor.as_str(),
        surface_str(entry.surface),
        entry.sql,
        entry.question,
        entry.approved_by,
        entry.outcome,
    ])?;
    Ok(db.last_insert_rowid())
}

/// Seconds since 1970; a time before it (a clock gone wrong) as 0.
fn seconds(at: SystemTime) -> i64 {
    at.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn seconds_of(span: Duration) -> i64 {
    i64::try_from(span.as_secs()).unwrap_or(i64::MAX)
}

fn time(seconds: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).unwrap_or(0))
}

/// SQLite keeps signed integers: a count past `i64::MAX` is kept as the
/// largest it can hold.
fn stored(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

/// A negative count can only come from a damaged file: read as 0.
fn unsigned(count: i64) -> u64 {
    u64::try_from(count).unwrap_or(0)
}

/// Whether what a change belongs to is no longer there.
fn is_of_nothing(error: &rusqlite::Error) -> bool {
    error
        .sqlite_error()
        .is_some_and(|said| said.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_that_is_not_kept_is_told_once() {
        let mut store = Store::open_in_memory().unwrap();
        let done = store.set_setting("a", "1");
        assert_eq!(store.noted(done), Some(()));
        // Its connection was forgotten: nobody misses it.
        let left = LeftOff {
            tabs: vec![KeptTab::Page],
            active: 0,
        };
        let done = store.keep_tabs(99, &left);
        assert!(done.is_err());
        assert_eq!(store.noted(done), None);
        assert_eq!(store.take_unkept(), None);

        store.db.execute_batch("PRAGMA query_only = ON").unwrap();
        let done = store.set_setting("a", "2");
        assert_eq!(store.noted(done), None);
        let why = store.take_unkept().unwrap();
        assert_eq!(&*why, "attempt to write a readonly database");
        assert_eq!(store.take_unkept(), None);
    }

    #[test]
    fn typed_search_cannot_break_fts_syntax() {
        assert_eq!(fts_query("order\" OR 1"), "\"order\"\"\"* \"OR\"* \"1\"*");
        assert_eq!(fts_query("   "), "");
    }

    #[test]
    fn errors_stay_small() {
        assert!(size_of::<Error>() <= 3 * size_of::<usize>());
    }
}
