//! Keeping personal columns out of what the AI reads.
//!
//! A personal column is one whose comment holds `[pii]`, or one marked
//! personal in Sequelizer ([`Marked`]). When a connection does not send them, every AI read is checked against its own plan, as
//! the server resolved it (`EXPLAIN (VERBOSE, FORMAT JSON)`), and against the table
//! column each result column came from (the server's row description):
//!
//! - a result column that *is* a personal column (by its origin, or because
//!   the plan's output names it bare) is withheld: left out, or redacted;
//! - a personal column worked into anything else that reaches the result
//!   (an expression, an aggregate, a join key, a whole-row reference, a
//!   subquery's output) is refused, since its value would leak through;
//! - a personal column in a filter, a join or index condition, a sort or a
//!   grouping is refused: none of them sends its value, but a model can
//!   learn it a question at a time (`WHERE email LIKE 'a%'`);
//! - calling a function defined in the database, or one of an extension
//!   not known to be harmless, is refused, since a function's body is not in the plan and
//!   can read anything;
//! - reading `pg_statistic` or `pg_statistic_ext_data` (and so `pg_stats`
//!   and `pg_stats_ext`) is refused, since their common values can be
//!   personal.
//!
//! A materialized view built from a personal column has every column
//! counted as personal: it holds copies, without the comment. A table
//! copied from one (`CREATE TABLE … AS`) can't be told apart; comment its
//! columns too.

use sequelizer_engine::json::{self, Scalar, Value};
use sequelizer_engine::{Marked, Personal};
use tokio_postgres::Row;

use crate::ai::{Refused, Rows};

/// Every column commented `[pii]`, or named in the parameters (schemas,
/// tables and columns, as [`Names`] holds them), with its table's oid and its number,
/// and the same column of every partition and child table below it: a
/// plan scans the partitions, never the commented parent. One catalog
/// read; these catalogs are readable by every login.
pub(crate) const COLUMNS: &str = "\
WITH RECURSIVE edges (parent, pname, child, cname) AS ( \
SELECT i.inhparent, a.attname, i.inhrelid, a.attname \
FROM pg_catalog.pg_inherits i \
JOIN pg_catalog.pg_attribute a ON a.attrelid = i.inhparent AND a.attnum > 0 AND NOT a.attisdropped \
UNION ALL \
SELECT pa.attrelid, pa.attname, ma.attrelid, ma.attname \
FROM pg_catalog.pg_depend d \
JOIN pg_catalog.pg_attribute pa ON pa.attrelid = d.refobjid AND pa.attnum = d.refobjsubid \
JOIN pg_catalog.pg_rewrite r ON r.oid = d.objid \
JOIN pg_catalog.pg_class m ON m.oid = r.ev_class AND m.relkind = 'm' \
JOIN pg_catalog.pg_attribute ma ON ma.attrelid = m.oid AND ma.attnum > 0 AND NOT ma.attisdropped \
WHERE d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass \
AND d.refclassid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.refobjsubid > 0), \
pii (rel, name) AS ( \
SELECT a.attrelid, a.attname \
FROM pg_catalog.pg_description d \
JOIN pg_catalog.pg_attribute a ON a.attrelid = d.objoid AND a.attnum = d.objsubid \
WHERE d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.objsubid > 0 \
AND NOT a.attisdropped AND d.description ILIKE '%[pii]%' \
UNION \
SELECT a.attrelid, a.attname \
FROM unnest($1::pg_catalog.text[], $2::pg_catalog.text[], $3::pg_catalog.text[]) AS m (nsp, rel, col) \
JOIN pg_catalog.pg_namespace n ON n.nspname = m.nsp \
JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = m.rel \
JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attname = m.col \
AND a.attnum > 0 AND NOT a.attisdropped \
UNION \
SELECT e.child, e.cname FROM pii JOIN edges e ON e.parent = pii.rel AND e.pname = pii.name) \
SELECT n.nspname, c.relname, a.attname, a.attrelid, a.attnum \
FROM pii \
JOIN pg_catalog.pg_attribute a ON a.attrelid = pii.rel AND a.attname = pii.name AND NOT a.attisdropped \
JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace";

/// Functions whose work a plan doesn't show, by schema and name: those
/// defined in the database, and those of extensions but for the ones known
/// neither to run SQL given as text nor to reach another server (`crosstab`
/// does the first, `http_get` the second). An extension's own version of a
/// function the system has (`orafce`'s `round`) isn't told apart by its
/// name, so it passes. Names only, one catalog read.
pub(crate) const FUNCTIONS: &str = "\
SELECT DISTINCT n.nspname, p.proname \
FROM pg_catalog.pg_proc p \
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') \
AND n.nspname NOT LIKE 'pg\\_%' \
AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d \
WHERE d.classid = 'pg_catalog.pg_proc'::pg_catalog.regclass \
AND d.objid = p.oid AND d.deptype = 'e' \
AND (EXISTS (SELECT 1 FROM pg_catalog.pg_proc own \
WHERE own.proname = p.proname AND own.pronamespace = 'pg_catalog'::pg_catalog.regnamespace) \
OR EXISTS (SELECT 1 FROM pg_catalog.pg_extension x WHERE x.oid = d.refobjid AND x.extname IN (\
'plpgsql', 'pg_trgm', 'citext', 'hstore', 'ltree', 'intarray', 'cube', 'earthdistance', 'seg', \
'isn', 'unaccent', 'fuzzystrmatch', 'uuid-ossp', 'pgcrypto', 'btree_gin', 'btree_gist', 'bloom', \
'pg_stat_statements', 'postgis', 'vector', 'halfvec', 'h3', 'hll', 'tdigest', 'topn', 'ip4r', \
'semver', 'pg_uuidv7', 'timescaledb', 'timescaledb_toolkit'))))";

/// The rows of [`FUNCTIONS`], as `(schema, name)`. A row that does not
/// read is skipped, as in [`columns`].
pub(crate) fn functions(rows: &[Row]) -> Vec<(Box<str>, Box<str>)> {
    rows.iter()
        .filter_map(|row| {
            Some((
                row.try_get::<_, &str>(0).ok()?.into(),
                row.try_get::<_, &str>(1).ok()?.into(),
            ))
        })
        .collect()
}

/// The marked columns' names, as [`COLUMNS`] takes them.
#[derive(Debug)]
pub(crate) struct Names<'m> {
    pub schemas: Vec<&'m str>,
    pub tables: Vec<&'m str>,
    pub columns: Vec<&'m str>,
}

impl<'m> Names<'m> {
    pub(crate) fn of(marked: &'m Marked) -> Self {
        let all = marked.columns();
        Self {
            schemas: all.iter().map(|c| &*c.schema).collect(),
            tables: all.iter().map(|c| &*c.table).collect(),
            columns: all.iter().map(|c| &*c.column).collect(),
        }
    }
}

/// One personal column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Column {
    schema: Box<str>,
    table: Box<str>,
    name: Box<str>,
    oid: u32,
    number: i16,
}

impl Column {
    fn shown(&self) -> Box<str> {
        format!("{}.{}", self.table, self.name).into_boxed_str()
    }
}

/// The rows of [`COLUMNS`]. A row that does not read is skipped: it can only
/// make the check stricter by being there, never by being absent, and the
/// query names its own columns.
pub(crate) fn columns(rows: &[Row]) -> Vec<Column> {
    rows.iter()
        .filter_map(|row| {
            Some(Column {
                schema: row.try_get::<_, &str>(0).ok()?.into(),
                table: row.try_get::<_, &str>(1).ok()?.into(),
                name: row.try_get::<_, &str>(2).ok()?.into(),
                oid: row.try_get(3).ok()?,
                number: row.try_get(4).ok()?,
            })
        })
        .collect()
}

/// The result columns to withhold: their places and their names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Withheld {
    columns: Vec<(usize, Box<str>)>,
}

impl Withheld {
    fn from(personal: &[Column], chosen: Vec<(usize, usize)>) -> Self {
        Self {
            columns: chosen
                .into_iter()
                .filter_map(|(index, at)| personal.get(at).map(|c| (index, c.shown())))
                .collect(),
        }
    }

    /// Leaves the withheld columns out, or redacts them.
    pub(crate) fn apply(&self, rows: Rows, personal: Personal) -> Rows {
        if self.columns.is_empty() {
            return rows;
        }
        let withheld: Box<[Box<str>]> = self.columns.iter().map(|(_, name)| name.clone()).collect();
        let is_withheld = |index: usize| self.columns.iter().any(|(at, _)| *at == index);
        match personal {
            Personal::Sent => rows,
            Personal::Redacted => Rows {
                rows: rows
                    .rows
                    .into_iter()
                    .map(|row| {
                        row.into_iter()
                            .enumerate()
                            .map(|(index, value)| match value {
                                Some(_) if is_withheld(index) => Some("<redacted>".into()),
                                value => value,
                            })
                            .collect()
                    })
                    .collect(),
                withheld,
                ..rows
            },
            Personal::Never => Rows {
                columns: keep(rows.columns.into_vec(), is_withheld),
                rows: rows
                    .rows
                    .into_iter()
                    .map(|row| keep(row.into_vec(), is_withheld))
                    .collect(),
                withheld,
                ..rows
            },
        }
    }
}

fn keep<T>(values: Vec<T>, is_withheld: impl Fn(usize) -> bool) -> Box<[T]> {
    values
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !is_withheld(*index))
        .map(|(_, value)| value)
        .collect()
}

/// The plan [`withhold`] judges, a line for each thing it says, read from
/// `EXPLAIN (VERBOSE, FORMAT JSON)`. The written plan breaks its lines at
/// the line breaks of the query's own text and names, so what follows one
/// could pass for anything, or for nothing; here each value is told whole.
/// `None` where it isn't a plan, or reads something it doesn't name (a
/// foreign server's own join, a cluster's shards): nothing can be said of
/// that one.
pub(crate) fn told(document: &str) -> Option<Vec<Box<str>>> {
    let document = json::read(document)?;
    let mut lines = Vec::new();
    node(document.list().first()?.get("Plan")?, true, &mut lines)?;
    Some(lines)
}

/// What names a node or its place, which no value of a row is in. A table
/// may well be called what a personal column is.
const NAMES: &[&str] = &[
    "Plans",
    "Node Type",
    "Parent Relationship",
    "Subplan Name",
    "Schema",
    "Relation Name",
    "Function Name",
    "Table Function Name",
    "CTE Name",
    "Tuplestore Name",
    "Index Name",
    "Alias",
];

fn node(plan: &Value, is_top: bool, lines: &mut Vec<Box<str>>) -> Option<()> {
    let Value::Object(members) = plan else {
        return None;
    };
    let said = |key: &str| plan.get(key).and_then(Value::text);
    let kind = said("Node Type")?;
    let arrow = if is_top { "" } else { "->  " };
    let named = said("Relation Name").or_else(|| said("Function Name"));
    if named.is_none() && matches!(kind, "Foreign Scan" | "Custom Scan") {
        return None;
    }
    if let (Some(schema), Some(name)) = (said("Schema"), named) {
        let on = format!("{kind} on {}.{}", spelled(schema), spelled(name));
        let alias = said("Alias").unwrap_or(name);
        lines.push(on_one_line(&format!("{arrow}{on} {}", spelled(alias))));
        // Quoted as well: a keyword is, in what the plan says of it.
        let quoted = alias.replace('"', "\"\"");
        lines.push(on_one_line(&format!("  also {on} \"{quoted}\"")));
    } else {
        lines.push(format!("{arrow}{kind}").into());
    }
    // An `InitPlan` or a `SubPlan`, or whose CTE this is.
    lines.extend(said("Subplan Name").map(on_one_line));
    for (key, value) in members {
        if !NAMES.contains(&&**key) {
            labelled(key, value, lines);
        }
    }
    plan.get("Plans")
        .map_or(&[][..], Value::list)
        .iter()
        .try_for_each(|child| node(child, false, lines))
}

/// What a node says of itself under `key`, however deep it is.
fn labelled(key: &str, value: &Value, lines: &mut Vec<Box<str>>) {
    match value {
        Value::One(Scalar::Text(text)) => lines.push(on_one_line(&format!("  {key}: {text}"))),
        Value::One(_) => {}
        Value::List(values) => {
            let texts: Vec<&str> = values.iter().filter_map(Value::text).collect();
            if texts.len() == values.len() {
                lines.push(on_one_line(&format!("  {key}: {}", texts.join(", "))));
            } else {
                for value in values {
                    labelled(key, value, lines);
                }
            }
        }
        Value::Object(members) => {
            for (key, value) in members {
                labelled(key, value, lines);
            }
        }
    }
}

fn on_one_line(text: &str) -> Box<str> {
    text.replace(['\n', '\r'], " ").into()
}

/// Decides which result columns to withhold, or refuses the query.
/// `origins` is each result column's table oid and column number, where
/// the server knows it.
///
/// A value reaches the result only through the top node's output. Below
/// it, scans list every column whether used or not, and joins, sorts and
/// filters use values without passing them on; only a node that makes new
/// columns from others (a subquery or CTE scan, a function scan, an
/// `InitPlan` or `SubPlan`, a set operation or a partitioned table's Append)
/// can carry a personal value up under another name, so with one of those
/// in the plan no personal column may appear below it. That refuses
/// selecting a personal column of a partitioned table even plainly:
/// stricter than needed, never looser.
pub(crate) fn withhold(
    plan: &[Box<str>],
    personal: &[Column],
    functions: &[(Box<str>, Box<str>)],
    origins: &[Option<(u32, i16)>],
) -> Result<Withheld, Refused> {
    if personal.is_empty() {
        return Ok(Withheld::default());
    }
    // `pg_statistic_ext_data` too, by its prefix.
    if plan
        .iter()
        .any(|line| line.contains("pg_catalog.pg_statistic"))
    {
        return Err(Refused::Statistics);
    }
    if let Some(function) = called(plan, functions) {
        return Err(Refused::Function(function));
    }
    let tokens = tokens(&scans(plan), personal);
    let mentioned = |text: &str| tokens.iter().find(|token| token.in_text(text));
    // Conditions, keys and sorts: every labelled line but the outputs.
    if let Some(token) = plan.iter().skip(1).find_map(|line| {
        let (label, rest) = line.trim_start().split_once(": ")?;
        (label != "Output" && !label.starts_with("->")).then_some(())?;
        mentioned(rest)
    }) {
        return Err(Refused::Condition(shown(personal, token)));
    }
    let bare = |token: &Token, item: &str| {
        !token.whole_row && token.text.iter().any(|t| *t == item.trim())
    };
    let by_origin: Vec<(usize, usize)> = origins
        .iter()
        .enumerate()
        .filter_map(|(index, origin)| {
            let (oid, number) = (*origin)?;
            personal
                .iter()
                .position(|c| c.oid == oid && c.number == number)
                .map(|at| (index, at))
        })
        .collect();
    let below = plan
        .iter()
        .skip(1)
        .filter_map(|line| output(line))
        .find_map(|list| items(list).into_iter().find_map(mentioned));
    let Some(top) = top_output(plan) else {
        // A top node that lists no output (an Append): nothing can be
        // traced, so nothing personal may be in the plan at all.
        return match below {
            Some(token) => Err(refused(personal, token)),
            None => Ok(Withheld::from(personal, by_origin)),
        };
    };
    let top = items(top);
    // The result columns come first; any more items are sort keys, which
    // are not sent.
    let mut chosen = by_origin;
    for (index, item) in top.iter().take(origins.len()).enumerate() {
        if let Some(token) = mentioned(item) {
            if !bare(token, item) {
                return Err(refused(personal, token));
            }
            chosen.push((index, token.column));
        }
    }
    let derives = plan.iter().any(|line| {
        [
            "Subquery Scan",
            "CTE Scan",
            "Function Scan",
            "InitPlan",
            "SubPlan",
            "Values Scan",
            "WorkTable Scan",
            // Set operations and partitions: rows from each branch come
            // out under the first branch's (or the parent's) names.
            "Append",
            "SetOp",
            "Recursive Union",
        ]
        .iter()
        .any(|node| line.contains(node))
    });
    if derives && let Some(token) = below {
        return Err(refused(personal, token));
    }
    chosen.sort_unstable();
    chosen.dedup_by_key(|(index, _)| *index);
    Ok(Withheld::from(personal, chosen))
}

/// The output of the plan's first node: the `Output:` line that follows it
/// before any child (`->`).
fn top_output(plan: &[Box<str>]) -> Option<&str> {
    plan.iter()
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with("->"))
        .find_map(|line| output(line))
}

fn shown(personal: &[Column], token: &Token) -> Box<str> {
    personal
        .get(token.column)
        .map_or_else(|| "a personal column".into(), Column::shown)
}

/// The first function of `functions` the plan calls, as `schema.name`:
/// spelled `name(`, `schema.name(` (either quoted or not), or scanned
/// (`Function Scan on schema.name`).
pub(crate) fn called(plan: &[Box<str>], functions: &[(Box<str>, Box<str>)]) -> Option<Box<str>> {
    functions.iter().find_map(|(schema, name)| {
        let names = [spelled(name), format!("\"{}\"", name.replace('"', "\"\""))];
        let hit = plan.iter().any(|line| {
            names.iter().any(|spelling| {
                line.match_indices(spelling.as_str()).any(|(at, _)| {
                    let before = line.get(..at).and_then(|b| b.chars().next_back());
                    let after = line.get(at + spelling.len()..).unwrap_or("");
                    let starts = before.is_none_or(|c| !is_word(c) && c != '"');
                    let scanned = line.contains("Function Scan on ")
                        && line
                            .get(..at)
                            .is_some_and(|b| b.ends_with(&format!("{}.", spelled(schema))));
                    starts && (after.starts_with('(') || scanned)
                })
            })
        });
        hit.then(|| format!("{schema}.{name}").into())
    })
}

/// A name as the plan prints it: bare if it needs no quotes.
fn spelled(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$');
    if plain {
        name.to_owned()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn refused(personal: &[Column], token: &Token) -> Refused {
    let name = shown(personal, token);
    if token.whole_row {
        Refused::Personal(format!("a whole row holding {name}").into())
    } else {
        Refused::Personal(name)
    }
}

/// How the plan can spell one personal column: `ref.col` or `col`, quoted
/// or not, or `ref.*` for a whole row of its table.
#[derive(Debug)]
struct Token {
    text: Vec<String>,
    /// Index into the personal columns.
    column: usize,
    whole_row: bool,
}

impl Token {
    fn in_text(&self, text: &str) -> bool {
        self.text.iter().any(|token| mentions(text, token))
    }
}

/// Every spelling of every personal column through every scan's name.
fn tokens(scans: &[Scan<'_>], personal: &[Column]) -> Vec<Token> {
    scans
        .iter()
        .flat_map(|scan| {
            personal
                .iter()
                .enumerate()
                .filter(|(_, c)| *c.schema == *scan.schema && *c.table == *scan.table)
                .flat_map(move |(at, c)| {
                    let quoted = format!("\"{}\"", c.name.replace('"', "\"\""));
                    [
                        Token {
                            // Unqualified too: a plan over one relation
                            // leaves the table's name off its columns.
                            text: vec![
                                format!("{}.{}", scan.name, c.name),
                                format!("{}.{quoted}", scan.name),
                                c.name.to_string(),
                                quoted,
                            ],
                            column: at,
                            whole_row: false,
                        },
                        Token {
                            text: vec![format!("{}.*", scan.name)],
                            column: at,
                            whole_row: true,
                        },
                    ]
                })
        })
        .collect()
}

/// A table the plan scans: its schema and name, and the name the plan
/// calls it by, as printed (quoted if it needed quotes).
#[derive(Debug, PartialEq, Eq)]
struct Scan<'p> {
    schema: String,
    table: String,
    name: &'p str,
}

/// The tables scanned: lines like `Seq Scan on public.customers c` or
/// `Index Scan using customers_pkey on public.customers`. Scans of
/// subqueries and CTEs name no schema and are skipped.
fn scans(plan: &[Box<str>]) -> Vec<Scan<'_>> {
    plan.iter()
        .filter_map(|line| {
            let (node, rest) = line.split_once(" on ")?;
            if !node.contains("Scan") || node.contains(':') {
                return None;
            }
            let ((schema, schema_len), after) = identifier(rest)?;
            let after = after.strip_prefix('.')?;
            let ((table, _), after) = identifier(after)?;
            // The table's name as printed, quotes and all.
            let printed_table = rest.get(schema_len + 1..rest.len() - after.len())?;
            let after_space = after.trim_start();
            let name = if after_space.is_empty() || after_space.starts_with('(') {
                printed_table
            } else {
                let (_, end) = identifier(after_space)?;
                after_space.get(..after_space.len() - end.len())?
            };
            Some(Scan {
                schema,
                table,
                name,
            })
        })
        .collect()
}

/// One identifier at the start of `text`, quoted or bare: its value, how
/// many bytes it took, and the rest.
fn identifier(text: &str) -> Option<((String, usize), &str)> {
    if let Some(quoted) = text.strip_prefix('"') {
        let mut value = String::new();
        let mut chars = quoted.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            if c == '"' {
                if chars.peek().is_some_and(|(_, next)| *next == '"') {
                    chars.next();
                    value.push('"');
                } else {
                    let taken = at + 2;
                    return Some(((value, taken), text.get(taken..)?));
                }
            } else {
                value.push(c);
            }
        }
        None
    } else {
        let end = text.find(|c: char| !is_word(c)).unwrap_or(text.len());
        if end == 0 {
            return None;
        }
        Some(((text.get(..end)?.to_owned(), end), text.get(end..)?))
    }
}

const fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// The list after `Output:` on a plan line.
fn output(line: &str) -> Option<&str> {
    line.trim_start().strip_prefix("Output: ")
}

/// An output list's items: split at commas outside brackets and quotes.
fn items(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut quote, mut start) = (0_i32, None::<char>, 0_usize);
    for (at, c) in list.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                parts.extend(list.get(start..at));
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.extend(list.get(start..));
    parts.into_iter().map(str::trim).collect()
}

/// Whether `text` mentions `token` as a whole reference, not as part of a
/// longer name.
fn mentions(text: &str, token: &str) -> bool {
    text.match_indices(token).any(|(at, _)| {
        let before = text.get(..at).and_then(|s| s.chars().next_back());
        let after = text.get(at + token.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(|c| is_word(c) || c == '.' || c == '"')
            && !after.is_some_and(|c| is_word(c) || c == '"')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(lines: &[&str]) -> Vec<Box<str>> {
        lines.iter().map(|&l| Box::from(l)).collect()
    }

    fn email() -> Vec<Column> {
        vec![Column {
            schema: "public".into(),
            table: "customers".into(),
            name: "email".into(),
            oid: 100,
            number: 3,
        }]
    }

    fn rows(columns: &[&str], values: &[&[Option<&str>]]) -> Rows {
        Rows {
            columns: columns.iter().map(|&c| Box::from(c)).collect(),
            rows: values
                .iter()
                .map(|row| row.iter().map(|v| v.map(Box::from)).collect())
                .collect(),
            more: false,
            withheld: Box::default(),
        }
    }

    #[test]
    fn scans_name_their_tables_and_what_the_plan_calls_them() {
        let lines = plan(&[
            "Hash Join  (cost=1.04..2.10 rows=1 width=40)",
            "  ->  Seq Scan on public.customers c  (cost=0.00..1.01 rows=1 width=36)",
            "  ->  Index Scan using orders_pkey on sales.orders  (cost=0.1..8 rows=1 width=8)",
            "  ->  Seq Scan on public.\"Order Items\" \"oi x\"  (cost=0.00..1 rows=1 width=8)",
            "  ->  CTE Scan on recent  (cost=0.00..1 rows=1 width=8)",
            "        Output: c.email",
        ]);
        let found = scans(&lines);
        assert_eq!(found.len(), 3);
        assert_eq!(
            (
                found[0].schema.as_str(),
                found[0].table.as_str(),
                found[0].name
            ),
            ("public", "customers", "c")
        );
        assert_eq!(
            (found[1].table.as_str(), found[1].name),
            ("orders", "orders")
        );
        assert_eq!(
            (found[2].table.as_str(), found[2].name),
            ("Order Items", "\"oi x\"")
        );
    }

    #[test]
    fn a_personal_column_selected_plainly_is_withheld() {
        let lines = plan(&[
            "Seq Scan on public.customers c  (cost=0.00..1.01 rows=1 width=68)",
            "  Output: c.id, c.email",
        ]);
        let withheld = withhold(&lines, &email(), &[], &[Some((100, 1)), Some((100, 3))]).unwrap();
        assert_eq!(withheld.columns, vec![(1, Box::from("customers.email"))]);
        let read = rows(
            &["id", "email"],
            &[&[Some("1"), Some("a@x.com")], &[Some("2"), None]],
        );
        let never = withheld.apply(read.clone(), Personal::Never);
        assert_eq!(&*never.columns, &[Box::from("id")]);
        assert_eq!(never.rows[0].len(), 1);
        assert_eq!(&*never.withheld, &[Box::from("customers.email")]);
        let redacted = withheld.apply(read, Personal::Redacted);
        assert_eq!(redacted.rows[0][1].as_deref(), Some("<redacted>"));
        assert_eq!(redacted.rows[1][1], None);
    }

    #[test]
    fn a_view_of_a_personal_column_is_withheld_by_the_plan() {
        // The view's column has the view as its origin; the plan shows it.
        let lines = plan(&[
            "Seq Scan on public.customers  (cost=0.00..1.01 rows=1 width=36)",
            "  Output: customers.email",
        ]);
        let withheld = withhold(&lines, &email(), &[], &[Some((900, 1))]).unwrap();
        assert_eq!(withheld.columns.len(), 1);
    }

    #[test]
    fn a_personal_column_worked_into_the_result_is_refused() {
        for lines in [
            [
                "Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
                "  Output: lower(c.email)",
            ],
            [
                "Aggregate  (cost=1 rows=1 width=8)",
                "  Output: count(DISTINCT c.email)",
            ],
            [
                "Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
                "  Output: row_to_json(c.*)",
            ],
        ] {
            let lines = plan(&[
                lines[0],
                lines[1],
                "  ->  Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
            ]);
            assert!(
                withhold(&lines, &email(), &[], &[None]).is_err(),
                "{lines:?}"
            );
        }
    }

    #[test]
    fn a_plan_over_one_table_leaves_names_unqualified() {
        let lines = plan(&[
            "Seq Scan on public.customers  (cost=0.00..22.75 rows=850 width=64)",
            "  Output: lower(email), id",
        ]);
        assert!(withhold(&lines, &email(), &[], &[None, Some((100, 1))]).is_err());
        let plain = plan(&[
            "Seq Scan on public.customers  (cost=0.00..22.75 rows=850 width=64)",
            "  Output: id, email",
        ]);
        let withheld = withhold(&plain, &email(), &[], &[Some((100, 1)), Some((100, 3))]).unwrap();
        assert_eq!(withheld.columns.len(), 1);
    }

    #[test]
    fn a_personal_value_renamed_below_the_top_is_refused() {
        let lines = plan(&[
            "Subquery Scan on x  (cost=1 rows=1 width=32)",
            "  Output: x.m",
            "  ->  Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
            "        Output: c.email",
        ]);
        assert_eq!(
            withhold(&lines, &email(), &[], &[None]),
            Err(Refused::Personal("customers.email".into()))
        );
    }

    #[test]
    fn a_join_on_a_personal_column_is_refused() {
        // It passes no value, but which rows match reveals them.
        let lines = plan(&[
            "Hash Join  (cost=1 rows=1 width=8)",
            "  Output: o.id",
            "  Hash Cond: (o.email = c.email)",
            "  ->  Seq Scan on public.orders o  (cost=0 rows=1 width=40)",
            "        Output: o.id, o.email",
            "  ->  Hash  (cost=1 rows=1 width=32)",
            "        Output: c.email",
            "        ->  Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
            "              Output: c.email",
        ]);
        assert_eq!(
            withhold(&lines, &email(), &[], &[None]),
            Err(Refused::Condition("customers.email".into()))
        );
    }

    #[test]
    fn an_untraceable_top_refuses_anything_personal() {
        let lines = plan(&[
            "Append  (cost=0 rows=2 width=32)",
            "  ->  Seq Scan on public.customers  (cost=0 rows=1 width=32)",
            "        Output: customers.name",
            "  ->  Seq Scan on public.customers customers_1  (cost=0 rows=1 width=32)",
            "        Output: customers_1.email",
        ]);
        assert!(withhold(&lines, &email(), &[], &[None]).is_err());
    }

    #[test]
    fn filters_joins_and_sort_keys_on_a_personal_column_are_refused() {
        // Each reveals values a question at a time.
        let filtered = plan(&[
            "Aggregate  (cost=1 rows=1 width=8)",
            "  Output: count(*)",
            "  ->  Seq Scan on public.customers c  (cost=0 rows=1 width=0)",
            "        Filter: (c.email ~~ 'a%'::text)",
        ]);
        assert_eq!(
            withhold(&filtered, &email(), &[], &[None]),
            Err(Refused::Condition("customers.email".into()))
        );
        let sorted = plan(&[
            "Sort  (cost=1 rows=1 width=36)",
            "  Output: c.id, c.email",
            "  Sort Key: c.email",
            "  ->  Seq Scan on public.customers c  (cost=0 rows=1 width=36)",
            "        Output: c.id, c.email",
        ]);
        assert!(matches!(
            withhold(&sorted, &email(), &[], &[Some((100, 1))]),
            Err(Refused::Condition(_))
        ));
        let joined = plan(&[
            "Hash Join  (cost=1 rows=1 width=8)",
            "  Output: o.id",
            "  Hash Cond: (o.contact = c.email)",
            "  ->  Seq Scan on public.orders o  (cost=0 rows=1 width=40)",
            "        Output: o.id, o.contact",
            "  ->  Hash  (cost=1 rows=1 width=32)",
            "        Output: c.email",
            "        ->  Seq Scan on public.customers c  (cost=0 rows=1 width=32)",
            "              Output: c.email",
        ]);
        assert!(matches!(
            withhold(&joined, &email(), &[], &[None]),
            Err(Refused::Condition(_))
        ));
        // A filter on another column is fine, the scan's full output too.
        let other = plan(&[
            "Seq Scan on public.customers c  (cost=0 rows=1 width=8)",
            "  Output: c.id",
            "  Filter: (c.id > 5)",
        ]);
        assert!(withhold(&other, &email(), &[], &[None]).is_ok());
    }

    #[test]
    fn the_databases_own_functions_are_refused() {
        let functions = [
            ("public".into(), "contact_of".into()),
            ("app".into(), "Mixed".into()),
        ];
        let called_plan = plan(&[
            "Seq Scan on public.orders o  (cost=0 rows=1 width=32)",
            "  Output: public.contact_of(o.customer_id)",
        ]);
        assert_eq!(
            withhold(&called_plan, &email(), &functions, &[None]),
            Err(Refused::Function("public.contact_of".into()))
        );
        let bare = plan(&[
            "Result  (cost=0 rows=1 width=32)",
            "  Output: contact_of(1)",
        ]);
        assert!(withhold(&bare, &email(), &functions, &[None]).is_err());
        let quoted = plan(&[
            "Function Scan on app.\"Mixed\" m  (cost=0 rows=1 width=32)",
            "  Output: m.x",
        ]);
        assert!(withhold(&quoted, &email(), &functions, &[None]).is_err());
        // A longer name, or a column called the same, is not a call.
        let lookalike = plan(&[
            "Seq Scan on public.orders o  (cost=0 rows=1 width=32)",
            "  Output: my_contact_of(o.id), o.contact_of",
        ]);
        assert!(withhold(&lookalike, &email(), &functions, &[None]).is_ok());
        // Nothing personal in the database: functions are fine.
        assert!(withhold(&called_plan, &[], &functions, &[None]).is_ok());
    }

    #[test]
    fn common_values_are_refused_when_anything_is_personal() {
        let lines = plan(&["Seq Scan on pg_catalog.pg_statistic s  (cost=0 rows=1 width=32)"]);
        assert_eq!(
            withhold(&lines, &email(), &[], &[None]),
            Err(Refused::Statistics)
        );
        assert!(withhold(&lines, &[], &[], &[None]).is_ok());
    }

    #[test]
    fn a_line_break_in_the_querys_text_hides_nothing() {
        let document = |item: &str, alias: &str| {
            format!(
                r#"[{{"Plan": {{"Node Type": "Seq Scan", "Relation Name": "customers",
                "Schema": "public", "Alias": "{alias}", "Plan Rows": 8,
                "Output": ["{item}"], "Filter": "(id > 1)"}}}}]"#
            )
        };
        let judged = |item, alias| {
            let lines = told(&document(item, alias)).unwrap();
            withhold(&lines, &email(), &[], &[None])
        };
        assert!(judged(r"('\n'::text || c.email)", "c").is_err());
        assert!(judged(r#"lower(\"user\".email)"#, "user").is_err());
        assert!(judged(r#"lower(\"a\nb\".email)"#, r"a\nb").is_err());
        assert!(judged("c.id", "c").is_ok());
        // Another server's own join says no table: nothing can be said of it.
        let foreign = r#"[{"Plan": {"Node Type": "Foreign Scan", "Output": ["(max(email))"],
            "Relations": "Aggregate on (public.customers)"}}]"#;
        assert_eq!(told(foreign), None);
    }

    #[test]
    fn longer_names_are_not_mentions() {
        assert!(mentions("lower(c.email)", "c.email"));
        assert!(!mentions("c.email_hash", "c.email"));
        assert!(!mentions("cc.email", "c.email"));
        assert!(!mentions("x.c.email", "c.email"));
        assert_eq!(
            items("a, f(b, c), 'x, y', d"),
            vec!["a", "f(b, c)", "'x, y'", "d"]
        );
    }
}
