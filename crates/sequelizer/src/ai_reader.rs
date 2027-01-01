//! The AI's own connection to the database: a task on the IO thread that
//! answers the assistant's reads and plans, one at a time.
//!
//! It is opened only when someone asks the assistant something that needs
//! the database, and never shares the person's connection, so the AI never
//! sees or disturbs their transaction or their open results. It signs in
//! as the connection's own login (one login per connection): what limits
//! the AI is its read-only session, not another login.

use std::future::Future;

use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{AiAccess, AiScope, Engine, Marked, Personal};
use sequelizer_lake::{AiLake, Keys};
use sequelizer_mysql::AiMySql;
use sequelizer_pg::Server;
use sequelizer_sqlite::AiSqlite;
use sequelizer_turso::{Address, AiTurso};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

use crate::db::embedded::{Canceller, Session};
use crate::db::{self, Credentials, Error, Target};
use crate::io::Io;

enum Request {
    Read {
        sql: Box<str>,
        access: AiAccess,
        scope: AiScope,
        limits: Limits,
        personal: (Personal, Marked),
        reply: oneshot::Sender<Result<Rows, Error>>,
    },
    Explain {
        sql: Box<str>,
        access: AiAccess,
        scope: AiScope,
        reply: oneshot::Sender<Result<Box<[Box<str>]>, Error>>,
    },
    Timed {
        sql: Box<str>,
        access: AiAccess,
        scope: AiScope,
        personal: (Personal, Marked),
        reply: oneshot::Sender<Result<Box<[Box<str>]>, Error>>,
    },
}

/// A handle to the AI's connection. Dropping it ends the task and closes
/// the connection.
/// A clone is another handle on the same session.
#[derive(Debug, Clone)]
pub struct AiReader {
    requests: mpsc::Sender<Request>,
}

impl AiReader {
    /// Connects on the IO thread.
    pub fn open(
        io: &Io,
        target: Target,
        credentials: Credentials,
    ) -> impl Future<Output = Result<Self, Error>> + use<> {
        let task = io.spawn(async move {
            let (requests, queue) = mpsc::channel(2);
            if target.has_a_thread() {
                open_inside(target, credentials, queue).await?;
                return Ok(Self { requests });
            }
            let held = db::connect(&target, credentials).await?;
            // Detached on purpose: the task ends when the handle drops.
            drop(tokio::spawn(serve(held, queue)));
            Ok(Self { requests })
        });
        async move { task.await.map_err(|_| gone())? }
    }

    /// One read, as `AiSession::read_as`, within `scope`; `personal` is what
    /// happens to personal columns, and those marked so in Sequelizer.
    pub fn read(
        &self,
        sql: &str,
        (access, scope): (AiAccess, &AiScope),
        limits: Limits,
        personal: (Personal, Marked),
    ) -> impl Future<Output = Result<Rows, Error>> + use<> {
        let (reply, answer) = oneshot::channel();
        let request = Request::Read {
            sql: sql.into(),
            access,
            // A pointer copy: it travels with the request.
            scope: scope.clone(),
            limits,
            personal,
            reply,
        };
        self.send(request, answer)
    }

    /// One plan, as `AiSession::explain`; or, with `timed`, as
    /// `AiSession::explain_analyze` with personal columns treated as it
    /// says: the query runs, so only once the person allowed it.
    pub fn plan(
        &self,
        sql: &str,
        (access, scope): (AiAccess, &AiScope),
        timed: Option<(Personal, Marked)>,
    ) -> impl Future<Output = Result<Box<[Box<str>]>, Error>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sql = sql.into();
        // A pointer copy: it travels with the request.
        let scope = scope.clone();
        let request = match timed {
            Some(personal) => Request::Timed {
                sql,
                access,
                scope,
                personal,
                reply,
            },
            None => Request::Explain {
                sql,
                access,
                scope,
                reply,
            },
        };
        self.send(request, answer)
    }

    fn send<T>(
        &self,
        request: Request,
        answer: oneshot::Receiver<Result<T, Error>>,
    ) -> impl Future<Output = Result<T, Error>> + use<T> {
        // A full queue means two requests are already waiting: the assistant
        // and its other try each ask one thing at a time, so this does not
        // happen in practice.
        let sent = self.requests.try_send(request).is_ok();
        async move {
            if !sent {
                return Err(gone());
            }
            answer.await.map_err(|_| gone())?
        }
    }
}

async fn serve(mut held: Server, mut queue: mpsc::Receiver<Request>) {
    while let Some(request) = queue.recv().await {
        match request {
            Request::Read {
                sql,
                access,
                scope,
                limits,
                personal: (personal, marked),
                reply,
            } => {
                let read = match held.ai_session(access, limits) {
                    Ok(session) => {
                        let mut session = session.within(scope).withholding(marked);
                        session.read_as(&sql, personal).await
                    }
                    Err(refused) => Err(refused.into()),
                };
                // The asker may have gone; the read is over either way.
                reply.send(read.map_err(Error::Pg)).ok();
            }
            Request::Timed {
                sql,
                access,
                scope,
                personal: (personal, marked),
                reply,
            } => {
                let plan = match held.ai_session(access, Limits::default()) {
                    Ok(session) => {
                        let mut session = session.within(scope).withholding(marked);
                        session.explain_analyze(&sql, personal).await
                    }
                    Err(refused) => Err(refused.into()),
                };
                reply.send(plan.map_err(Error::Pg)).ok();
            }
            Request::Explain {
                sql,
                access,
                scope,
                reply,
            } => {
                let plan = match held.ai_session(access, Limits::default()) {
                    Ok(session) => session.within(scope).explain(&sql).await,
                    Err(refused) => Err(refused.into()),
                };
                reply.send(plan.map_err(Error::Pg)).ok();
            }
        }
    }
}

/// What limits one read, whichever engine makes it.
struct Reading {
    access: AiAccess,
    scope: AiScope,
    limits: Limits,
    personal: (Personal, Marked),
}

/// The AI's session with an engine inside this program.
trait Inside: Sized {
    fn canceller(&self) -> Canceller;
    /// It reads from a copy that has fallen behind: open it again.
    fn is_old(&self) -> Result<bool, Error>;
    fn read(&self, sql: &str, reading: Reading) -> Result<Rows, Error>;
    fn plan(&self, sql: &str, reading: Reading, timed: bool) -> Result<Box<[Box<str>]>, Error>;
    /// Signs in again to the store its files are in.
    fn renew(&self, keys: &Keys<'_>) -> Result<(), Error>;
}

macro_rules! read_as {
    ($driver:ident) => {
        impl From<Reading> for $driver::Reading {
            fn from(reading: Reading) -> Self {
                Self {
                    access: reading.access,
                    scope: reading.scope,
                    limits: reading.limits,
                    personal: reading.personal,
                }
            }
        }
    };
}

read_as!(sequelizer_lake);
read_as!(sequelizer_sqlite);
read_as!(sequelizer_mysql);

macro_rules! inside {
    ($session:ty, $canceller:path, $is_old:expr, $renew:expr) => {
        impl Inside for $session {
            fn canceller(&self) -> Canceller {
                $canceller(Self::canceller(self))
            }

            fn is_old(&self) -> Result<bool, Error> {
                $is_old(self)
            }

            fn renew(&self, keys: &Keys<'_>) -> Result<(), Error> {
                $renew(self, keys)
            }

            fn read(&self, sql: &str, reading: Reading) -> Result<Rows, Error> {
                Ok(Self::read(self, sql, &reading.into())?)
            }

            fn plan(
                &self,
                sql: &str,
                reading: Reading,
                timed: bool,
            ) -> Result<Box<[Box<str>]>, Error> {
                Ok(Self::plan(self, sql, &reading.into(), timed)?)
            }
        }
    };
}

inside!(
    AiLake,
    Canceller::Lake,
    |lake: &Self| Ok(lake.is_old()?),
    |lake: &Self, keys: &Keys<'_>| Ok(Self::renew(lake, keys)?)
);
// It reads the file itself, as it is now.
inside!(AiSqlite, Canceller::Sqlite, |_| Ok(false), |_, _| Ok(()));

// It asks the server itself, whose tables it reads before each query.
inside!(AiMySql, Canceller::MySql, |_| Ok(false), |_, _| Ok(()));

// It opens again once the tables it judges queries against have changed.
inside!(
    AiTurso,
    Canceller::Turso,
    |turso: &Self| Ok(turso.is_old()?),
    |_, _| Ok(())
);

/// Opens the AI's own session on the lake or file, on a thread of its own,
/// which then answers `queue` until the handle drops.
async fn open_inside(
    target: Target,
    credentials: Credentials,
    queue: mpsc::Receiver<Request>,
) -> Result<(), Error> {
    let read = db::Read::of(&target, credentials).await?;
    let (reply, opened) = oneshot::channel();
    let io = Handle::current();
    std::thread::Builder::new()
        .name(format!("{} (AI)", target.engine().key()))
        .spawn(move || match (&target.file, &target.lake) {
            (Some(file), _) if file.engine == Engine::Turso => hold(
                &|read| {
                    let address = Address::read(&file.path)?;
                    Ok(AiTurso::open(&io, address, read.password())?)
                },
                read,
                reply,
                queue,
            ),
            (Some(file), _) if file.engine == Engine::Sqlite => {
                hold(&|_| Ok(AiSqlite::open(&file.path)?), read, reply, queue);
            }
            (Some(file), _) => hold(
                &|read| {
                    let storage = db::storage::storage(read.signed.as_ref());
                    Ok(AiLake::open_file(&file.path, storage)?)
                },
                read,
                reply,
                queue,
            ),
            (None, Some(lake)) => hold(
                &|read| db::lake::at(&target, lake, read, |at| Ok(AiLake::open(at)?)),
                read,
                reply,
                queue,
            ),
            (None, None) => hold(
                &|read| Ok(AiMySql::connect(&io, &read.mysql_options(&target))?),
                read,
                reply,
                queue,
            ),
        })
        .map_err(Error::here)?;
    opened.await.map_err(|_| gone())?
}

/// Opens the session, says how that went, and answers `queue`.
fn hold<S: Inside>(
    open: &dyn Fn(&db::Read) -> Result<S, Error>,
    read: db::Read,
    reply: oneshot::Sender<Result<(), Error>>,
    queue: mpsc::Receiver<Request>,
) {
    // Outlives what is open: closing it is inside the engine too.
    let session = Session::new();
    match open(&read) {
        Ok(held) => {
            if reply.send(Ok(())).is_ok() {
                serve_inside(held, open, read, queue, &session);
            }
        }
        // Whoever asked may have gone.
        Err(error) => {
            reply.send(Err(error)).ok();
        }
    }
}

fn serve_inside<S: Inside>(
    mut held: S,
    open: &dyn Fn(&db::Read) -> Result<S, Error>,
    mut signs_in: db::Read,
    mut queue: mpsc::Receiver<Request>,
    session: &Session,
) {
    session.stopped_by(held.canceller());
    // A lake in a file is read from a copy of its catalog, taken again
    // once the lake has changed.
    let current = |held: &mut S, signs_in: &db::Read| {
        if held.is_old()? {
            *held = open(signs_in)?;
            session.stopped_by(held.canceller());
        }
        Ok::<_, Error>(())
    };
    while let Some(request) = session.next(&mut queue) {
        if let Some(signed) = &mut signs_in.signed {
            signed.freshen(|keys| held.renew(keys));
        }
        let explain = |error| match &signs_in.signed {
            Some(signed) => signed.explain(error),
            None => error,
        };
        // The asker may have gone; each is over either way.
        match request {
            Request::Read {
                sql,
                access,
                scope,
                limits,
                personal: (personal, marked),
                reply,
            } => {
                let reading = Reading {
                    access,
                    scope,
                    limits,
                    personal: (personal, marked),
                };
                let read = current(&mut held, &signs_in).and_then(|()| held.read(&sql, reading));
                reply.send(read.map_err(explain)).ok();
            }
            Request::Timed {
                sql,
                access,
                scope,
                personal: (personal, marked),
                reply,
            } => {
                let reading = Reading {
                    access,
                    scope,
                    limits: Limits::default(),
                    personal: (personal, marked),
                };
                let plan =
                    current(&mut held, &signs_in).and_then(|()| held.plan(&sql, reading, true));
                reply.send(plan.map_err(explain)).ok();
            }
            Request::Explain {
                sql,
                access,
                scope,
                reply,
            } => {
                // A plan that isn't run says nothing of the values.
                let reading = Reading {
                    access,
                    scope,
                    limits: Limits::default(),
                    personal: (Personal::Sent, Marked::default()),
                };
                let plan =
                    current(&mut held, &signs_in).and_then(|()| held.plan(&sql, reading, false));
                reply.send(plan.map_err(explain)).ok();
            }
        }
    }
}

/// The reader's task has ended: its connection is gone, and a new one is
/// opened for the next read.
pub fn gone() -> Error {
    Error::Pg(sequelizer_pg::Error::Network(Box::new(
        std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "the AI's connection has closed",
        ),
    )))
}
