//! A column's values, kept on this Mac so a question's words can be matched
//! to them without sending them anywhere: "clothing" is
//! `product_categories.name = 'Clothing'`. A person switches a column on;
//! only text columns with few values are kept, and only as many as
//! [`MAX_VALUES`], each cut to [`MAX_CHARS`].

use std::collections::HashMap;

use super::text::{close, normal};
use crate::Name;

/// The most values kept for one column: past it, a question's words are
/// looked up in the database once instead.
pub const MAX_VALUES: usize = 1_000;

/// The longest value kept, in characters.
pub const MAX_CHARS: usize = 120;

/// One column's values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indexed {
    pub table: Name,
    pub column: Box<str>,
    pub values: Vec<Box<str>>,
    /// Other words for a value: ("clothes", "Clothing").
    pub also: Vec<(Box<str>, Box<str>)>,
    /// The values are all there is: a filter may only use one of them.
    pub complete: bool,
}

/// How a value was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum How {
    /// The words are the value, once case, accents and plurals are set aside.
    Same,
    /// The words are another word for it.
    Also,
    /// A close spelling.
    Close,
    /// Proposed by the model for words nothing here matched, and checked
    /// against the catalog (and, where reads are allowed, the data).
    Proposed,
}

/// A value a question's words match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit<'v> {
    pub table: &'v Name,
    pub column: &'v str,
    pub value: &'v str,
    pub how: How,
}

/// Every column kept for one environment, ready to match.
#[derive(Debug, Clone, Default)]
pub struct Values {
    columns: Vec<Indexed>,
    /// Each value's (and other word's) normal form, to the column and the
    /// value it stands for.
    exact: HashMap<String, Vec<(usize, usize, How)>>,
}

impl Values {
    #[must_use]
    pub fn new(columns: Vec<Indexed>) -> Self {
        let mut exact: HashMap<String, Vec<(usize, usize, How)>> = HashMap::new();
        for (c, indexed) in columns.iter().enumerate() {
            for (v, value) in indexed.values.iter().enumerate() {
                exact
                    .entry(normal(value))
                    .or_default()
                    .push((c, v, How::Same));
            }
            for (word, value) in &indexed.also {
                if let Some(v) = indexed.values.iter().position(|kept| kept == value) {
                    exact
                        .entry(normal(word))
                        .or_default()
                        .push((c, v, How::Also));
                }
            }
        }
        Self { columns, exact }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty()
    }

    #[must_use]
    pub fn columns(&self) -> &[Indexed] {
        &self.columns
    }

    /// The values `words` name exactly (or by another word), without a
    /// scan: what the composer underlines as it is typed.
    #[must_use]
    pub fn exactly(&self, words: &str) -> Vec<Hit<'_>> {
        self.exact
            .get(&normal(words))
            .map_or_else(Vec::new, |found| {
                found
                    .iter()
                    .filter_map(|&(c, v, how)| self.hit(c, v, how))
                    .collect()
            })
    }

    /// The values a filter's `words` name: exactly or by another word if
    /// any do, else close spellings, at most `most`. Any run of the words
    /// may be the value: "the clothing category" names Clothing.
    #[must_use]
    pub fn find(&self, words: &str, most: usize) -> Vec<Hit<'_>> {
        let said = normal(words);
        let said: Vec<&str> = said.split(' ').filter(|w| !w.is_empty()).collect();
        let runs: Vec<String> = (1..=said.len().min(4))
            .rev()
            .flat_map(|n| said.windows(n).map(|w| w.join(" ")).collect::<Vec<_>>())
            .collect();
        let exact: Vec<Hit<'_>> = runs.iter().flat_map(|run| self.exactly(run)).collect();
        if !exact.is_empty() {
            return dedup(exact, most);
        }
        let runs = &runs;
        let close_ones = self.columns.iter().enumerate().flat_map(|(c, indexed)| {
            indexed
                .values
                .iter()
                .enumerate()
                .filter_map(move |(v, value)| {
                    let value_normal = normal(value);
                    let long_enough = value_normal.chars().count() >= 4;
                    (long_enough && runs.iter().any(|run| close(run, &value_normal)))
                        .then(|| self.hit(c, v, How::Close))
                        .flatten()
                })
        });
        dedup(close_ones.collect(), most)
    }

    fn hit(&self, c: usize, v: usize, how: How) -> Option<Hit<'_>> {
        let indexed = self.columns.get(c)?;
        Some(Hit {
            table: &indexed.table,
            column: &indexed.column,
            value: indexed.values.get(v)?,
            how,
        })
    }

    /// Whether `table.column` is kept as a complete list.
    #[must_use]
    pub fn complete(&self, table: &Name, column: &str) -> bool {
        self.columns
            .iter()
            .any(|c| c.complete && &c.table == table && &*c.column == column)
    }
}

fn dedup(mut hits: Vec<Hit<'_>>, most: usize) -> Vec<Hit<'_>> {
    let mut seen: Vec<(&Name, &str, &str)> = Vec::new();
    hits.retain(|hit| {
        let key = (hit.table, hit.column, hit.value);
        let fresh = !seen.contains(&key);
        seen.push(key);
        fresh
    });
    hits.truncate(most);
    hits
}

/// A value as it is kept: trimmed, and cut to [`MAX_CHARS`]; `None` for
/// an empty one.
#[must_use]
pub fn kept(value: &str) -> Option<Box<str>> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(match value.char_indices().nth(MAX_CHARS) {
        Some((at, _)) => value.get(..at).unwrap_or(value).into(),
        None => value.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values() -> Values {
        Values::new(vec![
            Indexed {
                table: Name::new("public", "product_categories"),
                column: "name".into(),
                values: vec![
                    "Clothing".into(),
                    "Shoes".into(),
                    "T-Shirts".into(),
                    "Sportswear".into(),
                ],
                also: vec![("garments".into(), "Clothing".into())],
                complete: false,
            },
            Indexed {
                table: Name::new("public", "orders"),
                column: "channel".into(),
                values: vec!["web".into(), "app".into(), "store".into()],
                also: Vec::new(),
                complete: true,
            },
        ])
    }

    #[test]
    fn a_filters_words_find_the_value_however_it_is_written() {
        let values = values();
        let found = values.find("the clothing category", 5);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].value, found[0].how), ("Clothing", How::Same));
        assert_eq!(values.find("tshirts", 5)[0].value, "T-Shirts");
        assert_eq!(values.find("garments", 5)[0].how, How::Also);
        let typo = values.find("sportwear", 5);
        assert_eq!((typo[0].value, typo[0].how), ("Sportswear", How::Close));
        assert_eq!(values.find("athleisure", 5), Vec::new());
        assert!(values.complete(&Name::new("public", "orders"), "channel"));
    }

    #[test]
    fn exact_matches_need_no_scan_and_long_values_are_cut() {
        let values = values();
        assert_eq!(values.exactly("Web").len(), 1);
        assert_eq!(values.exactly("we"), Vec::new());
        assert_eq!(kept(&"x".repeat(200)).unwrap().chars().count(), MAX_CHARS);
        assert!(kept("   ").is_none());
    }
}
