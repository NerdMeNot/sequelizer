//! A statement as the server's statistics write it, put back into SQL that
//! can be run: `SELECT `concat` ( `o` . `note` , ? ) FROM …`, with each
//! constant left out a parameter of its own (`$1`), as every engine's are
//! shown.

use std::ops::Range;

use sequelizer_engine::Dialect;
use sequelizer_sql::{TokenKind, tokens};

use crate::ai::SYNTAX;
use crate::sql::{literal, plain_name};

/// Words a bracket stands apart from, besides [`SYNTAX`].
const APART: [&str; 6] = ["interval", "recursive", "set", "value", "values", "with"];

pub fn tidy(digest: &str) -> String {
    let mut sql = String::with_capacity(digest.len());
    let mut parameters = 0;
    let mut parameter = || {
        parameters += 1;
        format!("${parameters}")
    };
    // `(?)` and `(...)` come whole.
    let spread = digest.replace("(...)", " ( ? ) ").replace("...", " ? ");
    // Whether what comes next touches what is there.
    let mut touches = true;
    for token in tokens(Dialect::MySql, &spread) {
        let word = spread.get(token.range).unwrap_or_default();
        if matches!(token.kind, TokenKind::Whitespace | TokenKind::Comment) {
            continue;
        }
        let is_name = matches!(token.kind, TokenKind::QuotedIdentifier);
        let lower = word.to_ascii_lowercase();
        let is_close = matches!(word, ")" | "," | "." | ";");
        if !(touches || is_close || word == "(" && calls(&sql)) {
            sql.push(' ');
        }
        touches = matches!(word, "(" | "." | "@" | "@@");
        if word == "?" {
            sql.push_str(&parameter());
        } else if is_name {
            let inside = word.trim_start_matches('`').trim_end_matches('`');
            sql.push_str(&plain_name(&inside.replace("``", "`")));
        } else if SYNTAX.contains(&&*lower) {
            sql.push_str(&word.to_ascii_uppercase());
        } else {
            sql.push_str(word);
        }
    }
    sql
}

/// Whether a bracket after `sql` would be a call's.
fn calls(sql: &str) -> bool {
    let word = sql
        .rsplit(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '`')))
        .next()
        .unwrap_or_default();
    let lower = word.to_ascii_lowercase();
    !word.is_empty()
        && !word.starts_with('$')
        && !SYNTAX.contains(&&*lower)
        && !APART.contains(&&*lower)
}

/// The number of a parameter: `$3`.
pub fn parameter(word: &str) -> Option<u32> {
    word.strip_prefix('$')?.parse().ok()
}

/// The words of a statement whose constants are parameters: `$3` is one,
/// though to the server it would be two.
pub fn pieces(sql: &str) -> Vec<(TokenKind, Range<usize>)> {
    let mut pieces: Vec<(TokenKind, Range<usize>)> = Vec::new();
    for token in tokens(Dialect::MySql, sql) {
        if let Some((kind, range)) = pieces.last_mut()
            && token.kind == TokenKind::Number
            && sql.get(range.start..range.end) == Some("$")
        {
            *kind = TokenKind::Parameter;
            range.end = token.range.end;
        } else {
            pieces.push((token.kind, token.range));
        }
    }
    pieces
}

/// The parameters named in `sql`.
pub fn parameters(sql: &str) -> impl Iterator<Item = u32> {
    let pieces = pieces(sql).into_iter();
    pieces.filter_map(|(_, range)| parameter(sql.get(range)?))
}

/// How many parameters a statement takes.
pub fn count(sql: &str) -> u32 {
    parameters(sql).max().unwrap_or(0)
}

/// `sql` with each parameter as what `value` gives for it, or NULL.
pub fn filled<'v>(sql: &str, value: impl Fn(u32) -> Option<&'v str>) -> String {
    pieces(sql)
        .into_iter()
        .filter_map(|(_, range)| sql.get(range))
        .map(|word| match parameter(word) {
            Some(number) => value(number).map_or_else(|| "NULL".to_owned(), written),
            None => word.to_owned(),
        })
        .collect()
}

/// A value as a constant: a plain number bare, as `LIMIT` takes nothing
/// else.
fn written(value: &str) -> String {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let is_number = !digits.is_empty()
        && digits.len() < 19
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'));
    if is_number {
        value.to_owned()
    } else {
        literal(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_is_sql_again() {
        for (digest, sql) in [
            (
                "SELECT `o` . `status` , COUNT ( * ) FROM `shop` . `orders` `o` WHERE `o` . `id` \
                 IN (...) AND `date` ( `at` ) = ? GROUP BY `o` . `status` LIMIT ?, ...",
                "SELECT o.status, COUNT(*) FROM shop.orders o WHERE o.id IN ($1) AND date(at) = $2 GROUP BY o.status \
                 LIMIT $3, $4",
            ),
            (
                "INSERT INTO `orders` ( `customer_id` ) VALUES (...) /* , ... */",
                "INSERT INTO orders(customer_id) VALUES ($1)",
            ),
            (
                "SELECT CAST ( `a` AS DECIMAL (?) ) , `a` + INTERVAL ? DAY FROM ( SELECT ? AS `a` ) `d`",
                "SELECT CAST(a AS DECIMAL($1)), a + INTERVAL $2 DAY FROM (SELECT $3 AS a) d",
            ),
        ] {
            assert_eq!(tidy(digest), sql);
        }
    }

    #[test]
    fn parameters_are_filled_in() {
        let sql = "SELECT '$1' FROM t WHERE a = $1 AND b = $2 AND c = $12 LIMIT $3";
        let value = |n| match n {
            1 => Some("it's"),
            3 => Some("50"),
            _ => None,
        };
        assert_eq!(
            filled(sql, value),
            "SELECT '$1' FROM t WHERE a = 'it''s' AND b = NULL AND c = NULL LIMIT 50"
        );
        assert_eq!(count(sql), 12);
        assert_eq!(
            (written("007"), written("-5")),
            ("'007'".into(), "-5".into())
        );
    }
}
