//! Why something failed, in words for the person.

use std::io;

use sequelizer_engine::optimise::CantTry;
use sequelizer_engine::result::PageTooLarge;
use sequelizer_engine::{ConnectProblem, Dialect, Unsupported};
use sequelizer_net::WayFailure;
use sequelizer_net::dial::DialError;
use sequelizer_net::from_io;
use sequelizer_sql::{TokenKind, tokens};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server refused or failed, by its own number.
    #[error("{message}")]
    Server {
        code: u16,
        state: Box<str>,
        message: Box<str>,
        /// Where in the statement, in bytes from its start.
        at: Option<usize>,
    },
    #[error(transparent)]
    Unsupported(#[from] Unsupported),
    #[error("TLS: {0}")]
    Tls(Box<str>),
    /// The server offers no encryption, and it was asked for.
    #[error("{0}")]
    NoTls(Box<str>),
    /// Signing in can't go on, for a reason of its own.
    #[error("{why}")]
    SignIn {
        why: Box<str>,
        problem: ConnectProblem,
    },
    /// This session may not run that.
    #[error("{0}")]
    Refused(Box<str>),
    #[error("the server sent {0}")]
    Unexpected(Box<str>),
    /// Finding or reaching the host failed, or the connection ended.
    #[error("{0}")]
    Network(Box<io::Error>),
    #[error("{}", .0.message)]
    Way(Box<WayFailure>),
    /// It took longer than it was given.
    #[error("stopped after {0} s, the most it was given")]
    TooLong(u64),
    #[error(transparent)]
    TooLarge(#[from] PageTooLarge),
    /// A change of Optimise's can't be tried.
    #[error(transparent)]
    CantTry(#[from] CantTry),
}

/// Why this session may not run something.
pub fn refused(why: impl Into<Box<str>>) -> Error {
    Error::Refused(why.into())
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Network(Box::new(error))
    }
}

impl From<DialError> for Error {
    fn from(error: DialError) -> Self {
        match error {
            DialError::Network(error) => error.into(),
            DialError::Way(failure) => Self::Way(Box::new(failure)),
        }
    }
}

/// The numbers servers give the failures told apart here.
pub mod code {
    pub const ACCESS_DENIED: u16 = 1045;
    pub const INTERRUPTED: u16 = 1317;
    /// `max_execution_time` ran out: `MySQL`'s, then `MariaDB`'s.
    pub const TOOK_TOO_LONG: [u16; 2] = [3024, 1969];
}

impl Error {
    /// The server's number for it.
    #[must_use]
    pub const fn code(&self) -> Option<u16> {
        match self {
            Self::Server { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// Where in the statement it is, when the server says.
    #[must_use]
    pub const fn at(&self) -> Option<usize> {
        match self {
            Self::Server { at, .. } => *at,
            _ => None,
        }
    }

    /// The connection was lost, rather than the statement refused or
    /// failed: a new connection may well work.
    #[must_use]
    pub const fn lost(&self) -> bool {
        // The server is shutting down, or ended this session.
        matches!(self, Self::Network(_)) || matches!(self.code(), Some(1053 | 1927 | 4031))
    }

    /// The person stopped it.
    #[must_use]
    pub fn interrupted(&self) -> bool {
        self.code() == Some(code::INTERRUPTED)
    }

    /// The login may not do what was asked.
    #[must_use]
    pub const fn not_allowed(&self) -> bool {
        matches!(
            self.code(),
            Some(1044 | 1142 | 1143 | 1227 | 1345 | 1370 | 1419 | 1449)
        )
    }

    /// The table the login may not touch, when the server names one:
    /// "SELECT command denied to user 'a'@'b' for table 'orders'", or
    /// ``for table `shop`.`orders` `` from `MariaDB`.
    #[must_use]
    pub fn not_allowed_on(&self) -> Option<&str> {
        let Self::Server {
            code: 1142 | 1143,
            message,
            ..
        } = self
        else {
            return None;
        };
        let (_, named) = message.rsplit_once(" for table ")?;
        let last = named.rsplit('.').next()?;
        Some(last.trim_matches(['\'', '`', ' ']))
    }

    /// The fingerprint of a bastion's key that isn't trusted yet.
    #[must_use]
    pub fn unknown_host_key(&self) -> Option<&sequelizer_engine::HostKey> {
        match self {
            Self::Way(failure) => failure.host_key.as_ref(),
            _ => None,
        }
    }

    /// Why connecting failed, for the connection screens.
    #[must_use]
    pub fn connect_problem(&self) -> ConnectProblem {
        match self {
            Self::Unsupported(unsupported) => ConnectProblem::TooOld(*unsupported),
            Self::Tls(_) => ConnectProblem::Tls,
            Self::NoTls(_) => ConnectProblem::NoTls,
            Self::SignIn { problem, .. } => *problem,
            Self::Network(error) => from_io(error),
            Self::Way(failure) => failure.problem,
            Self::Server { code, .. } => match code {
                &code::ACCESS_DENIED => ConnectProblem::PasswordRefused,
                1049 => ConnectProblem::NoSuchDatabase,
                // `require_secure_transport` is on.
                3159 => ConnectProblem::TlsWanted,
                // To the database; from here; not any more; its password ran
                // out; the account is locked.
                1044 | 1129 | 1130 | 1820 | 1862 | 3118 | 4151 => ConnectProblem::NotAllowed,
                _ => ConnectProblem::Other,
            },
            _ => ConnectProblem::Other,
        }
    }

    /// The same, with where in `sql` it is, as far as its words tell.
    #[must_use]
    pub fn in_statement(self, sql: &str) -> Self {
        match self {
            Self::Server {
                code,
                state,
                message,
                at: None,
            } => Self::Server {
                code,
                state,
                at: place(code, &message, sql),
                message,
            },
            error => error,
        }
    }
}

fn place(code: u16, message: &str, sql: &str) -> Option<usize> {
    match code {
        // "… near 'form orders' at line 2", up to 80 characters of it.
        1064 => {
            let (_, near) = message.split_once(" near '")?;
            let (near, line) = near.rsplit_once("' at line ")?;
            if near.is_empty() {
                return Some(sql.trim_end().len());
            }
            let line: usize = line.trim().parse().ok()?;
            let line_of = |at: usize| Some(sql.get(..at)?.matches('\n').count() + 1);
            let found = |at: &usize| line_of(*at) == Some(line);
            let mut places = sql.match_indices(near).map(|(at, _)| at);
            // The line is counted from the statement's first word.
            places
                .clone()
                .find(found)
                .or_else(|| places.next().filter(|_| sql.matches(near).count() == 1))
        }
        // "Unknown column 'o.nope' in 'field list'", "Table 'shop.nope'
        // doesn't exist", "FUNCTION shop.nope does not exist".
        1054 | 1146 | 1305 => {
            let named = message.split('\'').nth(1).or_else(|| {
                let words = message.split(' ');
                words.skip(1).find(|word| word.contains('.'))
            })?;
            let last = named.rsplit('.').next()?;
            word(sql, named).or_else(|| word(sql, last))
        }
        _ => None,
    }
}

/// Where `named` stands in `sql` as a word of its own, outside texts and
/// comments.
fn word(sql: &str, named: &str) -> Option<usize> {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$');
    let quiet: Vec<_> = tokens(Dialect::MySql, sql)
        .filter(|token| matches!(token.kind, TokenKind::Comment | TokenKind::String))
        .map(|token| token.range)
        .collect();
    sql.match_indices(named)
        .find(|(at, _)| {
            let before = sql.get(..*at).and_then(|s| s.chars().next_back());
            let after = sql.get(at + named.len()..).and_then(|s| s.chars().next());
            !part(before) && !part(after) && !quiet.iter().any(|range| range.contains(at))
        })
        .map(|(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(code: u16, message: &str) -> Error {
        Error::Server {
            code,
            state: "42000".into(),
            message: message.into(),
            at: None,
        }
    }

    #[test]
    fn a_mistake_is_placed() {
        let at = |code, message: &str, sql: &str| server(code, message).in_statement(sql).at();
        let near = "You have an error in your SQL syntax; check the manual for the right syntax \
             to use near 'form orders' at line 2";
        assert_eq!(at(1064, near, "SELECT 1\nform orders"), Some(9));
        assert_eq!(at(1064, near, "\n\nSELECT 1\nform orders"), Some(11));
        let end = "… to use near '' at line 1";
        assert_eq!(at(1064, end, "SELECT (1  "), Some(9));
        assert_eq!(at(1064, "… near 'x' at line 9", "x x"), None);
        assert_eq!(at(1064, "odd", "x"), None);
        let column = "Unknown column 'nope' in 'field list'";
        assert_eq!(at(1054, column, "SELECT 'nope', nope2, nope"), Some(22));
        let table = "Table 'shop.nope' doesn't exist";
        assert_eq!(at(1146, table, "SELECT * FROM nope"), Some(14));
        let function = "FUNCTION shop.nope does not exist";
        assert_eq!(at(1305, function, "SELECT nope(1)"), Some(7));
    }

    #[test]
    fn a_refused_table_is_named() {
        for message in [
            "SELECT command denied to user 'ro'@'172.17.0.1' for table 'orders'",
            "SELECT command denied to user 'ro'@'172.17.0.1' for table `shop`.`orders`",
        ] {
            let error = server(1142, message);
            assert_eq!(error.not_allowed_on(), Some("orders"));
            assert!(error.not_allowed());
        }
        assert_eq!(server(1064, "for table 'a'").not_allowed_on(), None);
        assert!(server(1317, "Query execution was interrupted").interrupted());
        assert!(Error::from(io::Error::from(io::ErrorKind::BrokenPipe)).lost());
        assert_eq!(
            server(3159, "no").connect_problem(),
            ConnectProblem::TlsWanted
        );
        assert_eq!(
            server(1045, "no").connect_problem(),
            ConnectProblem::PasswordRefused
        );
    }
}
