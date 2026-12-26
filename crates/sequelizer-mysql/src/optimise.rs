//! The facts Optimise works from: the heaviest statements' plans, what
//! they look for, and their tables. Costs are worked out here, in one
//! measure for both servers and the one the findings use, since theirs
//! differ. How few rows a condition keeps, for a column no index says it
//! of, is told from a thousand of the table's rows.

use std::collections::{BTreeMap, BTreeSet};

use sequelizer_engine::health::Statement;
pub use sequelizer_engine::optimise::CantTry;
use sequelizer_engine::optimise::{
    Bound, Facts, Finding, Index, NewIndex, Query, Scan, Side, Sorted, Table, What,
};

use crate::keys::{Listed, POINTS, Points, listed, points, points_from};
use crate::lists::{Part, number, owned, text, together};
use crate::object::Figures;
use crate::plan::{Listed as Step, listed_plan};
use crate::sql::{literal, plain_name, whole_table};
use crate::tidy::filled;
use crate::wants::{Known, Want, wants};
use crate::{MAIN, MySql, Result};

mod trial;

/// The statements planned, and the tables looked at, at most.
const PLANNED: usize = 40;
const TABLES: usize = 200;
/// The rows of a table a column's values are told from: half its first,
/// half its last.
const SAMPLED: usize = 1_000;
/// A value longer than this isn't tried.
const LONG: usize = 200;
const PAGE: u64 = 16 * 1024;
/// The most characters an index holds of a column.
const WIDE: u64 = 700;

/// The name an index is made with: `orders_customer_id_placed_idx`, cut
/// to what the server keeps.
#[must_use]
pub fn index_name(table: &str, columns: &[Sorted]) -> String {
    /// Characters.
    const LONGEST: usize = 64 - "_idx".len();
    let mut full = table.to_owned();
    for column in columns {
        full.push('_');
        full.push_str(&column.column);
    }
    let cut: String = full.chars().take(LONGEST).collect();
    cut + "_idx"
}

fn index_on(table: &str, columns: &[Sorted]) -> String {
    let columns: Vec<String> = columns
        .iter()
        .map(|c| {
            format!(
                "{}{}",
                plain_name(&c.column),
                if c.descending { " DESC" } else { "" }
            )
        })
        .collect();
    format!("{} ({})", plain_name(table), columns.join(", "))
}

/// What a person runs to make `index`. The server lets everyone go on
/// reading and writing meanwhile.
#[must_use]
pub fn create_index_sql(_schema: &str, table: &str, index: &NewIndex) -> String {
    format!(
        "CREATE INDEX {}\nON {};",
        plain_name(&index_name(table, &index.columns)),
        index_on(table, &index.columns)
    )
}

fn drop_sql(table: &str, index: &str) -> String {
    format!("DROP INDEX {} ON {};", plain_name(index), plain_name(table))
}

/// What makes `finding` so, for the person to run; none where a query is
/// to be written another way.
#[must_use]
pub fn change_sql(finding: &Finding) -> Option<String> {
    let table = &*finding.table;
    match &finding.what {
        What::Index(index) => Some(create_index_sql(MAIN, table, index)),
        What::Hidden { .. } => None,
        What::Drop { indexes, .. } => {
            let drops: Vec<String> = indexes.iter().map(|i| drop_sql(table, &i.name)).collect();
            Some(drops.join("\n"))
        }
        What::Vacuum { .. } => Some(format!("OPTIMIZE TABLE {};", plain_name(table))),
    }
}

/// What undoes `finding`'s change, for the person to run.
#[must_use]
pub fn undo_sql(finding: &Finding) -> Option<String> {
    match &finding.what {
        What::Index(index) => Some(drop_sql(
            &finding.table,
            &index_name(&finding.table, &index.columns),
        )),
        What::Drop { indexes, .. } => {
            let again: Vec<String> = indexes
                .iter()
                .map(|index| format!("{};", index.definition))
                .collect();
            Some(again.join("\n"))
        }
        What::Hidden { .. } | What::Vacuum { .. } => None,
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts for an estimate: past 2^52 the last digits don't matter"
)]
const fn float(count: u64) -> f64 {
    count as f64
}

/// Some of the values of a table's column, sorted, one for each row.
type Samples = BTreeMap<(Box<str>, Box<str>), Vec<Box<str>>>;

/// One end of ranges a tenth of the values long, as many as are tried, or
/// the values themselves, the commonest first.
fn to_try(sample: &[Box<str>], side: Side) -> Vec<&str> {
    const RUNS: usize = 20;
    if side == Side::Equal {
        let mut each: Vec<(usize, &str)> = sample
            .chunk_by(|a, b| a == b)
            .filter_map(|same| Some((same.len(), &**same.first()?)))
            .collect();
        each.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
        return each
            .into_iter()
            .take(RUNS)
            .map(|(_, value)| value)
            .collect();
    }
    let tenth = sample.len() / 10;
    let starts = sample.len() - tenth;
    (0..RUNS)
        .filter_map(|run| {
            let from = (run * sample.len().div_ceil(15).max(1)).checked_rem(starts)?;
            let at = if side == Side::From {
                from
            } else {
                from + tenth
            };
            sample.get(at.min(sample.len() - 1)).map(|value| &**value)
        })
        .collect()
}

/// The share of a table's rows one value of a column keeps.
fn share(sample: Option<&Vec<Box<str>>>, rows: f64) -> f64 {
    let Some(sample) = sample.filter(|sample| !sample.is_empty()) else {
        return 0.005;
    };
    let all = float(sample.len().try_into().unwrap_or(u64::MAX));
    let distinct = sample.chunk_by(|a, b| a == b).count();
    let distinct = float(distinct.try_into().unwrap_or(u64::MAX));
    if distinct > all * 0.9 {
        // As good as one a row.
        1.0 / rows.max(1.0)
    } else {
        1.0 / distinct
    }
}

/// How many rows of a table what is wanted of it keeps.
fn kept(want: &Want, samples: &Samples, rows: f64) -> f64 {
    let mut left = rows;
    for bound in &want.equals {
        let key = (want.table.clone(), bound.column.clone()); // looked up by both
        left *= share(samples.get(&key), rows);
    }
    let mut ranges: BTreeMap<&str, usize> = BTreeMap::new();
    for bound in &want.ranges {
        *ranges.entry(&bound.column).or_default() += 1;
    }
    for ends in ranges.values() {
        left *= if *ends > 1 { 0.005 } else { 1.0 / 3.0 };
    }
    if !want.hidden.is_empty() {
        left *= 0.005;
    }
    left.max(1.0).min(rows)
}

/// What it costs to read a table once: whole, or `rows` of it through an
/// index.
fn cost(table: &Table, whole: bool, rows: f64) -> f64 {
    let pages = float(table.pages);
    if whole {
        float(table.rows).mul_add(0.01, pages)
    } else {
        rows.min(pages).mul_add(4.0, rows * 0.015)
    }
}

/// A server's tables as Optimise needs them.
struct Read {
    tables: Vec<Table>,
    known: Vec<Known>,
    counted: Option<f64>,
}

impl MySql {
    /// The facts Optimise works from: `statements`, most time first, as
    /// counted over `span` seconds in which every statement took
    /// `busy_ms`. One that can't be planned (its text cut short) keeps
    /// its times and has no scans.
    pub fn optimise(&self, statements: &[Statement], span: f64, busy_ms: f64) -> Result<Facts> {
        let asked: Vec<&Statement> = statements.iter().take(PLANNED).collect();
        let Read {
            tables,
            known,
            counted,
        } = self.tables_of(&asked)?;
        let wanted: Vec<Vec<Want>> = asked.iter().map(|s| wants(&s.query, &known)).collect();
        let samples = self.samples(&tables, wanted.iter().flatten())?;
        let mut queries = Vec::with_capacity(statements.len());
        for (at, statement) in statements.iter().enumerate() {
            let wants = wanted.get(at).map_or_default(Vec::as_slice);
            let plan = if wants.is_empty() {
                Vec::new()
            } else {
                self.plan_for_some(&statement.query, wants, &samples)?
            };
            let (cost, scans) = scans(&plan, wants, &tables, &samples);
            queries.push(Query {
                given: Vec::new(),
                id: statement.id,
                login: statement.login.clone(), // the facts outlive the reading
                sql: statement.query.clone(),
                calls: statement.calls,
                total_ms: statement.total_ms,
                cost,
                scans,
            });
        }
        Ok(Facts {
            span,
            busy_ms,
            queries,
            tables,
            counted,
        })
    }

    /// The plan of a statement with its parameters filled in with values
    /// its columns hold; none where the server can't make one.
    fn plan_for_some(&self, sql: &str, wants: &[Want], samples: &Samples) -> Result<Vec<Step>> {
        let values = first_values(wants, samples);
        let pages = pages(sql);
        // What no column says is a number, or else a day.
        for other in ["1", "2020-01-01"] {
            let filled = filled(sql, |n| {
                let own = values.get(&n).copied();
                own.or_else(|| pages.get(&n).copied()).or(Some(other))
            });
            match listed_plan(&self.side, &filled) {
                Err(error) if error.lost() => return Err(error),
                Ok(plan) if plan.iter().any(|step| step.table.is_some()) => return Ok(plan),
                _ => {}
            }
        }
        Ok(Vec::new())
    }

    /// The tables named in `statements`, without their indexes.
    fn named_in(&self, statements: &[&Statement]) -> Result<Vec<Table>> {
        let words: BTreeSet<String> = statements
            .iter()
            .flat_map(|s| {
                s.query
                    .split(|c: char| !(c.is_alphanumeric() || "_$".contains(c)))
            })
            .map(str::to_lowercase)
            .collect();
        let rows = self.side.rows(
            "SELECT TABLE_NAME, TABLE_ROWS, DATA_LENGTH, INDEX_LENGTH \
             FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE'",
        )?;
        Ok(rows
            .iter()
            .filter(|row| {
                let name = text(row, 0).to_lowercase();
                // One with a space in it is named by its parts.
                let mut parts = name.split(|c: char| !(c.is_alphanumeric() || "_$".contains(c)));
                parts.all(|part| words.contains(part))
            })
            .take(TABLES)
            .map(|row| {
                let bytes = number(row, 2).unwrap_or(0);
                Table {
                    schema: MAIN.into(),
                    name: text(row, 0).into(),
                    rows: number(row, 1).unwrap_or(0),
                    bytes: bytes + number(row, 3).unwrap_or(0),
                    pages: bytes / PAGE,
                    ..Table::default()
                }
            })
            .collect())
    }

    /// The tables named in `statements`, and all that is known of them.
    fn tables_of(&self, statements: &[&Statement]) -> Result<Read> {
        let mut tables = self.named_in(statements)?;
        if tables.is_empty() {
            return Ok(Read {
                tables,
                known: Vec::new(),
                counted: None,
            });
        }
        let names: Vec<String> = tables.iter().map(|table| literal(&table.name)).collect();
        let of = format!(
            "TABLE_SCHEMA = DATABASE() AND TABLE_NAME IN ({})",
            names.join(", ")
        );
        let mut index_columns = self.index_columns();
        index_columns.push("TABLE_NAME");
        let parts = [
            Part::new(
                &[
                    "TABLE_NAME",
                    "COLUMN_NAME",
                    "DATA_TYPE",
                    "CHARACTER_MAXIMUM_LENGTH",
                ],
                format!("FROM information_schema.COLUMNS WHERE {of}"),
            ),
            Part::new(
                &index_columns,
                format!("FROM information_schema.STATISTICS WHERE {of}"),
            ),
            Part::new(&POINTS, points_from("")),
        ];
        let mut read = together(&self.side, &parts)?.into_iter();
        let (columns, indexes, keys) = (
            read.next().unwrap_or_default(),
            read.next().unwrap_or_default(),
            points(read.next().unwrap_or_default()),
        );
        let (sizes, reads) = (self.index_sizes(None)?, self.index_reads(None)?);
        let mut known = Vec::with_capacity(tables.len());
        for table in &mut tables {
            let name = &*table.name;
            let own = columns.iter().filter(|row| text(row, 0) == name);
            let own: Vec<(Box<str>, bool, u32)> = own
                .filter_map(|row| {
                    let (fits, width) = fits(text(row, 2), number(row, 3));
                    Some((owned(row, 1)?, fits, width))
                })
                .collect();
            let own_indexes = indexes.iter().filter(|row| text(row, 9) == name);
            table.indexes = listed(own_indexes.cloned().collect())
                .into_iter()
                .map(|index| as_index(index, name, &keys, (&sizes, &reads)))
                .collect();
            known.push(Known {
                name: name.into(),
                columns: own.iter().map(|(c, fits, _)| (c.clone(), *fits)).collect(),
            });
            table.widths = own
                .into_iter()
                .map(|(name, _, width)| (name, width))
                .collect();
        }
        // How often each index was read is counted from the server's
        // start, where it is at all.
        let counted = if reads.is_empty() {
            None
        } else {
            let up = self.side.rows("SHOW GLOBAL STATUS LIKE 'Uptime'")?;
            up.first().and_then(|row| number(row, 1))
        };
        Ok(Read {
            tables,
            known,
            counted,
        })
    }

    /// Some of the values of every column a statement holds against
    /// something.
    fn samples<'w>(
        &self,
        tables: &[Table],
        wants: impl Iterator<Item = &'w Want>,
    ) -> Result<Samples> {
        let mut columns: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for want in wants {
            let bounds = want.equals.iter().chain(&want.ranges);
            columns
                .entry(&want.table)
                .or_default()
                .extend(bounds.map(|bound| &*bound.column));
        }
        let mut samples = Samples::new();
        for (table, columns) in columns {
            if columns.is_empty() {
                continue;
            }
            let key = tables.iter().find(|t| *t.name == *table);
            let key = key.and_then(|t| t.indexes.iter().find(|index| &*index.name == "PRIMARY"));
            let names: Vec<String> = columns.iter().map(|column| plain_name(column)).collect();
            let from = format!(
                "SELECT {} FROM {}",
                names.join(", "),
                whole_table(MAIN, table)
            );
            let sql = match key.filter(|key| !key.columns.is_empty()) {
                Some(key) => {
                    let by = |way: &str| {
                        let keys: Vec<String> = key
                            .columns
                            .iter()
                            .map(|column| format!("{}{way}", plain_name(column)))
                            .collect();
                        format!(
                            "({from} ORDER BY {} LIMIT {})",
                            keys.join(", "),
                            SAMPLED / 2
                        )
                    };
                    format!("{} UNION ALL {}", by(""), by(" DESC"))
                }
                None => format!("{from} LIMIT {SAMPLED}"),
            };
            let rows = match self.side.rows(&sql) {
                // A table this login may not read has no values to try.
                Err(error) if !error.lost() => continue,
                rows => rows?,
            };
            for (at, column) in columns.into_iter().enumerate() {
                let mut values: Vec<Box<str>> = rows
                    .iter()
                    .filter_map(|row| owned(row, at))
                    .filter(|value| value.len() <= LONG)
                    .collect();
                values.sort_unstable_by(|a, b| in_order(a, b));
                samples.insert((table.into(), column.into()), values);
            }
        }
        Ok(samples)
    }
}

/// An index of `table`, with how large it is and how often it was read.
fn as_index(
    index: Listed,
    table: &str,
    keys: &[Points],
    (sizes, reads): (&Figures, &Figures),
) -> Index {
    let columns = index.columns();
    // The server wants one for each key that points elsewhere, and won't
    // let go of it.
    let is_for_a_key = keys.iter().any(|key| {
        *key.table == *table && key.columns.iter().zip(&columns).all(|(a, b)| **a == **b)
    });
    let of = |all: &Figures| {
        let found = all
            .iter()
            .find(|(t, i, _)| **t == *table && *i == index.name);
        found.map_or(0, |(_, _, figure)| *figure)
    };
    let is_sorted = &*index.way == "BTREE";
    Index {
        bytes: of(sizes),
        reads: of(reads),
        rule: index.is_unique || is_for_a_key,
        whole: index.is_whole && is_sorted,
        definition: index.statement(table).into(),
        columns: if is_sorted { columns } else { Vec::new() },
        name: index.name,
    }
}

/// Numbers as numbers, anything else as text.
fn in_order(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.total_cmp(&y).then_with(|| a.cmp(b)),
        _ => a.cmp(b),
    }
}

/// Whether an index can be made on a column as it is, and about how wide
/// it is in one.
fn fits(kind: &str, longest: Option<u64>) -> (bool, u32) {
    let kind = kind.to_ascii_lowercase();
    match &*kind {
        "json" | "geometry" | "point" | "linestring" | "polygon" | "vector" => (false, 32),
        _ if kind.ends_with("text") || kind.ends_with("blob") => (false, 64),
        "varchar" | "char" | "varbinary" | "binary" => {
            let longest = longest.unwrap_or(WIDE);
            let width = u32::try_from(longest / 3).unwrap_or(64).clamp(1, 64);
            (longest <= WIDE, width)
        }
        "bigint" | "double" | "datetime" | "decimal" | "timestamp" => (true, 8),
        "enum" | "tinyint" | "year" => (true, 1),
        _ => (true, 4),
    }
}

/// A value for each parameter held against a column.
fn first_values<'s>(wants: &[Want], samples: &'s Samples) -> BTreeMap<u32, &'s str> {
    let mut values = BTreeMap::new();
    for want in wants {
        for bound in want.equals.iter().chain(&want.ranges) {
            let key = (want.table.clone(), bound.column.clone()); // looked up by both
            let first = samples
                .get(&key)
                .and_then(|sample| to_try(sample, bound.side).first().copied());
            if let (Some(number), Some(value)) = (bound.parameter, first) {
                values.entry(number).or_insert(value);
            }
        }
    }
    values
}

/// What to give the parameters that say how many rows to return or skip.
fn pages(sql: &str) -> BTreeMap<u32, &'static str> {
    let words: Vec<&str> = sql
        .split_whitespace()
        .map(|word| word.trim_end_matches([')', ';']))
        .collect();
    let mut pages = BTreeMap::new();
    for (at, word) in words.iter().enumerate() {
        let after = |on: usize| {
            let next = words.get(at + on).copied().unwrap_or_default();
            (
                crate::tidy::parameter(next.trim_end_matches(',')),
                next.ends_with(','),
            )
        };
        if word.eq_ignore_ascii_case("limit") {
            match after(1) {
                // `LIMIT 20, 10` skips first.
                (Some(skipped), true) => {
                    pages.insert(skipped, "0");
                    pages.extend(after(2).0.map(|n| (n, "50")));
                }
                (Some(n), false) => {
                    pages.insert(n, "50");
                }
                _ => {}
            }
        } else if word.eq_ignore_ascii_case("offset") {
            pages.extend(after(1).0.map(|n| (n, "0")));
        }
    }
    pages
}

/// The tables a plan reads, with what is wanted of each, and what it all
/// costs.
fn scans(plan: &[Step], wants: &[Want], tables: &[Table], samples: &Samples) -> (f64, Vec<Scan>) {
    let mut scans = Vec::new();
    let mut all = 0.0;
    // How often a step runs: once for each row those before it in its own
    // query keep; and a query inside another, for each row of that one.
    let mut before: BTreeMap<&str, f64> = BTreeMap::new();
    let mut outer = 1.0_f64;
    for step in plan {
        let Some(called) = step.table.as_deref() else {
            continue;
        };
        let is_dependent = step.what.starts_with("DEPENDENT");
        let start = if is_dependent { outer } else { 1.0 };
        let loops = before.entry(&step.id).or_insert(start);
        let mut same = wants
            .iter()
            .filter(|want| want.alias.eq_ignore_ascii_case(called));
        let Some(want) = same.next() else {
            continue;
        };
        let Some(table) = tables.iter().find(|table| table.name == want.table) else {
            continue;
        };
        let rows = float(table.rows);
        let whole = matches!(&*step.way, "ALL" | "index");
        // Held in memory, a table is read once however many rows meet it.
        let is_joined = step.extra.contains("join buffer");
        let times = if is_joined { start } else { *loops };
        let keeps = kept(want, samples, rows);
        let once = cost(table, &*step.way == "ALL", step.rows);
        all += once * times;
        let kept = if whole { keeps } else { step.rows };
        *loops *= kept.max(1.0);
        if !is_dependent {
            outer = outer.max(*loops);
        }
        // Named twice, it isn't known which of the two this is.
        if same.any(|other| other.table != want.table) {
            continue;
        }
        scans.push(Scan {
            schema: MAIN.into(),
            table: want.table.clone(), // the scan outlives the plan
            whole: whole && step.rows * 2.0 >= rows,
            cost: once,
            kept,
            times,
            equals: want.equals.clone(),
            ranges: want.ranges.clone(),
            order: want.order.clone(),
            through: step.key.clone(),
            backward: step.extra.contains("Backward"),
            hidden: want.hidden.clone(),
        });
    }
    (all, scans)
}

/// A bound's values to try, by its parameter.
fn values_of(bound: &Bound, table: &str, samples: &Samples) -> Vec<Box<str>> {
    let sample = samples.get(&(table.into(), bound.column.clone()));
    let tried = sample.map(|sample| to_try(sample, bound.side));
    tried
        .unwrap_or_default()
        .into_iter()
        .map(Into::into)
        .collect()
}
