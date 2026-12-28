//! Which database answers at an address, for a connection that failed
//! because it is another's: asked once more, in words every version of
//! them answers without a login.

use std::time::Duration;

use sequelizer_engine::{ConnectProblem, Engine};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::WayFailure;
use crate::dial::{Dialer, Wire};

/// How long reaching it again may take, and each of its answers.
pub(crate) const PATIENCE: Duration = Duration::from_secs(2);
/// `PostgreSQL`'s `SSLRequest`: may this connection be encrypted? It
/// answers with one letter.
const MAY_ENCRYPT: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];

/// Why a connection meant for an `expected` failed with `problem`, where
/// another kind of server is what answers there.
pub(crate) async fn is_another(
    dialer: &Dialer,
    problem: ConnectProblem,
    expected: Engine,
) -> Option<WayFailure> {
    let is_silent = problem == ConnectProblem::TimedOut;
    let may = is_silent
        || matches!(
            problem,
            ConnectProblem::Other | ConnectProblem::HungUp | ConnectProblem::NoTls
        );
    if !may {
        return None;
    }
    let found = match dialer.dial(PATIENCE).await {
        Ok(stream) => who(stream).await,
        // It doesn't answer any more: what was said first stands.
        Err(_) => return None,
    };
    let is_same = |found: Engine| found == expected || (found.is_mysql() && expected.is_mysql());
    match found {
        Some(found) if is_same(found) => None,
        Some(found) => Some(WayFailure::new(
            ConnectProblem::OtherServer(Some(found)),
            format!("a {} server answers at this address", found.display_name()),
        )),
        None if is_silent => Some(WayFailure::new(
            ConnectProblem::OtherServer(None),
            "it took the connection, and then said nothing",
        )),
        None => None,
    }
}

/// `MySQL` and `MariaDB` speak first; `PostgreSQL` answers when asked.
async fn who(mut stream: Box<dyn Wire>) -> Option<Engine> {
    let mut heard = [0; 128];
    let greeting = tokio::time::timeout(PATIENCE / 2, stream.read(&mut heard)).await;
    if let Ok(read) = greeting {
        return greeted(heard.get(..read.ok()?)?);
    }
    stream.write_all(&MAY_ENCRYPT).await.ok()?;
    let mut answer = [0; 1];
    let answered = tokio::time::timeout(PATIENCE, stream.read_exact(&mut answer)).await;
    answered.ok()?.ok()?;
    matches!(answer, [b'S' | b'N']).then_some(Engine::Postgres)
}

/// Whose first packet this is: three bytes of length, its number, then
/// the protocol (10) and the server's version; or an error (255), as one
/// that is full or won't talk to this address sends.
fn greeted(packet: &[u8]) -> Option<Engine> {
    let (&[_, _, 0, 0, kind], said) = packet.split_first_chunk::<5>()? else {
        return None;
    };
    let is_maria = said.windows(7).any(|w| w.eq_ignore_ascii_case(b"mariadb"));
    match kind {
        10 | 255 if is_maria => Some(Engine::MariaDb),
        10 | 255 => Some(Engine::MySql),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    /// What is said of a server that says `first` to whoever connects, then
    /// `then` to what they ask.
    async fn said(
        first: &'static [u8],
        then: &'static [u8],
        (problem, expected): (ConnectProblem, Engine),
    ) -> Option<ConnectProblem> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dialer = Dialer::Direct(listener.local_addr().unwrap());
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.write_all(first).await.unwrap();
            let mut asked = [0; 64];
            // Whoever asked may have gone already.
            if stream.read(&mut asked).await.is_ok_and(|n| n > 0) {
                stream.write_all(then).await.ok();
            }
        };
        let (found, ()) = tokio::join!(is_another(&dialer, problem, expected), server);
        found.map(|failure| failure.problem)
    }

    const MYSQL: &[u8] = b"\x4a\0\0\0\x0a8.4.3\0rest";
    const MARIA: &[u8] = b"\x6a\0\0\0\x0a5.5.5-11.8.2-MariaDB-ubu2404\0rest";

    #[tokio::test]
    async fn another_kind_of_server_says_which_it_is() {
        use ConnectProblem::{HungUp, NoTls, Other, OtherServer, PasswordRefused, TimedOut};
        let other = |engine| Some(OtherServer(engine));
        for (first, then, asked, found) in [
            (
                MYSQL,
                &b""[..],
                (Other, Engine::Postgres),
                other(Some(Engine::MySql)),
            ),
            (
                MARIA,
                b"",
                (NoTls, Engine::Postgres),
                other(Some(Engine::MariaDb)),
            ),
            // Each of the two signs in to the other as well.
            (MARIA, b"", (Other, Engine::MySql), None),
            // It is what was meant, and has a reason of its own.
            (b"", b"S", (HungUp, Engine::Postgres), None),
            (
                b"",
                b"N",
                (TimedOut, Engine::MySql),
                other(Some(Engine::Postgres)),
            ),
            // A web server, and an SSH one.
            (b"", b"HTTP/1.1 400", (TimedOut, Engine::MySql), other(None)),
            (b"SSH-2.0-OpenSSH", b"", (Other, Engine::Postgres), None),
        ] {
            assert_eq!(said(first, then, asked).await, found, "{asked:?}");
        }
        // One that keeps quiet is asked while it is waited for.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dialer = Dialer::Direct(listener.local_addr().unwrap());
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            stream.read_exact(&mut [0; 8]).await.unwrap();
            stream.write_all(b"S").await.unwrap();
        };
        let waiting = dialer.unless_another(Engine::MySql, std::future::pending::<()>());
        let (told, ()) = tokio::join!(waiting, server);
        let found = OtherServer(Some(Engine::Postgres));
        assert_eq!(told.unwrap_err().problem, found);
        // A server that said why is believed: it isn't asked again.
        let nobody = Dialer::Direct(([127, 0, 0, 1], 1).into());
        let refused = is_another(&nobody, PasswordRefused, Engine::MySql).await;
        assert!(refused.is_none());
    }
}
