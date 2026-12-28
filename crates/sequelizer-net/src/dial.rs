//! A byte stream to the server: TCP to an address found once, or through
//! what is on the way: an SSH bastion, a proxy, a helper program's port. Connecting and cancelling both dial here, so a
//! cancel request takes the same road as the connection it stops.

use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpSocket, TcpStream};

use sequelizer_engine::way::ProxyKind;
use sequelizer_engine::{ConnectProblem, Engine};

use crate::helper::Held;
use crate::proxy::{self, Login};
use crate::ssh::Tunnel;
use crate::{WayFailure, who};

/// Anything a connection can run over.
pub trait Wire: AsyncRead + AsyncWrite + Unpin + Send + 'static {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Wire for T {}

/// How to reach the server again.
#[derive(Debug, Clone)]
pub enum Dialer {
    /// The address the connection reached, so a cancel needs no lookup.
    Direct(SocketAddr),
    /// A socket on this machine.
    Socket(Arc<str>),
    Tunnel {
        tunnel: Tunnel,
        host: Arc<str>,
        port: u16,
    },
    /// Through the proxy at an address, which finds `host` itself.
    Proxy {
        kind: ProxyKind,
        at: SocketAddr,
        login: Option<Arc<Login>>,
        host: Arc<str>,
        port: u16,
    },
    /// The port a program opened, which runs for as long as this is held.
    Helper(Held),
}

impl Dialer {
    /// Why a connection it made ended before the server let anyone in
    /// (`problem`), where what is on the way knows better, or it is another
    /// server than the `expected` one that answers.
    pub async fn knows_why(&self, problem: ConnectProblem, expected: Engine) -> Option<WayFailure> {
        let may = matches!(
            problem,
            ConnectProblem::HungUp | ConnectProblem::Unreachable | ConnectProblem::Tls
        );
        let told = match self {
            Self::Helper(held) if may => held.complaint().await,
            _ => None,
        };
        match told {
            Some(told) => Some(told),
            None => who::is_another(self, problem, expected).await,
        }
    }

    /// `work`, with the server this reaches; or, where it takes a while and
    /// another than the `expected` one is what answers, that, at once.
    pub async fn unless_another<T>(
        &self,
        expected: Engine,
        work: impl Future<Output = T>,
    ) -> Result<T, WayFailure> {
        let mut work = pin!(work);
        let mut asking = pin!(async {
            tokio::time::sleep(who::PATIENCE).await;
            match who::is_another(self, ConnectProblem::Other, expected).await {
                Some(failure) => failure,
                None => std::future::pending().await,
            }
        });
        std::future::poll_fn(|cx| match work.as_mut().poll(cx) {
            Poll::Ready(done) => Poll::Ready(Ok(done)),
            Poll::Pending => asking.as_mut().poll(cx).map(Err),
        })
        .await
    }
}

/// Why dialling failed.
#[derive(Debug)]
pub enum DialError {
    Network(io::Error),
    /// What is on the way to the server.
    Way(WayFailure),
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(error) => error.fmt(f),
            Self::Way(failure) => f.write_str(&failure.message),
        }
    }
}

impl std::error::Error for DialError {}

impl Dialer {
    /// Built from a copy of the dialer (an address, or a channel handle and
    /// an `Arc`), so the future borrows nothing: a cancel outlives its handle.
    pub fn dial(
        &self,
        timeout: Duration,
    ) -> impl Future<Output = Result<Box<dyn Wire>, DialError>> + Send + 'static {
        let dialer = self.clone();
        async move {
            match dialer {
                Self::Direct(address) => {
                    let stream = within(timeout, tcp(address))
                        .await
                        .map_err(DialError::Network)?;
                    Ok(Box::new(stream) as Box<dyn Wire>)
                }
                Self::Socket(path) => within(timeout, socket(&path))
                    .await
                    .map_err(DialError::Network),
                Self::Tunnel { tunnel, host, port } => {
                    match tokio::time::timeout(timeout, tunnel.open(host, port)).await {
                        Ok(opened) => opened.map_err(DialError::Way),
                        Err(_) => Err(DialError::Network(timed_out())),
                    }
                }
                Self::Proxy {
                    kind,
                    at,
                    login,
                    host,
                    port,
                } => {
                    let stream = within(timeout, tcp(at)).await.map_err(DialError::Network)?;
                    let to = (&*host, port);
                    let through = proxy::through(kind, login.as_deref(), Box::new(stream), to);
                    tokio::time::timeout(timeout, through)
                        .await
                        .unwrap_or_else(|_| Err(DialError::Network(timed_out())))
                }
                Self::Helper(held) => {
                    let addresses = held.addresses();
                    let (stream, _) = first_answering(&addresses, timeout)
                        .await
                        .map_err(DialError::Network)?;
                    Ok(Box::new(stream) as Box<dyn Wire>)
                }
            }
        }
    }
}

/// Every address `host` has, in the order the system gives them.
pub async fn resolve(host: &str, port: u16, timeout: Duration) -> io::Result<Vec<SocketAddr>> {
    let found: Vec<SocketAddr> = within(timeout, async {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    })
    .await?;
    if found.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("failed to lookup address information: {host} has no address"),
        ));
    }
    Ok(found)
}

/// The first of `addresses` that answers, and which one it was.
pub async fn first_answering(
    addresses: &[SocketAddr],
    timeout: Duration,
) -> io::Result<(TcpStream, SocketAddr)> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address to try");
    for address in addresses {
        match within(timeout, tcp(*address)).await {
            Ok(stream) => return Ok((stream, *address)),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// Quiet for this long, a connection is asked whether the server is there.
const QUIET: Duration = Duration::from_secs(60);
/// Unanswered, it is asked again this often, and this many times in all.
const AGAIN: Duration = Duration::from_secs(10);
const ASKED: u32 = 6;

/// A TCP connection with keepalive on: a connection can sit idle for hours
/// between statements. A server that went away is noticed in two minutes,
/// where the system's own times take over two hours, and a router on the
/// way sees it used, so doesn't forget it.
async fn tcp(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    let asks = TcpKeepalive::new()
        .with_time(QUIET)
        .with_interval(AGAIN)
        .with_retries(ASKED);
    SockRef::from(&socket).set_tcp_keepalive(&asks)?;
    let stream = socket.connect(address).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// The socket at `path`, on this machine.
#[cfg(unix)]
async fn socket(path: &str) -> io::Result<Box<dyn Wire>> {
    Ok(Box::new(tokio::net::UnixStream::connect(path).await?))
}

#[cfg(not(unix))]
async fn socket(_: &str) -> io::Result<Box<dyn Wire>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "a socket's path is only for macOS and Linux",
    ))
}

async fn within<T>(timeout: Duration, work: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::time::timeout(timeout, work)
        .await
        .unwrap_or_else(|_| Err(timed_out()))
}

pub(crate) fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "connection timed out")
}

#[cfg(test)]
mod tests {
    use socket2::SockRef;
    use tokio::net::TcpListener;

    use super::{AGAIN, ASKED, QUIET, tcp};

    /// Left to the system, the first question comes after two hours.
    #[tokio::test]
    async fn a_quiet_connection_is_asked_after_within_two_minutes() {
        let server = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let stream = tcp(server.local_addr().unwrap()).await.unwrap();
        let socket = SockRef::from(&stream);
        assert!(socket.keepalive().unwrap());
        assert_eq!(socket.tcp_keepalive_time().unwrap(), QUIET);
        assert_eq!(socket.tcp_keepalive_interval().unwrap(), AGAIN);
        assert_eq!(socket.tcp_keepalive_retries().unwrap(), ASKED);
        assert!((QUIET + AGAIN * ASKED).as_secs() <= 120);
    }
}
