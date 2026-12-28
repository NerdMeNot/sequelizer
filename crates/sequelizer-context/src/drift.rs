//! A database's environments compared: which have a table and which don't,
//! and whose columns differ from the last environment's in the pipeline
//! (production, usually), from the catalogs last read on each. Only what is
//! there is said, never why: a table that one lacks may be on its way
//! there, or never meant to be. No IO.

use std::collections::BTreeMap;

use crate::{Catalog, Change, Name, changes};

/// Whether one environment has a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    /// It does, with the last environment's columns where that has it too.
    There,
    Missing,
    /// It does, with other columns than the last environment's.
    Altered(Change),
    /// Nothing was read there yet.
    Unknown,
}

/// One table that differs somewhere: a cell per environment, in the order
/// given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    pub table: Name,
    pub cells: Vec<Cell>,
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
            let (name, altered) = match change {
                Change::Added(name) | Change::Dropped(name) => (name, None),
                Change::Altered { ref table, .. } => (table.clone(), Some(change)),
            };
            let row = rows.entry(name).or_insert_with_key(|name| {
                let has = |catalog: Option<&Catalog>| match catalog {
                    None => Cell::Unknown,
                    Some(catalog) if catalog.get(name).is_some() => Cell::There,
                    Some(_) => Cell::Missing,
                };
                catalogs.iter().copied().map(has).collect()
            });
            if let (Some(slot), Some(change)) = (row.get_mut(at), altered) {
                *slot = Cell::Altered(change);
            }
        }
    }
    rows.into_iter()
        .map(|(table, cells)| Drift { table, cells })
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
    fn each_environment_says_whether_it_has_the_table() {
        use Cell::{Altered, Missing, There, Unknown};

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
        let dev = Catalog::new(vec![
            table("audit", &["id"]),
            table("orders", &["id", "total"]),
            table("scratch", &["id"]),
            table("users", &["id"]),
        ]);
        let rows = drift(&[None, Some(&dev), Some(&staging), Some(&production)]);
        let names: Vec<&str> = rows.iter().map(|r| &*r.table.table).collect();
        assert_eq!(names, ["audit", "orders", "refunds", "scratch"]);
        let cells = |at: usize| &rows[at].cells[..];
        assert_eq!(cells(0), [Unknown, There, Missing, There]);
        assert_eq!(cells(2), [Unknown, Missing, There, Missing]);
        // On the first alone: the one between lacks it as the last does.
        assert_eq!(cells(3), [Unknown, There, Missing, Missing]);

        let [Unknown, There, Altered(change), There] = cells(1) else {
            panic!("{:?}", cells(1));
        };
        assert!(change.to_string().contains("currency added"));
    }

    #[test]
    fn nothing_read_or_all_alike_is_no_drift() {
        assert_eq!(drift(&[None, None]), []);
        let one = Catalog::new(vec![table("orders", &["id"])]);
        assert_eq!(drift(&[Some(&one), Some(&one)]), []);
    }
}
