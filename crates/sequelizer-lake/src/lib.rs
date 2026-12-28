//! `DuckDB` for Sequelizer: a `DuckLake`, or a plain `DuckDB` file.
//!
//! A lake is not a server: a SQL database (its catalog) lists the tables,
//! their files and every snapshot, and the rows are Parquet files on this
//! computer or in an object store. `DuckDB`, linked in with all it needs
//! (`scripts/duckdb.sh`), reads and writes both; nothing is downloaded
//! while the app runs, and nothing of `DuckDB`'s own is kept on disk.
//!
//! A plain file ([`Lake::open_file`]) goes through the same code; what it
//! has that a lake doesn't is in `file.rs`.
//!
//! A [`Lake`] holds two connections to one `DuckDB`: the person's, with
//! their transaction and their open rows, and one for what Sequelizer
//! reads itself, so a refresh never disturbs either. Everything here
//! blocks: each lake is used from a thread of its own.
//!
//! A `DuckDB` file, a lake's catalog or not, is open in one `DuckDB` at a time in
//! the whole program (`shared.rs`): the lock on the file keeps other
//! programs out, but not a second one in this program, and two would
//! write over each other.

use std::cell::Cell as StdCell;
use std::sync::Arc;

use duckdb::InterruptHandle;
use sequelizer_engine::{Capabilities, ConnectProblem, Engine, Transaction, Version};

use address::is_far;

mod address;
mod ai;
mod catalog;
pub mod drafted;
mod error;
mod file;
pub mod history;
pub mod import;
pub mod listed;
mod plan;
mod rows;
mod shared;
mod sql;
pub mod table;
mod whole;

pub use address::{Address, Catalog, Keys, Pasted, PastedCatalog, Storage, Store, read_address};
pub use ai::{AiLake, Reading};
pub use catalog::Mention;
pub use error::{Error, Failure, Result};
pub use rows::{OpenRows, Ran};
pub use sql::{literal, name, plain_name, plain_table};
pub use whole::WholeRows;

/// An open lake.
pub struct Lake {
    /// The person's: their statements, transaction and open rows.
    person: duckdb::Connection,
    /// Sequelizer's own reads.
    side: duckdb::Connection,
    /// What the session calls the lake.
    alias: Box<str>,
    holds: Holds,
    /// The lake's format, or for a file `DuckDB`'s own version.
    version: Version,
    transaction: StdCell<Transaction>,
    /// It is in a store, where a `DuckDB` file is only read.
    is_only_read: bool,
    /// For a `DuckDB` file, or a lake listed in one: the one `DuckDB` this
    /// program has that file open in, kept while any lake uses it.
    #[expect(dead_code, reason = "held, so the file stays open in this one DuckDB")]
    shared: Option<Arc<shared::Instance>>,
}

/// What is open.
#[derive(Debug)]
enum Holds {
    Lake {
        /// The catalog's own tables, as a prefix:
        /// `"__ducklake_metadata_x"."public"`.
        meta: Box<str>,
        /// Where the catalog is.
        listed: listed::Listed,
    },
    /// A plain `DuckDB` file, at this path.
    File(Box<str>),
}

impl std::fmt::Debug for Lake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lake")
            .field("alias", &self.alias)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Stops what a lake is running, from any thread.
#[derive(Clone)]
pub struct Canceller(Box<[Arc<InterruptHandle>]>);

impl std::fmt::Debug for Canceller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Canceller")
    }
}

impl Canceller {
    pub fn cancel(&self) {
        for one in &self.0 {
            one.interrupt();
        }
    }
}

/// How a lake is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Opening<'a> {
    /// Nothing in the lake can be changed.
    pub read_only: bool,
    /// A new lake is made where there is none, its files kept in this
    /// folder or bucket. Where there is one, it must be where it keeps
    /// them already.
    pub make: Option<&'a str>,
}

/// What every session starts with. Nothing is fetched, kept or guessed:
/// extensions are inside already, secrets last as long as the session, and
/// a query too large for its share of memory spills to a file.
fn settings() -> Result<duckdb::Config> {
    let spill = std::env::temp_dir().join("sequelizer-lake");
    Ok(duckdb::Config::default()
        .enable_autoload_extension(false)?
        .with("autoinstall_known_extensions", "false")?
        .with("allow_community_extensions", "false")?
        .with("allow_persistent_secrets", "false")?
        .with("errors_as_json", "true")?
        // The first crashes on `ORDER BY … LIMIT` over a PostgreSQL
        // catalog's own tables (2.0.1); the second answers `max(email)`
        // from kept figures, in a plan that doesn't say it read `email`,
        // which the AI's guard must see.
        .with(
            "disabled_optimizers",
            "remote_pushdown,statistics_propagation",
        )?
        .with("max_memory", "4GB")?
        .with("temp_directory", spill.to_string_lossy())?
        .custom_user_agent("sequelizer")?)
}

impl Lake {
    /// Opens the lake at `address`.
    pub fn open(address: &Address<'_>, opening: Opening<'_>) -> Result<Self> {
        if opening.make.is_none() {
            address.catalog.must_exist()?;
        }
        let alias = address::alias(address.catalog.lake_name());
        let far = matches!(address.catalog, Catalog::DuckDb { path } if is_far(path));
        let opening = Opening {
            read_only: opening.read_only || far,
            ..opening
        };
        let shared = match address.catalog {
            Catalog::DuckDb { path } if !opening.read_only => {
                Some(shared::instance(path, shared::What::Catalog, || {
                    attached(address, &alias, opening)
                })?)
            }
            _ => None,
        };
        let person = match &shared {
            Some(shared) => shared.connection()?,
            None => attached(address, &alias, opening)?,
        };
        person.execute_batch(&format!("USE {}", name(&alias)))?;
        let side = person.try_clone()?;
        side.execute_batch(&format!("USE {}", name(&alias)))?;
        let version = format_of(&side, &alias)?;
        let holds = Holds::Lake {
            meta: address.catalog.own_tables(&alias).into(),
            listed: address.catalog.listed(&alias),
        };
        let made = Self::made((person, side), &alias, holds, version, shared);
        Ok(Self {
            is_only_read: opening.read_only,
            ..made
        })
    }

    fn made(
        (person, side): (duckdb::Connection, duckdb::Connection),
        alias: &str,
        holds: Holds,
        version: Version,
        shared: Option<Arc<shared::Instance>>,
    ) -> Self {
        Self {
            person,
            side,
            alias: alias.into(),
            holds,
            version,
            transaction: StdCell::new(Transaction::Idle),
            is_only_read: false,
            shared,
        }
    }

    /// Signs in to the store its files are in again, with `keys`: those it
    /// had are about to run out.
    pub fn renew(&self, keys: &Keys<'_>) -> Result<()> {
        sign_in(&self.side, &keys.sign_in())
    }

    /// A lake, not a plain `DuckDB` file.
    const fn is_lake(&self) -> bool {
        matches!(self.holds, Holds::Lake { .. })
    }

    /// The catalog's own tables, which only a lake has.
    fn meta(&self) -> Result<&str> {
        match &self.holds {
            Holds::Lake { meta, .. } => Ok(meta),
            Holds::File(_) => Err(Error::Unexpected("only a lake has this".into())),
        }
    }

    /// Reads a little of the newest file, or looks for any where the lake
    /// has none yet: opening a lake only reads its catalog, and keys that
    /// don't work would be found out at the first query.
    pub fn reach_files(&self) -> Result<()> {
        let meta = self.meta()?;
        let newest = self.read(
            &format!(
                "SELECT s.schema_name, t.table_name FROM {meta}.ducklake_data_file f \
                 JOIN {meta}.ducklake_table t USING (table_id) \
                 JOIN {meta}.ducklake_schema s ON s.schema_id = t.schema_id \
                 WHERE f.end_snapshot IS NULL AND t.end_snapshot IS NULL \
                   AND s.end_snapshot IS NULL \
                 ORDER BY f.data_file_id DESC LIMIT 1"
            ),
            2,
        )?;
        let sql = if let Some(row) = newest.first() {
            format!(
                "SELECT rowid FROM {}.{} LIMIT 1",
                name(catalog::text(row, 0)),
                name(catalog::text(row, 1))
            )
        } else {
            let kept = self.data_path()?;
            format!(
                "SELECT file FROM glob({}) LIMIT 1",
                literal(&format!("{kept}*"))
            )
        };
        self.read(&sql, 1)
            .map(drop)
            .map_err(|error| Error::Files(Box::new(error)))
    }

    /// Where the lake keeps its files.
    pub fn data_path(&self) -> Result<Box<str>> {
        let sql = format!(
            "SELECT value FROM {}.ducklake_metadata WHERE key = 'data_path'",
            self.meta()?
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .map_or_default(|row| catalog::text(row, 0).into()))
    }

    /// What the person's session calls the lake: `shop` in
    /// `shop.sales.orders`.
    #[must_use]
    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// The version of the lake's format.
    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        self.engine().capabilities(self.version)
    }

    #[must_use]
    pub const fn engine(&self) -> Engine {
        if self.is_lake() {
            Engine::DuckLake
        } else {
            Engine::DuckDb
        }
    }

    /// Stops what runs: the person's statement, or a read beside it (a
    /// question's, a tile's).
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        Canceller([self.person.interrupt_handle(), self.side.interrupt_handle()].into())
    }

    /// The person's transaction as of their last statement.
    #[must_use]
    pub fn transaction(&self) -> Transaction {
        self.transaction.get()
    }

    /// Keeps up with the transaction, which `DuckDB` doesn't report.
    fn note_transaction(&self, word: &str, ran: &Result<Ran<'_>>) {
        let now = self.transaction.get();
        let next = match (ran, word) {
            (Ok(_), "BEGIN" | "START") => Transaction::Open,
            // A commit that fails (someone else changed the same rows)
            // leaves nothing to end.
            (Ok(_), "ROLLBACK" | "ABORT") | (_, "COMMIT" | "END") => Transaction::Idle,
            (Err(_), _) if now.is_open() && self.is_aborted() => Transaction::Failed,
            _ => now,
        };
        self.transaction.set(next);
    }

    /// Whether the person's transaction can only be rolled back.
    fn is_aborted(&self) -> bool {
        self.person
            .execute_batch("SELECT 1")
            .is_err_and(|error| Error::from(error).aborted())
    }
}

/// Runs a statement that has secrets in it.
fn sign_in(connection: &duckdb::Connection, statement: &str) -> Result<()> {
    connection.execute_batch(statement).map_err(|error| {
        // Its own words may quote the statement, secret and all.
        Error::Unexpected(
            match Error::from(error).failure() {
                Some(failure) if !failure.kind.is_empty() => {
                    format!("DuckDB would not take these details ({})", failure.kind)
                }
                _ => "DuckDB would not take these details".to_owned(),
            }
            .into(),
        )
    })
}

/// A new `DuckDB` with the lake attached as `alias`.
fn attached(
    address: &Address<'_>,
    alias: &str,
    opening: Opening<'_>,
) -> Result<duckdb::Connection> {
    let connection = duckdb::Connection::open_in_memory_with_flags(settings()?)?;
    let secrets = [
        address.catalog.secret(),
        match &address.storage {
            Storage::Plain => None,
            Storage::Keys(keys) => Some(keys.sign_in()),
        },
    ];
    for secret in secrets.into_iter().flatten() {
        sign_in(&connection, &secret)?;
    }
    if let Err(error) = connection.execute_batch(&address.catalog.attach(alias, opening)) {
        let error = Error::from(error);
        // Where it can't be looked for, what was said stands.
        let elsewhere = (error.connect_problem() == ConnectProblem::NoLake)
            .then(|| in_another_schema(&address.catalog, &connection))
            .flatten();
        return Err(elsewhere.unwrap_or(error));
    }
    Ok(connection)
}

/// Where the catalog's PostgreSQL does have a lake, when the schema looked
/// in has none: asked once, only after that failed.
fn in_another_schema(catalog: &Catalog<'_>, connection: &duckdb::Connection) -> Option<Error> {
    const LAKES: &str = "SELECT n.nspname::text FROM pg_catalog.pg_class c \
         JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.relname = 'ducklake_metadata' AND c.relkind = 'r' \
         AND pg_catalog.has_schema_privilege(n.oid, 'USAGE') ORDER BY 1 LIMIT 20";
    let Catalog::Postgres { schema, .. } = catalog else {
        return None;
    };
    connection.execute_batch(&catalog.look()?).ok()?;
    let sql = format!(
        "SELECT * FROM postgres_query({}, {})",
        literal(address::LOOKED),
        literal(LAKES)
    );
    let mut asked = connection.prepare(&sql).ok()?;
    let found: Box<[Box<str>]> = asked
        .query_map([], |row| row.get::<_, String>(0))
        .ok()?
        .filter_map(|name| name.ok().map(Into::into))
        .collect();
    (!found.is_empty()).then(|| Error::InAnotherSchema {
        looked_in: schema.unwrap_or("public").into(),
        found,
    })
}

/// The lake's format, which it says itself.
fn format_of(side: &duckdb::Connection, alias: &str) -> Result<Version> {
    let version: String = side.query_row(
        &format!(
            "SELECT value FROM {}.options() WHERE option_name = 'version'",
            name(alias)
        ),
        [],
        |row| row.get(0),
    )?;
    Ok(version_of(&version))
}

/// `1.1`, or `1.1-dev1`.
fn version_of(text: &str) -> Version {
    let mut parts = text
        .split(|c: char| !c.is_ascii_digit())
        .map(|part| part.parse().unwrap_or(0));
    Version::new(parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}
