//! A database connection as views see it: a handle that sends requests to
//! the task owning the connection, on the IO thread.
//!
//! One task owns each `Server`, so requests on one connection run one at a
//! time, in order, which is what the wire protocol allows anyway. Views
//! hold a [`Connection`] and await its replies from GPUI's executor; nothing
//! here blocks. Cancelling goes around the queue, straight to the server.
//! Dropping the last handle ends the task, which closes the connection.

use std::future::Future;

use sequelizer_context::{Catalog, Column};
use sequelizer_engine::{
    Capabilities, Checked, Dialect, Engine, Listing, ObjectKind, Route, Version,
};
pub use sequelizer_pg::discover::LocalServer;
use sequelizer_pg::{Canceller, ConnectOptions, Error, Outcome, Page, Server, Tested, Tls};
use tokio::sync::{mpsc, oneshot};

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
}

/// Where to connect, owned so it can travel to the IO thread. The password
/// travels separately and is dropped once the connection is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: Box<str>,
    pub port: u16,
    pub user: Box<str>,
    pub database: Box<str>,
    pub tls: Tls,
    /// The SSH bastion the server is reached through, if any.
    pub route: Option<Route>,
    /// The bastion's host keys the person trusted in Sequelizer.
    pub trusted_hosts: Box<[Box<str>]>,
}

/// Requests a connection's task answers, one at a time.
enum Request {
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
    Close {
        reply: oneshot::Sender<Result<(), Error>>,
    },
    Catalog {
        reply: oneshot::Sender<Result<Catalog, Error>>,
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
}

/// A handle on an open connection. Cheap to clone; the connection closes
/// when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct Connection {
    requests: mpsc::Sender<Request>,
    /// Which database it is connected to, for history and the status bar.
    database: Box<str>,
    /// The login it signed in as, for the toolbar.
    user: Box<str>,
    canceller: Canceller,
    capabilities: Capabilities,
    /// The server's version, read once at connect, for the status bar.
    version: Version,
}

/// PostgreSQL servers answering on this Mac, for "Found on this Mac":
/// asked once, locally, without signing in. A failed task finds nothing.
pub fn local_servers(io: &Io) -> impl Future<Output = Vec<LocalServer>> + use<> {
    let task = io.spawn(sequelizer_pg::discover::local_servers());
    async move { task.await.unwrap_or_default() }
}

/// Connects step by step, checks what the login can see, and disconnects:
/// the Test screen. Each step arrives on the receiver as it finishes.
/// Nothing is stored, whatever the password.
pub fn test(
    io: &Io,
    target: Target,
    password: Password,
) -> (
    mpsc::UnboundedReceiver<Checked>,
    impl Future<Output = Result<Tested, Error>> + use<>,
) {
    let (steps, checked) = mpsc::unbounded_channel();
    let task = io.spawn(async move {
        let password = match password {
            // A test never stores: Remember is only tried.
            Password::Remember { password, .. } => Password::Given(password),
            other => other,
        };
        let (password, _) = read_password(password).await?;
        let options = options(&target, password.as_deref());
        // A view that went away stops listening; the test still finishes.
        sequelizer_pg::test(&options, &mut |step| {
            steps.send(step).ok();
        })
        .await
    });
    (checked, async move { task.await.map_err(|_| gone())? })
}

/// Reads a connection URL in `engine`'s format.
pub fn parse_url(engine: Engine, text: &str) -> Result<sequelizer_pg::ParsedUrl, Error> {
    match engine {
        Engine::Postgres => sequelizer_pg::parse_url(text),
        // A newer engine without a URL reader yet.
        other => Err(Error::Unexpected(
            format!("a connection URL for {other}").into(),
        )),
    }
}

/// The Keychain account a saved connection's password lives under.
pub fn account_for(id: i64) -> Box<str> {
    format!("connection-{id}").into()
}

/// Forgets a saved connection's password, off the UI thread.
pub fn forget_password(
    io: &Io,
    account: Box<str>,
) -> impl Future<Output = Result<(), Error>> + 'static {
    let task = io.spawn(async move {
        tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.delete(&account))
            .await
            .map_err(|_| gone())?
            .map_err(|error| Error::Unexpected(error.to_string().into()))
    });
    async move { task.await.map_err(|_| gone())? }
}

/// The password to try, and the Keychain account to store it under once
/// the server accepts it. The Keychain is read on the blocking pool.
async fn read_password(password: Password) -> Result<(Option<Box<str>>, Option<Box<str>>), Error> {
    Ok(match password {
        Password::None => (None, None),
        Password::Given(password) => (Some(password), None),
        Password::Remember { account, password } => (Some(password), Some(account)),
        Password::Keychain(account) => {
            let read = tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.get(&account));
            let stored = read
                .await
                .map_err(|_| gone())?
                .map_err(|error| Error::Unexpected(error.to_string().into()))?;
            (stored, None)
        }
    })
}

fn options<'a>(target: &'a Target, password: Option<&'a str>) -> ConnectOptions<'a> {
    let options = ConnectOptions::new(&target.host, &target.user, &target.database)
        .with_port(target.port)
        .with_tls(target.tls)
        .with_trusted_hosts(&target.trusted_hosts);
    let options = match &target.route {
        Some(route) => options.with_route(route),
        None => options,
    };
    match password {
        Some(password) => options.with_password(password),
        None => options,
    }
}

/// Opens a `Server`, reading or storing the password as `password` says.
/// Runs on the IO thread; the Keychain is touched on its blocking pool.
async fn connect(target: &Target, password: Password) -> Result<Server, Error> {
    let (password, remember) = read_password(password).await?;
    let server = Server::connect(&options(target, password.as_deref())).await?;
    // Stored only after the server accepted it: a typo never lands in the
    // Keychain.
    if let (Some(account), Some(password)) = (remember, password) {
        tokio::task::spawn_blocking(move || Secrets::CONNECTIONS.set(&account, &password))
            .await
            .map_err(|_| gone())?
            .map_err(|error| Error::Unexpected(error.to_string().into()))?;
    }
    Ok(server)
}

fn gone() -> Error {
    Error::Unexpected("the connection has closed".into())
}

impl Connection {
    /// Connects on the IO thread. The returned future can be awaited from
    /// any executor and owns everything it needs.
    pub fn open(
        io: &Io,
        target: Target,
        password: Password,
    ) -> impl Future<Output = Result<Self, Error>> + use<> {
        let task = io.spawn(async move {
            let server = connect(&target, password).await?;
            // A few queued requests at most: a view waits for each reply.
            let (requests, queue) = mpsc::channel(8);
            let connection = Self {
                requests,
                database: target.database,
                user: target.user,
                canceller: server.canceller(),
                capabilities: server.capabilities(),
                version: server.version(),
            };
            // Detached on purpose: the task ends when the last handle drops.
            drop(tokio::spawn(serve(server, queue)));
            Ok(connection)
        });
        async move { task.await.map_err(|_| gone())? }
    }

    pub fn database(&self) -> &str {
        &self.database
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    /// What the server can do: screens read this, never the engine.
    pub const fn capabilities(&self) -> Capabilities {
        self.capabilities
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

    /// Counts the open result's rows; the server runs the query to its end.
    pub fn count(&self) -> impl Future<Output = Result<u64, Error>> + 'static {
        self.request(|reply| Request::Count { reply })
    }

    /// Closes the open result and ends its transaction if it was ours.
    pub fn close_rows(&self) -> impl Future<Output = Result<(), Error>> + 'static {
        self.request(|reply| Request::Close { reply })
    }

    /// What the assistant and completion know of the database: tables,
    /// columns, keys and comments, in one pipelined round trip.
    pub fn catalog(&self) -> impl Future<Output = Result<Catalog, Error>> + 'static {
        self.request(|reply| Request::Catalog { reply })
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

    /// The statement that opens an object from the explorer, in this
    /// engine's SQL; `None` for a kind that opens nothing yet.
    pub fn open_sql(&self, schema: &str, name: &str, kind: ObjectKind) -> Option<String> {
        // Every connection is PostgreSQL's so far; SQLite's driver will
        // bring its own.
        match self.capabilities.dialect {
            Dialect::Postgres => sequelizer_pg::open_sql(schema, name, kind),
            Dialect::Sqlite => None,
        }
    }

    /// Stops the statement running now, if any. Goes around the queue.
    pub fn cancel(&self, io: &Io) -> tokio::task::JoinHandle<Result<(), Error>> {
        // The canceller is a small token, copied for the task.
        let canceller = self.canceller.clone();
        io.spawn(async move { canceller.cancel().await })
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

/// Answers requests until every handle is gone, then closes the
/// connection by dropping it.
async fn serve(mut server: Server, mut queue: mpsc::Receiver<Request>) {
    while let Some(request) = queue.recv().await {
        // A reply nobody waits for any more (the view went away) is fine to drop.
        match request {
            Request::Run {
                sql,
                first_page,
                reply,
            } => {
                reply.send(server.run(&sql, first_page).await).ok();
            }
            Request::Fetch {
                start,
                count,
                columns,
                reply,
            } => {
                reply.send(server.fetch(start, count, columns).await).ok();
            }
            Request::Count { reply } => {
                reply.send(server.count_rows().await).ok();
            }
            Request::Close { reply } => {
                reply.send(server.close_rows().await).ok();
            }
            Request::Catalog { reply } => {
                reply.send(server.catalog().await).ok();
            }
            Request::Objects { reply } => {
                reply.send(server.objects().await).ok();
            }
            Request::Databases { reply } => {
                reply.send(server.databases().await).ok();
            }
            Request::Columns {
                schema,
                name,
                reply,
            } => {
                reply.send(server.columns(&schema, &name).await).ok();
            }
        }
    }
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
mod server_tests {
    //! Against the servers from `scripts/test-servers.sh`:
    //! `SEQUELIZER_PG_PORT=5517 cargo test -p sequelizer --features server-tests`.

    use std::future::Future;
    use std::time::{Duration, Instant};

    use sequelizer_pg::{Cell, Outcome, Tls};

    use super::{Connection, Target};
    use crate::io::Io;

    fn target() -> Target {
        let port = std::env::var("SEQUELIZER_PG_PORT")
            .expect("server-tests need SEQUELIZER_PG_PORT")
            .parse()
            .expect("a port number");
        Target {
            host: "127.0.0.1".into(),
            port,
            user: "postgres".into(),
            database: "postgres".into(),
            tls: Tls::Require,
            route: None,
            trusted_hosts: Box::default(),
        }
    }

    /// Waits for a future on a throwaway thread, the way GPUI's executor
    /// would: outside tokio.
    fn wait<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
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

    #[test]
    fn a_view_can_query_page_and_cancel_without_tokio() {
        let mut io = Io::start().unwrap();
        let connection = wait(Connection::open(
            &io,
            target(),
            super::Password::Given("sqz".into()),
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
        assert_eq!(error.sql_state(), Some("57014"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));

        drop(connection);
        let quitting = Instant::now();
        io.stop(super::super::io::QUIT_GRACE);
        assert!(quitting.elapsed() < Duration::from_secs(1));
    }
}
