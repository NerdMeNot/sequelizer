//! An address as people have it at hand: inside quotes or a `.env` line,
//! as Java writes it, or as the command that opens it in a terminal.

use crate::Engine;
use crate::address::ServerAddress;

/// `text` without what stands around the address in it: `export`, a
/// variable's name, quotes, `jdbc:`, a semicolon.
#[must_use]
pub fn bare(text: &str) -> &str {
    let text = text.trim().trim_end_matches(';').trim_end();
    let text = text.strip_prefix("export ").map_or(text, str::trim_start);
    let text = match text.split_once('=') {
        // `DATABASE_URL=postgres://…`, and never `host=…`.
        Some((name, value)) if is_variable(name.trim_end()) && value.contains("://") => {
            value.trim_start()
        }
        _ => text,
    };
    let text = ['"', '\'', '`']
        .into_iter()
        .find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(text);
    match text.split_at_checked(5) {
        Some((java, rest)) if java.eq_ignore_ascii_case("jdbc:") => rest,
        _ => text,
    }
}

fn is_variable(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What a command that opens a database in a terminal says of it.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// It is given the whole address.
    Address(Box<str>),
    Parts(Box<ServerAddress>),
}

/// `psql -h db.example.com -U ana shop`, or the same for `mysql` and
/// `mariadb`; `None` where `text` is no such command.
#[must_use]
pub fn command(text: &str) -> Option<Command> {
    let words = words(text);
    let mut words = words.into_iter().peekable();
    let mut read = ServerAddress::default();
    // `PGPASSWORD=… psql`.
    while let Some(word) = words.next_if(|word| {
        word.split_once('=')
            .is_some_and(|(name, _)| is_variable(name))
    }) {
        if let Some(("PGPASSWORD" | "MYSQL_PWD", value)) = word.split_once('=') {
            read.password = some(value);
        }
    }
    // A path, never an address that ends in such a name.
    let program = words.next().filter(|word| !word.contains([':', '@']))?;
    let engine = match program.rsplit('/').next()? {
        "psql" => Engine::Postgres,
        "mysql" => Engine::MySql,
        "mariadb" => Engine::MariaDb,
        _ => return None,
    };
    let is_mysql = engine.is_mysql();
    read.engine = Some(engine);
    let mut plain: Vec<String> = Vec::new();
    while let Some(word) = words.next() {
        let Some((what, given)) = option(&word) else {
            plain.push(word);
            continue;
        };
        // MySQL's password is only ever joined to its -p.
        let part = match (what, is_mysql) {
            ("h" | "host", _) => Part::Host,
            ("p" | "port", false) | ("P" | "port", true) => Part::Port,
            ("U" | "username", false) | ("u" | "user", true) => Part::User,
            ("d" | "dbname", false) | ("D" | "database", true) => Part::Database,
            ("p" | "password", true) => {
                read.password = given.and_then(some).or(read.password);
                continue;
            }
            _ => continue,
        };
        let value = match given {
            Some(given) => some(given),
            None => words
                .next_if(|next| !next.starts_with('-'))
                .and_then(|next| some(&next)),
        };
        match part {
            Part::Host => read.host = value,
            Part::Port => read.port = value.and_then(|port| port.parse().ok()),
            Part::User => read.user = value,
            Part::Database => read.database = value,
        }
    }
    let whole = read.database.as_deref().into_iter();
    if let Some(address) = whole
        .chain(plain.iter().map(String::as_str))
        .find(|word| word.contains("://") || (!is_mysql && word.contains('=')))
    {
        return Some(Command::Address(address.into()));
    }
    // What is left stands for the database, then (psql's) the user.
    let mut plain = plain.iter().filter_map(|word| some(word));
    if read.database.is_none() {
        read.database = plain.next();
    }
    if read.user.is_none() && !is_mysql {
        read.user = plain.next();
    }
    // Without a host, each opens the one on its own machine.
    read.host = read.host.or_else(|| Some("localhost".into()));
    Some(Command::Parts(Box::new(read)))
}

/// An option's name, and the value joined to it: `--port=1`, `-p1`.
fn option(word: &str) -> Option<(&str, Option<&str>)> {
    if let Some(long) = word.strip_prefix("--") {
        return Some(match long.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (long, None),
        });
    }
    let short = word.strip_prefix('-')?;
    let (name, value) = short.split_at_checked(short.chars().next()?.len_utf8())?;
    Some((name, (!value.is_empty()).then_some(value)))
}

enum Part {
    Host,
    Port,
    User,
    Database,
}

fn some(text: &str) -> Option<Box<str>> {
    (!text.is_empty()).then(|| text.into())
}

/// `text` as a shell splits it: by spaces outside quotes.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut letters = text.trim().trim_end_matches(';').chars();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (Some(open), _) if letter == open => quote = None,
            (None, '\'' | '"') => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            // The next letter as it is, or the next line of the command.
            (None | Some('"'), '\\') => {
                if let Some(next) = letters.next().filter(|next| *next != '\n') {
                    word.get_or_insert_default().push(next);
                }
            }
            (None, _) if letter.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(letter),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_around_an_address_goes() {
        let url = "postgres://ana@db/shop?sslmode=require";
        for around in [
            "postgres://ana@db/shop?sslmode=require",
            "  \"postgres://ana@db/shop?sslmode=require\" ",
            "DATABASE_URL=postgres://ana@db/shop?sslmode=require",
            "export DATABASE_URL='postgres://ana@db/shop?sslmode=require';",
            "DATABASE_URL = \"postgres://ana@db/shop?sslmode=require\"",
            "JDBC:postgres://ana@db/shop?sslmode=require",
        ] {
            assert_eq!(bare(around), url, "{around}");
        }
        for as_it_is in ["host=db dbname=shop", "db:5432", "", "\"", "é"] {
            assert_eq!(bare(as_it_is), as_it_is);
        }
    }

    #[test]
    fn a_command_says_where_it_goes() {
        let read = |text| match command(text) {
            Some(Command::Parts(read)) => {
                let text = |part: Option<Box<str>>| part.map_or_else(String::new, String::from);
                [
                    text(read.host),
                    read.port.map_or_else(String::new, |p| p.to_string()),
                    text(read.database),
                    text(read.user),
                    text(read.password),
                ]
            }
            other => panic!("{text}: {other:?}"),
        };
        for (text, parts) in [
            ("psql", ["localhost", "", "", "", ""]),
            ("psql shop ana", ["localhost", "", "shop", "ana", ""]),
            (
                "PGPASSWORD='a b' psql -h db.eu -p 6432 -U ana -d shop",
                ["db.eu", "6432", "shop", "ana", "a b"],
            ),
            (
                "psql --host=db.eu --port 5433 --username=ana -W \\\n shop",
                ["db.eu", "5433", "shop", "ana", ""],
            ),
            (
                "mysql -h db.eu -P3307 -u ana -psecret shop;",
                ["db.eu", "3307", "shop", "ana", "secret"],
            ),
            // Its -p alone asks: what follows is the database.
            (
                "mariadb -uana -p shop",
                ["localhost", "", "shop", "ana", ""],
            ),
            ("psql -h", ["localhost", "", "", "", ""]),
        ] {
            assert_eq!(read(text), parts, "{text}");
        }
        assert_eq!(
            command("psql \"postgres://ana@db/shop?sslmode=require\""),
            Some(Command::Address(
                "postgres://ana@db/shop?sslmode=require".into()
            ))
        );
        for no_command in [
            "",
            "postgres://ana@db/mysql",
            "db:5432/psql",
            "hello world",
            "postgres://db/shop",
            "host=db dbname=x",
            "'",
        ] {
            assert_eq!(command(no_command), None, "{no_command}");
        }
    }
}
