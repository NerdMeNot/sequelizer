//! One fact added to a table's facts, or taken away: what keeping or
//! dropping one item of the Atlas's review does.

use crate::facts::{Facts, Field, fields};

/// `base` with what `add` says that `base` doesn't: a column's field is
/// added only where `base` says nothing for it; filters, warnings and
/// joins only if new.
#[must_use]
pub fn merged(base: &Facts, add: &Facts) -> Facts {
    let mut out = base.clone();
    if out.row.is_none() {
        out.row.clone_from(&add.row);
    }
    if out.per.is_empty() {
        out.per.clone_from(&add.per);
    }
    if out.deprecated.is_none() {
        out.deprecated.clone_from(&add.deprecated);
    }
    for filter in &add.leave_out {
        if !out.leave_out.iter().any(|f| f.keep == filter.keep) {
            out.leave_out.push(filter.clone());
        }
    }
    for column in &add.columns {
        let at = if let Some(at) = out.columns.iter().position(|c| c.name == column.name) {
            at
        } else {
            out.columns
                .push(crate::facts::ColumnFacts::named(&column.name));
            out.columns.len() - 1
        };
        let Some(into) = out.columns.get_mut(at) else {
            continue;
        };
        if into.means.is_none() {
            into.means.clone_from(&column.means);
        }
        if into.unit.is_none() {
            into.unit = column.unit;
        }
        if into.currency.is_none() {
            into.currency = column.currency;
        }
        if into.time.is_none() {
            into.time.clone_from(&column.time);
        }
        for code in &column.codes {
            if !into.codes.iter().any(|c| c.value == code.value) {
                into.codes.push(code.clone());
            }
        }
        into.personal |= column.personal;
        into.avoid |= column.avoid;
        if into.also.is_empty() {
            into.also.clone_from(&column.also);
        }
    }
    for watch in &add.watch {
        if !out.watch.contains(watch) {
            out.watch.push(watch.clone());
        }
    }
    for join in &add.joins {
        if !out
            .joins
            .iter()
            .any(|j| j.column == join.column && j.to == join.to && j.to_column == join.to_column)
        {
            out.joins.push(join.clone());
        }
    }
    out.columns.retain(|c| !c.is_empty());
    out
}

/// `facts` without `field`.
#[must_use]
pub fn without(facts: &Facts, field: &Field) -> Facts {
    let mut out = facts.clone();
    let column = field
        .column()
        .and_then(|name| out.columns.iter_mut().find(|c| &*c.name == name));
    match (field, column) {
        (Field::Row, _) => out.row = None,
        (Field::Per, _) => out.per.clear(),
        (Field::Deprecated, _) => out.deprecated = None,
        (Field::LeaveOut(keep), _) => out.leave_out.retain(|f| f.keep != *keep),
        (Field::Watch(watch), _) => out.watch.retain(|w| w != watch),
        (Field::Join(c, to, to_c), _) => out
            .joins
            .retain(|j| !(j.column == *c && j.to == *to && j.to_column == *to_c)),
        (Field::Means(_), Some(c)) => c.means = None,
        (Field::Unit(_), Some(c)) => c.unit = None,
        (Field::Currency(_), Some(c)) => c.currency = None,
        (Field::Time(_), Some(c)) => c.time = None,
        (Field::Code(_, value), Some(c)) => c.codes.retain(|code| code.value != *value),
        (Field::Personal(_), Some(c)) => c.personal = false,
        (Field::Avoid(_), Some(c)) => c.avoid = false,
        (Field::Also(_), Some(c)) => c.also.clear(),
        _ => {}
    }
    out.columns.retain(|c| !c.is_empty());
    out
}

/// Only `field` of `facts`, as facts of their own.
#[must_use]
pub fn only(facts: &Facts, field: &Field) -> Facts {
    fields(facts)
        .into_iter()
        .filter(|(f, _)| f != field)
        .fold(facts.clone(), |kept, (other, _)| without(&kept, &other))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Name;
    use crate::facts::{Code, ColumnFacts, Join, Line, Unit};

    #[test]
    fn a_fact_is_added_where_nothing_was_said_and_taken_away_alone() {
        let base = Facts {
            columns: vec![ColumnFacts {
                unit: Some(Unit::Money),
                ..ColumnFacts::named("fee")
            }],
            ..Facts::default()
        };
        let add = Facts {
            row: Line::new("One payout").ok(),
            columns: vec![
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    means: Line::new("The fee").ok(),
                    ..ColumnFacts::named("fee")
                },
                ColumnFacts {
                    codes: vec![Code {
                        value: "1".into(),
                        means: Line::new("paid").unwrap(),
                    }],
                    ..ColumnFacts::named("state")
                },
            ],
            joins: vec![Join {
                column: "invoice_id".into(),
                to: Name::new("billing", "invoices"),
                to_column: "id".into(),
                note: None,
            }],
            ..Facts::default()
        };
        let both = merged(&base, &add);
        let fee = both.columns.first().unwrap();
        assert_eq!(fee.unit, Some(Unit::Money), "what was said stays");
        assert_eq!(fee.means.as_ref().map(Line::as_str), Some("The fee"));
        assert_eq!(merged(&both, &add), both, "nothing twice");
        let state = Field::Code("state".into(), "1".into());
        let less = without(&both, &state);
        assert_eq!(less.columns.len(), 1, "an emptied column goes");
        assert_eq!(fields(&both).len(), fields(&less).len() + 1);
        let alone = only(&both, &state);
        assert_eq!(
            fields(&alone)
                .into_iter()
                .map(|(f, _)| f)
                .collect::<Vec<_>>(),
            vec![state]
        );
    }
}
