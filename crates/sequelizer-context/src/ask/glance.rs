//! What the composer shows while a question is typed, before anything is
//! sent: the words this database already knows, and what each means here.
//! Done on every keystroke, so only by lookups: runs of up to three words
//! against the team's terms, the values kept for questions, the tables,
//! and the calendar. No model, no scan.

use super::period::{When, when};
use super::reading::Ground;
use super::text::normal;

/// A run of the question's words that means something here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glimpse {
    /// The words as typed.
    pub words: Box<str>,
    /// What they mean here, in a few words.
    pub means: Box<str>,
    /// Whether it is certain (one meaning) or needs a word from the person.
    pub sure: bool,
}

/// The most glimpses shown: the row under the composer stays one line.
const SHOWN: usize = 5;

/// Words that name a time only with another word: "may" alone is a verb.
const ALONE: [&str; 6] = ["today", "yesterday", "ytd", "qtd", "q1", "q4"];

/// The glimpses of `question`, in the order its words come: a word said
/// again means what it did, and is shown once.
#[must_use]
pub fn glance(question: &str, ground: &Ground<'_>) -> Vec<Glimpse> {
    let typed: Vec<&str> = question.split_whitespace().collect();
    let mut found: Vec<Glimpse> = Vec::new();
    let mut at = 0;
    while at < typed.len() && found.len() < SHOWN {
        let longest = (1..=3.min(typed.len() - at)).rev().find_map(|n| {
            let run = typed.get(at..at + n)?.join(" ");
            let run = run.trim_matches(|c: char| !c.is_alphanumeric());
            meaning(run, n, ground).map(|(means, sure)| (n, run.to_owned(), means, sure))
        });
        match longest {
            Some((n, words, means, sure)) => {
                if found.iter().all(|g| normal(&g.words) != normal(&words)) {
                    found.push(Glimpse {
                        words: words.into(),
                        means: means.into(),
                        sure,
                    });
                }
                at += n;
            }
            None => at += 1,
        }
    }
    found
}

fn meaning(run: &str, n: usize, ground: &Ground<'_>) -> Option<(String, bool)> {
    let said = normal(run);
    if said.is_empty() || said.chars().count() < 3 {
        return None;
    }
    if n > 1 || ALONE.contains(&said.as_str()) {
        let year_starts = ground.about.and_then(|about| about.year_starts);
        match when(run, ground.today, year_starts) {
            Some(When::Settled(period)) => return Some((period.said(ground.today), true)),
            Some(When::YearUnknown(period)) => {
                return Some((format!("{}?", period.said(ground.today)), false));
            }
            None => {}
        }
    }
    if let Some(term) = ground
        .about
        .and_then(|about| about.terms.iter().find(|t| normal(t.name.as_str()) == said))
    {
        return Some((format!("the term {}", term.name), true));
    }
    let hits = ground.values.exactly(run);
    if let [hit] = hits.as_slice() {
        // A word kept for a value says the value it stands for.
        return Some(if normal(hit.value) == said {
            (format!("{}.{}", hit.table.table, hit.column), true)
        } else {
            (format!("{} = {}", hit.column, hit.value), true)
        });
    }
    if hits.len() > 1 {
        return Some((format!("{} columns", hits.len()), false));
    }
    ground
        .catalog
        .tables()
        .iter()
        .find(|t| normal(&t.name.table.replace('_', " ")) == said)
        .map(|t| (format!("table {}", t.name.table), true))
}

#[cfg(test)]
mod tests {
    use super::super::period::Day;
    use super::super::values::{Indexed, Values};
    use super::*;
    use crate::{Catalog, Column, Name, Table};

    #[test]
    fn known_words_are_glimpsed_as_typed() {
        let catalog = Catalog::new(vec![Table::new(
            Name::new("public", "orders"),
            vec![Column::new("id", "bigint")],
        )]);
        let values = Values::new(vec![Indexed {
            table: Name::new("public", "product_categories"),
            column: "name".into(),
            values: vec!["Clothing".into()],
            also: Vec::new(),
            complete: false,
        }]);
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: None,
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let seen = glance("How did clothing orders do this quarter?", &ground);
        let said: Vec<(&str, &str, bool)> = seen
            .iter()
            .map(|g| (&*g.words, &*g.means, g.sure))
            .collect();
        assert_eq!(
            said,
            vec![
                ("clothing", "product_categories.name", true),
                ("orders", "table orders", true),
                ("this quarter", "1 Oct – 13 Dec?", false),
            ]
        );
        assert_eq!(glance("may I ask", &ground), Vec::new());

        // Said again, in any form, it is shown once and takes one place.
        let seen = glance(
            "Orders by month. Group the orders by year, each order, orders, orders, orders, clothing",
            &ground,
        );
        let said: Vec<&str> = seen.iter().map(|g| &*g.words).collect();
        assert_eq!(said, ["Orders", "clothing"]);
    }

    #[test]
    fn a_word_kept_for_a_value_says_the_value() {
        let catalog = Catalog::new(Vec::new());
        let values = Values::new(vec![Indexed {
            table: Name::new("public", "customers"),
            column: "country".into(),
            values: vec!["DE".into()],
            also: vec![("Germany".into(), "DE".into())],
            complete: true,
        }]);
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: None,
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let seen = glance("sales in Germany", &ground);
        assert_eq!(seen.first().map(|g| &*g.means), Some("country = DE"));
    }
}
