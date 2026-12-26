//! Names and values as `MySQL` and `MariaDB` write them.

use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;
use sequelizer_sql::{TokenKind, tokens};

use crate::MAIN;

/// An identifier, quoted always.
#[must_use]
pub fn name(text: &str) -> String {
    format!("`{}`", text.replace('`', "``"))
}

/// An identifier, quoted only where it must be, for SQL a person reads.
pub(crate) fn plain_name(text: &str) -> String {
    sequelizer_sql::quote_name_in(Dialect::MySql, text).into_owned()
}

/// A table, for SQL a person reads: the connection's own database is never
/// said, another's is.
pub(crate) fn plain_table(schema: &str, table: &str) -> String {
    if schema == MAIN {
        plain_name(table)
    } else {
        format!("{}.{}", plain_name(schema), plain_name(table))
    }
}

/// The same, quoted always.
pub(crate) fn whole_table(schema: &str, table: &str) -> String {
    if schema == MAIN {
        name(table)
    } else {
        format!("{}.{}", name(schema), name(table))
    }
}

/// A string literal. Doubling the quote holds whether or not a session
/// takes a backslash for an escape; doubling that is right where it does,
/// as every session of Sequelizer's does.
#[must_use]
pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

/// The statement without what ends it.
#[must_use]
pub fn body(sql: &str) -> &str {
    sql.trim_end().trim_end_matches(';').trim_end()
}

/// The first word of a statement in capitals, past spaces, comments and
/// brackets.
#[must_use]
pub fn first_word(sql: &str) -> String {
    words(sql).next().unwrap_or_default()
}

/// A statement's words outside its texts, comments and quoted names, in
/// capitals.
pub(crate) fn words(sql: &str) -> impl Iterator<Item = String> {
    tokens(Dialect::MySql, sql)
        .filter(|token| matches!(token.kind, TokenKind::Keyword | TokenKind::Identifier))
        .filter_map(|token| sql.get(token.range).map(str::to_ascii_uppercase))
}

/// Whether the statement is a query: it gives rows, and may be asked
/// twice.
#[must_use]
pub fn is_query(sql: &str) -> bool {
    matches!(&*first_word(sql), "SELECT" | "WITH" | "VALUES" | "TABLE")
        && !words(sql).any(|word| word == "INTO")
        && !sequelizer_sql::changes_rows(Dialect::MySql, sql)
}

/// What a column's values are, for writing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holds {
    /// Numbers kept as they are written.
    Exact,
    /// Those that are only near what was written.
    Near,
    Bytes,
    Json,
    Text,
    /// A time, and anything else that is written as text and compared as
    /// what it is.
    Other,
}

impl Holds {
    pub(crate) fn of(type_name: &str) -> Self {
        let base = type_name
            .split(['(', ' '])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match &*base {
            "float" | "double" | "real" => Self::Near,
            "bit" => Self::Exact,
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob"
            | "geometry" | "point" | "linestring" | "polygon" | "multipoint"
            | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection"
            | "vector" => Self::Bytes,
            "json" => Self::Json,
            _ => match Family::of(type_name) {
                Family::Number => Self::Exact,
                Family::Text => Self::Text,
                _ => Self::Other,
            },
        }
    }
}

/// A value for SQL a person reads: a plain number bare, bytes as bytes,
/// the rest as text, which the column makes its own.
pub(crate) fn written(text: Option<&str>, type_name: &str) -> String {
    let Some(text) = text else {
        return "NULL".to_owned();
    };
    match Holds::of(type_name) {
        Holds::Exact | Holds::Near => match text.to_ascii_lowercase().as_str() {
            "true" if type_name.starts_with("tinyint") => "1".to_owned(),
            "false" if type_name.starts_with("tinyint") => "0".to_owned(),
            _ if is_number(text) => text.to_owned(),
            _ => literal(text),
        },
        Holds::Bytes if is_bytes(text) => text.to_owned(),
        _ => literal(text),
    }
}

/// `x'00ff'`, as a value that is bytes is shown.
fn is_bytes(text: &str) -> bool {
    text.strip_prefix("x'")
        .and_then(|rest| rest.strip_suffix('\''))
        .is_some_and(|hex| hex.len() % 2 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A number written so that it reads back the same: `007` isn't one.
fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    let all = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    all(whole) && all(part) && (whole == "0" || !whole.starts_with('0'))
}

/// A column's value compared with one read before, true for two that are
/// both missing: `status <=> 'paid' COLLATE utf8mb4_bin`, as most columns
/// take `Paid` for the same.
pub(crate) fn same(column: &str, text: Option<&str>, type_name: &str) -> String {
    if text.is_none() {
        return format!("{column} IS NULL");
    }
    let value = written(text, type_name);
    match Holds::of(type_name) {
        Holds::Text => format!("{column} <=> {value} COLLATE utf8mb4_bin"),
        // As it was shown: the number itself is only near that.
        Holds::Near | Holds::Json => format!(
            "CAST({column} AS CHAR) <=> {}",
            literal(text.unwrap_or_default())
        ),
        _ => format!("{column} <=> {value}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_so_the_column_keeps_what_was_meant() {
        assert_eq!(written(Some("12.50"), "decimal(10,2)"), "12.50");
        assert_eq!(written(Some("007"), "varchar(9)"), "'007'");
        assert_eq!(written(Some("007"), "int unsigned"), "'007'");
        assert_eq!(written(Some("true"), "tinyint(1)"), "1");
        assert_eq!(written(Some("x'00ff'"), "varbinary(9)"), "x'00ff'");
        assert_eq!(written(Some("x'00ff'"), "text"), "'x''00ff'''");
        assert_eq!(written(Some("5"), "bit(8)"), "5");
        assert_eq!(written(Some("a\\'b"), "text"), "'a\\\\''b'");
        assert_eq!(written(None, "int"), "NULL");
        assert_eq!(same("a", None, "int"), "a IS NULL");
        assert_eq!(same("a", Some("5"), "int"), "a <=> 5");
        assert_eq!(
            same("a", Some("x"), "enum('x','y')"),
            "a <=> 'x' COLLATE utf8mb4_bin"
        );
        assert_eq!(same("a", Some("0.1"), "float"), "CAST(a AS CHAR) <=> '0.1'");
    }

    #[test]
    fn a_query_is_told_from_what_does_something() {
        for sql in [
            "SELECT 1",
            "-- hi\n(select 1)",
            "WITH a AS (SELECT 1) SELECT * FROM a",
            "TABLE orders",
            "SELECT 'into', `into` FROM t",
        ] {
            assert!(is_query(sql), "{sql}");
        }
        for sql in [
            "SELECT 1 INTO @a",
            "SELECT * FROM t INTO OUTFILE '/tmp/a'",
            "SHOW TABLES",
            "CALL p()",
            "WITH a AS (SELECT 1) UPDATE t, a SET x = 1",
        ] {
            assert!(!is_query(sql), "{sql}");
        }
    }

    #[test]
    fn names_are_quoted_where_they_must_be() {
        assert_eq!(plain_table(MAIN, "orders"), "orders");
        assert_eq!(plain_table(MAIN, "order"), "`order`");
        assert_eq!(plain_table("crm", "a b"), "crm.`a b`");
        assert_eq!(name("a`b"), "`a``b`");
    }
}
