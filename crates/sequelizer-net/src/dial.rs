//! A byte stream to the server: TCP to an address found once, or a tunnel
//! through the SSH bastion. Connecting and cancelling both dial here, so a
//! cancel request takes the same road as the connection it stops.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpSocket, TcpStream};

use crate::ssh::{SshFailure, Tunnel};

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
}

/// Why dialling failed.
#[derive(Debug)]
pub enum DialError {
    Network(io::Error),
    Ssh(SshFailure),
}

impl std::fmt::Display for DialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Network(error) => error.fmt(f),
            Self::Ssh(failure) => f.write_str(&failure.message),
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
                        Ok(opened) => opened.map_err(DialError::Ssh),
                        Err(_) => Err(DialError::Network(timed_out())),
                    }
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

/// A TCP connection with keepalive on: a connection can sit idle for hours
/// between statements, and keepalive notices a peer that went away.
async fn tcp(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_keepalive(true)?;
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
