//! An engine inside this program, a lake or a file, behind the same
//! requests as a server.
//!
//! `DuckDB` and `SQLite` block, and what is open belongs to one thread, so
//! each has a thread of its own that takes the connection's requests in
//! order. A statement's open rows borrow the engine, so while they are open
//! their pages, their count and Sequelizer's own reads are answered around
//! them, and the first request that needs the person's connection to
//! itself closes them.

use std::collections::BTreeMap;
use std::convert::identity;
use std::sync::Arc;
use std::time::Instant;

use sequelizer_context::fits::Stats;
use sequelizer_context::{Catalog, Column, Name};
use sequelizer_engine::arrival::Arrival;
use sequelizer_engine::drafted::{Finish, Wrote};
use sequelizer_engine::edit::{Applied, Statement};
use sequelizer_engine::export::Kind;
use sequelizer_engine::import::{self, Imported, Progress};
use sequelizer_engine::plan::{Explain, Plan};
use sequelizer_engine::profile::Profile;
use sequelizer_engine::result::{Limits, Origin, Outcome, Page, ResultColumn, RowsOpen};
use sequelizer_engine::rows::{
    CommonValues, Export, Fields, Part, RowValue, RowsPlan, TableQuery, TableRows,
};
use sequelizer_engine::trouble::Trouble;
use sequelizer_engine::{
    AiAccess, Capabilities, Checked, Engine, Level, Listing, ObjectDetails, ObjectKind, Step,
    Transaction, Version,
};
use sequelizer_lake::{Keys, Lake};
use sequelizer_mysql::MySql;
use sequelizer_pg::trouble_sql;
use sequelizer_sqlite::Sqlite;
use sequelizer_turso::{Address, Turso};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};

use super::embedded::{Canceller, Session};
use super::lake::{self, LakeRequest, opened_at};
use super::mysql;
use super::storage::SignedIn;
use super::{
    Drafted, Error, ImportPlan, Kept, Mention, Named, Read, Request, Rows, Say, Shape, Target,
    WholeRows, tell,
};

/// A statement that ran: its rows, still open, or what it did.
enum Ran<R> {
    Rows(R),
    Done { rows: Option<u64> },
}

/// Rows that are open, whichever engine holds them.
trait Browsed {
    fn columns(&self) -> &[ResultColumn];
    fn known_len(&self) -> Option<u64>;
    fn fetch(&mut self, start: u64, count: u32) -> Result<Page, Error>;
    fn count(&mut self) -> Result<u64, Error>;
    /// Lets the person's connection be used around them; read again from
    /// where they were by the next page that needs it.
    fn pause(&mut self);
}

/// What each engine inside this program answers. The two drivers have the
/// same methods; the few things only one of them has are said here too.
trait Inside {
    type Rows<'c>: Browsed
    where
        Self: 'c;

    /// What a window keeps of it once it is open.
    fn opened(&self) -> Opened;
    /// What its own SQL calls it.
    fn name(&self) -> &str;
    fn run(&self, sql: &str) -> Result<Ran<Self::Rows<'_>>, Error>;
    fn shape(&self, schema: &str, table: &str) -> Result<Option<Shape>, Error>;
    fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>, Error>;
    fn trouble(&self) -> Result<Trouble, Error>;
    /// What only a lake is asked.
    fn answer_own(&self, request: LakeRequest);
    /// What only a server is asked.
    fn answer_server(&self, request: Request) {
        no_server(self.name(), request);
    }
    /// Signs in again to the store its files are in.
    fn renew(&self, keys: &Keys<'_>) -> Result<(), Error>;

    fn transaction(&self) -> Transaction;
    fn explain(&self, sql: &str, how: Explain) -> Result<Plan, Error>;
    fn read_only_rows(&self, sql: &str, count: u32) -> Result<Rows, Error>;
    fn read_whole(&self, sql: &str, take: &mut dyn FnMut(WholeRows) -> bool) -> Result<u64, Error>;
    fn apply_edits(&self, statements: &[Statement]) -> Result<Applied, Error>;
    fn drafted_write(
        &self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        finish: Finish,
    ) -> Result<Wrote, Error>;
    fn import(
        &self,
        plan: &import::Plan<'_>,
        source: &mut import::Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
        commit: bool,
    ) -> Result<Imported, Error>;
    fn fingerprint(&self) -> Result<Box<str>, Error>;
    fn catalog(&self) -> Result<Catalog, Error>;
    fn arrival(&self) -> Result<Arrival, Error>;
    fn objects(&self) -> Result<Listing, Error>;
    fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>, Error>;
    fn object(
        &self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>, Error>;
    fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>, Error>;
    fn column_stats(&self, asked: &[(Name, Vec<Box<str>>)])
    -> Result<BTreeMap<Name, Stats>, Error>;
    fn profile(&self, schema: &str, table: &str) -> Result<Profile, Error>;
    fn table_rows(
        &self,
        query: &TableQuery<'_>,
        count: u32,
        newest: bool,
    ) -> Result<TableRows, Error>;
    fn table_page(
        &self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        skip: u64,
        start: u64,
        count: u32,
    ) -> Result<Page, Error>;
    fn export_part(
        &self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        count: u32,
        columns: &[(Box<str>, Kind)],
        how: Export,
    ) -> Result<Part, Error>;
    fn count_table(&self, query: &TableQuery<'_>) -> Result<u64, Error>;
    fn row_value(
        &self,
        query: &TableQuery<'_>,
        key: &[Box<str>],
        column: &str,
    ) -> Result<RowValue, Error>;
    fn referenced_row(
        &self,
        schema: &str,
        table: &str,
        columns: &[(Box<str>, Box<str>)],
        values: &[Box<str>],
    ) -> Result<Option<Fields>, Error>;
    fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan, Error>;
    fn common_values(&self, schema: &str, table: &str, column: &str)
    -> Result<CommonValues, Error>;
}

/// The methods the drivers have by the same name.
macro_rules! same_by_name {
    () => {
        fn transaction(&self) -> Transaction {
            Self::transaction(self)
        }

        fn explain(&self, sql: &str, how: Explain) -> Result<Plan, Error> {
            Ok(Self::explain(self, sql, how)?)
        }

        fn read_only_rows(&self, sql: &str, count: u32) -> Result<Rows, Error> {
            Ok(Self::read_only_rows(self, sql, count)?)
        }

        fn read_whole(
            &self,
            sql: &str,
            take: &mut dyn FnMut(WholeRows) -> bool,
        ) -> Result<u64, Error> {
            Ok(Self::read_whole(self, sql, &mut |part| take(part.into()))?)
        }

        fn apply_edits(&self, statements: &[Statement]) -> Result<Applied, Error> {
            Ok(Self::apply_edits(self, statements)?)
        }

        fn drafted_write(
            &self,
            sql: &str,
            access: AiAccess,
            limits: Limits,
            finish: Finish,
        ) -> Result<Wrote, Error> {
            Ok(Self::drafted_write(self, sql, access, limits, finish)?)
        }

        fn import(
            &self,
            plan: &import::Plan<'_>,
            source: &mut import::Source<'_>,
            progress: &mut dyn FnMut(Progress) -> bool,
            commit: bool,
        ) -> Result<Imported, Error> {
            Ok(Self::import(self, plan, source, progress, commit)?)
        }

        fn catalog(&self) -> Result<Catalog, Error> {
            Ok(Self::catalog(self)?)
        }
    };
}

/// The same for what is read of the tables, by whichever part of a driver
/// reads them.
macro_rules! tables_by_name {
    ($held:ty, $of:expr) => {
        fn fingerprint(&self) -> Result<Box<str>, Error> {
            Ok(<$held>::fingerprint($of(self))?)
        }

        fn arrival(&self) -> Result<Arrival, Error> {
            Ok(<$held>::arrival($of(self))?)
        }

        fn objects(&self) -> Result<Listing, Error> {
            Ok(<$held>::objects($of(self))?)
        }

        fn columns(&self, schema: &str, table: &str) -> Result<Vec<Column>, Error> {
            Ok(<$held>::columns($of(self), schema, table)?)
        }

        fn object(
            &self,
            schema: &str,
            name: &str,
            kind: ObjectKind,
        ) -> Result<Option<ObjectDetails>, Error> {
            Ok(<$held>::object($of(self), schema, name, kind)?)
        }

        fn views_mentioning(&self, words: &str) -> Result<Vec<Mention>, Error> {
            Ok(<$held>::views_mentioning($of(self), words)?)
        }

        fn column_stats(
            &self,
            asked: &[(Name, Vec<Box<str>>)],
        ) -> Result<BTreeMap<Name, Stats>, Error> {
            Ok(<$held>::column_stats($of(self), asked)?)
        }

        fn profile(&self, schema: &str, table: &str) -> Result<Profile, Error> {
            Ok(<$held>::profile($of(self), schema, table)?)
        }

        fn table_rows(
            &self,
            query: &TableQuery<'_>,
            count: u32,
            newest: bool,
        ) -> Result<TableRows, Error> {
            Ok(<$held>::table_rows($of(self), query, count, newest)?)
        }

        fn table_page(
            &self,
            query: &TableQuery<'_>,
            after: Option<&[Box<str>]>,
            skip: u64,
            start: u64,
            count: u32,
        ) -> Result<Page, Error> {
            Ok(<$held>::table_page(
                $of(self),
                query,
                after,
                skip,
                start,
                count,
            )?)
        }

        fn export_part(
            &self,
            query: &TableQuery<'_>,
            after: Option<&[Box<str>]>,
            count: u32,
            columns: &[(Box<str>, Kind)],
            how: Export,
        ) -> Result<Part, Error> {
            Ok(<$held>::export_part(
                $of(self),
                query,
                after,
                count,
                columns,
                how,
            )?)
        }

        fn count_table(&self, query: &TableQuery<'_>) -> Result<u64, Error> {
            Ok(<$held>::count_table($of(self), query)?)
        }

        fn row_value(
            &self,
            query: &TableQuery<'_>,
            key: &[Box<str>],
            column: &str,
        ) -> Result<RowValue, Error> {
            Ok(<$held>::row_value($of(self), query, key, column)?)
        }

        fn referenced_row(
            &self,
            schema: &str,
            table: &str,
            columns: &[(Box<str>, Box<str>)],
            values: &[Box<str>],
        ) -> Result<Option<Fields>, Error> {
            Ok(<$held>::referenced_row(
                $of(self),
                schema,
                table,
                columns,
                values,
            )?)
        }

        fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan, Error> {
            Ok(<$held>::plan_rows($of(self), query)?)
        }

        fn common_values(
            &self,
            schema: &str,
            table: &str,
            column: &str,
        ) -> Result<CommonValues, Error> {
            Ok(<$held>::common_values($of(self), schema, table, column)?)
        }
    };
}

macro_rules! browsed {
    ($rows:ty, $pause:expr) => {
        impl Browsed for $rows {
            fn columns(&self) -> &[ResultColumn] {
                Self::columns(self)
            }

            fn known_len(&self) -> Option<u64> {
                Self::known_len(self)
            }

            fn fetch(&mut self, start: u64, count: u32) -> Result<Page, Error> {
                Ok(Self::fetch(self, start, count)?)
            }

            fn count(&mut self) -> Result<u64, Error> {
                Ok(Self::count(self)?)
            }

            fn pause(&mut self) {
                $pause(self);
            }
        }
    };
}

browsed!(
    sequelizer_lake::OpenRows<'_>,
    sequelizer_lake::OpenRows::pause
);
// Between two pages it holds nothing of the connection's.
browsed!(sequelizer_sqlite::OpenRows<'_>, |_| ());
browsed!(sequelizer_turso::Rows<'_>, |_| ());
browsed!(
    sequelizer_mysql::OpenRows<'_>,
    sequelizer_mysql::OpenRows::pause
);

impl Inside for Lake {
    type Rows<'c> = sequelizer_lake::OpenRows<'c>;

    fn opened(&self) -> Opened {
        Opened {
            engine: None,
            alias: self.alias().into(),
            canceller: Canceller::Lake(self.canceller()),
            capabilities: self.capabilities(),
            served: self.is_on_server(),
            token_changes: None,
            ended: None,
            version: self.version(),
        }
    }

    fn name(&self) -> &str {
        self.alias()
    }

    fn run(&self, sql: &str) -> Result<Ran<Self::Rows<'_>>, Error> {
        Ok(match Self::run(self, sql)? {
            sequelizer_lake::Ran::Rows(rows) => Ran::Rows(*rows),
            sequelizer_lake::Ran::Done { rows } => Ran::Done { rows },
        })
    }

    fn shape(&self, schema: &str, table: &str) -> Result<Option<Shape>, Error> {
        let table = self.whole_table(schema, table)?;
        Ok(table.map(|table| Shape::Lake(Box::new(table))))
    }

    /// `DuckDB` doesn't say which column a result's came from.
    fn origins(&self, _: &[Origin]) -> Result<Vec<Named>, Error> {
        Ok(Vec::new())
    }

    /// Its catalog's server's, where it is on one.
    fn trouble(&self) -> Result<Trouble, Error> {
        let found = Self::trouble(self, &trouble_sql(super::WAITED))?;
        Ok(found.unwrap_or_default())
    }

    fn answer_own(&self, request: LakeRequest) {
        lake::answer(self, request);
    }

    fn renew(&self, keys: &Keys<'_>) -> Result<(), Error> {
        Ok(Self::renew(self, keys)?)
    }

    same_by_name!();
    tables_by_name!(Self, identity);
}

impl Inside for Sqlite {
    type Rows<'c> = sequelizer_sqlite::OpenRows<'c>;

    fn opened(&self) -> Opened {
        Opened {
            engine: None,
            alias: self.name().into(),
            canceller: Canceller::Sqlite(self.canceller()),
            capabilities: self.capabilities(),
            served: false,
            token_changes: None,
            ended: None,
            version: self.version(),
        }
    }

    fn name(&self) -> &str {
        Self::name(self)
    }

    fn run(&self, sql: &str) -> Result<Ran<Self::Rows<'_>>, Error> {
        Ok(match Self::run(self, sql)? {
            sequelizer_sqlite::Ran::Rows(rows) => Ran::Rows(*rows),
            sequelizer_sqlite::Ran::Done { rows } => Ran::Done { rows },
        })
    }

    fn shape(&self, schema: &str, table: &str) -> Result<Option<Shape>, Error> {
        let table = self.whole_table(schema, table)?;
        Ok(table.map(|table| Shape::Sqlite(Box::new(table))))
    }

    fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>, Error> {
        Ok(Self::origins(self, origins)?)
    }

    fn trouble(&self) -> Result<Trouble, Error> {
        Ok(Trouble::default())
    }

    fn answer_own(&self, request: LakeRequest) {
        request.refuse();
    }

    /// Its file is on this Mac.
    fn renew(&self, _: &Keys<'_>) -> Result<(), Error> {
        Ok(())
    }

    same_by_name!();
    tables_by_name!(Self, identity);
}

impl Inside for Turso {
    type Rows<'c> = sequelizer_turso::Rows<'c>;

    fn opened(&self) -> Opened {
        Opened {
            engine: None,
            alias: self.name().into(),
            canceller: Canceller::Turso(self.canceller()),
            capabilities: self.capabilities(),
            // It says nothing of who waits on it.
            served: false,
            token_changes: Some(self.can_write()),
            ended: None,
            version: self.version(),
        }
    }

    fn name(&self) -> &str {
        Self::name(self)
    }

    fn run(&self, sql: &str) -> Result<Ran<Self::Rows<'_>>, Error> {
        Ok(match Self::run(self, sql)? {
            sequelizer_sqlite::Ran::Rows(rows) => Ran::Rows(*rows),
            sequelizer_sqlite::Ran::Done { rows } => Ran::Done { rows },
        })
    }

    fn shape(&self, schema: &str, table: &str) -> Result<Option<Shape>, Error> {
        let table = self.tables().whole_table(schema, table)?;
        Ok(table.map(|table| Shape::Sqlite(Box::new(table))))
    }

    fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>, Error> {
        Ok(Self::origins(self, origins)?)
    }

    fn trouble(&self) -> Result<Trouble, Error> {
        Ok(Trouble::default())
    }

    fn answer_own(&self, request: LakeRequest) {
        request.refuse();
    }

    /// Its token goes with everything asked.
    fn renew(&self, _: &Keys<'_>) -> Result<(), Error> {
        Ok(())
    }

    same_by_name!();
    tables_by_name!(
        sequelizer_sqlite::Database<sequelizer_turso::Server>,
        Turso::tables
    );
}

impl Inside for MySql {
    type Rows<'c> = sequelizer_mysql::OpenRows<'c>;

    fn opened(&self) -> Opened {
        Opened {
            engine: Some(self.engine()),
            alias: self.name().into(),
            canceller: Canceller::MySql(self.canceller()),
            capabilities: self.capabilities(),
            served: true,
            token_changes: None,
            ended: Some(self.ended()),
            version: self.version(),
        }
    }

    fn name(&self) -> &str {
        Self::name(self)
    }

    fn run(&self, sql: &str) -> Result<Ran<Self::Rows<'_>>, Error> {
        Ok(match Self::run(self, sql)? {
            sequelizer_mysql::Ran::Rows(rows) => Ran::Rows(*rows),
            sequelizer_mysql::Ran::Done { rows } => Ran::Done { rows },
        })
    }

    fn shape(&self, schema: &str, table: &str) -> Result<Option<Shape>, Error> {
        let table = self.whole_table(schema, table)?;
        let dialect = self.capabilities().dialect;
        Ok(table.map(|table| Shape::MySql(dialect, Box::new(table))))
    }

    fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>, Error> {
        Ok(Self::origins(self, origins)?)
    }

    fn trouble(&self) -> Result<Trouble, Error> {
        Ok(Self::trouble(self, super::WAITED)?)
    }

    fn answer_own(&self, request: LakeRequest) {
        request.refuse();
    }

    fn answer_server(&self, request: Request) {
        mysql::answer(self, request);
    }

    /// Its files are the server's own.
    fn renew(&self, _: &Keys<'_>) -> Result<(), Error> {
        Ok(())
    }

    same_by_name!();
    tables_by_name!(Self, identity);
}

/// The database on a server that `target` says, over `io`.
fn on_server(io: &Handle, target: &Target, read: &Read) -> Result<Turso, Error> {
    let file = target.file.as_ref().ok_or_else(super::gone)?;
    let address = Address::read(&file.path)?;
    Ok(Turso::open(io, address, read.password.as_deref())?)
}

/// What a window keeps of a lake or a file that opened.
pub(super) struct Opened {
    /// Which engine answered, where the one picked may be another.
    pub engine: Option<Engine>,
    /// What its own SQL calls it.
    pub alias: Box<str>,
    pub canceller: Canceller,
    pub capabilities: Capabilities,
    /// A server others use too is behind it: a lake's catalog's.
    pub served: bool,
    /// Whether the token it signed in with may change data.
    pub token_changes: Option<bool>,
    /// Becomes true once its socket ends, where it has one.
    pub ended: Option<watch::Receiver<bool>>,
    pub version: Version,
}

/// Whoever opens one is told so here, with what says it ended: never true
/// where there is no socket to end.
type Told = oneshot::Sender<Result<(Opened, watch::Receiver<bool>), Error>>;

/// Opens the lake or file at `target` on a thread of its own, which then
/// answers `queue` until every handle is gone.
pub(super) async fn open(
    target: Target,
    read: Read,
    queue: mpsc::Receiver<Request>,
    mut say: Say,
) -> Result<(Opened, watch::Receiver<bool>), Error> {
    let (reply, opened) = oneshot::channel();
    let io = Handle::current();
    std::thread::Builder::new()
        .name(target.engine().key().to_owned())
        .spawn(move || {
            // Outlives what is open: closing it is inside the engine too.
            let session = Session::new();
            match &target.file {
                Some(file) if file.engine == Engine::Turso => hold(
                    on_server(&io, &target, &read),
                    reply,
                    Desk::new(read, queue, &session),
                ),
                Some(file) if file.engine == Engine::Sqlite => {
                    let open = Sqlite::open(&file.path, file.make);
                    hold(
                        open.map_err(Error::from),
                        reply,
                        Desk::new(read, queue, &session),
                    );
                }
                None if target.lake.is_none() => {
                    let options = read.mysql_options(&target);
                    let open = MySql::connect(&io, &options, &mut say);
                    hold(
                        open.map_err(Error::from),
                        reply,
                        Desk::new(read, queue, &session),
                    );
                }
                _ => hold(
                    opened_at(&target, &read),
                    reply,
                    Desk::new(read, queue, &session),
                ),
            }
        })
        .map_err(Error::here)?;
    opened.await.map_err(|_| super::gone())?
}

/// Where what is open is asked things, with what it signed in with.
struct Desk<'s> {
    queue: mpsc::Receiver<Request>,
    session: &'s Session,
    kept: Kept,
    signed: Option<SignedIn>,
}

impl<'s> Desk<'s> {
    fn new(mut read: Read, queue: mpsc::Receiver<Request>, session: &'s Session) -> Self {
        Self {
            queue,
            session,
            signed: read.signed.take(),
            kept: read.kept(),
        }
    }

    /// The next thing asked of `held`, signed in for it.
    fn next(&mut self, held: &impl Inside) -> Option<Request> {
        let request = self.session.next(&mut self.queue)?;
        if let Some(signed) = &mut self.signed {
            signed.freshen(|keys| held.renew(keys));
        }
        Some(request)
    }

    fn explain(&self, error: Error) -> Error {
        match &self.signed {
            Some(signed) => signed.explain(error),
            None => error,
        }
    }
}

/// Says how opening went, and answers what is asked if it went well.
fn hold<E: Inside>(open: Result<E, Error>, reply: Told, desk: Desk<'_>) {
    let held = match open {
        Ok(held) => held,
        Err(error) => {
            // Whoever asked may have cancelled.
            reply.send(Err(error)).ok();
            return;
        }
    };
    let mut opened = held.opened();
    // The session keeps a handle of its own to stop it by.
    desk.session.stopped_by(opened.canceller.clone());
    // Held by this thread: dropped with it, it says the connection ended.
    let (_open, never) = watch::channel(false);
    let ended = opened.ended.take().unwrap_or(never);
    if reply.send(Ok((opened, ended))).is_ok() {
        serve(&held, desk);
    }
}

/// Opens it and reaches a lake's files, a step at a time, and closes it.
pub(super) fn test(
    io: &Handle,
    target: &Target,
    read: &Read,
    report: &mut (dyn FnMut(Checked) + Send),
) -> Result<Version, Error> {
    if target.engine().is_mysql() {
        let tested = sequelizer_mysql::test(io, &read.mysql_options(target), report)?;
        return Ok(tested.version);
    }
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
    let open: Option<&dyn Fn() -> Result<Version, Error>> = match &target.file {
        Some(file) if file.engine == Engine::Turso => {
            Some(&|| Ok(on_server(io, target, read)?.version()))
        }
        Some(file) if file.engine == Engine::Sqlite => {
            Some(&|| Ok(Sqlite::open(&file.path, file.make)?.version()))
        }
        _ => None,
    };
    if let Some(open) = open {
        let mut version = None;
        take(Step::Catalog, &mut || {
            version = Some(open()?);
            Ok(())
        })?;
        return version.ok_or_else(super::gone);
    }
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

/// Answers requests until every handle is gone, then closes the held.
fn serve<E: Inside>(held: &E, mut desk: Desk<'_>) {
    let mut waiting = None;
    while let Some(request) = waiting.take().or_else(|| desk.next(held)) {
        waiting = match request {
            Request::Run {
                sql,
                first_page,
                reply,
            } => match held.run(&sql) {
                Ok(Ran::Rows(rows)) => browse(held, rows, (first_page, reply), &mut desk),
                Ok(Ran::Done { rows }) => {
                    reply.send(Ok(Outcome::Done { rows })).ok();
                    None
                }
                Err(error) => {
                    reply.send(Err(desk.explain(error))).ok();
                    None
                }
            },
            request => {
                answer(held, &desk.kept, request);
                None
            }
        };
    }
}

/// Answers around open rows until something needs the person's connection
/// to itself; that request is handed back, the rows closed by then.
fn browse<'c, E: Inside>(
    held: &'c E,
    mut rows: E::Rows<'c>,
    (first_page, reply): (u32, oneshot::Sender<Result<Outcome, Error>>),
    desk: &mut Desk<'_>,
) -> Option<Request> {
    let first = match rows.fetch(0, first_page) {
        Ok(first) => first,
        Err(error) => {
            reply.send(Err(desk.explain(error))).ok();
            return None;
        }
    };
    let open = RowsOpen {
        columns: rows.columns().into(),
        first,
        len: rows.known_len(),
    };
    reply.send(Ok(Outcome::Rows(open))).ok();
    while let Some(request) = desk.next(held) {
        match request {
            Request::Fetch {
                start,
                count,
                reply,
                ..
            } => {
                let read = rows.fetch(start, count);
                tell(reply, read.map_err(|error| desk.explain(error)));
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
                if matches!(request, Request::Explain { .. }) || held.transaction().is_open() {
                    rows.pause();
                }
                answer(held, &desk.kept, request);
            }
        }
    }
    None
}

/// Answers what only a server is asked, where there is none.
fn no_server(name: &str, request: Request) {
    match request {
        // A lake or a file is one database; others are other connections.
        Request::Databases { reply } => {
            reply.send(Ok(vec![name.into()])).ok();
        }
        // Nobody waits for a table there: readers see a snapshot.
        Request::Held { reply, .. } => {
            reply.send(Ok(None)).ok();
        }
        Request::OwnerOf { reply, .. } => not_a_servers(reply),
        Request::Now { reply } => not_a_servers(reply),
        Request::Health { reply } => not_a_servers(reply),
        Request::Optimise { reply, .. } => not_a_servers(reply),
        Request::TryIndex { reply, .. } => not_a_servers(reply),
        Request::CompareRewrite { reply, .. } => not_a_servers(reply),
        // `answer` sends no other here.
        _ => {}
    }
}

/// What only a server could answer.
fn not_a_servers<T>(reply: oneshot::Sender<Result<T, Error>>) {
    reply
        .send(Err(Error::here("there is no server here to ask this of")))
        .ok();
}

fn no_rows() -> Error {
    Error::here("the result is no longer open: run the query again")
}

/// Answers one request. A reply nobody waits for any more is fine to drop.
fn answer<E: Inside>(held: &E, kept: &Kept, request: Request) {
    match request {
        Request::Secret { which, reply } => {
            reply.send(kept.secret(which)).ok();
        }
        Request::Settle { reply } | Request::Close { reply } => {
            reply.send(Ok(())).ok();
        }
        Request::Transaction { reply } => {
            reply.send(Ok(held.transaction())).ok();
        }
        Request::Fetch { reply, .. } => {
            reply.send(Err(no_rows())).ok();
        }
        Request::Count { reply } => {
            reply.send(Err(no_rows())).ok();
        }
        Request::Explain { sql, how, reply } => {
            tell(reply, held.explain(&sql, how));
        }
        Request::ReadOnlyRows { sql, count, reply } => {
            tell(reply, held.read_only_rows(&sql, count));
        }
        Request::ReadWhole { sql, parts, reply } => {
            let read = held.read_whole(&sql, &mut |part| parts.blocking_send(part).is_ok());
            tell(reply, read);
        }
        Request::ApplyEdits { statements, reply } => {
            tell(reply, held.apply_edits(&statements));
        }
        Request::DraftedWrite {
            sql,
            access,
            how,
            reply,
        } => {
            reply.send(drafted(held, &sql, access, how)).ok();
        }
        Request::Import {
            plan,
            file,
            commit,
            progress,
            reply,
        } => {
            reply
                .send(import(held, &plan, &file, commit, &progress))
                .ok();
        }
        Request::Lake(request) => held.answer_own(request),
        request if request.is_a_servers() => held.answer_server(request),
        request if request.is_statistics() => answer_statistics(held, request),
        request if request.is_of_rows() => answer_table(held, request),
        request => answer_catalog(held, request),
    }
}

/// What the lake is made of.
fn answer_catalog<E: Inside>(held: &E, request: Request) {
    match request {
        Request::Catalog { reply } => {
            let read = || Ok((held.fingerprint()?, held.catalog()?));
            reply.send(read()).ok();
        }
        Request::Fingerprint { reply } => {
            tell(reply, held.fingerprint());
        }
        Request::Arrival { reply } => {
            tell(reply, held.arrival());
        }
        Request::Objects { reply } => {
            tell(reply, held.objects());
        }
        Request::Columns {
            schema,
            name,
            reply,
        } => {
            tell(reply, held.columns(&schema, &name));
        }
        Request::Table {
            schema,
            name,
            reply,
        } => {
            tell(reply, held.shape(&schema, &name));
        }
        Request::Object {
            schema,
            name,
            kind,
            reply,
        } => {
            tell(reply, held.object(&schema, &name, kind));
        }
        Request::ViewsMentioning { text, reply } => {
            tell(reply, held.views_mentioning(&text));
        }
        Request::Origins { origins, reply } => {
            tell(reply, held.origins(&origins));
        }
        // Its catalog's server's, where it is on one.
        Request::Trouble { reply } => {
            tell(reply, held.trouble());
        }
        // Answered by `answer`, `answer_table` or `answer_statistics`.
        _ => {}
    }
}

fn answer_statistics<E: Inside>(held: &E, request: Request) {
    match request {
        Request::ColumnStats { asked, reply } => {
            tell(reply, held.column_stats(&asked));
        }
        Request::Profile {
            schema,
            table,
            reply,
        } => {
            tell(reply, held.profile(&schema, &table));
        }
        // `answer` sends no other here.
        _ => {}
    }
}

/// A table's rows, read by their ids.
fn answer_table<E: Inside>(held: &E, request: Request) {
    match request {
        Request::OpenTableRows {
            table,
            count,
            newest,
            reply,
        } => {
            let rows = held.table_rows(&table.query(), count, newest);
            tell(reply, rows);
        }
        Request::TablePage { table, at, reply } => {
            let page = held.table_page(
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
            let part = held.export_part(&table.query(), after.as_deref(), count, &columns, how);
            tell(reply, part);
        }
        Request::CountTable { table, reply } => {
            tell(reply, held.count_table(&table.query()));
        }
        Request::RowValue {
            table,
            key,
            column,
            reply,
        } => {
            let value = held.row_value(&table.query(), &key, &column);
            tell(reply, value);
        }
        Request::ReferencedRow {
            schema,
            table,
            columns,
            values,
            reply,
        } => {
            let row = held.referenced_row(&schema, &table, &columns, &values);
            tell(reply, row);
        }
        Request::PlanRows { table, reply } => {
            tell(reply, held.plan_rows(&table.query()));
        }
        Request::CommonValues {
            schema,
            table,
            column,
            reply,
        } => {
            let values = held.common_values(&schema, &table, &column);
            tell(reply, values);
        }
        // `answer` sends no other here.
        _ => {}
    }
}

fn drafted<E: Inside>(held: &E, sql: &str, access: AiAccess, how: Drafted) -> Result<Wrote, Error> {
    let finish = match how {
        Drafted::Plan => Finish::PlanOnly,
        Drafted::Try => Finish::Rollback,
        Drafted::Commit(tried) => Finish::Commit(tried),
    };
    held.drafted_write(sql, access, Limits::default(), finish)
}

/// Runs an import, reading `file` on a thread of its own as the lake
/// takes it (at most two batches ahead).
fn import<E: Inside>(
    held: &E,
    plan: &ImportPlan,
    file: &crate::delimited::ImportFile,
    commit: bool,
    progress: &watch::Sender<Progress>,
) -> Result<Imported, Error> {
    let columns: Vec<import::Column<'_>> = plan
        .columns
        .iter()
        .map(|(file, name, type_name)| import::Column {
            file: *file,
            name,
            type_name,
        })
        .collect();
    let key: Vec<&str> = plan.key.iter().map(|column| &**column).collect();
    let borrowed = import::Plan {
        schema: &plan.schema,
        table: &plan.table,
        columns: &columns,
        create: plan.create,
        key: &key,
    };
    let (batches, mut queue) = mpsc::channel(2);
    std::thread::scope(|scope| {
        scope.spawn(move || crate::delimited::send_batches(file, &batches));
        let imported = held.import(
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
        imported
    })
}

#[cfg(test)]
mod tests {
    //! What the assistant asks of any database, asked of a `SQLite` file.

    use sequelizer_context::ask::overview;
    use sequelizer_context::atlas::{Probe, Seen};
    use sequelizer_context::{Column, Name, Table};
    use sequelizer_engine::Dialect;
    use sequelizer_engine::result::Cell;
    use sequelizer_pg::atlas::{probe_sql, seen};
    use sequelizer_pg::{table_overview, values};

    use super::*;

    const LITE: Dialect = Dialect::Sqlite;

    /// A file of its own in a new folder, removed after.
    struct Made(std::path::PathBuf, Sqlite);

    impl Drop for Made {
        fn drop(&mut self) {
            // Left behind, it is in the temporary folder.
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    /// 6,000 orders, a minute apart; `seen_at` is the same in seconds.
    /// `for_what` keeps tests run together apart.
    fn orders(for_what: &str) -> Made {
        let name = format!("sqz-app-sqlite-{}-{for_what}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = Sqlite::open(&folder.join("shop.db").to_string_lossy(), true).unwrap();
        file.run(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, status INT, kind TEXT, total REAL, \
             placed_at DATETIME, seen_at INTEGER)",
        )
        .unwrap();
        file.run(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 5999) \
             INSERT INTO orders SELECT i, i % 4, iif(i % 2, 'Web', 'Shop'), i / 2.0, \
             datetime('2026-01-30', i || ' minutes'), \
             unixepoch('2026-01-30', i || ' minutes') FROM n",
        )
        .unwrap();
        Made(folder, file)
    }

    type Read = Vec<Vec<Option<Box<str>>>>;

    fn rows(file: &Sqlite, sql: &str) -> Read {
        let (columns, page) = file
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
    fn the_checks_of_what_is_known_read_on_sqlite() {
        let made = orders("checks");
        let table = Name::new("main", "orders");
        let look =
            |probe: &Probe| seen(probe, &rows(&made.1, &probe_sql(&table, probe, LITE))).unwrap();
        assert_eq!(
            look(&Probe::Range {
                column: "total".into()
            }),
            Seen::Range {
                rows: 6_000,
                fractional: 3_000,
                min: Some(0.0),
                max: Some(2_999.5)
            }
        );
        // A number is still found by the text a person or a model writes.
        assert_eq!(
            look(&Probe::LeftOut {
                column: "status".into(),
                values: vec!["3".into()],
                leaves_out: true,
                sample: Some(5),
            }),
            Seen::LeftOut {
                rows: 6_000,
                dropped: 1_500
            }
        );
        assert_eq!(
            look(&Probe::Repeats {
                columns: vec!["status".into(), "kind".into()]
            }),
            Seen::Repeats {
                rows: 6_000,
                distinct: 4
            }
        );
        assert_eq!(
            look(&Probe::Filled {
                column: "status".into(),
                value: "3".into(),
                times: vec!["placed_at".into()]
            }),
            Seen::Filled {
                rows: 1_500,
                filled: vec![1_500]
            }
        );
        assert!(matches!(
            look(&Probe::Values { column: "kind".into() }),
            Seen::Values { rows: 6_000, values } if values.len() == 2
        ));
        assert_eq!(
            look(&Probe::Matches {
                column: "status".into(),
                to: Name::new("main", "orders"),
                to_column: "id".into(),
            }),
            Seen::Matches {
                checked: 1_000,
                missing: 0
            }
        );
    }

    #[test]
    fn what_a_question_names_is_looked_for_on_sqlite() {
        let made = orders("values");
        let at = |column| ("main", "orders", column);
        let one = |sql: &str| rows(&made.1, sql).into_iter().next();
        assert!(one(&values::value_probe(at("status"), "3", LITE)).is_some());
        assert!(one(&values::value_probe(at("kind"), "web", LITE)).is_none());
        let spelled = one(&values::spelled_probe(at("kind"), &["web"], LITE)).unwrap();
        assert_eq!(spelled[0].as_deref(), Some("Web"));
        assert_eq!(
            rows(&made.1, &values::held_probe(at("status"), 2, LITE)).len(),
            2
        );
        for column in ["placed_at", "seen_at"] {
            for (days, within) in [
                (("2026-02-01", "2026-03-01"), "1"),
                (("2026-02-04", "2026-03-01"), "0"),
            ] {
                let span = one(&values::span_probe(at(column), days, LITE)).unwrap();
                let span: Vec<_> = span.iter().map(Option::as_deref).collect();
                assert_eq!(span, [Some("2026-01-30"), Some("2026-02-03"), Some(within)]);
            }
        }
    }

    #[test]
    fn a_tables_overview_reads_on_sqlite() {
        let made = orders("overview");
        let columns = [
            ("id", "INTEGER"),
            ("kind", "TEXT"),
            ("placed_at", "DATETIME"),
        ];
        let table = Table {
            row_estimate: Some(6_000),
            ..Table::new(
                Name::new("main", "orders"),
                columns.map(|(name, kind)| Column::new(name, kind)).into(),
            )
        };
        let plan = overview::plan(&table, None);
        let counts = rows(&made.1, &table_overview::counts(&plan, LITE));
        assert_eq!(counts[0][0].as_deref(), Some("6000"));
        assert_eq!(counts[0].last().unwrap().as_deref(), Some("2026-02-03"));
        let months = rows(
            &made.1,
            &table_overview::months(&plan, LITE).expect("a time"),
        );
        assert_eq!(months.last().unwrap()[0].as_deref(), Some("2026-01"));
        for (_, sql) in table_overview::groups(&plan, LITE) {
            assert_eq!(rows(&made.1, &sql).len(), 2, "{sql}");
        }
    }
}
