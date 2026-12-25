//! A word nothing here is named by, given a meaning to propose: "sales"
//! where the money is `orders.total`, "customers" where the people are
//! `public.clients`. Proposals come from the catalog alone, ranked, never
//! from data: the first is assumed and shown as an assumption the person
//! can change; the rest are offered beside it.

use super::reading::{Ground, Meaning, Part, Role, Source};
use super::text::words;
use crate::facts::{Line, Term, holds_number};
use crate::{Column, Table};

/// Words people use for money taken.
const MONEY: &[&str] = &[
    "sale", "revenue", "turnover", "income", "gmv", "taking", "earning", "spend", "spending",
    "sold", "billing", "booking", "money", "gross", "value",
];

/// Words in a column's name that say it holds money, most telling first.
const MONEY_COLUMNS: &[&str] = &[
    "revenue", "sale", "total", "amount", "gross", "net", "subtotal", "price", "paid", "value",
    "cent", "charge", "fee", "cost",
];

/// Words in a table's name that say money is taken there.
const MONEY_TABLES: &[&str] = &[
    "order",
    "invoice",
    "payment",
    "sale",
    "transaction",
    "purchase",
    "booking",
    "charge",
    "receipt",
    "line",
    "item",
];

/// Words for the people who buy.
const PEOPLE: &[&str] = &[
    "customer", "buyer", "user", "client", "shopper", "account", "member", "people", "person",
];

/// Words in a table's name that say it holds those people.
const PEOPLE_TABLES: &[&str] = &[
    "customer", "user", "client", "account", "member", "person", "shopper", "buyer",
];

/// The most proposals offered for one part.
const PROPOSED: usize = 4;

/// Meanings to propose for `words_said`, best first; empty when nothing
/// here fits the kind of word it is.
#[must_use]
pub fn propose(role: Role, words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    let said = words(words_said);
    let says = |list: &[&str]| said.iter().any(|w| list.contains(&w.as_str()));
    match role {
        Role::Measure if says(MONEY) => money(words_said, ground),
        Role::Measure | Role::By if says(PEOPLE) => people(words_said, ground),
        _ => Vec::new(),
    }
}

/// Number columns that hold money, in the tables where money is taken
/// first, each to be added up.
fn money(words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    let mut found: Vec<(usize, &Table, &Column)> = ground
        .catalog
        .tables()
        .iter()
        .flat_map(|table| table.columns.iter().map(move |column| (table, column)))
        .filter(|(table, column)| {
            holds_number(&column.type_name) && !avoided(ground, table, column)
        })
        .filter_map(|(table, column)| {
            let rank = money_rank(ground, table, column)?;
            Some((rank, table, column))
        })
        .collect();
    found.sort_by_key(|(rank, table, column)| (*rank, table.name.table.len(), column.name.len()));
    found
        .into_iter()
        .take(PROPOSED)
        .map(|(_, table, column)| Meaning {
            chip: format!("{words_said} → {}.{}", table.name.table, column.name).into(),
            tip: format!(
                "Nothing here is called “{words_said}”: taken as {}.{} added up. Press to change it.",
                table.name, column.name
            )
            .into(),
            source: Source::Column {
                table: table.name.clone(),
                column: column.name.clone(),
            },
        })
        .collect()
}

/// How telling a column is of money, lower first; `None` when it isn't
/// money at all. A currency in its facts beats its name.
fn money_rank(ground: &Ground<'_>, table: &Table, column: &Column) -> Option<usize> {
    let name = words(&column.name.replace('_', " "));
    if name.iter().any(|w| w == "id") || column.name.ends_with("_id") {
        return None;
    }
    let currency = ground
        .facts
        .iter()
        .find(|(n, _)| *n == table.name)
        .and_then(|(_, facts)| facts.column(&column.name))
        .is_some_and(|c| c.currency.is_some());
    let by_name = MONEY_COLUMNS
        .iter()
        .position(|word| name.iter().any(|w| w == word));
    let place = match (currency, by_name) {
        (true, at) => at.unwrap_or(0),
        (false, Some(at)) => at,
        (false, None) => return None,
    };
    let table_words = words(&table.name.table.replace('_', " "));
    let where_money = MONEY_TABLES
        .iter()
        .any(|word| table_words.iter().any(|w| w == word));
    Some(place + if where_money { 0 } else { MONEY_COLUMNS.len() })
}

/// Tables that hold the people who buy, to count.
fn people(words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    ground
        .catalog
        .tables()
        .iter()
        .filter(|table| {
            let name = words(&table.name.table.replace('_', " "));
            PEOPLE_TABLES
                .iter()
                .any(|word| name.iter().any(|w| w == word))
        })
        .take(PROPOSED)
        .map(|table| Meaning {
            chip: format!("{words_said} → {}", table.name.table).into(),
            tip: format!(
                "Nothing here is called “{words_said}”: taken as the rows of {}. Press to change it.",
                table.name
            )
            .into(),
            source: Source::Table(table.name.clone()),
        })
        .collect()
}

/// A measure the person confirmed, as the team's term, so the next
/// question that says it is read the same way: a column added up. `None`
/// for anything else (a value is never written into a term: terms go to
/// the model) or words too long for a term's name.
#[must_use]
pub fn as_term(part: &Part, meaning: &Meaning) -> Option<Term> {
    let Source::Column { table, column } = &meaning.source else {
        return None;
    };
    if part.role != Role::Measure {
        return None;
    }
    let words = part.words.trim();
    let mut chars = words.chars();
    let name: String = chars.next()?.to_uppercase().chain(chars).collect();
    Some(Term {
        name: Line::new(&name).ok()?,
        also: Vec::new(),
        sql: format!("SUM({table}.{column})").into(),
        means: Line::new(&format!("{table}.{column} added up; picked in a question.")).ok()?,
    })
}

/// A value as the model wrote it, without quotes; `None` when it isn't a
/// plain short value.
pub(super) fn plain(value: &str) -> Option<Box<str>> {
    let value = value.trim().trim_matches(['\'', '"', '`']).trim();
    let fine = !value.is_empty()
        && value.chars().count() <= 80
        && !value.contains(['\n', ';'])
        && !value.to_ascii_lowercase().contains("select ");
    fine.then(|| value.into())
}

/// `schema.table.column` (or `table.column`) in the catalog, when it may
/// be read.
pub(super) fn found<'g>(target: &str, ground: &Ground<'g>) -> Option<(&'g Table, &'g Column)> {
    let pieces: Vec<&str> = target
        .trim_matches(['`', '"'])
        .split('.')
        .map(|p| p.trim().trim_matches('"'))
        .collect();
    let (schema, table, column) = match pieces.as_slice() {
        [schema, table, column] => (Some(*schema), *table, *column),
        [table, column] => (None, *table, *column),
        _ => return None,
    };
    let table = called(schema, table, ground)?;
    let column = table
        .columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(column))?;
    (!avoided(ground, table, column)).then_some((table, column))
}

/// The table or view `target` names, with or without its schema.
#[must_use]
pub fn table_called<'g>(target: &str, ground: &Ground<'g>) -> Option<&'g Table> {
    let target = target
        .trim_start_matches("rows of ")
        .trim_matches(['`', '"', ' ']);
    match target.rsplit_once('.') {
        Some((schema, table)) => called(Some(schema.trim_matches('"')), table, ground),
        None => called(None, target, ground),
    }
}

fn called<'g>(schema: Option<&str>, table: &str, ground: &Ground<'g>) -> Option<&'g Table> {
    ground.catalog.readable().find(|t| {
        t.name.table.eq_ignore_ascii_case(table.trim_matches('"'))
            && schema.is_none_or(|s| t.name.schema.eq_ignore_ascii_case(s))
    })
}

fn avoided(ground: &Ground<'_>, table: &Table, column: &Column) -> bool {
    ground
        .facts
        .iter()
        .find(|(n, _)| *n == table.name)
        .and_then(|(_, facts)| facts.column(&column.name))
        .is_some_and(|c| c.avoid || c.personal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Day;
    use crate::ask::reading::Outcome;
    use crate::ask::values::{How, Values};
    use crate::facts::{ColumnFacts, Facts};
    use crate::{Catalog, Column, Name};

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "bigint"),
                    Column::new("total", "numeric"),
                ],
            ),
            Table::new(
                Name::new("public", "customers"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("country", "text"),
                    Column::new("email", "text"),
                ],
            ),
        ])
    }

    #[test]
    fn a_confirmed_measure_becomes_a_term_and_a_value_never_does() {
        let sales = Part {
            role: Role::Measure,
            words: "sales".into(),
            outcome: Outcome::Missing,
        };
        let column = Meaning {
            chip: "sales → orders.total".into(),
            tip: "".into(),
            source: Source::Column {
                table: Name::new("public", "orders"),
                column: "total".into(),
            },
        };
        let term = as_term(&sales, &column).unwrap();
        assert_eq!(
            (term.name.as_str(), &*term.sql),
            ("Sales", "SUM(public.orders.total)")
        );
        let value = Meaning {
            chip: "German → country = DE".into(),
            tip: "".into(),
            source: Source::Value {
                table: Name::new("public", "customers"),
                column: "country".into(),
                value: "DE".into(),
                how: How::Proposed,
            },
        };
        assert_eq!(as_term(&sales, &value), None);
    }

    /// What the model names is taken only where it is here, and may be read.
    #[test]
    fn only_what_the_catalog_has_is_found() {
        let (catalog, values) = (catalog(), Values::default());
        let facts = [(
            Name::new("public", "customers"),
            Facts {
                columns: vec![ColumnFacts {
                    personal: true,
                    name: "email".into(),
                    ..ColumnFacts::default()
                }],
                ..Facts::default()
            },
        )];
        let ground = Ground {
            catalog: &catalog,
            facts: &facts,
            about: None,
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let at = |target| found(target, &ground).map(|(_, column)| &*column.name);
        assert_eq!(at("public.customers.country"), Some("country"));
        assert_eq!(at("customers.country"), Some("country"));
        assert_eq!(at("public.customers.nation"), None);
        assert_eq!(at("public.customers.email"), None, "personal");
        assert!(table_called("public.orders", &ground).is_some());
        assert!(table_called("rows of orders", &ground).is_some());
        assert!(table_called("sales.orders", &ground).is_none());
        assert_eq!(plain(" 'DE' ").as_deref(), Some("DE"));
        assert_eq!(plain("Germany; DROP TABLE x"), None);
    }
}
