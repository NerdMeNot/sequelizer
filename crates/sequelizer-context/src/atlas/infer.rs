//! What a table's names, types, keys and comments say on their own,
//! worked out on this Mac with no tokens: `*_cents` counts cents, a
//! `timestamptz` is kept in UTC, `is_*` is a flag, `customer_id` with no
//! foreign key most likely reaches `customers.id`, a column's comment says
//! what it means. Each is only a guess until a person keeps it or a check
//! against the data passes.

#[cfg(test)]
use crate::Name;
use crate::facts::{ColumnFacts, Facts, Join, Line, Time, Unit, Zone, holds_number};
use crate::{Catalog, Table};

/// A unit a number column's name ends in.
fn unit_of(name: &str) -> Option<Unit> {
    const ENDS: [(&str, Unit); 12] = [
        ("_cents", Unit::Cents),
        ("_ms", Unit::Milliseconds),
        ("_millis", Unit::Milliseconds),
        ("_seconds", Unit::Seconds),
        ("_secs", Unit::Seconds),
        ("_us", Unit::Microseconds),
        ("_bytes", Unit::Bytes),
        ("_days", Unit::Days),
        ("_grams", Unit::Grams),
        ("_metres", Unit::Metres),
        ("_pct", Unit::Percent),
        ("_count", Unit::Count),
    ];
    let name = name.to_lowercase();
    ENDS.iter()
        .find(|(end, _)| name.ends_with(end) || name == end.trim_start_matches('_'))
        .map(|(_, unit)| *unit)
}

/// What a flag's name says: `is_test` is "Whether it is test".
fn flag_means(name: &str) -> Option<Line> {
    let lower = name.to_lowercase();
    let (verb, rest) = lower
        .strip_prefix("is_")
        .map(|rest| ("is", rest))
        .or_else(|| lower.strip_prefix("has_").map(|rest| ("has", rest)))?;
    Line::new(&format!("Whether it {verb} {}", rest.replace('_', " "))).ok()
}

/// The table a `<thing>_id` column most likely reaches, by name: one in
/// the same schema called `<thing>s`, `<thing>es` or `<thing>`, with an
/// `id` column.
fn reaches<'c>(column: &str, from: &Table, catalog: &'c Catalog) -> Option<&'c Table> {
    let thing = column.to_lowercase();
    let thing = thing.strip_suffix("_id")?;
    let candidates = [
        format!("{thing}s"),
        format!("{thing}es"),
        thing
            .strip_suffix('y')
            .map_or_else(String::new, |t| format!("{t}ies")),
        thing.to_owned(),
    ];
    catalog.tables().iter().find(|t| {
        t.name.schema == from.name.schema
            && t.name != from.name
            && candidates
                .iter()
                .any(|c| !c.is_empty() && *t.name.table == **c)
            && t.columns.iter().any(|c| &*c.name == "id")
    })
}

/// What `table`'s names, types, keys and comments say that `current`
/// doesn't yet: only new fields, nothing said is changed.
#[must_use]
pub fn infer(table: &Table, catalog: &Catalog, current: Option<&Facts>) -> Facts {
    let said = |name: &str| current.and_then(|f| f.columns.iter().find(|c| &*c.name == name));
    let declared = |column: &str| {
        table
            .references
            .iter()
            .any(|r| r.columns.iter().any(|c| &**c == column))
            || current.is_some_and(|f| f.joins.iter().any(|j| &*j.column == column))
    };
    let mut columns = Vec::new();
    let mut joins = Vec::new();
    for column in &table.columns {
        let name = &column.name;
        let was = said(name);
        let ty = column.type_name.to_lowercase();
        let means = if was.and_then(|c| c.means.as_ref()).is_some() {
            None
        } else {
            column
                .comment
                .as_deref()
                .and_then(Line::cut)
                .or_else(|| (ty == "boolean").then(|| flag_means(name)).flatten())
        };
        let unit = (was.and_then(|c| c.unit).is_none() && holds_number(&ty))
            .then(|| unit_of(name))
            .flatten();
        let time = (was.and_then(|c| c.time.as_ref()).is_none()
            && (ty == "timestamp with time zone" || ty == "timestamptz"))
            .then(|| {
                Zone::new("UTC").map(|stored| Time {
                    stored,
                    reported: None,
                })
            })
            .flatten();
        if means.is_some() || unit.is_some() || time.is_some() {
            columns.push(ColumnFacts {
                means,
                unit,
                time,
                ..ColumnFacts::named(name)
            });
        }
        if !declared(name)
            && let Some(to) = reaches(name, table, catalog)
        {
            joins.push(Join {
                column: name.clone(),
                to: to.name.clone(),
                to_column: "id".into(),
                note: None,
            });
        }
    }
    Facts {
        columns,
        joins,
        ..Facts::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::Field;
    use crate::{Column, Reference};

    #[test]
    fn names_types_keys_and_comments_say_units_zones_flags_and_joins() {
        let refunds = Table::new(
            Name::new("billing", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("payment_id", "bigint"),
                Column::new("invoice_id", "bigint"),
                Column::new("amount_cents", "bigint"),
                Column::new("refunded_at", "timestamp with time zone"),
                Column::new("is_partial", "boolean"),
                Column::new("reason", "smallint").with_comment("see REFUND_REASONS in billing-svc"),
            ],
        )
        .with_references(vec![Reference::new(
            &["payment_id"],
            Name::new("billing", "payments"),
            &["id"],
        )]);
        let catalog = Catalog::new(vec![
            refunds.clone(),
            Table::new(
                Name::new("billing", "invoices"),
                vec![Column::new("id", "bigint")],
            ),
            Table::new(
                Name::new("billing", "payments"),
                vec![Column::new("id", "bigint")],
            ),
        ]);
        let inferred = infer(&refunds, &catalog, None);
        let fields: Vec<(String, String)> = crate::facts::fields(&inferred)
            .into_iter()
            .map(|(field, words)| (field.key(), words))
            .collect();
        let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        assert_eq!(
            fields,
            vec![
                pair("unit:amount_cents", "cents"),
                pair("time:refunded_at", "stored UTC"),
                pair("means:is_partial", "Whether it is partial"),
                pair("means:reason", "see REFUND_REASONS in billing-svc"),
                pair("join:invoice_id:billing.invoices:id", "yes"),
            ],
            "payment_id is a foreign key already"
        );

        // Nothing said is proposed again.
        let current = Facts {
            columns: vec![ColumnFacts {
                unit: Some(Unit::Money),
                ..ColumnFacts::named("amount_cents")
            }],
            ..Facts::default()
        };
        let again = infer(&refunds, &catalog, Some(&current));
        assert!(
            !crate::facts::fields(&again)
                .iter()
                .any(|(f, _)| *f == Field::Unit("amount_cents".into()))
        );
    }
}
