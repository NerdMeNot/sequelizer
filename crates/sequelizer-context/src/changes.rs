//! What changed in a database's structure between two reads of its
//! catalog: tables added or dropped, columns added, dropped or given
//! another type. A rename reads as one dropped and one added: the catalog
//! alone can't tell them apart.

use std::cmp::Ordering;
use std::fmt;

use crate::{Catalog, Column, Name, Table};

/// What changed in one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Added(Name),
    Dropped(Name),
    /// Its columns changed.
    Altered {
        table: Name,
        added: Vec<Box<str>>,
        dropped: Vec<Box<str>>,
        /// Name, type before, type now.
        retyped: Vec<(Box<str>, Box<str>, Box<str>)>,
    },
}

/// The changes from `before` to `after`, a table at a time, in name
/// order.
#[must_use]
pub fn changes(before: &Catalog, after: &Catalog) -> Vec<Change> {
    // Both are sorted by name: walk them together.
    let (mut old, mut new) = (
        before.tables().iter().peekable(),
        after.tables().iter().peekable(),
    );
    let mut found = Vec::new();
    loop {
        let order = match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) => a.name.cmp(&b.name),
        };
        match order {
            Ordering::Less => {
                if let Some(table) = old.next() {
                    found.push(Change::Dropped(table.name.clone()));
                }
            }
            Ordering::Greater => {
                if let Some(table) = new.next() {
                    found.push(Change::Added(table.name.clone()));
                }
            }
            Ordering::Equal => {
                if let (Some(a), Some(b)) = (old.next(), new.next())
                    && let Some(change) = altered(a, b)
                {
                    found.push(change);
                }
            }
        }
    }
    found
}

pub(crate) fn altered(before: &Table, after: &Table) -> Option<Change> {
    fn find<'a>(columns: &'a [Column], name: &str) -> Option<&'a Column> {
        columns.iter().find(|c| *c.name == *name)
    }
    let added: Vec<Box<str>> = after
        .columns
        .iter()
        .filter(|c| find(&before.columns, &c.name).is_none())
        .map(|c| Box::clone(&c.name))
        .collect();
    let dropped: Vec<Box<str>> = before
        .columns
        .iter()
        .filter(|c| find(&after.columns, &c.name).is_none())
        .map(|c| Box::clone(&c.name))
        .collect();
    let retyped: Vec<_> = after
        .columns
        .iter()
        .filter_map(|c| {
            let was = find(&before.columns, &c.name)?;
            // Copied: the change outlives both catalogs.
            (was.type_name != c.type_name).then(|| {
                (
                    Box::clone(&c.name),
                    Box::clone(&was.type_name),
                    Box::clone(&c.type_name),
                )
            })
        })
        .collect();
    (!added.is_empty() || !dropped.is_empty() || !retyped.is_empty()).then(|| Change::Altered {
        table: after.name.clone(),
        added,
        dropped,
        retyped,
    })
}

impl fmt::Display for Change {
    /// One line a person reads: `billing.refunds: reason_code added,
    /// reason dropped`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Added(name) => write!(f, "Table {name} added"),
            Self::Dropped(name) => write!(f, "Table {name} dropped"),
            Self::Altered {
                table,
                added,
                dropped,
                retyped,
            } => {
                let parts = added
                    .iter()
                    .map(|c| format!("{c} added"))
                    .chain(dropped.iter().map(|c| format!("{c} dropped")))
                    .chain(
                        retyped
                            .iter()
                            .map(|(c, from, to)| format!("{c} {from} → {to}")),
                    )
                    .collect::<Vec<_>>()
                    .join(", ");
                write!(f, "{table}: {parts}")
            }
        }
    }
}

/// One thing that changed, small enough to be kept and shown on a line of
/// its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shift {
    pub table: Name,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum What {
    TableAdded,
    TableGone,
    ColumnAdded(Box<str>),
    ColumnGone(Box<str>),
    /// The column, its type before, its type now.
    Retyped(Box<str>, Box<str>, Box<str>),
}

impl Shift {
    /// The column it is about, unless it is the whole table.
    #[must_use]
    pub fn column(&self) -> Option<&str> {
        match &self.what {
            What::TableAdded | What::TableGone => None,
            What::ColumnAdded(column) | What::ColumnGone(column) | What::Retyped(column, ..) => {
                Some(column)
            }
        }
    }
}

impl fmt::Display for Shift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = &self.table;
        match &self.what {
            What::TableAdded => write!(f, "Table {table} added"),
            What::TableGone => write!(f, "Table {table} dropped"),
            What::ColumnAdded(column) => write!(f, "{table}: {column} added"),
            What::ColumnGone(column) => write!(f, "{table}: {column} dropped"),
            What::Retyped(column, was, now) => write!(f, "{table}: {column} {was} → {now}"),
        }
    }
}

/// The changes, one thing at a time.
#[must_use]
pub fn shifts(changes: Vec<Change>) -> Vec<Shift> {
    changes
        .into_iter()
        .flat_map(|change| match change {
            Change::Added(table) => vec![Shift {
                table,
                what: What::TableAdded,
            }],
            Change::Dropped(table) => vec![Shift {
                table,
                what: What::TableGone,
            }],
            Change::Altered {
                table,
                added,
                dropped,
                retyped,
            } => added
                .into_iter()
                .map(What::ColumnAdded)
                .chain(dropped.into_iter().map(What::ColumnGone))
                .chain(
                    retyped
                        .into_iter()
                        .map(|(column, was, now)| What::Retyped(column, was, now)),
                )
                .map(|what| Shift {
                    // Each line keeps its own copy of the name.
                    table: table.clone(),
                    what,
                })
                .collect(),
        })
        .collect()
}

/// What several reads' changes come to, oldest first: a table made and
/// dropped again never changed, and a new table's columns are part of it.
#[must_use]
pub fn net(shifts: Vec<Shift>) -> Vec<Shift> {
    let mut left: Vec<Shift> = Vec::with_capacity(shifts.len());
    for shift in shifts {
        let same_table = |other: &Shift| other.table == shift.table;
        let same_column = |other: &Shift| same_table(other) && other.column() == shift.column();
        let is_new = left
            .iter()
            .any(|other| same_table(other) && other.what == What::TableAdded);
        let before = left.iter().position(same_column);
        match (&shift.what, before.and_then(|at| left.get(at))) {
            (What::TableGone, _) => {
                left.retain(|other| !same_table(other));
                if is_new {
                    continue;
                }
            }
            // It came back as it was, or was new and is gone again.
            (What::TableAdded | What::ColumnAdded(_) | What::ColumnGone(_), Some(_))
                if !matches!(
                    before.and_then(|at| left.get(at)).map(|o| &o.what),
                    Some(What::Retyped(..))
                ) =>
            {
                left.retain(|other| !same_column(other));
                continue;
            }
            (What::ColumnGone(_), Some(_)) => left.retain(|other| !same_column(other)),
            (What::Retyped(column, _, now), Some(other)) => {
                if let What::Retyped(_, first, _) = &other.what {
                    let merged = Shift {
                        table: shift.table.clone(),
                        what: What::Retyped(column.clone(), first.clone(), now.clone()),
                    };
                    let back = first == now;
                    left.retain(|other| !same_column(other));
                    if !back {
                        left.push(merged);
                    }
                }
                continue;
            }
            _ if is_new => continue,
            _ => {}
        }
        left.push(shift);
    }
    left
}

/// A change as the page tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    /// Every table of it is new.
    Schema {
        name: Box<str>,
        tables: Vec<Box<str>>,
    },
    Shift(Shift),
}

/// The changes in the order they are read: what is new, then what is
/// different, then what is gone. A schema whose tables are all new is
/// told once.
#[must_use]
pub fn told(shifts: &[Shift], now: &Catalog, home: &str) -> Vec<Told> {
    let is_new = |table: &Name| {
        shifts
            .iter()
            .any(|shift| shift.table == *table && shift.what == What::TableAdded)
    };
    let of = |schema: &str| -> Vec<&Name> {
        now.tables()
            .iter()
            .map(|table| &table.name)
            .filter(|name| *name.schema == *schema)
            .collect()
    };
    let mut new_schemas: Vec<&str> = Vec::new();
    for shift in shifts {
        let schema = &*shift.table.schema;
        // One new table in the home schema is a table, not a schema.
        let whole = shift.what == What::TableAdded
            && !new_schemas.contains(&schema)
            && schema != home
            && of(schema).into_iter().all(is_new);
        if whole {
            new_schemas.push(schema);
        }
    }
    let rank = |shift: &Shift| match shift.what {
        What::TableAdded => 0,
        What::ColumnAdded(_) => 1,
        What::Retyped(..) => 2,
        What::ColumnGone(_) => 3,
        What::TableGone => 4,
    };
    let mut rest: Vec<&Shift> = shifts
        .iter()
        .filter(|shift| !new_schemas.contains(&&*shift.table.schema))
        .collect();
    rest.sort_by(|a, b| (rank(a), &a.table).cmp(&(rank(b), &b.table)));
    new_schemas
        .iter()
        .map(|schema| Told::Schema {
            name: (*schema).into(),
            tables: of(schema).iter().map(|name| name.table.clone()).collect(),
        })
        .chain(rest.into_iter().cloned().map(Told::Shift))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shift(table: &str, what: What) -> Shift {
        Shift {
            table: Name::new("sales", table),
            what,
        }
    }

    #[test]
    fn what_was_undone_before_anyone_looked_is_not_told() {
        use What::{ColumnAdded, ColumnGone, Retyped, TableAdded, TableGone};
        // Made and dropped again; its columns go with it.
        assert_eq!(
            net(vec![
                shift("tmp", TableAdded),
                shift("tmp", ColumnAdded("a".into())),
                shift("tmp", TableGone),
            ]),
            []
        );
        // A new table's later columns are part of it.
        assert_eq!(
            net(vec![
                shift("cards", TableAdded),
                shift("cards", ColumnAdded("a".into())),
                shift("cards", ColumnGone("b".into())),
            ]),
            [shift("cards", TableAdded)]
        );
        // A column dropped and put back, and one added and dropped.
        assert_eq!(
            net(vec![
                shift("orders", ColumnGone("a".into())),
                shift("orders", ColumnAdded("b".into())),
                shift("orders", ColumnAdded("a".into())),
                shift("orders", ColumnGone("b".into())),
            ]),
            []
        );
        // Two new types in a row are one; back to the first is none.
        let typed =
            |was: &str, now: &str| shift("orders", Retyped("n".into(), was.into(), now.into()));
        assert_eq!(
            net(vec![typed("int", "bigint"), typed("bigint", "numeric")]),
            [typed("int", "numeric")]
        );
        assert_eq!(
            net(vec![typed("int", "bigint"), typed("bigint", "int")]),
            []
        );
        // Given another type, then dropped: only gone.
        assert_eq!(
            net(vec![
                typed("int", "bigint"),
                shift("orders", ColumnGone("n".into()))
            ]),
            [shift("orders", ColumnGone("n".into()))]
        );
        // A table's own changes don't outlive it.
        assert_eq!(
            net(vec![
                shift("orders", ColumnAdded("a".into())),
                shift("orders", TableGone)
            ]),
            [shift("orders", TableGone)]
        );
        // Dropped and made again: back.
        assert_eq!(
            net(vec![
                shift("orders", TableGone),
                shift("orders", TableAdded)
            ]),
            []
        );
    }

    #[test]
    fn a_schema_whose_tables_are_all_new_is_told_once() {
        let added = |schema: &str, name: &str| Shift {
            table: Name::new(schema, name),
            what: What::TableAdded,
        };
        let now = Catalog::new(vec![
            table("loyalty", "members", &[]),
            table("loyalty", "points", &[]),
            table("public", "one", &[]),
            table("sales", "cards", &[]),
            table("sales", "orders", &[]),
        ]);
        let gone = shift("orders", What::ColumnGone("sku".into()));
        let shifts = [
            gone.clone(),
            added("loyalty", "members"),
            added("loyalty", "points"),
            added("public", "one"),
            added("sales", "cards"),
        ];
        assert_eq!(
            told(&shifts, &now, "public"),
            [
                Told::Schema {
                    name: "loyalty".into(),
                    tables: vec!["members".into(), "points".into()],
                },
                Told::Shift(added("public", "one")),
                Told::Shift(added("sales", "cards")),
                Told::Shift(gone),
            ]
        );
    }

    fn table(schema: &str, name: &str, columns: &[(&str, &str)]) -> Table {
        Table::new(
            Name::new(schema, name),
            columns.iter().map(|(n, ty)| Column::new(n, ty)).collect(),
        )
    }

    #[test]
    fn nothing_changed_says_nothing() {
        let catalog = Catalog::new(vec![table("public", "orders", &[("id", "int")])]);
        assert_eq!(changes(&catalog, &catalog.clone()), []);
    }

    #[test]
    fn tables_added_dropped_and_columns_changed_read_as_a_person_would() {
        let before = Catalog::new(vec![
            table("billing", "refunds", &[("id", "int"), ("reason", "text")]),
            table("public", "old", &[]),
            table("public", "orders", &[("id", "int"), ("cents", "int")]),
        ]);
        let after = Catalog::new(vec![
            table(
                "billing",
                "refunds",
                &[("id", "int"), ("reason_code", "text")],
            ),
            table("public", "orders", &[("id", "int"), ("cents", "bigint")]),
            table("public", "shipments", &[("id", "int")]),
        ]);
        let found: Vec<String> = changes(&before, &after)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            found,
            [
                "billing.refunds: reason_code added, reason dropped",
                "Table public.old dropped",
                "public.orders: cents int → bigint",
                "Table public.shipments added",
            ]
        );
    }
}
