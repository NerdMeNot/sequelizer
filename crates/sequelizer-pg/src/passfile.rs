//! libpq's own places for a password, read as libpq reads them: the
//! password file (`~/.pgpass`, or `PGPASSFILE`) and the connection service
//! file (`~/.pg_service.conf`, or `PGSERVICEFILE`). Only the parsing is
//! here; which files exist, and reading them, is the caller's.

/// The connection a password is wanted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted<'a> {
    pub host: &'a str,
    pub port: u16,
    pub database: &'a str,
    pub user: &'a str,
}

/// One field of a password file line: `\:` and `\\` are escapes.
fn fields(line: &str) -> Vec<String> {
    let (mut out, mut field, mut escaped) = (Vec::new(), String::new(), false);
    for c in line.chars() {
        match (escaped, c) {
            (true, c) => {
                field.push(c);
                escaped = false;
            }
            (false, '\\') => escaped = true,
            (false, ':') => out.push(std::mem::take(&mut field)),
            (false, c) => field.push(c),
        }
    }
    out.push(field);
    out
}

/// The password of the first line of a password file that matches
/// `wanted` (`*` matches anything), as libpq picks it.
#[must_use]
pub fn from_pgpass(text: &str, wanted: &Wanted<'_>) -> Option<Box<str>> {
    let port = wanted.port.to_string();
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .find_map(|line| {
            let fields = fields(line);
            let [host, at, database, user, password] = fields.as_slice() else {
                return None;
            };
            let fits = |field: &str, value: &str| field == "*" || field == value;
            (fits(host, wanted.host)
                && fits(at, &port)
                && fits(database, wanted.database)
                && fits(user, wanted.user))
            .then(|| password.as_str().into())
        })
}

/// The password of a service file's section for the same server,
/// database and user (an absent port is 5432; an absent user matches
/// any), if one has a password.
#[must_use]
pub fn from_service_file(text: &str, wanted: &Wanted<'_>) -> Option<Box<str>> {
    let sections = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .fold(Vec::<Vec<(&str, &str)>>::new(), |mut sections, line| {
            if line.starts_with('[') && line.ends_with(']') {
                sections.push(Vec::new());
            } else if let (Some(section), Some((key, value))) =
                (sections.last_mut(), line.split_once('='))
            {
                section.push((key.trim(), value.trim()));
            }
            sections
        });
    sections.into_iter().find_map(|section| {
        let get = |key: &str| section.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        let port = get("port").map_or(Some(5432), |p| p.parse::<u16>().ok());
        let fits = get("host") == Some(wanted.host)
            && port == Some(wanted.port)
            && get("dbname") == Some(wanted.database)
            && get("user").is_none_or(|user| user == wanted.user);
        fits.then(|| get("password").map(Into::into)).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDERS: Wanted<'static> = Wanted {
        host: "orders.db.internal",
        port: 5432,
        database: "orders",
        user: "app",
    };

    #[test]
    fn the_first_matching_pgpass_line_gives_the_password() {
        let text = "# comment\n\
                    other.host:5432:orders:app:nope\n\
                    orders.db.internal:5432:*:app:s3cr\\:et\n\
                    *:*:*:*:fallback\n";
        assert_eq!(from_pgpass(text, &ORDERS).as_deref(), Some("s3cr:et"));
        let elsewhere = Wanted {
            host: "x",
            ..ORDERS
        };
        assert_eq!(from_pgpass(text, &elsewhere).as_deref(), Some("fallback"));
        assert_eq!(from_pgpass("short:line", &ORDERS), None);
    }

    #[test]
    fn a_service_for_the_same_server_gives_its_password() {
        let text = "[billing]\nhost=orders.db.internal\ndbname=billing\npassword=no\n\n\
                    [orders]\nhost=orders.db.internal\ndbname=orders\nuser=app\npassword=yes\n";
        assert_eq!(from_service_file(text, &ORDERS).as_deref(), Some("yes"));
        let other_port = Wanted {
            port: 5433,
            ..ORDERS
        };
        assert_eq!(from_service_file(text, &other_port), None);
    }
}
