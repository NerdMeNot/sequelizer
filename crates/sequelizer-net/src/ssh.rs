//! Through an SSH bastion: open a session, check the bastion is the one it
//! was before, sign in with a key or a password, then open tunnels to the database.
//!
//! The bastion's host key must be one the person trusted in Sequelizer;
//! nothing outside the app (no `~/.ssh/known_hosts`) is read. A key unlike
//! the one trusted for that bastion is refused as changed, and only
//! trusted again by the person, warned that it changed.
//!
//! Keys come from ssh-agent (where macOS keeps passphrase-protected keys) or
//! from a key file, unlocked with its passphrase when it has one. The
//! passphrase is only borrowed here; the app keeps it in the Keychain.
//!
//! The session lives in a task of its own, which owns it: tunnels are asked
//! for through a channel, so any task (a connection, a cancel request) can
//! open one. The session closes when the last [`Tunnel`] handle is dropped.

use std::sync::Arc;
use std::time::Duration;

use russh::MethodKind;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse, Prompt};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use sequelizer_engine::address::is_socket;
use sequelizer_engine::{ConnectProblem, HostKey, SshKey};
use tokio::sync::{mpsc, oneshot};

use crate::dial::Wire;

/// Why the bastion could not be used.
#[derive(Debug)]
pub struct SshFailure {
    pub problem: ConnectProblem,
    pub message: Box<str>,
    /// The bastion's key, when it is the problem.
    pub host_key: Option<HostKey>,
}

impl SshFailure {
    pub(crate) fn new(problem: ConnectProblem, message: impl Into<Box<str>>) -> Self {
        Self {
            problem,
            message: message.into(),
            host_key: None,
        }
    }
}

/// How the bastion's host key compared with what is recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// Trusted in Sequelizer.
    Trusted,
    Unknown(Box<str>),
    Changed(Box<str>),
    /// A host certificate, which this build does not check.
    Certificate,
}

/// russh's side of the session: checks the host key, reports the verdict.
struct Bastion {
    trusted: Box<[Box<str>]>,
    verdict: Option<oneshot::Sender<Verdict>>,
}

impl client::Handler for Bastion {
    type Error = russh::Error;

    /// Decided at once from the keys trusted here: nothing is read.
    fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        let verdict = match key {
            PublicKeyOrCertificate::Certificate(_) => Verdict::Certificate,
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                let fingerprint: Box<str> = key.fingerprint(HashAlg::Sha256).to_string().into();
                if self.trusted.iter().any(|t| **t == *fingerprint) {
                    Verdict::Trusted
                } else if self.trusted.is_empty() {
                    Verdict::Unknown(fingerprint)
                } else {
                    Verdict::Changed(fingerprint)
                }
            }
        };
        let accept = verdict == Verdict::Trusted;
        if let Some(verdict_to) = self.verdict.take() {
            // The connect may have given up waiting; then nobody needs it.
            verdict_to.send(verdict).ok();
        }
        std::future::ready(Ok(accept))
    }
}

/// A request to the session's task for a tunnel to `host:port`.
struct Open {
    host: Arc<str>,
    port: u16,
    reply: oneshot::Sender<Result<Box<dyn Wire>, russh::Error>>,
}

/// Opens tunnels through one bastion session. Cheap to clone; the session
/// closes when the last clone is dropped.
#[derive(Debug, Clone)]
pub struct Tunnel {
    requests: mpsc::Sender<Open>,
}

impl Tunnel {
    /// A stream to `host:port`, or to the socket `host` is on the bastion.
    pub async fn open(&self, host: Arc<str>, port: u16) -> Result<Box<dyn Wire>, SshFailure> {
        let (reply, answer) = oneshot::channel();
        let gone = || SshFailure::new(ConnectProblem::SshTunnel, "the SSH session has closed");
        self.requests
            .send(Open { host, port, reply })
            .await
            .map_err(|_| gone())?;
        answer.await.map_err(|_| gone())?.map_err(|error| {
            SshFailure::new(
                ConnectProblem::SshTunnel,
                format!("the bastion could not open the tunnel: {error}"),
            )
        })
    }
}

/// An SSH server to sign in to, and what signs in.
#[derive(Clone, Copy)]
pub struct Door<'a> {
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub key: &'a SshKey,
    /// The text of a key copied into Sequelizer.
    pub kept: Option<&'a str>,
    /// The key file's, or the login's password.
    pub passphrase: Option<&'a str>,
    /// Every key trusted, of this server and others.
    pub trusted: &'a [HostKey],
}

impl std::fmt::Debug for Door<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Its key and passphrase are secrets: never print them.
        f.debug_struct("Door")
            .field("host", &self.host)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// Opens the session over `stream` (already connected to the bastion),
/// checks its host key and signs in. Returns the tunnel and what signed in,
/// for the test: "bastion-eu-1 as srini, key `id_ed25519` (from ssh-agent)".
/// `through`: the session `stream` runs in, kept as long as this one.
pub async fn open(
    door: &Door<'_>,
    stream: Box<dyn Wire>,
    through: Option<Tunnel>,
) -> Result<(Tunnel, String), SshFailure> {
    let config = Arc::new(client::Config {
        // A tunnel sits idle between statements; keep NAT and the bastion
        // from dropping it.
        keepalive_interval: Some(Duration::from_secs(30)),
        nodelay: true,
        ..client::Config::default()
    });
    let (verdict_to, verdict) = oneshot::channel();
    let own = |key: &&HostKey| *key.host == *door.host && key.port == door.port;
    let bastion = Bastion {
        // The handler outlives this call, so it keeps its own list.
        trusted: door
            .trusted
            .iter()
            .filter(own)
            .map(|key| key.fingerprint.clone())
            .collect(),
        verdict: Some(verdict_to),
    };
    let mut handle = match client::connect_stream(config, stream, bastion).await {
        Ok(handle) => handle,
        Err(error) => return Err(refused(door, &error, verdict.await.ok())),
    };
    let signed_in = sign_in(&mut handle, door).await?;
    let (requests, queue) = mpsc::channel(4);
    // Detached on purpose: the task ends when the last `Tunnel` is dropped,
    // and closing the queue is what ends the session.
    drop(tokio::spawn(serve(handle, queue, through)));
    Ok((
        Tunnel { requests },
        format!("{} as {}, {signed_in}", door.host, door.user),
    ))
}

/// Why the session could not be opened: the host key, or the network.
fn refused(door: &Door<'_>, error: &russh::Error, verdict: Option<Verdict>) -> SshFailure {
    let own = |fingerprint| {
        Some(HostKey {
            host: door.host.into(),
            port: door.port,
            fingerprint,
        })
    };
    match verdict {
        Some(Verdict::Unknown(fingerprint)) => SshFailure {
            problem: ConnectProblem::SshHostUnknown,
            message: format!("the bastion's host key {fingerprint} isn't known yet").into(),
            host_key: own(fingerprint),
        },
        Some(Verdict::Changed(fingerprint)) => SshFailure {
            problem: ConnectProblem::SshHostChanged,
            message: format!(
                "the bastion's host key is now {fingerprint}, not the one trusted for it"
            )
            .into(),
            host_key: own(fingerprint),
        },
        Some(Verdict::Certificate) => SshFailure::new(
            ConnectProblem::SshHostUnknown,
            "the bastion presents a host certificate, which Sequelizer can't check yet",
        ),
        _ => {
            let problem = match error {
                russh::Error::IO(io) => crate::from_io(io),
                russh::Error::ConnectionTimeout | russh::Error::Elapsed(_) => {
                    ConnectProblem::TimedOut
                }
                _ => ConnectProblem::Other,
            };
            SshFailure::new(problem, format!("SSH: {error}"))
        }
    }
}

/// Signs in as the door says. Returns how, for the test.
async fn sign_in(handle: &mut Handle<Bastion>, door: &Door<'_>) -> Result<String, SshFailure> {
    // RSA keys sign with the strongest hash the bastion accepts.
    let rsa_hash = handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten();
    let Door {
        user,
        kept,
        passphrase,
        ..
    } = *door;
    match door.key {
        SshKey::Agent => {
            let mut agent = AgentClient::connect_env().await.map_err(|_| {
                SshFailure::new(
                    ConnectProblem::SshNoKeys,
                    "no ssh-agent to ask: SSH_AUTH_SOCK isn't set",
                )
            })?;
            let identities = agent.request_identities().await.map_err(|error| {
                SshFailure::new(ConnectProblem::SshNoKeys, format!("ssh-agent: {error}"))
            })?;
            let mut offered = 0_usize;
            for identity in identities {
                let AgentIdentity::PublicKey { key, comment } = identity else {
                    continue;
                };
                offered += 1;
                let hash = if key.algorithm().is_rsa() {
                    rsa_hash
                } else {
                    None
                };
                let signed = handle
                    .authenticate_publickey_with(user, key, hash, &mut agent)
                    .await;
                if signed.is_ok_and(|result| result.success()) {
                    return Ok(format!("key {comment} (from ssh-agent)"));
                }
            }
            Err(if offered == 0 {
                SshFailure::new(
                    ConnectProblem::SshNoKeys,
                    "ssh-agent holds no keys: add one with ssh-add",
                )
            } else {
                SshFailure::new(
                    ConnectProblem::SshRefused,
                    format!("the bastion refused all {offered} keys ssh-agent holds, as {user}"),
                )
            })
        }
        SshKey::File(path) => {
            // Reading the key is file IO: off the async threads, with its own
            // copy of the path (`~/` read as the home folder) and of the
            // passphrase, dropped once the key is read.
            let owned = home_relative(path, std::env::var_os("HOME").as_deref());
            let passphrase: Option<Box<str>> = passphrase.map(Into::into);
            let key = tokio::task::spawn_blocking(move || {
                std::fs::read_to_string(owned)
                    .map_err(KeyFile::Unreadable)
                    .and_then(|text| unlock(&text, passphrase.as_deref()))
            })
            .await
            .map_err(|error| SshFailure::new(ConnectProblem::SshNoKeys, error.to_string()))?
            .map_err(|failure| failure.explain(path))?;
            sign_with(handle, user, key, rsa_hash, path).await
        }
        SshKey::Password => {
            let password = passphrase.ok_or_else(|| {
                SshFailure::new(
                    ConnectProblem::SshPasswordNeeded,
                    format!("the bastion wants the password of {user}"),
                )
            })?;
            tell_password(handle, user, password).await
        }
        SshKey::Kept(name) => {
            let text = kept.ok_or_else(|| {
                SshFailure::new(
                    ConnectProblem::SshNoKeys,
                    format!("the key {name} copied into Sequelizer is missing: choose it again"),
                )
            })?;
            // Unlocking may derive a key from the passphrase: off the async
            // threads, with copies dropped once it is unlocked.
            let (text, passphrase): (Box<str>, Option<Box<str>>) =
                (text.into(), passphrase.map(Into::into));
            let key = tokio::task::spawn_blocking(move || unlock(&text, passphrase.as_deref()))
                .await
                .map_err(|error| SshFailure::new(ConnectProblem::SshNoKeys, error.to_string()))?
                .map_err(|failure| failure.explain(name))?;
            sign_with(handle, user, key, rsa_hash, name).await
        }
    }
}

/// Signs in as `user` with an unlocked `key`, named `name` for the test.
async fn sign_with(
    handle: &mut Handle<Bastion>,
    user: &str,
    key: russh::keys::PrivateKey,
    rsa_hash: Option<HashAlg>,
    name: &str,
) -> Result<String, SshFailure> {
    let hash = if key.algorithm().is_rsa() {
        rsa_hash
    } else {
        None
    };
    let result = handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await
        .map_err(|error| SshFailure::new(ConnectProblem::SshRefused, error.to_string()))?;
    if result.success() {
        Ok(format!("key {name}"))
    } else {
        Err(SshFailure::new(
            ConnectProblem::SshRefused,
            format!("the bastion refused {name} for {user}"),
        ))
    }
}

/// Signs in with the password, however the bastion takes one: sent, or as
/// the answer to its question.
async fn tell_password(
    handle: &mut Handle<Bastion>,
    user: &str,
    password: &str,
) -> Result<String, SshFailure> {
    let broke = |error: russh::Error| {
        SshFailure::new(ConnectProblem::SshPasswordRefused, format!("SSH: {error}"))
    };
    let takes = match handle
        .authenticate_password(user, password)
        .await
        .map_err(broke)?
    {
        AuthResult::Success => return Ok(BY_PASSWORD.to_owned()),
        AuthResult::Failure {
            remaining_methods,
            partial_success,
        } => {
            if partial_success {
                return Err(wants_more());
            }
            remaining_methods
        }
    };
    let by_password = takes.contains(&MethodKind::Password);
    if !takes.contains(&MethodKind::KeyboardInteractive) {
        return Err(turned_down(user, by_password));
    }
    let mut said = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await
        .map_err(broke)?;
    let mut told = false;
    loop {
        let prompts = match said {
            KeyboardInteractiveAuthResponse::Success => return Ok(BY_PASSWORD.to_owned()),
            KeyboardInteractiveAuthResponse::Failure {
                partial_success: true,
                ..
            } => return Err(wants_more()),
            KeyboardInteractiveAuthResponse::Failure { .. } => {
                // Many offer to ask, and then ask nothing.
                return Err(turned_down(user, by_password || told));
            }
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => prompts,
        };
        let answers = match asked(&prompts, told) {
            Asked::Nothing => Vec::new(),
            Asked::Password => {
                told = true;
                vec![password.to_owned()] // russh sends its own copy
            }
            Asked::Again => return Err(turned_down(user, true)),
            Asked::Code => return Err(wants_more()),
        };
        said = handle
            .authenticate_keyboard_interactive_respond(answers)
            .await
            .map_err(broke)?;
    }
}

const BY_PASSWORD: &str = "with a password";

/// What a bastion's question is after.
#[derive(Debug, PartialEq, Eq)]
enum Asked {
    /// It only says something.
    Nothing,
    Password,
    /// The password once more: the first was wrong.
    Again,
    /// Something the password isn't.
    Code,
}

/// Reads its question; `told`: whether it had the password already. The
/// password only ever answers a question that hides what is typed.
fn asked(prompts: &[Prompt], told: bool) -> Asked {
    match prompts {
        [] => Asked::Nothing,
        [one] if one.echo => Asked::Code,
        [_] if !told => Asked::Password,
        [one] if one.prompt.to_lowercase().contains("password") => Asked::Again,
        _ => Asked::Code,
    }
}

fn wants_more() -> SshFailure {
    SshFailure::new(
        ConnectProblem::SshCodeNeeded,
        "the bastion asks for more than the password",
    )
}

/// `checked`: whether it takes a password at all.
fn turned_down(user: &str, checked: bool) -> SshFailure {
    if checked {
        SshFailure::new(
            ConnectProblem::SshPasswordRefused,
            format!("the bastion turned the password down for {user}"),
        )
    } else {
        SshFailure::new(
            ConnectProblem::SshKeysOnly,
            format!("the bastion takes no password from {user}"),
        )
    }
}

/// Why a key file could not be used.
#[derive(Debug)]
enum KeyFile {
    Unreadable(std::io::Error),
    /// Not a private key russh can read.
    Unknown(russh::keys::Error),
    Locked,
    WrongPassphrase,
}

impl KeyFile {
    fn explain(self, path: &str) -> SshFailure {
        match self {
            Self::Unreadable(error) => SshFailure::new(
                ConnectProblem::SshNoKeys,
                format!("couldn't read {path}: {error}"),
            ),
            Self::Unknown(error) => SshFailure::new(
                ConnectProblem::SshNoKeys,
                format!("{path} isn't a private key Sequelizer can read: {error}"),
            ),
            Self::Locked => SshFailure::new(
                ConnectProblem::SshPassphraseNeeded,
                format!("{path} is locked with a passphrase"),
            ),
            Self::WrongPassphrase => SshFailure::new(
                ConnectProblem::SshPassphraseRefused,
                format!(
                    "the passphrase doesn't unlock {path}. A PKCS#8 file locked with \
                     SHA-1 can't be read either: ssh-keygen -p -f {path} rewrites it \
                     in OpenSSH's format"
                ),
            ),
        }
    }
}

/// The private key in `text`, unlocked with `passphrase` if it is locked.
/// An unlocked key ignores the passphrase. Blocking: the key derivation
/// is deliberately slow.
fn unlock(text: &str, passphrase: Option<&str>) -> Result<russh::keys::PrivateKey, KeyFile> {
    // russh reads a locked PKCS#8 file as plain without a passphrase, and
    // fails on its encrypted contents: its header says it is locked.
    let locked = |error: &russh::keys::Error| {
        matches!(error, russh::keys::Error::KeyIsEncrypted) || text.contains(LOCKED_PKCS8)
    };
    match (russh::keys::decode_secret_key(text, None), passphrase) {
        (Ok(key), _) => Ok(key),
        (Err(error), None) if locked(&error) => Err(KeyFile::Locked),
        (Err(error), Some(passphrase)) if locked(&error) => {
            russh::keys::decode_secret_key(text, Some(passphrase))
                .map_err(|_| KeyFile::WrongPassphrase)
        }
        (Err(error), _) => Err(KeyFile::Unknown(error)),
    }
}

/// The header of a PKCS#8 private key locked with a passphrase.
const LOCKED_PKCS8: &str = "-----BEGIN ENCRYPTED PRIVATE KEY-----";

/// Owns the session; opens tunnels until every `Tunnel` is gone. The
/// session this one runs in, if any, is let go only after it.
async fn serve(handle: Handle<Bastion>, mut queue: mpsc::Receiver<Open>, through: Option<Tunnel>) {
    while let Some(open) = queue.recv().await {
        let opened = if is_socket(&open.host) {
            handle.channel_open_direct_streamlocal(&*open.host).await
        } else {
            handle
                .channel_open_direct_tcpip(&*open.host, u32::from(open.port), "127.0.0.1", 0)
                .await
        };
        let opened = opened.map(|channel| Box::new(channel.into_stream()) as Box<dyn Wire>);
        // The asker may have timed out; the tunnel then closes with `opened`.
        open.reply.send(opened).ok();
    }
    // Last tunnel handle dropped: say goodbye rather than just vanish.
    handle
        .disconnect(russh::Disconnect::ByApplication, "", "en")
        .await
        .ok();
    // The goodbye is on its way once the session has ended.
    handle.await.ok();
    drop(through);
}
/// `~/x` as `$HOME/x`, the way people write key paths; any other path as
/// it is.
fn home_relative(path: &str, home: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => std::path::Path::new(home).join(rest),
        _ => path.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    use russh::client::Prompt;

    use super::{Asked, KeyFile, asked, home_relative, unlock};

    #[test]
    fn a_password_answers_only_the_question_that_is_after_it() {
        let one = |prompt: &str, echo| Prompt {
            prompt: prompt.into(),
            echo,
        };
        let ask = |prompt: &str, echo| [one(prompt, echo)];
        assert_eq!(asked(&[], false), Asked::Nothing);
        assert_eq!(asked(&ask("Password: ", false), false), Asked::Password);
        assert_eq!(asked(&ask("Password: ", false), true), Asked::Again);
        assert_eq!(asked(&ask("Verification code: ", false), true), Asked::Code);
        // What is typed would be seen: never the password.
        assert_eq!(asked(&ask("Password: ", true), false), Asked::Code);
        let both = [one("Password: ", false), one("Code: ", false)];
        assert_eq!(asked(&both, false), Asked::Code);
    }

    /// Test keys made with ssh-keygen, locked with this passphrase (few
    /// rounds, so the tests stay quick). They sign in nowhere.
    const PASSPHRASE: &str = "sqz passphrase";

    fn key(name: &str) -> String {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/keys")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn a_locked_key_opens_with_its_passphrase_in_each_format() {
        for name in ["locked-ed25519", "locked-rsa-pem"] {
            let text = key(name);
            assert!(
                unlock(&text, Some(PASSPHRASE)).is_ok(),
                "{name} with its passphrase"
            );
            assert!(
                matches!(unlock(&text, None), Err(KeyFile::Locked)),
                "{name} without one"
            );
            assert!(
                matches!(unlock(&text, Some("not it")), Err(KeyFile::WrongPassphrase)),
                "{name} with the wrong one"
            );
        }
    }

    #[test]
    fn a_pkcs8_key_locked_by_a_modern_tool_opens() {
        let open = russh::keys::decode_secret_key(&key("open-ed25519"), None).unwrap();
        let mut pem = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&open, PASSPHRASE.as_bytes(), 2, &mut pem).unwrap();
        let text = String::from_utf8(pem).unwrap();
        assert!(unlock(&text, Some(PASSPHRASE)).is_ok());
        assert!(matches!(unlock(&text, None), Err(KeyFile::Locked)));
        assert!(matches!(
            unlock(&text, Some("not it")),
            Err(KeyFile::WrongPassphrase)
        ));
    }

    /// macOS's `ssh-keygen -m PKCS8` (built on `LibreSSL`) locks with SHA-1, which
    /// this build does not read: it must say the file is locked and that
    /// the passphrase did not open it, never that it is not a key.
    #[test]
    fn a_pkcs8_key_locked_with_sha1_is_reported_as_locked() {
        let text = key("locked-rsa-pkcs8-sha1");
        assert!(matches!(unlock(&text, None), Err(KeyFile::Locked)));
        assert!(matches!(
            unlock(&text, Some(PASSPHRASE)),
            Err(KeyFile::WrongPassphrase)
        ));
    }

    #[test]
    fn an_unlocked_key_ignores_a_passphrase() {
        let text = key("open-ed25519");
        assert!(unlock(&text, None).is_ok());
        assert!(unlock(&text, Some(PASSPHRASE)).is_ok());
    }

    #[test]
    fn something_that_is_not_a_key_says_so() {
        assert!(matches!(
            unlock("not a key", Some(PASSPHRASE)),
            Err(KeyFile::Unknown(_))
        ));
        let truncated = key("locked-ed25519");
        let half = truncated.get(..truncated.len() / 2).unwrap();
        assert!(unlock(half, Some(PASSPHRASE)).is_err());
    }

    #[test]
    fn a_key_path_may_start_from_home() {
        let home = Some(OsStr::new("/Users/me"));
        assert_eq!(
            home_relative("~/.ssh/id_ed25519", home),
            Path::new("/Users/me/.ssh/id_ed25519")
        );
        assert_eq!(home_relative("/etc/key", home), Path::new("/etc/key"));
        assert_eq!(home_relative("~/.ssh/id", None), Path::new("~/.ssh/id"));
        assert_eq!(home_relative("~user/id", home), Path::new("~user/id"));
    }
}
