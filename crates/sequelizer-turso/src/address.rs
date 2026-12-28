//! Where a database is, as Turso and its tools write it.

use reqwest::Url;
use sequelizer_sqlite::{Error, Result};

/// `libsql://shop-acme.turso.io`, read.
#[derive(Clone, PartialEq, Eq)]
pub struct Address {
    /// Where it is asked: `https://shop-acme.turso.io/`.
    pub url: Box<str>,
    /// The server, and its port where one is given.
    pub host: Box<str>,
    /// One that came in the address, which is no place to keep it.
    pub token: Option<Box<str>>,
}

impl std::fmt::Debug for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Address")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// How an address may start, and whether what follows is encrypted, where
/// that says: Turso's own two don't.
const STARTS: [(&str, Option<bool>); 6] = [
    ("libsql://", None),
    ("turso://", None),
    ("https://", Some(true)),
    ("wss://", Some(true)),
    ("http://", Some(false)),
    ("ws://", Some(false)),
];

/// Whether a server of this name is this Mac's own.
fn is_here(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

impl Address {
    pub fn read(text: &str) -> Result<Self> {
        let not_one = || {
            Error::Unexpected(
                "that isn't a database's address: Turso's look like libsql://shop-acme.turso.io"
                    .into(),
            )
        };
        let text = text.trim();
        let (rest, is_encrypted) = STARTS
            .iter()
            .find_map(|(start, is_encrypted)| {
                let head = text.get(..start.len())?;
                head.eq_ignore_ascii_case(start)
                    .then(|| Some((text.get(start.len()..)?, *is_encrypted)))?
            })
            .unwrap_or((text, None));
        let mut url = Url::parse(&format!("https://{rest}")).map_err(|_| not_one())?;
        let mut is_encrypted = is_encrypted;
        let mut token = None;
        for (name, value) in url.query_pairs() {
            match &*name {
                "authToken" | "auth_token" if !value.is_empty() => token = Some((*value).into()),
                "tls" => is_encrypted = Some(&*value != "0"),
                _ => {}
            }
        }
        url.set_query(None);
        url.set_fragment(None);
        let name = url.host_str().filter(|host| !host.is_empty());
        let host = match (name.ok_or_else(not_one)?, url.port()) {
            (host, Some(port)) => format!("{host}:{port}"),
            (host, None) => host.to_owned(),
        };
        // One on this Mac, as `turso dev` starts, has no certificate.
        let is_encrypted = is_encrypted.unwrap_or_else(|| !name.is_some_and(is_here));
        let start = if is_encrypted { "https" } else { "http" };
        Ok(Self {
            url: format!("{start}://{host}{}", url.path()).into(),
            host: host.into(),
            token,
        })
    }

    /// What goes to it can be read on the way.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        self.url.starts_with("http://")
    }

    /// Its server, without a port.
    #[must_use]
    pub fn host_alone(&self) -> &str {
        self.host.split(':').next().unwrap_or(&self.host)
    }

    fn host_name(&self) -> &str {
        let port = self.host.rsplit_once(':');
        // The colons inside an IPv6 address aren't a port's.
        port.filter(|(_, port)| !port.ends_with(']'))
            .map_or(&*self.host, |(name, _)| name)
    }

    /// The address as people write it, without its token.
    #[must_use]
    pub fn shown(&self) -> String {
        let url = self.url.trim_end_matches('/');
        match url.strip_prefix("https://") {
            // Read back, libSQL's own start says no encryption on this Mac.
            Some(rest) if !is_here(self.host_name()) => format!("libsql://{rest}"),
            _ => url.to_owned(),
        }
    }

    /// What people call the database: the first part of its server's name.
    #[must_use]
    pub fn name(&self) -> &str {
        Self::name_in(&self.host)
    }

    /// The same, from an address as far as it is typed.
    #[must_use]
    pub fn name_in(text: &str) -> &str {
        let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
        let host = rest.split([':', '/', '?']).next().unwrap_or(rest);
        let is_number = host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        match host.split_once('.') {
            Some((name, _)) if !is_number => name,
            _ => host,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_read_as_people_paste_them() {
        for (text, url, name) in [
            (
                "libsql://shop-acme.turso.io",
                "https://shop-acme.turso.io/",
                "shop-acme",
            ),
            (
                " turso://shop.aws-us-east-1.turso.io ",
                "https://shop.aws-us-east-1.turso.io/",
                "shop",
            ),
            ("shop.turso.io", "https://shop.turso.io/", "shop"),
            (
                "HTTP://127.0.0.1:8080",
                "http://127.0.0.1:8080/",
                "127.0.0.1",
            ),
            (
                "libsql://localhost:8080?tls=0",
                "http://localhost:8080/",
                "localhost",
            ),
            ("libsql://db.internal?tls=0", "http://db.internal/", "db"),
            ("https://[::1]:8080", "https://[::1]:8080/", "["),
            // `turso dev` has no certificate; what is asked for stays.
            ("127.0.0.1:8080", "http://127.0.0.1:8080/", "127.0.0.1"),
            (
                "libsql://localhost:8080",
                "http://localhost:8080/",
                "localhost",
            ),
            (
                "https://localhost:8080",
                "https://localhost:8080/",
                "localhost",
            ),
        ] {
            let read = Address::read(text).unwrap();
            assert_eq!(read.token, None);
            assert_eq!((&*read.url, read.name()), (url, name));
            // It is kept as shown, and must come back the same.
            assert_eq!(&*Address::read(&read.shown()).unwrap().url, url);
        }
        let read = Address::read("libsql://a.turso.io?authToken=ey.x").unwrap();
        assert_eq!(read.token.as_deref(), Some("ey.x"));
        assert_eq!(&*read.url, "https://a.turso.io/");
        assert_eq!(read.shown(), "libsql://a.turso.io");
        let plain = Address::read("ws://db.local:8080/").unwrap();
        assert_eq!(plain.shown(), "http://db.local:8080");
        assert_eq!(plain.host_alone(), "db.local");
        assert_eq!(Address::name_in("libsql://shop.tur"), "shop");
        assert!(!format!("{read:?}").contains("ey.x"));
        for bad in ["", "libsql://", "https://", "a b", "libsql://?x=1"] {
            assert!(Address::read(bad).is_err(), "{bad}");
        }
    }
}
