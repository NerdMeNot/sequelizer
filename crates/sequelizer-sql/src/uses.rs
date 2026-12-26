//! Which tables a statement reads, wherever in it: joins, subqueries and
//! the queries a `WITH` names.

use std::ops::Range;

use sequelizer_context::{Catalog, Name};

use crate::Dialect;
use crate::blanks::with_blanks;
use crate::dialect::rules;
use crate::lex::TokenKind;
use crate::scope::{Cte, Statement};

/// The tables of `catalog` that `sql` reads, each once, by name. What isn't
/// in the catalog is left out; `:name` blanks may stand anywhere.
#[must_use]
pub fn tables_in(
    dialect: Dialect,
    sql: &str,
    catalog: &Catalog,
    search_path: &[&str],
) -> Vec<Name> {
    let sigs = with_blanks(dialect, sql);
    tables_read(&Statement::new(rules(dialect), sigs, catalog, search_path))
}

/// What a query can be called by the tables it reads, in the order it
/// names them: `flights`, `flights, airlines`, `flights +2`. `None` where it
/// reads none that is known.
#[must_use]
pub fn called_after(
    dialect: Dialect,
    sql: &str,
    catalog: &Catalog,
    search_path: &[&str],
) -> Option<String> {
    let sigs = with_blanks(dialect, sql);
    // A name with a dot after it is a schema's, or a column's table.
    let at = |table: &str| {
        sigs.iter().enumerate().position(|(at, sig)| {
            *sig.name == *table && sigs.get(at + 1).is_none_or(|next| next.text != ".")
        })
    };
    let mut tables: Vec<(usize, Name)> = tables_in(dialect, sql, catalog, search_path)
        .into_iter()
        .map(|name| (at(&name.table).unwrap_or(usize::MAX), name))
        .collect();
    tables.sort();
    match tables.as_slice() {
        [] => None,
        [(_, one)] => Some(one.table.to_string()),
        [(_, one), (_, two)] => Some(format!("{}, {}", one.table, two.table)),
        [(_, one), rest @ ..] => Some(format!("{} +{}", one.table, rest.len())),
    }
}

/// What `sql` reads that is `there` but not `here`: a table, or a column
/// of one both have.
#[must_use]
pub fn absent(
    dialect: Dialect,
    sql: &str,
    (here, there): (&Catalog, &Catalog),
    search_path: &[&str],
) -> Vec<(Name, Option<Box<str>>)> {
    let sigs = with_blanks(dialect, sql);
    let named: Vec<String> = sigs
        .iter()
        .filter(|sig| {
            matches!(
                sig.kind,
                TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
            )
        })
        .map(|sig| sig.name.to_string())
        .collect();
    let mut gone = Vec::new();
    for name in tables_in(dialect, sql, there, search_path) {
        let Some(own) = here.get(&name) else {
            gone.push((name, None));
            continue;
        };
        let columns = there
            .get(&name)
            .into_iter()
            .flat_map(|table| &table.columns);
        gone.extend(
            columns
                .filter(|column| !own.columns.iter().any(|c| c.name == column.name))
                .filter(|column| named.iter().any(|word| **word == *column.name))
                // The answer's own names.
                .map(|column| (name.clone(), Some(column.name.clone()))),
        );
    }
    gone
}

/// The table a statement changes, as it names it (`sales.orders`), quotes
/// taken off; `None` for one that changes no rows.
#[must_use]
pub fn changed_table(dialect: Dialect, sql: &str) -> Option<Box<str>> {
    let sigs = with_blanks(dialect, sql);
    let mut depth = 0_i32;
    let starts = sigs.iter().position(|sig| {
        depth += match sig.text {
            "(" => 1,
            ")" => -1,
            _ => 0,
        };
        depth == 0
            && ["INSERT", "REPLACE", "UPDATE", "DELETE", "MERGE"]
                .iter()
                .any(|word| sig.text.eq_ignore_ascii_case(word))
    })?;
    let rest = sigs.get(starts + 1..)?;
    // What may stand between: `OR REPLACE INTO`, `FROM`, `ONLY`.
    let between = |text: &str| {
        [
            "OR", "REPLACE", "IGNORE", "ABORT", "FAIL", "ROLLBACK", "INTO", "FROM", "ONLY",
        ]
        .iter()
        .any(|word| text.eq_ignore_ascii_case(word))
    };
    let named = rest.iter().skip_while(|sig| between(sig.text));
    let mut name = String::new();
    for sig in named {
        let after_dot = name.is_empty() || name.ends_with('.');
        match (sig.text, after_dot) {
            (".", false) => name.push('.'),
            (_, true) => name.push_str(&sig.name),
            _ => break,
        }
    }
    (!name.is_empty()).then(|| name.into())
}

/// The same, of a statement already taken apart.
pub(crate) fn tables_read(statement: &Statement<'_>) -> Vec<Name> {
    let sigs = &statement.sigs;
    let starts = std::iter::once(0).chain(
        (0..sigs.len())
            .filter(|&i| statement.is_query_paren(i))
            .map(|paren| paren + 1),
    );
    let mut read: Vec<Name> = starts
        .flat_map(|at| {
            let levels = statement.levels(at);
            let Some(level) = levels.last() else {
                return Vec::new();
            };
            let named = named_at(statement, &levels);
            statement
                .refs(level, &named)
                .iter()
                .filter_map(|r| {
                    let table = r.table.as_deref()?;
                    // A name a WITH defines hides the table called the same.
                    let hidden = r.schema.is_none()
                        && named
                            .iter()
                            .any(|cte| statement.rules().same(&cte.name, table));
                    let found = statement.table(r.schema.as_deref(), table);
                    // The answer's own name.
                    found.filter(|_| !hidden).map(|found| found.name.clone())
                })
                .collect()
        })
        .collect();
    read.sort();
    read.dedup();
    read
}

/// The names each `WITH` around the innermost of `levels` gives it: its own,
/// and of an outer one those defined before it. A query being defined sees
/// its own name only in a `WITH RECURSIVE`; without it, that is the table.
pub(crate) fn named_at<'a>(statement: &Statement<'a>, levels: &[Range<usize>]) -> Vec<Cte<'a>> {
    let outer = levels.windows(2).flat_map(|pair| {
        let [outer, inner] = pair else {
            return Vec::new();
        };
        let mut named = statement.ctes(&(outer.start..inner.start), &[]);
        let word = |at: usize, word| statement.sig(at).is_some_and(|sig| sig.is_kw(word));
        let before = inner.start.saturating_sub(2);
        let defines = word(before, "as") || word(before, "materialized");
        if defines && !word(outer.start + 1, "recursive") {
            named.pop();
        }
        named
    });
    let own = levels
        .last()
        .map_or_else(Vec::new, |level| statement.ctes(level, &[]));
    outer.chain(own).collect()
}
