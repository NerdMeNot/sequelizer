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

/// Whether the engine's spelling of a type is yes or no.
#[must_use]
pub fn holds_truth(ty: &str) -> bool {
    ty.eq_ignore_ascii_case("boolean") || ty.eq_ignore_ascii_case("bool")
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
    /// `to`, in the rules' SQL too: what a person means by "it was
    /// renamed".
    #[must_use]
    pub fn renamed(&self, from: &str, to: &str) -> Self {
        let swap = |name: &str| -> Box<str> { if name == from { to } else { name }.into() };
        Self {
            per: self.per.iter().map(|n| swap(n)).collect(),
            leave_out: self
                .leave_out
                .iter()
                .map(|f| super::Filter {
                    keep: crate::renamed::in_sql(&f.keep, from, to).into(),
                    ..f.clone()
                })
                .collect(),
            columns: self
                .columns
                .iter()
                .map(|c| super::ColumnFacts {
                    name: swap(&c.name),
                    // One of its other names, now its own: the one it
                    // had takes that place.
                    also: if *c.name == *from {
                        let other = |n: &str| if n == to { from } else { n }.into();
                        c.also.iter().map(|n| other(n)).collect()
                    } else {
                        c.also.clone()
                    },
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

    /// The same facts without what is only about `column`; a warning that
    /// names others too stays, on those.
    #[must_use]
    pub fn without_column(&self, column: &str) -> Self {
        let others = |names: &[Box<str>]| -> Vec<Box<str>> {
            names.iter().filter(|n| ***n != *column).cloned().collect()
        };
        Self {
            // A row isn't told apart by part of a key.
            per: if self.per.iter().any(|n| **n == *column) {
                Vec::new()
            } else {
                self.per.clone()
            },
            columns: self
                .columns
                .iter()
                .filter(|c| *c.name != *column)
                .cloned()
                .collect(),
            watch: self
                .watch
                .iter()
                .map(|w| (w, others(&w.columns)))
                .filter(|(w, left)| w.columns.is_empty() || !left.is_empty())
                .map(|(w, columns)| super::Watch {
                    columns,
                    ..w.clone()
                })
                .collect(),
            joins: self
                .joins
                .iter()
                .filter(|j| *j.column != *column)
                .cloned()
                .collect(),
            ..self.clone()
        }
    }

    /// Leaves an id that only links tables unmarked: a model calls
    /// `customer_id` personal, and the AI's session refuses to join on a
    /// personal column. Who the person is, is in the row it points to.
    /// Never used on what a person marked.
    pub fn without_keys_personal(&mut self, table: &Table) {
        let joins = &self.joins;
        for said in self.columns.iter_mut().filter(|c| c.personal) {
            let Some(column) = table.columns.iter().find(|c| c.name == said.name) else {
                continue;
            };
            let plain = ["smallint", "integer", "bigint", "uuid"]
                .iter()
                .any(|kind| column.type_name.eq_ignore_ascii_case(kind));
            let refers = table
                .references
                .iter()
                .any(|r| r.columns.contains(&said.name))
                // A lake declares no keys: what is known says them.
                || joins.iter().any(|join| join.column == said.name);
            if plain && (refers || &*said.name == "id") {
                said.personal = false;
            }
        }
        self.columns.retain(|c| !c.is_empty());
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
    fn a_lakes_plain_key_isnt_personal_either() {
        use crate::Column;

        // `DuckDB` writes its types in capitals, and a lake has no keys.
        let table = Table::new(
            Name::new("main", "orders"),
            vec![
                Column::new("id", "BIGINT"),
                Column::new("customer_id", "INTEGER"),
                Column::new("tax_id", "BIGINT"),
            ],
        );
        let mut facts = crate::facts::read_table(
            "joins:\n  - column: customer_id\n    to: main.customers.id\ncolumns:\n  id:\n    personal: yes\n  \
             customer_id:\n    personal: yes\n  tax_id:\n    personal: yes\n",
        )
        .unwrap();
        facts.without_keys_personal(&table);
        let marked: Vec<&str> = facts
            .columns
            .iter()
            .filter(|c| c.personal)
            .map(|c| &*c.name)
            .collect();
        assert_eq!(marked, ["tax_id"]);
    }

    #[test]
    fn a_model_marks_no_plain_key_personal() {
        use crate::{Column, Reference};

        let table = Table {
            references: Box::new([Reference::new(
                &["customer_id"],
                Name::new("sales", "customers"),
                &["id"],
            )]),
            ..Table::new(
                Name::new("sales", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "integer"),
                    Column::new("tax_id", "bigint"),
                    Column::new("email", "text"),
                ],
            )
        };
        let mut facts = crate::facts::read_table(
            "columns:\n  id:\n    personal: yes\n  customer_id:\n    means: \"Who bought\"\n    \
             personal: yes\n  tax_id:\n    personal: yes\n  email:\n    personal: yes\n",
        )
        .unwrap();
        facts.without_keys_personal(&table);
        let marked: Vec<&str> = facts
            .columns
            .iter()
            .filter(|c| c.personal)
            .map(|c| &*c.name)
            .collect();
        // A number that isn't a key can be somebody's.
        assert_eq!(marked, ["tax_id", "email"]);
        assert!(facts.column("customer_id").unwrap().means.is_some());
        assert!(facts.column("id").is_none(), "it said nothing else");
    }

    #[test]
    fn a_removed_column_takes_what_was_only_about_it() {
        let facts = Facts {
            per: vec!["reason".into(), "id".into()],
            ..written()
        };
        let left = facts.without_column("reason");
        assert_eq!(left.columns.len(), 1);
        assert!(left.column("amount_cents").is_some());
        assert_eq!(left.watch, []);
        assert_eq!(left.per, []);
        assert_eq!(written().without_column("nothing"), written());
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
