//! Names and text put into SQL Sequelizer writes itself: always
//! quoted, so any name is safe.

use sequelizer_engine::Dialect;

/// An identifier, always quoted, so any name is safe in the SQL.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A string literal, its quotes doubled.
pub(crate) fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// An identifier as `dialect` quotes one, always quoted.
pub(crate) fn ident_in(name: &str, dialect: Dialect) -> String {
    if dialect.is_mysql() {
        format!("`{}`", name.replace('`', "``"))
    } else {
        quote_ident(name)
    }
}

/// A string literal as `dialect` reads one.
pub(crate) fn literal_in(text: &str, dialect: Dialect) -> String {
    if dialect.is_mysql() {
        // A backslash escapes what follows it there.
        quote_literal(&text.replace('\\', "\\\\"))
    } else {
        quote_literal(text)
    }
}

/// A table as `dialect` names it: `MySQL` has no schemas, and what stands
/// for one here is the connection's own database.
pub(crate) fn table_in(schema: &str, table: &str, dialect: Dialect) -> String {
    let name = ident_in(table, dialect);
    if dialect.is_mysql() && schema == dialect.home_schema() {
        name
    } else {
        format!("{}.{name}", ident_in(schema, dialect))
    }
}

/// `sql`'s value as text.
pub(crate) fn as_text(sql: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Postgres | Dialect::DuckDb => format!("{sql}::text"),
        Dialect::Sqlite => format!("CAST({sql} AS TEXT)"),
        Dialect::MySql | Dialect::MariaDb => format!("CAST({sql} AS char)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Dialect, ident_in, literal_in, quote_ident, quote_literal, table_in};

    #[test]
    fn names_are_quoted_so_any_name_is_safe() {
        assert_eq!(quote_ident("sequelizer"), "\"sequelizer\"");
        assert_eq!(
            quote_ident("a\"; DROP ROLE x; --"),
            "\"a\"\"; DROP ROLE x; --\""
        );
        assert_eq!(quote_literal("it's"), "'it''s'");
        let mysql = Dialect::MySql;
        assert_eq!(ident_in("a`; DROP", mysql), "`a``; DROP`");
        assert_eq!(literal_in("\\' OR 1=1 -- ", mysql), "'\\\\'' OR 1=1 -- '");
        assert_eq!(literal_in("a\\b", Dialect::Postgres), "'a\\b'");
        assert_eq!(table_in("main", "orders", mysql), "`orders`");
        assert_eq!(table_in("other", "orders", mysql), "`other`.`orders`");
    }
}
