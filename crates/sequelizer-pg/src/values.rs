//! What is asked of a column about a value a question names: whether it is
//! there, how it is spelled, what else the column holds, and when its rows
//! are from. SQL only; the AI's read-only session runs it.

use sequelizer_engine::Dialect;

use crate::quote::{as_text, ident_in, literal_in, table_in};

/// A query that returns one row if `schema.table.column` holds `value`
/// (compared as text), and none if it doesn't: whether a value proposed
/// for a question's words is really there. Read through the AI's
/// read-only session, so its checks apply; only whether a row came back
/// is used, and nothing of it is sent to a model.
#[must_use]
pub fn value_probe(
    (schema, table, column): (&str, &str, &str),
    value: &str,
    dialect: Dialect,
) -> String {
    format!(
        "SELECT 1 AS found FROM {} WHERE {} = {} LIMIT 1",
        table_in(schema, table, dialect),
        as_text(&ident_in(column, dialect), dialect),
        literal_in(value, dialect)
    )
}

/// How `schema.table.column` itself writes one of `values`, whatever its
/// case: one row with it as text, or none when no row holds any of them.
/// It may read the whole table, so it follows [`value_probe`] and is read
/// under the session's time limit.
#[must_use]
pub fn spelled_probe(
    (schema, table, column): (&str, &str, &str),
    values: &[&str],
    dialect: Dialect,
) -> String {
    let column = as_text(&ident_in(column, dialect), dialect);
    let any: Vec<String> = values
        .iter()
        .map(|value| format!("lower({})", literal_in(value, dialect)))
        .collect();
    format!(
        "SELECT {column} AS found FROM {} WHERE lower({column}) IN ({}) LIMIT 1",
        table_in(schema, table, dialect),
        any.join(", ")
    )
}

/// What `schema.table.column` holds most among its first 10,000 rows, at
/// most `most` values: a glimpse, never the whole table read.
#[must_use]
pub fn held_probe(
    (schema, table, column): (&str, &str, &str),
    most: usize,
    dialect: Dialect,
) -> String {
    let held = as_text("held", dialect);
    let column = ident_in(column, dialect);
    format!(
        "SELECT {held} FROM (SELECT {column} AS held FROM {} WHERE {column} IS NOT NULL LIMIT 10000) AS sampled \
         GROUP BY 1 ORDER BY count(*) DESC, 1 LIMIT {most}",
        table_in(schema, table, dialect),
    )
}

/// The first and last days `schema.table.column` has rows for, and whether
/// any is from `from` up to, not including, `until`: one row.
#[must_use]
pub fn span_probe(
    (schema, table, column): (&str, &str, &str),
    (from, until): (&str, &str),
    dialect: Dialect,
) -> String {
    let table = table_in(schema, table, dialect);
    let column = ident_in(column, dialect);
    let (from, until) = (literal_in(from, dialect), literal_in(until, dialect));
    if dialect == Dialect::Sqlite {
        // Kept as text or as seconds, either is read as a day.
        let at = format!("datetime({column}, 'auto')");
        return format!(
            "SELECT date((SELECT min({column}) FROM {table}), 'auto') AS first, \
             date((SELECT max({column}) FROM {table}), 'auto') AS last, \
             EXISTS (SELECT 1 FROM {table} \
             WHERE {at} >= datetime({from}) AND {at} < datetime({until})) AS within"
        );
    }
    let day = |end: &str| {
        if dialect.is_mysql() {
            format!("date({end}({column}))")
        } else {
            format!("{end}({column})::date")
        }
    };
    format!(
        "SELECT {} AS first, {} AS last, \
         EXISTS (SELECT 1 FROM {table} WHERE {column} >= {from} AND {column} < {until}) AS within \
         FROM {table}",
        day("min"),
        day("max")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_quotes_every_name_and_the_value() {
        assert_eq!(
            value_probe(("public", "Customers", "country"), "D'E", Dialect::Postgres),
            "SELECT 1 AS found FROM \"public\".\"Customers\" WHERE \"country\"::text = 'D''E' LIMIT 1"
        );
    }
}
