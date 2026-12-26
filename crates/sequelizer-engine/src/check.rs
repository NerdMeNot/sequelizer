//! Connecting, told as the steps it takes: what a connection test reports,
//! one line per step, and how a connection gets to its server (directly or
//! through an SSH tunnel). Every engine reports the same steps; a step an
//! engine or a connection doesn't take is skipped, with the reason.

use std::time::Duration;

/// One step of connecting, in the order they are taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Step {
    /// Getting a login from the cloud that vouches for it.
    Login,
    /// Finding the address of the first host: the bastion when tunnelled.
    Dns,
    /// Opening the SSH session and signing in to the bastion.
    Ssh,
    /// Reaching the database's port, directly or from the bastion.
    Tcp,
    /// Agreeing on encryption and checking the server's certificate.
    Tls,
    /// The database checking the login.
    SignIn,
    /// Reading the server's version, and refusing one too old.
    Version,
    /// What the login may read and create.
    Privileges,
    /// Extensions some screens use.
    Extensions,
    /// How far the server's clock is from this Mac's.
    Clock,
    /// Opening a lake's catalog: reaching it, signing in and reading it.
    Catalog,
    /// Reaching a lake's files.
    Files,
}

impl Step {
    /// Every step a driver takes to connect to a server, in order.
    pub const ALL: [Self; 9] = [
        Self::Dns,
        Self::Ssh,
        Self::Tcp,
        Self::Tls,
        Self::SignIn,
        Self::Version,
        Self::Privileges,
        Self::Extensions,
        Self::Clock,
    ];
}

/// How a step, or something a login can see, came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Ok,
    /// Fine to go on, with something worth knowing (TLS off, an extension
    /// missing, a clock that is off).
    Note,
    /// Connecting stopped here.
    Failed,
}

/// A step as it was taken: what it found, in the engine's own words, and
/// how long it took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub step: Step,
    pub level: Level,
    /// What was found: "bastion-eu-1 → 52.19.4.110", "TLSv1.3".
    pub detail: Box<str>,
    /// The server's or the network's own message, when the step failed.
    pub error: Option<Box<str>>,
    pub took: Duration,
}

/// One thing a login can or cannot see, for "What this login can see":
/// what it is, and the privilege, extension or version it rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    pub level: Level,
    pub what: Box<str>,
    pub because: Box<str>,
}

/// How to reach a database through an SSH bastion. The database's host and
/// port are then resolved and dialled from the bastion.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Route {
    pub host: Box<str>,
    pub port: u16,
    pub user: Box<str>,
    pub key: SshKey,
}

/// What signs in to the bastion: the agent signs, or a key file is
/// read when connecting. A file's passphrase, if it has one, is a secret
/// and travels apart from the route (Sequelizer keeps it in the Keychain).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SshKey {
    /// Each key ssh-agent holds, in turn (macOS keeps passphrase-protected
    /// keys there).
    Agent,
    /// A private key file, with or without a passphrase.
    File(Box<str>),
    /// A private key the person chose, copied into Sequelizer (its text is
    /// kept with the secrets and given when connecting); named here as
    /// the file was, `id_ed25519`. The original isn't read again.
    Kept(Box<str>),
    /// No key: the login's password, which travels where a passphrase
    /// would.
    Password,
}

impl Route {
    /// Port 22, keys from ssh-agent.
    #[must_use]
    pub fn new(host: &str, user: &str) -> Self {
        Self {
            host: host.into(),
            port: 22,
            user: user.into(),
            key: SshKey::Agent,
        }
    }

    #[must_use]
    pub fn with_port(self, port: u16) -> Self {
        Self { port, ..self }
    }

    #[must_use]
    pub fn with_key(self, key: SshKey) -> Self {
        Self { key, ..self }
    }
}
