//! Asking a proxy for the way to a server: SOCKS 5 (RFC 1928, its password
//! RFC 1929) or HTTP's `CONNECT`. The proxy looks the name up, so one only
//! it knows works too.

use std::io;
use std::net::IpAddr;

use sequelizer_engine::ConnectProblem;
use sequelizer_engine::way::ProxyKind;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::WayFailure;
use crate::dial::{DialError, Wire};

/// The longest answer to `CONNECT` that is read: headers, no more.
const HEAD: usize = 16 * 1024;

/// Who signs in to a proxy that asks.
#[derive(Clone)]
pub struct Login {
    pub user: Box<str>,
    pub password: Box<str>,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Its password is a secret: never print it.
        f.debug_struct("Login").finish_non_exhaustive()
    }
}

/// Has the proxy at the other end of `wire` connect it to `host`.
pub async fn through(
    kind: ProxyKind,
    login: Option<&Login>,
    mut wire: Box<dyn Wire>,
    (host, port): (&str, u16),
) -> Result<Box<dyn Wire>, DialError> {
    match kind {
        ProxyKind::Socks => socks(login, &mut wire, host, port).await?,
        ProxyKind::Http => connect(login, &mut wire, host, port).await?,
    }
    Ok(wire)
}

fn turned_down(message: impl Into<Box<str>>) -> DialError {
    DialError::Way(WayFailure::new(ConnectProblem::ProxyRefused, message))
}

fn no_way(message: impl Into<Box<str>>) -> DialError {
    DialError::Way(WayFailure::new(ConnectProblem::ProxyFailed, message))
}

/// A proxy that hangs up says nothing else.
fn cut(error: io::Error) -> DialError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        no_way("the proxy closed the connection without an answer")
    } else {
        DialError::Network(error)
    }
}

async fn socks(
    login: Option<&Login>,
    wire: &mut Box<dyn Wire>,
    host: &str,
    port: u16,
) -> Result<(), DialError> {
    // Version 5, and the ways to sign in: none, or none and a password.
    let hello: &[u8] = if login.is_some() {
        &[5, 2, 0, 2]
    } else {
        &[5, 1, 0]
    };
    wire.write_all(hello).await.map_err(DialError::Network)?;
    let mut chosen = [0_u8; 2];
    wire.read_exact(&mut chosen).await.map_err(cut)?;
    match (chosen, login) {
        ([5, 0], _) => {}
        ([5, 2], Some(login)) => {
            let long = |_| turned_down("a SOCKS proxy takes at most 255 letters of each");
            let mut said = vec![1];
            for part in [&login.user, &login.password] {
                said.push(u8::try_from(part.len()).map_err(long)?);
                said.extend_from_slice(part.as_bytes());
            }
            wire.write_all(&said).await.map_err(DialError::Network)?;
            let mut answer = [0_u8; 2];
            wire.read_exact(&mut answer).await.map_err(cut)?;
            if answer != [1, 0] {
                return Err(turned_down("the proxy turned the user or password down"));
            }
        }
        ([5, _], None) => return Err(turned_down("the proxy asks for a user and a password")),
        ([5, _], _) => return Err(turned_down("the proxy takes no user and password")),
        _ => return Err(no_way("what answered isn't a SOCKS 5 proxy")),
    }
    let mut asked = vec![5, 1, 0];
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            asked.push(1);
            asked.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            asked.push(4);
            asked.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            let length =
                u8::try_from(host.len()).map_err(|_| no_way("the host's name is too long"))?;
            asked.extend_from_slice(&[3, length]);
            asked.extend_from_slice(host.as_bytes());
        }
    }
    asked.extend_from_slice(&port.to_be_bytes());
    wire.write_all(&asked).await.map_err(DialError::Network)?;

    let mut answer = [0_u8; 4];
    wire.read_exact(&mut answer).await.map_err(cut)?;
    let [_, went, _, form] = answer;
    if went != 0 {
        return Err(no_way(format!(
            "the proxy couldn't reach {host}:{port}: {}",
            socks_said(went)
        )));
    }
    // The address it connected from, which nothing here needs.
    let rest = match form {
        1 => 4,
        4 => 16,
        3 => usize::from(wire.read_u8().await.map_err(cut)?),
        _ => return Err(no_way("the proxy's answer can't be read")),
    };
    let mut unused = vec![0_u8; rest + 2];
    wire.read_exact(&mut unused).await.map_err(cut)?;
    Ok(())
}

const fn socks_said(code: u8) -> &'static str {
    match code {
        2 => "its rules don't allow it",
        3 => "the network can't be reached",
        4 => "the host can't be reached",
        5 => "the connection was refused",
        6 => "it took too long",
        _ => "it didn't say why",
    }
}

async fn connect(
    login: Option<&Login>,
    wire: &mut Box<dyn Wire>,
    host: &str,
    port: u16,
) -> Result<(), DialError> {
    // A name with a space or a line's end in it would say something else.
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(no_way("the host's name can't be sent to a proxy"));
    }
    let at = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let sign = login.map_or_else(String::new, |login| {
        let said = format!("{}:{}", login.user, login.password);
        format!("Proxy-Authorization: Basic {}\r\n", base64(said.as_bytes()))
    });
    let asked = format!("CONNECT {at} HTTP/1.1\r\nHost: {at}\r\n{sign}\r\n");
    wire.write_all(asked.as_bytes())
        .await
        .map_err(DialError::Network)?;

    // A byte at a time: what follows the headers is the database's, and
    // some speak first.
    let mut head = Vec::with_capacity(256);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= HEAD {
            return Err(no_way("what answered isn't an HTTP proxy"));
        }
        head.push(wire.read_u8().await.map_err(cut)?);
        if head.len() == 5 && head != b"HTTP/" {
            return Err(no_way("what answered isn't an HTTP proxy"));
        }
    }
    let head = String::from_utf8_lossy(&head);
    let said = head.lines().next().unwrap_or_default();
    let mut words = said.splitn(3, ' ').skip(1);
    let (code, why) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    match code {
        _ if code.len() == 3 && code.starts_with('2') => Ok(()),
        "407" if login.is_some() => Err(turned_down("the proxy turned the user or password down")),
        "407" => Err(turned_down("the proxy asks for a user and a password")),
        _ => Err(no_way(format!(
            "the proxy didn't connect to {at}: {code} {why}"
        ))),
    }
}

fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let byte = |at: usize| u32::from(three.get(at).copied().unwrap_or(0));
        let all = byte(0) << 16 | byte(1) << 8 | byte(2);
        for (at, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            let letter = usize::try_from(all >> shift & 63).ok();
            let letter = letter.and_then(|letter| LETTERS.get(letter));
            text.push(match letter {
                Some(letter) if at <= three.len() => char::from(*letter),
                _ => '=',
            });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use tokio::io::duplex;

    use super::*;

    /// What a proxy that reads `asks` and answers each in turn makes of it.
    async fn told(
        kind: ProxyKind,
        login: Option<(&str, &str)>,
        turns: &[(&[u8], &[u8])],
    ) -> Result<Vec<u8>, DialError> {
        let (ours, mut theirs) = duplex(4_096);
        let login = login.map(|(user, password)| Login {
            user: user.into(),
            password: password.into(),
        });
        let turns: Vec<(Vec<u8>, Vec<u8>)> = turns
            .iter()
            .map(|(asked, said)| (asked.to_vec(), said.to_vec()))
            .collect();
        let proxy = tokio::spawn(async move {
            for (asked, said) in turns {
                let mut got = vec![0; asked.len()];
                theirs.read_exact(&mut got).await.unwrap();
                assert_eq!(
                    String::from_utf8_lossy(&got),
                    String::from_utf8_lossy(&asked)
                );
                theirs.write_all(&said).await.unwrap();
            }
        });
        let went = through(kind, login.as_ref(), Box::new(ours), ("db.shop", 5432)).await;
        proxy.await.unwrap();
        let mut rest = Vec::new();
        went?.read_to_end(&mut rest).await.unwrap();
        Ok(rest)
    }

    fn problem(went: Result<Vec<u8>, DialError>) -> (ConnectProblem, String) {
        match went {
            Err(DialError::Way(failure)) => (failure.problem, failure.message.into()),
            other => panic!("{other:?}"),
        }
    }

    const TO: &[u8] = b"\x05\x01\x00\x03\x07db.shop\x15\x38";

    #[tokio::test]
    async fn a_socks_proxy_connects_and_what_follows_is_the_databases() {
        let yes: &[u8] = b"\x05\x00\x00\x01\x0a\x00\x00\x01\x00\x50hello";
        let turns: [(&[u8], &[u8]); 2] = [(b"\x05\x01\x00", b"\x05\x00"), (TO, yes)];
        let went = told(ProxyKind::Socks, None, &turns).await;
        assert_eq!(went.unwrap(), b"hello");
    }

    #[tokio::test]
    async fn a_socks_proxy_that_asks_is_signed_in_to() {
        let asks: (&[u8], &[u8]) = (b"\x05\x02\x00\x02", b"\x05\x02");
        let signed: &[u8] = b"\x01\x03ana\x02pw";
        let ana = Some(("ana", "pw"));
        let yes: &[u8] = b"\x05\x00\x00\x03\x02ab\x00\x50";
        let turns = [asks, (signed, b"\x01\x00"), (TO, yes)];
        let went = told(ProxyKind::Socks, ana, &turns).await;
        assert_eq!(went.unwrap(), b"");
        let refused = told(ProxyKind::Socks, ana, &[asks, (signed, b"\x01\x01")]).await;
        assert_eq!(problem(refused).0, ConnectProblem::ProxyRefused);
        let nobody = told(ProxyKind::Socks, None, &[(b"\x05\x01\x00", b"\x05\xff")]).await;
        assert_eq!(problem(nobody).0, ConnectProblem::ProxyRefused);
    }

    #[tokio::test]
    async fn a_proxy_that_cant_reach_it_says_why() {
        let hello: (&[u8], &[u8]) = (b"\x05\x01\x00", b"\x05\x00");
        let no: &[u8] = b"\x05\x05\x00\x01\x00\x00\x00\x00\x00\x00";
        let (what, why) = problem(told(ProxyKind::Socks, None, &[hello, (TO, no)]).await);
        assert_eq!(what, ConnectProblem::ProxyFailed);
        assert!(why.ends_with("db.shop:5432: the connection was refused"));
        // Something else that listens there.
        let other = told(ProxyKind::Socks, None, &[(b"\x05\x01\x00", b"HT")]).await;
        assert!(problem(other).1.contains("isn't a SOCKS 5 proxy"));
    }

    #[tokio::test]
    async fn an_http_proxy_connects_signs_in_and_says_no() {
        let plain: &[u8] = b"CONNECT db.shop:5432 HTTP/1.1\r\nHost: db.shop:5432\r\n\r\n";
        let yes: &[u8] = b"HTTP/1.1 200 Connection established\r\nVia: x\r\n\r\nhello";
        let went = told(ProxyKind::Http, None, &[(plain, yes)]).await;
        assert_eq!(went.unwrap(), b"hello");
        let signed: &[u8] = b"CONNECT db.shop:5432 HTTP/1.1\r\nHost: db.shop:5432\r\n\
            Proxy-Authorization: Basic YW5hOnB3\r\n\r\n";
        let ana = Some(("ana", "pw"));
        assert!(told(ProxyKind::Http, ana, &[(signed, yes)]).await.is_ok());
        let asks: &[u8] = b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n";
        let said = problem(told(ProxyKind::Http, None, &[(plain, asks)]).await);
        assert_eq!(said.0, ConnectProblem::ProxyRefused);
        let no: &[u8] = b"HTTP/1.1 403 Forbidden\r\n\r\n";
        let said = problem(told(ProxyKind::Http, None, &[(plain, no)]).await);
        assert!(said.1.ends_with("403 Forbidden"), "{said:?}");
        let other = problem(told(ProxyKind::Http, None, &[(plain, b"SSH-2.0-x\r\n")]).await);
        assert!(other.1.contains("isn't an HTTP proxy"));
    }

    #[test]
    fn letters_are_written_in_base64() {
        for (plain, written) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), written);
        }
    }
}
