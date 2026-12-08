//! Reading a connection URL (`postgres://user@host:5432/db?sslmode=…`) or
//! a libpq key=value string into its parts.

use std::str::FromStr;

use sequelizer_engine::TlsMode;
use tokio_postgres::config::Host;

use crate::Error;

/// What a connection URL says. Anything it leaves out is `None`, for the
/// form to fill with its own default.
#[derive(PartialEq, Eq)]
pub struct ParsedUrl {
    pub host: Option<Box<str>>,
    pub port: Option<u16>,
    pub user: Option<Box<str>>,
    pub database: Option<Box<str>>,
    /// A password written into the URL. The caller moves it to the
    /// Keychain; it is never saved with the rest.
    pub password: Option<Box<str>>,
    pub tls: Option<TlsMode>,
}

impl std::fmt::Debug for ParsedUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedUrl")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("database", &self.database)
            .field("password", &self.password.as_ref().map(|_| "…"))
            .field("tls", &self.tls)
            .finish()
    }
}

/// Reads `text` as a PostgreSQL connection URL or key=value string.
pub fn parse_url(text: &str) -> Result<ParsedUrl, Error> {
    let (rest, sslmode) = take_sslmode(text.trim());
    let tls = match sslmode {
        None => None,
        Some("disable") => Some(TlsMode::Off),
        // We never fall back to plain text, so "allow" and "prefer" mean
        // encrypted; the form shows it before anything is saved.
        Some("allow" | "prefer" | "require") => Some(TlsMode::Require),
        Some("verify-ca" | "verify-full") => Some(TlsMode::Verify),
        Some(other) => return Err(Error::Unexpected(format!("sslmode {other:?}").into())),
    };
    let config = tokio_postgres::Config::from_str(&rest)
        .map_err(|error| Error::Postgres(Box::new(error)))?;
    let host = config.get_hosts().first().and_then(|host| match host {
        Host::Tcp(name) => Some(name.as_str().into()),
        // A socket directory is not a host this form connects to.
        Host::Unix(_) => None,
    });
    Ok(ParsedUrl {
        host,
        port: config.get_ports().first().copied(),
        user: config.get_user().map(Box::from),
        database: config.get_dbname().map(Box::from),
        password: config
            .get_password()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .map(Box::from),
        tls,
    })
}

/// Splits `sslmode` out of a URL's query or a key=value string, since the
/// driver does not accept the verify modes.
fn take_sslmode(text: &str) -> (String, Option<&str>) {
    if text.starts_with("postgres://") || text.starts_with("postgresql://") {
        let Some((base, query)) = text.split_once('?') else {
            return (text.to_owned(), None);
        };
        let (kept, modes): (Vec<&str>, Vec<&str>) = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .partition(|pair| !pair.starts_with("sslmode="));
        let mode = modes.last().and_then(|pair| pair.strip_prefix("sslmode="));
        let rest = if kept.is_empty() {
            base.to_owned()
        } else {
            format!("{base}?{}", kept.join("&"))
        };
        (rest, mode)
    } else {
        let (kept, modes): (Vec<&str>, Vec<&str>) = text
            .split_whitespace()
            .partition(|pair| !pair.starts_with("sslmode="));
        let mode = modes.last().and_then(|pair| pair.strip_prefix("sslmode="));
        (kept.join(" "), mode)
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::TlsMode;

    use super::parse_url;

    #[test]
    fn a_full_url_is_read_including_the_verify_modes_the_driver_refuses() {
        let url = parse_url("postgres://app_readonly:s%40cret@orders-db.internal.eu:6432/orders?sslmode=verify-full&application_name=x").unwrap();
        assert_eq!(url.host.as_deref(), Some("orders-db.internal.eu"));
        assert_eq!(url.port, Some(6432));
        assert_eq!(url.user.as_deref(), Some("app_readonly"));
        assert_eq!(url.database.as_deref(), Some("orders"));
        assert_eq!(url.password.as_deref(), Some("s@cret"));
        assert_eq!(url.tls, Some(TlsMode::Verify));
        // The password never shows in debug output.
        assert!(!format!("{url:?}").contains("cret"));
    }

    #[test]
    fn what_the_url_leaves_out_is_none_and_prefer_means_encrypted() {
        let url = parse_url("postgresql://localhost?sslmode=prefer").unwrap();
        assert_eq!(url.host.as_deref(), Some("localhost"));
        // A host without a port gets PostgreSQL's own.
        assert_eq!(url.port, Some(5432));
        assert_eq!((url.user, url.database, url.password), (None, None, None));
        assert_eq!(url.tls, Some(TlsMode::Require));
        assert_eq!(parse_url("postgres://h/db").unwrap().tls, None);
        assert_eq!(
            parse_url("postgres://h/db?sslmode=disable").unwrap().tls,
            Some(TlsMode::Off)
        );
    }

    #[test]
    fn key_value_strings_are_read_too() {
        let url =
            parse_url("host=db.local port=5433 user=me dbname=shop sslmode=verify-ca").unwrap();
        assert_eq!(url.host.as_deref(), Some("db.local"));
        assert_eq!(url.port, Some(5433));
        assert_eq!(url.database.as_deref(), Some("shop"));
        assert_eq!(url.tls, Some(TlsMode::Verify));
    }

    #[test]
    fn nonsense_is_an_error_not_a_panic() {
        assert!(parse_url("postgres://h/db?sslmode=sometimes").is_err());
        assert!(parse_url("postgres://h:notaport/db").is_err());
        assert!(parse_url("").is_ok_and(|url| url.host.is_none()));
    }
}
