//! A schema only Sequelizer has a name for, taken out of SQL.

use std::borrow::Cow;

use crate::Dialect;
use crate::complete::is_left_out;
use crate::lex::{TokenKind, tokens};

/// `sql` without the home schema before its tables, where that is only
/// what Sequelizer calls the connection's database (`main` on `MySQL`): a
/// model is told so, and writes it now and then all the same. SQL that
/// calls something else by that name (`FROM orders main`) is left alone.
#[must_use]
pub fn without_home(dialect: Dialect, sql: &str) -> Cow<'_, str> {
    let home = dialect.home_schema();
    if !is_left_out(dialect, home) {
        return Cow::Borrowed(sql);
    }
    let written: Vec<_> = tokens(dialect, sql)
        .filter(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::Comment))
        .collect();
    let word = |at: usize| {
        let range = written.get(at)?.range.clone();
        sql.get(range)
    };
    let mut kept = String::new();
    let mut from = 0;
    for (at, token) in written.iter().enumerate() {
        let text = word(at).unwrap_or_default();
        let named = !matches!(token.kind, TokenKind::String)
            && text.trim_matches('`').eq_ignore_ascii_case(home);
        // `orders.main` is a column.
        if !named || at.checked_sub(1).and_then(word) == Some(".") {
            continue;
        }
        let (Some("."), Some(table)) = (word(at + 1), written.get(at + 2)) else {
            return Cow::Borrowed(sql);
        };
        kept.push_str(sql.get(from..token.range.start).unwrap_or_default());
        from = table.range.start;
    }
    if from == 0 {
        return Cow::Borrowed(sql);
    }
    kept.push_str(sql.get(from..).unwrap_or_default());
    Cow::Owned(kept)
}
