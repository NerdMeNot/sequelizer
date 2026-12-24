//! Sorting a failed connect into an engine-neutral [`ConnectProblem`].

use std::error::Error as StdError;
use std::io;

use sequelizer_engine::ConnectProblem;

use crate::Error;

impl Error {
    /// Why connecting failed, for the connection screens. Meaningful for
    /// errors from [`crate::Server::connect`].
    #[must_use]
    pub fn connect_problem(&self) -> ConnectProblem {
        match self {
            Self::Unsupported(unsupported) => ConnectProblem::TooOld(*unsupported),
            Self::Tls(_) => ConnectProblem::Tls,
            Self::Postgres(error) => {
                match error.code().map(tokio_postgres::error::SqlState::code) {
                    // invalid_password
                    Some("28P01") => ConnectProblem::PasswordRefused,
                    // invalid_authorization_specification: no pg_hba.conf
                    // line for this address, or a role that cannot log in.
                    Some("28000") => ConnectProblem::NotAllowed,
                    // invalid_catalog_name
                    Some("3D000") => ConnectProblem::NoSuchDatabase,
                    Some(_) => ConnectProblem::Other,
                    None => from_chain(&**error),
                }
            }
            Self::Network(error) => from_io(error),
            Self::Ssh(failure) => failure.problem,
            Self::Refused(_)
            | Self::Unexpected(_)
            | Self::Parameters(_)
            | Self::Password(_)
            | Self::CantTry(_) => ConnectProblem::Other,
        }
    }
}

/// Looks through an error and what caused it for a TLS or network reason,
/// or a password the server asked for and was not given.
fn from_chain(error: &(dyn StdError + 'static)) -> ConnectProblem {
    let mut next = Some(error);
    while let Some(error) = next {
        // tokio-postgres gives a missing password no kind of its own: a
        // configuration error whose cause says so.
        if error.to_string() == "password missing" {
            return ConnectProblem::PasswordNeeded;
        }
        if error.is::<rustls::Error>() {
            return ConnectProblem::Tls;
        }
        if let Some(io) = error.downcast_ref::<io::Error>() {
            // TLS failures arrive as an IO error wrapping rustls's.
            if io
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .is_some()
            {
                return ConnectProblem::Tls;
            }
            return from_io(io);
        }
        next = error.source();
    }
    ConnectProblem::Other
}

pub(crate) fn from_io(error: &io::Error) -> ConnectProblem {
    match error.kind() {
        io::ErrorKind::TimedOut => ConnectProblem::TimedOut,
        io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::HostUnreachable
        | io::ErrorKind::AddrNotAvailable => ConnectProblem::Unreachable,
        // A failed name lookup has no kind of its own; the resolver's
        // message is the only sign.
        _ if error.to_string().contains("lookup address") => ConnectProblem::UnknownHost,
        _ => ConnectProblem::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use sequelizer_engine::{ConnectProblem, Engine, Unsupported, Version};

    use super::{from_chain, from_io};
    use crate::Error;

    #[test]
    fn network_failures_are_told_apart() {
        let io = |kind, text: &str| from_io(&io::Error::new(kind, text.to_owned()));
        assert_eq!(
            io(io::ErrorKind::TimedOut, "connection timed out"),
            ConnectProblem::TimedOut
        );
        assert_eq!(
            io(io::ErrorKind::ConnectionRefused, "refused"),
            ConnectProblem::Unreachable
        );
        assert_eq!(
            io(
                io::ErrorKind::Other,
                "failed to lookup address information: nodename nor servname provided"
            ),
            ConnectProblem::UnknownHost
        );
        assert_eq!(io(io::ErrorKind::Other, "something"), ConnectProblem::Other);
    }

    #[test]
    fn a_password_the_server_asked_for_and_did_not_get_is_named() {
        #[derive(Debug)]
        struct Missing;
        impl std::fmt::Display for Missing {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("password missing")
            }
        }
        impl std::error::Error for Missing {}
        let wrapped = io::Error::other(Missing);
        // The wrapper's own words are the cause's; the chain is what counts.
        assert_eq!(from_chain(&Missing), ConnectProblem::PasswordNeeded);
        assert_eq!(from_chain(&wrapped), ConnectProblem::PasswordNeeded);
    }

    #[test]
    fn a_tls_error_inside_an_io_error_is_a_tls_problem() {
        let wrapped = io::Error::new(io::ErrorKind::InvalidData, rustls::Error::DecryptError);
        assert_eq!(from_chain(&wrapped), ConnectProblem::Tls);
    }

    #[test]
    fn an_old_server_says_which_version_it_was() {
        let old = Unsupported {
            engine: Engine::Postgres,
            found: Version::new(13, 9),
            oldest: Version::new(14, 0),
        };
        assert_eq!(
            Error::Unsupported(old).connect_problem(),
            ConnectProblem::TooOld(old)
        );
    }
}
