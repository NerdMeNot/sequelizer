//! A database connection as views see it: a handle that sends requests to
//! the task owning the connection, on the IO thread.
//!
//! One task owns each `Server`, so requests on one connection run one at a
//! time, in order, which is what the wire protocol allows anyway. Views
//! hold a [`Connection`] and await its replies from GPUI's executor; nothing
//! here blocks. Cancelling goes around the queue, straight to the server.
//! Dropping the last handle ends the task, which closes the connection.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use sequelizer_context::fits::Stats;
use sequelizer_context::{Catalog, Column, Name};
use sequelizer_engine::arrival::Arrival;
use sequelizer_engine::cloud::CloudLogin;
use sequelizer_engine::drafted::Wrote;
use sequelizer_engine::edit::Edits;
pub use sequelizer_engine::edit::{Applied, Statement};
use sequelizer_engine::export::Kind;
use sequelizer_engine::filter::Filter;
use sequelizer_engine::health::Health;
use sequelizer_engine::import;
pub use sequelizer_engine::import::{Imported, Progress, Rejected, Report, words_for};
use sequelizer_engine::monitor::{Held, Now};
use sequelizer_engine::optimise::{Comparison, Facts, Query, Trial, TrialStep, Tried};
use sequelizer_engine::plan::{Explain, Plan};
use sequelizer_engine::profile::Profile;
use sequelizer_engine::trouble::Trouble;
use sequelizer_engine::way::Way;
use sequelizer_engine::{
    AiAccess, Capabilities, Checked, ConnectProblem, DdlOptions, Dialect, Engine, HostKey, Level,
    Listing, ObjectDetails, ObjectKind, Script, SshKey, Step, TableDetails, Transaction,
    TriggerDetails, Version, address,
};
use sequelizer_net::helper::Helpers;
pub use sequelizer_pg::edit::script;
pub use sequelizer_pg::owner::Owner;

pub(crate) mod cloud;
pub(crate) mod embedded;
mod error;
mod inside;
pub(crate) mod lake;
mod mysql;
pub(crate) mod storage;

pub use error::Error;
use lake::LakeRequest;
pub use lake::{LakeTarget, storage_account_for};
pub use sequelizer_lake::history::{Change, Did, Files, Snapshot, Tidy, Upkeep};
pub use sequelizer_lake::listed::{CatalogNow, CatalogServer};

/// The batches a reader thread sends, as the driver takes them.
struct Queue(mpsc::Receiver<crate::delimited::Batch>);

impl sequelizer_pg::import::Source for Queue {
    fn next(&mut self) -> impl Future<Output = Option<crate::delimited::Batch>> + Send {
        self.0.recv()
    }
}

/// Runs an import's owned plan on `server`, reading `file` on a thread
/// of its own as the server takes it (at most two batches ahead), and
/// telling `progress`. It stops, rolled back, when nobody listens to
/// `progress` any more.
async fn import(
    server: &mut Server,
    plan: &ImportPlan,
    file: crate::delimited::ImportFile,
    commit: bool,
    progress: &watch::Sender<Progress>,
) -> Result<Imported, Error> {
    let (batches, queue) = mpsc::channel(2);
    let reading =
        tokio::task::spawn_blocking(move || crate::delimited::send_batches(&file, &batches));
    let mut source = Queue(queue);
    let columns: Vec<sequelizer_pg::import::Column<'_>> = plan
        .columns
        .iter()
        .map(|(file, name, type_name)| sequelizer_pg::import::Column {
            file: *file,
            name,
            type_name,
        })
        .collect();
    let key: Vec<&str> = plan.key.iter().map(|k| &**k).collect();
    let borrowed = sequelizer_pg::import::Plan {
        schema: &plan.schema,
        table: &plan.table,
        columns: &columns,
        create: plan.create,
        key: &key,
    };
    let imported = server
        .import(
            &borrowed,
            &mut source,
            &mut |step| {
                progress.send_replace(step);
                !progress.is_closed()
            },
            commit,
        )
        .await;
    // Closing the channel stops the reader at its next batch; how it
    // ended is already in what the import said.
    drop(source);
    reading.await.ok();
    Ok(imported?)
}

/// An import's plan, owned, to send to the connection: each file column
/// (its place, the table column, that column's type), whether to make
/// the table, and the table's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPlan {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub columns: Vec<(usize, Box<str>, Box<str>)>,
    pub create: bool,
    pub key: Vec<Box<str>>,
}
use sequelizer_engine::address::ServerAddress;
use sequelizer_engine::pasted::{self, Command};
use sequelizer_engine::result::{Origin, Outcome, Page};
pub use sequelizer_engine::rows::{
    CommonValues, Export, Fields, Member, Order, Part, RowKey, RowValue, RowsPlan, TableQuery,
    TableRows,
};
use sequelizer_engine::storage::StoreKeys;
use sequelizer_pg::{ConnectOptions, Named, Server, Tls};
use tokio::sync::{mpsc, oneshot, watch};

use crate::io::Io;
use crate::secrets::Secrets;

/// Where a connection's password comes from. Read on the IO thread's
/// blocking pool, never on the UI thread: the Keychain may ask the person.
#[derive(Debug)]
pub enum Password {
    None,
    /// Typed just now (or, for development, from the environment).
    Given(Box<str>),
    /// Stored in the Keychain under this account.
    Keychain(Box<str>),
    /// Typed just now, and to be stored in the Keychain under `account`
    /// once the connection has proved it right.
    Remember {
        account: Box<str>,
        password: Box<str>,
    },
    /// The one an open connection signed in with, asked of its task: a
    /// second connection as the same login reads no Keychain item again.
    Like(Spare, Secret),
    /// Asked of the person each time, once the server wants it: until it is
    /// typed there is none.
    Ask,
}

/// Which of a connection's secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Secret {
    Password,
    Passphrase,
    /// The SSH key copied into Sequelizer.
    KeyFile,
    /// The key of the TLS client certificate.
    TlsKey,
    /// What the store its files are in is signed in to with.
    Storage,
}

/// A way to open more connections like an open one, as the same login with
/// the secrets it signed in with, that doesn't keep it open. The secrets
/// stay in that connection's task on the IO thread: they cross only to the
/// task of the connection opened like it, never to a view.
#[derive(Debug, Clone)]
pub struct Spare {
    secrets: mpsc::WeakSender<AskedSecret>,
}

impl Spare {
    /// Whether it is `connection`'s: what was asked of one let go since
    /// says nothing of the next.
    pub fn is_of(&self, connection: &Connection) -> bool {
        let own = self.secrets.upgrade();
        own.is_some_and(|own| own.same_channel(&connection.secrets))
    }

    /// The secret the connection signed in with, if it had one.
    async fn secret(&self, which: Secret) -> Result<Option<Box<str>>, Error> {
        let secrets = self.secrets.upgrade().ok_or_else(gone)?;
        let (reply, answer) = oneshot::channel();
        secrets
            .send(AskedSecret { which, reply })
            .await
            .map_err(|_| gone())?;
        answer.await.map_err(|_| gone())
    }
}

/// A connection's secrets, each from wherever it comes: the server's
/// password, and the passphrase of the SSH key file, if it has one. The
/// passphrase is read only when the route signs in with a key file.
#[derive(Debug)]
pub struct Credentials {
    pub password: Password,
    pub passphrase: Password,
    /// The SSH key copied into Sequelizer, read only when the route signs
    /// in with one.
    pub key_file: Password,
    /// The TLS client certificate's key, read only when there is one.
    pub tls_key: Password,
    /// What the store of files is signed in to with, read only when that
    /// needs one.
    pub storage: Password,
}

impl Credentials {
    /// A saved connection's, from where the person chose: kept by
    /// Sequelizer, or asked each time (none until it is typed).
    /// `SEQUELIZER_DEV_PASSWORD` overrides it, as for
    /// [`Self::saved`].
    pub fn of(saved: &sequelizer_store::SavedConnection) -> Self {
        use sequelizer_store::PasswordFrom;
        let stored = Self::saved(saved.id);
        let password = match (&saved.password, stored.password) {
            (_, given @ Password::Given(_)) | (PasswordFrom::System, given) => given,
            (PasswordFrom::Ask, _) => Password::Ask,
            // Made as it connects: see `Target::login`.
            (PasswordFrom::Cloud(_), _) => Password::None,
        };
        Self { password, ..stored }
    }

    /// A saved connection's, from the Keychain. For development,
    /// `SEQUELIZER_DEV_PASSWORD` gives the password for one run instead,
    /// so a window opens without reading the Keychain (which may ask).
    pub fn saved(id: i64) -> Self {
        let password = match crate::switches::var("SEQUELIZER_DEV_PASSWORD") {
            Ok(given) if !given.is_empty() => Password::Given(given.into()),
            Ok(_) | Err(_) => Password::Keychain(account_for(id)),
        };
        Self {
            password,
            passphrase: Password::Keychain(passphrase_account_for(id)),
            key_file: Password::Keychain(key_file_account_for(id)),
            tls_key: Password::Keychain(tls_key_account_for(id)),
            storage: Password::Keychain(storage_account_for(id)),
        }
    }

    /// The same as the connection `spare` is of: no Keychain item is read.
    pub fn like(spare: &Spare) -> Self {
        Self {
            // Two handles on the same queue, one per secret.
            password: Password::Like(spare.clone(), Secret::Password),
            passphrase: Password::Like(spare.clone(), Secret::Passphrase),
            key_file: Password::Like(spare.clone(), Secret::KeyFile),
            tls_key: Password::Like(spare.clone(), Secret::TlsKey),
            storage: Password::Like(spare.clone(), Secret::Storage),
        }
    }

    /// A password, and no passphrase.
    pub const fn password(password: Password) -> Self {
        Self {
            password,
            passphrase: Password::None,
            key_file: Password::None,
            tls_key: Password::None,
            storage: Password::None,
        }
    }

    /// Typed passphrases are tried; neither is stored.
    fn tried_only(self) -> Self {
        let tried = |secret| match secret {
            Password::Remember { password, .. } => Password::Given(password),
            other => other,
        };
        Self {
            password: tried(self.password),
            passphrase: tried(self.passphrase),
            key_file: tried(self.key_file),
            tls_key: tried(self.tls_key),
            storage: tried(self.storage),
        }
    }
}

/// Where to connect, owned so it can travel to the IO thread. The password
/// travels separately and is dropped once the connection is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The engine of the server there. A lake or a file says its own.
    pub server: Engine,
    pub host: Box<str>,
    pub port: u16,
    pub user: Box<str>,
    pub database: Box<str>,
    pub tls: Tls,
    /// What the server is reached through, if anything.
    pub way: Option<Way>,
    /// The programs that open a way and run already (`windows::prepared`).
    pub helpers: Option<Helpers>,
    /// The bastion's host keys the person trusted in Sequelizer.
    pub trusted_hosts: Box<[HostKey]>,
    /// The TLS files the person chose, copied in.
    pub tls_files: TlsCopies,
    /// For a lake: what lists its tables.
    pub lake: Option<Arc<LakeTarget>>,
    /// For an engine that keeps a database in a file: which.
    pub file: Option<FileTarget>,
    /// How the files in a store are reached, when that needs a key.
    pub keys: Option<Arc<StoreKeys>>,
    /// The cloud that vouches for the login, where one does: a password
    /// is made for each connection.
    pub login: Option<Arc<CloudLogin>>,
}

/// A database that is a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTarget {
    pub engine: Engine,
    pub path: Box<str>,
    /// Make a new one where there is none.
    pub make: bool,
}

/// The TLS files the person chose, as kept: the server's CA certificate
/// and a client certificate (its key travels with the secrets). Cheap to
/// clone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsCopies {
    /// The saved connection they are read for, just before connecting
    /// (`windows::prepared`); none for one not saved.
    pub saved: Option<i64>,
    pub ca: Option<Arc<[u8]>>,
    pub client_cert: Option<Arc<[u8]>>,
}

impl TlsCopies {
    /// As the store keeps them.
    pub fn of(saved: i64, files: &sequelizer_store::TlsFiles) -> Self {
        let bytes = |file: &sequelizer_store::KeptFile| Arc::from(&*file.pem);
        Self {
            saved: Some(saved),
            ca: files.ca.as_ref().map(bytes),
            client_cert: files.client_cert.as_ref().map(bytes),
        }
    }
}

/// Some of a query's rows, whole, as whichever driver read them holds
/// them.
#[derive(Debug)]
pub enum WholeRows {
    Pg(sequelizer_pg::whole::WholeRows),
    Lake(sequelizer_lake::WholeRows),
    Sqlite(sequelizer_sqlite::WholeRows),
    MySql(sequelizer_mysql::WholeRows),
}

impl From<sequelizer_pg::whole::WholeRows> for WholeRows {
    fn from(rows: sequelizer_pg::whole::WholeRows) -> Self {
        Self::Pg(rows)
    }
}

impl From<sequelizer_lake::WholeRows> for WholeRows {
    fn from(rows: sequelizer_lake::WholeRows) -> Self {
        Self::Lake(rows)
    }
}

impl From<sequelizer_sqlite::WholeRows> for WholeRows {
    fn from(rows: sequelizer_sqlite::WholeRows) -> Self {
        Self::Sqlite(rows)
    }
}

impl From<sequelizer_mysql::WholeRows> for WholeRows {
    fn from(rows: sequelizer_mysql::WholeRows) -> Self {
        Self::MySql(rows)
    }
}

impl WholeRows {
    pub fn len(&self) -> usize {
        match self {
            Self::Pg(rows) => rows.len(),
            Self::Lake(rows) => rows.len(),
            Self::Sqlite(rows) => rows.len(),
            Self::MySql(rows) => rows.len(),
        }
    }

    /// Each row's values in order; `None` is NULL.
    pub fn rows(&self) -> impl Iterator<Item = Vec<Option<&str>>> {
        let (pg, mysql, lake, sqlite) = match self {
            Self::Pg(rows) => (Some(rows.rows()), None, None, None),
            Self::MySql(rows) => (None, Some(rows.rows()), None, None),
            Self::Lake(rows) => (None, None, Some(rows.rows()), None),
            Self::Sqlite(rows) => (None, None, None, Some(rows.rows())),
        };
        let inside = lake.into_iter().flatten();
        let inside = inside.chain(sqlite.into_iter().flatten());
        let inside = inside.chain(mysql.into_iter().flatten());
        pg.into_iter().flatten().chain(inside)
    }
}

/// Requests a connection's task answers, one at a time.
/// A statement's columns and its first rows.
type Rows = (Box<[sequelizer_engine::result::ResultColumn]>, Page);

/// How long a wait on a lock lasts before it is worth saying.
pub const WAITED: std::time::Duration = std::time::Duration::from_secs(10);

enum Request {
    /// What only a lake has.
    Lake(LakeRequest),
    /// What Optimise works from: see `Server::optimise`.
    Optimise {
        statements: Vec<sequelizer_engine::health::Statement>,
        span: f64,
        busy_ms: f64,
        reply: oneshot::Sender<Result<Facts, Error>>,
    },
    /// Tries an index and rolls it back, saying how far it has got.
    TryIndex {
        trial: Box<Trial>,
        steps: mpsc::UnboundedSender<TrialStep>,
        reply: oneshot::Sender<Result<Tried, Error>>,
    },
    CompareRewrite {
        query: Box<Query>,
        rewritten: Box<str>,
        reply: oneshot::Sender<Result<Vec<Comparison>, Error>>,
    },
    /// After a cancel: see `Server::settle_after_cancel`.
    Settle {
        reply: oneshot::Sender<Result<(), Error>>,
    },
    Run {
        sql: Box<str>,
        first_page: u32,
        reply: oneshot::Sender<Result<Outcome, Error>>,
    },
    Fetch {
        start: u64,
        count: u32,
        columns: usize,
        reply: oneshot::Sender<Result<Page, Error>>,
    },
    Count {
        reply: oneshot::Sender<Result<u64, Error>>,
    },
    Transaction {
        reply: oneshot::Sender<Result<Transaction, Error>>,
    },
    Explain {
        sql: Box<str>,
        how: Explain,
        reply: oneshot::Sender<Result<Plan, Error>>,
    },
    Close {
        reply: oneshot::Sender<Result<(), Error>>,
    },
    Catalog {
        reply: oneshot::Sender<Result<(Box<str>, Catalog), Error>>,
    },
    Fingerprint {
        reply: oneshot::Sender<Result<Box<str>, Error>>,
    },
    Trouble {
        reply: oneshot::Sender<Result<Trouble, Error>>,
    },
    Arrival {
        reply: oneshot::Sender<Result<Arrival, Error>>,
    },
    Origins {
        origins: Box<[Origin]>,
        reply: oneshot::Sender<Result<Vec<Named>, Error>>,
    },
    OwnerOf {
        name: Box<str>,
        reply: oneshot::Sender<Result<Owner, Error>>,
    },
    ReadWhole {
        sql: Box<str>,
        parts: mpsc::Sender<WholeRows>,
        reply: oneshot::Sender<Result<u64, Error>>,
    },
    ReadOnlyRows {
        sql: Box<str>,
        count: u32,
        reply: oneshot::Sender<Result<Rows, Error>>,
    },
    Now {
        reply: oneshot::Sender<Result<Now, Error>>,
    },
    Held {
        tables: Vec<Name>,
        longer: std::time::Duration,
        reply: oneshot::Sender<Result<Option<Held>, Error>>,
    },
    Health {
        reply: oneshot::Sender<Result<Health, Error>>,
    },
    ColumnStats {
        asked: Vec<(Name, Vec<Box<str>>)>,
        reply: oneshot::Sender<Result<BTreeMap<Name, Stats>, Error>>,
    },
    Profile {
        schema: Box<str>,
        table: Box<str>,
        reply: oneshot::Sender<Result<Profile, Error>>,
    },
    Objects {
        reply: oneshot::Sender<Result<Listing, Error>>,
    },
    Databases {
        reply: oneshot::Sender<Result<Vec<Box<str>>, Error>>,
    },
    Columns {
        schema: Box<str>,
        name: Box<str>,
        reply: oneshot::Sender<Result<Vec<Column>, Error>>,
    },
    Table {
        schema: Box<str>,
        name: Box<str>,
        reply: oneshot::Sender<Result<Option<Shape>, Error>>,
    },
    Object {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
        reply: oneshot::Sender<Result<Option<ObjectDetails>, Error>>,
    },
    ViewsMentioning {
        text: Box<str>,
        reply: oneshot::Sender<Result<Vec<Mention>, Error>>,
    },
    /// The first rows in key order, or with `newest` the last, newest
    /// first.
    OpenTableRows {
        table: Arc<TableSource>,
        count: u32,
        newest: bool,
        reply: oneshot::Sender<Result<TableRows, Error>>,
    },
    TablePage {
        table: Arc<TableSource>,
        at: PageAt,
        reply: oneshot::Sender<Result<Page, Error>>,
    },
    Import {
        plan: ImportPlan,
        file: crate::delimited::ImportFile,
        commit: bool,
        progress: watch::Sender<Progress>,
        reply: oneshot::Sender<Result<Imported, Error>>,
    },
    ExportPart {
        table: Arc<TableSource>,
        after: Option<Box<[Box<str>]>>,
        count: u32,
        columns: Arc<[(Box<str>, Kind)]>,
        how: Export,
        reply: oneshot::Sender<Result<Part, Error>>,
    },
    CountTable {
        table: Arc<TableSource>,
        reply: oneshot::Sender<Result<u64, Error>>,
    },
    RowValue {
        table: Arc<TableSource>,
        key: Box<[Box<str>]>,
        column: Box<str>,
        reply: oneshot::Sender<Result<RowValue, Error>>,
    },
    ReferencedRow {
        schema: Box<str>,
        table: Box<str>,
        columns: Box<[(Box<str>, Box<str>)]>,
        values: Box<[Box<str>]>,
        reply: oneshot::Sender<Result<Option<Fields>, Error>>,
    },
    PlanRows {
        table: Arc<TableSource>,
        reply: oneshot::Sender<Result<RowsPlan, Error>>,
    },
    CommonValues {
        schema: Box<str>,
        table: Box<str>,
        column: Box<str>,
        reply: oneshot::Sender<Result<CommonValues, Error>>,
    },
    ApplyEdits {
        statements: Vec<Statement>,
        reply: oneshot::Sender<Result<Applied, Error>>,
    },
    DraftedWrite {
        sql: Box<str>,
        access: AiAccess,
        how: Drafted,
        reply: oneshot::Sender<Result<Wrote, Error>>,
    },
}

/// A view whose definition mentions what was searched: schema, name and
/// whether it is materialized.
pub type Mention = (Box<str>, Box<str>, ObjectKind);

/// One object's details, and the statements its screen drafts for the
/// person to run, in the connection's dialect.
#[derive(Debug)]
pub struct ObjectRead {
    dialect: Dialect,
    schema: Box<str>,
    name: Box<str>,
    details: ObjectDetails,
}

impl ObjectRead {
    /// Whose words its statements are written in.
    pub const fn dialect(&self) -> Dialect {
        self.dialect
    }

    pub const fn details(&self) -> &ObjectDetails {
        &self.details
    }

    /// The view's definition as `CREATE OR REPLACE`, to edit.
    pub fn replace_view(&self, definition: &str) -> String {
        match self.dialect {
            Dialect::DuckDb => {
                sequelizer_lake::table::replace_view(&self.schema, &self.name, definition)
            }
            Dialect::Sqlite => {
                sequelizer_sqlite::table::replace_view(&self.schema, &self.name, definition)
            }
            Dialect::Postgres => {
                sequelizer_pg::ddl::replace_view(&self.schema, &self.name, definition)
            }
            Dialect::MySql | Dialect::MariaDb => {
                sequelizer_mysql::table::replace_view(&self.schema, &self.name, definition)
            }
        }
    }

    /// The trigger in place of the one there is, to edit.
    pub fn replace_trigger(&self, found: &TriggerDetails) -> String {
        match self.dialect {
            Dialect::Sqlite => sequelizer_sqlite::table::replace_trigger(
                &self.schema,
                &found.trigger.name,
                &found.trigger.statement,
            ),
            Dialect::MySql | Dialect::MariaDb => sequelizer_mysql::table::replace_trigger(
                &self.schema,
                &found.trigger.name,
                &found.trigger.statement,
            ),
            Dialect::Postgres | Dialect::DuckDb => {
                sequelizer_pg::ddl::replace_trigger(&self.schema, found)
            }
        }
    }

    /// Builds an unfinished index again.
    pub fn build_index_again(&self) -> String {
        sequelizer_pg::ddl::build_index_again(&self.schema, &self.name)
    }

    /// The statement that makes the materialized view.
    pub fn create_kept_view(&self, definition: &str) -> String {
        sequelizer_pg::ddl::create_materialized_view(&self.schema, &self.name, definition)
    }

    /// Makes the view run with its reader's rights.
    pub fn runs_as_reader(&self) -> String {
        sequelizer_pg::ddl::view_runs_as_reader(&self.schema, &self.name)
    }

    /// Refreshes the materialized view.
    pub fn refresh(&self, concurrently: bool) -> String {
        sequelizer_pg::ddl::refresh(&self.schema, &self.name, concurrently)
    }

    /// Fixes the function's search path, and takes it from PUBLIC.
    pub fn secure_function(&self, signature: &str, from_public: bool) -> String {
        sequelizer_pg::ddl::secure_function(&self.schema, signature, from_public)
    }

    /// Widens a sequence's column (`table.column`) to bigint.
    pub fn widen(&self, column: &str, sequence: &str) -> Option<String> {
        let (table, column) = column.split_once('.')?;
        Some(sequelizer_pg::ddl::widen_to_bigint(
            &self.schema,
            table,
            column,
            sequence,
        ))
    }

    /// Drops the type.
    pub fn drop_type(&self) -> String {
        sequelizer_pg::ddl::drop_type(&self.schema, &self.name)
    }

    /// A read made up by a test.
    #[cfg(test)]
    pub fn made(schema: &str, name: &str, details: ObjectDetails) -> Self {
        Self {
            dialect: Dialect::Postgres,
            schema: schema.into(),
            name: name.into(),
            details,
        }
    }
}

/// The SQL for a value inside a JSON column, in the engine's words.
pub fn json_path(dialect: Dialect, column: &str, path: &[sequelizer_engine::json::Step]) -> String {
    match dialect {
        Dialect::DuckDb => sequelizer_lake::table::json_path(column, path),
        Dialect::Sqlite => sequelizer_sqlite::table::json_path(column, path),
        Dialect::Postgres => sequelizer_pg::keyset::json_path(column, path),
        Dialect::MySql | Dialect::MariaDb => sequelizer_mysql::table::json_path(column, path),
    }
}

/// The same in any `value`, as SQL, for a column of its own: null where
/// there is none.
pub fn json_at(dialect: Dialect, value: &str, path: &[sequelizer_engine::json::Step]) -> String {
    match dialect {
        Dialect::DuckDb => sequelizer_lake::table::json_at(value, path),
        Dialect::Sqlite => sequelizer_sqlite::table::json_at(value, path),
        Dialect::Postgres => sequelizer_pg::keyset::json_at(value, path),
        Dialect::MySql | Dialect::MariaDb => sequelizer_mysql::table::json_at(value, path),
    }
}

/// Whether the engine reads into a column of `type_name` as JSON. `SQLite`
/// keeps JSON as text, and reads into any.
pub fn reads_into(dialect: Dialect, type_name: &str) -> bool {
    use sequelizer_engine::filter::Family;
    dialect == Dialect::Sqlite || Family::of(type_name) == Family::Json
}

/// The type a new table's column is made with, for what a file's values
/// look like.
pub const fn type_for(dialect: Dialect, kind: import::Kind) -> &'static str {
    match dialect {
        Dialect::DuckDb => sequelizer_lake::import::type_for(kind),
        Dialect::Sqlite => sequelizer_sqlite::import::type_for(kind),
        Dialect::Postgres => sequelizer_pg::import::type_for(kind),
        Dialect::MySql | Dialect::MariaDb => sequelizer_mysql::import::type_for(kind),
    }
}

/// Whether a column of `type_name` takes values that look like `kind`.
pub fn may_hold(dialect: Dialect, type_name: &str, kind: import::Kind) -> bool {
    match dialect {
        Dialect::DuckDb => sequelizer_lake::import::may_hold(type_name, kind),
        Dialect::Sqlite => sequelizer_sqlite::import::may_hold(type_name, kind),
        Dialect::Postgres => sequelizer_pg::import::may_hold(type_name, kind),
        Dialect::MySql | Dialect::MariaDb => sequelizer_mysql::import::may_hold(type_name, kind),
    }
}

/// The first table of an empty database, for the person to change and run.
pub const fn first_table_sql(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => {
            "CREATE TABLE public.new_table (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
"
        }
        Dialect::Sqlite => {
            "CREATE TABLE new_table (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
"
        }
        // With what a lake can keep too: it has no keys, nor defaults that
        // are worked out.
        Dialect::DuckDb => {
            "CREATE TABLE new_table (
    id BIGINT NOT NULL,
    name VARCHAR NOT NULL,
    created_at TIMESTAMPTZ
);
"
        }
        Dialect::MySql | Dialect::MariaDb => {
            "CREATE TABLE new_table (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
);
"
        }
    }
}

/// The SQL that makes an index a finding asks for, as it is tried: with
/// nothing about not holding up others, as nobody else sees it.
pub fn trial_index_sql(
    dialect: Dialect,
    schema: &str,
    table: &str,
    index: &sequelizer_engine::optimise::NewIndex,
) -> String {
    if dialect.is_mysql() {
        sequelizer_mysql::optimise::create_index_sql(schema, table, index)
    } else {
        sequelizer_pg::optimise::create_index_sql(schema, table, index).replace(" CONCURRENTLY", "")
    }
}

/// The SQL that makes a finding's change, and what takes it back.
pub fn change_sql(
    dialect: Dialect,
    finding: &sequelizer_engine::optimise::Finding,
) -> Option<(String, Option<String>)> {
    if dialect.is_mysql() {
        use sequelizer_mysql::optimise::{change_sql, undo_sql};
        Some((change_sql(finding)?, undo_sql(finding)))
    } else {
        use sequelizer_pg::optimise::{change_sql, undo_sql};
        Some((change_sql(finding)?, undo_sql(finding)))
    }
}

/// What ends a session, and its transaction with it.
pub fn end_session_sql(dialect: Dialect, id: i32) -> String {
    if dialect.is_mysql() {
        format!("KILL {id}")
    } else {
        format!("SELECT pg_terminate_backend({id})")
    }
}

/// What an admin runs to let `login` see everything Monitor shows.
pub fn monitor_grant(dialect: Dialect, login: &str) -> String {
    if dialect.is_mysql() {
        sequelizer_mysql::monitor::monitor_grant(login)
    } else {
        sequelizer_pg::monitor::monitor_grant(login)
    }
}

/// What has a server keep statistics of its queries.
pub struct Counting {
    pub why: &'static str,
    pub sql: String,
    /// Who runs it, and what then.
    pub note: &'static str,
    /// What is found without them.
    pub without: &'static str,
}

/// How `login` gets those statistics: `loaded` where the server has what
/// counts them already.
pub fn counting(dialect: Dialect, loaded: bool, login: &str) -> Counting {
    let extension = "CREATE EXTENSION pg_stat_statements;";
    match (dialect.is_mysql(), loaded) {
        (true, true) => Counting {
            why: "The server counts how often each query runs and how long it takes, but this \
                  login may not read it. Optimise needs that to find the slow ones.",
            sql: format!(
                "-- An administrator runs this:\n{}",
                sequelizer_mysql::monitor::monitor_grant(login)
            ),
            note: "An administrator runs this. Come back to Optimise after it.",
            without: "Repeated and unused indexes are found without it.",
        },
        (true, false) => Counting {
            why: "Its Performance Schema counts how often each query runs and how long it takes, \
                  and it is off. Optimise needs that to find the slow ones.",
            sql: "-- In the server's configuration, then restart it:\n\
                  --    [mysqld]\n\
                  --    performance_schema = ON\n\
                  -- Afterwards this says ON:\n\
                  SHOW GLOBAL VARIABLES LIKE 'performance_schema';"
                .to_owned(),
            note: "Whoever runs the server changes its configuration. Come back to Optimise once \
                   it has counted for a while.",
            without: "Repeated indexes are found without it.",
        },
        (false, loaded) => Counting {
            why: "PostgreSQL can count how often each query runs and how long it takes. Optimise \
                  needs that to find the slow ones.",
            sql: if loaded {
                format!("-- The server is ready to count them: this turns it on here.\n{extension}")
            } else {
                format!(
                    "-- 1. In the settings of the server, then restart it:\n\
                     --    shared_preload_libraries = 'pg_stat_statements'\n\
                     -- 2. In this database:\n{extension}"
                )
            },
            note: "A superuser runs this. Come back to Optimise once the server has counted for a \
                   while.",
            without: "Unused indexes and tables to vacuum are found without it.",
        },
    }
}

/// Rows as an `INSERT`, their columns given by name, type and whether
/// they hold numbers.
pub fn insert_rows(
    dialect: Dialect,
    (schema, table): (&str, &str),
    columns: &[&sequelizer_engine::result::ResultColumn],
    rows: &[Vec<Option<&str>>],
) -> String {
    if dialect.is_mysql() {
        let columns: Vec<_> = columns.iter().map(|c| (&*c.name, &*c.type_name)).collect();
        sequelizer_mysql::table::rows_as_insert(schema, table, &columns, rows)
    } else {
        let columns: Vec<_> = columns.iter().map(|c| (&*c.name, c.numeric)).collect();
        sequelizer_pg::edit::insert_rows(schema, table, &columns, rows)
    }
}

/// A table read by its key: which table, the key, the filters its rows
/// pass, and which of its columns are read.
#[derive(Debug, Clone)]
pub struct TableSource {
    pub dialect: Dialect,
    pub schema: Box<str>,
    pub name: Box<str>,
    pub key: RowKey,
    pub filters: Box<[Filter]>,
    /// Every column when `None`.
    pub columns: Option<Box<[Box<str>]>>,
    /// Values inside its JSON columns, read as columns after its own.
    pub members: Box<[Member]>,
    /// The order asked for; the key's own when `None`.
    pub order: Option<Order>,
}

impl TableSource {
    /// What the driver reads, borrowed from this.
    pub fn query(&self) -> TableQuery<'_> {
        TableQuery {
            schema: &self.schema,
            table: &self.name,
            key: &self.key,
            filters: &self.filters,
            columns: self.columns.as_deref(),
            members: &self.members,
            order: self.order.as_ref(),
        }
    }
}

/// Where a page of a table read by key starts: after `after` (the key of
/// the last row before it, or the start), skipping `skip` rows; it is the
/// grid's rows `start..start + count`.
#[derive(Debug)]
pub struct PageAt {
    pub after: Option<Box<[Box<str>]>>,
    pub skip: u64,
    pub start: u64,
    pub count: u32,
    pub columns: usize,
}

/// A table as the driver read it: what its tabs show, and what its DDL is
/// built from. Views read only the engine-neutral details.
#[derive(Debug)]
pub struct TableRead {
    schema: Box<str>,
    name: Box<str>,
    table: Shape,
}

/// A table as its engine's driver reads it.
#[derive(Debug)]
pub enum Shape {
    Pg(Box<sequelizer_pg::table::Table>),
    Lake(Box<sequelizer_lake::table::Table>),
    Sqlite(Box<sequelizer_sqlite::table::Table>),
    /// And in which of the two dialects.
    MySql(Dialect, Box<sequelizer_mysql::table::Table>),
}

impl TableRead {
    /// Whose words its statements are written in.
    pub const fn dialect(&self) -> Dialect {
        match self.table {
            Shape::Pg(_) => Dialect::Postgres,
            Shape::Lake(_) => Dialect::DuckDb,
            Shape::Sqlite(_) => Dialect::Sqlite,
            Shape::MySql(dialect, _) => dialect,
        }
    }

    /// The SQL that writes comments of the table and its columns.
    pub fn comment_on(&self, about: Option<&str>, columns: &[(Box<str>, String)]) -> String {
        match &self.table {
            Shape::MySql(_, table) => {
                sequelizer_mysql::table::comment_on(&self.name, &table.sql, about, columns)
            }
            _ => sequelizer_pg::ddl::comment_on(
                (&self.schema, &self.name),
                sequelizer_context::TableKind::Table,
                about,
                columns,
            ),
        }
    }

    pub const fn details(&self) -> &TableDetails {
        match &self.table {
            Shape::Pg(table) => &table.details,
            Shape::Lake(table) => &table.details,
            Shape::Sqlite(table) => &table.details,
            Shape::MySql(_, table) => &table.details,
        }
    }

    /// The DDL that makes the table again, with what `options` include.
    pub fn ddl(&self, options: DdlOptions) -> Script {
        match &self.table {
            Shape::Pg(table) => {
                sequelizer_pg::ddl::table_ddl(&self.schema, &self.name, table, options)
            }
            Shape::Lake(table) => {
                sequelizer_lake::table::table_ddl(&self.schema, &self.name, table, options)
            }
            Shape::Sqlite(table) => sequelizer_sqlite::table::table_ddl(table, options),
            Shape::MySql(_, table) => sequelizer_mysql::table::table_ddl(table, options),
        }
    }

    /// The statements that make `edits`, as they will run and as the
    /// commit dialog shows them; `None` for a table without a key.
    ///
    /// # Errors
    /// When an edit names a column the table doesn't have.
    pub fn statements(&self, edits: &Edits) -> Option<Result<Vec<Statement>, Error>> {
        let types: Vec<(&str, &str)> = self
            .details()
            .columns
            .iter()
            .map(|c| (&*c.name, &*c.type_name))
            .collect();
        Some(match &self.table {
            Shape::Pg(table) => {
                let target = sequelizer_pg::edit::Target {
                    schema: &self.schema,
                    table: &self.name,
                    key: table.key.as_ref()?,
                    types: &types,
                };
                sequelizer_pg::edit::statements(&target, edits).map_err(Error::from)
            }
            Shape::Lake(table) => {
                let target = sequelizer_lake::table::Target {
                    key: table.key.as_ref()?,
                    schema: &self.schema,
                    table: &self.name,
                    types: &types,
                };
                sequelizer_lake::table::statements(&target, edits).map_err(Error::from)
            }
            Shape::Sqlite(table) => {
                let target = sequelizer_sqlite::table::Target {
                    key: table.key.as_ref()?,
                    schema: &self.schema,
                    table: &self.name,
                    types: &types,
                };
                sequelizer_sqlite::table::statements(&target, edits).map_err(Error::from)
            }
            Shape::MySql(_, table) => {
                let target = sequelizer_mysql::table::Target {
                    key: table.key.as_ref()?,
                    schema: &self.schema,
                    table: &self.name,
                    types: &types,
                };
                sequelizer_mysql::table::statements(&target, edits).map_err(Error::from)
            }
        })
    }

    /// A read made up by a test.
    #[cfg(test)]
    pub fn made(schema: &str, name: &str, table: sequelizer_pg::table::Table) -> Self {
        Self {
            schema: schema.into(),
            name: name.into(),
            table: Shape::Pg(Box::new(table)),
        }
    }

    /// The statement that drops one of its indexes, for the person to run.
    pub fn drop_index(&self, index: &str) -> String {
        match self.table {
            Shape::Sqlite(_) => sequelizer_sqlite::table::drop_index(&self.schema, index),
            Shape::Pg(_) | Shape::Lake(_) => sequelizer_pg::ddl::drop_index(&self.schema, index),
            Shape::MySql(..) => {
                sequelizer_mysql::table::drop_index(&self.schema, &self.name, index)
            }
        }
    }

    /// The columns this login may read, by name.
    pub fn readable(&self) -> impl Iterator<Item = &str> {
        self.details()
            .columns
            .iter()
            .filter(|c| c.readable)
            .map(|c| &*c.name)
    }

    /// How many columns this login may not read.
    pub fn hidden(&self) -> usize {
        self.details()
            .columns
            .iter()
            .filter(|c| !c.readable)
            .count()
    }

    /// Its schema and name, as it was read.
    pub fn named(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }

    /// The columns of the table that tell its rows apart; none where only
    /// an id of the engine's does, which no file to import has.
    pub fn own_key(&self) -> Vec<Box<str>> {
        let Some(source) = self.source() else {
            return Vec::new();
        };
        let key: Vec<_> = source.key.columns.into_iter().map(|k| k.name).collect();
        let columns = &self.details().columns;
        let is_own = |name: &str| columns.iter().any(|column| *column.name == *name);
        if key.iter().all(|name| is_own(name)) {
            key
        } else {
            Vec::new()
        }
    }

    /// How Data reads it: by its key, when it has one this login may
    /// read; only the columns it may read, when it may not read them all.
    pub fn source(&self) -> Option<TableSource> {
        let key = match &self.table {
            Shape::Pg(table) => {
                let key = table.key.as_ref()?;
                let readable = |name: &str| self.readable().any(|r| r == name);
                if !key.columns.iter().all(|c| readable(&c.name)) {
                    return None;
                }
                key.clone()
            }
            // A lake's or a file's: its driver says how rows are found.
            Shape::Lake(table) => table.key.clone()?,
            Shape::Sqlite(table) => table.key.clone()?,
            Shape::MySql(_, table) => table.key.clone()?,
        };
        // The source's own copies: it outlives this read, page after page.
        Some(TableSource {
            dialect: self.dialect(),
            schema: self.schema.clone(),
            name: self.name.clone(),
            key,
            filters: Box::new([]),
            // Named, even when every one may be read: a page is read with
            // each value cut on the server, which needs their names.
            columns: Some(self.readable().map(Box::from).collect()),
            members: Box::default(),
            order: None,
        })
    }

    /// How the engine is asked what `login` may read, to show the person.
    pub fn privilege_check(&self, login: &str) -> String {
        match self.table {
            Shape::MySql(..) => sequelizer_mysql::table::privilege_check(),
            _ => sequelizer_pg::column_privilege_check(login, &self.schema, &self.name),
        }
    }

    /// The statement that reads only the columns this login may read.
    pub fn readable_sql(&self) -> String {
        let columns: Vec<&str> = self.readable().collect();
        match &self.table {
            Shape::Pg(_) => sequelizer_pg::columns_sql(&self.schema, &self.name, &columns),
            Shape::Lake(_) => {
                sequelizer_lake::table::columns_sql(&self.schema, &self.name, &columns)
            }
            Shape::Sqlite(_) => {
                sequelizer_sqlite::table::columns_sql(&self.schema, &self.name, &columns)
            }
            Shape::MySql(..) => {
                sequelizer_mysql::table::columns_sql(&self.schema, &self.name, &columns)
            }
        }
    }
}

/// A handle on an open connection. Cheap to clone; the connection closes
/// when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct Connection {
    requests: mpsc::Sender<Request>,
    /// The secrets it signed in with, for others like it.
    secrets: mpsc::Sender<AskedSecret>,
    /// Where it goes: what everything else opened for the window follows,
    /// whatever its saved connection says by now.
    target: Arc<Target>,
    canceller: Stop,
    capabilities: Capabilities,
    /// A server others use too is behind it: a lake's catalog may be a file.
    served: bool,
    /// See [`Self::token_changes`].
    token_changes: Option<bool>,
    /// The server's version, read once at connect, for the status bar.
    version: Version,
    /// Becomes true once the socket ended: the window says so at once and
    /// reconnects, rather than waiting for the next statement to fail.
    ended: watch::Receiver<bool>,
}

/// Stops what a connection is running, around its queue.
#[derive(Debug, Clone)]
enum Stop {
    Pg(Box<sequelizer_pg::Canceller>),
    /// And which engine: a lake, or a file; and what it is called in SQL.
    Inside(embedded::Canceller, Engine, Box<str>),
}

/// What a connection that was only tested turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tested {
    pub version: Version,
    pub took: std::time::Duration,
}

/// Connects step by step, checks what the login can see, and disconnects:
/// the Test screen. Each step arrives on the receiver as it finishes.
/// Nothing is stored, whatever the password.
pub fn test(
    io: &Io,
    target: Target,
    credentials: Credentials,
) -> (
    mpsc::UnboundedReceiver<Checked>,
    impl Future<Output = Result<Tested, Error>> + use<>,
) {
    let (steps, checked) = mpsc::unbounded_channel();
    let by_cloud = target.login.is_some();
    let task = io.spawn(async move {
        // A test never stores: Remember is only tried.
        let credentials = credentials.tried_only();
        // A view that went away stops listening; the test still finishes.
        let mut say: Say = Box::new(move |step| {
            steps.send(step).ok();
        });
        let read = read_saying(&target, credentials, &mut say).await?;
        if target.has_a_thread() {
            let started = std::time::Instant::now();
            let io = tokio::runtime::Handle::current();
            let testing =
                tokio::task::spawn_blocking(move || inside::test(&io, &target, &read, &mut say));
            return Ok(Tested {
                version: testing.await.map_err(|_| gone())??,
                took: started.elapsed(),
            });
        }
        let tested = sequelizer_pg::test(&read.options(&target), &mut say).await?;
        Ok(Tested {
            version: tested.version,
            took: tested.took,
        })
    });
    (checked, async move {
        let tested = task.await.map_err(|_| gone())?;
        tested.map_err(|error: Error| error.of_login(by_cloud))
    })
}

/// Reads what is typed as an address: a URL, key=value, an address, or the
/// command that opens it in a terminal.
pub fn read_address(text: &str) -> Result<ServerAddress, Error> {
    let whole = match pasted::command(text) {
        Some(Command::Parts(read)) => return Ok(*read),
        Some(Command::Address(whole)) => Some(whole),
        None => None,
    };
    let text = pasted::bare(whole.as_deref().unwrap_or(text));
    match sequelizer_mysql::read_url(text) {
        Some(read) => Ok(read?),
        None => Ok(sequelizer_pg::read_address(text)?),
    }
}

/// Where older builds kept a second login's password for saved connection
/// `id`: the AI's own login's, and the one for administration. One login
/// per connection now (the person decided, 2026-12-13): they are only
/// ever forgotten, when the connection is next edited or forgotten.
pub fn retired_accounts_for(id: i64) -> [Box<str>; 2] {
    [
        format!("connection-{id}-ai").into(),
        format!("admin-login-{id}").into(),
    ]
}

/// The Keychain account a saved connection's password lives under.
pub fn account_for(id: i64) -> Box<str> {
    format!("connection-{id}").into()
}

/// The Keychain account a saved connection's SSH key passphrase lives under.
pub fn passphrase_account_for(id: i64) -> Box<str> {
    format!("connection-{id}-ssh-key").into()
}

/// Keeps a saved connection's password, once the server has accepted it,
/// off the UI thread.
pub fn keep_password(
    io: &Io,
    id: i64,
    password: Box<str>,
) -> impl Future<Output = Result<(), Error>> + use<> {
    keep_secret(io, account_for(id), password)
}

/// Keeps `secret` under `account` (`account_for`, `key_file_account_for`
/// and the rest), once the server has accepted it.
pub fn keep_secret(
    io: &Io,
    account: Box<str>,
    secret: Box<str>,
) -> impl Future<Output = Result<(), Error>> + use<> {
    let task = io.spawn(remember(account, secret));
    async move { task.await.map_err(|_| gone())? }
}

/// The setting that says what a saved connection's token allowed when it
/// was last opened.
pub fn token_key(id: i64) -> String {
    sequelizer_store::OwnSetting::Token.key(id)
}

/// The account a saved connection's copied-in SSH key lives under.
pub fn key_file_account_for(id: i64) -> Box<str> {
    format!("connection-{id}-ssh-key-file").into()
}

/// The account a saved connection's TLS client key lives under.
pub fn tls_key_account_for(id: i64) -> Box<str> {
    format!("connection-{id}-tls-key").into()
}

/// The secrets a saved connection no longer uses, once an edit is saved:
/// a password now asked each time, an SSH key or passphrase with no
/// tunnel or with ssh-agent, a client key with no client certificate.
/// Left behind, they would sit in the secrets file unread.
pub fn unused_accounts(
    saved: &sequelizer_store::SavedConnection,
    client_certificate: bool,
) -> Vec<Box<str>> {
    let id = saved.id;
    let way = saved.way.as_ref();
    let key = way.and_then(Way::bastion).map(|route| &route.key);
    [
        (saved.password != sequelizer_store::PasswordFrom::System).then(|| account_for(id)),
        (!way.is_some_and(Way::has_secret)).then(|| passphrase_account_for(id)),
        (!matches!(key, Some(SshKey::Kept(_)))).then(|| key_file_account_for(id)),
        (!client_certificate).then(|| tls_key_account_for(id)),
        saved
            .keys
            .as_ref()
            .is_none_or(|keys| !keys.way.has_secret())
            .then(|| storage_account_for(id)),
    ]
    .into_iter()
    .flatten()
    .chain(retired_accounts_for(id))
    .collect()
}

/// Forgets each of `accounts`, off the UI thread. One already gone is
/// not an error.
pub fn forget_secrets(
    io: &Io,
    accounts: Vec<Box<str>>,
) -> impl Future<Output = Result<(), Error>> + use<> {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || {
            accounts
                .iter()
                .try_for_each(|account| Secrets::CONNECTIONS.delete(account))
        })
        .await
        .map_err(|_| gone())?
        .map_err(Error::here)
    });
    async move { task.await.map_err(|_| gone())? }
}

/// Forgets a saved connection's password and key passphrase, off the UI
/// thread.
pub fn forget_password(io: &Io, id: i64) -> impl Future<Output = Result<(), Error>> + use<> {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || {
            Secrets::CONNECTIONS.delete(&account_for(id))?;
            Secrets::CONNECTIONS.delete(&passphrase_account_for(id))?;
            Secrets::CONNECTIONS.delete(&key_file_account_for(id))?;
            Secrets::CONNECTIONS.delete(&tls_key_account_for(id))?;
            Secrets::CONNECTIONS.delete(&storage_account_for(id))?;
            retired_accounts_for(id)
                .iter()
                .try_for_each(|account| Secrets::CONNECTIONS.delete(account))
        })
        .await
        .map_err(|_| gone())?
        .map_err(Error::here)
    });
    async move { task.await.map_err(|_| gone())? }
}

/// The password to try, and the Keychain account to store it under once
/// the server accepts it. The Keychain is read on the blocking pool.
pub(crate) async fn read_password(
    password: Password,
) -> Result<(Option<Box<str>>, Option<Box<str>>), Error> {
    Ok(match password {
        // One that is asked for isn't until the server wants it: a server
        // that is down, or lets the login in without one, needs none.
        Password::None | Password::Ask => (None, None),
        Password::Given(password) => (Some(password), None),
        Password::Remember { account, password } => (Some(password), Some(account)),
        Password::Like(spare, which) => (spare.secret(which).await?, None),
        Password::Keychain(account) => {
            let read = tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.get(&account));
            let stored = read.await.map_err(|_| gone())?.map_err(Error::here)?;
            (stored, None)
        }
    })
}

/// The key's passphrase, when the route signs in with a key file or a key
/// copied in, or the bastion's or the proxy's password; for ssh-agent the
/// secrets aren't asked.
pub(crate) async fn read_passphrase(
    target: &Target,
    passphrase: Password,
) -> Result<(Option<Box<str>>, Option<Box<str>>), Error> {
    if target.way.as_ref().is_some_and(Way::has_secret) {
        read_password(passphrase).await
    } else {
        Ok((None, None))
    }
}

impl Target {
    /// The engine it is for.
    pub fn engine(&self) -> Engine {
        match (&self.file, &self.lake) {
            (Some(file), _) => file.engine,
            (None, Some(_)) => Engine::DuckLake,
            (None, None) => self.server,
        }
    }

    /// Makes a password for each connection a driver opens by itself, where
    /// a cloud vouches for the login.
    fn fresh(&self) -> Option<sequelizer_mysql::Fresh> {
        // The driver's own copies: it outlives the target.
        let login = Arc::clone(self.login.as_ref()?);
        let at: Arc<(Box<str>, u16, Box<str>)> =
            Arc::new((self.host.clone(), self.port, self.user.clone()));
        Some(Arc::new(move || {
            let (login, at) = (Arc::clone(&login), Arc::clone(&at));
            Box::pin(async move {
                let made = cloud::password(&login, (&at.0, at.1), &at.2).await;
                made.map_err(|error| error.to_string().into())
            })
        }))
    }

    /// Whether it is asked from a thread of its own (`inside`): this
    /// program reads it itself, or its driver waits for each answer.
    pub(crate) const fn has_a_thread(&self) -> bool {
        self.file.is_some() || self.lake.is_some() || self.server.is_mysql()
    }

    /// As it is kept to connect there again: a file made now isn't made a
    /// second time, and what is read just before connecting is read then.
    fn again_there(self) -> Self {
        Self {
            helpers: None,
            trusted_hosts: Box::default(),
            file: self.file.map(|file| FileTarget {
                make: false,
                ..file
            }),
            tls_files: match self.tls_files.saved {
                Some(saved) => TlsCopies {
                    saved: Some(saved),
                    ..TlsCopies::default()
                },
                None => self.tls_files,
            },
            ..self
        }
    }

    /// Where it is, in words: its server, or the file it is, or a lake is
    /// listed in.
    pub fn place(&self) -> String {
        let catalog = || self.lake.as_ref()?.place.catalog.path();
        let file = self.file.as_ref().map(|file| &*file.path);
        match file.or_else(catalog) {
            Some(path) => path.to_owned(),
            None => address::place(self.engine(), &self.host, self.port),
        }
    }
}

/// Every secret a connection signs in with, read from where each comes,
/// and the account each is kept under once accepted.
pub(crate) struct Read {
    password: Option<Box<str>>,
    passphrase: Option<Box<str>>,
    key_file: Option<Box<str>>,
    tls: Option<sequelizer_pg::TlsFiles>,
    tls_key: Option<Box<str>>,
    storage: Option<Box<str>>,
    /// Makes the password again, where it doesn't last.
    fresh: Option<sequelizer_mysql::Fresh>,
    /// Signed in to the store its files are in.
    pub(crate) signed: Option<storage::SignedIn>,
    remember: Vec<(Box<str>, Box<str>)>,
}

impl Read {
    pub(crate) fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub(crate) async fn of(target: &Target, credentials: Credentials) -> Result<Self, Error> {
        let (password, remember_password) = match &target.login {
            Some(login) => {
                let at = (&*target.host, target.port);
                let made = cloud::password(login, at, &target.user).await;
                let made = made.map_err(|error| {
                    Error::Login(ConnectProblem::NoLogin, error.to_string().into())
                })?;
                (Some(made), None)
            }
            None => read_password(credentials.password).await?,
        };
        let (passphrase, remember_passphrase) =
            read_passphrase(target, credentials.passphrase).await?;
        let kept_key = target
            .way
            .as_ref()
            .and_then(Way::bastion)
            .is_some_and(|route| matches!(route.key, SshKey::Kept(_)));
        let (key_file, remember_key) = if kept_key {
            read_password(credentials.key_file).await?
        } else {
            (None, None)
        };
        let (tls_key, remember_tls_key) = if target.tls_files.client_cert.is_some() {
            read_password(credentials.tls_key).await?
        } else {
            (None, None)
        };
        let has_secret = target
            .keys
            .as_ref()
            .is_some_and(|keys| keys.way.has_secret());
        let (storage, remember_storage) = if has_secret {
            read_password(credentials.storage).await?
        } else {
            (None, None)
        };
        let signed = match &target.keys {
            Some(keys) => Some(storage::SignedIn::new(keys, storage.as_deref()).await?),
            None => None,
        };
        let copies = &target.tls_files;
        let tls =
            (copies.ca.is_some() || copies.client_cert.is_some()).then(|| {
                sequelizer_pg::TlsFiles {
                    // Cheap pointer copies.
                    ca: copies.ca.as_ref().map(Arc::clone),
                    client: copies.client_cert.as_ref().zip(tls_key.as_deref()).map(
                        |(cert, key)| sequelizer_pg::ClientCert {
                            cert: Arc::clone(cert),
                            key: Arc::from(key.as_bytes()),
                        },
                    ),
                }
            });
        // Each with the account it is kept under, once accepted; the task
        // keeps its own copy of each.
        let remember = [
            (remember_password, &password),
            (remember_passphrase, &passphrase),
            (remember_key, &key_file),
            (remember_tls_key, &tls_key),
            (remember_storage, &storage),
        ]
        .into_iter()
        .filter_map(|(account, secret)| account.zip(secret.clone()))
        .collect();
        Ok(Self {
            password,
            passphrase,
            key_file,
            tls,
            tls_key,
            storage,
            fresh: target.fresh(),
            signed,
            remember,
        })
    }

    /// The secrets themselves, for the connection's task to keep.
    fn kept(self) -> Kept {
        Kept {
            password: self.password,
            passphrase: self.passphrase,
            key_file: self.key_file,
            tls_key: self.tls_key,
            storage: self.storage,
        }
    }

    pub(crate) fn mysql_options<'a>(
        &'a self,
        target: &'a Target,
    ) -> sequelizer_mysql::ConnectOptions<'a> {
        sequelizer_mysql::ConnectOptions {
            port: target.port,
            password: self.password.as_deref(),
            fresh: self.fresh.as_ref(),
            tls: target.tls,
            tls_files: self.tls.as_ref(),
            way: target.way.as_ref(),
            helpers: target.helpers.as_ref(),
            trusted_hosts: &target.trusted_hosts,
            ssh_passphrase: self.passphrase.as_deref(),
            ssh_key: self.key_file.as_deref(),
            ..sequelizer_mysql::ConnectOptions::new(&target.host, &target.user, &target.database)
        }
    }

    fn options<'a>(&'a self, target: &'a Target) -> ConnectOptions<'a> {
        let options = options(target, self.password.as_deref(), self.passphrase.as_deref());
        let options = match self.key_file.as_deref() {
            Some(key) => options.with_ssh_key(key),
            None => options,
        };
        match &self.tls {
            Some(files) => options.with_tls_files(files),
            None => options,
        }
    }
}

/// Stores a secret the server (or the bastion) has just accepted.
async fn remember(account: Box<str>, secret: Box<str>) -> Result<(), Error> {
    tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.set(&account, &secret))
        .await
        .map_err(|_| gone())?
        .map_err(Error::here)
}

pub(crate) fn options<'a>(
    target: &'a Target,
    password: Option<&'a str>,
    passphrase: Option<&'a str>,
) -> ConnectOptions<'a> {
    let options = ConnectOptions::new(&target.host, &target.user, &target.database)
        .with_port(target.port)
        .with_tls(target.tls)
        .with_trusted_hosts(&target.trusted_hosts);
    let options = match &target.way {
        Some(way) => options.with_way(way),
        None => options,
    };
    let options = match &target.helpers {
        Some(helpers) => options.with_helpers(helpers),
        None => options,
    };
    let options = match passphrase {
        Some(passphrase) => options.with_ssh_passphrase(passphrase),
        None => options,
    };
    match password {
        Some(password) => options.with_password(password),
        None => options,
    }
}

/// Opens a `Server`, reading or storing the password as `password` says.
/// Runs on the IO thread; the Keychain is touched on its blocking pool.
pub(crate) async fn connect(target: &Target, credentials: Credentials) -> Result<Server, Error> {
    let mut say: Say = Box::new(|_| ());
    Ok(connect_keeping(target, credentials, &mut say).await?.0)
}

/// The secrets a connection signed in with, kept by its task to open more
/// like it.
#[derive(Default)]
struct Kept {
    password: Option<Box<str>>,
    passphrase: Option<Box<str>>,
    key_file: Option<Box<str>>,
    tls_key: Option<Box<str>>,
    storage: Option<Box<str>>,
}

/// The secret a connection signed in with, for one opened like it.
struct AskedSecret {
    which: Secret,
    reply: oneshot::Sender<Option<Box<str>>>,
}

impl Kept {
    /// Answers for them on a task of its own, until the connection's last
    /// handle goes: a dead connection has something it never finishes at the
    /// head of its queue, and is just when another like it is wanted.
    fn answered(self) -> mpsc::Sender<AskedSecret> {
        let (secrets, mut asked) = mpsc::channel::<AskedSecret>(1);
        // Detached on purpose: it ends with the last handle.
        drop(tokio::spawn(async move {
            while let Some(AskedSecret { which, reply }) = asked.recv().await {
                // Whoever asked may be gone.
                reply.send(self.secret(which)).ok();
            }
        }));
        secrets
    }

    fn secret(&self, which: Secret) -> Option<Box<str>> {
        let secret = match which {
            Secret::Password => &self.password,
            Secret::Passphrase => &self.passphrase,
            Secret::KeyFile => &self.key_file,
            Secret::TlsKey => &self.tls_key,
            Secret::Storage => &self.storage,
        };
        // The new connection's task keeps its own copy.
        secret.clone()
    }
}

/// Opens a `Server` as `connect` does, and gives back the secrets it
/// signed in with.
async fn connect_keeping(
    target: &Target,
    credentials: Credentials,
    say: &mut Say,
) -> Result<(Server, Kept), Error> {
    let mut read = read_saying(target, credentials, say).await?;
    let server = Server::connect_saying(&read.options(target), say).await?;
    remember_all(std::mem::take(&mut read.remember)).await?;
    Ok((server, read.kept()))
}

/// Who hears of each step of connecting as it ends.
type Say = Box<dyn FnMut(Checked) + Send>;

/// What to sign in with, saying so where a cloud gives it.
async fn read_saying(
    target: &Target,
    credentials: Credentials,
    say: &mut Say,
) -> Result<Read, Error> {
    let started = std::time::Instant::now();
    let read = Read::of(target, credentials).await?;
    if target.login.is_some() {
        say(Checked {
            step: Step::Login,
            level: Level::Ok,
            detail: Box::default(),
            error: None,
            took: started.elapsed(),
        });
    }
    Ok(read)
}

/// Stores secrets only after they were accepted: a typo never lands among
/// them.
async fn remember_all(accepted: Vec<(Box<str>, Box<str>)>) -> Result<(), Error> {
    for (account, secret) in accepted {
        remember(account, secret).await?;
    }
    Ok(())
}

fn gone() -> Error {
    Error::here("the connection has closed")
}

/// A connection that couldn't be made: how far it got, and why no further.
#[derive(Debug)]
pub struct Stopped {
    pub steps: Vec<Checked>,
    pub error: Error,
}

impl Connection {
    /// Connects on the IO thread. The returned future can be awaited from
    /// any executor and owns everything it needs.
    pub fn open(
        io: &Io,
        target: Target,
        credentials: Credentials,
    ) -> impl Future<Output = Result<Self, Error>> + use<> {
        Self::open_with(io, target, credentials, Box::new(|_| ()))
    }

    /// [`Self::open`], and the steps it took, to say where it stopped: the
    /// server is never tried a second time to find out, which a login with
    /// few tries left could not afford.
    pub fn open_saying(
        io: &Io,
        target: Target,
        credentials: Credentials,
    ) -> impl Future<Output = Result<Self, Stopped>> + use<> {
        let (steps, mut taken) = mpsc::unbounded_channel();
        let say = Box::new(move |step| {
            // Nobody waits for it any more.
            steps.send(step).ok();
        });
        let opening = Self::open_with(io, target, credentials, say);
        async move {
            opening.await.map_err(|error| {
                let steps = std::iter::from_fn(|| taken.try_recv().ok()).collect();
                Stopped { steps, error }
            })
        }
    }

    fn open_with(
        io: &Io,
        target: Target,
        credentials: Credentials,
        mut say: Say,
    ) -> impl Future<Output = Result<Self, Error>> + use<> {
        let by_cloud = target.login.is_some();
        let task = io.spawn(async move {
            // A few queued requests at most: a view waits for each reply.
            let (requests, queue) = mpsc::channel(8);
            if target.has_a_thread() {
                let picked = target.engine();
                let mut read = read_saying(&target, credentials, &mut say).await?;
                let accepted = std::mem::take(&mut read.remember);
                // The lake's thread has the target; the window keeps where
                // it goes, to open others there.
                let kept_target = target.clone().again_there();
                let (opened, ended, kept) = inside::open(target, read, queue, say).await?;
                remember_all(accepted).await?;
                return Ok(Self {
                    requests,
                    secrets: kept.answered(),
                    target: Arc::new(kept_target),
                    canceller: Stop::Inside(
                        opened.canceller,
                        opened.engine.unwrap_or(picked),
                        opened.alias,
                    ),
                    capabilities: opened.capabilities,
                    served: opened.served,
                    token_changes: opened.token_changes,
                    version: opened.version,
                    ended,
                });
            }
            let (server, kept) = connect_keeping(&target, credentials, &mut say).await?;
            let connection = Self {
                requests,
                secrets: kept.answered(),
                target: Arc::new(target.again_there()),
                canceller: Stop::Pg(Box::new(server.canceller())),
                capabilities: server.capabilities(),
                served: true,
                token_changes: None,
                version: server.version(),
                ended: server.ended(),
            };
            // Detached on purpose: the task ends when the last handle drops.
            drop(tokio::spawn(serve(server, queue)));
            Ok(connection)
        });
        async move {
            let opened = task.await.map_err(|_| gone())?;
            opened.map_err(|error: Error| error.of_login(by_cloud))
        }
    }

    /// A way to open more connections like this one without reading the
    /// Keychain again; it doesn't keep this one open.
    pub fn spare(&self) -> Spare {
        Spare {
            secrets: self.secrets.downgrade(),
        }
    }

    pub fn database(&self) -> &str {
        &self.target.database
    }

    /// Where it goes.
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Where it goes, and its secrets: for another connection to the very
    /// place it is on. Given to `windows::prepared` before opening.
    pub fn another(&self) -> (Target, Credentials) {
        // The new connection's own copy.
        (
            Target::clone(&self.target),
            Credentials::like(&self.spare()),
        )
    }

    /// Whether `other` goes to the same database on the same server, by
    /// whichever login or way.
    pub fn goes_where(&self, other: &Self) -> bool {
        fn place(target: &Target) -> impl PartialEq + '_ {
            (
                (target.server, &target.host, target.port),
                &target.database,
                &target.lake,
                target.file.as_ref().map(|file| &file.path),
            )
        }
        place(&self.target) == place(&other.target)
    }

    /// Whether `other` is a handle on this very connection.
    pub fn is(&self, other: &Self) -> bool {
        self.requests.same_channel(&other.requests)
    }

    /// Whether the connection's socket has ended.
    pub fn has_ended(&self) -> bool {
        *self.ended.borrow()
    }

    /// Waits until the connection's socket ends: the server went away, or
    /// the network or the tunnel dropped. Never ends while it stays open;
    /// dropping the future stops the wait. Nothing is polled.
    pub fn ended(&self) -> impl Future<Output = ()> + 'static {
        // The wait's own handle on the channel.
        let mut ended = self.ended.clone();
        async move {
            // The sender gone means the socket's task is gone with it.
            ended.wait_for(|ended| *ended).await.ok();
        }
    }

    /// Who does what is done here: the login, or `you` where a lake in a
    /// file asks for none.
    pub fn whoever(&self) -> &str {
        match self.user() {
            "" => "you",
            user => user,
        }
    }

    pub fn user(&self) -> &str {
        &self.target.user
    }

    /// What the server can do: screens read this, never the engine.
    pub const fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// What the lake is called in SQL, for a connection to one.
    pub fn lake(&self) -> Option<&str> {
        match &self.canceller {
            Stop::Inside(_, Engine::DuckLake, alias) => Some(alias),
            Stop::Inside(..) | Stop::Pg(_) => None,
        }
    }

    /// Whether the token it signed in with may change data, for one that
    /// signs in so.
    pub const fn token_changes(&self) -> Option<bool> {
        self.token_changes
    }

    /// Whether [`Self::trouble`] has a server to ask.
    pub const fn is_served(&self) -> bool {
        self.served
    }

    /// The engine and its version, as people say them: "PostgreSQL 16.4",
    /// `DuckLake 1.1` (the version of the lake's format).
    pub fn engine_said(&self) -> String {
        format!("{} {}", self.engine().display_name(), self.version)
    }

    /// The engine that answered: a server says itself whether it is
    /// `MySQL` or `MariaDB`.
    pub const fn engine(&self) -> Engine {
        match &self.canceller {
            Stop::Pg(_) => Engine::Postgres,
            Stop::Inside(_, engine, _) => *engine,
        }
    }

    pub const fn version(&self) -> Version {
        self.version
    }

    /// Runs one statement; see `Server::run`.
    pub fn run(
        &self,
        sql: &str,
        first_page: u32,
    ) -> impl Future<Output = Result<Outcome, Error>> + 'static {
        // The statement crosses to the IO thread, so it is copied once.
        let sql = Box::from(sql);
        self.request(move |reply| Request::Run {
            sql,
            first_page,
            reply,
        })
    }

    /// Rows `start..start + count` of the open result.
    pub fn fetch(
        &self,
        start: u64,
        count: u32,
        columns: usize,
    ) -> impl Future<Output = Result<Page, Error>> + 'static {
        self.request(move |reply| Request::Fetch {
            start,
            count,
            columns,
            reply,
        })
    }

    /// The person's transaction as of their last statement. No round trip:
    /// the connection's task knows it.
    pub fn transaction(&self) -> impl Future<Output = Result<Transaction, Error>> + 'static {
        self.request(|reply| Request::Transaction { reply })
    }

    /// The plan for one statement. `Explain::Run` runs it, rolled back,
    /// and releases the open result (its cursor would be rolled back too).
    pub fn explain(
        &self,
        sql: Box<str>,
        how: Explain,
    ) -> impl Future<Output = Result<Plan, Error>> + 'static {
        self.request(move |reply| Request::Explain { sql, how, reply })
    }

    /// Counts the open result's rows; the server runs the query to its end.
    pub fn count(&self) -> impl Future<Output = Result<u64, Error>> + 'static {
        self.request(|reply| Request::Count { reply })
    }

    /// Closes the open result and ends its transaction if it was ours.
    pub fn close_rows(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        self.request(|reply| Request::Close { reply })
    }

    /// What the assistant and completion know of the database: tables,
    /// columns, keys and comments, with the fingerprint that changes when
    /// they do, in one pipelined round trip.
    pub fn catalog(&self) -> impl Future<Output = Result<(Box<str>, Catalog), Error>> + 'static {
        self.request(|reply| Request::Catalog { reply })
    }

    /// A short text that changes when the catalog would: one row, to know
    /// whether reading it again is worth it.
    pub fn fingerprint(&self) -> impl Future<Output = Result<Box<str>, Error>> + 'static {
        self.request(|reply| Request::Fingerprint { reply })
    }

    /// Whether something here needs a person: one row.
    pub fn trouble(&self) -> impl Future<Output = Result<Trouble, Error>> + 'static {
        self.request(|reply| Request::Trouble { reply })
    }

    /// What the database's own page shows: one round trip, catalog and
    /// statistics only.
    pub fn arrival(&self) -> impl Future<Output = Result<Arrival, Error>> + 'static {
        self.request(|reply| Request::Arrival { reply })
    }

    /// `sql`'s first `count` rows, read only, in a transaction rolled back
    /// after. Only for a connection opened for it: it begins and ends a
    /// transaction of its own.
    pub fn read_only_rows(
        &self,
        sql: &str,
        count: u32,
    ) -> impl Future<Output = Result<Rows, Error>> + 'static {
        // The request's own copy: it outlives this borrow.
        let sql: Box<str> = sql.into();
        self.request(move |reply| Request::ReadOnlyRows { sql, count, reply })
    }

    /// The table and column each of `origins` is, those still there.
    pub fn origins(
        &self,
        origins: &[Origin],
    ) -> impl Future<Output = Result<Vec<Named>, Error>> + 'static {
        // The request's own copy: it outlives this borrow.
        let origins = origins.into();
        self.request(move |reply| Request::Origins { origins, reply })
    }

    /// Whose the table named `name` is, and who the session acts as: who to
    /// ask when this login may not touch it.
    pub fn owner_of(&self, name: &str) -> impl Future<Output = Result<Owner, Error>> + 'static {
        // The request's own copy: it outlives this borrow.
        let name: Box<str> = name.into();
        self.request(move |reply| Request::OwnerOf { name, reply })
    }

    /// Reads a query's rows again with every value whole, to take them out
    /// of the app: the parts as they come (at most one waits to be taken),
    /// and then how many rows there were. Dropping the parts ends it.
    pub fn read_whole(
        &self,
        sql: &str,
    ) -> (
        mpsc::Receiver<WholeRows>,
        impl Future<Output = Result<u64, Error>> + 'static,
    ) {
        let (parts, heard) = mpsc::channel(1);
        // The request's own copy: it outlives this borrow.
        let sql: Box<str> = sql.into();
        let read = self.request(move |reply| Request::ReadWhole { sql, parts, reply });
        (heard, read)
    }

    /// A lake's newest snapshots before `before`, of all of it or of one
    /// table (schema and name).
    pub fn snapshots(
        &self,
        table: Option<(Box<str>, Box<str>)>,
        before: Option<u64>,
        count: u32,
    ) -> impl Future<Output = Result<Vec<Snapshot>, Error>> + 'static {
        self.request(move |reply| {
            Request::Lake(LakeRequest::Snapshots {
                table,
                before,
                count,
                reply,
            })
        })
    }

    /// The files a lake's table is in, and what they are split by.
    pub fn files(
        &self,
        schema: &str,
        table: &str,
    ) -> impl Future<Output = Result<Files, Error>> + 'static {
        // The request's own copies: it outlives these borrows.
        let (schema, table) = (schema.into(), table.into());
        self.request(move |reply| {
            Request::Lake(LakeRequest::Files {
                schema,
                table,
                reply,
            })
        })
    }

    /// What a lake would gain from tidying up.
    pub fn upkeep(&self) -> impl Future<Output = Result<Upkeep, Error>> + 'static {
        self.request(|reply| Request::Lake(LakeRequest::Upkeep { reply }))
    }

    /// How the database that lists a lake is doing.
    pub fn catalog_now(&self) -> impl Future<Output = Result<CatalogNow, Error>> + 'static {
        self.request(|reply| Request::Lake(LakeRequest::CatalogNow { reply }))
    }

    /// The server as Monitor shows it: one round trip, statistics only.
    pub fn now(&self) -> impl Future<Output = Result<Now, Error>> + 'static {
        self.request(|reply| Request::Now { reply })
    }

    /// Whether sessions have waited `longer` than that for one of
    /// `tables`, and whom on: statistics only.
    pub fn held(
        &self,
        tables: Vec<Name>,
        longer: std::time::Duration,
    ) -> impl Future<Output = Result<Option<Held>, Error>> + 'static {
        self.request(move |reply| Request::Held {
            tables,
            longer,
            reply,
        })
    }

    /// Where the database spends its time, by its own statistics.
    pub fn health(&self) -> impl Future<Output = Result<Health, Error>> + 'static {
        self.request(|reply| Request::Health { reply })
    }

    /// How the server would plan `statements`, and what it has counted
    /// about their tables, over `span` seconds in which every statement
    /// took `busy_ms`. For a session of Sequelizer's own.
    pub fn optimise(
        &self,
        statements: Vec<sequelizer_engine::health::Statement>,
        span: f64,
        busy_ms: f64,
    ) -> impl Future<Output = Result<Facts, Error>> + 'static {
        self.request(move |reply| Request::Optimise {
            statements,
            span,
            busy_ms,
            reply,
        })
    }

    /// Tries `trial`'s index and rolls it back: each step as it is
    /// reached, then what it showed. For a session of its own; ending it
    /// undoes the trial.
    pub fn try_index(
        &self,
        trial: Trial,
    ) -> (
        mpsc::UnboundedReceiver<TrialStep>,
        impl Future<Output = Result<Tried, Error>> + 'static,
    ) {
        let (steps, heard) = mpsc::unbounded_channel();
        let tried = self.request(move |reply| Request::TryIndex {
            trial: Box::new(trial),
            steps,
            reply,
        });
        (heard, tried)
    }

    /// `query` beside `rewritten`, run with the same values, read-only.
    /// For a session of its own.
    pub fn compare_rewrite(
        &self,
        query: Query,
        rewritten: &str,
    ) -> impl Future<Output = Result<Vec<Comparison>, Error>> + 'static {
        // The request's own copy: it outlives this borrow.
        let rewritten = rewritten.into();
        self.request(move |reply| Request::CompareRewrite {
            query: Box::new(query),
            rewritten,
            reply,
        })
    }

    /// What the statistics say of each column of `schema.table`: one
    /// round trip, no table rows read.
    pub fn profile(
        &self,
        schema: &str,
        table: &str,
    ) -> impl Future<Output = Result<Profile, Error>> + 'static {
        // The request's own copies: it outlives these borrows.
        let (schema, table): (Box<str>, Box<str>) = (schema.into(), table.into());
        self.request(move |reply| Request::Profile {
            schema,
            table,
            reply,
        })
    }

    /// What the statistics say of these tables' columns, to compare what
    /// is known with what is here: one round trip, no table rows read.
    pub fn column_stats(
        &self,
        asked: Vec<(Name, Vec<Box<str>>)>,
    ) -> impl Future<Output = Result<BTreeMap<Name, Stats>, Error>> + 'static {
        self.request(|reply| Request::ColumnStats { asked, reply })
    }

    /// What the explorer lists: every schema's objects with estimates,
    /// in one pipelined round trip.
    pub fn objects(&self) -> impl Future<Output = Result<Listing, Error>> + 'static {
        self.request(|reply| Request::Objects { reply })
    }

    /// The databases the login may connect to, for the scope bar.
    pub fn databases(&self) -> impl Future<Output = Result<Vec<Box<str>>, Error>> + 'static {
        self.request(|reply| Request::Databases { reply })
    }

    /// One relation's columns, for peeking at a view or another kind the
    /// completion catalog leaves out.
    pub fn columns(
        &self,
        schema: &str,
        name: &str,
    ) -> impl Future<Output = Result<Vec<Column>, Error>> + 'static {
        // Copied: the request travels to the connection's task.
        let (schema, name) = (Box::from(schema), Box::from(name));
        self.request(|reply| Request::Columns {
            schema,
            name,
            reply,
        })
    }

    /// Everything a table's tabs show, in one round trip; `None` if it
    /// isn't there (any more).
    pub fn table(
        &self,
        schema: &str,
        name: &str,
    ) -> impl Future<Output = Result<Option<TableRead>, Error>> + 'static {
        // Copied: the request travels to the connection's task, and the
        // answer keeps the names to build its DDL with.
        let (schema, name): (Box<str>, Box<str>) = (schema.into(), name.into());
        let sent = (schema.clone(), name.clone());
        let asked = self.request(move |reply| Request::Table {
            schema: sent.0,
            name: sent.1,
            reply,
        });
        async move {
            Ok(asked.await?.map(|table| TableRead {
                schema,
                name,
                table,
            }))
        }
    }

    /// Views (plain and materialized) whose definitions mention `text`,
    /// ignoring case; at most 20.
    pub fn views_mentioning(
        &self,
        text: &str,
    ) -> impl Future<Output = Result<Vec<Mention>, Error>> + 'static {
        // The request's own copy: it outlives this borrow.
        let text: Box<str> = text.into();
        self.request(move |reply| Request::ViewsMentioning { text, reply })
    }

    /// The details of a view, materialized view, function, sequence or
    /// type, for its screen; `None` when it is gone.
    pub fn object(
        &self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) -> impl Future<Output = Result<Option<ObjectRead>, Error>> + 'static {
        // The request's own copies: it outlives these borrows, and the
        // read keeps them to draft statements with.
        let (schema, name): (Box<str>, Box<str>) = (schema.into(), name.into());
        let (kept_schema, kept_name) = (schema.clone(), name.clone());
        let dialect = self.capabilities.dialect;
        let asking = self.request(move |reply| Request::Object {
            schema,
            name,
            kind,
            reply,
        });
        async move {
            Ok(asking.await?.map(|details| ObjectRead {
                dialect,
                schema: kept_schema,
                name: kept_name,
                details,
            }))
        }
    }

    /// A table's first `count` rows in key order, with its columns.
    pub fn open_table_rows(
        &self,
        table: &Arc<TableSource>,
        count: u32,
    ) -> impl Future<Output = Result<TableRows, Error>> + 'static {
        let table = Arc::clone(table);
        self.request(move |reply| Request::OpenTableRows {
            table,
            count,
            newest: false,
            reply,
        })
    }

    /// A table's last `count` rows in key order, newest first, with its
    /// columns.
    pub fn newest_table_rows(
        &self,
        table: &Arc<TableSource>,
        count: u32,
    ) -> impl Future<Output = Result<TableRows, Error>> + 'static {
        let table = Arc::clone(table);
        self.request(move |reply| Request::OpenTableRows {
            table,
            count,
            newest: true,
            reply,
        })
    }

    /// A further page of a table read by key.
    pub fn table_page(
        &self,
        table: &Arc<TableSource>,
        at: PageAt,
    ) -> impl Future<Output = Result<Page, Error>> + 'static {
        let table = Arc::clone(table);
        self.request(move |reply| Request::TablePage { table, at, reply })
    }

    /// Imports `file`'s records as `plan` says; with `commit` false, only
    /// checks what it would do. The receiver hears how far it has got
    /// once the future is polled (which sends the request); dropping the
    /// receiver stops the import, rolled back.
    pub fn import(
        &self,
        plan: ImportPlan,
        file: crate::delimited::ImportFile,
        commit: bool,
    ) -> (
        watch::Receiver<Progress>,
        impl Future<Output = Result<Imported, Error>> + 'static,
    ) {
        let (progress, heard) = watch::channel(Progress::Starting);
        let running = self.request(move |reply| Request::Import {
            plan,
            file,
            commit,
            progress,
            reply,
        });
        (heard, running)
    }

    /// Up to `count` rows of a table read by key after `after`, written
    /// whole as `how`: one part of an export.
    pub fn export_part(
        &self,
        table: &Arc<TableSource>,
        after: Option<Box<[Box<str>]>>,
        count: u32,
        columns: &Arc<[(Box<str>, Kind)]>,
        how: Export,
    ) -> impl Future<Output = Result<Part, Error>> + 'static {
        let table = Arc::clone(table);
        let columns = Arc::clone(columns);
        self.request(move |reply| Request::ExportPart {
            table,
            after,
            count,
            columns,
            how,
            reply,
        })
    }

    /// What the server expects a filtered read of a table to cost.
    pub fn plan_rows(
        &self,
        table: &Arc<TableSource>,
    ) -> impl Future<Output = Result<RowsPlan, Error>> + 'static {
        let table = Arc::clone(table);
        self.request(move |reply| Request::PlanRows { table, reply })
    }

    /// A column's most common values and their shares, from the server's
    /// statistics.
    pub fn common_values(
        &self,
        schema: &str,
        table: &str,
        column: &str,
    ) -> impl Future<Output = Result<CommonValues, Error>> + 'static {
        // The names cross to the IO thread, so they are copied once.
        let (schema, table, column) = (Box::from(schema), Box::from(table), Box::from(column));
        self.request(move |reply| Request::CommonValues {
            schema,
            table,
            column,
            reply,
        })
    }

    /// One value of a row of a table read by key, whole.
    pub fn row_value(
        &self,
        table: &Arc<TableSource>,
        key: Box<[Box<str>]>,
        column: &str,
    ) -> impl Future<Output = Result<RowValue, Error>> + 'static {
        let table = Arc::clone(table);
        // The name crosses to the IO thread, so it is copied once.
        let column = Box::from(column);
        self.request(move |reply| Request::RowValue {
            table,
            key,
            column,
            reply,
        })
    }

    /// Runs a table's pending edits in one transaction, committed only if
    /// every statement touches its row. Closes the open result first: the
    /// connection holds one.
    pub fn apply_edits(
        &self,
        statements: Vec<Statement>,
    ) -> impl Future<Output = Result<Applied, Error>> + 'static {
        self.request(move |reply| Request::ApplyEdits { statements, reply })
    }

    /// A write the AI drafted, checked by the server and, as `how` says,
    /// only planned, run and rolled back as a trial, or committed once a
    /// person approved it. Refused unless `access` is draft-writes, inside
    /// the person's own transaction, or for anything but rows.
    pub fn drafted_write(
        &self,
        sql: &str,
        access: AiAccess,
        how: Drafted,
    ) -> impl Future<Output = Result<Wrote, Error>> + 'static {
        // The statement crosses to the IO thread, so it is copied once.
        let sql = Box::from(sql);
        self.request(move |reply| Request::DraftedWrite {
            sql,
            access,
            how,
            reply,
        })
    }

    /// The row a foreign key points to: `columns` (name and type) holding
    /// `values` in `schema.table`.
    pub fn referenced_row(
        &self,
        schema: &str,
        table: &str,
        columns: Box<[(Box<str>, Box<str>)]>,
        values: Box<[Box<str>]>,
    ) -> impl Future<Output = Result<Option<Fields>, Error>> + 'static {
        // The names cross to the IO thread, so they are copied once.
        let (schema, table) = (Box::from(schema), Box::from(table));
        self.request(move |reply| Request::ReferencedRow {
            schema,
            table,
            columns,
            values,
            reply,
        })
    }

    /// A table's rows, counted on the server.
    pub fn count_table(
        &self,
        table: &Arc<TableSource>,
    ) -> impl Future<Output = Result<u64, Error>> + 'static {
        let table = Arc::clone(table);
        self.request(move |reply| Request::CountTable { table, reply })
    }

    /// The statement that opens an object from the explorer, in this
    /// engine's SQL; `None` for a kind that opens nothing yet.
    pub fn open_sql(&self, schema: &str, name: &str, kind: ObjectKind) -> Option<String> {
        match self.capabilities.dialect {
            Dialect::Postgres => sequelizer_pg::open_sql(schema, name, kind),
            Dialect::DuckDb => kind
                .has_rows()
                .then(|| sequelizer_lake::table::open_sql(schema, name)),
            Dialect::Sqlite => kind
                .has_rows()
                .then(|| sequelizer_sqlite::table::open_sql(schema, name)),
            Dialect::MySql | Dialect::MariaDb => kind
                .has_rows()
                .then(|| sequelizer_mysql::table::open_sql(schema, name)),
        }
    }

    /// Stops the statement running now, if any. Goes around the queue;
    /// then, through it, settles a cancel the server may have held for
    /// the next statement (see `Server::settle_after_cancel`).
    pub fn cancel(&self, io: &Io) -> tokio::task::JoinHandle<Result<(), Error>> {
        // The canceller is a small token, copied for the task.
        let canceller = self.canceller.clone();
        // Queued only once the cancel has reached the server, so it runs
        // after the statement that was stopped.
        let settled = self.request(|reply| Request::Settle { reply });
        io.spawn(async move {
            match canceller {
                Stop::Pg(canceller) => canceller.cancel().await?,
                Stop::Inside(canceller, ..) => canceller.cancel(),
            }
            settled.await
        })
    }

    fn request<T: Send + 'static>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, Error>>) -> Request,
    ) -> impl Future<Output = Result<T, Error>> + 'static {
        // A sender is a reference to the queue; the future owns its own.
        let requests = self.requests.clone();
        let (reply, answer) = oneshot::channel();
        let request = make(reply);
        async move {
            requests.send(request).await.map_err(|_| gone())?;
            answer.await.map_err(|_| gone())?
        }
    }
}

/// A drafted write, tried (rolled back) or, once approved, committed.
/// What to do with a drafted write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drafted {
    /// Plan it only: what it would change, and about how many rows.
    Plan,
    /// Run it and roll it back.
    Try,
    /// Run it and commit it: the person approved it. With the rows its
    /// trial changed, if it was tried, which the run must match.
    Commit(Option<u64>),
}

async fn drafted_write(
    server: &mut Server,
    sql: &str,
    access: AiAccess,
    how: Drafted,
) -> Result<Wrote, Error> {
    let limits = sequelizer_engine::result::Limits::default();
    match how {
        Drafted::Plan => server
            .check_write(sql, access)
            .await
            .map(|write| Wrote { write, rows: 0 }),
        Drafted::Try => server.try_write(sql, access, limits).await,
        Drafted::Commit(tried) => server.approved_write(sql, access, limits, tried).await,
    }
    .map_err(Error::from)
}

/// Answers requests until every handle is gone, then closes the
/// connection by dropping it.
async fn serve(mut server: Server, mut queue: mpsc::Receiver<Request>) {
    while let Some(request) = queue.recv().await {
        answer(&mut server, request).await;
    }
}

/// What a table's rows look like, from the server.
async fn answer_statistics(server: &Server, request: Request) {
    match request {
        Request::Now { reply } => {
            tell(reply, server.now().await);
        }
        Request::Held {
            tables,
            longer,
            reply,
        } => {
            let tables: Vec<(&str, &str)> =
                tables.iter().map(|t| (&*t.schema, &*t.table)).collect();
            tell(reply, server.held(&tables, longer).await);
        }
        Request::Health { reply } => {
            tell(reply, server.health().await);
        }
        // Whoever asked may have looked away: nothing is waiting then.
        Request::Optimise {
            statements,
            span,
            busy_ms,
            reply,
        } => {
            let facts = server.optimise(&statements, span, busy_ms).await;
            tell(reply, facts);
        }
        Request::TryIndex {
            trial,
            steps,
            reply,
        } => {
            let say = |step| {
                // Nobody watches the steps any more.
                steps.send(step).ok();
            };
            // Whoever asked stopped it: what is under way is left, and undone.
            let mut reply = reply;
            tokio::select! {
                tried = server.try_index(&trial, say) => {
                    tell(reply, tried);
                }
                () = reply.closed() => server.undo_trial().await,
            }
        }
        Request::CompareRewrite {
            query,
            rewritten,
            reply,
        } => {
            let compared = server.compare_rewrite(&query, &rewritten).await;
            tell(reply, compared);
        }
        Request::ColumnStats { asked, reply } => {
            tell(reply, server.column_stats(&asked).await);
        }
        Request::Profile {
            schema,
            table,
            reply,
        } => {
            tell(reply, server.profile(&schema, &table).await);
        }
        // `answer` sends no other here.
        _ => {}
    }
}

/// Tells whoever asked what came of it; nobody may be waiting any more.
fn tell<T, E: Into<Error>>(reply: oneshot::Sender<Result<T, Error>>, read: Result<T, E>) {
    reply.send(read.map_err(Into::into)).ok();
}

/// Runs what the person wrote. With all its rows here at once there is
/// nothing more to read: a function that wrote is committed now, and no
/// lock waits for the next statement.
async fn run(
    server: &mut Server,
    (sql, first_page): (&str, u32),
    reply: oneshot::Sender<Result<Outcome, Error>>,
) {
    let ran = server.run(sql, first_page).await;
    let whole = matches!(&ran, Ok(Outcome::Rows(rows)) if rows.len.is_some());
    tell(reply, ran);
    if whole {
        // Failing to close is reported by the next statement.
        server.close_rows().await.ok();
    }
}

/// Answers one request. A reply nobody waits for any more (the view went
/// away) is fine to drop.
async fn answer(server: &mut Server, request: Request) {
    match request {
        Request::Run {
            sql,
            first_page,
            reply,
        } => {
            run(server, (&sql, first_page), reply).await;
        }
        Request::Fetch {
            start,
            count,
            columns,
            reply,
        } => {
            tell(reply, server.fetch(start, count, columns).await);
        }
        Request::Transaction { reply } => {
            reply.send(Ok(server.transaction())).ok();
        }
        Request::Explain { sql, how, reply } => {
            tell(reply, server.explain(&sql, how).await);
        }
        Request::Count { reply } => {
            tell(reply, server.count_rows().await);
        }
        Request::Settle { reply } => {
            tell(reply, server.settle_after_cancel().await);
        }
        Request::Close { reply } => {
            tell(reply, server.close_rows().await);
        }
        Request::Catalog { reply } => {
            // Both in one round trip: the fingerprint says whether the
            // cached catalog changed.
            let read = tokio::try_join!(server.fingerprint(), server.catalog());
            tell(reply, read);
        }
        Request::Fingerprint { reply } => {
            tell(reply, server.fingerprint().await);
        }
        Request::Trouble { reply } => {
            tell(reply, server.trouble(WAITED).await);
        }
        Request::Arrival { reply } => {
            tell(reply, server.arrival().await);
        }
        Request::ReadOnlyRows { sql, count, reply } => {
            tell(reply, server.read_only_rows(&sql, count).await);
        }
        request if request.is_statistics() => answer_statistics(server, request).await,
        Request::Objects { reply } => {
            tell(reply, server.objects().await);
        }
        Request::Databases { reply } => {
            tell(reply, server.databases().await);
        }
        Request::Columns {
            schema,
            name,
            reply,
        } => {
            tell(reply, server.columns(&schema, &name).await);
        }
        Request::Table {
            schema,
            name,
            reply,
        } => {
            let read = server.table(&schema, &name).await.map_err(Error::from);
            reply
                .send(read.map(|table| table.map(|table| Shape::Pg(Box::new(table)))))
                .ok();
        }
        Request::Object {
            schema,
            name,
            kind,
            reply,
        } => {
            tell(reply, server.object(&schema, &name, kind).await);
        }
        Request::ViewsMentioning { text, reply } => {
            tell(reply, server.views_mentioning(&text).await);
        }
        Request::OpenTableRows {
            table,
            count,
            newest,
            reply,
        } => {
            reply
                .send(table_rows(server, &table, count, newest).await)
                .ok();
        }
        table => answer_table(server, table).await,
    }
}

impl Request {
    /// Those about a table's rows, read by its key.
    const fn is_of_rows(&self) -> bool {
        matches!(
            self,
            Self::OpenTableRows { .. }
                | Self::TablePage { .. }
                | Self::ExportPart { .. }
                | Self::CountTable { .. }
                | Self::RowValue { .. }
                | Self::ReferencedRow { .. }
                | Self::PlanRows { .. }
                | Self::CommonValues { .. }
        )
    }

    /// Those only a server has an answer to.
    const fn is_a_servers(&self) -> bool {
        matches!(
            self,
            Self::Databases { .. }
                | Self::OwnerOf { .. }
                | Self::Held { .. }
                | Self::Now { .. }
                | Self::Health { .. }
                | Self::Optimise { .. }
                | Self::TryIndex { .. }
                | Self::CompareRewrite { .. }
        )
    }

    /// Those `answer_statistics` answers.
    const fn is_statistics(&self) -> bool {
        matches!(
            self,
            Self::Now { .. }
                | Self::Held { .. }
                | Self::Health { .. }
                | Self::ColumnStats { .. }
                | Self::Profile { .. }
                | Self::Optimise { .. }
                | Self::TryIndex { .. }
                | Self::CompareRewrite { .. }
        )
    }
}

/// A table's first rows in key order, or with `newest` its last, newest
/// first.
async fn table_rows(
    server: &mut Server,
    table: &TableSource,
    count: u32,
    newest: bool,
) -> Result<TableRows, Error> {
    if newest {
        server.newest_table_rows(&table.query(), count).await
    } else {
        server.open_table_rows(&table.query(), count).await
    }
    .map_err(Error::from)
}

/// Answers a request about a table's rows, read by key.
async fn answer_table(server: &mut Server, request: Request) {
    match request {
        Request::Import {
            plan,
            file,
            commit,
            progress,
            reply,
        } => {
            reply
                .send(import(server, &plan, file, commit, &progress).await)
                .ok();
        }
        Request::Origins { origins, reply } => {
            tell(reply, server.origins(&origins).await);
        }
        Request::OwnerOf { name, reply } => {
            tell(reply, server.owner_of(&name).await);
        }
        Request::ReadWhole { sql, parts, reply } => {
            tell(reply, server.read_whole(&sql, &parts).await);
        }
        Request::ExportPart {
            table,
            after,
            count,
            columns,
            how,
            reply,
        } => {
            let part = server
                .export_part(&table.query(), after.as_deref(), count, &columns, how)
                .await;
            tell(reply, part);
        }
        Request::TablePage { table, at, reply } => {
            let page = server
                .table_page(
                    &table.query(),
                    at.after.as_deref(),
                    at.skip,
                    at.start,
                    at.count,
                    at.columns,
                )
                .await;
            tell(reply, page);
        }
        Request::ApplyEdits { statements, reply } => {
            tell(reply, server.apply_edits(&statements).await);
        }
        Request::DraftedWrite {
            sql,
            access,
            how,
            reply,
        } => {
            reply
                .send(drafted_write(server, &sql, access, how).await)
                .ok();
        }
        Request::CountTable { table, reply } => {
            tell(reply, server.count_table(&table.query()).await);
        }
        Request::RowValue {
            table,
            key,
            column,
            reply,
        } => {
            let value = server.row_value(&table.query(), &key, &column).await;
            tell(reply, value);
        }
        Request::ReferencedRow {
            schema,
            table,
            columns,
            values,
            reply,
        } => {
            let row = server
                .referenced_row(&schema, &table, &columns, &values)
                .await;
            tell(reply, row);
        }
        Request::PlanRows { table, reply } => {
            tell(reply, server.plan_rows(&table.query()).await);
        }
        Request::CommonValues {
            schema,
            table,
            column,
            reply,
        } => {
            let values = server.common_values(&schema, &table, &column).await;
            tell(reply, values);
        }
        // Answered by `answer`.
        _ => {}
    }
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
pub(crate) mod server_tests {
    //! Against the servers from `scripts/test-servers.sh`:
    //! `SEQUELIZER_PG_PORT=5517 cargo test -p sequelizer --features server-tests`.

    use std::future::Future;
    use std::time::{Duration, Instant};

    use sequelizer_engine::result::{Cell, Outcome};
    use sequelizer_pg::Tls;

    use super::{Connection, Target};
    use crate::io::Io;

    pub(crate) fn target() -> Target {
        let port = std::env::var("SEQUELIZER_PG_PORT")
            .expect("server-tests need SEQUELIZER_PG_PORT")
            .parse()
            .expect("a port number");
        Target {
            server: super::Engine::Postgres,
            host: "127.0.0.1".into(),
            port,
            user: "postgres".into(),
            database: "postgres".into(),
            tls: Tls::Require,
            way: None,
            helpers: None,
            trusted_hosts: Box::default(),
            tls_files: super::TlsCopies::default(),
            lake: None,
            keys: None,
            file: None,
            login: None,
        }
    }

    /// Waits for a future on a throwaway thread, the way GPUI's executor
    /// would: outside tokio.
    pub(crate) fn wait<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
        let (sent, got) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let waker = std::task::Waker::noop();
            let mut context = std::task::Context::from_waker(waker);
            let mut future = std::pin::pin!(future);
            loop {
                if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
                    sent.send(value).ok();
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        got.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    /// A second connection like an open one signs in with the secret the
    /// first kept, on another database too, without the Keychain; once
    /// the first has closed there is nothing to ask.
    #[test]
    fn a_connection_like_an_open_one_signs_in_without_the_keychain() {
        let io = Io::start().unwrap();
        let first = wait(Connection::open(
            &io,
            target(),
            super::Credentials::password(super::Password::Given("sqz".into())),
        ))
        .unwrap();
        let spare = first.spare();
        assert!(spare.secrets.strong_count() > 0);
        let second = wait(Connection::open(
            &io,
            Target {
                database: "template1".into(),
                ..target()
            },
            super::Credentials::like(&spare),
        ))
        .unwrap();
        assert_eq!(second.database(), "template1");
        // One opened like the second: it kept the secret too.
        let third = wait(Connection::open(
            &io,
            target(),
            super::Credentials::like(&second.spare()),
        ))
        .unwrap();
        drop((first, third));
        assert_eq!(spare.secrets.strong_count(), 0);
        let after = wait(Connection::open(
            &io,
            target(),
            super::Credentials::like(&spare),
        ));
        assert!(after.is_err(), "nothing left to ask");
        drop(second);
    }

    #[test]
    fn a_view_can_query_page_and_cancel_without_tokio() {
        let mut io = Io::start().unwrap();
        let connection = wait(Connection::open(
            &io,
            target(),
            super::Credentials::password(super::Password::Given("sqz".into())),
        ))
        .unwrap();
        assert!(connection.capabilities().has_schemas());
        // The explorer's two reads come back through the same queue.
        assert!(
            wait(connection.objects())
                .unwrap()
                .schema("public")
                .is_some()
        );
        assert!(
            wait(connection.databases())
                .unwrap()
                .iter()
                .any(|d| &**d == "postgres")
        );

        let ran = wait(connection.run("SELECT g FROM generate_series(1, 5000) g", 200)).unwrap();
        let Outcome::Rows(open) = ran else {
            panic!("rows")
        };
        assert_eq!(open.first.rows(), 200);
        let page = wait(connection.fetch(4990, 100, 1)).unwrap();
        assert_eq!(page.rows(), 10);
        assert_eq!(
            page.cell(0, 0),
            Some(Cell::Text {
                text: "4991",
                cut: false
            })
        );
        wait(connection.close_rows()).unwrap();

        let started = Instant::now();
        let sleeping = connection.run("SELECT pg_sleep(30)", 1);
        let waiting = std::thread::spawn(move || wait(sleeping));
        std::thread::sleep(Duration::from_millis(300));
        wait(connection.cancel(&io)).unwrap().unwrap();
        let error = waiting.join().unwrap().unwrap_err();
        assert!(error.cancelled(), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));

        table_by_key(&connection);

        drop(connection);
        let quitting = Instant::now();
        io.stop(super::super::io::QUIT_GRACE);
        assert!(quitting.elapsed() < Duration::from_secs(1));
    }

    /// A table's Data, by key, through the connection's queue.
    fn table_by_key(connection: &Connection) {
        wait(connection.run(
            "DROP TABLE IF EXISTS sqz_app_keys; \
             CREATE TABLE sqz_app_keys AS SELECT g AS id, g * 2 AS n FROM generate_series(1, 600) g; \
             ALTER TABLE sqz_app_keys ADD PRIMARY KEY (id)",
            10,
        ))
        .unwrap();
        let read = wait(connection.table("public", "sqz_app_keys"))
            .unwrap()
            .unwrap();
        let source = std::sync::Arc::new(read.source().unwrap());
        let rows = wait(connection.open_table_rows(&source, 256)).unwrap();
        assert_eq!(&*rows.key_at, [0]);
        let after = sequelizer_pg::keyset::last_key(&rows.first, &rows.key_at);
        let page = wait(connection.table_page(
            &source,
            super::PageAt {
                after,
                skip: 256,
                start: 512,
                count: 256,
                columns: 2,
            },
        ))
        .unwrap();
        assert_eq!(page.rows(), 88);
        assert_eq!(
            page.cell(0, 0),
            Some(Cell::Text {
                text: "513",
                cut: false
            })
        );
        assert_eq!(wait(connection.count_table(&source)).unwrap(), 600);
        wait(connection.run("DROP TABLE sqz_app_keys", 10)).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{Route, SshKey};
    use sequelizer_pg::Tls;

    use sequelizer_engine::ConnectProblem;
    use sequelizer_engine::Step;

    use super::{Connection, Credentials, Password, Target, Way, read_passphrase};

    fn target(route: Option<Route>) -> Target {
        Target {
            server: sequelizer_engine::Engine::Postgres,
            host: "db".into(),
            port: 5432,
            user: "me".into(),
            database: "app".into(),
            tls: Tls::VerifyFull,
            way: route.map(Way::Bastion),
            helpers: None,
            trusted_hosts: Box::default(),
            tls_files: super::TlsCopies::default(),
            lake: None,
            keys: None,
            file: None,
            login: None,
        }
    }

    fn read(target: &Target, passphrase: Password) -> Option<Box<str>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime
            .block_on(read_passphrase(target, passphrase))
            .unwrap()
            .0
    }

    /// A login has only so many tries before it is locked: saying where a
    /// connection stopped never costs it a second one.
    #[test]
    fn a_connection_that_stops_says_where_after_one_sign_in() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (came, comers) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                came.send(()).unwrap();
                let mut said = [0; 512];
                assert!(stream.read(&mut said).unwrap() > 0);
                // A password, please; then no.
                stream.write_all(b"R\0\0\0\x08\0\0\0\x03").unwrap();
                assert!(stream.read(&mut said).unwrap() > 0);
                let no = b"SFATAL\0C28P01\0Mpassword authentication failed\0\0";
                let length = u32::try_from(no.len() + 4).unwrap().to_be_bytes();
                stream.write_all(&[b"E", &length[..], no].concat()).unwrap();
            }
        });
        let target = Target {
            host: "127.0.0.1".into(),
            port,
            tls: Tls::Off,
            ..target(None)
        };
        let credentials = Credentials {
            password: Password::Given("wrong".into()),
            passphrase: Password::None,
            key_file: Password::None,
            tls_key: Password::None,
            storage: Password::None,
        };
        let io = crate::io::Io::start().unwrap();
        let opening = Connection::open_saying(&io, target, credentials);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let stopped = runtime.block_on(opening).err().unwrap();
        assert_eq!(
            stopped.error.connect_problem(),
            ConnectProblem::PasswordRefused
        );
        let last = stopped.steps.last().unwrap();
        assert_eq!(last.step, Step::SignIn);
        assert!(last.error.is_some());
        assert_eq!(comers.try_iter().count(), 1);
    }

    /// The Keychain may ask the person, so a passphrase is read only when a
    /// key file, or the bastion's password, signs in. A given passphrase stands in for the Keychain:
    /// it comes back only when it was read.
    #[test]
    fn a_passphrase_is_read_only_for_a_key_file_or_a_password() {
        let given = || Password::Given("sqz passphrase".into());
        let agent = Route::new("bastion", "me");
        let file = Route::new("bastion", "me").with_key(SshKey::File("~/.ssh/id".into()));
        assert_eq!(read(&target(None), given()), None);
        assert_eq!(read(&target(Some(agent)), given()), None);
        assert_eq!(
            read(&target(Some(file)), given()).as_deref(),
            Some("sqz passphrase")
        );
        for key in [SshKey::Kept("id_ed25519".into()), SshKey::Password] {
            let route = Route::new("bastion", "me").with_key(key);
            assert_eq!(
                read(&target(Some(route)), given()).as_deref(),
                Some("sqz passphrase")
            );
        }
    }

    /// A key copied in, and a client certificate's key, are read only when
    /// the connection uses them; each is kept only when it was typed or
    /// chosen to be.
    #[test]
    fn an_edit_forgets_the_secrets_it_no_longer_reads() {
        use crate::db::{
            account_for, key_file_account_for, passphrase_account_for, retired_accounts_for,
            tls_key_account_for, unused_accounts,
        };
        use sequelizer_engine::{AiAccess, Engine, Route, SshKey, TlsMode};
        use sequelizer_store::{Environment, Group, PasswordFrom, SavedConnection};
        let route = |key: SshKey| Some(Route::new("bastion", "me").with_key(key));
        let saved = |password: PasswordFrom, route: Option<Route>| SavedConnection {
            id: 7,
            name: "orders".into(),
            engine: Engine::Postgres,
            host: "db".into(),
            port: 5432,
            database: "orders".into(),
            user: "me".into(),
            tls: TlsMode::Verify,
            environment: Environment::starting("staging").unwrap(),
            ai_access: AiAccess::Read,
            way: route.map(Way::Bastion),
            server_version: None,
            last_used_at: None,
            group: Group {
                id: 1,
                name: "orders".into(),
            },
            replica: false,
            apart: None,
            password,
            lake: None,
            keys: None,
            file: None,
        };
        // A second login's password, which older builds kept, always goes.
        let [ai, admin] = retired_accounts_for(7);
        assert_eq!((&*ai, &*admin), ("connection-7-ai", "admin-login-7"));
        let and_retired = |accounts: &[Box<str>]| {
            accounts
                .iter()
                .cloned()
                // It is no lake: a key to one's files goes too.
                .chain([super::storage_account_for(7)])
                .chain(retired_accounts_for(7))
                .collect::<Vec<_>>()
        };
        // Everything in use: nothing else to forget.
        let kept = saved(PasswordFrom::System, route(SshKey::Kept("id".into())));
        assert_eq!(unused_accounts(&kept, true), and_retired(&[]));
        // The client certificate removed: its key goes.
        assert_eq!(
            unused_accounts(&kept, false),
            and_retired(&[tls_key_account_for(7)])
        );
        // Asked each time, and the tunnel off: the password, the key and
        // its passphrase go.
        assert_eq!(
            unused_accounts(&saved(PasswordFrom::Ask, None), true),
            and_retired(&[
                account_for(7),
                passphrase_account_for(7),
                key_file_account_for(7)
            ])
        );
        // A cloud vouches for the login: no password is kept any more.
        let google = PasswordFrom::Cloud(sequelizer_engine::cloud::CloudLogin::Google);
        let unused = unused_accounts(&saved(google, None), true);
        assert!(unused.contains(&account_for(7)));
        // A key file read from disk keeps its passphrase, not a copy.
        assert_eq!(
            unused_accounts(
                &saved(PasswordFrom::System, route(SshKey::File("k".into()))),
                true
            ),
            and_retired(&[key_file_account_for(7)])
        );
    }

    #[test]
    fn a_copied_key_and_a_client_key_are_read_only_when_used() {
        use super::{Credentials, Read, TlsCopies};
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let credentials = || Credentials {
            password: Password::None,
            passphrase: Password::None,
            key_file: Password::Given("ssh key".into()),
            tls_key: Password::Remember {
                account: "connection-7-tls-key".into(),
                password: "client key".into(),
            },
            storage: Password::None,
        };
        let plain = runtime
            .block_on(Read::of(&target(None), credentials()))
            .unwrap();
        assert_eq!(plain.key_file, None);
        assert_eq!(plain.tls_key, None);
        assert!(plain.tls.is_none());
        assert_eq!(plain.remember, []);

        let kept = Route::new("bastion", "me").with_key(SshKey::Kept("id_ed25519".into()));
        let with_both = Target {
            tls_files: TlsCopies {
                saved: None,
                ca: None,
                client_cert: Some(std::sync::Arc::from(b"cert".as_slice())),
            },
            ..target(Some(kept))
        };
        let read = runtime
            .block_on(Read::of(&with_both, credentials()))
            .unwrap();
        assert_eq!(read.key_file.as_deref(), Some("ssh key"));
        assert_eq!(read.tls_key.as_deref(), Some("client key"));
        let client = read.tls.and_then(|files| files.client).unwrap();
        assert_eq!(&*client.key, b"client key");
        // Only the one marked to remember is kept once accepted.
        assert_eq!(
            read.remember,
            [("connection-7-tls-key".into(), "client key".into())]
        );
    }
}
