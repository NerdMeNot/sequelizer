//! The AI's own connection to the database: a task on the IO thread that
//! answers the assistant's reads and plans, one at a time.
//!
//! It is opened only when someone asks the assistant something that needs
//! the database, and never shares the person's connection, so the AI never
//! sees or disturbs their transaction or their open results. With the AI's
//! own login set up, it connects as that login through `AiServer`, which
//! checks the login on every connect and never falls back to the person's.

use std::future::Future;

use sequelizer_engine::{AiAccess, Personal};
use sequelizer_pg::{AiServer, Error, Limits, Rows, Server};
use tokio::sync::{mpsc, oneshot};

use crate::db::{self, Credentials, Password, Target};
use crate::io::Io;

/// Who the AI connects as.
#[derive(Debug)]
pub enum Login {
    /// The person's own login: reads still go through a read-only session.
    Person(Credentials),
    /// The AI's own login on a saved connection: its role, and the saved
    /// connection whose Keychain holds its password.
    Own { role: Box<str>, id: i64 },
}

enum Request {
    Read {
        sql: Box<str>,
        access: AiAccess,
        limits: Limits,
        personal: Personal,
        reply: oneshot::Sender<Result<Rows, Error>>,
    },
    Explain {
        sql: Box<str>,
        access: AiAccess,
        reply: oneshot::Sender<Result<Box<[Box<str>]>, Error>>,
    },
    Timed {
        sql: Box<str>,
        access: AiAccess,
        personal: Personal,
        reply: oneshot::Sender<Result<Box<[Box<str>]>, Error>>,
    },
}

/// The connection the AI's task holds.
enum Held {
    Person(Server),
    Own(AiServer),
}

impl Held {
    fn session(
        &mut self,
        access: AiAccess,
        limits: Limits,
    ) -> Result<sequelizer_pg::AiSession<'_>, sequelizer_pg::Refused> {
        match self {
            Self::Person(server) => server.ai_session(access, limits),
            Self::Own(ai) => ai.session(access, limits),
        }
    }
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
        login: Login,
    ) -> impl Future<Output = Result<Self, Error>> + use<> {
        let task = io.spawn(async move {
            let held = match login {
                Login::Person(credentials) => {
                    Held::Person(db::connect(&target, credentials).await?)
                }
                Login::Own { role, id } => {
                    let target = Target {
                        user: role,
                        ..target
                    };
                    let credentials = Credentials {
                        password: Password::Keychain(db::ai_login_account_for(id)),
                        ..Credentials::saved(id)
                    };
                    let (password, _) = db::read_password(credentials.password).await?;
                    let (passphrase, _) =
                        db::read_passphrase(&target, credentials.passphrase).await?;
                    let options = db::options(&target, password.as_deref(), passphrase.as_deref());
                    Held::Own(AiServer::connect(&options).await?)
                }
            };
            let (requests, queue) = mpsc::channel(2);
            // Detached on purpose: the task ends when the handle drops.
            drop(tokio::spawn(serve(held, queue)));
            Ok(Self { requests })
        });
        async move { task.await.map_err(|_| gone())? }
    }

    /// One read, as `AiSession::read_as`.
    pub fn read(
        &self,
        sql: &str,
        access: AiAccess,
        limits: Limits,
        personal: Personal,
    ) -> impl Future<Output = Result<Rows, Error>> + use<> {
        let (reply, answer) = oneshot::channel();
        let request = Request::Read {
            sql: sql.into(),
            access,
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
        access: AiAccess,
        timed: Option<Personal>,
    ) -> impl Future<Output = Result<Box<[Box<str>]>, Error>> + use<> {
        let (reply, answer) = oneshot::channel();
        let sql = sql.into();
        let request = match timed {
            Some(personal) => Request::Timed {
                sql,
                access,
                personal,
                reply,
            },
            None => Request::Explain { sql, access, reply },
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

async fn serve(mut held: Held, mut queue: mpsc::Receiver<Request>) {
    while let Some(request) = queue.recv().await {
        match request {
            Request::Read {
                sql,
                access,
                limits,
                personal,
                reply,
            } => {
                let read = match held.session(access, limits) {
                    Ok(mut session) => session.read_as(&sql, personal).await,
                    Err(refused) => Err(refused.into()),
                };
                // The asker may have gone; the read is over either way.
                reply.send(read).ok();
            }
            Request::Timed {
                sql,
                access,
                personal,
                reply,
            } => {
                let plan = match held.session(access, Limits::default()) {
                    Ok(mut session) => session.explain_analyze(&sql, personal).await,
                    Err(refused) => Err(refused.into()),
                };
                reply.send(plan).ok();
            }
            Request::Explain { sql, access, reply } => {
                let plan = match held.session(access, Limits::default()) {
                    Ok(mut session) => session.explain(&sql).await,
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
