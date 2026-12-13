//! A database's areas: the tables that belong together, as a person
//! would point at them ("Orders", "Billing"). Worked out from the catalog
//! alone, the same way every time, so an area keeps its tables.
//!
//! Each schema but the largest is one area, named after it. The largest
//! is split around its hubs: tables that at least two of its others
//! point at by foreign key ("orders", "customers", "products"). A table
//! goes with the hub its name begins with ("`order_items`" with "orders"),
//! else the hub it points at that the fewest others do, else to Other.
//! An area of one table goes to Other too. A schema left out of answers
//! is one area, marked so.

use std::collections::BTreeMap;

use crate::{Catalog, Name, Table};

/// A schema split around its hubs only when it has more tables than this.
const SPLIT_FROM: usize = 8;

/// Tables that belong together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub name: Box<str>,
    /// In the order shown: the hub first, then by name.
    pub tables: Vec<Name>,
    /// Its schema is left out of answers.
    pub left_out: bool,
}

/// A name as a heading: `order_items` is "Order items".
#[must_use]
pub fn title(name: &str) -> String {
    let spaced = name.replace('_', " ");
    let mut chars = spaced.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The catalog's areas, the largest schema's first (by its hubs), then
/// the other schemas by name, then Other, then those left out.
#[must_use]
pub fn areas(catalog: &Catalog, left_out: &[&str]) -> Vec<Area> {
    let mut by_schema: BTreeMap<&str, Vec<&Table>> = BTreeMap::new();
    for table in catalog.tables() {
        by_schema.entry(&table.name.schema).or_default().push(table);
    }
    let largest = by_schema
        .iter()
        .filter(|(schema, _)| !left_out.contains(schema))
        .max_by_key(|(schema, tables)| (tables.len(), std::cmp::Reverse(**schema)))
        .map(|(schema, _)| *schema);
    let mut main = Vec::new();
    let mut others = Vec::new();
    let mut aside = Vec::new();
    let mut other: Vec<Name> = Vec::new();
    for (schema, tables) in &by_schema {
        let names = || tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        if left_out.contains(schema) {
            aside.push(Area {
                name: title(schema).into(),
                tables: names(),
                left_out: true,
            });
        } else if Some(*schema) == largest && tables.len() > SPLIT_FROM {
            let (split, rest) = around_hubs(tables);
            main = split;
            other.extend(rest);
        } else {
            others.push(Area {
                name: title(schema).into(),
                tables: names(),
                left_out: false,
            });
        }
    }
    let other_area = (!other.is_empty()).then(|| Area {
        name: "Other".into(),
        tables: other,
        left_out: false,
    });
    main.into_iter()
        .chain(others)
        .chain(other_area)
        .chain(aside)
        .collect()
}

/// One schema's tables around its hubs, and those that belong to none.
fn around_hubs(tables: &[&Table]) -> (Vec<Area>, Vec<Name>) {
    let here = |name: &Name| tables.iter().any(|t| t.name == *name);
    // How many of the schema's other tables point at each.
    let mut pointed: BTreeMap<&Name, usize> = BTreeMap::new();
    for table in tables {
        let mut targets: Vec<&Name> = table
            .references
            .iter()
            .map(|r| &r.target)
            .filter(|target| **target != table.name && here(target))
            .collect();
        targets.sort();
        targets.dedup();
        for target in targets {
            *pointed.entry(target).or_default() += 1;
        }
    }
    let hubs: Vec<&Name> = {
        let mut hubs: Vec<(&Name, usize)> = pointed.into_iter().filter(|(_, n)| *n >= 2).collect();
        hubs.sort_by(|(a, n), (b, m)| m.cmp(n).then_with(|| a.cmp(b)));
        hubs.into_iter().map(|(name, _)| name).collect()
    };
    let in_degree = |name: &Name| {
        tables
            .iter()
            .filter(|t| t.name != *name && t.references.iter().any(|r| r.target == *name))
            .count()
    };
    let mut members: Vec<Vec<Name>> = vec![Vec::new(); hubs.len()];
    let mut rest = Vec::new();
    for table in tables {
        if hubs.contains(&&table.name) {
            continue;
        }
        let by_name = hubs
            .iter()
            .position(|hub| table.name.table.starts_with(stem(&hub.table)));
        let by_key = || {
            hubs.iter()
                .enumerate()
                .filter(|(_, hub)| table.references.iter().any(|r| r.target == ***hub))
                .min_by_key(|(_, hub)| in_degree(hub))
                .map(|(at, _)| at)
        };
        match by_name.or_else(by_key).and_then(|at| members.get_mut(at)) {
            Some(list) => list.push(table.name.clone()),
            None => rest.push(table.name.clone()),
        }
    }
    let mut areas = Vec::new();
    for (hub, list) in hubs.into_iter().zip(members) {
        if list.is_empty() {
            rest.push(hub.clone());
            continue;
        }
        let mut list = list;
        list.sort();
        areas.push(Area {
            name: title(&hub.table).into(),
            tables: std::iter::once(hub.clone()).chain(list).collect(),
            left_out: false,
        });
    }
    rest.sort();
    (areas, rest)
}

/// A table's name without a plural's `s`, for "orders" to claim
/// "`order_items`".
fn stem(name: &str) -> &str {
    name.strip_suffix("ies")
        .or_else(|| name.strip_suffix('s'))
        .unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Reference};

    fn table(schema: &str, name: &str, to: &[&str]) -> Table {
        Table::new(Name::new(schema, name), vec![Column::new("id", "bigint")]).with_references(
            to.iter()
                .map(|t| Reference::new(&["x"], Name::new(schema, t), &["id"]))
                .collect(),
        )
    }

    #[test]
    fn the_largest_schema_splits_around_its_hubs_and_others_are_one_area_each() {
        let catalog = Catalog::new(vec![
            table("public", "customers", &[]),
            table("public", "addresses", &["customers"]),
            table("public", "orders", &["customers"]),
            table("public", "order_items", &["orders", "products"]),
            table("public", "shipments", &["orders"]),
            table("public", "returns", &["orders"]),
            table("public", "products", &[]),
            table("public", "product_prices", &["products"]),
            table("public", "inventory", &["products"]),
            table("public", "feature_flags", &[]),
            table("billing", "invoices", &[]),
            table("billing", "payments", &["invoices"]),
            table("audit", "log", &[]),
        ]);
        let areas = areas(&catalog, &["audit"]);
        let shown: Vec<(String, Vec<String>, bool)> = areas
            .iter()
            .map(|a| {
                (
                    a.name.to_string(),
                    a.tables.iter().map(|t| t.table.to_string()).collect(),
                    a.left_out,
                )
            })
            .collect();
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            shown,
            vec![
                (
                    "Orders".into(),
                    s(&["orders", "order_items", "returns", "shipments"]),
                    false
                ),
                (
                    "Products".into(),
                    s(&["products", "inventory", "product_prices"]),
                    false
                ),
                ("Customers".into(), s(&["customers", "addresses"]), false),
                ("Billing".into(), s(&["invoices", "payments"]), false),
                ("Other".into(), s(&["feature_flags"]), false),
                ("Audit".into(), s(&["log"]), true),
            ]
        );
        assert_eq!(title("order_items"), "Order items");
    }
}
