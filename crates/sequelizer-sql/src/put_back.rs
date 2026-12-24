//! A statement as a server's statistics keep it, `$1` in place of each
//! value, held against the SQL it was sent from.

use crate::Dialect;
use crate::blanks::with_blanks;
use crate::lex::TokenKind;
use crate::scope::Sig;

/// What `$1` stands for: a value, or a filter's `:name`; and how many
/// tokens it takes.
fn value<'a>(sql: &'a str, sigs: &[Sig<'a>]) -> Option<(&'a str, usize)> {
    let first = sigs.first()?;
    let plain = matches!(
        first.kind,
        TokenKind::String | TokenKind::Number | TokenKind::Parameter
    ) || ["null", "true", "false"].iter().any(|w| first.is_kw(w));
    if plain {
        return Some((first.text, 1));
    }
    // A number below zero is one value, its sign with it.
    let number = sigs.get(1).filter(|sig| sig.kind == TokenKind::Number)?;
    let signed = first.is("-") && first.range.end == number.range.start;
    let whole = sql.get(first.range.start..number.range.end)?;
    signed.then_some((whole, 2))
}

fn is_numbered(sig: &Sig<'_>) -> bool {
    sig.kind == TokenKind::Parameter && sig.text.starts_with('$')
}

/// What each `$n` of `sent` is in `asked`; `None` unless they are the same
/// statement but for those.
fn values<'a>(dialect: Dialect, asked: &'a str, sent: &'a str) -> Option<Vec<(&'a str, &'a str)>> {
    let mut asks = with_blanks(dialect, asked);
    let mut sends = with_blanks(dialect, sent);
    for sigs in [&mut asks, &mut sends] {
        while sigs.last().is_some_and(|sig| sig.is(";")) {
            sigs.pop();
        }
    }
    let mut found: Vec<(&str, &str)> = Vec::new();
    let mut at = 0;
    for sig in &sends {
        let rest = asks.get(at..)?;
        if is_numbered(sig) {
            let (is, takes) = value(asked, rest)?;
            match found.iter().find(|(number, _)| *number == sig.text) {
                // One number is one value, wherever it stands.
                Some((_, before)) if *before != is => return None,
                Some(_) => {}
                None => found.push((sig.text, is)),
            }
            at += takes;
        } else {
            let other = rest.first()?;
            if other.kind != sig.kind || other.name != sig.name {
                return None;
            }
            at += 1;
        }
    }
    (at == asks.len()).then_some(found)
}

/// `written`, another way of saying `sent`, with the values and filters of
/// `asked` in place of its `$1`, `$2`…; `None` unless `asked` is what was
/// sent, and `written` keeps every filter it has.
#[must_use]
pub fn put_back(dialect: Dialect, asked: &str, sent: &str, written: &str) -> Option<String> {
    let values = values(dialect, asked, sent)?;
    let mut sql = String::with_capacity(written.len());
    let mut used = Vec::new();
    let mut end = 0;
    for sig in with_blanks(dialect, written) {
        if !is_numbered(&sig) {
            continue;
        }
        let (_, is) = values.iter().find(|(number, _)| *number == sig.text)?;
        sql.push_str(written.get(end..sig.range.start)?);
        if is.starts_with('-') {
            // After another minus it would begin a comment.
            sql.push('(');
            sql.push_str(is);
            sql.push(')');
        } else {
            sql.push_str(is);
        }
        used.push(*is);
        end = sig.range.end;
    }
    sql.push_str(written.get(end..)?);
    let kept = values
        .iter()
        .all(|(_, is)| !is.starts_with(':') || used.contains(is));
    kept.then_some(sql)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn back(asked: &str, sent: &str, written: &str) -> Option<String> {
        put_back(Dialect::Postgres, asked, sent, written)
    }

    const SENT: &str = "SELECT id FROM orders WHERE to_char(at, $1) = $2 AND fee > $3";
    const WRITTEN: &str = "SELECT id FROM orders\nWHERE at >= to_date($2, $1) AND fee > 0 - $3";

    #[test]
    fn a_question_gets_its_values_and_filters_back() {
        let asked = "select id from Orders -- this month\nwhere to_char(at, 'YYYY-MM') = :month and fee > -5;";
        assert_eq!(
            back(asked, SENT, WRITTEN).as_deref(),
            Some(
                "SELECT id FROM orders\nWHERE at >= to_date(:month, 'YYYY-MM') AND fee > 0 - (-5)"
            )
        );
    }

    #[test]
    fn another_statement_is_never_taken_for_it() {
        for asked in [
            "",
            "SELECT id FROM orders",
            "SELECT id FROM refunds WHERE to_char(at, 'YYYY-MM') = '2026-12' AND fee > 5",
            "SELECT id FROM orders WHERE to_char(at, 'YYYY-MM') = '2026-12' AND fee > 5 LIMIT 10",
            "SELECT id FROM orders WHERE to_char(at, 'YYYY-MM') = '2026-12' AND fee > floor",
            "SELECT id FROM \"Orders\" WHERE to_char(at, 'YYYY-MM') = '2026-12' AND fee > 5",
        ] {
            assert_eq!(back(asked, SENT, WRITTEN), None, "{asked}");
        }
        // One number that would be two values.
        assert_eq!(back("SELECT 1, 2", "SELECT $1, $1", "SELECT $1"), None);
    }

    #[test]
    fn a_filter_is_never_lost_nor_a_number_made_up() {
        let asked = "SELECT id FROM orders WHERE to_char(at, 'YYYY-MM') = :month AND fee > 5";
        assert_eq!(
            back(asked, SENT, "SELECT id FROM orders WHERE fee > $3"),
            None
        );
        assert_eq!(
            back(
                asked,
                SENT,
                "SELECT id FROM orders WHERE at > $2 AND fee > $9"
            ),
            None
        );
    }
}
