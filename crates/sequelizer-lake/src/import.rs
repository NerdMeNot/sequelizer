//! Importing a file's records into a lake's table, so one bad row never
//! stops the others and each says what was wrong with it.
//!
//! The records go, as text, into a temporary table of the session's own.
//! Then `DuckDB` tries every value against its column's type at once, the
//! records that don't fit are set aside, and the rest go in as one
//! statement: one snapshot, and as few files as it can be. A check does
//! all of it and rolls back.

use duckdb::{appender_params_from_iter, types::ToSql};
use sequelizer_engine::filter::Family;
use sequelizer_engine::import::{Imported, Kind, Progress, Record, Rejected, Report, SHOWN};

use crate::catalog::{number, text};
use crate::sql::{literal, name};
use crate::{Lake, Result};

/// One file column and where it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column<'a> {
    /// Its place among the file's fields.
    pub file: usize,
    /// The table column it goes into.
    pub name: &'a str,
    /// That column's type (for a new table, the type to make it with).
    pub type_name: &'a str,
}

/// What to import, and where.
#[derive(Debug, Clone, Copy)]
pub struct Plan<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub columns: &'a [Column<'a>],
    /// Make the table first, from the columns' types.
    pub create: bool,
    /// The table's key, by column name: a record whose key is already
    /// there updates that row. None in a lake, whose tables have none.
    pub key: &'a [&'a str],
}

/// The next batch of records; `None` at the end; why not, when the rest
/// can't be read.
pub type Source<'a> = dyn FnMut() -> Option<std::result::Result<Vec<Record>, Box<str>>> + 'a;

/// The type a new table's column is made with, for what its values look
/// like.
#[must_use]
pub const fn type_for(kind: Kind) -> &'static str {
    match kind {
        Kind::Integer => "INTEGER",
        Kind::BigInteger => "BIGINT",
        // How many decimals a file goes to isn't known; a DECIMAL would
        // round the ones past its scale without a word.
        Kind::Decimal => "DOUBLE",
        Kind::Boolean => "BOOLEAN",
        Kind::Date => "DATE",
        Kind::Timestamp => "TIMESTAMP WITH TIME ZONE",
        Kind::Text => "VARCHAR",
    }
}

/// Whether a column of `type_name` takes values that look like `kind`
/// (text takes anything; a number column takes no words).
#[must_use]
pub fn may_hold(type_name: &str, kind: Kind) -> bool {
    let family = Family::of(type_name);
    let is_text = type_name.starts_with("VARCHAR");
    match kind {
        Kind::Text => !matches!(family, Family::Number | Family::Time | Family::Boolean),
        Kind::Integer | Kind::BigInteger => family == Family::Number || is_text,
        Kind::Decimal => {
            is_text
                || ["DECIMAL", "DOUBLE", "FLOAT"]
                    .iter()
                    .any(|t| type_name.starts_with(t))
        }
        Kind::Boolean => family == Family::Boolean || is_text,
        Kind::Date | Kind::Timestamp => family == Family::Time || is_text,
    }
}

const RECORDS: &str = "temp.main.sqz_import";
const REJECTED: &str = "temp.main.sqz_import_rejected";

/// How reading the records in ended.
enum Read {
    All(u64),
    Stopped,
    Unreadable(Box<str>),
}

impl Lake {
    /// Imports `source`'s records as `plan` says, telling `progress` how
    /// far it has got; it stops, leaving nothing, once that says `false`.
    /// Without `commit` it is only checked.
    pub fn import(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
        commit: bool,
    ) -> Result<Imported> {
        if self.transaction().is_open() {
            return Ok(Imported::InTransaction);
        }
        let imported = self.import_each(plan, source, progress, commit);
        // The session's own, and gone with it if this fails.
        self.person
            .execute_batch(&format!(
                "DROP TABLE IF EXISTS {RECORDS}; DROP TABLE IF EXISTS {REJECTED}"
            ))
            .ok();
        imported
    }

    fn import_each(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
        commit: bool,
    ) -> Result<Imported> {
        let sent = match self.take_in(plan, source, progress)? {
            Read::All(sent) => sent,
            Read::Stopped => return Ok(Imported::Stopped),
            Read::Unreadable(why) => return Ok(Imported::Unreadable(why)),
        };
        let required = if plan.create {
            Vec::new()
        } else {
            self.required(plan)?
        };
        self.person.execute_batch(&rejects_sql(plan, &required))?;
        for rule in self.rules(plan)? {
            self.person.execute_batch(&rule)?;
        }
        if !progress(Progress::Tried {
            done: sent / 2,
            of: sent,
        }) {
            return Ok(Imported::Stopped);
        }
        self.person.execute_batch("BEGIN")?;
        let put = self.put_in(plan);
        let kept = commit
            && progress(Progress::Tried {
                done: sent,
                of: sent,
            });
        let (inserted, updated) = match put {
            Ok(rows) => rows,
            Err(error) => {
                self.person.execute_batch("ROLLBACK").ok();
                return Err(error);
            }
        };
        self.person
            .execute_batch(if kept { "COMMIT" } else { "ROLLBACK" })?;
        if commit && !kept {
            return Ok(Imported::Stopped);
        }
        Ok(Imported::Done(self.report(plan, (inserted, updated))?))
    }

    /// The file's records into a table of the session's own, as text.
    fn take_in(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<Read> {
        let columns: Vec<String> = (0..plan.columns.len())
            .map(|at| format!("c{at} VARCHAR"))
            .collect();
        self.person.execute_batch(&format!(
            "CREATE OR REPLACE TEMP TABLE sqz_import (line UINTEGER, ord UBIGINT, {})",
            columns.join(", ")
        ))?;
        let mut into = self
            .person
            .appender_to_catalog_and_db("sqz_import", "temp", "main")?;
        let mut sent = 0_u64;
        while let Some(batch) = source() {
            let records = match batch {
                Ok(records) => records,
                Err(why) => return Ok(Read::Unreadable(why)),
            };
            for record in &records {
                let fields: Vec<Option<&str>> = plan
                    .columns
                    .iter()
                    // An empty field is NULL.
                    .map(|column| record.get(column.file).filter(|v| !v.is_empty()))
                    .collect();
                let place: [&dyn ToSql; 2] = [&record.line, &sent];
                let fields = fields.iter().map(|field| field as &dyn ToSql);
                into.append_row(appender_params_from_iter(place.into_iter().chain(fields)))?;
                sent += 1;
            }
            if !progress(Progress::Sent(sent)) {
                return Ok(Read::Stopped);
            }
        }
        into.flush()?;
        Ok(Read::All(sent))
    }

    /// Which of the plan's columns may not be empty.
    fn required(&self, plan: &Plan<'_>) -> Result<Vec<usize>> {
        let sql = format!(
            "SELECT column_name FROM duckdb_columns() WHERE database_name = {} \
             AND schema_name = {} AND table_name = {} AND NOT is_nullable",
            literal(&self.alias),
            literal(plan.schema),
            literal(plan.table)
        );
        let required = self.read(&sql, 1)?;
        Ok(plan
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| required.iter().any(|row| text(row, 0) == column.name))
            .map(|(at, _)| at)
            .collect())
    }

    /// The statements that set aside records a file's own rules refuse:
    /// a key met twice in the records or already in the table (unless that
    /// row is to be updated), and one that points at nothing.
    fn rules(&self, plan: &Plan<'_>) -> Result<Vec<String>> {
        if plan.create {
            return Ok(Vec::new());
        }
        let place = |columns: &[Box<str>]| -> Option<Vec<usize>> {
            let at = |name: &str| plan.columns.iter().position(|c| *c.name == *name);
            columns.iter().map(|column| at(column)).collect()
        };
        let keys = self.keys(plan.schema, plan.table)?;
        let primary = keys
            .primary
            .iter()
            .map(|columns| (columns.as_slice(), true));
        let unique = self.unique(plan.schema, plan.table)?;
        let unique = unique.iter().map(|columns| (columns.as_slice(), false));
        let mut rules = Vec::new();
        for (columns, is_primary) in primary.chain(unique) {
            let Some(at) = place(columns) else {
                continue;
            };
            rules.push(repeated(&at));
            if !(is_primary && updates(plan)) {
                let there = Matched {
                    schema: plan.schema,
                    table: plan.table,
                    columns,
                };
                rules.push(there.sets_aside(plan, &at, true));
            }
        }
        for reference in &keys.points_to {
            if let Some(at) = place(&reference.columns)
                && (&*reference.other_schema, &*reference.other_name) != (plan.schema, plan.table)
            {
                let there = Matched {
                    schema: &reference.other_schema,
                    table: &reference.other_name,
                    columns: &reference.other_columns,
                };
                rules.push(there.sets_aside(plan, &at, false));
            }
        }
        Ok(rules)
    }

    /// The records that fit, in one statement; how many went in, and how
    /// many rows they changed instead.
    fn put_in(&self, plan: &Plan<'_>) -> Result<(u64, u64)> {
        let relation = format!("{}.{}", name(plan.schema), name(plan.table));
        if plan.create {
            let columns: Vec<String> = plan
                .columns
                .iter()
                .map(|column| format!("{} {}", name(column.name), column.type_name))
                .collect();
            self.person
                .execute_batch(&format!("CREATE TABLE {relation} ({})", columns.join(", ")))?;
        }
        let names: Vec<String> = plan.columns.iter().map(|c| name(c.name)).collect();
        let values: Vec<String> = plan
            .columns
            .iter()
            .enumerate()
            .map(|(at, column)| format!("CAST(c{at} AS {})", column.type_name))
            .collect();
        let fits = format!("NOT EXISTS (SELECT 1 FROM {REJECTED} e WHERE e.ord = r.ord)");
        let (conflict, updated) = if updates(plan) {
            let sql = format!(
                "SELECT count(*) FROM {RECORDS} r JOIN {relation} t ON {} WHERE {fits}",
                same_key(plan)
            );
            let updated = self.person.query_row(&sql, [], |row| row.get(0))?;
            (on_conflict(plan), updated)
        } else {
            (String::new(), 0)
        };
        let rows = self.person.execute(
            &format!(
                "INSERT INTO {relation} ({}) SELECT {} FROM {RECORDS} r \
                 WHERE {fits} ORDER BY r.ord{conflict}",
                names.join(", "),
                values.join(", ")
            ),
            [],
        )?;
        // One that was all key changed nothing of the row there.
        let rows = u64::try_from(rows).unwrap_or(u64::MAX);
        Ok((rows.saturating_sub(updated), updated.min(rows)))
    }

    fn report(&self, plan: &Plan<'_>, (inserted, updated): (u64, u64)) -> Result<Report> {
        let read = |sql: &str, columns| crate::rows::read_text(&self.person, sql, columns, None);
        let kinds: Vec<(Box<str>, Option<usize>, u64)> = read(
            &format!(
                "SELECT code, col, count(*) FROM {REJECTED} GROUP BY ALL ORDER BY 3 DESC, 1, 2"
            ),
            3,
        )?
        .iter()
        .map(|row| {
            (
                text(row, 0).into(),
                number(row, 1),
                number(row, 2).unwrap_or(0),
            )
        })
        .collect();
        let rejected = read(
            &format!(
                "SELECT line, col, left(value, 200), code FROM {REJECTED} ORDER BY ord LIMIT {SHOWN}"
            ),
            4,
        )?
        .iter()
        .map(|row| {
            let column = number(row, 1);
            let value = row.get(2).and_then(Option::as_deref);
            let type_name = column
                .and_then(|at: usize| plan.columns.get(at))
                .map_or("", |column| column.type_name);
            Rejected {
                line: number(row, 0).unwrap_or(0),
                column,
                value: value.map(Box::from),
                message: match (value, text(row, 3)) {
                    (_, REPEATED) => "the same key as another row".into(),
                    (_, POINTS_NOWHERE) => "it points at a row that isn't there".into(),
                    (Some(value), _) => format!("\"{value}\" can't be read as {type_name}").into(),
                    (None, _) => "the column takes no empty value".into(),
                },
                code: text(row, 3).into(),
            }
        })
        .collect();
        let runs = read(
            &format!(
                "SELECT min(line), max(line) FROM (SELECT line, \
                   ord::BIGINT - row_number() OVER (ORDER BY ord) AS run FROM {REJECTED}) \
                 GROUP BY run ORDER BY 1"
            ),
            2,
        )?
        .iter()
        .filter_map(|row| Some((number(row, 0)?, number(row, 1)?)))
        .collect();
        Ok(Report {
            inserted,
            updated,
            rejected,
            failed: kinds.iter().map(|(_, _, count)| count).sum(),
            runs,
            kinds,
        })
    }
}

/// The codes every engine's import uses for these.
const REPEATED: &str = "23505";
const POINTS_NOWHERE: &str = "23503";

/// Whether records whose key is there already change that row.
fn updates(plan: &Plan<'_>) -> bool {
    let mapped = |key: &&str| plan.columns.iter().any(|column| *column.name == **key);
    !plan.create && !plan.key.is_empty() && plan.key.iter().all(mapped)
}

/// What a record holds for the plan's column at `at`.
fn cast(plan: &Plan<'_>, at: usize) -> String {
    let type_name = plan.columns.get(at).map_or("VARCHAR", |c| c.type_name);
    format!("CAST(r.c{at} AS {type_name})")
}

fn same_key(plan: &Plan<'_>) -> String {
    let same = plan.columns.iter().enumerate();
    let same = same.filter(|(_, column)| plan.key.contains(&column.name));
    let same: Vec<String> = same
        .map(|(at, column)| format!("t.{} = {}", name(column.name), cast(plan, at)))
        .collect();
    same.join(" AND ")
}

fn on_conflict(plan: &Plan<'_>) -> String {
    let key: Vec<String> = plan.key.iter().map(|column| name(column)).collect();
    let rest = plan.columns.iter().filter(|c| !plan.key.contains(&c.name));
    let set: Vec<String> = rest
        .map(|column| format!("{0} = excluded.{0}", name(column.name)))
        .collect();
    let does = if set.is_empty() {
        "NOTHING".to_owned()
    } else {
        format!("UPDATE SET {}", set.join(", "))
    };
    format!(" ON CONFLICT ({}) DO {does}", key.join(", "))
}

/// Sets aside each record whose values in the columns `at` are those of
/// one before it; empty ones are never the same.
fn repeated(at: &[usize]) -> String {
    let columns: Vec<String> = at.iter().map(|at| format!("r.c{at}")).collect();
    let filled: Vec<String> = columns.iter().map(|c| format!("{c} IS NOT NULL")).collect();
    let first = at.first().copied().unwrap_or(0);
    format!(
        "INSERT INTO {REJECTED} SELECT line, ord, {first}, value, '{REPEATED}' FROM ( \
           SELECT r.line, r.ord, r.c{first} AS value, \
             row_number() OVER (PARTITION BY {} ORDER BY r.ord) AS n FROM {RECORDS} r \
           WHERE {} AND NOT EXISTS (SELECT 1 FROM {REJECTED} e WHERE e.ord = r.ord)) \
         WHERE n > 1",
        columns.join(", "),
        filled.join(" AND ")
    )
}

/// A table's columns that records are matched with.
struct Matched<'a> {
    schema: &'a str,
    table: &'a str,
    columns: &'a [Box<str>],
}

impl Matched<'_> {
    /// Sets aside each record whose values in the plan's columns `at` are
    /// `there` already, or aren't.
    fn sets_aside(&self, plan: &Plan<'_>, at: &[usize], there: bool) -> String {
        let same: Vec<String> = at
            .iter()
            .zip(self.columns)
            .map(|(at, column)| format!("t.{} = {}", name(column), cast(plan, *at)))
            .collect();
        let filled: Vec<String> = at.iter().map(|at| format!("r.c{at} IS NOT NULL")).collect();
        let first = at.first().copied().unwrap_or(0);
        let (code, not) = if there {
            (REPEATED, "")
        } else {
            (POINTS_NOWHERE, "NOT ")
        };
        format!(
            "INSERT INTO {REJECTED} SELECT r.line, r.ord, {first}, r.c{first}, '{code}' \
             FROM {RECORDS} r WHERE {} \
               AND r.ord NOT IN (SELECT ord FROM {REJECTED}) \
               AND {not}EXISTS (SELECT 1 FROM {}.{} t WHERE {})",
            filled.join(" AND "),
            name(self.schema),
            name(self.table),
            same.join(" AND ")
        )
    }
}

/// Sets aside each record with a value its column can't hold, by the
/// first such column. The codes are the ones every engine's import uses.
fn rejects_sql(plan: &Plan<'_>, required: &[usize]) -> String {
    let mut tests: Vec<(usize, String, &str)> = Vec::new();
    for (at, column) in plan.columns.iter().enumerate() {
        let code = if Family::of(column.type_name) == Family::Time {
            "22007"
        } else {
            "22P02"
        };
        tests.push((
            at,
            format!(
                "c{at} IS NOT NULL AND TRY_CAST(c{at} AS {}) IS NULL",
                column.type_name
            ),
            code,
        ));
        if required.contains(&at) {
            tests.push((at, format!("c{at} IS NULL"), "23502"));
        }
    }
    let which = |what: &dyn Fn(usize, &str) -> String| {
        let whens: Vec<String> = tests
            .iter()
            .map(|(at, test, code)| format!("WHEN {test} THEN {}", what(*at, code)))
            .collect();
        format!("CASE {} END", whens.join(" "))
    };
    format!(
        "CREATE OR REPLACE TEMP TABLE sqz_import_rejected AS \
         SELECT * FROM (SELECT line, ord, {} AS col, {} AS value, {} AS code FROM {RECORDS}) \
         WHERE col IS NOT NULL",
        which(&|at, _| at.to_string()),
        which(&|at, _| format!("c{at}")),
        which(&|_, code| literal(code)),
    )
}
