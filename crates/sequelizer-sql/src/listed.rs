//! What a filter can be set to: every value its column holds, by the names
//! people know them by where the column points at things with names, and how
//! many rows each has with the other filters as they are.

use sequelizer_context::{Catalog, Column, Name, Table};

use crate::dialect::rules;
use crate::{Dialect, quote_name_in};

/// Columns that say what a row is called.
pub(crate) const NAMES: &[&str] = &["name", "title", "label"];

/// The things a key's values are: their table, its key and what each is
/// called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Things<'c> {
    pub table: &'c Name,
    pub key: &'c str,
    pub called: &'c str,
}

/// The column that says what a row of `table` is called.
#[must_use]
pub fn called_by(table: &Table) -> Option<&Column> {
    NAMES.iter().find_map(|name| {
        let mut columns = table.columns.iter();
        columns.find(|column| column.name.eq_ignore_ascii_case(name))
    })
}

/// What `column` of `table` names: what it points at, or, where others
/// point at it, the table's own rows. `None` where they have no names.
#[must_use]
pub fn things<'c>(catalog: &'c Catalog, table: &'c Table, column: &str) -> Option<Things<'c>> {
    let pointed = table.references.iter().find_map(|reference| {
        match (&*reference.columns, &*reference.target_columns) {
            ([here], [there]) if **here == *column => {
                Some((catalog.get(&reference.target)?, &**there))
            }
            _ => None,
        }
    });
    let own = || {
        let known = table.columns.iter().find(|known| *known.name == *column)?;
        let mut all = catalog.tables().iter().flat_map(|table| &table.references);
        all.any(|r| {
            r.target == table.name && matches!(&*r.target_columns, [key] if **key == *column)
        })
        .then_some((table, &*known.name))
    };
    let (table, key) = pointed.or_else(own)?;
    let called = called_by(table).filter(|called| *called.name != *key)?;
    Some(Things {
        table: &table.name,
        key,
        called: &called.name,
    })
}

/// Each value of `column` in `table`, and how many rows have it: what the
/// other filters are then held on.
#[must_use]
pub fn counted(dialect: Dialect, table: &Name, column: &str) -> String {
    let column = quote_name_in(dialect, column);
    format!(
        "SELECT {column} AS value, count(*) AS n FROM {} WHERE {column} IS NOT NULL GROUP BY 1",
        path(dialect, table)
    )
}

/// The values to pick from: three columns, the value, what it is called
/// (empty where it has no name) and its rows, those with the most first.
/// `counted` is [`counted`]'s, narrowed; without it nothing is counted.
/// Where neither says what there is, there is nothing to list.
#[must_use]
pub fn listed(
    dialect: Dialect,
    (table, column): (&Name, &str),
    things: Option<Things<'_>>,
    (counted, narrowed): (Option<&str>, bool),
    typed: &str,
    most: u32,
) -> Option<String> {
    let rules = rules(dialect);
    let holds = |column: &str| {
        (!typed.is_empty()).then(|| (rules.writes.contains)(column, &(rules.writes.text)(typed)))
    };
    let from = match (things, counted) {
        (Some(things), counted) => {
            let key = quote_name_in(dialect, things.key);
            // Held to other filters, one that has rows without them stays.
            let there = (counted.is_some() && narrowed).then(|| {
                format!(
                    " WHERE {key} IN (SELECT {} FROM {})",
                    quote_name_in(dialect, column),
                    path(dialect, table)
                )
            });
            format!(
                "SELECT {key} AS value, {} AS called FROM {}{}",
                quote_name_in(dialect, things.called),
                path(dialect, things.table),
                there.unwrap_or_default()
            )
        }
        (None, Some(_)) if narrowed => {
            let column = quote_name_in(dialect, column);
            format!(
                "SELECT DISTINCT {column} AS value, '' AS called FROM {} WHERE {column} IS NOT NULL",
                path(dialect, table)
            )
        }
        // Counting every row says every value there is.
        (None, Some(counted)) => {
            let kept = holds("c.value").map_or_default(|holds| format!(" WHERE {holds}"));
            return Some(format!(
                "SELECT c.value, '' AS called, c.n FROM ({counted}) c{kept} \
                 ORDER BY 3 DESC, 1 LIMIT {most}"
            ));
        }
        (None, None) => return None,
    };
    let (n, join) = counted.map_or(("0", String::new()), |counted| {
        // One no row ever has isn't worth offering.
        let kind = if narrowed { "LEFT JOIN" } else { "JOIN" };
        let join = format!(" {kind} ({counted}) c ON c.value = v.value");
        ("coalesce(c.n, 0)", join)
    });
    let kept = holds("v.called")
        .zip(holds("v.value"))
        .map_or_default(|(called, value)| format!(" WHERE {called} OR {value}"));
    Some(format!(
        "SELECT v.value, v.called, {n} AS n FROM ({from}) v{join}{kept} \
         ORDER BY 3 DESC, 2, 1 LIMIT {most}"
    ))
}

fn path(dialect: Dialect, table: &Name) -> String {
    format!(
        "{}.{}",
        quote_name_in(dialect, &table.schema),
        quote_name_in(dialect, &table.table)
    )
}

#[cfg(test)]
mod tests {
    use sequelizer_context::Reference;

    use super::*;

    const PG: Dialect = Dialect::Postgres;

    fn catalog() -> Catalog {
        let airlines = Table::new(
            Name::new("public", "airlines"),
            vec![Column::new("carrier", "text"), Column::new("name", "text")],
        );
        let flights = Table::new(
            Name::new("public", "flights"),
            vec![
                Column::new("carrier", "text"),
                Column::new("origin", "text"),
            ],
        )
        .with_references(vec![Reference::new(
            &["carrier"],
            Name::new("public", "airlines"),
            &["carrier"],
        )]);
        Catalog::new(vec![airlines, flights])
    }

    #[test]
    fn a_key_is_listed_by_what_it_names() {
        let catalog = catalog();
        let flights = catalog.get(&Name::new("public", "flights")).unwrap();
        let found = things(&catalog, flights, "carrier").unwrap();
        assert_eq!((found.key, found.called), ("carrier", "name"));
        assert_eq!(things(&catalog, flights, "origin"), None);
        let airlines = catalog.get(&Name::new("public", "airlines")).unwrap();
        assert_eq!(things(&catalog, airlines, "carrier"), Some(found));

        let counted = counted(PG, &flights.name, "carrier");
        let place = (&flights.name, "carrier");
        let sql = listed(PG, place, Some(found), (Some(&counted), false), "", 9).unwrap();
        assert!(sql.starts_with("SELECT v.value, v.called, coalesce(c.n, 0) AS n FROM (SELECT carrier AS value, name AS called FROM public.airlines) v JOIN"), "{sql}");
        let sql = listed(PG, place, Some(found), (Some(&counted), true), "", 9).unwrap();
        assert!(
            sql.contains("WHERE carrier IN (SELECT carrier FROM public.flights)) v LEFT JOIN"),
            "{sql}"
        );
        // Too many rows to count: the names alone, those that hold what is
        // typed, its quote no way out.
        let sql = listed(PG, place, Some(found), (None, false), "o'h", 9).unwrap();
        assert!(!sql.contains("count("), "{sql}");
        assert!(
            sql.contains("lower('o''h')") && sql.contains(" OR "),
            "{sql}"
        );
    }

    #[test]
    fn a_plain_column_is_listed_by_its_rows() {
        let name = Name::new("public", "flights");
        let counted = counted(PG, &name, "origin");
        let place = (&name, "origin");
        let all = listed(PG, place, None, (Some(&counted), false), "", 9).unwrap();
        assert!(!all.contains("JOIN"), "read once: {all}");
        // Held to other filters, a value they leave out is still there.
        let some = listed(PG, place, None, (Some(&counted), true), "", 9).unwrap();
        assert!(some.contains("SELECT DISTINCT origin"), "{some}");
        assert_eq!(listed(PG, place, None, (None, false), "", 9), None);
    }
}
