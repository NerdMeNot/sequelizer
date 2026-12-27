//! Where a server is and as whom, as a URL or a typed address says it.

use std::borrow::Cow;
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

/// Whether `host` is a socket, on the machine it is reached from, or the
/// folder of one: a path, where a server elsewhere has a name.
#[must_use]
pub fn is_socket(host: &str) -> bool {
    host.starts_with('/')
}

/// What is dialled for `host`: itself, or its socket's own path. The
/// socket of `PostgreSQL` is given by the folder it is in, and named after
/// the port; that of `MySQL` by its path.
#[must_use]
pub fn dialled(engine: Engine, host: &str, port: u16) -> Cow<'_, str> {
    const NAMED: &str = ".s.PGSQL.";
    let named = host
        .rsplit('/')
        .next()
        .is_some_and(|n| n.starts_with(NAMED));
    if engine == Engine::Postgres && is_socket(host) && !named {
        Cow::Owned(format!("{}/{NAMED}{port}", host.trim_end_matches('/')))
    } else {
        Cow::Borrowed(host)
    }
}

/// Where a server is, in words: `db.example.eu:5432`, or its socket.
#[must_use]
pub fn place(engine: Engine, host: &str, port: u16) -> String {
    if is_socket(host) {
        dialled(engine, host, port).into_owned()
    } else if crate::way::is_instance(host) {
        // Google's name for it: its proxy knows the port.
        host.to_owned()
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_socket_is_dialled_by_its_path_and_said_so() {
        let said = |engine, host| place(engine, host, 5433);
        for (engine, host, path) in [
            (Engine::Postgres, "/tmp", "/tmp/.s.PGSQL.5433"),
            (Engine::Postgres, "/tmp/", "/tmp/.s.PGSQL.5433"),
            (Engine::Postgres, "/a/.s.PGSQL.5", "/a/.s.PGSQL.5"),
            (Engine::MySql, "/tmp/mysql.sock", "/tmp/mysql.sock"),
            (Engine::Postgres, "db.eu", "db.eu:5433"),
            (Engine::Postgres, "shop:eu-w1:a", "shop:eu-w1:a"),
        ] {
            assert_eq!(said(engine, host), path);
        }
        assert_eq!(dialled(Engine::Postgres, "db.eu", 5433), "db.eu");
    }
}
