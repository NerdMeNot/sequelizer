//! Why something failed, in words for the person.

use sequelizer_engine::ConnectProblem;
use sequelizer_engine::json::{self, Step};
use sequelizer_engine::result::PageTooLarge;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// `DuckDB` refused or failed.
    #[error("{}", .0.message)]
    Engine(Box<Failure>),
    /// The AI's session may not run this.
    #[error("{0}")]
    Refused(Box<str>),
    /// The catalog's file isn't there.
    #[error("there is no file at {0}")]
    NoCatalog(Box<str>),
    /// The PostgreSQL schema looked in has no lake, and others there do.
    #[error(
        "There is no lake in the schema {looked_in}. This database has one in {}.",
        found.join(", ")
    )]
    InAnotherSchema {
        looked_in: Box<str>,
        found: Box<[Box<str>]>,
    },
    /// The `DuckDB` file isn't there.
    #[error("there is no file at {0}")]
    NoFile(Box<str>),
    /// The file is open here already, as a lake's catalog (`true`) or as
    /// a database of its own, and can only be one at a time.
    #[error(
        "This file is open in another window as {}: close that window first",
        if *.0 { "a DuckLake's catalog" } else { "a DuckDB database" }
    )]
    OpenAsAnother(bool),
    /// The catalog opened, but not the lake's files; or the database is a
    /// file in a store, and that didn't.
    #[error(transparent)]
    Files(Box<Self>),
    #[error("{0}")]
    Unexpected(Box<str>),
    #[error(transparent)]
    TooLarge(#[from] PageTooLarge),
}

/// What `DuckDB` said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// `Parser`, `Binder`, `Catalog`, `IO`…; empty when it didn't say.
    pub kind: Box<str>,
    pub message: Box<str>,
    /// What it suggests, when it does.
    pub hint: Option<Box<str>>,
    /// Where in the statement, in bytes from its start.
    pub at: Option<usize>,
}

impl Error {
    #[must_use]
    pub fn failure(&self) -> Option<&Failure> {
        match self {
            Self::Engine(failure) => Some(failure),
            Self::Files(error) => error.failure(),
            _ => None,
        }
    }

    /// The schemas of the catalog's database that do hold a lake, where
    /// the one looked in doesn't.
    #[must_use]
    pub fn lakes_found(&self) -> &[Box<str>] {
        match self {
            Self::InAnotherSchema { found, .. } => found,
            _ => &[],
        }
    }

    /// The person stopped it.
    #[must_use]
    pub fn interrupted(&self) -> bool {
        self.failure().is_some_and(|failure| {
            &*failure.kind == "INTERRUPT"
                || &*failure.kind == "Interrupt"
                || failure.message.starts_with("Interrupted")
        })
    }

    /// The transaction can only be rolled back now.
    #[must_use]
    pub fn aborted(&self) -> bool {
        self.failure().is_some_and(|failure| {
            failure.message.contains("transaction is aborted")
                || failure.message.contains("transaction has been invalidated")
        })
    }

    /// The line to the catalog's server went as a commit crossed it. The
    /// server may have kept the changes: `DuckDB` says it failed either way.
    #[must_use]
    pub fn lost(&self) -> bool {
        self.failure().is_some_and(|failure| {
            let hint = failure.hint.as_deref().unwrap_or_default();
            // libpq's words, for each way a line goes.
            let gone = |said: &str| {
                [
                    "server closed the connection",
                    "connection has been closed",
                    "connection to server was lost",
                    "no connection to the server",
                    "could not receive data from server",
                    "could not send data to server",
                    "SSL SYSCALL error",
                    "terminating connection",
                ]
                .iter()
                .any(|words| said.contains(words))
            };
            failure.message.contains("ailed to commit") && (gone(&failure.message) || gone(hint))
        })
    }

    /// Why opening the lake failed, for the connection screens.
    #[must_use]
    pub fn connect_problem(&self) -> ConnectProblem {
        match self {
            Self::NoCatalog(_) | Self::InAnotherSchema { .. } => return ConnectProblem::NoLake,
            Self::NoFile(_) => return ConnectProblem::NoFile,
            Self::OpenAsAnother(_) => return ConnectProblem::HeldElsewhere,
            _ => {}
        }
        let Some(failure) = self.failure() else {
            return ConnectProblem::Other;
        };
        let said = |words: &[&str]| words.iter().any(|word| failure.message.contains(word));
        if matches!(self, Self::Files(_)) && !said(&["not a valid DuckDB database file"]) {
            return if is_refused(&failure.message) {
                ConnectProblem::FilesRefused
            } else {
                ConnectProblem::FilesUnreachable
            };
        }
        if said(&["not a valid DuckDB database file"]) {
            ConnectProblem::NotThatFile
        } else if said(&["creating a new DuckLake is explicitly disabled"]) {
            ConnectProblem::NoLake
        } else if said(&["Conflicting lock is held", "Could not set lock on file"]) {
            ConnectProblem::HeldElsewhere
        } else if said(&["no password supplied"]) {
            ConnectProblem::PasswordNeeded
        } else if said(&["password authentication failed"]) {
            ConnectProblem::PasswordRefused
        } else if said(&["pg_hba.conf"]) && said(&["no encryption", "SSL off"]) {
            ConnectProblem::TlsWanted
        } else if said(&["no pg_hba.conf entry", "is not permitted to log in"]) {
            ConnectProblem::NotAllowed
        } else if said(&["could not translate host name"]) {
            ConnectProblem::UnknownHost
        } else if said(&["timeout expired", "timed out"]) {
            ConnectProblem::TimedOut
        } else if said(&[
            "Connection refused",
            "could not connect",
            "No route to host",
        ]) {
            ConnectProblem::Unreachable
        } else if said(&["server does not support SSL"]) {
            ConnectProblem::NoTls
        } else if said(&["SSL error", "certificate verify failed"]) {
            ConnectProblem::Tls
        } else if said(&["database \"", "does not exist"])
            && failure.message.contains("FATAL")
            && failure.message.contains("does not exist")
        {
            ConnectProblem::NoSuchDatabase
        } else {
            ConnectProblem::Other
        }
    }

    /// The same failure of a statement that had `extra` bytes put before
    /// it.
    pub(crate) fn after(self, extra: usize) -> Self {
        match self {
            Self::Engine(failure) => Self::Engine(Box::new(Failure {
                at: failure.at.and_then(|at| at.checked_sub(extra)),
                ..*failure
            })),
            other => other,
        }
    }
}

impl From<duckdb::Error> for Error {
    fn from(error: duckdb::Error) -> Self {
        match error {
            duckdb::Error::DuckDBFailure(_, Some(said)) => Self::Engine(Box::new(read(&said))),
            other => Self::Engine(Box::new(Failure {
                kind: "".into(),
                message: other.to_string().into(),
                hint: None,
                at: None,
            })),
        }
    }
}

/// Reads what `DuckDB` said: the JSON it is asked to say it in, or, from
/// its parser, plain words with the line below them.
fn read(said: &str) -> Failure {
    json_said(said).unwrap_or_else(|| plain_said(said))
}

fn json_said(said: &str) -> Option<Failure> {
    let text = said.trim();
    // Some wrap the JSON in words of their own.
    let text = text.get(text.find("{\"exception_type\"")?..)?;
    let lines = json::lines(text)?;
    let field = |name: &str| {
        lines.iter().find_map(|line| match line.path.as_deref()? {
            [Step::Key(key)] if **key == *name => line.scalar.as_ref()?.text().map(str::to_owned),
            _ => None,
        })
    };
    let whole = field("exception_message")?;
    let (message, hint) = parted(&whole);
    Some(Failure {
        kind: field("exception_type").unwrap_or_default().into(),
        message,
        hint,
        at: field("position").and_then(|at| at.parse().ok()),
    })
}

/// The first line is what went wrong; what follows it is advice.
fn parted(whole: &str) -> (Box<str>, Option<Box<str>>) {
    let whole = whole.trim();
    match whole.split_once('\n') {
        Some((message, advice)) if !advice.trim().is_empty() => {
            (message.trim().into(), Some(advice.trim().into()))
        }
        _ => (whole.into(), None),
    }
}

/// `Parser Error: syntax error at or near "1"`, a line of the statement,
/// and a caret under where it is.
fn plain_said(said: &str) -> Failure {
    let (words, shown) = said.split_once("\n\nLINE ").unwrap_or((said, ""));
    let (kind, message) = match words.split_once(" Error: ") {
        Some((kind, message)) if !kind.contains(char::is_whitespace) => (kind, message),
        _ => ("", words),
    };
    let (message, hint) = parted(message);
    Failure {
        kind: kind.into(),
        message,
        hint,
        at: caret(shown),
    }
}

/// Where the caret points, when the statement's first line is shown whole.
fn caret(shown: &str) -> Option<usize> {
    let mut lines = shown.lines();
    let first = lines.next()?;
    let pointer = lines.next()?;
    let (number, text) = first.split_once(": ")?;
    let before = "LINE ".len() + number.len() + ": ".len();
    if number != "1" || text.starts_with("...") {
        return None;
    }
    let across = pointer.find('^')?.checked_sub(before)?;
    // The caret counts characters across; the statement, bytes along.
    text.char_indices().nth(across).map(|(at, _)| at)
}

/// Whether a store answered that the way in was refused: 401 or 403 as a
/// status, never as part of the file's own name, which the message says
/// too.
fn is_refused(message: &str) -> bool {
    ["401", "403"].iter().any(|status| {
        message.match_indices(status).any(|(at, _)| {
            let before = message.get(..at).and_then(|text| text.chars().next_back());
            let mut after = message.get(at + status.len()..).unwrap_or("").chars();
            let begins = before.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | ':' | '='));
            let ends = match after.next() {
                Some('.') => after.next().is_none_or(char::is_whitespace),
                next => {
                    next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ',' | ':' | ';'))
                }
            };
            begins && ends
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_in_json_says_what_where_and_what_to_try() {
        let failure = read(
            "{\"exception_type\":\"Catalog\",\"exception_message\":\"Table with name nope does \
             not exist!\\nDid you mean \\\"orders\\\"?\",\"position\":\"14\",\"type\":\"Table\"}",
        );
        assert_eq!(&*failure.kind, "Catalog");
        assert_eq!(&*failure.message, "Table with name nope does not exist!");
        assert_eq!(failure.hint.as_deref(), Some("Did you mean \"orders\"?"));
        assert_eq!(failure.at, Some(14));
    }

    /// `DuckDB` 2.0.1's own words, with its command line on the file.
    #[test]
    fn a_catalog_another_program_has_open_is_told_apart() {
        let failure = Error::Engine(Box::new(read(
            "{\"exception_type\":\"IO\",\"exception_message\":\"Failed to attach DuckLake \
             MetaData \\\"__ducklake_metadata_a\\\" at path + \\\"/lk/a.ducklake\\\"Could not \
             set lock on file \\\"/lk/a.ducklake\\\": Conflicting lock is held in /bin/duckdb \
             (PID 73197) by user ana.\"}",
        )));
        assert_eq!(failure.connect_problem(), ConnectProblem::HeldElsewhere);
    }

    #[test]
    fn a_failure_in_words_is_placed_by_its_caret() {
        let failure = read(
            "Parser Error: syntax error at or near \"1\"\n\nLINE 1: SELEC 1;\n              ^",
        );
        assert_eq!(&*failure.message, "syntax error at or near \"1\"");
        assert_eq!(failure.at, Some(6));
        let cut = read("Parser Error: no\n\nLINE 1: ...a 1;\n              ^");
        assert_eq!(cut.at, None);
        let later = read("Parser Error: no\n\nLINE 2: a 1;\n              ^");
        assert_eq!(later.at, None);
    }

    #[test]
    fn anything_else_is_said_as_it_is() {
        assert_eq!(&*read("something odd").message, "something odd");
        assert_eq!(&*read("").message, "");
        assert_eq!(read("{\"exception_type\"").at, None);
    }

    #[test]
    fn a_failed_sign_in_is_told_from_a_server_that_isnt_there() {
        let problem = |message: &str| {
            Error::Engine(Box::new(Failure {
                kind: "IO".into(),
                message: message.into(),
                hint: None,
                at: None,
            }))
            .connect_problem()
        };
        assert_eq!(
            problem("Unable to connect: FATAL: password authentication failed for user \"a\""),
            ConnectProblem::PasswordRefused
        );
        assert_eq!(
            problem("Unable to connect: fe_sendauth: no password supplied"),
            ConnectProblem::PasswordNeeded
        );
        assert_eq!(
            problem("connection to server at \"127.0.0.1\", port 1 failed: Connection refused"),
            ConnectProblem::Unreachable
        );
        assert_eq!(
            problem("FATAL:  no pg_hba.conf entry for host \"::1\", user \"a\", no encryption"),
            ConnectProblem::TlsWanted
        );
        assert_eq!(
            problem("FATAL:  database \"x\" does not exist"),
            ConnectProblem::NoSuchDatabase
        );
    }

    #[test]
    fn a_number_in_a_files_name_is_no_refusal() {
        for refused in [
            "HTTP GET error on 'https://a.b/c.parquet' (HTTP 403)",
            "HTTP Error: 401 Unauthorized",
            "status code: 403.",
        ] {
            assert!(is_refused(refused), "{refused}");
        }
        for missing in [
            "Cannot open file \"/tmp/sqz-lake-40312-0/files/t.parquet\": No such file",
            "Cannot open file \"/data/401/ducklake-0193-403.parquet\"",
            "HTTP GET error on 's3://b/year 403/a.parquet' (HTTP 404)",
        ] {
            assert!(!is_refused(missing), "{missing}");
        }
    }
}
