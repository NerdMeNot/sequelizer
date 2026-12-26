//! The AI's session on a lake.
//!
//! It is a `DuckDB` of its own, opened and then locked for good, so no
//! statement can loosen it:
//!
//! 1. The lake is attached read-only: `DuckDB` refuses every change to it.
//! 2. `enable_external_access` is off but for the lake's own files, and
//!    `lock_configuration` keeps it so: no other file, address, database
//!    or extension can be reached, and no setting changed.
//! 3. `DuckDB`'s parser must read the statement as one `SELECT`, with no
//!    change inside it and only table functions known to be harmless: the
//!    lock alone would let `COPY … TO` write beside the lake's files, and
//!    `postgres_query` read the catalog's database.
//! 4. The plan, before anything runs, must read only the lake's tables,
//!    each inside the connection's [`AiScope`], and none of the columns
//!    marked personal. Views, macros and subqueries are worked out in it
//!    by then, and a column nothing uses isn't read. `DuckDB` is kept from
//!    answering out of its statistics, which a plan wouldn't show.
//! 5. A time limit and a row limit.
//!
//! A plain file is open in one `DuckDB` for the whole program, which people
//! use too, so it can't be locked. There each read runs in a transaction
//! `DuckDB` holds to reading, no name may stand for a file, and the plan is
//! held to the file's own tables as a lake's is.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use sequelizer_engine::plan::Explain;
use sequelizer_engine::result::{Limits, Rows};
use sequelizer_engine::{AiAccess, AiScope, AiVerdict, Marked, Personal, StatementKind};

use crate::catalog::{Row, TableName, number, text};
use crate::plan::{Node, nodes};
use crate::rows::{described, read_text};
use crate::sql::{body, literal};
use crate::{Address, Catalog, Error, Failure, Lake, Opening, Result, Storage};

/// What one read may do.
#[derive(Debug, Clone)]
pub struct Reading {
    pub access: AiAccess,
    pub scope: AiScope,
    pub limits: Limits,
    /// What happens to personal columns, and those marked so by people.
    pub personal: (Personal, Marked),
}

/// A lake opened for the AI: it reads, and nothing else.
#[derive(Debug)]
pub struct AiLake {
    lake: Lake,
    /// For a lake listed in a `DuckDB` file, the copy of it this reads.
    copy: Option<Copy>,
}

/// A copy of a catalog file. The file itself is open in the one `DuckDB`
/// people use, which can't be locked for the AI, and may not be opened a
/// second time; it is small, and the rows aren't in it.
#[derive(Debug)]
struct Copy {
    /// The lake as people have it.
    of: Lake,
    path: std::path::PathBuf,
    /// The newest snapshot when it was made.
    snapshot: Box<str>,
}

impl Drop for Copy {
    fn drop(&mut self) {
        // Left behind, it is in the folder for temporary files.
        std::fs::remove_file(&self.path).ok();
    }
}

impl Copy {
    fn of(of: Lake) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = format!("{}.sequelizer-{}-{next}", of.alias, std::process::id());
        let path = std::env::temp_dir().join(file);
        let snapshot = of.newest_snapshot()?;
        let made = format!(
            "ATTACH {} AS sequelizer_copy; COPY FROM DATABASE {} TO sequelizer_copy;",
            literal(&path.to_string_lossy()),
            of.meta()?
        );
        let copied = of.side.execute_batch(&made);
        let detached = of.side.execute_batch("DETACH sequelizer_copy");
        // Made first, so it is removed whatever went wrong.
        let copy = Self { of, path, snapshot };
        copied?;
        detached?;
        Ok(copy)
    }

    /// Whether the lake changed since.
    fn is_old(&self) -> Result<bool> {
        Ok(self.of.newest_snapshot()? != self.snapshot)
    }
}

/// Table functions that only make rows out of what they are given.
const HARMLESS: [&str; 7] = [
    "range",
    "generate_series",
    "unnest",
    "json_each",
    "json_tree",
    "repeat",
    "repeat_row",
];

/// Functions that tell of, or act on, more than the rows they are given.
const REFUSED: [&str; 9] = [
    "getenv",
    "current_setting",
    "write_log",
    "query",
    "query_table",
    "getvariable",
    "nextval",
    "setval",
    "current_query",
];

/// The start of the names of functions about the session, the catalog's
/// database or the lake's own workings.
const REFUSED_FAMILIES: [&str; 6] = [
    "ducklake_",
    "duckdb_",
    "postgres_",
    "pg_",
    "sqlite_",
    "pragma_",
];

/// Steps that read something, and may, besides the tables: rows the query
/// made itself.
const SOURCES: [&str; 15] = [
    "DUMMY_SCAN",
    "EMPTY_RESULT",
    "COLUMN_DATA_SCAN",
    "CHUNK_SCAN",
    "EXPRESSION_SCAN",
    "CTE_SCAN",
    "REC_CTE_SCAN",
    "RECURSIVE_CTE_SCAN",
    "DELIM_SCAN",
    "POSITIONAL_SCAN",
    "RANGE",
    "GENERATE_SERIES",
    "JSON_EACH",
    "JSON_TREE",
    "REPEAT",
];

/// Whether the step called `step` only reads the tables of what is open
/// (a lake's or a file's), or rows the statement made itself.
pub(crate) fn may_read(lake: &Lake, step: &str) -> bool {
    step == scan_of(lake) || SOURCES.contains(&step)
}

/// The step that reads a table. A lake's catalog's own tables are read by
/// the other one, and never by the AI.
fn scan_of(lake: &Lake) -> &'static str {
    if lake.is_lake() {
        "DUCKLAKE_SCAN"
    } else {
        "SEQ_SCAN"
    }
}

pub(crate) fn refused(why: impl Into<Box<str>>) -> Error {
    Error::Refused(why.into())
}

/// The lake attached read-only to a `DuckDB` that nothing can loosen.
fn locked(address: &Address<'_>) -> Result<Lake> {
    let lake = Lake::open(
        address,
        Opening {
            read_only: true,
            make: None,
        },
    )?;
    let paths: Vec<String> = lake
        .data_paths()?
        .iter()
        .map(|path| literal(path))
        .collect();
    lake.side.execute_batch(&format!(
        "SET allowed_directories = [{}]; SET enable_external_access = false; \
         SET lock_configuration = true;",
        paths.join(", ")
    ))?;
    Ok(lake)
}

impl AiLake {
    /// Opens the lake read-only and locks the session.
    pub fn open(address: &Address<'_>) -> Result<Self> {
        let Catalog::DuckDb { .. } = address.catalog else {
            return Ok(Self {
                lake: locked(address)?,
                copy: None,
            });
        };
        Self::on_copy(
            Copy::of(Lake::open(address, Opening::default())?)?,
            address.storage,
        )
    }

    fn on_copy(copy: Copy, storage: Storage<'_>) -> Result<Self> {
        let path = copy.path.to_string_lossy();
        let lake = locked(&Address {
            catalog: Catalog::DuckDb { path: &path },
            storage,
        })?;
        drop(path);
        Ok(Self {
            lake,
            copy: Some(copy),
        })
    }

    /// Opens the `DuckDB` file at `path` to read.
    pub fn open_file(path: &str, storage: Storage<'_>) -> Result<Self> {
        Ok(Self {
            lake: Lake::open_file_with(path, false, storage)?,
            copy: None,
        })
    }

    /// Signs in to the store its files are in again.
    pub fn renew(&self, keys: &crate::Keys<'_>) -> Result<()> {
        if let Some(copy) = &self.copy {
            copy.of.renew(keys)?;
        }
        self.lake.renew(keys)
    }

    /// Stops what it runs, from any thread.
    #[must_use]
    pub fn canceller(&self) -> crate::Canceller {
        crate::Canceller(self.lake.side.interrupt_handle())
    }

    /// Runs `work` where nothing can be changed: a lake's session is made
    /// so once, a file's for each read.
    fn reading<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        if self.lake.is_lake() {
            return work();
        }
        let side = &self.lake.side;
        if !crate::file::figures_are_off(side)? {
            return Err(refused(
                "disabled_optimizers was changed in a window, and without it what a query \
                 reads can't be checked: put it back with RESET disabled_optimizers",
            ));
        }
        side.execute_batch("BEGIN TRANSACTION READ ONLY")?;
        let worked = work();
        // Nothing was changed: ended either way.
        side.execute_batch("ROLLBACK")?;
        worked
    }

    /// Whether to open it again before the next read: it reads a copy of
    /// the catalog, and the lake has changed since.
    pub fn is_old(&self) -> Result<bool> {
        self.copy.as_ref().map_or(Ok(false), Copy::is_old)
    }

    /// Runs one query and returns its first rows.
    pub fn read(&self, sql: &str, reading: &Reading) -> Result<Rows> {
        self.timed(reading, || {
            self.check(sql, reading)?;
            let columns = described(&self.lake.side, sql)?;
            let limit = usize::try_from(reading.limits.rows).unwrap_or(usize::MAX);
            let mut rows = read_text(
                &self.lake.side,
                sql,
                columns.len(),
                Some(limit.saturating_add(1)),
            )?;
            let more = rows.len() > limit;
            rows.truncate(limit);
            Ok(Rows {
                columns: columns.into_iter().map(|column| column.name).collect(),
                rows,
                more,
                withheld: Box::new([]),
            })
        })
    }

    /// How a query would run, a step a line; with `timed`, how it did.
    /// The same checks come first: what a query takes can tell of the
    /// values it reads.
    pub fn plan(&self, sql: &str, reading: &Reading, timed: bool) -> Result<Box<[Box<str>]>> {
        self.timed(reading, || {
            self.check(sql, reading)?;
            let how = if timed { Explain::Run } else { Explain::Plan };
            let plan = crate::plan::read(&self.lake.side, sql, how)?;
            Ok(plan
                .steps
                .iter()
                .map(|step| {
                    let target = step.target.as_deref().unwrap_or_default();
                    let took = step.actual.map_or_else(String::new, |actual| {
                        format!(
                            " actual rows={} time={:.2} ms",
                            actual.rows.unwrap_or_default(),
                            actual.total_ms
                        )
                    });
                    format!(
                        "{:indent$}{} {target} rows={}{took} {}",
                        "",
                        step.operation,
                        step.estimated_rows,
                        step.details.join("; "),
                        indent = step.depth * 2,
                    )
                    .into()
                })
                .collect())
        })
    }

    fn timed<T>(&self, reading: &Reading, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let limit = reading.limits.statement_timeout;
        self.reading(|| within_time(&self.lake.side, limit, work))
    }

    /// Refuses what the session may not run. Nothing has run by then.
    fn check(&self, sql: &str, reading: &Reading) -> Result<()> {
        if reading.access.verdict(StatementKind::Read) != AiVerdict::Run {
            return Err(refused(
                "this connection's AI access does not let the AI run queries; it can suggest SQL \
                 for you to run",
            ));
        }
        self.one_select(sql)?;
        let read = nodes(&self.lake.side, sql, Explain::Plan)?.steps;
        let tables = self.tables()?;
        let personal = if reading.personal.0 == Personal::Sent {
            BTreeMap::new()
        } else {
            self.personal(&reading.personal.1)?
        };
        for (at, node) in read.iter().enumerate() {
            let is_leaf = read.get(at + 1).is_none_or(|next| next.depth <= node.depth);
            let reads =
                is_leaf || node.name.contains("SCAN") || node.extra("Table").next().is_some();
            if !reads {
                continue;
            }
            if !may_read(&self.lake, &node.name) {
                return Err(refused(format!(
                    "the query reads through {}, which the AI's session doesn't use",
                    node.name.to_ascii_lowercase()
                )));
            }
            if *node.name == *scan_of(&self.lake) {
                allowed(node, &tables, &reading.scope, &personal)?;
            }
        }
        // Rows left out while planning leave no trace of what they were
        // tested on.
        if read.iter().any(|node| &*node.name == "EMPTY_RESULT")
            && let Some(column) = personal
                .values()
                .flatten()
                .find(|column| mentions(sql, column))
        {
            return Err(is_personal(column));
        }
        Ok(())
    }

    /// It calls nothing it shouldn't.
    fn one_select(&self, sql: &str) -> Result<()> {
        let row = only_select(&self.lake.side, sql)?;
        let lower = |at| text(&row, at).to_ascii_lowercase();
        self.no_files(sql)?;
        if let Some(function) = lower(3)
            .split_whitespace()
            .find(|function| !HARMLESS.contains(function))
        {
            return Err(refused(format!(
                "the query reads from {function}(), which the AI never does"
            )));
        }
        if let Some(function) = lower(4).split_whitespace().find(|function| {
            REFUSED.contains(function)
                || REFUSED_FAMILIES
                    .iter()
                    .any(|family| function.starts_with(family))
        }) {
            return Err(refused(format!(
                "the query calls {function}(), which the AI never does"
            )));
        }
        Ok(())
    }

    /// No name stands for a file: `DuckDB` reads `FROM 'orders.csv'`. A
    /// lake's session can't reach one; a file's would, only to plan it.
    fn no_files(&self, sql: &str) -> Result<()> {
        if self.lake.is_lake() {
            return Ok(());
        }
        let named = format!(
            "WITH p AS (SELECT json_serialize_sql({})::JSON AS j), \
               n AS (SELECT unnest(json_extract_string(j, '$..table_name')) AS name FROM p) \
             SELECT name FROM n WHERE regexp_matches(name, '[./\\\\:*?]') \
               AND name NOT IN (SELECT table_name FROM duckdb_tables() \
                                UNION ALL SELECT view_name FROM duckdb_views()) LIMIT 1",
            literal(body(sql))
        );
        match self.lake.read(&named, 1)?.first() {
            None => Ok(()),
            Some(row) => Err(refused(format!(
                "the query reads {}, which isn't a table of this database",
                text(row, 0)
            ))),
        }
    }

    /// The lake's tables by the names a plan has for them.
    fn tables(&self) -> Result<Tables> {
        let sql = format!(
            "SELECT schema_name, table_name FROM duckdb_tables() WHERE database_name = {}",
            literal(&self.lake.alias)
        );
        let mut tables = Tables::new();
        for row in &self.lake.read(&sql, 2)? {
            let (schema, table) = (text(row, 0), text(row, 1));
            tables
                .entry(format!("{}.{schema}.{table}", self.lake.alias))
                .or_default()
                .push((schema.into(), table.into()));
        }
        Ok(tables)
    }

    /// Personal columns: those commented `[pii]`, and those marked by
    /// people.
    fn personal(&self, marked: &Marked) -> Result<PersonalColumns> {
        let sql = format!(
            "SELECT schema_name, table_name, column_name FROM duckdb_columns() \
             WHERE database_name = {} AND contains(lower(comment), '[pii]')",
            literal(&self.lake.alias)
        );
        let mut columns = PersonalColumns::new();
        let commented = self.lake.read(&sql, 3)?;
        let commented = commented.iter().map(|row: &Row| {
            (
                Box::from(text(row, 0)),
                Box::from(text(row, 1)),
                Box::from(text(row, 2)),
            )
        });
        let marked = marked.columns().iter().map(|column| {
            // The marks are shared with other reads.
            (
                column.schema.clone(),
                column.table.clone(),
                column.column.clone(),
            )
        });
        for (schema, table, column) in commented.chain(marked) {
            columns.entry((schema, table)).or_default().push(column);
        }
        Ok(columns)
    }
}

/// Refuses a statement `DuckDB`'s parser doesn't read as one `SELECT`
/// with no change inside it. Gives what it calls: the table functions
/// fourth, every function fifth.
pub(crate) fn only_select(connection: &duckdb::Connection, sql: &str) -> Result<Row> {
    let sql = body(sql);
    let checked = format!(
        "WITH p AS (SELECT json_serialize_sql({})::JSON AS j) \
         SELECT coalesce(j->>'$.error', 'true'), \
           coalesce(json_array_length(j, '$.statements'), 0), \
           array_to_string(json_extract_string(j, '$..type'), ' '), \
           array_to_string(json_extract_string(j, '$..function.function_name'), ' '), \
           array_to_string(json_extract_string(j, '$..function_name'), ' '), \
           j->>'$.error_type', j->>'$.error_message', j->>'$.position' FROM p",
        literal(sql)
    );
    let read = read_text(connection, &checked, 8, Some(1))?;
    let Some(row) = read.into_iter().next() else {
        return Err(refused("the statement can't be checked"));
    };
    if text(&row, 0) != "false" {
        // A mistake is told as one, so it can be put right.
        if text(&row, 5) == "parser" {
            return Err(Error::Engine(Box::new(Failure {
                kind: "Parser".into(),
                message: text(&row, 6).into(),
                hint: None,
                at: number(&row, 7),
            })));
        }
        return Err(refused("only a SELECT query runs here"));
    }
    if number::<u32>(&row, 1) != Some(1) {
        return Err(refused("one query at a time"));
    }
    let changes = |kind: &str| {
        ["INSERT", "UPDATE", "DELETE", "MERGE", "SHOW_REF"]
            .iter()
            .any(|word| kind.starts_with(word))
    };
    if text(&row, 2).split(' ').any(changes) {
        return Err(refused("only a plain SELECT query runs here"));
    }
    let maintains = |function: &str| {
        function.starts_with("ducklake_")
            && !function.starts_with("ducklake_table_")
            && !matches!(function, "ducklake_snapshots" | "ducklake_list_files")
    };
    if let Some(function) = text(&row, 3)
        .to_ascii_lowercase()
        .split_whitespace()
        .find(|function| maintains(function))
    {
        return Err(refused(format!(
            "{function}() changes the lake: run it in Query"
        )));
    }
    Ok(row)
}

/// Runs `work` on `connection`, stopped once it has taken `limit`.
pub(crate) fn within_time<T>(
    connection: &duckdb::Connection,
    limit: Duration,
    work: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let handle = connection.interrupt_handle();
    let (done, waiting) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let clock = scope.spawn(move || {
            let over = waiting.recv_timeout(limit) == Err(mpsc::RecvTimeoutError::Timeout);
            if over {
                handle.interrupt();
            }
            over
        });
        let worked = work();
        drop(done);
        match (worked, clock.join()) {
            (Err(error), Ok(true)) if error.interrupted() => Err(refused(format!(
                "the query took more than {} seconds and was stopped",
                limit.as_secs()
            ))),
            (worked, _) => worked,
        }
    })
}

/// The lake's tables by the names a plan has for them.
type Tables = BTreeMap<String, Vec<TableName>>;

type PersonalColumns = BTreeMap<TableName, Vec<Box<str>>>;

fn is_personal(column: &str) -> Error {
    refused(format!(
        "the query uses {column}, a personal column, and this connection never sends personal \
         columns: name the columns you need and leave it out"
    ))
}

/// Whether one of the lake's tables may be read as a plan reads it.
fn allowed(
    node: &Node,
    tables: &Tables,
    scope: &AiScope,
    personal: &PersonalColumns,
) -> Result<()> {
    let named = node.extra("Table").next().unwrap_or_default();
    // Two tables one name could stand for can't be told apart.
    let Some([table]) = tables.get(named).map(Vec::as_slice) else {
        return Err(refused(format!(
            "the query reads {named}, which can't be checked"
        )));
    };
    if !scope.allows(&table.0, &table.1) {
        return Err(refused(format!(
            "the query reads {}.{}, which this connection's AI may not read; what it may read is \
             set in Settings › General",
            table.0, table.1
        )));
    }
    let Some(columns) = personal.get(table) else {
        return Ok(());
    };
    let used = columns.iter().find(|column| {
        node.extra
            .iter()
            .filter(|(key, _)| !matches!(&**key, "Table" | "Estimated Cardinality"))
            .any(|(_, value)| value.eq_ignore_ascii_case(column) || mentions(value, column))
    });
    used.map_or(Ok(()), |column| Err(is_personal(column)))
}

/// Whether `words` holds `name` as a word of its own.
fn mentions(words: &str, name: &str) -> bool {
    let (words, name) = (words.to_lowercase(), name.to_lowercase());
    let inside = |c: char| c.is_alphanumeric() || c == '_';
    !name.is_empty()
        && words.match_indices(&*name).any(|(at, found)| {
            let before = words.get(..at).and_then(|text| text.chars().next_back());
            let after = words
                .get(at + found.len()..)
                .and_then(|text| text.chars().next());
            !before.is_some_and(inside) && !after.is_some_and(inside)
        })
}

impl Lake {
    /// Every folder the lake's files are in: its own, and any a schema,
    /// a table or a file added from elsewhere has.
    fn data_paths(&self) -> Result<Vec<Box<str>>> {
        let meta = self.meta()?;
        let sql = format!(
            "SELECT value FROM {meta}.ducklake_metadata WHERE key = 'data_path' \
             UNION SELECT path FROM {meta}.ducklake_schema \
               WHERE NOT path_is_relative AND path IS NOT NULL \
             UNION SELECT path FROM {meta}.ducklake_table \
               WHERE NOT path_is_relative AND path IS NOT NULL \
             UNION SELECT DISTINCT regexp_replace(path, '[^/]*$', '') \
               FROM {meta}.ducklake_data_file WHERE NOT path_is_relative"
        );
        Ok(self
            .read(&sql, 1)?
            .iter()
            .map(|row| text(row, 0).into())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::mentions;

    #[test]
    fn a_column_is_found_as_a_word_and_not_inside_another() {
        assert!(mentions("(email > 'a')", "email"));
        assert!(mentions("\"Email\"", "email"));
        assert!(!mentions("email_sent = 1", "email"));
        assert!(!mentions("(id > 4)", ""));
    }
}
