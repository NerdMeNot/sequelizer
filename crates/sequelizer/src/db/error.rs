//! What went wrong on a connection, whichever engine it is to: the
//! drivers' own errors, asked the same questions.

use std::fmt;

use sequelizer_engine::{ConnectProblem, HostKey};

#[derive(Debug)]
pub enum Error {
    Pg(sequelizer_pg::Error),
    Lake(sequelizer_lake::Error),
    Sqlite(sequelizer_sqlite::Error),
    MySql(sequelizer_mysql::Error),
    /// A cloud's login: it gave none, or the server turned it down.
    Login(ConnectProblem, Box<str>),
    /// Something on this side, in words for the person.
    Here(Box<str>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pg(error) => error.fmt(f),
            Self::Lake(error) => error.fmt(f),
            Self::Sqlite(error) => error.fmt(f),
            Self::MySql(error) => error.fmt(f),
            Self::Login(_, words) | Self::Here(words) => f.write_str(words),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Pg(error) => error.source(),
            Self::Lake(error) => error.source(),
            Self::Sqlite(error) => error.source(),
            Self::MySql(error) => error.source(),
            Self::Login(..) | Self::Here(_) => None,
        }
    }
}

impl From<sequelizer_pg::Error> for Error {
    fn from(error: sequelizer_pg::Error) -> Self {
        Self::Pg(error)
    }
}

impl From<sequelizer_lake::Error> for Error {
    fn from(error: sequelizer_lake::Error) -> Self {
        Self::Lake(error)
    }
}

impl From<sequelizer_sqlite::Error> for Error {
    fn from(error: sequelizer_sqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<sequelizer_mysql::Error> for Error {
    fn from(error: sequelizer_mysql::Error) -> Self {
        Self::MySql(error)
    }
}

impl Error {
    /// Something on this side went wrong: a file, the secrets, a task.
    pub fn here(words: impl fmt::Display) -> Self {
        Self::Here(words.to_string().into())
    }

    /// The connection was lost, rather than the statement refused or
    /// failed: what was being committed may have been kept. A file has none
    /// to lose; a lake's engine is in this program too, but its catalog may
    /// be on a server, and a database of `SQLite`'s on Turso's.
    pub fn lost(&self) -> bool {
        match self {
            Self::Pg(error) => error.lost(),
            Self::MySql(error) => error.lost(),
            Self::Lake(error) => error.lost(),
            Self::Sqlite(error) => matches!(error, sequelizer_sqlite::Error::Unanswered(_)),
            Self::Login(..) | Self::Here(_) => false,
        }
    }

    /// The person stopped it.
    pub fn cancelled(&self) -> bool {
        match self {
            Self::Pg(error) => error.sql_state() == Some("57014"),
            Self::Lake(error) => error.interrupted(),
            Self::Sqlite(error) => error.interrupted(),
            Self::MySql(error) => error.interrupted(),
            Self::Login(..) | Self::Here(_) => false,
        }
    }

    /// The code the engine gave it, to look up.
    pub fn code(&self) -> Option<Box<str>> {
        match self {
            Self::Pg(error) => error.sql_state().map(Box::from),
            Self::MySql(error) => error.code().map(|code| code.to_string().into()),
            Self::Lake(_) | Self::Sqlite(_) | Self::Login(..) | Self::Here(_) => None,
        }
    }

    pub fn hint(&self) -> Option<&str> {
        match self {
            Self::Pg(error) => error.hint(),
            Self::Lake(error) => error.failure()?.hint.as_deref(),
            Self::Sqlite(_) | Self::MySql(_) | Self::Login(..) | Self::Here(_) => None,
        }
    }

    /// Where in `sql` it is, in bytes from its start.
    pub fn offset(&self, sql: &str) -> Option<usize> {
        match self {
            // PostgreSQL counts characters.
            Self::Pg(error) => sql
                .char_indices()
                .map(|(at, _)| at)
                .chain(std::iter::once(sql.len()))
                .nth(error.position()?),
            Self::Lake(error) => error.failure()?.at.filter(|at| sql.is_char_boundary(*at)),
            Self::Sqlite(error) => error.at().filter(|at| sql.is_char_boundary(*at)),
            Self::MySql(error) => error.at().filter(|at| sql.is_char_boundary(*at)),
            Self::Login(..) | Self::Here(_) => None,
        }
    }

    /// The login may not do what was asked.
    pub fn not_allowed(&self) -> bool {
        match self {
            Self::Pg(error) => error.not_allowed(),
            Self::MySql(error) => error.not_allowed(),
            Self::Lake(_) | Self::Sqlite(_) | Self::Login(..) | Self::Here(_) => false,
        }
    }

    /// The table the login may not touch, when the server names one.
    pub fn not_allowed_on(&self) -> Option<&str> {
        match self {
            Self::Pg(error) => error.not_allowed_on(),
            Self::MySql(error) => error.not_allowed_on(),
            Self::Lake(_) | Self::Sqlite(_) | Self::Login(..) | Self::Here(_) => None,
        }
    }

    /// The same of a login a cloud vouched for: no other password would
    /// be taken, so none is asked for.
    pub(super) fn of_login(self, by_cloud: bool) -> Self {
        let refused = matches!(
            self.connect_problem(),
            ConnectProblem::PasswordNeeded
                | ConnectProblem::PasswordRefused
                | ConnectProblem::NotAllowed
        );
        if by_cloud && refused {
            Self::Login(ConnectProblem::LoginRefused, self.to_string().into())
        } else {
            self
        }
    }

    /// Why connecting failed, for the connection screens.
    pub fn connect_problem(&self) -> ConnectProblem {
        match self {
            Self::Pg(error) => error.connect_problem(),
            Self::Lake(error) => error.connect_problem(),
            Self::Sqlite(error) => error.connect_problem(),
            Self::MySql(error) => error.connect_problem(),
            Self::Login(problem, _) => *problem,
            Self::Here(_) => ConnectProblem::Other,
        }
    }

    /// The schemas a lake's catalog could be in instead, where none is in
    /// the one looked in.
    pub fn lakes_found(&self) -> &[Box<str>] {
        match self {
            Self::Lake(error) => error.lakes_found(),
            _ => &[],
        }
    }

    /// The fingerprint of a bastion's key that isn't trusted yet.
    pub fn unknown_host_key(&self) -> Option<&HostKey> {
        match self {
            Self::Pg(error) => error.unknown_host_key(),
            Self::MySql(error) => error.unknown_host_key(),
            Self::Lake(_) | Self::Sqlite(_) | Self::Login(..) | Self::Here(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_lake::Failure;

    use super::{ConnectProblem, Error};

    /// Nobody can type another password for a login a cloud vouches for.
    #[test]
    fn a_login_a_cloud_vouches_for_is_never_asked_for_a_password() {
        let refused = || {
            Error::MySql(sequelizer_mysql::Error::SignIn {
                why: "Access denied for user 'ana'".into(),
                problem: ConnectProblem::PasswordRefused,
            })
        };
        let by_cloud = refused().of_login(true);
        assert_eq!(by_cloud.connect_problem(), ConnectProblem::LoginRefused);
        assert!(by_cloud.to_string().contains("Access denied"));
        let typed = refused().of_login(false);
        assert_eq!(typed.connect_problem(), ConnectProblem::PasswordRefused);
        let ours = Error::here("not signed in").of_login(true);
        assert_eq!(ours.connect_problem(), ConnectProblem::Other);
    }

    #[test]
    fn a_lakes_mistake_is_placed_in_bytes() {
        let failed = |at| {
            Error::Lake(sequelizer_lake::Error::Engine(Box::new(Failure {
                kind: "Binder".into(),
                message: "no".into(),
                hint: Some("try".into()),
                at: Some(at),
            })))
        };
        let sql = "SELECT 'é', nope";
        assert_eq!(failed(13).offset(sql), Some(13));
        assert_eq!(failed(9).offset(sql), None, "inside a letter");
        assert_eq!(failed(99).offset(sql), None);
        assert_eq!(failed(0).hint(), Some("try"));
        assert!(!failed(0).lost() && !failed(0).cancelled());
        assert_eq!(Error::here("gone").to_string(), "gone");
        let unanswered = sequelizer_sqlite::Error::Unanswered("no word".into());
        assert!(Error::Sqlite(unanswered).lost());
    }
}
