//! Keyword lookups. Each dialect's word lists live with its rules; they are
//! all sorted by bytes, so lookups are binary searches with no allocation.

use std::cmp::Ordering;

use crate::Dialect;
use crate::dialect::rules;

/// How reserved a keyword is, which decides whether it needs quoting as a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// Never a name unless quoted (`select`, `from`).
    Reserved,
    /// A type or function name, but not a column or table name (`join`, `left`).
    TypeOrFunction,
    /// A column or table name, but not a function or type (`between`, `int`).
    ColumnName,
    /// Usable as any name (`name`, `type`, `data`).
    Unreserved,
}

/// Compares `word` to a lowercase list entry, ignoring ASCII case in `word`.
fn cmp_folded(entry: &str, word: &str) -> Ordering {
    entry
        .bytes()
        .cmp(word.bytes().map(|b| b.to_ascii_lowercase()))
}

/// Whether the sorted, lowercase `list` holds `word` (any case).
pub(crate) fn contains(list: &[&str], word: &str) -> bool {
    list.binary_search_by(|e| cmp_folded(e, word)).is_ok()
}

/// The category of `word` (any case) in the sorted, lowercase `list`.
pub(crate) fn lookup(list: &[(&str, Category)], word: &str) -> Option<Category> {
    list.binary_search_by(|(e, _)| cmp_folded(e, word))
        .ok()
        .and_then(|i| list.get(i))
        .map(|&(_, category)| category)
}

/// The keyword's category, if `word` is a PostgreSQL keyword (any case).
#[must_use]
pub fn keyword(word: &str) -> Option<Category> {
    keyword_in(Dialect::Postgres, word)
}

/// The keyword's category, if `word` is a keyword of `dialect` (any case).
#[must_use]
pub fn keyword_in(dialect: Dialect, word: &str) -> Option<Category> {
    rules(dialect).keyword(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_are_found_in_any_case() {
        assert_eq!(keyword("SELECT"), Some(Category::Reserved));
        assert_eq!(keyword("Join"), Some(Category::TypeOrFunction));
        assert_eq!(keyword("name"), Some(Category::Unreserved));
        assert_eq!(keyword("orders"), None);
        assert!(rules(Dialect::Postgres).is_type("TIMESTAMPTZ"));
        assert_eq!(
            keyword_in(Dialect::Sqlite, "Pragma"),
            Some(Category::Unreserved)
        );
        assert_eq!(
            keyword_in(Dialect::Sqlite, "select"),
            Some(Category::Reserved)
        );
        assert_eq!(keyword_in(Dialect::Sqlite, "ilike"), None);
    }
}
