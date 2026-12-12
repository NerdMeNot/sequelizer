//! A database's environments compared: where each table differs from the
//! last environment in the pipeline (production, usually), from the
//! catalogs last read on each. A table an earlier environment has, or has
//! with other columns, is a change on its way; one only the last has is
//! a change made there alone. No IO.

use std::collections::BTreeMap;

use crate::{Catalog, Change, Name, changes};

/// How one environment has a table, against the last environment's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    /// The same columns.
    Same,
    /// Not there.
    Missing,
    /// There, and not on the last environment.
    Added,
    /// There, with other columns: how they differ from the last's.
    Altered(Change),
    /// Nothing was read there yet.
    Unknown,
}

/// What a table's row says, as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// An earlier environment has it, or has it changed: not on the last
    /// one yet.
    OnItsWay,
    /// Only the last environment has it as it is: an earlier one lacks it.
    OnlyOnLast,
}

/// One table that differs somewhere: a cell per environment, in the order
/// given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    pub table: Name,
    pub cells: Vec<Cell>,
    pub standing: Standing,
}

/// The tables that differ across `catalogs` (one per environment, in
/// pipeline order; `None` where none was read), each against the last
/// one read. Tables the same everywhere read are left out.
#[must_use]
pub fn drift(catalogs: &[Option<&Catalog>]) -> Vec<Drift> {
    let Some(last) = catalogs.iter().rposition(Option::is_some) else {
        return Vec::new();
    };
    let Some(Some(reference)) = catalogs.get(last) else {
        return Vec::new();
    };
    let mut rows: BTreeMap<Name, Vec<Cell>> = BTreeMap::new();
    for (at, catalog) in catalogs.iter().enumerate() {
        let Some(catalog) = catalog else { continue };
        if at == last {
            continue;
        }
        for change in changes(reference, catalog) {
            let (name, cell) = match change {
                Change::Added(name) => (name, Cell::Added),
                Change::Dropped(name) => (name, Cell::Missing),
                Change::Altered { ref table, .. } => (table.clone(), Cell::Altered(change)),
            };
            let row = rows.entry(name).or_insert_with(|| {
                catalogs
                    .iter()
                    .map(|c| {
                        if c.is_some() {
                            Cell::Same
                        } else {
                            Cell::Unknown
                        }
                    })
                    .collect()
            });
            if let Some(slot) = row.get_mut(at) {
                *slot = cell;
            }
        }
    }
    rows.into_iter()
        .map(|(table, mut cells)| {
            let on_last = reference.get(&table).is_some();
            if !on_last && let Some(slot) = cells.get_mut(last) {
                *slot = Cell::Missing;
            }
            let standing = if cells
                .iter()
                .any(|c| matches!(c, Cell::Added | Cell::Altered(_)))
            {
                Standing::OnItsWay
            } else {
                Standing::OnlyOnLast
            };
            Drift {
                table,
                cells,
                standing,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Table};

    fn table(name: &str, columns: &[&str]) -> Table {
        Table::new(
            Name::new("public", name),
            columns.iter().map(|c| Column::new(c, "text")).collect(),
        )
    }

    #[test]
    fn earlier_changes_are_on_their_way_and_ones_only_on_the_last_say_so() {
        let staging = Catalog::new(vec![
            table("orders", &["id", "total", "currency"]),
            table("refunds", &["id"]),
            table("users", &["id"]),
        ]);
        let production = Catalog::new(vec![
            table("audit", &["id"]),
            table("orders", &["id", "total"]),
            table("users", &["id"]),
        ]);
        let rows = drift(&[None, Some(&staging), Some(&production)]);
        let names: Vec<&str> = rows.iter().map(|r| &*r.table.table).collect();
        assert_eq!(names, ["audit", "orders", "refunds"]);

        assert_eq!(rows[0].standing, Standing::OnlyOnLast);
        assert_eq!(rows[0].cells, [Cell::Unknown, Cell::Missing, Cell::Same]);

        assert_eq!(rows[1].standing, Standing::OnItsWay);
        assert!(
            matches!(&rows[1].cells[1], Cell::Altered(change) if change.to_string().contains("currency added"))
        );

        assert_eq!(rows[2].standing, Standing::OnItsWay);
        assert_eq!(rows[2].cells, [Cell::Unknown, Cell::Added, Cell::Missing]);
    }

    #[test]
    fn nothing_read_or_all_alike_is_no_drift() {
        assert_eq!(drift(&[None, None]), []);
        let one = Catalog::new(vec![table("orders", &["id"])]);
        assert_eq!(drift(&[Some(&one), Some(&one)]), []);
    }
}
