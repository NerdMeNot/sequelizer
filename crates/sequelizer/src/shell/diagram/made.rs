//! A schema's diagram, made from what the window holds of it: its tables
//! as the catalog was read last, their keys, and the joins people know of
//! where the database keeps no key.

use std::collections::BTreeMap;

use sequelizer_context::{Name, Table};
use sequelizer_engine::diagram::{Diagram, Entity, Field, Key};
use sequelizer_engine::short_type;

use crate::shell::meaning::Meaning;

/// A key between two tables, by its columns on each side.
struct Joined<'a> {
    from: &'a Name,
    columns: Vec<&'a str>,
    to: &'a Name,
    targets: Vec<&'a str>,
    declared: bool,
}

pub(super) fn of(meaning: &Meaning, schema: &str) -> Diagram {
    let inside = meaning.tables_of(schema);
    let mut joined: Vec<Joined<'_>> = inside
        .iter()
        .flat_map(|table| table.references.iter().map(move |key| (table, key)))
        .map(|(table, key)| Joined {
            from: &table.name,
            columns: key.columns.iter().map(|c| &**c).collect(),
            to: &key.target,
            targets: key.target_columns.iter().map(|c| &**c).collect(),
            declared: true,
        })
        .collect();
    for table in &inside {
        let said = meaning.facts_of(&table.name);
        for join in said.into_iter().flat_map(|facts| &facts.joins) {
            let known = joined.iter().any(|key| {
                *key.from == table.name && *key.to == join.to && key.columns == [&*join.column]
            });
            if !known {
                joined.push(Joined {
                    from: &table.name,
                    columns: vec![&join.column],
                    to: &join.to,
                    targets: vec![&join.to_column],
                    declared: false,
                });
            }
        }
    }
    // Those in other schemas that something here points to.
    let mut tables = inside;
    for key in &joined {
        if !tables.iter().any(|table| table.name == *key.to)
            && let Some(outside) = meaning.table(key.to)
        {
            tables.push(outside);
        }
    }
    drawn(&tables, &joined, schema)
}

fn drawn(tables: &[&Table], joined: &[Joined<'_>], schema: &str) -> Diagram {
    let places: BTreeMap<&Name, usize> = tables
        .iter()
        .enumerate()
        .map(|(at, table)| (&table.name, at))
        .collect();
    let mut entities: Vec<Entity> = tables.iter().map(|table| entity(table, schema)).collect();
    for key in joined {
        for (name, columns, holds) in [
            (key.from, &key.columns, true),
            (key.to, &key.targets, false),
        ] {
            let entity = places.get(name).and_then(|at| entities.get_mut(*at));
            for field in entity.into_iter().flat_map(|entity| &mut entity.fields) {
                if columns.contains(&&*field.name) {
                    field.holds |= holds;
                    field.pointed |= !holds;
                }
            }
        }
    }
    // One outside is here for what points to it alone.
    for entity in entities.iter_mut().filter(|entity| entity.outside) {
        entity.fields.retain(|field| field.pointed);
    }
    let column = |table: usize, name: Option<&&str>| {
        let fields = &entities.get(table)?.fields;
        fields.iter().position(|field| Some(&&*field.name) == name)
    };
    let keys = joined
        .iter()
        .filter_map(|key| {
            let (from, to) = (*places.get(key.from)?, *places.get(key.to)?);
            Some(Key {
                from,
                to,
                column: column(from, key.columns.first()),
                target: column(to, key.targets.first()),
                said: key.columns.join(", ").into(),
                declared: key.declared,
            })
        })
        .collect();
    Diagram { entities, keys }
}

/// A table as its card says it: the diagram's own copy, as the catalog may
/// be read again under it.
fn entity(table: &Table, schema: &str) -> Entity {
    let outside = *table.name.schema != *schema;
    Entity {
        schema: table.name.schema.clone(),
        name: table.name.table.clone(),
        called: if outside {
            table.name.to_string().into()
        } else {
            table.name.table.clone()
        },
        rows: table.row_estimate,
        fields: table
            .columns
            .iter()
            .map(|column| Field {
                name: column.name.clone(),
                type_name: short_type(&column.type_name).into(),
                ..Field::default()
            })
            .collect(),
        outside,
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_context::Column;

    use super::*;

    #[test]
    fn a_table_elsewhere_shows_only_what_is_pointed_to() {
        let table = |schema, name, columns: &[&str]| {
            let columns = columns
                .iter()
                .map(|c| Column::new(c, "character varying(9)"));
            Table::new(Name::new(schema, name), columns.collect())
        };
        let orders = table("sales", "orders", &["id", "customer_id", "code"]);
        let customers = table("crm", "customers", &["id", "name"]);
        let joined = [
            Joined {
                from: &orders.name,
                columns: vec!["customer_id"],
                to: &customers.name,
                targets: vec!["id"],
                declared: true,
            },
            // Of a table that is gone: no line leads nowhere.
            Joined {
                from: &orders.name,
                columns: vec!["code"],
                to: &Name::new("crm", "codes"),
                targets: vec!["code"],
                declared: false,
            },
        ];
        let made = drawn(&[&orders, &customers], &joined, "sales");
        let called: Vec<&str> = made.entities.iter().map(|e| &*e.called).collect();
        assert_eq!(called, ["orders", "crm.customers"]);
        let fields = |at: usize| -> Vec<&str> {
            made.entities[at].fields.iter().map(|f| &*f.name).collect()
        };
        assert_eq!(fields(0), ["id", "customer_id", "code"]);
        assert_eq!(fields(1), ["id"]);
        assert_eq!(&*made.entities[0].fields[0].type_name, "varchar(9)");
        assert_eq!(made.keys.len(), 1);
        assert_eq!(
            (made.keys[0].column, made.keys[0].target),
            (Some(1), Some(0))
        );
    }
}
