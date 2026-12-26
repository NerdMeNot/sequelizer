//! Reaching a database's server, whichever engine answers there: finding
//! its address, dialling it or an SSH bastion on the way ([`Road`]), and
//! agreeing on TLS ([`tls`]). Each step says how it went, for the
//! connection screens.

pub mod dial;
pub mod rds;
pub mod ssh;
pub mod tls;

use std::fmt::Display;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sequelizer_engine::address::is_socket;
use sequelizer_engine::{Checked, ConnectProblem, HostKey, Level, Route, SshKey, Step};

use dial::{DialError, Dialer, Wire};
use ssh::{Door, SshFailure, Tunnel};

/// Where reports of each step go. The silent connect drops them.
pub type Report<'r> = &'r mut (dyn FnMut(Checked) + Send);

/// The way to a server. What is secret is only borrowed.
#[derive(Clone, Copy)]
pub struct Road<'a> {
    /// Its name or address, or the path of its socket.
    pub host: &'a str,
    pub port: u16,
    /// Through an SSH bastion, if set.
    pub route: Option<&'a Route>,
    /// Bastion host keys the person trusted in Sequelizer: the only ones
    /// accepted, each from its own server.
    pub trusted_hosts: &'a [HostKey],
    /// Unlocks the route's key file when it has a passphrase, or is the
    /// login's password ([`sequelizer_engine::SshKey::Password`]).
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
        let timeout = self.timeout;
        if self.route.is_none() && is_socket(self.host) {
            return self.open_socket(report).await;
        }
        let (first_host, first_port) = self
            .route
            .and_then(|route| route.servers().next())
            .unwrap_or((self.host, self.port));

        let started = Instant::now();
        let addresses = dial::resolve(first_host, first_port, timeout)
            .await
            .map_err(DialError::Network);
        let addresses = finish(
            report,
            Step::Dns,
            started,
            addresses,
            (|| first_host.to_owned(), said),
            |found| (Level::Ok, lookup_detail(first_host, found)),
        )?;

        let (stream, dialer): (Box<dyn Wire>, Dialer) = if let Some(route) = self.route {
            let started = Instant::now();
            let session = async {
                let (stream, _) = dial::first_answering(&addresses, timeout)
                    .await
                    .map_err(DialError::Network)?;
                tokio::time::timeout(timeout, self.sign_in(route, Box::new(stream)))
                    .await
                    .map_err(|_| DialError::Network(dial::timed_out()))?
                    .map_err(DialError::Ssh)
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
            let started = Instant::now();
            let stream = dialer.dial(timeout).await;
            let from_bastion = || format!("{} from the bastion", self.server());
            let stream = finish(
                report,
                Step::Tcp,
                started,
                stream,
                (from_bastion, said),
                |_| (Level::Ok, from_bastion()),
            )?;
            (stream, dialer)
        } else {
            let started = Instant::now();
            let reached = dial::first_answering(&addresses, timeout)
                .await
                .map_err(DialError::Network);
            let (stream, address) = finish(
                report,
                Step::Tcp,
                started,
                reached,
                (|| format!("{}:{}", self.host, self.port), said),
                |(_, at)| (Level::Ok, format!("{}:{}", self.host, at.port())),
            )?;
            (Box::new(stream), Dialer::Direct(address))
        };
        Ok((stream, dialer))
    }

    /// Signs in to the bastion, through the one before it if there is
    /// one. `stream` is to the first of them.
    async fn sign_in(
        &self,
        route: &Route,
        stream: Box<dyn Wire>,
    ) -> Result<(Tunnel, String), SshFailure> {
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
            return Err(SshFailure::new(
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
            SshFailure::new(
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
            (io::ErrorKind::Other, "odd", ConnectProblem::Other),
        ] {
            assert_eq!(of(kind, text), problem, "{text}");
        }
    }
}
