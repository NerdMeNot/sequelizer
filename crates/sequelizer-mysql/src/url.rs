//! Reading a connection URL as programs write it for `MySQL` and
//! `MariaDB`: `mysql://sam@host:3306/shop?ssl-mode=REQUIRED`, one a
//! framework names its driver in (`mysql2://`, `mysql+pymysql://`), or
//! Java's (`jdbc:mysql://host/shop?user=sam`).

use sequelizer_engine::address::ServerAddress;
use sequelizer_engine::{Engine, TlsMode};

use crate::{Error, Result};

fn unreadable(why: impl Into<Box<str>>) -> Error {
    Error::Refused(why.into())
}

/// The engine a scheme is of, and what follows it.
fn scheme(text: &str) -> Option<(Engine, &str)> {
    let text = match text.split_at_checked(5) {
        Some((java, rest)) if java.eq_ignore_ascii_case("jdbc:") => rest,
        _ => text,
    };
    let (scheme, rest) = text.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    // What follows a plus is the driver's name, not the server's.
    let engine = match scheme.split('+').next()? {
        "mysql" | "mysql2" | "mysqlx" => Engine::MySql,
        "mariadb" => Engine::MariaDb,
        _ => return None,
    };
    Some((engine, rest))
}

/// `%40` and the like as the letters they stand for.
fn plain(text: &str) -> Result<Box<str>> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
        let (Some(high), Some(low)) = (digit(bytes.next()), digit(bytes.next())) else {
            return Err(unreadable("a % in it isn’t followed by two digits"));
        };
        out.extend(u8::try_from(high * 16 + low));
    }
    String::from_utf8(out)
        .map(Into::into)
        .map_err(|_| unreadable("a name in it isn’t written in UTF-8"))
}

/// The encryption a setting of the URL asks for; `None` for one that says
/// nothing of it. What only prefers it means encrypted: nothing here falls
/// back to plain text.
fn tls(name: &str, value: &str) -> Result<Option<TlsMode>> {
    let name = name.to_ascii_lowercase().replace(['-', '_'], "");
    let value = value.to_ascii_lowercase().replace('-', "_");
    Ok(Some(match (&*name, &*value) {
        ("sslmode" | "tls" | "ssl" | "usessl", "disabled" | "disable" | "false" | "0" | "off") => {
            TlsMode::Off
        }
        (
            "sslmode" | "tls" | "ssl" | "usessl",
            "preferred" | "prefer" | "required" | "require" | "trust" | "skip_verify" | "true"
            | "1" | "on",
        ) => TlsMode::Require,
        ("sslmode" | "tls" | "ssl", "verify_ca" | "verify_identity" | "verify_full") => {
            TlsMode::Verify
        }
        ("sslmode", _) => return Err(unreadable(format!("ssl-mode {value:?} isn’t known"))),
        _ => return Ok(None),
    }))
}

/// Reads `text` where it is a URL of either; `None` where it is of
/// anything else.
#[must_use]
pub fn read_url(text: &str) -> Option<Result<ServerAddress>> {
    let (engine, rest) = scheme(text.trim())?;
    Some(read(engine, rest))
}

fn read(engine: Engine, rest: &str) -> Result<ServerAddress> {
    let (place, settings) = rest.split_once('?').unwrap_or((rest, ""));
    let (server, database) = place.split_once('/').unwrap_or((place, ""));
    let (login, address) = match server.rsplit_once('@') {
        Some((login, address)) => (Some(login), address),
        None => (None, server),
    };
    let (host, port) = match address.strip_prefix('[') {
        Some(inside) => {
            let (host, after) = inside
                .split_once(']')
                .ok_or_else(|| unreadable("an IPv6 address needs its closing ]"))?;
            (host, after.strip_prefix(':'))
        }
        None => match address.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        },
    };
    let port = port
        .filter(|port| !port.is_empty())
        .map(|port| {
            port.parse()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| unreadable(format!("port {port:?} isn’t one")))
        })
        .transpose()?;
    let some = |text: &str| -> Result<Option<Box<str>>> {
        Ok(Some(plain(text)?).filter(|text| !text.is_empty()))
    };
    let (user, password) = match login.map(|login| login.split_once(':').unwrap_or((login, ""))) {
        Some((user, password)) => (some(user)?, some(password)?),
        None => (None, None),
    };
    let read = ServerAddress {
        engine: Some(engine),
        host: some(host)?,
        port,
        user,
        database: some(database)?,
        password,
        tls: None,
    };
    settings
        .split('&')
        .filter_map(|setting| setting.split_once('='))
        .try_fold(read, |read, (name, value)| {
            Ok(match name {
                "user" => ServerAddress {
                    user: some(value)?,
                    ..read
                },
                // A program's words for it; with it, the host says nothing.
                "socket" | "unix_socket" | "unixSocket" | "socketPath" | "localSocket" => {
                    ServerAddress {
                        host: some(value)?,
                        port: None,
                        ..read
                    }
                }
                "password" => ServerAddress {
                    password: some(value)?,
                    ..read
                },
                _ => ServerAddress {
                    tls: tls(name, value)?.or(read.tls),
                    ..read
                },
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_read_however_a_program_writes_it() {
        let whole = "mysql://sam:s%40cret@db.example.eu:3307/shop?ssl-mode=VERIFY_IDENTITY&x=1";
        let url = read_url(whole).unwrap().unwrap();
        assert_eq!(url.engine, Some(Engine::MySql));
        assert_eq!(url.host.as_deref(), Some("db.example.eu"));
        assert_eq!((url.port, url.tls), (Some(3307), Some(TlsMode::Verify)));
        assert_eq!(url.user.as_deref(), Some("sam"));
        assert_eq!(url.password.as_deref(), Some("s@cret"));
        assert_eq!(url.database.as_deref(), Some("shop"));
        assert!(!format!("{url:?}").contains("cret"));

        let java = "jdbc:mariadb://[::1]/shop?user=sam&password=x&useSSL=false";
        let url = read_url(java).unwrap().unwrap();
        assert_eq!(url.engine, Some(Engine::MariaDb));
        assert_eq!((url.host.as_deref(), url.port), (Some("::1"), None));
        assert_eq!(url.user.as_deref(), Some("sam"));
        assert_eq!(url.tls, Some(TlsMode::Off));

        for text in [
            "mysql2://h/d?sslmode=preferred",
            "mysql+pymysql://h/d?ssl=true",
        ] {
            let url = read_url(text).unwrap().unwrap();
            assert_eq!(url.tls, Some(TlsMode::Require), "{text}");
            assert_eq!((url.user, url.password), (None, None));
        }
        for text in [
            "mysql://sam@%2Ftmp%2Fmysql.sock/shop",
            "mysql+pymysql://sam@localhost:3306/shop?unix_socket=/tmp/mysql.sock",
        ] {
            let url = read_url(text).unwrap().unwrap();
            assert_eq!(url.host.as_deref(), Some("/tmp/mysql.sock"), "{text}");
            assert_eq!((url.port, url.database.as_deref()), (None, Some("shop")));
        }
        let bare = read_url("MySQL://h").unwrap().unwrap();
        assert_eq!((bare.database, bare.tls), (None, None));
    }

    #[test]
    fn what_is_not_one_is_left_and_what_is_wrong_in_one_is_said() {
        for text in [
            "postgres://h/d",
            "host=h",
            "h:3306",
            "",
            "jdbc:postgresql://h/d",
            "jdé",
        ] {
            assert!(read_url(text).is_none(), "{text}");
        }
        for text in [
            "mysql://h:port/d",
            "mysql://h:0/d",
            "mysql://[::1/d",
            "mysql://a%4@h/d",
            "mysql://a%ff@h/d",
            "mysql://h/d?ssl-mode=perhaps",
        ] {
            assert!(read_url(text).unwrap().is_err(), "{text}");
        }
    }
}
