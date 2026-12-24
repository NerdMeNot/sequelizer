//! About how many rows a query reads, from its plan: said beside a query
//! before the person runs it.

use crate::Catalog;

/// About how many rows are read by a plan of these `steps`, each its
/// operation with what it works on ("Seq Scan on sales.refunds r") and the
/// rows the planner expects of it. A whole table read counts all its rows,
/// however few the planner keeps. `None` when it reads no table.
pub fn rows_read<'a>(
    steps: impl IntoIterator<Item = (&'a str, f64)>,
    catalog: &Catalog,
) -> Option<u64> {
    let reads = steps.into_iter().filter_map(|(step, expected)| {
        let (does, on) = step.split_once(" on ")?;
        if !does.contains("Scan") || does.contains("Bitmap Index") {
            return None;
        }
        let whole = does.contains("Seq Scan").then(|| all_rows(on, catalog));
        Some(whole.flatten().map_or(expected, |all| all.max(expected)))
    });
    let all = reads.fold(None, |sum: Option<f64>, one| Some(sum.unwrap_or(0.) + one))?;
    // A planner's figure is a whole number well inside this.
    format!("{:.0}", all.max(0.)).parse().ok()
}

/// All the rows of the table a scan names, with its schema or without.
fn all_rows(on: &str, catalog: &Catalog) -> Option<f64> {
    let named = on.split_whitespace().next()?;
    let (schema, table) = named
        .split_once('.')
        .map_or((None, named), |(schema, table)| (Some(schema), table));
    let found = catalog.tables().iter().find(|t| {
        *t.name.table == *table.trim_matches('"')
            && schema.is_none_or(|schema| *t.name.schema == *schema.trim_matches('"'))
    })?;
    // An estimate past 2^32 rows is said as that many.
    Some(f64::from(
        u32::try_from(found.row_estimate?).unwrap_or(u32::MAX),
    ))
}

/// One line of a plan as text, as [`rows_read`] takes it: `None` for a line
/// that is a step's detail.
#[must_use]
pub fn step_of(line: &str) -> Option<(&str, f64)> {
    let (step, figures) = line.split_once("  (cost=")?;
    let rows = figures.split_once("rows=")?.1.split(' ').next()?;
    let step = step.trim_start().trim_start_matches("->").trim_start();
    Some((step, rows.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Name, Table};

    fn catalog() -> Catalog {
        let table = |name: &str, rows| {
            let column = Column::new("id", "bigint");
            Table::new(Name::new("sales", name), vec![column]).with_rows(rows)
        };
        Catalog::new(vec![table("refunds", 21_306), table("orders", 510_000)])
    }

    #[test]
    fn a_whole_table_read_counts_all_its_rows() {
        let plan = "\
 HashAggregate  (cost=639.06..639.87 rows=54 width=12)
   Output: r.reason, count(*)
   ->  Nested Loop  (cost=177.62..628.68 rows=2076 width=4)
         ->  Seq Scan on sales.refunds r  (cost=0.00..62.95 rows=2076 width=16)
               Filter: (r.refunded_at >= '2026-10-05')
         ->  Index Only Scan using orders_pkey on sales.orders o  (cost=0.29..15.29 rows=1 width=8)
               Index Cond: (o.id = r.order_id)";
        let steps = plan.lines().filter_map(step_of);
        assert_eq!(rows_read(steps, &catalog()), Some(21_307));
    }

    #[test]
    fn a_table_named_without_its_schema_or_not_known_still_counts() {
        let steps = [
            ("Seq Scan on refunds", 10.),
            ("Seq Scan on elsewhere e", 40.),
        ];
        assert_eq!(rows_read(steps, &catalog()), Some(21_346));
        // An index's own step isn't a second read of the table.
        let steps = [
            ("Bitmap Heap Scan on refunds", 90.),
            ("Bitmap Index Scan on refunds_at", 90.),
        ];
        assert_eq!(rows_read(steps, &catalog()), Some(90));
    }

    #[test]
    fn a_plan_that_reads_nothing_says_nothing() {
        assert_eq!(rows_read([("Result", 1.)], &catalog()), None);
        assert_eq!(step_of("  Output: count(*)"), None);
        assert_eq!(step_of(""), None);
    }
}
