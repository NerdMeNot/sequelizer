//! Choosing the tables a question needs, and packing them into a budget.

use crate::card::Card;
use std::cmp::Reverse;

use crate::{Catalog, Table};

/// How much context a model call may spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Upper bound on the packed text, in tokens (estimated at 4 bytes each).
    pub tokens: usize,
    /// Upper bound on tables considered, before packing.
    pub max_tables: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            tokens: 2_000,
            max_tables: 12,
        }
    }
}

impl Budget {
    #[must_use]
    pub const fn with_tokens(self, tokens: usize) -> Self {
        Self { tokens, ..self }
    }

    #[must_use]
    pub const fn with_max_tables(self, max_tables: usize) -> Self {
        Self { max_tables, ..self }
    }
}

/// The tables chosen for one question and the text to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection<'c> {
    /// In the order they appear in `text`: best match first.
    pub tables: Vec<&'c Table>,
    pub text: String,
    /// Chosen tables that did not fit the token budget.
    pub left_out: usize,
    /// No word in the question matched; these are the most-used tables.
    pub fallback: bool,
}

/// Words that say nothing about which table is meant.
const STOP: &[&str] = &[
    "a", "all", "an", "and", "are", "by", "count", "each", "find", "for", "from", "get", "give",
    "how", "in", "is", "list", "many", "me", "my", "number", "of", "on", "or", "our", "per",
    "show", "the", "their", "them", "this", "to", "top", "was", "were", "what", "which", "who",
    "with",
];

/// Picks the tables `question` needs from `catalog` and packs them into
/// `budget`. Deterministic: the same catalog and question give the same text.
#[must_use]
pub fn select<'c>(catalog: &'c Catalog, question: &str, budget: Budget) -> Selection<'c> {
    let words = words(question);
    let scored = {
        let mut scored: Vec<(u32, &Table)> = catalog
            .tables()
            .iter()
            .map(|t| (score(t, &words), t))
            .filter(|&(s, _)| s > 0)
            .collect();
        scored.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then(b.uses.cmp(&a.uses)));
        scored
    };
    let fallback = scored.is_empty();
    let seeds: Vec<&Table> = if fallback {
        let mut used: Vec<&Table> = catalog.tables().iter().filter(|t| t.uses > 0).collect();
        used.sort_by_key(|t| Reverse(t.uses));
        used
    } else {
        scored.into_iter().map(|(_, t)| t).collect()
    };
    let chosen = expand(catalog, &seeds, budget.max_tables);
    pack(&chosen, budget.tokens, fallback)
}

/// The best seeds first, then their neighbours one foreign key away (either
/// direction), so a join's other side comes along.
fn expand<'c>(catalog: &'c Catalog, seeds: &[&'c Table], max: usize) -> Vec<&'c Table> {
    let primary: Vec<&Table> = seeds.iter().copied().take(max).collect();
    let neighbours = primary.iter().flat_map(|seed| {
        let outgoing = seed
            .references
            .iter()
            .filter_map(|r| catalog.get(&r.target));
        let incoming = catalog
            .tables()
            .iter()
            .filter(|t| t.references.iter().any(|r| r.target == seed.name));
        outgoing.chain(incoming)
    });
    primary
        .iter()
        .copied()
        .chain(neighbours)
        .fold(Vec::with_capacity(max), |mut kept, t| {
            if kept.len() < max && !kept.iter().any(|k: &&Table| k.name == t.name) {
                kept.push(t);
            }
            kept
        })
}

fn pack<'c>(chosen: &[&'c Table], tokens: usize, fallback: bool) -> Selection<'c> {
    let limit = tokens.saturating_mul(4);
    let (tables, text) = chosen.iter().fold(
        (Vec::with_capacity(chosen.len()), String::new()),
        |(mut tables, mut text), &t| {
            // Each card is formatted once to measure it; a copy we must make.
            let card = Card(t).to_string();
            if text.len() + card.len() <= limit {
                text.push_str(&card);
                tables.push(t);
            }
            (tables, text)
        },
    );
    Selection {
        left_out: chosen.len() - tables.len(),
        tables,
        text,
        fallback,
    }
}

/// Lower-cased words of the question, without stop words. Allocated once
/// per question; identifiers are compared without allocating.
fn words(question: &str) -> Vec<Box<str>> {
    question
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .map(String::into_boxed_str)
        .collect()
}

/// Points for how well `table` matches `words`: a word naming the table
/// counts most, then a column, then the comments. Real usage breaks ties
/// between tables that matched.
fn score(table: &Table, words: &[Box<str>]) -> u32 {
    let base: u32 = words
        .iter()
        .map(|w| {
            if same(&table.name.table, w) {
                12
            } else if parts(&table.name.table).any(|p| same(p, w)) {
                8
            } else if table
                .columns
                .iter()
                .any(|c| parts(&c.name).any(|p| same(p, w)))
            {
                3
            } else {
                u32::from(
                    mentions(table.comment.as_deref(), w)
                        || table
                            .columns
                            .iter()
                            .any(|c| mentions(c.comment.as_deref(), w)),
                )
            }
        })
        .sum();
    if base == 0 {
        0
    } else {
        base + table.uses.checked_ilog2().unwrap_or(0)
    }
}

fn parts(identifier: &str) -> impl Iterator<Item = &str> {
    identifier.split('_').filter(|p| !p.is_empty())
}

fn mentions(text: Option<&str>, word: &str) -> bool {
    text.is_some_and(|t| {
        t.split(|c: char| !c.is_alphanumeric())
            .any(|p| same(p, word))
    })
}

/// Equal ignoring case and a plural `s`: `orders` matches `order`.
fn same(identifier: &str, word: &str) -> bool {
    stem(identifier).eq_ignore_ascii_case(stem(word))
}

fn stem(word: &str) -> &str {
    let lower_end = word.len() > 3 && !word.ends_with("ss") && !word.ends_with("SS");
    match word.strip_suffix(['s', 'S']) {
        Some(stemmed) if lower_end => stemmed,
        _ => word,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Name;

    #[test]
    fn plurals_and_case_match() {
        assert!(same("orders", "order"));
        assert!(same("ORDERS", "orders"));
        assert!(same("status", "status"));
        assert!(!same("address", "addres"));
        assert!(!same("gas", "ga"));
    }

    #[test]
    fn stop_words_are_dropped() {
        let w = words("How many orders were cancelled by each customer?");
        let w: Vec<&str> = w.iter().map(AsRef::as_ref).collect();
        assert_eq!(w, ["orders", "cancelled", "customer"]);
    }

    #[test]
    fn a_name_match_beats_a_column_match() {
        let named = Table::new(Name::new("public", "refunds"), vec![]);
        let column = Table::new(
            Name::new("public", "payments"),
            vec![crate::Column::new("refund_id", "bigint")],
        );
        let w = words("refunds");
        assert!(score(&named, &w) > score(&column, &w));
        assert_eq!(score(&Table::new(Name::new("a", "b"), vec![]), &w), 0);
    }
}
