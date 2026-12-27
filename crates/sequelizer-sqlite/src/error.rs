//! Why something failed, in words for the person.

use rusqlite::ErrorCode;
use sequelizer_engine::ConnectProblem;
use sequelizer_engine::result::PageTooLarge;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// `SQLite` refused or failed.
    #[error("{message}")]
    Engine {
        code: ErrorCode,
        /// The fuller code, which says which rule a row broke.
        extended: i32,
        message: Box<str>,
        /// Where in the statement, in bytes from its start.
        at: Option<usize>,
    },
    /// This session may not run that.
    #[error("{0}")]
    Refused(Box<str>),
    #[error("there is no file at {0}")]
    NoFile(Box<str>),
    /// The server a database is on couldn't be asked, or didn't let us in.
    #[error("{why}")]
    Server {
        why: Box<str>,
        problem: ConnectProblem,
    },
    /// The server was sent something and never said how it went: it may
    /// have done it.
    #[error("{0}")]
    Unanswered(Box<str>),
    #[error("{0}")]
    Unexpected(Box<str>),
    #[error(transparent)]
    TooLarge(#[from] PageTooLarge),
}

/// Why this session may not run something.
pub fn refused(why: impl Into<Box<str>>) -> Error {
    Error::Refused(why.into())
}

impl Error {
    /// What a server said of a statement, and where in it.
    #[must_use]
    pub fn said(message: impl Into<Box<str>>, at: Option<usize>) -> Self {
        Self::Engine {
            code: ErrorCode::Unknown,
            extended: 0,
            message: message.into(),
            at,
        }
    }

    /// The person stopped a statement a server was running.
    #[must_use]
    pub fn stopped(message: &str) -> Self {
        Self::Engine {
            code: ErrorCode::OperationInterrupted,
            extended: 0,
            message: message.into(),
            at: None,
        }
    }

    /// Where in the statement it is, when `SQLite` says.
    #[must_use]
    pub const fn at(&self) -> Option<usize> {
        match self {
            Self::Engine { at, .. } => *at,
            _ => None,
        }
    }

    const fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Engine { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// The person stopped it.
    #[must_use]
    pub fn interrupted(&self) -> bool {
        self.code() == Some(ErrorCode::OperationInterrupted)
    }

    /// Why opening the file failed, for the connection screens.
    #[must_use]
    pub const fn connect_problem(&self) -> ConnectProblem {
        match (self, self.code()) {
            (Self::Server { problem, .. }, _) => *problem,
            (Self::NoFile(_), _) => ConnectProblem::NoFile,
            (_, Some(ErrorCode::NotADatabase)) => ConnectProblem::NotThatFile,
            (_, Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)) => {
                ConnectProblem::HeldElsewhere
            }
            _ => ConnectProblem::Other,
        }
    }

    /// The same failure of a statement that had `extra` bytes put before
    /// it.
    #[must_use]
    pub fn after(self, extra: usize) -> Self {
        match self {
            Self::Engine {
                code,
                extended,
                message,
                at,
            } => Self::Engine {
                code,
                extended,
                message,
                at: at.and_then(|at| at.checked_sub(extra)),
            },
            other => other,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        let engine = |said: rusqlite::ffi::Error, words: Option<String>, at| Self::Engine {
            code: said.code,
            extended: said.extended_code,
            message: in_words(said.code, words.unwrap_or_else(|| said.to_string())).into(),
            at,
        };
        match error {
            rusqlite::Error::SqliteFailure(said, words) => engine(said, words, None),
            rusqlite::Error::SqlInputError {
                error, msg, offset, ..
            } => engine(error, Some(msg), usize::try_from(offset).ok()),
            other => Self::Unexpected(other.to_string().into()),
        }
    }
}

/// `SQLite`'s own words, but for the few that say too little.
fn in_words(code: ErrorCode, said: String) -> String {
    match code {
        ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
            "Another program is writing to this file (it is locked): try again once it is done"
                .to_owned()
        }
        ErrorCode::NotADatabase => "This isn't an SQLite database, or it is encrypted".to_owned(),
        ErrorCode::ReadOnly => {
            format!("This file can only be read here ({said})")
        }
        _ => said,
    }
}
