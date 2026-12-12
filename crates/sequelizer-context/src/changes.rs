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

#[cfg(test)]
mod tests {
    use super::*;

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
