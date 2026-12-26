//! A value inside one of a query's JSON columns, shown as a column of its
//! own: the query is changed to say so, as a person would write it.

use crate::Dialect;
use crate::behind::{named, parted};
use crate::blanks::{next_clause, with_blanks};
use crate::complete::quote_name_in;
use crate::scope::Sig;
use crate::split::{changes_rows, changes_structure};

/// The clauses a statement's `FROM` ends at.
const AFTER_FROM: [&str; 10] = [
    "where", "group", "having", "window", "qualify", "order", "limit", "offset", "fetch", "for",
];

/// `sql`, whose columns are `names`, with one more called `called`: what
/// `write` makes of the column at `at`. `None` where that can't be said, as
/// of a statement that isn't a query.
///
/// It is added to the query's own list where the column is one there by
/// name; anything else is read around, so nothing is worked out twice.
#[must_use]
pub fn with_member(
    dialect: Dialect,
    sql: &str,
    names: &[&str],
    at: usize,
    called: &str,
    write: impl Fn(&str) -> String,
) -> Option<String> {
    let mut sigs = with_blanks(dialect, sql);
    // Whole, with a comment it ends in, but for the `;` that ends it.
    let mut whole = sql.trim_end();
    while let Some(end) = sigs.last().filter(|sig| sig.is(";")) {
        whole = sql.get(..end.range.start)?.trim_end();
        sigs.pop();
    }
    let reads = ["select", "with", "from", "values", "table"];
    let is_query = sigs
        .first()
        .is_some_and(|first| first.is("(") || reads.iter().any(|word| first.is_kw(word)));
    if !is_query || changes_rows(dialect, sql) || changes_structure(dialect, sql) {
        return None;
    }
    let name = names.get(at)?;
    let is_only = names
        .iter()
        .filter(|one| one.eq_ignore_ascii_case(name))
        .count()
        == 1;
    let quoted = quote_name_in(dialect, name);
    let called = quote_name_in(dialect, called);
    if let Some((column, end, gap)) = in_list(&sigs, sql, names, at, &quoted) {
        let (before, after) = (whole.get(..end)?, whole.get(end..)?);
        return Some(format!(
            "{before},{gap}{} AS {called}{after}",
            write(&column)
        ));
    }
    is_only.then(|| {
        format!(
            "SELECT answer.*, {} AS {called}\nFROM (\n{whole}\n) AS answer",
            write(&format!("answer.{quoted}"))
        )
    })
}

/// How the query's own list says the column at `at`, where the list ends
/// and what stands between two of its columns.
fn in_list(
    sigs: &[Sig<'_>],
    sql: &str,
    names: &[&str],
    at: usize,
    quoted: &str,
) -> Option<(String, usize, String)> {
    let joins_results = ["union", "intersect", "except"];
    if next_clause(sigs, 0, &joins_results).is_some() {
        return None;
    }
    let select = next_clause(sigs, 0, &["select"])?;
    let from = next_clause(sigs, select, &["from"])?;
    if sigs.get(select + 1)?.is_kw("distinct") {
        return None;
    }
    let items = parted(sigs, select + 1..from);
    let is_all = |range: &std::ops::Range<usize>| {
        let last = range.end.checked_sub(1).and_then(|at| sigs.get(at));
        let before = range.end.checked_sub(2).filter(|at| *at >= range.start);
        let before = before.and_then(|at| sigs.get(at));
        last.is_some_and(|last| last.is("*")) && before.is_none_or(|before| before.is("."))
    };
    let column = if items.iter().any(is_all) {
        // The one table's own columns, which only its name tells: a name
        // worked out in the list can't be read in it.
        let made = items.iter().filter(|range| !is_all(range)).count();
        let ends = next_clause(sigs, from, &AFTER_FROM).unwrap_or(sigs.len());
        let several = next_clause(sigs.get(..ends)?, from, &[",", "join"]).is_some()
            || parted(sigs, from + 1..ends).len() > 1;
        let own = names.len().checked_sub(made)?;
        let first = items.first().is_some_and(is_all);
        if several || !first || at >= own {
            return None;
        }
        quoted.to_owned()
    } else {
        if items.len() != names.len() {
            return None;
        }
        let (item, _) = named(sigs, items.get(at)?.clone());
        let parts = sigs.get(item)?;
        let is_name = parts.len() % 2 == 1
            && parts.iter().enumerate().all(|(place, sig)| {
                if place % 2 == 1 {
                    sig.is(".")
                } else {
                    sig.is_name()
                }
            });
        if !is_name {
            return None;
        }
        let (first, last) = (parts.first()?, parts.last()?);
        sql.get(first.range.start..last.range.end)?.to_owned()
    };
    let last = items.last()?;
    let end = sigs.get(last.end.checked_sub(1)?)?.range.end;
    // As the last two stand apart: on lines of their own, or beside.
    let comma = last.start.checked_sub(1).and_then(|at| sigs.get(at))?;
    let gap = sql.get(comma.range.end..sigs.get(last.start)?.range.start)?;
    let apart = comma.is(",") && !gap.is_empty() && gap.chars().all(char::is_whitespace);
    let gap = if apart { gap } else { " " };
    Some((column, end, gap.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::with_member;
    use crate::Dialect;

    fn city(sql: &str, names: &[&str], at: usize) -> Option<String> {
        with_member(Dialect::Postgres, sql, names, at, "doc.city", |value| {
            format!("{value}->>'city'")
        })
    }

    #[test]
    fn a_member_joins_the_querys_own_list() {
        assert_eq!(
            city(
                "SELECT id, e.doc FROM events e ORDER BY 1 LIMIT 5;",
                &["id", "doc"],
                1
            )
            .unwrap(),
            "SELECT id, e.doc, e.doc->>'city' AS \"doc.city\" FROM events e ORDER BY 1 LIMIT 5"
        );
        // Under another name, it is still the column.
        assert_eq!(
            city(
                "SELECT\n  id,\n  doc AS d -- the event\nFROM events",
                &["id", "d"],
                1
            )
            .unwrap(),
            "SELECT\n  id,\n  doc AS d,\n  doc->>'city' AS \"doc.city\" -- the event\nFROM events"
        );
        assert_eq!(
            city("SELECT * FROM events WHERE id > 3", &["id", "Doc", "at"], 1).unwrap(),
            "SELECT *, \"Doc\"->>'city' AS \"doc.city\" FROM events WHERE id > 3"
        );
    }

    #[test]
    fn what_the_list_cannot_say_is_read_around() {
        let around = |sql: &str, names: &[&str], at| {
            let made = city(sql, names, at).unwrap();
            assert_eq!(
                made,
                format!(
                    "SELECT answer.*, answer.doc->>'city' AS \"doc.city\"\nFROM (\n{sql}\n) AS answer"
                )
            );
        };
        around(
            "SELECT id, to_jsonb(e) AS doc FROM events e",
            &["id", "doc"],
            1,
        );
        around("SELECT DISTINCT doc FROM events", &["doc"], 0);
        around("SELECT doc FROM a UNION ALL SELECT doc FROM b", &["doc"], 0);
        around(
            "SELECT * FROM a JOIN b ON a.id = b.a",
            &["id", "doc", "a"],
            1,
        );
        around("SELECT * FROM a, b -- both", &["id", "doc", "a"], 1);
        // One made in the list beside `*` isn't the table's.
        around("SELECT *, to_jsonb(1) AS doc FROM a", &["id", "doc"], 1);
        around("WITH a AS (SELECT 1) TABLE a", &["doc"], 0);
    }

    #[test]
    fn what_cannot_be_said_at_all_is_not_guessed() {
        // Two of the same name: outside, neither can be meant.
        assert!(city("SELECT * FROM a JOIN b USING (id)", &["doc", "doc"], 1).is_none());
        for sql in [
            "SHOW ALL",
            "INSERT INTO a SELECT 1 RETURNING doc",
            "WITH g AS (DELETE FROM a RETURNING doc) SELECT doc FROM g",
            "EXPLAIN SELECT doc FROM a",
            "",
        ] {
            assert!(city(sql, &["doc"], 0).is_none(), "{sql}");
        }
        assert!(city("SELECT doc FROM a", &["doc"], 4).is_none());
    }
}
