//! A statement sent on one line, set on several to be read.

use std::borrow::Cow;

use crate::Dialect;
use crate::lex::{TokenKind, tokens};

/// Shorter than this, one line reads well.
const SHORT: usize = 60;

/// `sql` with each of its clauses on a line of its own, and a condition
/// under the one before it. Only the space between words changes, so it
/// is the same statement. One already on several lines is left as its
/// writer set it, and so is a short one.
#[must_use]
pub fn lay_out(dialect: Dialect, sql: &str) -> Cow<'_, str> {
    let sql = sql.trim();
    if sql.contains('\n') || sql.len() < SHORT {
        return Cow::Borrowed(sql);
    }
    let mut out = String::with_capacity(sql.len() + 16);
    // Brackets and CASEs open: what is inside one stays on its line.
    let mut open = 0_usize;
    let mut between = false;
    let mut space = "";
    // The word before, and whether it began a join (`LEFT` of `LEFT JOIN`).
    let (mut before, mut joining) = ("", false);
    for token in tokens(dialect, sql) {
        let word = sql.get(token.range.clone()).unwrap_or("");
        if token.kind == TokenKind::Whitespace {
            space = word;
            continue;
        }
        let is = |w: &str| token.kind == TokenKind::Keyword && word.eq_ignore_ascii_case(w);
        let any = |words: &[&str]| words.iter().any(|w| is(w));
        let after = |words: &[&str]| words.iter().any(|w| before.eq_ignore_ascii_case(w));
        let join = any(&["join", "left", "right", "full", "inner", "cross", "natural"])
            && !sql
                .get(token.range.end..)
                .is_some_and(|rest| rest.starts_with('('));
        let clause = match open {
            0 if join => !joining,
            0 if is("from") => !after(&["distinct", "delete"]),
            0 if is("select") => !after(&["explain", "analyze"]),
            0 => any(&[
                "where",
                "group",
                "having",
                "order",
                "limit",
                "offset",
                "window",
                "union",
                "intersect",
                "except",
                "returning",
                "values",
            ]),
            _ => false,
        };
        let condition = open == 0 && (is("or") || is("and") && !between);
        if !space.is_empty() && !out.is_empty() {
            out.push_str(match (clause, condition) {
                (true, _) => "\n",
                (_, true) => "\n  ",
                _ => space,
            });
        }
        out.push_str(word);
        if word == "(" || is("case") {
            open += 1;
        } else if word == ")" || is("end") {
            open = open.saturating_sub(1);
        }
        between = is("between") || (between && !is("and"));
        joining = join && !is("join") || joining && is("outer");
        (before, space) = (word, "");
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laid(sql: &str) -> String {
        lay_out(Dialect::Postgres, sql).into_owned()
    }

    #[test]
    fn each_clause_has_a_line() {
        assert_eq!(
            laid(
                "SELECT status, count(*) FROM sales.orders o LEFT OUTER JOIN sales.customers c \
                 ON c.id = o.customer_id WHERE placed_at BETWEEN $1 AND $2 AND status = $3 \
                 GROUP BY status ORDER BY 2 DESC LIMIT 5"
            ),
            "SELECT status, count(*)\nFROM sales.orders o\nLEFT OUTER JOIN sales.customers c \
             ON c.id = o.customer_id\nWHERE placed_at BETWEEN $1 AND $2\n  AND status = $3\n\
             GROUP BY status\nORDER BY 2 DESC\nLIMIT 5"
        );
    }

    #[test]
    fn what_is_inside_something_stays_there() {
        assert_eq!(
            laid(
                "WITH a AS (SELECT 1 FROM t WHERE x AND y) SELECT CASE WHEN x OR y THEN 1 END, \
                 left(name, 3) FROM a WHERE x IS DISTINCT FROM y"
            ),
            "WITH a AS (SELECT 1 FROM t WHERE x AND y)\nSELECT CASE WHEN x OR y THEN 1 END, \
             left(name, 3)\nFROM a\nWHERE x IS DISTINCT FROM y"
        );
    }

    #[test]
    fn it_is_the_same_statement() {
        let odd = "SELECT ' from  where ', \"group by\" FROM t WHERE note = 'and \u{e9} or' -- where from and";
        let words = |sql: &str| -> Vec<String> {
            tokens(Dialect::Postgres, sql)
                .filter(|t| t.kind != TokenKind::Whitespace)
                .map(|t| sql[t.range].to_owned())
                .collect()
        };
        assert_eq!(words(&laid(odd)), words(odd));
        let written =
            "SELECT status\n FROM sales.orders WHERE a_long_condition = 1 AND another = 2";
        assert_eq!(laid(written), written, "its writer set it");
        assert_eq!(
            laid("SELECT 1 FROM t WHERE a = 1"),
            "SELECT 1 FROM t WHERE a = 1"
        );
        assert_eq!(laid(""), "");
    }
}
