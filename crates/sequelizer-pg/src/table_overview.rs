//! The SQL of a table's overview (`sequelizer_context::ask::overview`):
//! one row of counts, rows a month, and a breakdown a column. Read through
//! the AI's read-only session, so its checks apply; a large table is read
//! through a sample (`TABLESAMPLE SYSTEM`), which the caller says.

use sequelizer_context::ask::overview::{GROUPS_SHOWN, MONTHS_SHOWN, Plan, VALUES_SHOWN};

use crate::ai_login::quote_ident;

/// The table, quoted, with its sample.
fn from(plan: &Plan<'_>) -> String {
    let name = &plan.table.name;
    let sample = plan
        .sample
        .map_or(String::new(), |p| format!(" TABLESAMPLE SYSTEM ({p})"));
    format!(
        "{}.{}{sample}",
        quote_ident(&name.schema),
        quote_ident(&name.table)
    )
}

/// One row: the rows, each counted column's filled rows in the plan's
/// order, then the time column's first and last, as dates.
#[must_use]
pub fn counts(plan: &Plan<'_>) -> String {
    let mut parts = vec!["count(*)".to_owned()];
    parts.extend(
        plan.counted
            .iter()
            .map(|c| format!("count({})", quote_ident(&c.name))),
    );
    if let Some(time) = plan.time {
        let time = quote_ident(&time.name);
        parts.push(format!("min({time})::date::text"));
        parts.push(format!("max({time})::date::text"));
    }
    format!("SELECT {} FROM {}", parts.join(", "), from(plan))
}

/// Rows a month, newest first: `2026-11` and its count.
#[must_use]
pub fn months(plan: &Plan<'_>) -> Option<String> {
    let time = quote_ident(&plan.time?.name);
    Some(format!(
        "SELECT to_char(date_trunc('month', {time}), 'YYYY-MM'), count(*) FROM {} \
         WHERE {time} IS NOT NULL GROUP BY 1 ORDER BY 1 DESC LIMIT {MONTHS_SHOWN}",
        from(plan)
    ))
}

/// Each breakdown's values with their counts, most first, one more than
/// shown.
#[must_use]
pub fn groups<'t>(plan: &Plan<'t>) -> Vec<(&'t str, String)> {
    plan.groups
        .iter()
        .take(GROUPS_SHOWN)
        .map(|column| {
            let quoted = quote_ident(&column.name);
            (
                &*column.name,
                format!(
                    "SELECT {quoted}::text, count(*) FROM {} GROUP BY 1 ORDER BY 2 DESC, 1 LIMIT {}",
                    from(plan),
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
            counts(&plan),
            "SELECT count(*), count(\"status\"), count(\"placed_at\"), \
             min(\"placed_at\")::date::text, max(\"placed_at\")::date::text \
             FROM \"public\".\"orders\" TABLESAMPLE SYSTEM (5)"
        );
        assert!(months(&plan).is_some_and(|m| m.contains("date_trunc('month', \"placed_at\")")));
        let groups = groups(&plan);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].1.ends_with("LIMIT 7"));
    }
}
