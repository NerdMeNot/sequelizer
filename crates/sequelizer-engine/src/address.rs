//! Where a server is and as whom, as a URL or a typed address says it.

use std::fmt;

use crate::{Engine, TlsMode};

/// What an address says. Anything it leaves out is `None`, for the form to
/// fill with its own default.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ServerAddress {
    /// Which engine it is of, where its scheme says so.
    pub engine: Option<Engine>,
    pub host: Option<Box<str>>,
    pub port: Option<u16>,
    pub user: Option<Box<str>>,
    pub database: Option<Box<str>>,
    /// A password written in it. Whoever reads it moves it to the secrets;
    /// it is never saved with the rest.
    pub password: Option<Box<str>>,
    pub tls: Option<TlsMode>,
}

impl fmt::Debug for ServerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAddress")
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("database", &self.database)
            .field("password", &self.password.as_ref().map(|_| "…"))
            .field("tls", &self.tls)
            .finish()
    }
}
