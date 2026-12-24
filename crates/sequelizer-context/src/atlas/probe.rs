//! A fact checked against the data: what to read for it ([`probes`]) and
//! what the read says about it ([`judge`]). The reads themselves are the
//! driver's (each engine writes its own SQL) and run as the AI's
//! read-only session, audited, personal columns withheld.
//!
//! A unit is checked by the range and whole-ness of the values; codes by
//! the values the column holds; a join by how many values find a row.
//! What can't be checked from values (a column's meaning, a time zone)
//! isn't.

use crate::Name;
use crate::facts::{Facts, Field, Unit};

/// A read that checks facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A number column's smallest and largest values, and how many have
    /// a fraction.
    Range { column: Box<str> },
    /// The values a column holds, the most common first.
    Values { column: Box<str> },
    /// How many of a column's values find a row in the table it joins.
    Matches {
        column: Box<str>,
        to: Name,
        to_column: Box<str>,
    },
    /// How many rows a rule on one column would leave out: those holding
    /// one of `values`, or those not (`leaves_out` false); NULL is
    /// neither. `sample` is the percentage of a large table read.
    LeftOut {
        column: Box<str>,
        values: Vec<Box<str>>,
        leaves_out: bool,
        sample: Option<u8>,
    },
    /// How many different values some columns have together.
    Repeats { columns: Vec<Box<str>> },
    /// Of the rows where `column` holds `value`, how many have each of
    /// `times` filled in.
    Filled {
        column: Box<str>,
        value: Box<str>,
        times: Vec<Box<str>>,
    },
}

/// What a probe read.
#[derive(Debug, Clone, PartialEq)]
pub enum Seen {
    Range {
        rows: u64,
        fractional: u64,
        min: Option<f64>,
        max: Option<f64>,
    },
    /// Each value as text, with how many rows hold it.
    Values {
        rows: u64,
        values: Vec<(Box<str>, u64)>,
    },
    Matches {
        checked: u64,
        missing: u64,
    },
    LeftOut {
        rows: u64,
        dropped: u64,
    },
    Repeats {
        rows: u64,
        distinct: u64,
    },
    /// In the order the times were asked for.
    Filled {
        rows: u64,
        filled: Vec<u64>,
    },
}

/// A probe and the facts it checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub probe: Probe,
    pub fields: Vec<Field>,
}

/// The reads that check what `facts` say: one per column with a unit or
/// codes, one per join.
#[must_use]
pub fn probes(facts: &Facts) -> Vec<Planned> {
    let units = facts.columns.iter().filter_map(|c| {
        let checks = matches!(
            c.unit?,
            Unit::Cents | Unit::Count | Unit::Percent | Unit::Fraction
        );
        checks.then(|| Planned {
            probe: Probe::Range {
                column: c.name.clone(),
            },
            fields: vec![Field::Unit(c.name.clone())],
        })
    });
    let codes = facts
        .columns
        .iter()
        .filter(|c| !c.codes.is_empty())
        .map(|c| Planned {
            probe: Probe::Values {
                column: c.name.clone(),
            },
            fields: c
                .codes
                .iter()
                .map(|code| Field::Code(c.name.clone(), code.value.clone()))
                .collect(),
        });
    let joins = facts.joins.iter().map(|j| Planned {
        probe: Probe::Matches {
            column: j.column.clone(),
            to: j.to.clone(),
            to_column: j.to_column.clone(),
        },
        fields: vec![Field::Join(
            j.column.clone(),
            j.to.clone(),
            j.to_column.clone(),
        )],
    });
    units.chain(codes).chain(joins).collect()
}

/// Digits with thousands grouped: `1240000` is "1,240,000".
fn grouped(whole: &str) -> String {
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |d| ("-", d));
    let groups: Vec<String> = digits
        .as_bytes()
        .rchunks(3)
        .rev()
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect();
    format!("{sign}{}", groups.join(","))
}

/// How many of something, thousands grouped.
pub(crate) fn count(n: u64) -> String {
    grouped(&n.to_string())
}

/// A number as people write it: whole numbers without a point, thousands
/// grouped.
pub(crate) fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        grouped(&format!("{value:.0}"))
    } else {
        format!("{value}")
    }
}

/// Whether a unit holds over the values' range, and the range in a line.
fn range_holds(
    unit: Option<Unit>,
    fractional: u64,
    min: Option<f64>,
    max: Option<f64>,
) -> (bool, String) {
    let range = match (min, max) {
        (Some(min), Some(max)) => format!("range {}–{}", number(min), number(max)),
        _ => "no values".into(),
    };
    let (lo, hi) = (min.unwrap_or(0.0), max.unwrap_or(0.0));
    let (ok, why) = match unit {
        Some(Unit::Cents | Unit::Count) if fractional > 0 => (false, "values have decimals"),
        Some(Unit::Count) if lo < 0.0 => (false, "values below zero"),
        Some(Unit::Percent) if lo < 0.0 || hi > 100.0 => (false, "values outside 0 to 100"),
        Some(Unit::Fraction) if lo < 0.0 || hi > 1.0 => (false, "values outside 0 to 1"),
        _ => (true, ""),
    };
    let note = if why.is_empty() {
        range
    } else {
        format!("{why}: {range}")
    };
    (ok, note)
}

/// Whether every value seen is a listed code, and what was seen in a line.
fn codes_hold(listed: &[&str], values: &[(Box<str>, u64)]) -> (bool, String) {
    let unlisted: Vec<&str> = values
        .iter()
        .map(|(v, _)| &**v)
        .filter(|v| !listed.contains(v))
        .collect();
    if unlisted.is_empty() {
        let note = match values.len() {
            1..=6 => format!(
                "every value seen is listed: {}",
                values
                    .iter()
                    .map(|(v, _)| &**v)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            n => format!("every value seen is listed ({n} of them)"),
        };
        (true, note)
    } else {
        let shown: Vec<&str> = unlisted.iter().take(4).copied().collect();
        (false, format!("seen and not listed: {}", shown.join(", ")))
    }
}

/// What the read says of each fact it checks: whether it holds, and what
/// was seen, in a line.
#[must_use]
pub fn judge(planned: &Planned, facts: &Facts, seen: &Seen) -> Vec<(Field, bool, String)> {
    let all = |ok: bool, note: String| {
        planned
            .fields
            .iter()
            .map(|field| (field.clone(), ok, note.clone()))
            .collect()
    };
    match (&planned.probe, seen) {
        (
            _,
            Seen::Range { rows: 0, .. }
            | Seen::Values { rows: 0, .. }
            | Seen::Matches { checked: 0, .. },
        ) => all(false, "no rows to check".into()),
        (
            Probe::Range { column },
            Seen::Range {
                fractional,
                min,
                max,
                ..
            },
        ) => {
            let unit = facts
                .columns
                .iter()
                .find(|c| c.name == *column)
                .and_then(|c| c.unit);
            let (ok, note) = range_holds(unit, *fractional, *min, *max);
            all(ok, note)
        }
        (Probe::Values { column }, Seen::Values { values, .. }) => {
            let listed: Vec<&str> = facts
                .columns
                .iter()
                .find(|c| c.name == *column)
                .map_or_else(Vec::new, |c| {
                    c.codes.iter().map(|code| &*code.value).collect()
                });
            let (ok, note) = codes_hold(&listed, values);
            all(ok, note)
        }
        (Probe::Matches { to, to_column, .. }, Seen::Matches { checked, missing }) => {
            if *missing == 0 {
                all(
                    true,
                    format!(
                        "every one of {} checked finds {to}.{to_column}",
                        grouped(&checked.to_string())
                    ),
                )
            } else {
                let share = missing * 100 / checked;
                all(
                    false,
                    format!("{}% have no match in {to}.{to_column}", share.max(1)),
                )
            }
        }
        _ => all(false, "the read didn't fit the check".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{Code, ColumnFacts, Join, Line};

    fn facts() -> Facts {
        Facts {
            columns: vec![
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    ..ColumnFacts::named("fee")
                },
                ColumnFacts {
                    codes: ["1", "2", "3"]
                        .iter()
                        .map(|v| Code {
                            value: (*v).into(),
                            means: Line::new("x").unwrap(),
                        })
                        .collect(),
                    ..ColumnFacts::named("reason")
                },
            ],
            joins: vec![Join {
                column: "invoice_id".into(),
                to: Name::new("billing", "invoices"),
                to_column: "id".into(),
                note: None,
            }],
            ..Facts::default()
        }
    }

    #[test]
    fn units_codes_and_joins_are_checked_by_what_the_data_holds() {
        let facts = facts();
        let planned = probes(&facts);
        assert_eq!(planned.len(), 3);
        let first = planned.first().unwrap();
        let cents = judge(
            first,
            &facts,
            &Seen::Range {
                rows: 40,
                fractional: 3,
                min: Some(1.5),
                max: Some(1_240_000.0),
            },
        );
        assert_eq!(
            cents,
            vec![(
                Field::Unit("fee".into()),
                false,
                "values have decimals: range 1.5–1,240,000".into()
            )]
        );
        let codes = planned.get(1).unwrap();
        assert_eq!(codes.fields.len(), 3);
        let seen = |values: &[&str]| Seen::Values {
            rows: 9,
            values: values.iter().map(|v| (Box::from(*v), 3)).collect(),
        };
        let fine = judge(codes, &facts, &seen(&["1", "2"]));
        assert!(
            fine.iter()
                .all(|(_, ok, note)| *ok && note == "every value seen is listed: 1, 2")
        );
        let off = judge(codes, &facts, &seen(&["1", "7"]));
        assert!(
            off.iter()
                .all(|(_, ok, note)| !*ok && note == "seen and not listed: 7")
        );
        let join = planned.get(2).unwrap();
        let some = judge(
            join,
            &facts,
            &Seen::Matches {
                checked: 100,
                missing: 3,
            },
        );
        assert_eq!(
            some.first().unwrap().2,
            "3% have no match in billing.invoices.id"
        );
        let none = judge(
            join,
            &facts,
            &Seen::Matches {
                checked: 0,
                missing: 0,
            },
        );
        assert_eq!(none.first().unwrap().2, "no rows to check");
    }
}
