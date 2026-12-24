//! What a person's own queries say about their tables: joins they write
//! (`o.customer_id = c.id`) and flags they always leave out (`NOT
//! o.is_test`). Read from history on this Mac, statement by statement,
//! forgiving of SQL it doesn't follow: what it can't resolve to a table
//! and column in the catalog, it skips.

use std::collections::BTreeMap;

use sequelizer_context::{Catalog, Name, Table};

use crate::Dialect;
use crate::dialect::rules;
use crate::lex::{TokenKind, tokens};
use crate::scope::{Sig, Statement};

/// A statement is read only up to this length.
const LONGEST: usize = 16 * 1024;
/// A join is learned once written in this many statements.
const JOIN_FROM: u32 = 2;
/// A filter is learned once written in this many statements…
const FILTER_FROM: u32 = 3;
/// …and in at least this share (out of 100) of those reading the table.
const FILTER_SHARE: u32 = 60;

/// A join the person wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedJoin {
    pub table: Name,
    pub column: Box<str>,
    pub to: Name,
    pub to_column: Box<str>,
    /// In how many statements.
    pub times: u32,
}

/// A flag the person leaves out: `keep` is true for the rows they keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedFilter {
    pub table: Name,
    pub column: Box<str>,
    pub keep: Box<str>,
    /// In how many statements, of how many that read the table.
    pub times: u32,
    pub of: u32,
}

/// What the statements teach.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Learned {
    pub joins: Vec<LearnedJoin>,
    pub filters: Vec<LearnedFilter>,
}

/// The table a column reference names: by its qualifier, or the one
/// table in scope with such a column.
pub(crate) fn owner<'c>(
    statement: &Statement<'c>,
    at: usize,
    qualifier: Option<&str>,
    column: &str,
) -> Option<&'c Table> {
    let rules = statement.rules();
    let levels = statement.levels(at);
    // The innermost level first: a subquery's alias hides an outer one.
    for level in levels.iter().rev() {
        let ctes = statement.ctes(level, &[]);
        let refs = statement.refs(level, &ctes);
        let tables: Vec<&Table> = refs
            .iter()
            .filter(|r| qualifier.is_none_or(|q| r.handle().is_some_and(|h| rules.same(h, q))))
            .filter_map(|r| statement.table(r.schema.as_deref(), r.table.as_deref()?))
            .filter(|t| t.columns.iter().any(|c| rules.same(&c.name, column)))
            .collect();
        match tables.as_slice() {
            [one] => return Some(one),
            [] => {}
            // Unqualified and more than one has it: ambiguous.
            _ => return None,
        }
    }
    None
}

/// A column reference starting at `i`: `[qualifier .] column`, and the
/// index after it.
pub(crate) fn column_at<'s>(
    sigs: &'s [Sig<'_>],
    i: usize,
) -> Option<(Option<&'s str>, &'s str, usize)> {
    let first = sigs.get(i).filter(|s| s.is_name())?;
    if sigs.get(i + 1).is_some_and(|s| s.is(".")) {
        let second = sigs.get(i + 2).filter(|s| s.is_name())?;
        // `schema.table.column` is rare in conditions: not followed.
        if sigs.get(i + 3).is_some_and(|s| s.is(".")) {
            return None;
        }
        return Some((Some(&first.name), &second.name, i + 3));
    }
    Some((None, &first.name, i + 1))
}

/// The column's own spelling in the catalog.
fn spelled<'c>(table: &'c Table, column: &str, dialect: Dialect) -> Option<&'c str> {
    let rules = rules(dialect);
    table
        .columns
        .iter()
        .find(|c| rules.same(&c.name, column))
        .map(|c| &*c.name)
}

/// Joins and filters in one statement.
type Seen = (
    Vec<(Name, Box<str>, Name, Box<str>)>,
    Vec<(Name, Box<str>)>,
    Vec<Name>,
);

/// Every table a statement reads, at any level, each once.
fn tables_read(statement: &Statement<'_>) -> Vec<Name> {
    let sigs = &statement.sigs;
    let mut read: Vec<Name> = (0..sigs.len())
        .filter(|&i| sigs.get(i).is_some_and(|s| s.is("(")))
        .map(|p| p + 1)
        .chain(std::iter::once(0))
        .flat_map(|at| {
            statement
                .levels(at)
                .into_iter()
                .last()
                .map_or_else(Vec::new, |level| {
                    let ctes = statement.ctes(&level, &[]);
                    statement
                        .refs(&level, &ctes)
                        .iter()
                        .filter_map(|r| {
                            statement
                                .table(r.schema.as_deref(), r.table.as_deref()?)
                                .map(|t| t.name.clone())
                        })
                        .collect::<Vec<_>>()
                })
        })
        .collect();
    read.sort();
    read.dedup();
    read
}

fn one(dialect: Dialect, text: &str, catalog: &Catalog, search_path: &[&str]) -> Seen {
    let rules = rules(dialect);
    let sigs: Vec<Sig<'_>> = tokens(dialect, text)
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| Sig::new(rules, text, &t))
        .collect();
    let statement = Statement::new(rules, sigs, catalog, search_path);
    let sigs = &statement.sigs;
    let mut joins = Vec::new();
    let mut flags = Vec::new();
    let read = tables_read(&statement);
    let boolean = |table: &Table, column: &str| {
        table
            .columns
            .iter()
            .any(|c| rules.same(&c.name, column) && c.type_name.eq_ignore_ascii_case("boolean"))
    };
    let mut i = 0;
    while i < sigs.len() {
        // `NOT [q.]flag`
        if sigs.get(i).is_some_and(|s| s.is_kw("not"))
            && let Some((q, c, after)) = column_at(sigs, i + 1)
            && !sigs
                .get(after)
                .is_some_and(|s| s.is(".") || s.is("(") || s.is_kw("in") || s.is_kw("exists"))
            && let Some(table) = owner(&statement, i + 1, q, c)
            && boolean(table, c)
            && let Some(column) = spelled(table, c, dialect)
        {
            flags.push((table.name.clone(), column.into()));
            i = after;
            continue;
        }
        if let Some((q, c, after)) = column_at(sigs, i) {
            let next = sigs.get(after);
            // `[q.]a = [r.]b`
            if next.is_some_and(|s| s.is("="))
                && let Some((q2, c2, end)) = column_at(sigs, after + 1)
                && q.is_some()
                && q2.is_some()
                && let (Some(left), Some(right)) = (
                    owner(&statement, i, q, c),
                    owner(&statement, after + 1, q2, c2),
                )
                && left.name != right.name
                && let (Some(lc), Some(rc)) =
                    (spelled(left, c, dialect), spelled(right, c2, dialect))
            {
                // The side whose column is the other's key is reached.
                let (from, fc, to, tc) = if rules.same(lc, "id") {
                    (right, rc, left, lc)
                } else {
                    (left, lc, right, rc)
                };
                joins.push((from.name.clone(), fc.into(), to.name.clone(), tc.into()));
                i = end;
                continue;
            }
            // `[q.]flag = false`, `[q.]flag IS false`, `[q.]flag IS NOT true`
            let is_false = match (next, sigs.get(after + 1), sigs.get(after + 2)) {
                (Some(op), Some(not), Some(v)) if op.is_kw("is") && not.is_kw("not") => {
                    v.is_kw("true")
                }
                (Some(op), Some(v), _) if op.is("=") || op.is_kw("is") => v.is_kw("false"),
                _ => false,
            };
            if is_false
                && let Some(table) = owner(&statement, i, q, c)
                && boolean(table, c)
                && let Some(column) = spelled(table, c, dialect)
            {
                flags.push((table.name.clone(), column.into()));
            }
            i = after;
            continue;
        }
        i += 1;
    }
    joins.sort();
    joins.dedup();
    flags.sort();
    flags.dedup();
    (joins, flags, read)
}

/// What `statements` (newest first or not: order doesn't matter) teach
/// about `catalog`'s tables: joins written in at least two, flags left
/// out in at least three and in most of those reading the table. Joins a
/// foreign key declares are left out: the catalog says them.
#[must_use]
pub fn learn(
    dialect: Dialect,
    statements: &[&str],
    catalog: &Catalog,
    search_path: &[&str],
) -> Learned {
    let mut joins: BTreeMap<(Name, Box<str>, Name, Box<str>), u32> = BTreeMap::new();
    let mut flags: BTreeMap<(Name, Box<str>), u32> = BTreeMap::new();
    let mut reads: BTreeMap<Name, u32> = BTreeMap::new();
    for text in statements {
        let Some(text) = text.get(..text.len().min(LONGEST)).or(Some(text)) else {
            continue;
        };
        let (j, f, r) = one(dialect, text, catalog, search_path);
        for join in j {
            *joins.entry(join).or_default() += 1;
        }
        for flag in f {
            *flags.entry(flag).or_default() += 1;
        }
        for table in r {
            *reads.entry(table).or_default() += 1;
        }
    }
    let declared = |from: &Name, column: &str, to: &Name| {
        catalog.get(from).is_some_and(|t| {
            t.references
                .iter()
                .any(|r| r.target == *to && r.columns.iter().any(|c| &**c == column))
        })
    };
    Learned {
        joins: joins
            .into_iter()
            .filter(|((from, column, to, _), times)| {
                *times >= JOIN_FROM && !declared(from, column, to)
            })
            .map(|((table, column, to, to_column), times)| LearnedJoin {
                table,
                column,
                to,
                to_column,
                times,
            })
            .collect(),
        filters: flags
            .into_iter()
            .filter_map(|((table, column), times)| {
                let of = reads.get(&table).copied().unwrap_or(times).max(times);
                (times >= FILTER_FROM && times * 100 >= of * FILTER_SHARE).then(|| LearnedFilter {
                    keep: format!("NOT {column}").into(),
                    table,
                    column,
                    times,
                    of,
                })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_context::{Column, Reference};

    use super::*;

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "bigint"),
                    Column::new("is_test", "boolean"),
                ],
            )
            .with_references(vec![Reference::new(
                &["customer_id"],
                Name::new("public", "customers"),
                &["id"],
            )]),
            Table::new(
                Name::new("public", "customers"),
                vec![Column::new("id", "bigint"), Column::new("email", "text")],
            ),
            Table::new(
                Name::new("public", "order_events"),
                vec![Column::new("id", "bigint"), Column::new("ref", "bigint")],
            ),
        ])
    }

    #[test]
    fn joins_and_left_out_flags_are_learned_from_the_persons_statements() {
        let statements = [
            "SELECT * FROM orders o JOIN order_events e ON e.ref = o.id WHERE NOT o.is_test",
            "select count(*) from public.orders AS o join order_events ev on o.id = ev.ref where o.is_test = false",
            "SELECT o.id FROM orders o JOIN customers c ON c.id = o.customer_id WHERE o.is_test IS NOT TRUE",
            "SELECT * FROM orders WHERE is_test IS FALSE AND id > 3",
            "SELECT * FROM orders",
            "SELECT * FROM (SELECT * FROM orders x WHERE NOT x.is_test) s",
            "this isn't SQL at all ((",
        ];
        let learned = learn(Dialect::Postgres, &statements, &catalog(), &["public"]);
        assert_eq!(
            learned.joins,
            vec![LearnedJoin {
                table: Name::new("public", "order_events"),
                column: "ref".into(),
                to: Name::new("public", "orders"),
                to_column: "id".into(),
                times: 2,
            }],
            "customers is a foreign key already"
        );
        assert_eq!(
            learned.filters,
            vec![LearnedFilter {
                table: Name::new("public", "orders"),
                column: "is_test".into(),
                keep: "NOT is_test".into(),
                times: 5,
                of: 6,
            }]
        );
        let few = learn(Dialect::Postgres, &statements[..2], &catalog(), &["public"]);
        assert!(few.filters.is_empty(), "two statements aren't a habit");
    }
}
