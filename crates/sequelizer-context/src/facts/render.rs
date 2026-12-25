//! Facts as the model reads them: short lines, and of a table's columns
//! only those a question touches. What a row is, what to leave out, the
//! warnings and the columns not to read always go; a column's meaning,
//! unit, time zone and codes go when the question (or a term it uses)
//! names the column, or asks about money or time and the column holds
//! it. The rest of the described columns are named, so the model can ask
//! for them.

use std::fmt::Write as _;

use super::{Code, ColumnFacts, DatabaseFacts, Facts, SchemaFacts, Time, Unit};
use crate::Name;

/// Which columns' own facts go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touch {
    All,
    Columns(Vec<Box<str>>),
}

impl Touch {
    fn has(&self, column: &str) -> bool {
        match self {
            Self::All => true,
            Self::Columns(names) => names.iter().any(|n| &**n == column),
        }
    }
}

const MONEY_WORDS: &[&str] = &[
    "revenue", "price", "prices", "total", "totals", "amount", "amounts", "cost", "costs", "spend",
    "spent", "sales", "money", "paid", "pay", "refund", "refunds", "refunded", "value", "margin",
    "gmv", "income", "eur", "usd", "gbp", "€", "$", "£",
];

const TIME_WORDS: &[&str] = &[
    "when",
    "time",
    "date",
    "day",
    "days",
    "daily",
    "week",
    "weeks",
    "weekly",
    "month",
    "months",
    "monthly",
    "year",
    "years",
    "yearly",
    "today",
    "yesterday",
    "hour",
    "hours",
    "since",
    "last",
    "recent",
    "latest",
    "before",
    "after",
    "between",
    "quarter",
    "trend",
    "over",
    "ago",
];

/// The words of `text`, lower case: letters, digits and `_`, and the
/// currency signs.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || matches!(c, '€' | '$' | '£')))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The columns of `facts` that `texts` (the question, and the SQL of the
/// terms it uses) touch.
#[must_use]
pub fn touched(facts: &Facts, texts: &[&str]) -> Touch {
    let said: Vec<String> = texts.iter().flat_map(|t| words(t)).collect();
    let has = |word: &str| said.iter().any(|w| w == word);
    let money = MONEY_WORDS.iter().any(|w| has(w));
    let time = TIME_WORDS.iter().any(|w| has(w));
    let names = facts
        .columns
        .iter()
        // A column not to be read is named as such, never offered.
        .filter(|c| !c.avoid)
        .filter(|c| {
            let name = c.name.to_lowercase();
            has(&name)
                // `total_cents` is reached by "total", not by "at" or "id".
                || name.split('_').filter(|p| p.len() > 3).any(has)
                || c.codes.iter().any(|code| has(&code.value.to_lowercase()))
                || (money && c.unit.is_some_and(Unit::is_money))
                || (time && c.time.is_some())
        })
        .map(|c| c.name.clone())
        .collect();
    Touch::Columns(names)
}

fn time_words(time: &Time) -> String {
    match &time.reported {
        Some(reported) => format!("stored in {}, reported in {reported}", time.stored),
        None => format!("stored in {}", time.stored),
    }
}

fn column_line(column: &ColumnFacts) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(means) = &column.means {
        parts.push(means.to_string());
    }
    match (column.unit, column.currency) {
        (Some(unit), Some(currency)) => parts.push(format!("in {} {currency}", unit.key())),
        (Some(unit), None) => parts.push(format!("in {}", unit.key())),
        (None, Some(currency)) => parts.push(format!("in {currency}")),
        (None, None) => {}
    }
    if let Some(time) = &column.time {
        parts.push(time_words(time));
    }
    if !column.codes.is_empty() {
        let codes: Vec<String> = column
            .codes
            .iter()
            .map(|Code { value, means }| format!("'{value}' = {means}"))
            .collect();
        parts.push(format!("codes: {}", codes.join("; ")));
    }
    if column.personal {
        parts.push("personal data".into());
    }
    format!("- {}: {}", column.name, parts.join(". "))
}

/// What the model is told about `table` from `facts`, its columns'
/// facts as far as `touch` reaches.
#[must_use]
pub fn render(table: &Name, facts: &Facts, touch: &Touch) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    render_into(&mut out, table, facts, touch).ok();
    out
}

fn render_into(out: &mut String, table: &Name, facts: &Facts, touch: &Touch) -> std::fmt::Result {
    if let Some(row) = &facts.row {
        write!(out, "A row: {row}")?;
        if !facts.per.is_empty() {
            write!(out, " One row per {}.", facts.per.join(", "))?;
        }
        out.push('\n');
    } else if !facts.per.is_empty() {
        writeln!(out, "One row per {}.", facts.per.join(", "))?;
    }
    match &facts.deprecated {
        Some(Some(instead)) => writeln!(out, "No longer in use: {instead}")?,
        Some(None) => writeln!(out, "No longer in use.")?,
        None => {}
    }
    for filter in &facts.leave_out {
        writeln!(
            out,
            "Unless asked otherwise, keep only rows where {} ({}).",
            filter.keep, filter.why
        )?;
    }
    for watch in &facts.watch {
        if watch.columns.is_empty() {
            writeln!(out, "Watch out ({}): {}", watch.kind.words(), watch.line)?;
        } else {
            writeln!(
                out,
                "Watch out ({}, {}): {}",
                watch.kind.words(),
                watch.columns.join(", "),
                watch.line
            )?;
        }
    }
    let avoid: Vec<&str> = facts
        .columns
        .iter()
        .filter(|c| c.avoid)
        .map(|c| &*c.name)
        .collect();
    if !avoid.is_empty() {
        writeln!(
            out,
            "Don't read: {} (kept for history only).",
            avoid.join(", ")
        )?;
    }
    let described: Vec<&ColumnFacts> = facts
        .columns
        .iter()
        .filter(|c| {
            !c.is_empty()
                && (c.means.is_some()
                    || c.unit.is_some()
                    || c.currency.is_some()
                    || c.time.is_some()
                    || !c.codes.is_empty()
                    || c.personal)
        })
        .collect();
    let (sent, held): (Vec<&ColumnFacts>, Vec<&ColumnFacts>) =
        described.into_iter().partition(|c| touch.has(&c.name));
    if !sent.is_empty() {
        out.push_str("Columns:\n");
        for column in sent {
            writeln!(out, "{}", column_line(column))?;
        }
    }
    if !held.is_empty() {
        let names: Vec<&str> = held.iter().map(|c| &*c.name).collect();
        writeln!(
            out,
            "Also described (call facts with {table} and the columns to read them): {}",
            names.join(", ")
        )?;
    }
    for join in &facts.joins {
        write!(
            out,
            "Joins (not declared in the catalog): {table}.{} = {}.{}",
            join.column, join.to, join.to_column
        )?;
        match &join.note {
            Some(note) => writeln!(out, " ({note})")?,
            None => out.push('\n'),
        }
    }
    Ok(())
}

/// A schema's facts as the model reads them: what it holds, whether to
/// leave its tables out, and its notes, a line each.
#[must_use]
pub fn render_schema(schema: &str, facts: &SchemaFacts) -> String {
    let holds = facts
        .holds
        .iter()
        .map(|holds| format!("- Schema {schema} holds: {}\n", holds.as_str()));
    let leave = facts.leave_out.then(|| {
        format!("- Leave schema {schema}'s tables out of answers unless the question names one.\n")
    });
    let notes = facts
        .notes
        .iter()
        .map(|note| format!("- Schema {schema}: {}\n", note.as_str()));
    holds.chain(leave).chain(notes).collect()
}

/// What the model is told about the database as a whole.
#[must_use]
pub fn render_database(facts: &DatabaseFacts) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    general(&mut out, facts)
        .and_then(|()| terms(&mut out, facts))
        .and_then(|()| rules(&mut out, facts))
        .ok();
    out
}

/// As [`render_database`], without the team's terms: a question for
/// figures is told those apart, as definitions and not as readings.
#[must_use]
pub fn render_answering(facts: &DatabaseFacts) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    general(&mut out, facts)
        .and_then(|()| rules(&mut out, facts))
        .ok();
    out
}

fn general(out: &mut String, facts: &DatabaseFacts) -> std::fmt::Result {
    if !facts.about.is_empty() {
        let about: Vec<&str> = facts.about.iter().map(super::Line::as_str).collect();
        writeln!(out, "What it is: {}", about.join(" "))?;
    }
    if let Some(time) = &facts.time {
        writeln!(
            out,
            "Times are {}, unless a column says otherwise.",
            time_words(time)
        )?;
    }
    match facts.money {
        Some((unit, Some(currency))) => writeln!(
            out,
            "Money is in {} {currency}, unless a column says otherwise.",
            unit.key()
        )?,
        Some((unit, None)) => writeln!(
            out,
            "Money is in {}, unless a column says otherwise.",
            unit.key()
        )?,
        None => {}
    }
    for test in &facts.test_data {
        writeln!(
            out,
            "Test data: in {}, keep only rows where {} ({}), wherever it is read or joined, unless asked for test data.",
            test.table, test.filter.keep, test.filter.why
        )?;
    }
    Ok(())
}

fn terms(out: &mut String, facts: &DatabaseFacts) -> std::fmt::Result {
    if !facts.terms.is_empty() {
        out.push_str("Terms (what the team means by a word; use this SQL for it):\n");
        for term in &facts.terms {
            if term.also.is_empty() {
                writeln!(out, "- {}: {} — {}", term.name, term.means, term.sql)?;
            } else {
                let also: Vec<&str> = term.also.iter().map(super::Line::as_str).collect();
                writeln!(
                    out,
                    "- {} (also: {}): {} — {}",
                    term.name,
                    also.join(", "),
                    term.means,
                    term.sql
                )?;
            }
        }
    }
    Ok(())
}

fn rules(out: &mut String, facts: &DatabaseFacts) -> std::fmt::Result {
    if !facts.rules.is_empty() {
        out.push_str("Rules every answer follows:\n");
        for rule in &facts.rules {
            writeln!(out, "- {rule}")?;
        }
    }
    Ok(())
}

/// The terms of `facts` that `question` uses, by name.
#[must_use]
pub fn terms_in<'f>(facts: &'f DatabaseFacts, question: &str) -> Vec<&'f super::Term> {
    let said = words(question);
    facts
        .terms
        .iter()
        .filter(|term| {
            std::iter::once(&term.name).chain(&term.also).any(|word| {
                let name = words(word.as_str());
                // "customers" uses the term "customer".
                !name.is_empty()
                    && said.windows(name.len()).any(|w| {
                        w.iter()
                            .zip(&name)
                            .all(|(s, n)| s == n || s.strip_suffix('s') == Some(n))
                    })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{Currency, Filter, Kind, Line, Term, Watch, Zone};
    use super::*;

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    fn orders() -> Facts {
        Facts {
            row: Some(line("One checkout by a customer.")),
            per: vec!["id".into()],
            leave_out: vec![Filter {
                keep: "customer_id > 50".into(),
                why: line("internal test accounts"),
            }],
            columns: vec![
                ColumnFacts {
                    means: Some(line("Total including VAT.")),
                    unit: Some(Unit::Cents),
                    currency: Currency::new("EUR"),
                    ..ColumnFacts::named("total_cents")
                },
                ColumnFacts {
                    time: Some(Time {
                        stored: Zone::new("UTC").unwrap(),
                        reported: Zone::new("Europe/Berlin"),
                    }),
                    ..ColumnFacts::named("placed_at")
                },
                ColumnFacts {
                    codes: vec![Code {
                        value: "web".into(),
                        means: line("The website."),
                    }],
                    ..ColumnFacts::named("channel")
                },
                ColumnFacts {
                    means: Some(line("Kept for history.")),
                    avoid: true,
                    ..ColumnFacts::named("legacy_total")
                },
            ],
            watch: vec![Watch {
                kind: Kind::History,
                columns: vec!["channel".into()],
                line: line("Empty before March 2022."),
            }],
            ..Facts::default()
        }
    }

    #[test]
    fn a_question_takes_the_facts_of_the_columns_it_touches() {
        let facts = orders();
        let Touch::Columns(names) = touched(&facts, &["How many orders came from web?"]) else {
            panic!()
        };
        assert_eq!(
            names,
            vec![Box::from("channel")],
            "a code's value reaches its column"
        );
        let text = render(
            &Name::new("public", "orders"),
            &facts,
            &touched(&facts, &["How many orders came from web?"]),
        );
        assert!(text.contains("A row: One checkout by a customer. One row per id."));
        assert!(text.contains("customer_id > 50"), "{text}");
        assert!(text.contains("Watch out (History, channel)"));
        assert!(text.contains("Don't read: legacy_total"));
        assert!(text.contains("'web' = The website."));
        assert!(!text.contains("VAT"), "total_cents wasn't touched: {text}");
        assert!(text.contains("Also described (call facts with public.orders and the columns to read them): total_cents, placed_at, legacy_total"));

        let Touch::Columns(names) = touched(&facts, &["Revenue last week"]) else {
            panic!()
        };
        assert_eq!(
            names,
            vec![Box::from("total_cents"), Box::from("placed_at")],
            "money and time words"
        );
        let Touch::Columns(names) = touched(&facts, &["sum of total"]) else {
            panic!()
        };
        assert_eq!(names, vec![Box::from("total_cents")], "a part of the name");
        let all = render(&Name::new("public", "orders"), &facts, &Touch::All);
        assert!(
            all.contains("in cents EUR")
                && all.contains("stored in UTC, reported in Europe/Berlin")
        );
        assert!(!all.contains("Also described"));
    }

    #[test]
    fn terms_are_found_by_name_and_go_with_the_database() {
        let facts = DatabaseFacts {
            time: Some(Time {
                stored: Zone::new("UTC").unwrap(),
                reported: None,
            }),
            money: Some((Unit::Cents, Currency::new("EUR"))),
            terms: vec![Term {
                name: line("Active customer"),
                also: Vec::new(),
                sql: "last_order_at > now() - interval '90 days'".into(),
                means: line("Ordered in the last 90 days."),
            }],
            ..DatabaseFacts::default()
        };
        assert_eq!(
            terms_in(&facts, "How many active customers?").len(),
            1,
            "in the plural"
        );
        assert_eq!(
            terms_in(&facts, "How many customers are active?").len(),
            0,
            "the words apart"
        );
        assert_eq!(terms_in(&facts, "count each active customer").len(), 1);
        let text = render_database(&facts);
        assert!(text.contains("Times are stored in UTC"));
        assert!(text.contains("Money is in cents EUR"));
        assert!(text.contains("- Active customer: Ordered in the last 90 days. — last_order_at"));
    }
}
