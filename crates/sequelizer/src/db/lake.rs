//! A lake, or a `DuckDB` file, behind the same requests as a server.
//!
//! `DuckDB` blocks, and what is open belongs to one thread, so each has a
//! thread of its own that takes the connection's requests in order. A
//! statement's open rows borrow the lake, so while they are open their
//! pages, their count and Sequelizer's own reads are answered around
//! them, and the first request that needs the person's connection to
//! itself closes them.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use sequelizer_engine::drafted::Wrote;
use sequelizer_engine::import::{Imported, Progress};
use sequelizer_engine::lake::{LakeCatalog, LakePlace};
use sequelizer_engine::result::{Limits, Outcome, RowsOpen};
use sequelizer_engine::{AiAccess, Capabilities, Checked, Level, Step, Version};
use sequelizer_lake::drafted::Finish;
use sequelizer_lake::history::{Files, Snapshot, Upkeep};
use sequelizer_lake::listed::CatalogNow;
use sequelizer_lake::{Address, Canceller, Catalog, Keys, Lake, OpenRows, Opening, Ran, Storage};
use sequelizer_pg::trouble_sql;
use tokio::sync::{mpsc, oneshot, watch};

use super::embedded::Session;
use super::{Drafted, Error, ImportPlan, Kept, Read, Request, Target, Tls, tell};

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

/// What a window keeps of a lake that opened.
pub(super) struct Opened {
    /// What its own SQL calls it.
    pub alias: Box<str>,
    pub canceller: Canceller,
    pub capabilities: Capabilities,
    /// Its catalog is on a server.
    pub served: bool,
    pub version: Version,
    /// Never true: there is no socket to end.
    pub ended: watch::Receiver<bool>,
}

/// Opens what `target` says: a file, or a lake, its files reached where it
/// asks for that.
fn opened_at(target: &Target, read: &Read) -> Result<Lake, Error> {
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

/// Opens the lake or file at `target` on a thread of its own, which then answers
/// `queue` until every handle is gone.
pub(super) async fn open(
    target: Target,
    read: Read,
    queue: mpsc::Receiver<Request>,
) -> Result<Opened, Error> {
    let (reply, opened) = oneshot::channel();
    std::thread::Builder::new()
        .name("lake".to_owned())
        .spawn(move || {
            // Outlives the lake: closing it is inside the engine too.
            let session = Session::new();
            let lake = match opened_at(&target, &read) {
                Ok(lake) => lake,
                Err(error) => {
                    // Whoever asked may have cancelled.
                    reply.send(Err(error)).ok();
                    return;
                }
            };
            session.stopped_by(lake.canceller());
            // Held by the thread: dropped with it, it says the lake ended.
            let (_open, ended) = watch::channel(false);
            let told = reply.send(Ok(Opened {
                alias: lake.alias().into(),
                canceller: lake.canceller(),
                capabilities: lake.capabilities(),
                served: lake.is_on_server(),
                version: lake.version(),
                ended,
            }));
            if told.is_ok() {
                serve(&lake, &read.kept(), queue, &session);
            }
        })
        .map_err(Error::here)?;
    opened.await.map_err(|_| super::gone())?
}

/// Opens it and reaches a lake's files, a step at a time, and closes it.
pub(super) fn test(
    target: &Target,
    read: &Read,
    report: &mut dyn FnMut(Checked),
) -> Result<Version, Error> {
    let _session = Session::new();
    let mut take = |step, work: &mut dyn FnMut() -> Result<(), Error>| {
        let started = Instant::now();
        let worked = work();
        report(Checked {
            step,
            level: if worked.is_ok() {
                Level::Ok
            } else {
                Level::Failed
            },
            detail: Box::default(),
            error: worked.as_ref().err().map(|error| error.to_string().into()),
            took: started.elapsed(),
        });
        worked
    };
    // Its files are a step of their own here.
    let mut target = Target::clone(target);
    if let Some(lake) = target.lake.as_mut() {
        Arc::make_mut(lake).reach_files = false;
    }
    let mut opened = None;
    take(Step::Catalog, &mut || {
        opened = Some(opened_at(&target, read)?);
        Ok(())
    })?;
    let opened = opened.ok_or_else(super::gone)?;
    if target.lake.is_some() {
        take(Step::Files, &mut || Ok(opened.reach_files()?))?;
    }
    Ok(opened.version())
}

/// Answers requests until every handle is gone, then closes the lake.
fn serve(lake: &Lake, kept: &Kept, mut queue: mpsc::Receiver<Request>, session: &Session) {
    let mut waiting = None;
    while let Some(request) = waiting.take().or_else(|| session.next(&mut queue)) {
        waiting = match request {
            Request::Run {
                sql,
                first_page,
                reply,
            } => match lake.run(&sql) {
                Ok(Ran::Rows(rows)) => browse(
                    lake,
                    kept,
                    *rows,
                    (first_page, reply),
                    (&mut queue, session),
                ),
                Ok(Ran::Done { rows }) => {
                    reply.send(Ok(Outcome::Done { rows })).ok();
                    None
                }
                Err(error) => {
                    reply.send(Err(error.into())).ok();
                    None
                }
            },
            request => {
                answer(lake, kept, request);
                None
            }
        };
    }
}

/// Answers around open rows until something needs the person's connection
/// to itself; that request is handed back, the rows closed by then.
fn browse(
    lake: &Lake,
    kept: &Kept,
    mut rows: OpenRows<'_>,
    (first_page, reply): (u32, oneshot::Sender<Result<Outcome, Error>>),
    (queue, session): (&mut mpsc::Receiver<Request>, &Session),
) -> Option<Request> {
    let first = match rows.fetch(0, first_page) {
        Ok(first) => first,
        Err(error) => {
            reply.send(Err(error.into())).ok();
            return None;
        }
    };
    let open = RowsOpen {
        columns: rows.columns().into(),
        first,
        len: rows.known_len(),
    };
    reply.send(Ok(Outcome::Rows(open))).ok();
    while let Some(request) = session.next(queue) {
        match request {
            Request::Fetch {
                start,
                count,
                reply,
                ..
            } => {
                tell(reply, rows.fetch(start, count));
            }
            Request::Count { reply } => {
                tell(reply, rows.count());
            }
            Request::Close { reply } => {
                drop(rows);
                reply.send(Ok(())).ok();
                return None;
            }
            Request::Run { .. }
            | Request::ApplyEdits { .. }
            | Request::DraftedWrite { .. }
            | Request::Import { .. } => return Some(request),
            request => {
                // In the person's transaction Sequelizer reads through
                // their connection too, to see what they changed there.
                if matches!(request, Request::Explain { .. }) || lake.transaction().is_open() {
                    rows.pause();
                }
                answer(lake, kept, request);
            }
        }
    }
    None
}

/// What a lake has nothing to say to.
fn not_a_lakes<T>(reply: oneshot::Sender<Result<T, Error>>) {
    reply
        .send(Err(Error::here(
            "a lake has no server of its own to ask this of",
        )))
        .ok();
}

fn no_rows() -> Error {
    Error::here("the result is no longer open: run the query again")
}

/// Answers one request. A reply nobody waits for any more is fine to drop.
fn answer(lake: &Lake, kept: &Kept, request: Request) {
    match request {
        Request::Secret { which, reply } => {
            reply.send(kept.secret(which)).ok();
        }
        Request::Settle { reply } | Request::Close { reply } => {
            reply.send(Ok(())).ok();
        }
        Request::Transaction { reply } => {
            reply.send(Ok(lake.transaction())).ok();
        }
        Request::Fetch { reply, .. } => {
            reply.send(Err(no_rows())).ok();
        }
        Request::Count { reply } => {
            reply.send(Err(no_rows())).ok();
        }
        Request::Explain { sql, how, reply } => {
            tell(reply, lake.explain(&sql, how));
        }
        Request::ReadOnlyRows { sql, count, reply } => {
            reply.send(read_only(lake, &sql, count)).ok();
        }
        Request::ReadWhole { sql, parts, reply } => {
            let read = lake.read_whole(&sql, &mut |part| parts.blocking_send(part.into()).is_ok());
            tell(reply, read);
        }
        Request::ApplyEdits { statements, reply } => {
            tell(reply, lake.apply_edits(&statements));
        }
        Request::DraftedWrite {
            sql,
            access,
            how,
            reply,
        } => {
            reply.send(drafted(lake, &sql, access, how)).ok();
        }
        Request::Import {
            plan,
            file,
            commit,
            progress,
            reply,
        } => {
            reply
                .send(import(lake, &plan, &file, commit, &progress))
                .ok();
        }
        Request::Lake(request) => answer_lake(lake, request),
        request if request.is_statistics() => answer_statistics(lake, request),
        request if request.is_of_rows() => answer_table(lake, request),
        request => answer_catalog(lake, request),
    }
}

fn read_only(lake: &Lake, sql: &str, count: u32) -> Result<super::Rows, Error> {
    Ok(lake.read_only_rows(sql, count)?)
}

fn answer_lake(lake: &Lake, request: LakeRequest) {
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

/// What the lake is made of.
fn answer_catalog(lake: &Lake, request: Request) {
    match request {
        Request::Catalog { reply } => {
            let read = || Ok((lake.fingerprint()?, lake.catalog()?));
            reply.send(read()).ok();
        }
        Request::Fingerprint { reply } => {
            tell(reply, lake.fingerprint());
        }
        Request::Arrival { reply } => {
            tell(reply, lake.arrival());
        }
        Request::Objects { reply } => {
            tell(reply, lake.objects());
        }
        // A lake is one database; others are other connections.
        Request::Databases { reply } => {
            reply.send(Ok(vec![lake.alias().into()])).ok();
        }
        Request::Columns {
            schema,
            name,
            reply,
        } => {
            tell(reply, lake.columns(&schema, &name));
        }
        Request::Table {
            schema,
            name,
            reply,
        } => {
            let read = lake.whole_table(&schema, &name).map_err(Error::from);
            reply
                .send(read.map(|table| table.map(|table| super::Shape::Lake(Box::new(table)))))
                .ok();
        }
        Request::Object {
            schema,
            name,
            kind,
            reply,
        } => {
            tell(reply, lake.object(&schema, &name, kind));
        }
        Request::ViewsMentioning { text, reply } => {
            tell(reply, lake.views_mentioning(&text));
        }
        // DuckDB doesn't say which column a result's came from.
        Request::Origins { reply, .. } => {
            reply.send(Ok(Vec::new())).ok();
        }
        Request::OwnerOf { reply, .. } => not_a_lakes(reply),
        // Its catalog's server's, where it is on one.
        Request::Trouble { reply } => {
            let found = lake.trouble(&trouble_sql(super::WAITED));
            tell(reply, found.map(Option::unwrap_or_default));
        }
        // Answered by `answer`, `answer_table` or `answer_statistics`.
        _ => {}
    }
}

fn answer_statistics(lake: &Lake, request: Request) {
    match request {
        Request::ColumnStats { asked, reply } => {
            tell(reply, lake.column_stats(&asked));
        }
        Request::Profile {
            schema,
            table,
            reply,
        } => {
            tell(reply, lake.profile(&schema, &table));
        }
        // Nobody waits for a table in a lake: readers see a snapshot.
        Request::Held { reply, .. } => {
            reply.send(Ok(None)).ok();
        }
        Request::Now { reply } => not_a_lakes(reply),
        Request::Health { reply } => not_a_lakes(reply),
        Request::Optimise { reply, .. } => not_a_lakes(reply),
        Request::TryIndex { reply, .. } => not_a_lakes(reply),
        Request::CompareRewrite { reply, .. } => not_a_lakes(reply),
        // `answer` sends no other here.
        _ => {}
    }
}

/// A table's rows, read by their ids.
fn answer_table(lake: &Lake, request: Request) {
    match request {
        Request::OpenTableRows {
            table,
            count,
            newest,
            reply,
        } => {
            let rows = lake.table_rows(&table.query(), count, newest);
            tell(reply, rows);
        }
        Request::TablePage { table, at, reply } => {
            let page = lake.table_page(
                &table.query(),
                at.after.as_deref(),
                at.skip,
                at.start,
                at.count,
            );
            tell(reply, page);
        }
        Request::ExportPart {
            table,
            after,
            count,
            columns,
            how,
            reply,
        } => {
            let part = lake.export_part(&table.query(), after.as_deref(), count, &columns, how);
            tell(reply, part);
        }
        Request::CountTable { table, reply } => {
            tell(reply, lake.count_table(&table.query()));
        }
        Request::RowValue {
            table,
            key,
            column,
            reply,
        } => {
            let value = lake.row_value(&table.query(), &key, &column);
            tell(reply, value);
        }
        Request::ReferencedRow {
            schema,
            table,
            columns,
            values,
            reply,
        } => {
            let row = lake.referenced_row(&schema, &table, &columns, &values);
            tell(reply, row);
        }
        Request::PlanRows { table, reply } => {
            tell(reply, lake.plan_rows(&table.query()));
        }
        Request::CommonValues {
            schema,
            table,
            column,
            reply,
        } => {
            let values = lake.common_values(&schema, &table, &column);
            tell(reply, values);
        }
        // `answer` sends no other here.
        _ => {}
    }
}

fn drafted(lake: &Lake, sql: &str, access: AiAccess, how: Drafted) -> Result<Wrote, Error> {
    let finish = match how {
        Drafted::Plan => Finish::PlanOnly,
        Drafted::Try => Finish::Rollback,
        Drafted::Commit(tried) => Finish::Commit(tried),
    };
    Ok(lake.drafted_write(sql, access, Limits::default(), finish)?)
}

/// Runs an import, reading `file` on a thread of its own as the lake
/// takes it (at most two batches ahead).
fn import(
    lake: &Lake,
    plan: &ImportPlan,
    file: &crate::delimited::ImportFile,
    commit: bool,
    progress: &watch::Sender<Progress>,
) -> Result<Imported, Error> {
    let columns: Vec<sequelizer_lake::import::Column<'_>> = plan
        .columns
        .iter()
        .map(|(file, name, type_name)| sequelizer_lake::import::Column {
            file: *file,
            name,
            type_name,
        })
        .collect();
    let key: Vec<&str> = plan.key.iter().map(|column| &**column).collect();
    let borrowed = sequelizer_lake::import::Plan {
        schema: &plan.schema,
        table: &plan.table,
        columns: &columns,
        create: plan.create,
        key: &key,
    };
    let (batches, mut queue) = mpsc::channel(2);
    std::thread::scope(|scope| {
        scope.spawn(move || crate::delimited::send_batches(file, &batches));
        let imported = lake.import(
            &borrowed,
            &mut || queue.blocking_recv(),
            &mut |step| {
                progress.send_replace(step);
                !progress.is_closed()
            },
            commit,
        );
        // The reader stops at its next batch.
        drop(queue);
        Ok(imported?)
    })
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
        assert_eq!(one(&values::value_probe(at("status"), "3")).len(), 1);
        assert_eq!(
            one(&values::spelled_probe(at("status"), &["3"]))[0].as_deref(),
            Some("3")
        );
        assert_eq!(rows(&made.1, &values::held_probe(at("status"), 2)).len(), 2);
        let days = ("2026-02-01", "2026-03-01");
        let span = one(&values::span_probe(at("placed_at"), days));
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
