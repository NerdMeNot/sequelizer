//! Names and text put into SQL Sequelizer writes itself (grants, roles,
//! settings): always quoted, so any name is safe.

/// One statement Sequelizer runs, and what a person sees of it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Statement {
    pub(crate) run: Box<str>,
    /// Set when `run` holds a password verifier.
    pub(crate) shown: Option<Box<str>>,
}

/// An identifier, always quoted, so any name is safe in the SQL.
pub(crate) fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// A string literal, its quotes doubled.
pub(crate) fn quote_literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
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
