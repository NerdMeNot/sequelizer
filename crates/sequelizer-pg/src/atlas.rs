//! The Atlas's checks against the data, as PostgreSQL and a lake read them: one
//! bounded statement per probe (`sequelizer_context::atlas::Probe`), run
//! by the app as the AI's read-only session (audited, personal columns
//! withheld), and its rows read back into what was seen.

use sequelizer_context::Name;
use sequelizer_context::atlas::{Probe, Seen};

use sequelizer_engine::Dialect;

use crate::quote::{as_text, ident_in, literal_in, table_in};

/// Rows a range or values probe looks at, at most.
const LOOKED_AT: u32 = 10_000;
/// Values a join probe follows, at most.
const FOLLOWED: u32 = 1_000;
/// Rows looked at to tell whether values repeat, or what a code's rows
/// have filled in, at most.
const COUNTED: u32 = 100_000;
/// Values listed, at most.
const VALUES: u32 = 50;

/// How many of the rows meet `test`.
fn count_where(test: &str) -> String {
    format!("count(CASE WHEN {test} THEN 1 END)")
}

/// The statement that reads what `probe` checks on `table`.
#[must_use]
pub fn probe_sql(table: &Name, probe: &Probe, dialect: Dialect) -> String {
    let ident = |name: &str| ident_in(name, dialect);
    let from = table_in(&table.schema, &table.table, dialect);
    match probe {
        // Text among the numbers is neither the least nor the most.
        Probe::Range { column } if dialect == Dialect::Sqlite => format!(
            "SELECT count(*) AS n_rows, count(CASE WHEN c <> CAST(c AS INTEGER) THEN 1 END) AS fractional, \
             CAST(min(c) AS REAL) AS least, CAST(max(c) AS REAL) AS most \
             FROM (SELECT {} AS c FROM {from} LIMIT {LOOKED_AT}) s \
             WHERE typeof(c) <> 'text'",
            ident(column)
        ),
        // `least` is a function's name there, and so is no column's.
        Probe::Range { column } if dialect.is_mysql() => format!(
            "SELECT count(*) AS n_rows, count(CASE WHEN c <> truncate(c, 0) THEN 1 END) AS fractional, \
             min(c) AS lowest, max(c) AS highest \
             FROM (SELECT {} AS c FROM {from} LIMIT {LOOKED_AT}) s",
            ident(column)
        ),
        Probe::Range { column } => format!(
            "SELECT count(*) AS n_rows, count(CASE WHEN c <> trunc(c) THEN 1 END) AS fractional, \
             min(c)::float8 AS least, max(c)::float8 AS most \
             FROM (SELECT {} AS c FROM {from} LIMIT {LOOKED_AT}) s",
            ident(column)
        ),
        Probe::Values { column } => format!(
            "SELECT {} AS value, count(*) AS n_rows \
             FROM (SELECT {} AS c FROM {from} WHERE {} IS NOT NULL LIMIT {LOOKED_AT}) s \
             GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT {VALUES}",
            as_text("c", dialect),
            ident(column),
            ident(column)
        ),
        Probe::Matches {
            column,
            to,
            to_column,
        } => format!(
            "SELECT count(*) AS checked, \
             count(CASE WHEN NOT EXISTS (SELECT 1 FROM {} r WHERE r.{} = s.c) THEN 1 END) AS missing \
             FROM (SELECT {} AS c FROM {from} WHERE {} IS NOT NULL LIMIT {FOLLOWED}) s",
            table_in(&to.schema, &to.table, dialect),
            ident(to_column),
            ident(column),
            ident(column)
        ),
        Probe::LeftOut {
            column,
            values,
            leaves_out,
            sample,
        } => {
            let sample = sample.map_or_else(String::new, |p| dialect.sample(p));
            // Quoted either way: PostgreSQL reads each as the column's type.
            let values: Vec<String> = values.iter().map(|v| literal_in(v, dialect)).collect();
            format!(
                "SELECT count(*) AS n_rows, {} AS dropped FROM {from}{sample}",
                count_where(&format!(
                    "({}{} IN ({})) IS NOT TRUE",
                    ident(column),
                    if *leaves_out { " NOT" } else { "" },
                    values.join(", ")
                ))
            )
        }
        Probe::Repeats { columns } => {
            let columns: Vec<String> = columns.iter().map(|c| ident(c)).collect();
            let columns = columns.join(", ");
            let looked_at = format!("SELECT {columns} FROM {from} LIMIT {COUNTED}");
            if dialect == Dialect::Sqlite {
                // It counts the different values of one column only.
                return format!(
                    "SELECT (SELECT count(*) FROM ({looked_at})) AS rows, \
                     (SELECT count(*) FROM (SELECT DISTINCT * FROM ({looked_at}))) AS different"
                );
            }
            if dialect.is_mysql() {
                // One with an empty value is left out of a DISTINCT count.
                return format!(
                    "SELECT (SELECT count(*) FROM ({looked_at}) s) AS n_rows, \
                     (SELECT count(*) FROM (SELECT DISTINCT * FROM ({looked_at}) s) d) AS different"
                );
            }
            format!(
                "SELECT count(*) AS n_rows, count(DISTINCT ROW({columns})) AS different \
                 FROM ({looked_at}) s"
            )
        }
        Probe::Filled {
            column,
            value,
            times,
        } => {
            let times: Vec<String> = times.iter().map(|c| ident(c)).collect();
            let filled: Vec<String> = times.iter().map(|c| format!("count({c})")).collect();
            format!(
                "SELECT count(*) AS n_rows, {} \
                 FROM (SELECT {} FROM {from} WHERE {} = {} LIMIT {COUNTED}) s",
                filled.join(", "),
                times.join(", "),
                ident(column),
                literal_in(value, dialect)
            )
        }
    }
}

fn count(cell: Option<&Option<Box<str>>>) -> Option<u64> {
    cell?.as_deref()?.parse().ok()
}

fn float(cell: Option<&Option<Box<str>>>) -> Option<f64> {
    cell.and_then(|c| c.as_deref()?.parse().ok())
}

/// What `probe`'s rows (each cell as text) say; `None` when they don't
/// have the shape its statement returns.
#[must_use]
pub fn seen<R: AsRef<[Option<Box<str>>]>>(probe: &Probe, rows: &[R]) -> Option<Seen> {
    match probe {
        Probe::Range { .. } => {
            let row = rows.first()?.as_ref();
            Some(Seen::Range {
                rows: count(row.first())?,
                fractional: count(row.get(1))?,
                min: float(row.get(2)),
                max: float(row.get(3)),
            })
        }
        Probe::Values { .. } => {
            let values: Vec<(Box<str>, u64)> = rows
                .iter()
                .filter_map(|row| {
                    let row = row.as_ref();
                    Some((row.first()?.clone()?, count(row.get(1))?))
                })
                .collect();
            let rows = values.iter().map(|(_, n)| n).sum();
            Some(Seen::Values { rows, values })
        }
        Probe::Matches { .. } => {
            let row = rows.first()?.as_ref();
            Some(Seen::Matches {
                checked: count(row.first())?,
                missing: count(row.get(1))?,
            })
        }
        Probe::LeftOut { .. } => {
            let row = rows.first()?.as_ref();
            Some(Seen::LeftOut {
                rows: count(row.first())?,
                dropped: count(row.get(1))?,
            })
        }
        Probe::Repeats { .. } => {
            let row = rows.first()?.as_ref();
            Some(Seen::Repeats {
                rows: count(row.first())?,
                distinct: count(row.get(1))?,
            })
        }
        Probe::Filled { times, .. } => {
            let row = rows.first()?.as_ref();
            let filled = (1..=times.len()).map(|at| count(row.get(at)));
            Some(Seen::Filled {
                rows: count(row.first())?,
                filled: filled.collect::<Option<_>>()?,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe_sql(table: &Name, probe: &Probe) -> String {
        super::probe_sql(table, probe, Dialect::Postgres)
    }

    #[test]
    fn a_persons_words_are_checked_with_their_values_quoted() {
        let table = Name::new("sales", "refunds");
        let left_out = |leaves_out, sample| Probe::LeftOut {
            column: "status".into(),
            values: vec!["7".into(), "it's".into()],
            leaves_out,
            sample,
        };
        assert_eq!(
            probe_sql(&table, &left_out(true, None)),
            "SELECT count(*) AS n_rows, \
             count(CASE WHEN (\"status\" NOT IN ('7', 'it''s')) IS NOT TRUE THEN 1 END) AS dropped \
             FROM \"sales\".\"refunds\""
        );
        assert!(
            probe_sql(&table, &left_out(false, Some(3)))
                .ends_with("FROM \"sales\".\"refunds\" TABLESAMPLE SYSTEM (3)")
        );
        let filled = Probe::Filled {
            column: "status".into(),
            value: "7".into(),
            times: vec!["paid_at".into(), "sent_at".into()],
        };
        assert_eq!(
            probe_sql(&table, &filled),
            "SELECT count(*) AS n_rows, count(\"paid_at\"), count(\"sent_at\") \
             FROM (SELECT \"paid_at\", \"sent_at\" FROM \"sales\".\"refunds\" \
             WHERE \"status\" = '7' LIMIT 100000) s"
        );
        let cell = |s: &str| Some(Box::<str>::from(s));
        assert_eq!(
            seen(&filled, &[vec![cell("9"), cell("9"), cell("0")]]),
            Some(Seen::Filled {
                rows: 9,
                filled: vec![9, 0]
            })
        );
        assert_eq!(seen(&filled, &[vec![cell("9"), cell("9")]]), None);
    }

    #[test]
    fn each_probe_is_one_bounded_statement_read_back_from_its_rows() {
        let table = Name::new("billing", "pay\"outs");
        assert_eq!(
            probe_sql(
                &table,
                &Probe::Range {
                    column: "fee".into()
                }
            ),
            "SELECT count(*) AS n_rows, count(CASE WHEN c <> trunc(c) THEN 1 END) AS fractional, \
             min(c)::float8 AS least, max(c)::float8 AS most \
             FROM (SELECT \"fee\" AS c FROM \"billing\".\"pay\"\"outs\" LIMIT 10000) s"
        );
        let matches = Probe::Matches {
            column: "invoice_id".into(),
            to: Name::new("billing", "invoices"),
            to_column: "id".into(),
        };
        assert!(probe_sql(&table, &matches).contains(
            "NOT EXISTS (SELECT 1 FROM \"billing\".\"invoices\" r WHERE r.\"id\" = s.c)"
        ));
        let cell = |s: &str| Some(Box::<str>::from(s));
        assert_eq!(
            seen(
                &Probe::Range {
                    column: "fee".into()
                },
                &[vec![cell("40"), cell("3"), cell("1.5"), None]]
            ),
            Some(Seen::Range {
                rows: 40,
                fractional: 3,
                min: Some(1.5),
                max: None
            })
        );
        assert_eq!(
            seen(
                &Probe::Values {
                    column: "reason".into()
                },
                &[vec![cell("3"), cell("188")], vec![cell("1"), cell("61")]]
            ),
            Some(Seen::Values {
                rows: 249,
                values: vec![("3".into(), 188), ("1".into(), 61)]
            })
        );
        assert_eq!(seen(&matches, &[vec![cell("x")]]), None, "not its shape");
    }
}
