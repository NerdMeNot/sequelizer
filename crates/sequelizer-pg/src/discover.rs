//! "Found on this Mac": PostgreSQL servers answering on this computer, for
//! the Connections window to offer. Only this Mac is asked: 127.0.0.1 on
//! the ports local installs use, and the sockets Postgres.app and Homebrew
//! put in `/tmp`. Each is sent the 8 bytes a client sends to ask for TLS
//! and counts as PostgreSQL only if it answers as one would (`S` or `N`);
//! nobody signs in and nothing leaves the computer.

use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::Duration;

use tokio::net::{TcpStream, UnixStream};

/// The ports local servers use: 5432 and its neighbours, where installs
/// side by side and Docker containers are usually mapped (5400 to 5599),
/// and Supabase's local stack (54320 to 54329). Loopback answers or
/// refuses at once, so asking all of them costs a few milliseconds.
pub const LOCAL_PORTS: [RangeInclusive<u16>; 2] = [5400..=5599, 54320..=54329];

/// How long one address may take to answer. A local server answers in
/// well under a millisecond; nothing listening refuses at once.
const PATIENCE: Duration = Duration::from_millis(300);

/// The `SSLRequest` message: its length (8) and the code 80877103.
const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

/// One port where PostgreSQL answered, and how it can be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalServer {
    pub port: u16,
    /// It answered on 127.0.0.1, so a connection can be made to it.
    pub tcp: bool,
    /// It answered on `/tmp/.s.PGSQL.<port>`.
    pub socket: bool,
}

/// Every port in [`LOCAL_PORTS`] where PostgreSQL answers, in order. All
/// are asked at once, so this takes as long as the slowest, at most
/// [`PATIENCE`].
pub async fn local_servers() -> Vec<LocalServer> {
    let asks = LOCAL_PORTS.into_iter().flatten().map(|port| async move {
        let socket_path = format!("/tmp/.s.PGSQL.{port}");
        let (tcp, socket) = tokio::join!(
            answers_on_tcp(SocketAddr::from(([127, 0, 0, 1], port))),
            answers_on_socket(Path::new(&socket_path)),
        );
        (tcp || socket).then_some(LocalServer { port, tcp, socket })
    });
    let found = spawn_all(asks).await;
    found.into_iter().flatten().collect()
}

/// Sends the `SSLRequest` on a connected stream and reads the one-byte
/// answer: `Some(true)` if it is PostgreSQL's. A macro because TCP and
/// Unix streams share these methods but no trait for them.
macro_rules! ask {
    ($stream:expr) => {{
        let stream = $stream;
        let mut sent = 0;
        while sent < SSL_REQUEST.len() {
            stream.writable().await.ok()?;
            match stream.try_write(SSL_REQUEST.get(sent..)?) {
                Ok(n) => sent += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
        }
        let mut answer = [0u8; 1];
        loop {
            stream.readable().await.ok()?;
            match stream.try_read(&mut answer) {
                Ok(1) => return Some(is_postgres_answer(answer[0])),
                Ok(_) => return None,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
        }
    }};
}

/// Whether PostgreSQL answers at `address`.
pub async fn answers_on_tcp(address: SocketAddr) -> bool {
    tokio::time::timeout(PATIENCE, async {
        let stream = TcpStream::connect(address).await.ok()?;
        ask_tcp(&stream).await
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Whether PostgreSQL answers on the Unix socket at `path`.
pub async fn answers_on_socket(path: &Path) -> bool {
    tokio::time::timeout(PATIENCE, async {
        let stream = UnixStream::connect(path).await.ok()?;
        ask_unix(&stream).await
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

async fn ask_tcp(stream: &TcpStream) -> Option<bool> {
    ask!(stream)
}

async fn ask_unix(stream: &UnixStream) -> Option<bool> {
    ask!(stream)
}

/// `S` (TLS offered) or `N` (not): what PostgreSQL says to an `SSLRequest`.
const fn is_postgres_answer(byte: u8) -> bool {
    matches!(byte, b'S' | b'N')
}

/// Runs every future at once and gathers their results in order, without
/// a crate for it: each is spawned on the current runtime.
async fn spawn_all<F>(futures: impl Iterator<Item = F>) -> Vec<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handles: Vec<_> = futures.map(tokio::spawn).collect();
    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(result) = handle.await {
            results.push(result);
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::net::TcpListener;

    use super::answers_on_tcp;

    /// A listener that answers the first message with `reply`.
    async fn answering(reply: &'static [u8]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8];
            let mut read = 0;
            while read < 8 {
                stream.readable().await.unwrap();
                match stream.try_read(buf.get_mut(read..).unwrap()) {
                    Ok(0) => return,
                    Ok(n) => read += n,
                    Err(_) => {}
                }
            }
            assert_eq!(buf, super::SSL_REQUEST);
            stream.writable().await.unwrap();
            stream.try_write(reply).unwrap();
        });
        address
    }

    #[tokio::test]
    async fn a_server_that_answers_s_or_n_is_postgres() {
        assert!(answers_on_tcp(answering(b"S").await).await);
        assert!(answers_on_tcp(answering(b"N").await).await);
    }

    #[tokio::test]
    async fn anything_else_is_not() {
        // An HTTP server, say, answering garbage.
        assert!(!answers_on_tcp(answering(b"HTTP/1.1 400").await).await);
        // Nothing listening: refused at once.
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        assert!(!answers_on_tcp(address).await);
    }

    #[tokio::test]
    async fn a_missing_socket_is_not_a_server() {
        assert!(!super::answers_on_socket(std::path::Path::new("/tmp/.s.PGSQL.sqz-none")).await);
    }
}
