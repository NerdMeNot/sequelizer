//! A word nothing here is named by, given a meaning to propose: "sales"
//! where the money is `orders.total`, "customers" where the people are
//! `public.clients`. Proposals come from the catalog alone, ranked, never
//! from data: the first is assumed and shown as an assumption the person
//! can change; the rest are offered beside it.

use std::fmt::Write as _;

use super::reading::{Ground, Meaning, Part, Role, Source};
use super::text::words;
use super::values::How;
use crate::facts::{Line, Term, holds_number};
use crate::{Budget, Column, Name, Table, select};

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

/// What the model is told when words match nothing here and the
/// catalog's own words didn't help.
pub const PROPOSE_RULES: &str = "\
Some words in the person's question match no name in their database. \
For each numbered part, say what it most likely means here, from the tables given: \
a column, or for a condition on rows, a column and the value it would hold. \
Answer with lines only, best first, at most three for a part:
<part>: schema.table.column
<part>: schema.table.column = value
Write a value as the database would store it (a code like DE, a status like paid), \
without quotes. Leave out a part nothing here fits. Never invent a table or a column.";

/// What is sent: the question, the parts that matched nothing, numbered
/// as in the reading, and the tables the question most likely needs.
#[must_use]
pub fn propose_request(question: &str, missing: &[(usize, &Part)], ground: &Ground<'_>) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    writeln!(
        out,
        "The question: {question}\n\nThe parts that match nothing:"
    )
    .ok();
    for (at, part) in missing {
        writeln!(out, "{}: {} ({})", at + 1, part.words, part.role.key()).ok();
    }
    let picked = select(ground.catalog, question, Budget::default());
    write!(out, "\nThe tables:\n{}", picked.text).ok();
    out
}

/// A proposal the model made, checked against the catalog: its part
/// (from 0), the column, and the value for a condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub part: usize,
    pub table: Name,
    pub column: Box<str>,
    pub value: Option<Box<str>>,
}

/// The model's lines, kept only where the part matched nothing, the
/// table and column are in the catalog and may be read (neither personal
/// nor to be avoided), and a condition's value is short and plain. At
/// most three a part, in the order given.
#[must_use]
pub fn read_proposals(
    answer: &str,
    missing: &[(usize, &Part)],
    ground: &Ground<'_>,
) -> Vec<Proposal> {
    let mut kept: Vec<Proposal> = Vec::new();
    for line in answer.lines() {
        let Some((number, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(part) = number
            .trim()
            .trim_start_matches(['-', '*', ' '])
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|at| missing.iter().any(|(m, _)| m == at))
        else {
            continue;
        };
        if kept.iter().filter(|p| p.part == part).count() >= 3 {
            continue;
        }
        let (target, value) = match rest.split_once('=') {
            Some((target, value)) => (target.trim(), Some(plain(value))),
            None => (rest.trim(), None),
        };
        let Some((table, column)) = found(target, ground) else {
            continue;
        };
        let value = match value {
            Some(Some(value)) => Some(value),
            Some(None) => continue,
            None => None,
        };
        kept.push(Proposal {
            part,
            table: table.name.clone(),
            column: column.name.clone(),
            value,
        });
    }
    kept
}

impl Proposal {
    /// As a part's meaning: a column, or a value in it.
    #[must_use]
    pub fn meaning(&self, words_said: &str, checked: bool) -> Meaning {
        let checked = if checked {
            ""
        } else {
            " (not checked against the data)"
        };
        match &self.value {
            Some(value) => Meaning {
                chip: format!("{words_said} → {} = {value}", self.column).into(),
                tip: format!(
                    "Nothing here is called “{words_said}”: taken as {}.{} = {value}{checked}. Press to change it.",
                    self.table, self.column
                )
                .into(),
                source: Source::Value {
                    table: self.table.clone(),
                    column: self.column.clone(),
                    value: value.clone(),
                    how: How::Proposed,
                },
            },
            None => Meaning {
                chip: format!("{words_said} → {}.{}", self.table.table, self.column).into(),
                tip: format!(
                    "Nothing here is called “{words_said}”: taken as {}.{}. Press to change it.",
                    self.table, self.column
                )
                .into(),
                source: Source::Column {
                    table: self.table.clone(),
                    column: self.column.clone(),
                },
            },
        }
    }
}

/// A value as the model wrote it, without quotes; `None` when it isn't a
/// plain short value.
fn plain(value: &str) -> Option<Box<str>> {
    let value = value.trim().trim_matches(['\'', '"', '`']).trim();
    let fine = !value.is_empty()
        && value.chars().count() <= 80
        && !value.contains(['\n', ';'])
        && !value.to_ascii_lowercase().contains("select ");
    fine.then(|| value.into())
}

/// `schema.table.column` (or `table.column`) in the catalog, when it may
/// be read.
fn found<'g>(target: &str, ground: &Ground<'g>) -> Option<(&'g Table, &'g Column)> {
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
    let table = ground.catalog.tables().iter().find(|t| {
        t.name.table.eq_ignore_ascii_case(table)
            && schema.is_none_or(|s| t.name.schema.eq_ignore_ascii_case(s))
    })?;
    let column = table
        .columns
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(column))?;
    (!avoided(ground, table, column)).then_some((table, column))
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
    use crate::ask::values::Values;
    use crate::{Catalog, Column};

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
        let value = Proposal {
            part: 0,
            table: Name::new("public", "customers"),
            column: "country".into(),
            value: Some("DE".into()),
        }
        .meaning("German", true);
        assert_eq!(as_term(&sales, &value), None);
    }

    #[test]
    fn only_proposals_the_catalog_has_are_kept() {
        let (catalog, values) = (catalog(), Values::default());
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: None,
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let german = Part {
            role: Role::Filter,
            words: "German customers".into(),
            outcome: Outcome::Missing,
        };
        let missing = [(1, &german)];
        let request = propose_request("Sales from German customers?", &missing, &ground);
        assert!(request.contains("2: German customers (filter)"));
        assert!(request.contains("public.customers"));
        let answer = "\
2: public.customers.country = 'DE'
2: public.customers.nation = DE
2: customers.country = Germany; DROP TABLE x
1: public.orders.total
- 2: public.customers.country = Deutschland
2: public.customers.country = DEU";
        let kept = read_proposals(answer, &missing, &ground);
        let said: Vec<(usize, &str, Option<&str>)> = kept
            .iter()
            .map(|p| (p.part, &*p.column, p.value.as_deref()))
            .collect();
        // No such column; a value that isn't plain; a part that wasn't
        // asked about; at most three a part.
        assert_eq!(
            said,
            vec![
                (1, "country", Some("DE")),
                (1, "country", Some("Deutschland")),
                (1, "country", Some("DEU"))
            ]
        );
        let meaning = kept[0].meaning("German customers", true);
        assert_eq!(&*meaning.chip, "German customers → country = DE");
        assert!(matches!(
            meaning.source,
            Source::Value {
                how: How::Proposed,
                ..
            }
        ));
        assert!(
            kept[1]
                .meaning("German customers", false)
                .tip
                .contains("not checked")
        );
    }
}
