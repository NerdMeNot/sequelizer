//! Choosing the tables a question needs, and packing them into a budget.

use crate::card::Card;
use std::cmp::Reverse;

use crate::{Catalog, Name, Table};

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
    /// The question, so what else goes with the tables (their facts) can
    /// be cut to what it touches.
    pub question: Box<str>,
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
    select_with(catalog, question, budget, &[])
}

/// As [`select`], with what people recorded about some tables
/// (`described`: a table and its facts' words) counted too: a word of the
/// question in a table's facts counts more than one in its comment.
#[must_use]
pub fn select_with<'c>(
    catalog: &'c Catalog,
    question: &str,
    budget: Budget,
    described: &[(&Name, &str)],
) -> Selection<'c> {
    let (seeds, fallback) = seeds(catalog, &words(question), described);
    let seeds: Vec<&Table> = seeds.into_iter().map(|(_, t)| t).collect();
    let chosen = expand(catalog, &seeds, budget.max_tables);
    Selection {
        // A copy: the selection outlives the borrowed question.
        question: question.into(),
        ..pack(&chosen, budget.tokens, fallback)
    }
}

/// The tables the words match, best first, with their points; or, when
/// none does, the most used, and `true`.
fn seeds<'c>(
    catalog: &'c Catalog,
    words: &[Box<str>],
    described: &[(&Name, &str)],
) -> (Vec<(u32, &'c Table)>, bool) {
    let facts_of = |t: &Table| {
        described
            .iter()
            .find(|(name, _)| **name == t.name)
            .map(|(_, words)| *words)
    };
    let mut scored: Vec<(u32, &Table)> = catalog
        .readable()
        .map(|t| (score_with(t, words, facts_of(t)), t))
        .filter(|&(s, _)| s > 0)
        .collect();
    scored.sort_by(|(sa, a), (sb, b)| sb.cmp(sa).then(b.uses.cmp(&a.uses)));
    if !scored.is_empty() {
        return (scored, false);
    }
    let mut used: Vec<&Table> = catalog.tables().iter().filter(|t| t.uses > 0).collect();
    used.sort_by_key(|t| Reverse(t.uses));
    (used.into_iter().map(|t| (0, t)).collect(), true)
}

/// Why a table was picked for a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// A word is its name.
    Name(Box<str>),
    /// A word is part of its name.
    NamePart(Box<str>),
    /// A word is part of a column's name: the word, the column.
    Column(Box<str>, Box<str>),
    /// A word is in its comment or a column's.
    Comment(Box<str>),
    /// A word is in what people recorded about it.
    Facts(Box<str>),
    /// A table picked for the question references it, or it references
    /// one.
    Neighbour(Name),
    /// Nothing matched: it is among the most used.
    MostUsed,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(w) => write!(f, "\u{201c}{w}\u{201d} is its name"),
            Self::NamePart(w) => write!(f, "\u{201c}{w}\u{201d} is in its name"),
            Self::Column(w, c) => write!(f, "\u{201c}{w}\u{201d}: its column {c}"),
            Self::Comment(w) => write!(f, "\u{201c}{w}\u{201d} is in its comments"),
            Self::Facts(w) => write!(f, "\u{201c}{w}\u{201d} is in what's recorded about it"),
            Self::Neighbour(n) => write!(f, "a foreign key joins it to {n}"),
            Self::MostUsed => f.write_str("nothing matched; it is among the most used"),
        }
    }
}

/// One table a question would pick, as the Try a question preview shows
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub name: Name,
    /// Its points against the question; 0 for a neighbour or a fallback.
    pub points: u32,
    pub why: Vec<Why>,
    /// Its card fit the budget and goes with the question.
    pub sent: bool,
}

/// What [`select_with`] would pick for `question`, and why each.
#[must_use]
pub fn picks(
    catalog: &Catalog,
    question: &str,
    budget: Budget,
    described: &[(&Name, &str)],
) -> Vec<Pick> {
    let words = words(question);
    let (seeds, fallback) = seeds(catalog, &words, described);
    let tables: Vec<&Table> = seeds.iter().map(|(_, t)| *t).collect();
    let chosen = expand(catalog, &tables, budget.max_tables);
    let sent = pack(&chosen, budget.tokens, fallback).tables;
    chosen
        .iter()
        .map(|t| {
            let seed = seeds.iter().find(|(_, s)| s.name == t.name);
            let facts = described
                .iter()
                .find(|(name, _)| **name == t.name)
                .map(|(_, words)| *words);
            let why = match seed {
                Some(_) if fallback => vec![Why::MostUsed],
                Some(_) => words.iter().filter_map(|w| reason(t, w, facts)).collect(),
                None => tables
                    .iter()
                    .take(budget.max_tables)
                    .find(|s| {
                        s.references.iter().any(|r| r.target == t.name)
                            || t.references.iter().any(|r| r.target == s.name)
                    })
                    .map_or_default(|s| vec![Why::Neighbour(s.name.clone())]),
            };
            Pick {
                name: t.name.clone(),
                points: seed.map_or(0, |(points, _)| *points),
                why,
                sent: sent.iter().any(|s| s.name == t.name),
            }
        })
        .collect()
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
        question: Box::default(),
    }
}

/// Lower-cased words of the question, without stop words. Allocated once
/// per question; identifiers are compared without allocating.
pub(crate) fn words(question: &str) -> Vec<Box<str>> {
    question
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .filter(|w| !STOP.contains(&w.as_str()))
        .map(String::into_boxed_str)
        .collect()
}

/// Points for how well `table` matches `words`: a word naming the table
/// counts most, then a column, then what people recorded about it, then
/// the comments. Real usage breaks ties between tables that matched.
#[cfg(test)]
fn score(table: &Table, words: &[Box<str>]) -> u32 {
    score_with(table, words, None)
}

fn score_with(table: &Table, words: &[Box<str>], facts: Option<&str>) -> u32 {
    let base: u32 = words
        .iter()
        .filter_map(|w| reason(table, w, facts))
        .map(|why| match why {
            Why::Name(_) => 12,
            Why::NamePart(_) => 8,
            Why::Column(..) => 3,
            Why::Facts(_) => 2,
            Why::Comment(_) | Why::Neighbour(_) | Why::MostUsed => 1,
        })
        .sum();
    if base == 0 {
        0
    } else {
        base + table.uses.checked_ilog2().unwrap_or(0)
    }
}

/// The strongest reason `word` points to `table`, if it does.
fn reason(table: &Table, word: &str, facts: Option<&str>) -> Option<Why> {
    if same(&table.name.table, word) {
        return Some(Why::Name(word.into()));
    }
    if parts(&table.name.table).any(|p| same(p, word)) {
        return Some(Why::NamePart(word.into()));
    }
    if let Some(column) = table
        .columns
        .iter()
        .find(|c| parts(&c.name).any(|p| same(p, word)))
    {
        return Some(Why::Column(word.into(), column.name.clone()));
    }
    if mentions(facts, word) {
        return Some(Why::Facts(word.into()));
    }
    let commented = mentions(table.comment.as_deref(), word)
        || table
            .columns
            .iter()
            .any(|c| mentions(c.comment.as_deref(), word));
    commented.then(|| Why::Comment(word.into()))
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
pub(crate) fn same(identifier: &str, word: &str) -> bool {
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

    #[test]
    fn what_is_recorded_about_a_table_helps_pick_it_and_says_so() {
        let shipments = Table::new(
            Name::new("public", "shipments"),
            vec![crate::Column::new("delivered_at", "timestamptz")],
        );
        let orders = Table::new(
            Name::new("public", "orders"),
            vec![crate::Column::new("id", "bigint")],
        )
        .with_references(vec![]);
        let catalog = Catalog::new(vec![shipments, orders]);
        let lost = Name::new("public", "shipments");
        let described = [(
            &lost,
            "Still empty 30 days after shipping means the parcel was lost.",
        )];
        let found = select_with(&catalog, "lost parcels", Budget::default(), &described);
        assert_eq!(found.tables.len(), 1);
        assert_eq!(found.tables[0].name, lost);
        assert!(select(&catalog, "lost parcels", Budget::default()).fallback);
        let picked = picks(&catalog, "lost parcels", Budget::default(), &described);
        assert_eq!(picked.len(), 1);
        assert_eq!(
            picked[0].why,
            vec![Why::Facts("lost".into()), Why::Facts("parcels".into())]
        );
        assert!(picked[0].sent);
        assert_eq!(
            picked[0].why[0].to_string(),
            "\u{201c}lost\u{201d} is in what's recorded about it"
        );
    }
}
