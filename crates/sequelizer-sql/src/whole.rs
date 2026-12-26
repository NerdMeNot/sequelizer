//! One long value of a query's result, had whole. A page of rows holds only
//! the start of it; the rest is found by the row's key where the result has
//! it, or by the query itself, asked for the rows whose value starts so.

use crate::Dialect;
use crate::blanks::with_blanks;
use crate::dialect::rules;

/// `sql`, whose result has `columns` columns, asked for only those rows
/// whose value at `at` starts with `start`, as text. More than one may: the
/// row wanted is told by its other values.
#[must_use]
pub fn rows_starting(
    dialect: Dialect,
    sql: &str,
    columns: usize,
    at: usize,
    start: &str,
) -> String {
    let writes = &rules(dialect).writes;
    let names: Vec<String> = (0..columns).map(|at| format!("c{at}")).collect();
    // On lines of its own: it may end in a comment.
    format!(
        "WITH q({}) AS (\n{}\n)\nSELECT * FROM q WHERE {} = {}",
        names.join(", "),
        sql.trim_end().trim_end_matches(';'),
        (writes.first)(&format!("q.c{at}"), start.chars().count()),
        (writes.text)(start)
    )
}

/// Whether `sql` reads the table called `name` in one place, so that all it
/// gives of that table in a row is one row of it: never both sides of a
/// table joined to itself. Unsure is no: a `WITH` may be read twice.
#[must_use]
pub fn reads_once(dialect: Dialect, sql: &str, name: &str) -> bool {
    let sigs = with_blanks(dialect, sql);
    if sigs.iter().any(|sig| sig.is_kw("with")) {
        return false;
    }
    let named = sigs.iter().enumerate().filter(|(at, sig)| {
        // `orders.id` names a column of it, not the table again.
        let column_of = sigs.get(at + 1).is_some_and(|next| next.is("."));
        !column_of && rules(dialect).same(&sig.name, name)
    });
    named.count() == 1
}

#[cfg(test)]
mod tests {
    use super::{reads_once, rows_starting};
    use crate::Dialect;

    #[test]
    fn a_value_is_asked_for_by_how_it_starts() {
        assert_eq!(
            rows_starting(
                Dialect::Postgres,
                "SELECT id, note FROM t; ",
                2,
                1,
                "it's é"
            ),
            "WITH q(c0, c1) AS (\nSELECT id, note FROM t\n)\n\
             SELECT * FROM q WHERE pg_catalog.left(pg_catalog.format('%s', q.c1), 6) = 'it''s é'"
        );
        assert!(
            rows_starting(Dialect::DuckDb, "FROM t -- all", 1, 0, "a")
                .contains("FROM t -- all\n)\nSELECT * FROM q WHERE left(CAST(q.c0 AS VARCHAR), 1)")
        );
    }

    #[test]
    fn a_table_read_twice_is_not_one_row_of_it() {
        let once = |sql| reads_once(Dialect::Postgres, sql, "orders");
        assert!(once("SELECT orders.id, note FROM shop.orders"));
        assert!(once(
            "SELECT * FROM Orders o JOIN people p ON p.id = o.person"
        ));
        assert!(!once(
            "SELECT a.id, b.note FROM orders a JOIN orders b ON a.id = b.id"
        ));
        assert!(!once(
            "WITH o AS (SELECT * FROM orders) SELECT a.id, b.note FROM o a, o b"
        ));
        assert!(!once("SELECT note FROM recent"));
    }
}
