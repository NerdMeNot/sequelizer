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
use sequelizer_engine::{AiAccess, AiScope, Marked, Personal};
use sequelizer_pg::{Error, Server};
use tokio::sync::{mpsc, oneshot};

use crate::db::{self, Credentials, Target};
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
#[derive(Debug)]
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
            let held = db::connect(&target, credentials).await?;
            let (requests, queue) = mpsc::channel(2);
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
        // A full queue means a request is already waiting: the assistant
        // asks one thing at a time, so this does not happen in practice.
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
                reply.send(read).ok();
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
                reply.send(plan).ok();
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
                reply.send(plan).ok();
            }
        }
    }
}

/// The reader's task has ended: its connection is gone, and a new one is
/// opened for the next read.
pub fn gone() -> Error {
    Error::Network(Box::new(std::io::Error::new(
        std::io::ErrorKind::ConnectionAborted,
        "the AI's connection has closed",
    )))
}
