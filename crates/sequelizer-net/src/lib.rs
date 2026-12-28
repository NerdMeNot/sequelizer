//! Reaching a database's server, whichever engine answers there: finding
//! its address, dialling it or what is on the way ([`Road`]: an SSH
//! bastion, a proxy, a program that opens a port), and agreeing on TLS
//! ([`tls`]). Each step says how it went, for the
//! connection screens.

pub mod cluster;
pub mod dial;
pub mod helper;
pub mod proxy;
pub mod rds;
pub mod ssh;
pub mod tls;
mod who;

use std::fmt::Display;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sequelizer_engine::address::is_socket;
use sequelizer_engine::way::{Helper, Proxy, Way};
use sequelizer_engine::{Checked, ConnectProblem, HostKey, Level, Route, SshKey, Step};

use dial::{DialError, Dialer, Wire};
use helper::{Held, Helpers};
use proxy::Login;
use ssh::{Door, Tunnel};

/// Where reports of each step go. The silent connect drops them.
pub type Report<'r> = &'r mut (dyn FnMut(Checked) + Send);

/// The way to a server. What is secret is only borrowed.
#[derive(Clone, Copy)]
pub struct Road<'a> {
    /// Its name or address, or the path of its socket.
    pub host: &'a str,
    pub port: u16,
    /// What it goes through, if anything.
    pub way: Option<&'a Way>,
    /// The helper programs that run already, to share one with.
    pub helpers: Option<&'a Helpers>,
    /// Bastion host keys the person trusted in Sequelizer: the only ones
    /// accepted, each from its own server.
    pub trusted_hosts: &'a [HostKey],
    /// Unlocks the route's key file when it has a passphrase, or is the
    /// login's password ([`sequelizer_engine::SshKey::Password`]), or the
    /// proxy's.
    pub ssh_passphrase: Option<&'a str>,
    /// The text of a key copied into Sequelizer (`SshKey::Kept`).
    pub ssh_key: Option<&'a str>,
    pub timeout: Duration,
}

impl std::fmt::Debug for Road<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Its key and passphrase are secrets: never print them.
        f.debug_struct("Road")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Road<'_> {
    /// Takes it, saying how each step went.
    pub async fn reach(&self, report: Report<'_>) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        match self.way {
            None if is_socket(self.host) => self.open_socket(report).await,
            None => self.go_directly(report).await,
            Some(Way::Bastion(route)) => self.by_bastion(route, report).await,
            Some(Way::Proxy(proxy)) => self.by_proxy(proxy, report).await,
            Some(Way::Helper(helper)) => self.by_helper(helper, report).await,
        }
    }

    /// Finds the first host's addresses.
    async fn look_up(
        &self,
        host: &str,
        port: u16,
        report: Report<'_>,
    ) -> Result<Vec<SocketAddr>, DialError> {
        let started = Instant::now();
        let addresses = dial::resolve(host, port, self.timeout)
            .await
            .map_err(DialError::Network);
        finish(
            report,
            Step::Dns,
            started,
            addresses,
            (|| host.to_owned(), said),
            |found| (Level::Ok, lookup_detail(host, found)),
        )
    }

    async fn go_directly(&self, report: Report<'_>) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let addresses = self.look_up(self.host, self.port, report).await?;
        let started = Instant::now();
        let reached = dial::first_answering(&addresses, self.timeout)
            .await
            .map_err(DialError::Network);
        let (stream, address) = finish(
            report,
            Step::Tcp,
            started,
            reached,
            (|| self.server(), said),
            |(_, at)| (Level::Ok, format!("{}:{}", self.host, at.port())),
        )?;
        Ok((Box::new(stream), Dialer::Direct(address)))
    }

    async fn by_bastion(
        &self,
        route: &Route,
        report: Report<'_>,
    ) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let timeout = self.timeout;
        let (host, port) = route.servers().next().unwrap_or((&route.host, route.port));
        let addresses = self.look_up(host, port, report).await?;
        let started = Instant::now();
        let session = async {
            let (stream, _) = dial::first_answering(&addresses, timeout)
                .await
                .map_err(DialError::Network)?;
            tokio::time::timeout(timeout, self.sign_in(route, Box::new(stream)))
                .await
                .map_err(|_| DialError::Network(dial::timed_out()))?
                .map_err(DialError::Way)
        }
        .await;
        // The step's words are a copy of how it signed in: shown, not kept.
        let (tunnel, _) = finish(
            report,
            Step::Ssh,
            started,
            session,
            (
                || format!("{}:{} as {}", route.host, route.port, route.user),
                said,
            ),
            |(_, how)| (Level::Ok, how.clone()),
        )?;
        let dialer = Dialer::Tunnel {
            tunnel,
            host: Arc::from(self.host),
            port: self.port,
        };
        self.go_on(dialer, "from the bastion", report).await
    }

    /// The proxy is reached first, to tell one that is down from a
    /// database that is.
    async fn by_proxy(
        &self,
        proxy: &Proxy,
        report: Report<'_>,
    ) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let addresses = self.look_up(&proxy.host, proxy.port, report).await?;
        let started = Instant::now();
        let reached = dial::first_answering(&addresses, self.timeout)
            .await
            .map_err(DialError::Network);
        let at = || format!("{}:{}", proxy.host, proxy.port);
        let (_, at) = finish(report, Step::Through, started, reached, (at, said), |_| {
            (Level::Ok, at())
        })?;
        let login = proxy.user.as_ref().map(|user| {
            // The connection's own: it goes through the proxy again.
            Arc::new(Login {
                user: user.clone(),
                password: self.ssh_passphrase.unwrap_or_default().into(),
            })
        });
        let dialer = Dialer::Proxy {
            kind: proxy.kind,
            at,
            login,
            host: Arc::from(self.host),
            port: self.port,
        };
        self.go_on(dialer, "through the proxy", report).await
    }

    async fn by_helper(
        &self,
        helper: &Helper,
        report: Report<'_>,
    ) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let started = Instant::now();
        // It has a patience of its own: signing in to a cloud takes longer
        // than reaching a server.
        let held = Held::reach(self.helpers, helper, self.host, self.port).await;
        let program = || helper.program().to_owned();
        let held = finish(
            report,
            Step::Through,
            started,
            held.map_err(DialError::Way),
            (program, said),
            |_| (Level::Ok, program()),
        )?;
        self.go_on(Dialer::Helper(held), "through its port here", report)
            .await
    }

    /// Reaches the server from what is on the way to it; `from`: said
    /// after its address.
    async fn go_on(
        &self,
        dialer: Dialer,
        from: &str,
        report: Report<'_>,
    ) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let started = Instant::now();
        let stream = dialer.dial(self.timeout).await;
        let whence = || format!("{} {from}", self.server());
        let stream = finish(report, Step::Tcp, started, stream, (whence, said), |_| {
            (Level::Ok, whence())
        })?;
        Ok((stream, dialer))
    }

    /// Signs in to the bastion, through the one before it if there is
    /// one. `stream` is to the first of them.
    async fn sign_in(
        &self,
        route: &Route,
        stream: Box<dyn Wire>,
    ) -> Result<(Tunnel, String), WayFailure> {
        let bastion = Door {
            host: &route.host,
            port: route.port,
            user: &route.user,
            key: &route.key,
            kept: self.ssh_key,
            passphrase: self.ssh_passphrase,
            trusted: self.trusted_hosts,
        };
        let Some(jump) = &route.jump else {
            return ssh::open(&bastion, stream, None).await;
        };
        if route.key == SshKey::Password {
            // It is the second one's: the first has no business with it.
            return Err(WayFailure::new(
                ConnectProblem::SshKeysOnly,
                "a password isn't sent to a bastion on the way to another",
            ));
        }
        let first = Door {
            host: &jump.host,
            port: jump.port,
            user: &jump.user,
            ..bastion
        };
        let (tunnel, how) = ssh::open(&first, stream, None).await?;
        let onward = tunnel.open(Arc::from(&*route.host), route.port);
        let stream = onward.await.map_err(|failure| {
            let (host, port) = (&route.host, route.port);
            WayFailure::new(
                ConnectProblem::SshJump,
                format!("{host}:{port} from {}: {}", jump.host, failure.message),
            )
        })?;
        let (tunnel, then) = ssh::open(&bastion, stream, Some(tunnel)).await?;
        Ok((tunnel, format!("{how}, then {then}")))
    }

    /// The server's address as it is dialled.
    fn server(&self) -> String {
        if is_socket(self.host) {
            self.host.to_owned()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// A socket on this machine: nothing to look up.
    async fn open_socket(&self, report: Report<'_>) -> Result<(Box<dyn Wire>, Dialer), DialError> {
        let started = Instant::now();
        let dialer = Dialer::Socket(Arc::from(self.host));
        let opened = dialer.dial(self.timeout).await;
        let at = || self.server();
        let stream = finish(report, Step::Tcp, started, opened, (at, said), |_| {
            (Level::Ok, at())
        })?;
        Ok((stream, dialer))
    }
}

/// Why what is on the way to the server could not be used.
#[derive(Debug)]
pub struct WayFailure {
    pub problem: ConnectProblem,
    pub message: Box<str>,
    /// The bastion's key, when it is the problem.
    pub host_key: Option<HostKey>,
}

impl WayFailure {
    pub(crate) fn new(problem: ConnectProblem, message: impl Into<Box<str>>) -> Self {
        Self {
            problem,
            message: message.into(),
            host_key: None,
        }
    }
}

/// Reports a step's outcome and passes the value on. `words`: what was
/// tried, said when it fails (the host looked up, the port dialled), and
/// the failure's own words.
pub fn finish<T, E>(
    report: Report<'_>,
    step: Step,
    started: Instant,
    outcome: Result<T, E>,
    (tried, failed): (impl FnOnce() -> String, impl FnOnce(&E) -> String),
    detail: impl FnOnce(&T) -> (Level, String),
) -> Result<T, E> {
    let took = started.elapsed();
    let (level, text, error) = match &outcome {
        Ok(value) => {
            let (level, text) = detail(value);
            (level, text, None)
        }
        Err(error) => (Level::Failed, tried(), Some(failed(error).into())),
    };
    report(Checked {
        step,
        level,
        detail: text.into(),
        error,
        took,
    });
    outcome
}

fn said<E: Display>(error: &E) -> String {
    error.to_string()
}

fn lookup_detail(host: &str, found: &[SocketAddr]) -> String {
    let first = found.first().map(SocketAddr::ip);
    match first {
        Some(ip) if ip.to_string() == host => format!("{host} (an address: nothing to look up)"),
        Some(ip) => format!("{host} → {ip}"),
        None => host.to_owned(),
    }
}

/// Why the network failed, for the connection screens.
#[must_use]
pub fn from_io(error: &io::Error) -> ConnectProblem {
    match error.kind() {
        io::ErrorKind::TimedOut => ConnectProblem::TimedOut,
        io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::AddrNotAvailable => ConnectProblem::Unreachable,
        // A failed name lookup has no kind of its own; the resolver's
        // message is the only sign.
        _ if error.to_string().contains("lookup address") => ConnectProblem::UnknownHost,
        // No socket there: the server that makes it isn't running.
        io::ErrorKind::NotFound => ConnectProblem::Unreachable,
        io::ErrorKind::UnexpectedEof => ConnectProblem::HungUp,
        _ => ConnectProblem::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_failures_are_told_apart() {
        let of = |kind, text: &str| from_io(&io::Error::new(kind, text.to_owned()));
        for (kind, text, problem) in [
            (
                io::ErrorKind::TimedOut,
                "timed out",
                ConnectProblem::TimedOut,
            ),
            (
                io::ErrorKind::ConnectionRefused,
                "refused",
                ConnectProblem::Unreachable,
            ),
            (
                io::ErrorKind::Other,
                "failed to lookup address information: nodename",
                ConnectProblem::UnknownHost,
            ),
            (
                io::ErrorKind::NotFound,
                "No such file or directory",
                ConnectProblem::Unreachable,
            ),
            (io::ErrorKind::UnexpectedEof, "eof", ConnectProblem::HungUp),
            (io::ErrorKind::Other, "odd", ConnectProblem::Other),
        ] {
            assert_eq!(of(kind, text), problem, "{text}");
        }
    }
}
