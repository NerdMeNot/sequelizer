//! The way in: greeting, TLS and signing in, one step at a time, and in
//! again for what only another connection can do (stopping a statement).

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sequelizer_engine::address::is_socket;
use sequelizer_engine::{Checked, ConnectProblem, Level, Step};
use sequelizer_net::dial::{Dialer, Wire};
use sequelizer_net::tls::{ClientConfig, shake_hands};
use sequelizer_net::{Report, finish};
use tokio::time::timeout;

use crate::sign::{caching_sha2, ed25519, native, parsec, sealed};
use crate::socket::Socket;
use crate::wire::{Hello, Reader, UTF8, can, failure, put_text};
use crate::{Error, Result};

/// Makes a password that is good for a while only, or says why it can't.
pub type Fresh = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = std::result::Result<Box<str>, Box<str>>> + Send>>
        + Send
        + Sync,
>;

/// Everything a connection needs to be made again. Its password is a
/// secret: never printed.
#[derive(Clone)]
pub struct Door {
    pub dialer: Dialer,
    pub host: Box<str>,
    pub user: Box<str>,
    pub password: Option<Box<str>>,
    /// Makes the next one's password, where this one's runs out.
    pub fresh: Option<Fresh>,
    pub database: Box<str>,
    /// `None` is plain TCP, or a socket.
    pub tls: Option<Arc<ClientConfig>>,
    /// The certificate is checked, so what is told the server is told
    /// nobody else.
    pub is_sure: bool,
    pub patience: Duration,
}

impl std::fmt::Debug for Door {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Door")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// A connection let in.
pub struct In {
    pub socket: Socket,
    pub hello: Hello,
}

impl Door {
    /// Another connection, by the same road.
    pub async fn again(&self) -> Result<In> {
        let Some(fresh) = &self.fresh else {
            let stream = self.dialer.dial(self.patience).await?;
            return self.enter(stream, &mut |_| ()).await;
        };
        let password = fresh().await.map_err(|why| Error::SignIn {
            why,
            problem: ConnectProblem::NoLogin,
        })?;
        let door = Self {
            password: Some(password),
            ..self.clone()
        };
        let stream = door.dialer.dial(door.patience).await?;
        door.enter(stream, &mut |_| ()).await
    }

    /// Signs in over `stream`.
    pub async fn enter(&self, stream: Box<dyn Wire>, report: Report<'_>) -> Result<In> {
        let entering = timeout(self.patience, self.steps(stream, report));
        entering.await.unwrap_or_else(|_| {
            Err(io::Error::new(io::ErrorKind::TimedOut, "connection timed out").into())
        })
    }

    async fn steps(&self, stream: Box<dyn Wire>, report: Report<'_>) -> Result<In> {
        let started = Instant::now();
        let mut socket = Socket::new(stream);
        let greeted = async { Hello::read(&socket.packet().await?) }.await;
        let hello = match greeted {
            Ok(hello) => hello,
            // Full, or it won't talk to this address: it says so at once.
            Err(error) => {
                return finish(
                    report,
                    Step::SignIn,
                    started,
                    Err(error),
                    self.words(),
                    |_: &In| self.done(),
                );
            }
        };
        let flags = self.wants(&hello);
        let opening = opening(flags, &hello);

        if let Some(config) = &self.tls {
            let started = Instant::now();
            let shaken = async {
                if hello.can & can::TLS == 0 {
                    return Err(Error::NoTls(
                        "this server doesn't offer encryption: it has to be given a certificate \
                         first, or Encryption turned off here"
                            .into(),
                    ));
                }
                socket.send(&opening).await?;
                shake_hands(Arc::clone(config), &self.host, socket.into_stream())
                    .await
                    .map_err(|error| Error::Tls(error.to_string().into()))
            };
            let words = (|| "no secure connection".to_owned(), ToString::to_string);
            let checked = if self.is_sure {
                "checked"
            } else {
                "not checked (required)"
            };
            let (stream, _) = finish(
                report,
                Step::Tls,
                started,
                shaken.await,
                words,
                |(_, done)| {
                    let version = done.version.unwrap_or("TLS");
                    (Level::Ok, format!("{version}, certificate {checked}"))
                },
            )?;
            // The greeting and the request for TLS were the first two.
            socket = Socket::after(Box::new(stream), 2);
        } else {
            report(Checked {
                step: Step::Tls,
                level: Level::Note,
                detail: if is_socket(&self.host) {
                    "off: a socket stays on its machine"
                } else {
                    "off: plain TCP, as this connection is set"
                }
                .into(),
                error: None,
                took: Duration::ZERO,
            });
        }

        let started = Instant::now();
        let signed = self.sign_in(&mut socket, opening, &hello).await;
        finish(report, Step::SignIn, started, signed, self.words(), |()| {
            self.done()
        })?;
        socket.says_more = hello.more & can::SAYS_MORE != 0;
        socket.no_eof = flags & can::NO_EOF != 0;
        Ok(In { socket, hello })
    }

    fn wants(&self, hello: &Hello) -> u32 {
        let wanted = can::FOUND_ROWS
            | can::LONG_FLAG
            | can::WITH_DATABASE
            | can::PROTOCOL_41
            | can::TRANSACTIONS
            | can::SECURE
            | can::MULTI_RESULTS
            | can::PLUGINS
            | can::ATTRIBUTES
            | can::LONG_ANSWERS
            | can::NO_EOF;
        let tls = if self.tls.is_some() { can::TLS } else { 0 };
        // MariaDB reads its own flags only from who isn't MySQL's.
        let old = if hello.more == 0 {
            can::LONG_PASSWORD
        } else {
            0
        };
        (wanted & hello.can) | can::PROTOCOL_41 | can::SECURE | tls | old
    }

    fn words(&self) -> (impl FnOnce() -> String, impl FnOnce(&Error) -> String) {
        (
            || self.as_whom(),
            |error: &Error| match error.code() {
                Some(code) => format!("{error} ({code})"),
                None => error.to_string(),
            },
        )
    }

    fn done(&self) -> (Level, String) {
        (Level::Ok, self.as_whom())
    }

    fn as_whom(&self) -> String {
        let with = if self.password.is_some() {
            "with"
        } else {
            "without"
        };
        format!("as {}, {with} a password", self.user)
    }

    async fn sign_in(&self, socket: &mut Socket, opening: Vec<u8>, hello: &Hello) -> Result<()> {
        let password = self.password.as_deref().unwrap_or_default();
        // One this build doesn't know is asked for by name later.
        let mut way: Box<str> = match &*hello.way {
            "caching_sha2_password" => "caching_sha2_password".into(),
            _ => "mysql_native_password".into(),
        };
        let mut challenge = hello.challenge.clone(); // the greeting is kept whole
        let mut answer = opening;
        answer.extend_from_slice(self.user.as_bytes());
        answer.push(0);
        let proof = proof(&way, password, &challenge)?;
        answer.push(u8::try_from(proof.len()).unwrap_or_default());
        answer.extend_from_slice(&proof);
        answer.extend_from_slice(self.database.as_bytes());
        answer.push(0);
        answer.extend_from_slice(way.as_bytes());
        answer.push(0);
        let mut said = Vec::new();
        put_text(&mut said, b"program_name");
        put_text(&mut said, b"Sequelizer");
        put_text(&mut answer, &said);
        socket.send(&answer).await?;

        loop {
            let packet = socket.packet().await?;
            match packet.split_first() {
                Some((0x00, _)) => return Ok(()),
                Some((0xff, _)) => return Err(self.refused(failure(&packet))),
                // It wants another way than it said.
                Some((0xfe, rest)) if !rest.is_empty() => {
                    let mut rest = Reader(rest);
                    way = String::from_utf8_lossy(rest.until_zero()).into();
                    challenge = match &*way {
                        // Any bytes, a nought at the end among them.
                        "client_ed25519" | "parsec" => rest.0.get(..32).unwrap_or(rest.0),
                        _ => rest.0.strip_suffix(&[0]).unwrap_or(rest.0),
                    }
                    .into();
                    if matches!(&*way, "mysql_clear_password" | "sha256_password") {
                        self.tell_password(socket, &way, password, &challenge)
                            .await?;
                    } else {
                        socket
                            .send(&self::proof(&way, password, &challenge)?)
                            .await?;
                    }
                }
                // How its key is made of the password, once asked.
                Some((0x01, salt @ [b'P', ..])) if &*way == "parsec" => {
                    let signed = parsec(password, &challenge, salt);
                    socket.send(&signed.ok_or_else(cant_answer)?).await?;
                }
                // The password was checked against what the server kept.
                Some((0x01, [3])) => {}
                Some((0x01, [4])) => {
                    self.tell_password(socket, &way, password, &challenge)
                        .await?;
                }
                _ => {
                    return Err(Error::SignIn {
                        why: format!("the server asked for something {way} never does").into(),
                        problem: ConnectProblem::Other,
                    });
                }
            }
        }
    }

    /// Sends the password itself: as it is where nobody else can read it,
    /// sealed for the server's own key anywhere else. Over a connection
    /// that isn't encrypted that key is the server's word alone, as its
    /// certificate is with Encryption set to Required.
    async fn tell_password(
        &self,
        socket: &mut Socket,
        way: &str,
        password: &str,
        challenge: &[u8],
    ) -> Result<()> {
        let here = is_socket(&self.host);
        let asks = match way {
            // What it checks others by, it keeps in the clear, or it asks
            // another server: only the real one may have it.
            "mysql_clear_password" if here || (self.tls.is_some() && self.is_sure) => None,
            "mysql_clear_password" => {
                return Err(Error::SignIn {
                    why: "This login's password goes to the server as it is (it is checked \
                          somewhere else), so the server's certificate has to be checked first: \
                          set Encryption to Verify the server"
                        .into(),
                    problem: ConnectProblem::VerifyFirst,
                });
            }
            _ if self.tls.is_some() || password.is_empty() => None,
            // The older one doesn't count a socket as private.
            "sha256_password" => Some(1),
            _ if here => None,
            _ => Some(2),
        };
        let Some(asks) = asks else {
            return socket.send(&[password.as_bytes(), &[0]].concat()).await;
        };
        socket.send(&[asks]).await?;
        let packet = socket.packet().await?;
        match packet.split_first() {
            Some((0xff, _)) => Err(self.refused(failure(&packet))),
            Some((0x01, key)) => {
                let sealed = sealed(password, challenge, key);
                socket.send(&sealed.ok_or_else(cant_answer)?).await
            }
            _ => Err(cant_answer()),
        }
    }

    /// A password that was never given isn't one that was wrong.
    fn refused(&self, error: Error) -> Error {
        if error.code() == Some(crate::error::code::ACCESS_DENIED) && self.password.is_none() {
            return Error::SignIn {
                why: error.to_string().into(),
                problem: ConnectProblem::PasswordNeeded,
            };
        }
        error
    }
}

/// What both the request for TLS and the answer to the greeting start with.
fn opening(flags: u32, hello: &Hello) -> Vec<u8> {
    // The largest packet we take: 1 GiB, the most a server sends.
    const LARGEST: u32 = 1 << 30;
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LARGEST.to_le_bytes());
    out.push(UTF8);
    out.extend_from_slice(&[0; 19]);
    out.extend_from_slice(&(hello.more & can::SAYS_MORE).to_le_bytes());
    out
}

fn cant_answer() -> Error {
    Error::Unexpected("a challenge this build can't answer".into())
}

fn proof(way: &str, password: &str, challenge: &[u8]) -> Result<Vec<u8>> {
    match way {
        "mysql_native_password" => Ok(native(password, challenge)),
        "caching_sha2_password" => caching_sha2(password, challenge).ok_or_else(cant_answer),
        "client_ed25519" => Ok(ed25519(password, challenge)),
        // Nothing yet: that asks how the key is made.
        "parsec" => Ok(Vec::new()),
        other => Err(Error::SignIn {
            why: format!(
                "This login signs in with {other}, which Sequelizer doesn't know yet: give it \
                 mysql_native_password or caching_sha2_password"
            )
            .into(),
            problem: ConnectProblem::NotAllowed,
        }),
    }
}
