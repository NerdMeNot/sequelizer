//! Names and text put into SQL Sequelizer writes itself: always
//! quoted, so any name is safe.

/// An identifier, always quoted, so any name is safe in the SQL.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A string literal, its quotes doubled.
pub(crate) fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// `sql`'s value as text.
pub(crate) fn as_text(sql: &str, dialect: sequelizer_engine::Dialect) -> String {
    use sequelizer_engine::Dialect;
    match dialect {
        Dialect::Postgres | Dialect::DuckDb => format!("{sql}::text"),
        Dialect::Sqlite => format!("CAST({sql} AS TEXT)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{quote_ident, quote_literal};

    #[test]
    fn names_are_quoted_so_any_name_is_safe() {
        assert_eq!(quote_ident("sequelizer"), "\"sequelizer\"");
        assert_eq!(
            quote_ident("a\"; DROP ROLE x; --"),
            "\"a\"\"; DROP ROLE x; --\""
        );
        assert_eq!(quote_literal("it's"), "'it''s'");
    }
}
