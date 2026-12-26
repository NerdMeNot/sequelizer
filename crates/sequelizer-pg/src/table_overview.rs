//! The SQL of a table's overview (`sequelizer_context::ask::overview`):
//! one row of counts, rows a month, and a breakdown a column. Read through
//! the AI's read-only session, so its checks apply; a large table is read
//! through a sample ([`Dialect::sample`]), which the caller says. Written
//! so that a lake's SQL reads it too; SQLite has its own words for a time
//! and for text.

use sequelizer_context::ask::overview::{GROUPS_SHOWN, MONTHS_SHOWN, Plan, VALUES_SHOWN};

use sequelizer_engine::Dialect;

use crate::quote::{as_text, ident_in, table_in};

/// The table, quoted, with its sample.
fn from(plan: &Plan<'_>, dialect: Dialect) -> String {
    let name = &plan.table.name;
    let sample = plan.sample.map_or_else(String::new, |p| dialect.sample(p));
    format!("{}{sample}", table_in(&name.schema, &name.table, dialect))
}

/// One row: the rows, each counted column's filled rows in the plan's
/// order, then the time column's first and last, as dates.
#[must_use]
pub fn counts(plan: &Plan<'_>, dialect: Dialect) -> String {
    let mut parts = vec!["count(*)".to_owned()];
    parts.extend(
        plan.counted
            .iter()
            .map(|c| format!("count({})", ident_in(&c.name, dialect))),
    );
    if let Some(time) = plan.time {
        let time = ident_in(&time.name, dialect);
        parts.extend(["min", "max"].map(|end| match dialect {
            Dialect::Postgres | Dialect::DuckDb => format!("{end}({time})::date::text"),
            // Kept as text or as seconds, either is read as a day.
            Dialect::Sqlite => format!("date({end}({time}), 'auto')"),
            Dialect::MySql | Dialect::MariaDb => format!("date({end}({time}))"),
        }));
    }
    format!("SELECT {} FROM {}", parts.join(", "), from(plan, dialect))
}

/// Rows a month, newest first: `2026-11` and its count.
#[must_use]
pub fn months(plan: &Plan<'_>, dialect: Dialect) -> Option<String> {
    let time = ident_in(&plan.time?.name, dialect);
    let month = match dialect {
        Dialect::Postgres | Dialect::DuckDb => {
            format!("left(date_trunc('month', {time})::date::text, 7)")
        }
        Dialect::Sqlite => format!("strftime('%Y-%m', {time}, 'auto')"),
        Dialect::MySql | Dialect::MariaDb => format!("date_format({time}, '%Y-%m')"),
    };
    Some(format!(
        "SELECT {month}, count(*) FROM {} \
         WHERE {time} IS NOT NULL GROUP BY 1 ORDER BY 1 DESC LIMIT {MONTHS_SHOWN}",
        from(plan, dialect)
    ))
}

/// Each breakdown's values with their counts, most first, one more than
/// shown.
#[must_use]
pub fn groups<'t>(plan: &Plan<'t>, dialect: Dialect) -> Vec<(&'t str, String)> {
    plan.groups
        .iter()
        .take(GROUPS_SHOWN)
        .map(|column| {
            let quoted = ident_in(&column.name, dialect);
            (
                &*column.name,
                format!(
                    "SELECT {}, count(*) FROM {} GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT {}",
                    as_text(&quoted, dialect),
                    from(plan, dialect),
                    VALUES_SHOWN + 1
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::ask::overview::plan;
    use sequelizer_context::{Column, Name, Table};

    #[test]
    fn the_reads_name_only_what_the_plan_holds() {
        let table = Table {
            row_estimate: Some(40_000_000),
            ..Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("status", "text"),
                    Column::new("placed_at", "timestamp with time zone"),
                    Column::new("email", "text"),
                ],
            )
        };
        let plan = plan(&table, None);
        assert_eq!(
            counts(&plan, Dialect::Postgres),
            "SELECT count(*), count(\"status\"), count(\"placed_at\"), \
             min(\"placed_at\")::date::text, max(\"placed_at\")::date::text \
             FROM \"public\".\"orders\" TABLESAMPLE SYSTEM (5)"
        );
        assert!(
            months(&plan, Dialect::Postgres)
                .is_some_and(|m| m.contains("date_trunc('month', \"placed_at\")"))
        );
        let groups = groups(&plan, Dialect::Postgres);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].1.ends_with("LIMIT 7"));
    }
}
