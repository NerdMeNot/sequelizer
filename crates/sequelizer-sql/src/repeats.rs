//! Totals that count rows more than once: `sum(o.total)` over orders
//! joined to their lines adds each order's total once a line. Judged from
//! the foreign keys the catalog declares and the joins people keep where it
//! declares none (a lake has no keys); any other is never guessed at.

use std::ops::Range;

use sequelizer_context::facts::Facts;
use sequelizer_context::{Catalog, Name, Table};

use crate::Dialect;
use crate::blanks::with_blanks;
use crate::dialect::rules;
use crate::learn::{column_at, owner};
use crate::scope::Statement;
use crate::uses::named_at;

/// The figures a repeated row makes wrong; the smallest and the largest
/// stay as they are.
const ADDS_UP: [&str; 3] = ["sum", "avg", "count"];

/// A figure over rows a join may repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repeat {
    /// As the statement writes it: `sum(o.total)`.
    pub figure: Box<str>,
    /// Whose rows it is over.
    pub table: Name,
    /// The table that has many rows for one of those.
    pub by: Name,
}

/// One side of `a.x = b.y`.
type Side<'c> = (&'c Table, Box<str>);

/// The figures of `sql` whose rows a join may count more than once, each
/// once, in the order written. `known` is what is known of the tables.
#[must_use]
pub fn repeats(
    dialect: Dialect,
    sql: &str,
    catalog: &Catalog,
    known: &[(Name, Facts)],
    search_path: &[&str],
) -> Vec<Repeat> {
    let sigs = with_blanks(dialect, sql);
    let statement = Statement::new(rules(dialect), sigs, catalog, search_path);
    let count = statement.sigs.len();
    let mut found: Vec<Repeat> = Vec::new();
    for at in 0..count {
        let Some((figure, args)) = adds_up(&statement, sql, at) else {
            continue;
        };
        let levels = statement.levels(at);
        let Some(level) = levels.last() else {
            continue;
        };
        let Some(tables) = joined(&statement, &levels, level) else {
            continue;
        };
        let equal = equalities(&statement, level);
        let owners = owners(&statement, args);
        let repeated: Option<Vec<&Name>> = owners
            .iter()
            .map(|table| repeated_by(&statement, table, &tables, &equal, known))
            .collect();
        // One owner whose rows aren't repeated tells every row apart:
        // quantity (a line's) times price (its product's).
        if let (Some(table), Some(by)) =
            (owners.first(), repeated.as_deref().and_then(<[_]>::first))
        {
            let repeat = Repeat {
                figure: figure.into(),
                table: table.name.clone(),
                by: (*by).clone(),
            };
            if !found.contains(&repeat) {
                found.push(repeat);
            }
        }
    }
    found
}

/// The figure called at `at`, as written, and where its arguments are;
/// `None` for one a repeated row doesn't change, or that counts rows.
fn adds_up<'s>(
    statement: &Statement<'_>,
    sql: &'s str,
    at: usize,
) -> Option<(&'s str, Range<usize>)> {
    let name = statement.sig(at)?;
    if !ADDS_UP
        .iter()
        .any(|adds| name.name.eq_ignore_ascii_case(adds))
        || !statement.sig(at + 1)?.is("(")
    {
        return None;
    }
    let close = statement.closing(at + 1)?;
    let first = statement.sig(at + 2)?;
    let window = statement
        .sig(close + 1)
        .is_some_and(|sig| sig.is_kw("over"));
    if first.is_kw("distinct") || first.is("*") || window {
        return None;
    }
    let figure = sql.get(name.range.start..statement.sig(close)?.range.end)?;
    Some((figure, at + 2..close))
}

/// The tables the query at `level` joins; `None` where there is one, or
/// one is there twice (its columns can't be told apart by table).
fn joined<'c>(
    statement: &Statement<'c>,
    levels: &[Range<usize>],
    level: &Range<usize>,
) -> Option<Vec<&'c Table>> {
    let named = named_at(statement, levels);
    let mut tables: Vec<&Table> = Vec::new();
    for read in statement.refs(level, &named) {
        let Some(name) = read.table.as_deref() else {
            continue;
        };
        let hidden = read.schema.is_none()
            && named
                .iter()
                .any(|cte| statement.rules().same(&cte.name, name));
        let Some(table) = statement
            .table(read.schema.as_deref(), name)
            .filter(|_| !hidden)
        else {
            continue;
        };
        if tables.iter().any(|other| other.name == table.name) {
            return None;
        }
        tables.push(table);
    }
    (tables.len() > 1).then_some(tables)
}

/// The tables whose columns are named in `args`, each once.
fn owners<'c>(statement: &Statement<'c>, args: Range<usize>) -> Vec<&'c Table> {
    let mut found: Vec<&Table> = Vec::new();
    let mut at = args.start;
    while at < args.end {
        let Some((qualifier, column, after)) = column_at(&statement.sigs, at) else {
            at += 1;
            continue;
        };
        if let Some(table) = owner(statement, at, qualifier, column)
            && !found.iter().any(|other| other.name == table.name)
        {
            found.push(table);
        }
        at = after;
    }
    found
}

/// Every `a.x = b.y` of the query at `level`, not of those inside it.
fn equalities<'c>(statement: &Statement<'c>, level: &Range<usize>) -> Vec<(Side<'c>, Side<'c>)> {
    let sigs = &statement.sigs;
    level
        .clone()
        .filter_map(|at| {
            let (left, column, after) = column_at(sigs, at)?;
            if !sigs.get(after)?.is("=") || statement.levels(at).last() != Some(level) {
                return None;
            }
            let (right, other, _) = column_at(sigs, after + 1)?;
            Some((
                (owner(statement, at, left, column)?, column.into()),
                (owner(statement, after + 1, right, other)?, other.into()),
            ))
        })
        .collect()
}

/// The table that has many rows for one of `table`'s, however many joins
/// away; `None` where nothing repeats them.
fn repeated_by<'c>(
    statement: &Statement<'c>,
    table: &Table,
    tables: &[&'c Table],
    equal: &[(Side<'c>, Side<'c>)],
    known: &[(Name, Facts)],
) -> Option<&'c Name> {
    let held = |(many, from): (&Table, &str), (one, to): (&Table, &str)| {
        equal.iter().any(|(left, right)| {
            let is = |side: &Side<'_>, table: &Table, column: &str| {
                side.0.name == table.name && statement.rules().same(&side.1, column)
            };
            (is(left, many, from) && is(right, one, to))
                || (is(right, many, from) && is(left, one, to))
        })
    };
    let joins = |many: &Table, one: &Table| {
        many.references
            .iter()
            .filter(|reference| reference.target == one.name)
            .any(|reference| {
                reference
                    .columns
                    .iter()
                    .zip(&reference.target_columns)
                    .all(|(from, to)| held((many, from), (one, to)))
            })
            || known
                .iter()
                .filter(|(name, _)| *name == many.name)
                .any(|(_, facts)| {
                    facts.joins.iter().any(|join| {
                        // A column no two rows share repeats nothing.
                        let alone = matches!(&*facts.per, [only] if *only == join.column);
                        join.to == one.name
                            && !alone
                            && held((many, &join.column), (one, &join.to_column))
                    })
                })
    };
    let mut reached: Vec<&Name> = vec![&table.name];
    let mut next: Vec<&Table> = vec![table];
    while let Some(here) = next.pop() {
        for there in tables {
            if reached.contains(&&there.name) {
                continue;
            }
            if joins(there, here) {
                return Some(&there.name);
            }
            if joins(here, there) {
                reached.push(&there.name);
                next.push(there);
            }
        }
    }
    None
}
