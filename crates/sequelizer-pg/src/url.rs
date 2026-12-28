//! Reading a connection URL (`postgres://user@host:5432/db?sslmode=…`) or
//! a libpq key=value string into its parts.

use std::fmt::Write as _;
use std::str::FromStr;

use sequelizer_engine::address::{ServerAddress, is_socket};
use sequelizer_engine::{Engine, TlsMode};
use tokio_postgres::config::Host;

use crate::Error;

/// What an address looks like, for one that doesn't.
const LOOKS: &str =
    "an address looks like postgres://user@host:5432/database, or db.example.com:5432";

fn unreadable(why: impl Into<Box<str>>) -> Error {
    Error::Address(why.into())
}

/// The settings of a URL that say where it goes. Every other is for the
/// program it was written for (Prisma's `schema`, a pooler's
/// `pgbouncer`), and changes nothing here.
const SAYS_WHERE: [&str; 6] = ["user", "password", "dbname", "host", "hostaddr", "port"];

/// Reads `text` as a PostgreSQL connection URL or key=value string.
pub fn parse_url(text: &str) -> Result<ServerAddress, Error> {
    let (rest, sslmode) = take_sslmode(text.trim());
    let tls = match sslmode {
        None => None,
        Some("disable" | "false" | "0") => Some(TlsMode::Off),
        // We never fall back to plain text, so "allow" and "prefer" mean
        // encrypted; the form shows it before anything is saved.
        // Node's `no-verify` is what `require` means here.
        Some("allow" | "prefer" | "require" | "no-verify" | "true" | "1") => Some(TlsMode::Require),
        Some("verify-ca" | "verify-full") => Some(TlsMode::Verify),
        Some(other) => return Err(unreadable(format!("sslmode {other:?} isn’t known"))),
    };
    let config = tokio_postgres::Config::from_str(&rest).map_err(|error| {
        // Its words are for programmers: of them, only what is wrong.
        let mut causes = std::iter::successors(std::error::Error::source(&error), |e| e.source());
        if causes.any(|cause| cause.to_string().contains("`port`")) {
            unreadable("its port isn’t a number from 1 to 65535")
        } else {
            unreadable(LOOKS)
        }
    })?;
    let host = config.get_hosts().first().and_then(|host| match host {
        Host::Tcp(name) => Some(name.as_str().into()),
        // The folder its socket is in.
        #[cfg(unix)]
        Host::Unix(folder) => folder.to_str().map(Box::from),
    });
    Ok(ServerAddress {
        engine: Some(Engine::Postgres),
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

/// The URL of a database, without a password: what [`parse_url`] reads
/// back into the same parts.
#[must_use]
pub fn url_of((host, port): (&str, u16), user: &str, database: &str, tls: TlsMode) -> String {
    let escaped = |text: &str| {
        text.bytes().fold(String::new(), |mut out, byte| {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                out.push(char::from(byte));
            } else {
                // Writing to a `String` can't fail.
                write!(out, "%{byte:02X}").ok();
            }
            out
        })
    };
    let host = if host.contains(':') {
        format!("[{host}]")
    } else if is_socket(host) {
        escaped(host)
    } else {
        host.to_owned()
    };
    let mode = match tls {
        TlsMode::Off => "disable",
        TlsMode::Require => "require",
        TlsMode::Verify => "verify-full",
    };
    format!(
        "postgres://{}@{host}:{port}/{}?sslmode={mode}",
        escaped(user),
        escaped(database)
    )
}

/// Reads what a person types or pastes in Home's one box: a URL, a
/// key=value string, or a bare address (`host`, `host:port`,
/// `user@host:port/database`, or the folder a socket is in).
pub fn read_address(text: &str) -> Result<ServerAddress, Error> {
    let text = text.trim();
    if let Some((scheme, rest)) = text.split_once("://") {
        // What follows a plus is the driver's name, not the server's.
        let engine = scheme.split('+').next().unwrap_or(scheme);
        return if ["postgres", "postgresql"]
            .iter()
            .any(|ours| engine.eq_ignore_ascii_case(ours))
        {
            parse_url(&format!("postgres://{rest}"))
        } else if scheme.contains('=') {
            parse_url(text)
        } else if ["http", "https"].contains(&scheme) {
            Err(unreadable(
                "a web address opens a libSQL server or a file on the web: pick Turso or DuckDB first",
            ))
        } else {
            Err(unreadable(format!(
                "Sequelizer has no database whose address starts with {scheme}://"
            )))
        };
    }
    if text.contains('=') {
        return parse_url(text);
    }
    if text.is_empty() || text.contains(char::is_whitespace) {
        return Err(Error::Address(LOOKS.into()));
    }
    if is_socket(text) {
        return Ok(ServerAddress {
            host: Some(text.into()),
            ..ServerAddress::default()
        });
    }
    let (user, rest) = match text.rsplit_once('@') {
        Some((user, rest)) if !user.is_empty() => (Some(user), rest),
        _ => (None, text),
    };
    let (address, database) = match rest.split_once('/') {
        Some((address, database)) => (address, Some(database).filter(|d| !d.is_empty())),
        None => (rest, None),
    };
    // An IPv6 address keeps its colons inside brackets.
    let (host, port) = match address.strip_prefix('[') {
        Some(bracketed) => match bracketed.split_once(']') {
            Some((host, after)) => (host, after.strip_prefix(':')),
            None => {
                return Err(Error::Address("an IPv6 address needs its closing ]".into()));
            }
        },
        None => match address.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        },
    };
    if host.is_empty() {
        return Err(Error::Address("it has no host".into()));
    }
    let port = match port {
        Some(port) => Some(
            port.parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| {
                    Error::Address(format!("port {port:?} isn’t a number from 1 to 65535").into())
                })?,
        ),
        None => None,
    };
    Ok(ServerAddress {
        engine: None,
        host: Some(host.into()),
        port,
        user: user.map(Box::from),
        database: database.map(Box::from),
        password: None,
        tls: None,
    })
}

/// Splits `sslmode` out of a URL's query or a key=value string, since the
/// driver does not accept the verify modes.
fn take_sslmode(text: &str) -> (String, Option<&str>) {
    if text.starts_with("postgres://") || text.starts_with("postgresql://") {
        let Some((base, query)) = text.split_once('?') else {
            return (text.to_owned(), None);
        };
        let mode = query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .rfind(|(name, _)| matches!(*name, "sslmode" | "ssl"))
            .map(|(_, value)| value);
        let kept: Vec<&str> = query
            .split('&')
            .filter(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| SAYS_WHERE.contains(&name))
            })
            .collect();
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

    use super::{parse_url, read_address, url_of};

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
    fn a_url_made_of_parts_reads_back_as_them() {
        for (host, user, database, tls) in [
            ("127.0.0.1", "postgres", "lake", TlsMode::Off),
            ("db.example.eu", "ana@team", "the lake/é?", TlsMode::Verify),
            ("::1", "a:b", "x%20y", TlsMode::Require),
            ("/var/run/postgresql", "me", "mine", TlsMode::Off),
        ] {
            let url = url_of((host, 6432), user, database, tls);
            let read = parse_url(&url).unwrap();
            assert_eq!(read.host.as_deref(), Some(host), "{url}");
            assert_eq!(read.port, Some(6432));
            assert_eq!(read.user.as_deref(), Some(user));
            assert_eq!(read.database.as_deref(), Some(database));
            assert_eq!((read.password, read.tls), (None, Some(tls)));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_sockets_folder_is_its_host() {
        for text in [
            "/tmp",
            "host=/tmp",
            "postgres:///?host=/tmp",
            "postgres://%2Ftmp",
        ] {
            let read = read_address(text).unwrap();
            assert_eq!(read.host.as_deref(), Some("/tmp"), "{text}");
        }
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
    fn a_bare_address_is_read_as_typed() {
        let url = read_address("db-stg.internal:6432").unwrap();
        assert_eq!(url.host.as_deref(), Some("db-stg.internal"));
        assert_eq!(url.port, Some(6432));
        assert_eq!((url.user, url.database), (None, None));
        let url = read_address(" sam@db-stg.internal/orders ").unwrap();
        assert_eq!(url.user.as_deref(), Some("sam"));
        // Nothing says which engine's it is: the form knows its port.
        assert_eq!((url.engine, url.port), (None, None));
        assert_eq!(url.database.as_deref(), Some("orders"));
        assert_eq!(
            read_address("[::1]:5433").unwrap().host.as_deref(),
            Some("::1")
        );
        // URLs and key=value strings go the usual way.
        let url = read_address("postgres://sam@h:5433/orders?sslmode=require").unwrap();
        assert_eq!((url.port, url.tls), (Some(5433), Some(TlsMode::Require)));
        assert_eq!(
            read_address("host=h dbname=d").unwrap().host.as_deref(),
            Some("h")
        );
    }

    /// As Prisma, Supabase, `SQLAlchemy`, Node and Java write them.
    #[test]
    fn what_other_programs_add_to_a_url_stops_nothing() {
        for (text, tls) in [
            (
                "postgres://ana:pw@h:6543/shop?schema=public&pgbouncer=true",
                None,
            ),
            ("postgresql+asyncpg://ana:pw@h:6543/shop", None),
            (
                "POSTGRESQL://ana:pw@h:6543/shop?sslmode=no-verify",
                Some(TlsMode::Require),
            ),
            (
                "postgresql://h:6543/shop?user=ana&password=pw&ssl=true",
                Some(TlsMode::Require),
            ),
        ] {
            let read = read_address(text).unwrap();
            assert_eq!(
                (read.host.as_deref(), read.port),
                (Some("h"), Some(6543)),
                "{text}"
            );
            assert_eq!(read.user.as_deref(), Some("ana"), "{text}");
            assert_eq!(read.password.as_deref(), Some("pw"), "{text}");
            assert_eq!(read.database.as_deref(), Some("shop"), "{text}");
            assert_eq!(read.tls, tls, "{text}");
        }
    }

    /// In words for whoever typed it, never the parser's own.
    #[test]
    fn why_an_address_cant_be_read_is_said_plainly() {
        for (text, why) in [
            ("hello world", "looks like postgres://"),
            ("postgres://h:notaport/db", "its port isn’t a number"),
            ("mongodb://h/db", "starts with mongodb://"),
            ("http://127.0.0.1:8080", "pick Turso"),
            ("color=red", "looks like postgres://"),
        ] {
            let said = read_address(text).unwrap_err().to_string();
            assert!(said.contains(why), "{text}: {said}");
            assert!(!said.contains("server sent"), "{said}");
        }
    }

    #[test]
    fn a_bad_address_says_why() {
        for bad in [
            "",
            "   ",
            "h:port",
            "h:0",
            "h:70000",
            ":5432",
            "[::1",
            "two words",
        ] {
            assert!(read_address(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn nonsense_is_an_error_not_a_panic() {
        assert!(parse_url("postgres://h/db?sslmode=sometimes").is_err());
        assert!(parse_url("postgres://h:notaport/db").is_err());
        assert!(parse_url("").is_ok_and(|url| url.host.is_none()));
    }
}
