//! Names and values as `SQLite` writes them.

use sequelizer_engine::Dialect;
use sequelizer_engine::filter::Family;

use crate::MAIN;

/// An identifier, quoted always.
#[must_use]
pub fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// An identifier, quoted only where it must be, for SQL a person reads.
pub(crate) fn plain_name(text: &str) -> String {
    sequelizer_sql::quote_name_in(Dialect::Sqlite, text).into_owned()
}

/// A table, for SQL a person reads: nobody writes `main.` before one.
pub(crate) fn plain_table(schema: &str, table: &str) -> String {
    if schema == MAIN {
        plain_name(table)
    } else {
        format!("{}.{}", plain_name(schema), plain_name(table))
    }
}

/// A string literal: only quotes are doubled.
#[must_use]
pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The statement without what ends it.
#[must_use]
pub fn body(sql: &str) -> &str {
    sql.trim_end().trim_end_matches(';').trim_end()
}

/// What `SQLite` makes of a value put in a column, from the words of its
/// declared type (<https://sqlite.org/datatype3.html>, "Determination Of
/// Column Affinity").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Affinity {
    Integer,
    Text,
    /// Kept as it is given.
    AsGiven,
    Real,
    Numeric,
}

impl Affinity {
    pub(crate) fn of(type_name: &str) -> Self {
        let words = type_name.to_ascii_uppercase();
        let has = |word: &str| words.contains(word);
        if has("INT") {
            Self::Integer
        } else if has("CHAR") || has("CLOB") || has("TEXT") {
            Self::Text
        } else if words.is_empty() || words == ANY || has("BLOB") {
            Self::AsGiven
        } else if has("REAL") || has("FLOA") || has("DOUB") {
            Self::Real
        } else {
            Self::Numeric
        }
    }
}

/// What a column with no type is said to be, as `STRICT` tables call it.
pub(crate) const ANY: &str = "ANY";

/// A value for SQL a person reads: a plain number bare, bytes as bytes,
/// the rest as text, which the column makes its own.
pub(crate) fn written(text: Option<&str>, type_name: &str) -> String {
    let Some(text) = text else {
        return "NULL".to_owned();
    };
    let affinity = Affinity::of(type_name);
    if affinity == Affinity::AsGiven && is_bytes(text) {
        return text.to_owned();
    }
    if Family::of(type_name) == Family::Boolean {
        // It keeps them as numbers.
        match text.to_ascii_lowercase().as_str() {
            "true" | "t" => return "1".to_owned(),
            "false" | "f" => return "0".to_owned(),
            _ => {}
        }
    }
    if affinity != Affinity::Text && is_number(text) {
        text.to_owned()
    } else {
        literal(text)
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

/// A column's value compared with one read before: `col IS 'paid'`, true
/// for two that are both missing.
pub(crate) fn same(column: &str, text: Option<&str>, type_name: &str) -> String {
    let as_text =
        Affinity::of(type_name) == Affinity::AsGiven && text.is_some_and(|text| !is_bytes(text));
    if as_text {
        // A column without a type may hold 5 or '5', which differ.
        format!(
            "CAST({column} AS TEXT) IS {}",
            literal(text.unwrap_or_default())
        )
    } else {
        format!("{column} IS {}", written(text, type_name))
    }
}

/// The first word of a statement in capitals, past spaces, comments and
/// brackets.
#[must_use]
pub fn first_word(sql: &str) -> String {
    sequelizer_sql::tokens(Dialect::Sqlite, sql)
        .filter_map(|token| sql.get(token.range))
        .find(|word| word.starts_with(|c: char| c.is_ascii_alphabetic()))
        .unwrap_or_default()
        .to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_written_so_the_column_keeps_what_was_meant() {
        assert_eq!(written(Some("12.50"), "DECIMAL(10,2)"), "12.50");
        assert_eq!(written(Some("007"), "TEXT"), "'007'");
        assert_eq!(written(Some("007"), "NUMERIC"), "'007'");
        assert_eq!(written(Some("12"), "VARCHAR(9)"), "'12'");
        assert_eq!(written(Some("true"), "BOOLEAN"), "1");
        assert_eq!(written(Some("x'00ff'"), "BLOB"), "x'00ff'");
        assert_eq!(written(Some("x'00ff'"), "TEXT"), "'x''00ff'''");
        assert_eq!(written(Some("it's"), "DATE"), "'it''s'");
        assert_eq!(written(None, "INTEGER"), "NULL");
        assert_eq!(same("a", Some("5"), ANY), "CAST(a AS TEXT) IS '5'");
        assert_eq!(same("a", None, ANY), "a IS NULL");
    }

    #[test]
    fn names_are_quoted_where_they_must_be() {
        assert_eq!(plain_table(MAIN, "orders"), "orders");
        assert_eq!(plain_table(MAIN, "order"), "\"order\"");
        assert_eq!(plain_table("temp", "a b"), "temp.\"a b\"");
        assert_eq!(name("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn a_statements_first_word_is_found_past_comments() {
        assert_eq!(first_word("-- hi\n /* a */ (select 1)"), "SELECT");
        assert_eq!(first_word("  "), "");
    }
}
