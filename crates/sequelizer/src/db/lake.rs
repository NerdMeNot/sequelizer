//! What only a lake has: where its catalog and files are, with the secrets
//! they need, and what is asked of it alone. Everything it answers as any
//! database does is in `inside.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use sequelizer_engine::lake::{LakeCatalog, LakePlace};
use sequelizer_lake::history::{Files, Snapshot, Upkeep};
use sequelizer_lake::listed::CatalogNow;
use sequelizer_lake::{Address, Catalog, Keys, Lake, Opening, Storage};
use sequelizer_pg::trouble_sql;
use tokio::sync::oneshot;

use super::{Error, Read, Target, Tls, tell};

/// What opening a lake needs besides what any connection has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LakeTarget {
    pub place: LakePlace,
    /// Read a little of its files too before saying it opened: keys that
    /// don't work are found out now, not at the first query.
    pub reach_files: bool,
    /// Make a new lake where there is none, its files kept here.
    pub make: Option<Box<str>>,
}

impl From<&LakePlace> for LakeTarget {
    /// A saved lake's: it was reached before it was saved.
    fn from(place: &LakePlace) -> Self {
        Self {
            // The target travels to the lake's thread on its own.
            place: place.clone(),
            reach_files: false,
            make: None,
        }
    }
}

/// The account a saved lake's storage key lives under.
pub fn storage_account_for(id: i64) -> Box<str> {
    format!("connection-{id}-storage").into()
}

/// What only a lake is asked.
pub(super) enum LakeRequest {
    /// The newest snapshots before `before`, of the lake or one table.
    Snapshots {
        table: Option<(Box<str>, Box<str>)>,
        before: Option<u64>,
        count: u32,
        reply: oneshot::Sender<Result<Vec<Snapshot>, Error>>,
    },
    Files {
        schema: Box<str>,
        table: Box<str>,
        reply: oneshot::Sender<Result<Files, Error>>,
    },
    Upkeep {
        reply: oneshot::Sender<Result<Upkeep, Error>>,
    },
    CatalogNow {
        reply: oneshot::Sender<Result<CatalogNow, Error>>,
    },
}

impl LakeRequest {
    /// Answers for a database that isn't a lake.
    pub(super) fn refuse(self) {
        const WORDS: &str = "only a lake keeps this";
        // Whoever asked may have gone.
        match self {
            Self::Snapshots { reply, .. } => reply.send(Err(Error::here(WORDS))).ok(),
            Self::Files { reply, .. } => reply.send(Err(Error::here(WORDS))).ok(),
            Self::Upkeep { reply } => reply.send(Err(Error::here(WORDS))).ok(),
            Self::CatalogNow { reply } => reply.send(Err(Error::here(WORDS))).ok(),
        };
    }
}

/// The CA certificate a person chose, as a file for as long as it is used:
/// libpq reads it from one. It is no secret.
struct CaFile(PathBuf);

impl CaFile {
    fn new(pem: &[u8]) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = format!("sequelizer-ca-{}-{next}.pem", std::process::id());
        let path = std::env::temp_dir().join(file);
        std::fs::write(&path, pem)?;
        Ok(Self(path))
    }
}

impl Drop for CaFile {
    fn drop(&mut self) {
        // Left behind, it is in the folder for temporary files.
        std::fs::remove_file(&self.0).ok();
    }
}

/// The certificates macOS trusts, as a file: libpq can't ask the system.
const SYSTEM_ROOTS: &str = "/etc/ssl/cert.pem";

/// Calls `open` with `target`'s address, its secrets in their places.
pub(crate) fn at<T>(
    target: &Target,
    lake: &LakeTarget,
    read: &Read,
    open: impl FnOnce(&Address<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let own_ca = match &target.tls_files.ca {
        Some(pem) => Some(CaFile::new(pem).map_err(Error::here)?),
        None => None,
    };
    let ca_file = own_ca
        .as_ref()
        .map_or_else(|| SYSTEM_ROOTS.into(), |file| file.0.to_string_lossy());
    let catalog = match &lake.place.catalog {
        LakeCatalog::Postgres { schema } => Catalog::Postgres {
            host: &target.host,
            port: target.port,
            user: &target.user,
            password: read.password.as_deref(),
            database: &target.database,
            ssl_mode: match target.tls {
                Tls::Off => "disable",
                Tls::Require => "require",
                Tls::VerifyFull => "verify-full",
            },
            ca_file: (target.tls == Tls::VerifyFull).then_some(&*ca_file),
            schema: schema.as_deref(),
        },
        LakeCatalog::DuckDb { path } => Catalog::DuckDb { path },
        LakeCatalog::Sqlite { path } => Catalog::Sqlite { path },
    };
    let storage = match &lake.place.keys {
        Some(keys) => Storage::Keys(Keys {
            kind: keys.store,
            id: &keys.id,
            secret: read.storage.as_deref().unwrap_or_default(),
            session: None,
            region: keys.region.as_deref(),
            endpoint: keys.endpoint.as_deref(),
        }),
        None => Storage::Plain,
    };
    open(&Address { catalog, storage })
}

/// Opens what `target` says: a file, or a lake, its files reached where it
/// asks for that.
pub(super) fn opened_at(target: &Target, read: &Read) -> Result<Lake, Error> {
    if let Some(file) = &target.file {
        return Ok(Lake::open_file(&file.path, file.make)?);
    }
    let lake = target.lake.as_ref().ok_or_else(super::gone)?;
    let opening = Opening {
        read_only: false,
        make: lake.make.as_deref(),
    };
    at(target, lake, read, |address| {
        let open = Lake::open(address, opening)?;
        if lake.reach_files {
            open.reach_files()?;
        }
        Ok(open)
    })
}

pub(super) fn answer(lake: &Lake, request: LakeRequest) {
    match request {
        LakeRequest::Snapshots {
            table,
            before,
            count,
            reply,
        } => {
            let of = table.as_ref().map(|(schema, table)| (&**schema, &**table));
            tell(reply, lake.snapshots(of, before, count));
        }
        LakeRequest::Files {
            schema,
            table,
            reply,
        } => {
            tell(reply, lake.files(&schema, &table));
        }
        LakeRequest::Upkeep { reply } => {
            tell(reply, lake.upkeep());
        }
        LakeRequest::CatalogNow { reply } => {
            tell(reply, lake.catalog_now(&trouble_sql(super::WAITED)));
        }
    }
}

#[cfg(test)]
mod tests {
    //! What the assistant asks of any database, asked of a lake.

    use sequelizer_context::ask::overview;
    use sequelizer_context::atlas::{Probe, Seen};
    use sequelizer_context::{Column, Name, Table};
    use sequelizer_engine::Dialect;
    use sequelizer_engine::result::Cell;
    use sequelizer_pg::atlas::{probe_sql, seen};
    use sequelizer_pg::{table_overview, values};

    use super::*;

    /// A lake of its own in a new folder, removed after.
    struct Made(PathBuf, Lake);

    impl Drop for Made {
        fn drop(&mut self) {
            // Left behind, it is in the temporary folder.
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// `for_what` keeps tests run together apart.
    fn orders(for_what: &str) -> Made {
        let name = format!("sqz-app-lake-{}-{for_what}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("shop.ducklake").to_string_lossy().into_owned();
        let files = format!("{}/files/", folder.display());
        let lake = Lake::open(
            &Address {
                catalog: Catalog::DuckDb { path: &path },
                storage: Storage::Plain,
            },
            Opening {
                make: Some(&files),
                ..Opening::default()
            },
        )
        .unwrap();
        lake.run(
            "CREATE TABLE orders AS SELECT i AS id, i % 4 AS status, i / 2 AS total, \
             TIMESTAMP '2026-01-31' + INTERVAL (i) MINUTE AS placed_at FROM range(60000) t(i)",
        )
        .unwrap();
        Made(folder, lake)
    }

    type Rows = Vec<Vec<Option<Box<str>>>>;

    fn rows(lake: &Lake, sql: &str) -> Rows {
        let (columns, page) = lake
            .read_only_rows(sql, 100)
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
        (0..page.rows())
            .map(|row| {
                (0..columns.len())
                    .map(|column| match page.cell(row, column)? {
                        Cell::Null => None,
                        Cell::Text { text, .. } => Some(text.into()),
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_checks_of_what_is_known_read_on_a_lake() {
        let made = orders("checks");
        let table = Name::new("main", "orders");
        let look = |probe: &Probe| {
            let sql = probe_sql(&table, probe, Dialect::DuckDb);
            seen(probe, &rows(&made.1, &sql)).unwrap()
        };
        assert!(matches!(
            look(&Probe::Range { column: "total".into() }),
            Seen::Range { rows: 10_000, fractional, .. } if fractional > 0
        ));
        let left_out = |sample| Probe::LeftOut {
            column: "status".into(),
            values: vec!["3".into()],
            leaves_out: true,
            sample,
        };
        assert_eq!(
            look(&left_out(None)),
            Seen::LeftOut {
                rows: 60_000,
                dropped: 15_000
            }
        );
        // A share of the rows, never that many rows.
        assert!(matches!(
            look(&left_out(Some(50))),
            Seen::LeftOut { rows, .. } if (5_000..60_000).contains(&rows)
        ));
        assert!(matches!(
            look(&Probe::Repeats {
                columns: vec!["status".into()]
            }),
            Seen::Repeats {
                rows: 60_000,
                distinct: 4
            }
        ));
        let at = |column| ("main", "orders", column);
        let one = |sql: &str| rows(&made.1, sql).remove(0);
        assert_eq!(
            one(&values::value_probe(at("status"), "3", Dialect::DuckDb)).len(),
            1
        );
        assert_eq!(
            one(&values::spelled_probe(
                at("status"),
                &["3"],
                Dialect::DuckDb
            ))[0]
                .as_deref(),
            Some("3")
        );
        assert_eq!(
            rows(
                &made.1,
                &values::held_probe(at("status"), 2, Dialect::DuckDb)
            )
            .len(),
            2
        );
        let days = ("2026-02-01", "2026-03-01");
        let span = one(&values::span_probe(at("placed_at"), days, Dialect::DuckDb));
        assert_eq!(span[0].as_deref(), Some("2026-01-31"));
        // As `nothing.rs` reads it: a lake writes true in full.
        assert!(matches!(span[2].as_deref(), Some("true" | "false")));
    }

    #[test]
    fn a_tables_overview_reads_on_a_lake() {
        let made = orders("overview");
        let columns = [
            ("id", "BIGINT"),
            ("status", "BIGINT"),
            ("placed_at", "TIMESTAMP"),
        ];
        let table = Table {
            row_estimate: Some(60_000),
            ..Table::new(
                Name::new("main", "orders"),
                columns.map(|(name, kind)| Column::new(name, kind)).into(),
            )
        };
        let plan = overview::plan(&table, None);
        let counts = rows(&made.1, &table_overview::counts(&plan, Dialect::DuckDb));
        assert_eq!(counts[0][0].as_deref(), Some("60000"));
        let sql = table_overview::months(&plan, Dialect::DuckDb).expect("a time");
        let months = rows(&made.1, &sql);
        assert_eq!(months.last().unwrap()[0].as_deref(), Some("2026-01"));
        for (_, sql) in table_overview::groups(&plan, Dialect::DuckDb) {
            let first = rows(&made.1, &sql).into_iter().next();
            assert!(first.is_some(), "{sql}");
        }
    }
}
