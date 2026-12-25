//! The query that tries a team's word: a measure's figure, or how many
//! rows a condition keeps. A word is one expression
//! (`sum(orders.total) where paid_at is not null`), so where it reads from
//! is worked out from the names in it.

use sequelizer_context::{Catalog, Table};

use crate::Dialect;
use crate::blanks::{next_clause, with_blanks};
use crate::complete::quote_name_in;
use crate::lex::TokenKind;
use crate::scope::Sig;

/// Functions that make one figure of many rows.
const AGGREGATES: [&str; 9] = [
    "sum",
    "count",
    "avg",
    "min",
    "max",
    "percentile_cont",
    "percentile_disc",
    "bool_or",
    "bool_and",
];

/// How a word is tried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trial {
    /// It comes to one figure.
    Figure { sql: String },
    /// It keeps some of a table's rows.
    Rows { sql: String, table: Box<str> },
}

impl Trial {
    #[must_use]
    pub fn sql(&self) -> &str {
        match self {
            Self::Figure { sql } | Self::Rows { sql, .. } => sql,
        }
    }
}

/// The query that tries `word`; `None` where the names in it don't say
/// which one table it is about.
#[must_use]
pub fn trial(dialect: Dialect, word: &str, catalog: &Catalog) -> Option<Trial> {
    let sigs = with_blanks(dialect, word);
    let first = sigs.first()?;
    // A blank has no value here.
    if sigs.iter().any(|sig| sig.kind == TokenKind::Parameter) {
        return None;
    }
    if first.is_kw("select") || first.is_kw("with") {
        return Some(Trial::Figure { sql: word.into() });
    }
    if next_clause(&sigs, 0, &["from"]).is_some() {
        return Some(Trial::Figure {
            sql: format!("SELECT {word}"),
        });
    }
    let table = table_of(&sigs, catalog)?;
    let from = format!(
        "{}.{}",
        quote_name_in(dialect, &table.name.schema),
        quote_name_in(dialect, &table.name.table)
    );
    let clause = next_clause(&sigs, 0, &["where"]).and_then(|at| sigs.get(at));
    let shown = clause.map_or(Some(word), |clause| word.get(..clause.range.start))?;
    let kept = clause.and_then(|clause| word.get(clause.range.end..));
    if sigs
        .iter()
        .enumerate()
        .any(|(at, _)| is_aggregate(&sigs, at))
    {
        let kept = kept.map(|k| format!(" WHERE {}", k.trim()));
        return Some(Trial::Figure {
            sql: format!(
                "SELECT {} FROM {from}{}",
                shown.trim(),
                kept.unwrap_or_default()
            ),
        });
    }
    // "where paid_at is not null" is the condition itself.
    let condition = kept.unwrap_or(shown).trim();
    let bare = shown.trim().is_empty() || kept.is_none();
    (bare && !condition.is_empty()).then(|| Trial::Rows {
        sql: format!("SELECT count(*) FROM {from} WHERE {condition}"),
        // The answer's own name.
        table: table.name.table.clone(),
    })
}

pub(crate) fn is_aggregate(sigs: &[Sig<'_>], at: usize) -> bool {
    let called = sigs.get(at + 1).is_some_and(|next| next.is("("));
    called
        && sigs.get(at).is_some_and(|sig| {
            AGGREGATES
                .iter()
                .any(|name| sig.name.eq_ignore_ascii_case(name))
        })
}

/// The names joined by dots from `at`, and where they end.
fn chain<'s>(sigs: &'s [Sig<'_>], at: usize) -> (Vec<&'s str>, usize) {
    let mut names = Vec::new();
    let mut next = at;
    while let Some(sig) = sigs.get(next).filter(|sig| sig.is_name()) {
        names.push(&*sig.name);
        next += 1;
        if !sigs.get(next).is_some_and(|sig| sig.is(".")) {
            break;
        }
        next += 1;
    }
    (names, next)
}

/// The one table every column named in `sigs` is of: the table they say,
/// else the most read that has them all.
fn table_of<'c>(sigs: &[Sig<'_>], catalog: &'c Catalog) -> Option<&'c Table> {
    let mut said: Vec<(Option<&str>, &str)> = Vec::new();
    let mut bare: Vec<&str> = Vec::new();
    let mut at = 0;
    while at < sigs.len() {
        let (names, end) = chain(sigs, at);
        // A function's name, a type cast to, or `extract`'s part.
        let called = sigs
            .get(end)
            .is_some_and(|sig| sig.is("(") || sig.is_kw("from"))
            || at
                .checked_sub(1)
                .and_then(|before| sigs.get(before))
                .is_some_and(|sig| sig.is("::"));
        match names[..] {
            [schema, table, _] => said.push((Some(schema), table)),
            [table, _] if !called => said.push((None, table)),
            [column] if !called && sigs.get(at).is_some_and(|s| s.kind != TokenKind::Keyword) => {
                bare.push(column);
            }
            _ => {}
        }
        at = end.max(at + 1);
    }
    let has = |table: &Table, column: &str| table.columns.iter().any(|c| *c.name == *column);
    let named = |table: &Table| {
        said.iter().all(|(schema, name)| {
            *table.name.table == **name && schema.is_none_or(|s| *table.name.schema == *s)
        })
    };
    if said.is_empty() && bare.is_empty() {
        return None;
    }
    catalog
        .tables()
        .iter()
        .filter(|table| named(table) && bare.iter().all(|column| has(table, column)))
        .max_by_key(|table| table.uses)
}
