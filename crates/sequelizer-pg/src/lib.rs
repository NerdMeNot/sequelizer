//! PostgreSQL for Sequelizer.
//!
//! [`Server::connect`] opens one connection, checks the version and gives
//! the engine's [`Capabilities`]. [`Server::catalog`] reads what the
//! assistant needs to know (tables, columns, foreign keys, comments, row
//! estimates) in one pipelined round trip, and [`Server::fingerprint`] says
//! cheaply whether that has changed since it was cached.
//!
//! The AI reaches the database only through [`AiSession`]: a read-only
//! session over the connection's own login, which can read and nothing
//! else whatever that login may do. See the [`ai`] module for how that is
//! enforced.
//!
//! Everything here is `async` on tokio: call it from a background task,
//! inside a tokio runtime, never from the UI thread.

pub mod ai;
pub mod atlas;
mod catalog;
mod connect;
pub mod ddl;
pub mod drafted;
pub mod edit;
mod explain;
mod fits;
pub mod health;
pub mod import;
pub mod keyset;
pub mod monitor;
pub mod object;
mod objects;
pub mod optimise;
mod origins;
mod overview;
pub mod owner;
mod personal;
mod problem;
mod quote;
pub mod results;
mod sessions;
pub mod table;
pub mod table_overview;
mod tls;
mod url;
pub mod values;
pub mod whole;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use sequelizer_engine::way::Way;
use sequelizer_engine::{Capabilities, Engine, Version};
use sequelizer_net::helper::Helpers;
use tokio::task::JoinHandle;
use tokio_postgres::config::{ChannelBinding, SslMode};
use tokio_postgres::{Client, NoTls};

pub use ai::{AiSession, Limits, Refused, Rows};
pub use connect::{Report, Tested, test};
pub use objects::{column_privilege_check, columns_sql, open_sql};
pub use origins::{Named, Origin};
pub use overview::trouble_sql;
pub use results::{Cell, Outcome, Page, ResultColumn, RowsOpen};
pub use sequelizer_net::tls::{ClientCert, Tls, TlsFiles};
pub use url::{parse_url, read_address, url_of};

/// "must be owner of table refunds" is about `refunds`.
fn named(message: &str) -> Option<&str> {
    let object = message
        .strip_prefix("must be owner of ")
        .or_else(|| message.strip_prefix("permission denied for "))?;
    [
        "table ",
        "view ",
        "materialized view ",
        "sequence ",
        "relation ",
    ]
    .into_iter()
    .find_map(|kind| object.strip_prefix(kind))
}

/// What can go wrong talking to PostgreSQL.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}", server_message(.0))]
    Postgres(Box<tokio_postgres::Error>),
    #[error(transparent)]
    Unsupported(#[from] sequelizer_engine::Unsupported),
    #[error("TLS: {0}")]
    Tls(Box<rustls::Error>),
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error("the server sent {0}, which this build cannot read")]
    Unexpected(Box<str>),
    /// What was typed or pasted isn't an address, and why.
    #[error("{0}")]
    Address(Box<str>),
    /// COMMIT, of a transaction in which a statement had failed.
    #[error(
        "nothing was committed: a statement had failed in this transaction, so the server rolled all of it back"
    )]
    RolledBack,
    /// The password couldn't be had where the connection says it is: none
    /// typed, nothing in libpq's files, or its command failed.
    #[error("{0}")]
    Password(Box<str>),
    /// Finding or reaching the host failed, or it took too long.
    #[error("{0}")]
    Network(Box<std::io::Error>),
    /// What is on the way to the server could not be used.
    #[error("{}", .0.message)]
    Way(Box<sequelizer_net::WayFailure>),
    /// A plan was asked for a statement with parameters ($1…), which
    /// only a generic plan (PostgreSQL 16+) can take.
    #[error(
        "the statement has {0} parameter(s) ($1…): put values in their place to plan it \
         (PostgreSQL 16 and later can plan it without them)"
    )]
    Parameters(usize),
    /// A change can't be tried, in words for the person.
    #[error(transparent)]
    CantTry(Box<optimise::CantTry>),
}

impl From<results::PageTooLarge> for Error {
    fn from(error: results::PageTooLarge) -> Self {
        Self::Unexpected(error.to_string().into())
    }
}

impl Error {
    /// The connection was lost, rather than the statement refused or
    /// failed: a new connection may well work.
    #[must_use]
    pub fn lost(&self) -> bool {
        match self {
            Self::Postgres(error) => error.is_closed(),
            Self::Network(_) => true,
            _ => false,
        }
    }

    /// The server's SQLSTATE, when the server reported the error.
    #[must_use]
    pub fn sql_state(&self) -> Option<&str> {
        match self {
            Self::Postgres(error) => error.code().map(tokio_postgres::error::SqlState::code),
            _ => None,
        }
    }

    /// The login may not do what was asked.
    #[must_use]
    pub fn not_allowed(&self) -> bool {
        self.sql_state() == Some(tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE.code())
    }

    /// The table (or view, or sequence) the login may not touch, when the
    /// server names one: its message is all it says it in, so a server
    /// that speaks another language names none.
    #[must_use]
    pub fn not_allowed_on(&self) -> Option<&str> {
        let Self::Postgres(error) = self else {
            return None;
        };
        let message = error
            .as_db_error()
            .filter(|_| self.not_allowed())?
            .message();
        named(message)
    }

    /// The server's hint for fixing the problem, when it gave one
    /// ("Perhaps you meant to reference the column …").
    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        let Self::Postgres(error) = self else {
            return None;
        };
        error.as_db_error()?.hint()
    }

    /// Where in the statement the server found the problem, when it says:
    /// a count of characters (not bytes) from the start of the text that
    /// was sent, from 0.
    #[must_use]
    pub fn position(&self) -> Option<usize> {
        let Self::Postgres(error) = self else {
            return None;
        };
        match error.as_db_error()?.position()? {
            // The server counts characters from 1.
            tokio_postgres::error::ErrorPosition::Original(n) => {
                usize::try_from(*n).ok()?.checked_sub(1)
            }
            tokio_postgres::error::ErrorPosition::Internal { .. } => None,
        }
    }
}

impl Error {
    /// The SSH bastion's host key fingerprint, when connecting stopped
    /// because it isn't trusted here (not known yet, or changed): what the
    /// person checks before trusting.
    #[must_use]
    pub fn unknown_host_key(&self) -> Option<&sequelizer_engine::HostKey> {
        match self {
            Self::Way(failure)
                if matches!(
                    failure.problem,
                    sequelizer_engine::ConnectProblem::SshHostUnknown
                        | sequelizer_engine::ConnectProblem::SshHostChanged
                ) =>
            {
                failure.host_key.as_ref()
            }
            _ => None,
        }
    }
}

impl From<tokio_postgres::Error> for Error {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::Postgres(Box::new(error))
    }
}

impl From<optimise::CantTry> for Error {
    fn from(why: optimise::CantTry) -> Self {
        Self::CantTry(Box::new(why))
    }
}

impl From<rustls::Error> for Error {
    fn from(error: rustls::Error) -> Self {
        Self::Tls(Box::new(error))
    }
}

/// The server's own words when it sent an error, not "db error".
fn server_message(error: &tokio_postgres::Error) -> String {
    error.as_db_error().map_or_else(
        || with_causes(error),
        |db| match db.detail() {
            Some(detail) => format!("{} ({})", db.message(), detail),
            None => db.message().to_owned(),
        },
    )
}

/// An error's words followed by its causes', so "invalid configuration"
/// says which: "invalid configuration: password missing".
fn with_causes(error: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(error.source(), |e| e.source())
        .fold(error.to_string(), |text, cause| format!("{text}: {cause}"))
}

pub type Result<T> = std::result::Result<T, Error>;

/// Where and how to connect. The password comes from the Keychain and is
/// only borrowed here; it is never kept.
#[derive(Debug, Clone, Copy)]
pub struct ConnectOptions<'a> {
    /// Its name or address, or the folder its socket is in.
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub database: &'a str,
    pub password: Option<&'a str>,
    pub tls: Tls,
    pub connect_timeout: Duration,
    /// What it goes through, if anything: an SSH bastion, a proxy, a
    /// program that opens a port.
    pub way: Option<&'a Way>,
    /// The helper programs that run already, to share one with.
    pub helpers: Option<&'a Helpers>,
    /// Bastion host keys the person trusted in Sequelizer, as SHA256
    /// fingerprints: the only ones accepted.
    pub trusted_hosts: &'a [sequelizer_engine::HostKey],
    /// Unlocks the bastion's key file when it has a passphrase, or is the
    /// bastion's or the proxy's password. Borrowed,
    /// like the password, and never kept.
    pub ssh_passphrase: Option<&'a str>,
    /// The text of a key copied into Sequelizer (`SshKey::Kept`). Borrowed,
    /// like the password, and never kept.
    pub ssh_key: Option<&'a str>,
    /// Refuse to sign in without SCRAM channel binding. Otherwise it is
    /// used whenever TLS is on and the server offers it.
    pub channel_binding_required: bool,
    /// The CA file and client certificate chosen for TLS, if any.
    pub tls_files: Option<&'a TlsFiles>,
}

impl<'a> ConnectOptions<'a> {
    /// Port 5432, certificate checked, a 10 s connect timeout.
    #[must_use]
    pub const fn new(host: &'a str, user: &'a str, database: &'a str) -> Self {
        Self {
            host,
            port: 5432,
            user,
            database,
            password: None,
            tls: Tls::VerifyFull,
            connect_timeout: Duration::from_secs(10),
            way: None,
            helpers: None,
            trusted_hosts: &[],
            ssh_passphrase: None,
            ssh_key: None,
            channel_binding_required: false,
            tls_files: None,
        }
    }

    /// With the CA file and client certificate chosen for TLS.
    #[must_use]
    pub const fn with_tls_files(self, files: &'a TlsFiles) -> Self {
        Self {
            tls_files: Some(files),
            ..self
        }
    }

    /// Signing in must use SCRAM channel binding, which needs TLS.
    #[must_use]
    pub const fn with_channel_binding_required(self) -> Self {
        Self {
            channel_binding_required: true,
            ..self
        }
    }

    #[must_use]
    pub const fn with_way(self, way: &'a Way) -> Self {
        Self {
            way: Some(way),
            ..self
        }
    }

    /// The helper programs that run already.
    #[must_use]
    pub const fn with_helpers(self, helpers: &'a Helpers) -> Self {
        Self {
            helpers: Some(helpers),
            ..self
        }
    }

    /// The text of the bastion's key, copied into Sequelizer.
    #[must_use]
    pub const fn with_ssh_key(self, key: &'a str) -> Self {
        Self {
            ssh_key: Some(key),
            ..self
        }
    }

    /// The passphrase of the route's key file.
    #[must_use]
    pub const fn with_ssh_passphrase(self, passphrase: &'a str) -> Self {
        Self {
            ssh_passphrase: Some(passphrase),
            ..self
        }
    }

    #[must_use]
    pub const fn with_trusted_hosts(self, trusted_hosts: &'a [sequelizer_engine::HostKey]) -> Self {
        Self {
            trusted_hosts,
            ..self
        }
    }

    #[must_use]
    pub const fn with_port(self, port: u16) -> Self {
        Self { port, ..self }
    }

    #[must_use]
    pub const fn with_user(self, user: &'a str) -> Self {
        Self { user, ..self }
    }

    #[must_use]
    pub const fn with_password(self, password: &'a str) -> Self {
        Self {
            password: Some(password),
            ..self
        }
    }

    #[must_use]
    pub const fn with_tls(self, tls: Tls) -> Self {
        Self { tls, ..self }
    }

    /// As it is connected with: PostgreSQL never encrypts a socket, which
    /// nobody but its machine can read.
    fn settled(self) -> Self {
        if sequelizer_engine::address::is_socket(self.host) {
            self.with_tls(Tls::Off)
        } else {
            self
        }
    }
}

/// One open connection to a PostgreSQL server.
pub struct Server {
    client: Client,
    /// How the connection was secured and reached, so a cancel request
    /// goes the same way.
    tls: Tls,
    tls_files: Option<TlsFiles>,
    host: Box<str>,
    dialer: sequelizer_net::dial::Dialer,
    /// The result being browsed, if any: see [`results`].
    open: Option<results::Open>,
    /// The last query wrote, so it was finished: only its first rows are
    /// here.
    finished: bool,
    /// How many rows were kept of a statement that gave more than is.
    held: Option<u64>,
    /// The person's session is inside a transaction block they began, as
    /// of their last statement: reads the app makes on its own then go in
    /// a savepoint, so their failure never aborts the person's work.
    in_transaction: bool,
    /// A statement in the person's transaction failed: the server takes
    /// nothing but its end.
    failed: bool,
    /// Drives the socket. Kept so the task is owned, not dropped by
    /// accident; it ends by itself when `client` is dropped.
    driver: JoinHandle<std::result::Result<(), tokio_postgres::Error>>,
    /// Becomes true once the socket ended: see [`Server::ended`].
    ended: tokio::sync::watch::Receiver<bool>,
    version: Version,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("version", &self.version)
            .field("open", &!self.driver.is_finished())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// Connects, then refuses a server older than Sequelizer supports.
    pub async fn connect(options: &ConnectOptions<'_>) -> Result<Self> {
        Self::connect_saying(options, &mut |_| {}).await
    }

    /// [`Self::connect`], saying how each step went.
    pub async fn connect_saying(options: &ConnectOptions<'_>, report: Report<'_>) -> Result<Self> {
        let opened = connect::open(options, report).await?;
        Ok(Self {
            client: opened.client,
            tls: options.settled().tls,
            tls_files: options.tls_files.cloned(),
            host: options.host.into(),
            dialer: opened.dialer,
            open: None,
            finished: false,
            held: None,
            in_transaction: false,
            failed: false,
            driver: opened.driver,
            ended: opened.ended,
            version: opened.version,
        })
    }

    /// The person's transaction, as of their last statement.
    #[must_use]
    pub const fn transaction(&self) -> sequelizer_engine::Transaction {
        match (self.in_transaction, self.failed) {
            (false, _) => sequelizer_engine::Transaction::Idle,
            (true, false) => sequelizer_engine::Transaction::Open,
            (true, true) => sequelizer_engine::Transaction::Failed,
        }
    }

    /// A handle that stops whatever this connection is running, from any
    /// task, while the connection itself is busy awaiting the statement.
    #[must_use]
    pub fn canceller(&self) -> Canceller {
        Canceller {
            token: self.client.cancel_token(),
            tls: self.tls,
            tls_files: self.tls_files.clone(),
            host: Arc::from(&*self.host),
            dialer: self.dialer.clone(),
        }
    }

    #[must_use]
    pub const fn version(&self) -> Version {
        self.version
    }

    /// What this server can do, decided once for its version.
    #[must_use]
    pub const fn capabilities(&self) -> Capabilities {
        Engine::Postgres.capabilities(self.version)
    }

    /// Whether the connection is still open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.client.is_closed()
    }

    /// Becomes true once the connection's socket ended (the server went
    /// away, the network or a tunnel dropped), so whoever holds it can
    /// tell at once rather than at the next statement. Nothing is polled:
    /// it changes when the socket's task ends.
    #[must_use]
    pub fn ended(&self) -> tokio::sync::watch::Receiver<bool> {
        // A receiver is a cheap handle on the one channel.
        self.ended.clone()
    }
}

/// Stops the statement a connection is running. PostgreSQL takes the
/// request on a new connection, so it never waits behind the statement.
/// The statement then fails with SQLSTATE 57014 (`query_canceled`); a
/// connection that is idle ignores the request.
#[derive(Clone)]
pub struct Canceller {
    token: tokio_postgres::CancelToken,
    tls: Tls,
    tls_files: Option<TlsFiles>,
    host: Arc<str>,
    dialer: sequelizer_net::dial::Dialer,
}

impl fmt::Debug for Canceller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The token holds the backend's secret key: never print it.
        f.debug_struct("Canceller")
            .field("tls", &self.tls)
            .finish_non_exhaustive()
    }
}

impl Canceller {
    /// Built from copies of the handle's parts (pointers and an address),
    /// so the future borrows nothing and outlives the handle.
    pub fn cancel(&self) -> impl Future<Output = Result<()>> + Send + 'static {
        let token = self.token.clone();
        let dialer = self.dialer.clone();
        let connect = match self.tls {
            Tls::Off => None,
            Tls::Require | Tls::VerifyFull => Some(
                tls::Connector::new(self.tls == Tls::VerifyFull, self.tls_files.as_ref())
                    .map_err(Error::from)
                    .and_then(|connector| {
                        connector
                            .connect_to(&self.host, None)
                            .map_err(|error| Error::Unexpected(error.to_string().into()))
                    }),
            ),
        };
        async move {
            let stream = dialer.dial(Duration::from_secs(10)).await?;
            match connect {
                None => token.cancel_query_raw(stream, NoTls).await?,
                Some(connect) => token.cancel_query_raw(stream, connect?).await?,
            }
            Ok(())
        }
    }
}

fn pg_config(options: &ConnectOptions<'_>) -> tokio_postgres::Config {
    // tokio_postgres::Config is built through `&mut` setters; it owns copies
    // of the strings, which the driver needs for the life of the connection.
    let mut config = tokio_postgres::Config::new();
    config
        .host(options.host)
        .port(options.port)
        .user(options.user)
        .dbname(options.database)
        .application_name("Sequelizer")
        .connect_timeout(options.connect_timeout)
        .ssl_mode(match options.tls {
            Tls::Off => SslMode::Disable,
            Tls::Require | Tls::VerifyFull => SslMode::Require,
        });
    if let Some(password) = options.password {
        config.password(password);
    }
    if options.channel_binding_required {
        config.channel_binding(ChannelBinding::Require);
    }
    config
}

/// No parameters, with `'static` lifetimes: an inline `&[]` leaves rustc
/// unable to prove a connecting future `Send` for every lifetime.
pub(crate) const NO_PARAMS: &[(
    &(dyn tokio_postgres::types::ToSql + Sync),
    tokio_postgres::types::Type,
)] = &[];

async fn server_version(client: &Client) -> Result<Version> {
    let row = client
        .query_typed_one("SELECT current_setting('server_version_num')", NO_PARAMS)
        .await?;
    let text: &str = row.try_get(0)?;
    parse_version_num(text)
}

/// `server_version_num` is `MMmmmm` from PostgreSQL 10 on: 160004 is 16.4.
fn parse_version_num(text: &str) -> Result<Version> {
    let unexpected = || Error::Unexpected(format!("server_version_num {text:?}").into());
    let number: u32 = text.trim().parse().map_err(|_| unexpected())?;
    let major = u16::try_from(number / 10_000).map_err(|_| unexpected())?;
    let minor = u16::try_from(number % 10_000).map_err(|_| unexpected())?;
    Ok(Version::new(major, minor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_numbers_read_as_major_and_minor() {
        assert_eq!(parse_version_num("160004").unwrap(), Version::new(16, 4));
        assert_eq!(parse_version_num("140012").unwrap(), Version::new(14, 12));
        assert!(parse_version_num("sixteen").is_err());
        assert!(parse_version_num("99999999999").is_err());
    }

    fn is_send<T: Send>(_: &T) {}

    #[expect(
        dead_code,
        reason = "type-checked only: there is no server to cancel on"
    )]
    fn cancelling_can_be_spawned(canceller: &Canceller) {
        is_send(&canceller.cancel());
    }

    /// Compiles only if connecting and cancelling can be spawned on the IO
    /// runtime: a `'static` bound in the TLS impl once made them not `Send`.
    #[test]
    fn connecting_can_be_spawned() {
        let options = ConnectOptions::new("localhost", "user", "database");
        let connecting = Server::connect(&options);
        is_send(&connecting);
        drop(connecting);
    }

    #[test]
    fn errors_stay_small() {
        assert!(size_of::<Error>() <= 3 * size_of::<usize>());
    }
}
