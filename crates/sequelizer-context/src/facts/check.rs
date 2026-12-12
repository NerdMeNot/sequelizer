//! Facts set against the table they describe: a fact naming a column
//! the table no longer has, a unit on a column that holds no number, a
//! time zone on one that holds no time. What a change to the table
//! reaches is exactly the facts that name the columns it changed.

use std::fmt;

use super::{DatabaseFacts, Facts, Field};
use crate::{Catalog, Table};

/// What is wrong with one fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// It names a column the table doesn't have (any more).
    ColumnGone(Box<str>),
    /// A unit on a column whose type holds no number; the type is given.
    UnitNotNumber(Box<str>),
    /// A currency on a column whose unit isn't money.
    CurrencyNotMoney,
    /// A time zone on a column whose type holds no time.
    ZoneNotTime(Box<str>),
    /// It names a table the database doesn't have.
    TableGone(Box<str>),
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ColumnGone(column) => write!(f, "the table has no column {column}"),
            Self::UnitNotNumber(ty) => write!(f, "a unit needs a number, and this is {ty}"),
            Self::CurrencyNotMoney => f.write_str("a currency needs the unit cents or money"),
            Self::ZoneNotTime(ty) => write!(f, "a time zone needs a time, and this is {ty}"),
            Self::TableGone(table) => write!(f, "the database has no table {table}"),
        }
    }
}

/// One fact and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub field: Field,
    pub problem: Problem,
}

/// Whether the engine's spelling of a type holds a number.
#[must_use]
pub fn holds_number(ty: &str) -> bool {
    let ty = ty.to_ascii_lowercase();
    [
        "int", "serial", "numeric", "decimal", "real", "double", "float", "money", "number",
    ]
    .iter()
    .any(|n| ty.contains(n))
        && !ty.contains("interval")
        && !ty.contains("point")
}

/// Whether the engine's spelling of a type holds a time.
#[must_use]
pub fn holds_time(ty: &str) -> bool {
    let ty = ty.to_ascii_lowercase();
    ["timestamp", "date", "time"].iter().any(|t| ty.contains(t)) && !ty.contains("interval")
}

/// What is wrong with `facts` as `table` is now, a fact at a time, in the
/// facts' order.
#[must_use]
pub fn check(facts: &Facts, table: &Table) -> Vec<Finding> {
    let type_of = |name: &str| {
        table
            .columns
            .iter()
            .find(|c| &*c.name == name)
            .map(|c| &*c.type_name)
    };
    let gone = |name: &str| type_of(name).is_none();
    let mut found = Vec::new();
    let mut push = |field: Field, problem: Problem| found.push(Finding { field, problem });
    for name in facts.per.iter().filter(|n| gone(n)) {
        push(Field::Per, Problem::ColumnGone(name.clone()));
    }
    for column in &facts.columns {
        let name = &column.name;
        let Some(ty) = type_of(name) else {
            for field in super::diff::fields_of_column(column) {
                push(field, Problem::ColumnGone(name.clone()));
            }
            continue;
        };
        if column.unit.is_some() && !holds_number(ty) {
            push(Field::Unit(name.clone()), Problem::UnitNotNumber(ty.into()));
        }
        if column.currency.is_some() && !column.unit.is_some_and(super::Unit::is_money) {
            push(Field::Currency(name.clone()), Problem::CurrencyNotMoney);
        }
        if column.time.is_some() && !holds_time(ty) {
            push(Field::Time(name.clone()), Problem::ZoneNotTime(ty.into()));
        }
    }
    for watch in &facts.watch {
        for name in watch.columns.iter().filter(|n| gone(n)) {
            push(
                Field::Watch(watch.clone()),
                Problem::ColumnGone(name.clone()),
            );
        }
    }
    for join in facts.joins.iter().filter(|j| gone(&j.column)) {
        push(
            Field::Join(join.column.clone(), join.to.clone(), join.to_column.clone()),
            Problem::ColumnGone(join.column.clone()),
        );
    }
    found
}

/// What is wrong with the database's facts as `catalog` is now: test
/// data on a table it doesn't have.
#[must_use]
pub fn check_database(facts: &DatabaseFacts, catalog: &Catalog) -> Vec<(usize, Problem)> {
    facts
        .test_data
        .iter()
        .enumerate()
        .filter(|(_, test)| {
            !catalog
                .tables()
                .iter()
                .any(|t| t.name.schema == test.table.schema && t.name.table == test.table.table)
        })
        .map(|(at, test)| (at, Problem::TableGone(test.table.to_string().into())))
        .collect()
}

impl Facts {
    /// The same facts with every mention of the column `from` moved to
    /// `to`: what a person means by "it was renamed".
    #[must_use]
    pub fn renamed(&self, from: &str, to: &str) -> Self {
        let swap = |name: &str| -> Box<str> { if name == from { to } else { name }.into() };
        Self {
            per: self.per.iter().map(|n| swap(n)).collect(),
            columns: self
                .columns
                .iter()
                .map(|c| super::ColumnFacts {
                    name: swap(&c.name),
                    ..c.clone()
                })
                .collect(),
            watch: self
                .watch
                .iter()
                .map(|w| super::Watch {
                    columns: w.columns.iter().map(|n| swap(n)).collect(),
                    ..w.clone()
                })
                .collect(),
            joins: self
                .joins
                .iter()
                .map(|j| super::Join {
                    column: swap(&j.column),
                    ..j.clone()
                })
                .collect(),
            ..self.clone()
        }
    }

    /// The facts that fit `table`, and how many didn't: a fact about a
    /// column it doesn't have is dropped, and a unit, currency or zone
    /// the column's type can't hold. What a model drafts goes through
    /// this before a person sees it.
    #[must_use]
    pub fn fitted(&self, table: &Table) -> (Self, usize) {
        let found = check(self, table);
        if found.is_empty() {
            return (self.clone(), 0);
        }
        let has = |name: &str| table.columns.iter().any(|c| &*c.name == name);
        let wrong = |field: &Field| found.iter().any(|f| f.field == *field);
        let fitted = Self {
            per: if self.per.iter().all(|n| has(n)) {
                self.per.clone()
            } else {
                Vec::new()
            },
            columns: self
                .columns
                .iter()
                .filter(|c| has(&c.name))
                .map(|c| super::ColumnFacts {
                    unit: c.unit.filter(|_| !wrong(&Field::Unit(c.name.clone()))),
                    currency: c
                        .currency
                        .filter(|_| !wrong(&Field::Currency(c.name.clone()))),
                    time: c
                        .time
                        .clone()
                        .filter(|_| !wrong(&Field::Time(c.name.clone()))),
                    ..c.clone()
                })
                .collect(),
            watch: self
                .watch
                .iter()
                .filter(|w| w.columns.iter().all(|n| has(n)))
                .cloned()
                .collect(),
            joins: self
                .joins
                .iter()
                .filter(|j| has(&j.column))
                .cloned()
                .collect(),
            ..self.clone()
        };
        (fitted, found.len())
    }

    /// The table's columns nothing is said about, in the table's order.
    #[must_use]
    pub fn undescribed<'t>(&self, table: &'t Table) -> Vec<&'t str> {
        table
            .columns
            .iter()
            .map(|c| &*c.name)
            .filter(|name| self.column(name).is_none_or(super::ColumnFacts::is_empty))
            .collect()
    }

    /// The columns its facts name that `table` doesn't have.
    #[must_use]
    pub fn gone_columns(&self, table: &Table) -> Vec<Box<str>> {
        let mut gone: Vec<Box<str>> = check(self, table)
            .into_iter()
            .filter_map(|f| match f.problem {
                Problem::ColumnGone(name) => Some(name),
                _ => None,
            })
            .collect();
        gone.sort();
        gone.dedup();
        gone
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ColumnFacts, Currency, Kind, Line, Time, Unit, Watch, Zone};
    use super::*;
    use crate::{Column, Name};

    fn refunds() -> Table {
        Table::new(
            Name::new("billing", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("amount_cents", "integer"),
                Column::new("reason_note", "text"),
                Column::new("created_at", "timestamp with time zone"),
            ],
        )
    }

    fn written() -> Facts {
        Facts {
            columns: vec![
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    currency: Currency::new("EUR"),
                    ..ColumnFacts::named("amount_cents")
                },
                ColumnFacts {
                    means: Some(Line::new("What the agent typed.").unwrap()),
                    ..ColumnFacts::named("reason")
                },
            ],
            watch: vec![Watch {
                kind: Kind::MeansSomething,
                columns: vec!["reason".into()],
                line: Line::new("Empty means automatic.").unwrap(),
            }],
            ..Facts::default()
        }
    }

    #[test]
    fn a_renamed_column_reaches_only_its_own_facts() {
        let found = check(&written(), &refunds());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .all(|f| f.problem == Problem::ColumnGone("reason".into()))
        );
        assert_eq!(
            written().gone_columns(&refunds()),
            vec![Box::from("reason")]
        );
        let (fitted, dropped) = written().fitted(&refunds());
        assert_eq!(dropped, 2);
        assert_eq!(fitted.columns.len(), 1);
        assert_eq!(fitted.watch, []);
        let moved = written().renamed("reason", "reason_note");
        assert_eq!(check(&moved, &refunds()), []);
        assert_eq!(moved.undescribed(&refunds()), vec!["id", "created_at"]);
    }

    #[test]
    fn a_unit_or_zone_must_fit_the_type() {
        let facts = Facts {
            columns: vec![
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    ..ColumnFacts::named("reason_note")
                },
                ColumnFacts {
                    currency: Currency::new("EUR"),
                    ..ColumnFacts::named("id")
                },
                ColumnFacts {
                    time: Some(Time {
                        stored: Zone::new("UTC").unwrap(),
                        reported: None,
                    }),
                    ..ColumnFacts::named("amount_cents")
                },
                ColumnFacts {
                    time: Some(Time {
                        stored: Zone::new("UTC").unwrap(),
                        reported: None,
                    }),
                    ..ColumnFacts::named("created_at")
                },
            ],
            ..Facts::default()
        };
        let problems: Vec<Problem> = check(&facts, &refunds())
            .into_iter()
            .map(|f| f.problem)
            .collect();
        assert_eq!(
            problems,
            vec![
                Problem::UnitNotNumber("text".into()),
                Problem::CurrencyNotMoney,
                Problem::ZoneNotTime("integer".into()),
            ]
        );
    }
}
