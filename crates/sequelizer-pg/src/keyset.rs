//! A table's rows read by key, a page at a time: `WHERE key > last ORDER
//! BY key LIMIT n`. Nothing stays open on the server between pages (no
//! cursor, no transaction, no snapshot held), so browsing a table never
//! blocks anyone's `ALTER TABLE`, and every page shows the rows as they
//! are now.
//!
//! The caller keeps the last key of each page it has read. The next page
//! starts after it; a jump further on starts after the nearest page known
//! and skips the rows between (`OFFSET`), so a jump costs what it skips,
//! never what came before.
//!
//! Key values travel as the server wrote them and go back as literals
//! cast to the key's own types, so any type with a text form works and
//! ordering is the column's own.

use std::fmt::Write as _;

use sequelizer_engine::filter::{Filter, Test};
use sequelizer_engine::json::Step;
use tokio_postgres::SimpleQueryMessage;

use crate::ddl::name;
use crate::results::{Cell, INSIDE, Page, ResultColumn, inside_of, numeric, page_of};
use crate::{Error, Result, Server};

/// A key that orders a table's rows and tells each apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowKey {
    pub columns: Vec<KeyColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyColumn {
    pub name: Box<str>,
    /// As `format_type` writes it: `bigint`, `character varying(20)`.
    pub type_name: Box<str>,
}

/// A table's first page, with its columns and where the key's columns
/// are among them.
#[derive(Debug)]
pub struct TableRows {
    pub columns: Box<[ResultColumn]>,
    pub first: Page,
    /// Each key column's position in `columns`, in key order.
    pub key_at: Box<[usize]>,
}

/// Which rows of which table to read, and which of its columns.
#[derive(Debug, Clone, Copy)]
pub struct TableQuery<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub key: &'a RowKey,
    /// Every one must hold for a row to be read.
    pub filters: &'a [Filter],
    /// The columns to read, by name; every column (`*`) when `None`. A
    /// login that may read only some columns reads those.
    pub columns: Option<&'a [Box<str>]>,
}

/// What the server expects a filtered read of a table to cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsPlan {
    /// The planner's estimate of the rows that pass.
    pub rows: u64,
    /// The index it would read, if any: without one it reads the table.
    pub index: Option<Box<str>>,
}

/// Savepoint around a page read inside the person's transaction.
const SAVEPOINT: &str = "sequelizer_page";

/// A string literal that reads the same whatever
/// `standard_conforming_strings` is: `E'…'`, quotes and backslashes
/// doubled.
fn literal(text: &str) -> String {
    format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

/// A value read as a type: `E'41'::bigint`. The type is the catalog's own
/// spelling of a column's type, never typed by the person.
fn typed(value: &str, type_name: &str) -> String {
    format!("{}::{type_name}", literal(value))
}

/// One filter as a condition on its column.
#[must_use]
pub fn condition(filter: &Filter) -> String {
    let column = name(&filter.column);
    let ty = &filter.type_name;
    match &filter.test {
        Test::Equals(v) => format!("{column} = {}", typed(v, ty)),
        Test::NotEquals(v) => format!("{column} <> {}", typed(v, ty)),
        Test::OneOf(values) if values.is_empty() => "false".to_owned(),
        Test::OneOf(values) => {
            let values: Vec<String> = values.iter().map(|v| typed(v, ty)).collect();
            format!("{column} IN ({})", values.join(", "))
        }
        // As text, ignoring case; `strpos`, so `%` and `_` are only themselves.
        Test::Contains(v) => format!(
            "pg_catalog.strpos(pg_catalog.lower({column}::text), pg_catalog.lower({})) > 0",
            literal(v)
        ),
        Test::Above(v) => format!("{column} > {}", typed(v, ty)),
        Test::Below(v) => format!("{column} < {}", typed(v, ty)),
        Test::IsNull => format!("{column} IS NULL"),
        Test::IsNotNull => format!("{column} IS NOT NULL"),
        Test::PathEquals { path, value } => {
            let steps: Vec<String> = path.iter().map(|step| literal(step)).collect();
            format!(
                "{column} #>> ARRAY[{}]::text[] = {}",
                steps.join(", "),
                literal(value)
            )
        }
        Test::InLast { amount, unit } => format!(
            "{column} >= pg_catalog.now() - E'{amount} {}'::interval",
            unit.word(*amount)
        ),
    }
}

/// A row's columns by name, each as text (`None` for NULL).
pub type Fields = Vec<(Box<str>, Option<Box<str>>)>;

/// A column's most common values and the share of rows holding each.
pub type CommonValues = Vec<(Box<str>, f32)>;

/// One value of one row, read again by the row's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowValue {
    /// No row has that key any more.
    Gone,
    Null,
    Text(String),
}

/// The SQL for the value at `path` in a JSON column, to paste into a
/// statement: `meta->'device'->>'os'`, the last step as text.
#[must_use]
pub fn json_path(column: &str, path: &[Step]) -> String {
    let mut text = name(column);
    let last = path.len().saturating_sub(1);
    for (i, step) in path.iter().enumerate() {
        text.push_str(if i == last { "->>" } else { "->" });
        match step {
            Step::Key(key) if key.contains('\\') => text.push_str(&literal(key)),
            Step::Key(key) => {
                text.push('\'');
                text.push_str(&key.replace('\'', "''"));
                text.push('\'');
            }
            Step::Index(i) => text.push_str(&i.to_string()),
        }
    }
    text
}

/// `WHERE (k1, k2) = (v1, v2)`: one row by its key.
fn by_key(key: &RowKey, values: &[Box<str>]) -> Result<String> {
    if values.len() != key.columns.len() {
        return Err(Error::Unexpected(
            "a row's key has the wrong number of values".into(),
        ));
    }
    let columns: Vec<String> = key.columns.iter().map(|c| name(&c.name)).collect();
    let values: Vec<String> = values
        .iter()
        .zip(&key.columns)
        .map(|(v, c)| typed(v, &c.type_name))
        .collect();
    Ok(format!(
        " WHERE ({}) = ({})",
        columns.join(", "),
        values.join(", ")
    ))
}

/// `SELECT … FROM schema.table WHERE <filters>`, with nothing after.
fn select_from(query: &TableQuery<'_>) -> String {
    select_from_as(query, Cells::Whole)
}

/// How a page's values are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cells {
    /// As they are: for an export.
    Whole,
    /// Each named column but the key's as at most `CELL_LIMIT + 1`
    /// characters of its text, cut on the server: for the grid, which
    /// keeps no more, so a page of large documents never crosses the
    /// network whole. `format('%s', …)` writes a value as its type's
    /// output does (`t`, not the `true` a cast to text gives); NULL stays
    /// NULL.
    Cut,
}

fn select_from_as(query: &TableQuery<'_>, cells: Cells) -> String {
    let limit = crate::results::CELL_LIMIT + 1;
    let columns = query.columns.map_or_else(
        || "*".to_owned(),
        |columns| {
            columns
                .iter()
                .map(|c| {
                    let column = name(c);
                    let key = query.key.columns.iter().any(|k| *k.name == **c);
                    if cells == Cells::Cut && !key {
                        format!(
                            "CASE WHEN {column} IS NULL THEN NULL \
                             ELSE left(format('%s', {column}), {limit}) END AS {column}"
                        )
                    } else {
                        column
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        },
    );
    let mut sql = format!(
        "SELECT {columns} FROM {}.{}",
        name(query.schema),
        name(query.table)
    );
    for (i, filter) in query.filters.iter().enumerate() {
        sql.push_str(if i == 0 { " WHERE (" } else { " AND (" });
        sql.push_str(&condition(filter));
        sql.push(')');
    }
    sql
}

/// The filters as the `WHERE` clause the person sees: one condition a
/// line, nothing when there are none.
#[must_use]
pub fn where_clause(filters: &[Filter]) -> String {
    filters
        .iter()
        .enumerate()
        .map(|(i, f)| format!("{} {}", if i == 0 { "WHERE" } else { "AND" }, condition(f)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The statement for one page of the query's rows: after `after` (the
/// key's values, as the server wrote them), skipping `skip` rows, `count`
/// rows.
///
/// # Errors
/// When `after` has a different number of values than the key.
pub fn page_sql(
    query: &TableQuery<'_>,
    after: Option<&[Box<str>]>,
    skip: u64,
    count: u32,
) -> Result<String> {
    page_sql_as(query, after, skip, count, Cells::Whole)
}

/// [`page_sql`] with its values read as `cells` says.
fn page_sql_as(
    query: &TableQuery<'_>,
    after: Option<&[Box<str>]>,
    skip: u64,
    count: u32,
    cells: Cells,
) -> Result<String> {
    let key = query.key;
    let columns: Vec<String> = key.columns.iter().map(|c| name(&c.name)).collect();
    let mut sql = select_from_as(query, cells);
    let unwritten = || Error::Unexpected("writing a page's statement".into());
    if let Some(after) = after {
        if after.len() != key.columns.len() {
            return Err(Error::Unexpected(
                "a page's key has the wrong number of values".into(),
            ));
        }
        let values: Vec<String> = after
            .iter()
            .zip(&key.columns)
            .map(|(value, column)| format!("{}::{}", literal(value), column.type_name))
            .collect();
        write!(
            sql,
            " {} ({}) > ({})",
            if query.filters.is_empty() {
                "WHERE"
            } else {
                "AND"
            },
            columns.join(", "),
            values.join(", ")
        )
        .map_err(|_| unwritten())?;
    }
    write!(sql, " ORDER BY {}", columns.join(", ")).map_err(|_| unwritten())?;
    if skip > 0 {
        write!(sql, " OFFSET {skip}").map_err(|_| unwritten())?;
    }
    write!(sql, " LIMIT {count}").map_err(|_| unwritten())?;
    Ok(sql)
}

/// The last `count` rows in key order, newest first. Text is ordered by
/// its bytes (the "C" collation), so two servers whose collations differ
/// order the same keys the same way.
fn newest_sql(query: &TableQuery<'_>, count: u32, cells: Cells) -> String {
    let order: Vec<String> = query
        .key
        .columns
        .iter()
        .map(|c| {
            let collate = if collatable(&c.type_name) {
                " COLLATE \"C\""
            } else {
                ""
            };
            format!("{}{collate} DESC", name(&c.name))
        })
        .collect();
    format!(
        "{} ORDER BY {} LIMIT {count}",
        select_from_as(query, cells),
        order.join(", ")
    )
}

/// Whether a column of `type_name` (as `format_type` writes it) takes a
/// collation: the text types.
fn collatable(type_name: &str) -> bool {
    matches!(type_name, "text" | "name" | "citext") || type_name.starts_with("character")
}

/// The key of the page's row `row`: its key columns' text, at `key_at`.
/// `None` if a value is missing, null, or was cut to fit the page (a key
/// that long can't be sent back whole).
#[must_use]
pub fn key_of(page: &Page, row: usize, key_at: &[usize]) -> Option<Box<[Box<str>]>> {
    key_at
        .iter()
        .map(|&column| match page.cell(row, column)? {
            Cell::Text { text, cut: false } => Some(text.into()),
            Cell::Text { cut: true, .. } | Cell::Null => None,
        })
        .collect()
}

/// The page's last row's key, where the next page starts.
#[must_use]
pub fn last_key(page: &Page, key_at: &[usize]) -> Option<Box<[Box<str>]>> {
    key_of(page, page.rows().checked_sub(1)?, key_at)
}

/// How an export writes rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Export {
    Text(sequelizer_engine::export::Format),
    /// One INSERT into the table per part.
    Insert,
}

/// A part of an export: its rows written whole (no value is cut, unlike a
/// page for the grid), how many, and the key to read the next part after;
/// `None` once the rows have run out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub text: String,
    pub rows: u32,
    pub next: Option<Box<[Box<str>]>>,
}

/// `messages`' rows written as `how`, with `columns`' names and kinds
/// first when `header`.
fn written_part(
    query: &TableQuery<'_>,
    messages: &[SimpleQueryMessage],
    columns: &[(Box<str>, sequelizer_engine::export::Kind)],
    how: Export,
    header: bool,
    count: u32,
) -> Result<Part> {
    use sequelizer_engine::export::{Kind, Writer};

    let rows: Vec<Vec<Option<&str>>> = messages
        .iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(row) => Some((0..row.len()).map(|i| row.get(i)).collect()),
            _ => None,
        })
        .collect();
    let text = match how {
        Export::Text(format) => {
            let named: Vec<(&str, Kind)> = columns.iter().map(|(n, k)| (&**n, *k)).collect();
            let writer = Writer {
                format,
                columns: &named,
            };
            let mut out = String::new();
            if header {
                writer.header(&mut out);
            }
            for row in &rows {
                writer.row(row, &mut out);
            }
            out
        }
        Export::Insert if rows.is_empty() => String::new(),
        Export::Insert => {
            let named: Vec<(&str, bool)> = columns
                .iter()
                .map(|(n, k)| (&**n, *k == Kind::Number))
                .collect();
            crate::edit::insert_rows(query.schema, query.table, &named, &rows)
        }
    };
    let read = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let next = if read < count {
        None
    } else {
        let last = rows
            .last()
            .ok_or_else(|| Error::Unexpected("an empty part".into()))?;
        let key = query
            .key
            .columns
            .iter()
            .map(|k| {
                columns
                    .iter()
                    .position(|(name, _)| **name == *k.name)
                    .and_then(|at| last.get(at).copied().flatten())
                    .map(Box::from)
                    .ok_or_else(|| Error::Unexpected("a row without its key".into()))
            })
            .collect::<Result<Box<[Box<str>]>>>()?;
        Some(key)
    };
    Ok(Part {
        text,
        rows: read,
        next,
    })
}

impl Server {
    /// Up to `count` rows of the query after `after`, written whole as
    /// `how`: one part of an export. One round trip.
    pub async fn export_part(
        &mut self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        count: u32,
        columns: &[(Box<str>, sequelizer_engine::export::Kind)],
        how: Export,
    ) -> Result<Part> {
        let sql = page_sql(query, after, 0, count)?;
        let messages = self.read(&sql).await?;
        written_part(query, &messages, columns, how, after.is_none(), count)
    }

    /// The first `count` rows of `schema.table` in key order, with its
    /// columns described: one round trip.
    pub async fn open_table_rows(
        &mut self,
        query: &TableQuery<'_>,
        count: u32,
    ) -> Result<TableRows> {
        // The columns' own types come from the statement as written; the
        // rows, cut to what the grid keeps.
        let whole = page_sql(query, None, 0, count)?;
        let cut = page_sql_as(query, None, 0, count, Cells::Cut)?;
        self.rows_described(query, &whole, &cut).await
    }

    /// The last `count` rows of `schema.table` in key order, newest
    /// first, with its columns described: one round trip. For setting
    /// the same rows side by side from two places.
    pub async fn newest_table_rows(
        &mut self,
        query: &TableQuery<'_>,
        count: u32,
    ) -> Result<TableRows> {
        let whole = newest_sql(query, count, Cells::Whole);
        let cut = newest_sql(query, count, Cells::Cut);
        self.rows_described(query, &whole, &cut).await
    }

    /// `cut`'s rows, with `whole`'s columns described and where the key's
    /// columns are among them.
    async fn rows_described(
        &self,
        query: &TableQuery<'_>,
        whole: &str,
        cut: &str,
    ) -> Result<TableRows> {
        let key = query.key;
        let (described, first) = tokio::join!(self.client.prepare(whole), self.read(cut));
        let described = described?;
        let columns: Box<[ResultColumn]> = described
            .columns()
            .iter()
            .map(|c| ResultColumn {
                name: c.name().into(),
                type_name: c.type_().name().into(),
                numeric: numeric(c.type_()),
                from: c.table_oid().zip(c.column_id()),
            })
            .collect();
        let key_at = key
            .columns
            .iter()
            .map(|k| {
                columns
                    .iter()
                    .position(|c| *c.name == *k.name)
                    .ok_or_else(|| Error::Unexpected("a key column missing from its table".into()))
            })
            .collect::<Result<Box<[usize]>>>()?;
        let first = page_of(&first?, 0, columns.len())?;
        Ok(TableRows {
            columns,
            first,
            key_at,
        })
    }

    /// Rows of `schema.table` from row `start` (0-based, for the grid):
    /// after `after`, skipping `skip`, `count` of them. One round trip.
    pub async fn table_page(
        &mut self,
        query: &TableQuery<'_>,
        after: Option<&[Box<str>]>,
        skip: u64,
        start: u64,
        count: u32,
        columns: usize,
    ) -> Result<Page> {
        let sql = page_sql_as(query, after, skip, count, Cells::Cut)?;
        let messages = self.read(&sql).await?;
        page_of(&messages, start, columns)
    }

    /// The query's rows, counted: the server reads them all, so only when
    /// the person asks.
    pub async fn count_table(&mut self, query: &TableQuery<'_>) -> Result<u64> {
        let sql = format!("SELECT count(*) FROM ({}) AS counted", select_from(query));
        let messages = self.read(&sql).await?;
        messages
            .iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0)?.parse().ok(),
                _ => None,
            })
            .ok_or_else(|| Error::Unexpected("no count came back".into()))
    }

    /// One value of one row, found by the row's key, whole (a page cuts
    /// long ones).
    pub async fn row_value(
        &self,
        query: &TableQuery<'_>,
        key: &[Box<str>],
        column: &str,
    ) -> Result<RowValue> {
        let sql = format!(
            "SELECT {}::text FROM {}.{}{}",
            name(column),
            name(query.schema),
            name(query.table),
            by_key(query.key, key)?
        );
        let messages = self.read(&sql).await?;
        Ok(messages
            .iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(row) => Some(
                    row.get(0)
                        .map_or(RowValue::Null, |v| RowValue::Text(v.to_owned())),
                ),
                _ => None,
            })
            .unwrap_or(RowValue::Gone))
    }

    /// The row of `schema.table` whose `columns` hold `values` (each read
    /// as the type given): what a foreign key points to. Every column, by
    /// name, as text; `None` when no row has them.
    pub async fn referenced_row(
        &self,
        schema: &str,
        table: &str,
        columns: &[(Box<str>, Box<str>)],
        values: &[Box<str>],
    ) -> Result<Option<Fields>> {
        let key = RowKey {
            columns: columns
                .iter()
                .map(|(name, type_name)| KeyColumn {
                    // The key's own copies, for the statement.
                    name: name.clone(),
                    type_name: type_name.clone(),
                })
                .collect(),
        };
        let sql = format!(
            "SELECT * FROM {}.{}{} LIMIT 1",
            name(schema),
            name(table),
            by_key(&key, values)?
        );
        let messages = self.read(&sql).await?;
        Ok(messages.iter().find_map(|m| match m {
            SimpleQueryMessage::Row(row) => Some(
                row.columns()
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (Box::from(c.name()), row.get(i).map(Box::from)))
                    .collect(),
            ),
            _ => None,
        }))
    }

    /// What the server expects the query to cost: its estimate of the
    /// rows and the index it would use. An `EXPLAIN`: nothing is read.
    pub async fn plan_rows(&self, query: &TableQuery<'_>) -> Result<RowsPlan> {
        let sql = format!("EXPLAIN {}", select_from(query));
        let messages = self.read(&sql).await?;
        let lines: Vec<&str> = messages
            .iter()
            .filter_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0),
                _ => None,
            })
            .collect();
        plan_of(&lines).ok_or_else(|| Error::Unexpected("a plan without an estimate".into()))
    }

    /// The column's most common values and the share of rows each has,
    /// from the last `ANALYZE` (`pg_stats`), commonest first, at most 12.
    /// Empty when the table hasn't been analysed or the login can't read
    /// the column.
    pub async fn common_values(
        &self,
        schema: &str,
        table: &str,
        column: &str,
    ) -> Result<CommonValues> {
        let (schema, table, column) = (literal(schema), literal(table), literal(column));
        // A partitioned table's statistics are its partitions' together
        // (`inherited`); a plain table has only its own.
        let sql = format!(
            "SELECT u.v, u.f FROM pg_catalog.pg_stats s,
               LATERAL ROWS FROM (pg_catalog.unnest(s.most_common_vals::text::text[]),
                                  pg_catalog.unnest(s.most_common_freqs)) AS u(v, f)
             WHERE s.schemaname = {schema} AND s.tablename = {table} AND s.attname = {column}
               AND s.inherited = (SELECT pg_catalog.bool_or(i.inherited) FROM pg_catalog.pg_stats i
                 WHERE i.schemaname = {schema} AND i.tablename = {table} AND i.attname = {column})
             ORDER BY u.f DESC, u.v LIMIT 12"
        );
        let messages = self.read(&sql).await?;
        Ok(messages
            .iter()
            .filter_map(|m| match m {
                SimpleQueryMessage::Row(row) => {
                    Some((Box::from(row.get(0)?), row.get(1)?.parse::<f32>().ok()?))
                }
                _ => None,
            })
            .collect())
    }

    /// Runs a read the app makes on its own. Inside a transaction (the
    /// person's, or the one an open result holds) it goes in a savepoint
    /// sent with it, so if it fails only the savepoint is undone.
    pub(crate) async fn read(&self, sql: &str) -> Result<Vec<SimpleQueryMessage>> {
        if !self.in_transaction && self.open.is_none() {
            return Ok(self.client.simple_query(sql).await?);
        }
        let open = format!("SAVEPOINT {SAVEPOINT}");
        let end = format!("RELEASE SAVEPOINT {SAVEPOINT}");
        let (opened, read, released) = tokio::join!(
            self.client.batch_execute(&open),
            self.client.simple_query(sql),
            self.client.batch_execute(&end),
        );
        match (opened, read, released) {
            (Ok(()), Ok(messages), Ok(())) => Ok(messages),
            (_, read, _) => {
                // Undo just this read; the transaction carries on. The
                // read's own error is what to report.
                let undo =
                    format!("ROLLBACK TO SAVEPOINT {SAVEPOINT}; RELEASE SAVEPOINT {SAVEPOINT}");
                self.client.batch_execute(&undo).await.ok();
                Ok(read?)
            }
        }
    }

    /// Whether the session is inside a transaction block now, asked of the
    /// server (for tests of the savepoint above).
    pub async fn inside_transaction(&self) -> Result<bool> {
        Ok(inside_of(&self.client.simple_query(INSIDE).await?))
    }
}

/// The estimate and index from `EXPLAIN`'s text: the top line's `rows=`,
/// and the first index any line reads (`Index Scan using i on t`,
/// `Bitmap Index Scan on i`).
fn plan_of(lines: &[&str]) -> Option<RowsPlan> {
    let top = lines.first()?;
    let rows = top
        .split("rows=")
        .nth(1)?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    let index = lines.iter().find_map(|line| {
        let after = line
            .split_once(" using ")
            .or_else(|| line.split_once("Bitmap Index Scan on "))?
            .1;
        let index = after.split_whitespace().next()?;
        Some(Box::from(index))
    });
    Some(RowsPlan { rows, index })
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::filter::{Filter, Test, Unit};

    use sequelizer_engine::json::Step;

    use super::{
        Cells, KeyColumn, RowKey, TableQuery, condition, json_path, key_of, last_key, literal,
        newest_sql, page_sql, plan_of, where_clause,
    };
    use crate::results::Page;

    fn key(columns: &[(&str, &str)]) -> RowKey {
        RowKey {
            columns: columns
                .iter()
                .map(|(name, type_name)| KeyColumn {
                    name: (*name).into(),
                    type_name: (*type_name).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn a_page_starts_after_the_last_key_in_key_order() {
        let id = key(&[("id", "bigint")]);
        let orders = query("shop", "orders", &id, &[]);
        assert_eq!(
            page_sql(&orders, None, 0, 256).unwrap(),
            "SELECT * FROM shop.orders ORDER BY id LIMIT 256"
        );
        assert_eq!(
            page_sql(&orders, Some(&["41".into()]), 0, 256).unwrap(),
            "SELECT * FROM shop.orders WHERE (id) > (E'41'::bigint) ORDER BY id LIMIT 256"
        );
        let both = key(&[("Region", "text"), ("at", "timestamp with time zone")]);
        assert_eq!(
            page_sql(
                &query("Sales", "by day", &both, &[]),
                Some(&["it's \\ here".into(), "2026-12-09 10:00:00+00".into()]),
                512,
                256
            )
            .unwrap(),
            "SELECT * FROM \"Sales\".\"by day\" WHERE (\"Region\", at) > \
             (E'it''s \\\\ here'::text, E'2026-12-09 10:00:00+00'::timestamp with time zone) \
             ORDER BY \"Region\", at OFFSET 512 LIMIT 256"
        );
        // A key with the wrong number of values is refused, not guessed at.
        assert!(page_sql(&query("s", "t", &both, &[]), Some(&["x".into()]), 0, 1).is_err());
    }

    #[test]
    fn the_newest_rows_are_the_last_in_key_order() {
        let id = key(&[("id", "bigint")]);
        assert_eq!(
            newest_sql(&query("shop", "orders", &id, &[]), 8, Cells::Whole),
            "SELECT * FROM shop.orders ORDER BY id DESC LIMIT 8"
        );
        let both = key(&[("Region", "text"), ("at", "timestamp with time zone")]);
        assert_eq!(
            newest_sql(&query("s", "t", &both, &[]), 8, Cells::Whole),
            "SELECT * FROM s.t ORDER BY \"Region\" COLLATE \"C\" DESC, at DESC LIMIT 8"
        );
    }

    fn query<'a>(
        schema: &'a str,
        table: &'a str,
        key: &'a RowKey,
        filters: &'a [Filter],
    ) -> TableQuery<'a> {
        TableQuery {
            schema,
            table,
            key,
            filters,
            columns: None,
        }
    }

    fn filter(column: &str, type_name: &str, test: Test) -> Filter {
        Filter {
            column: column.into(),
            type_name: type_name.into(),
            test,
        }
    }

    #[test]
    fn filters_narrow_every_page_and_the_key_still_orders_them() {
        let id = key(&[("id", "bigint")]);
        let filters = [
            filter(
                "placed_at",
                "timestamp with time zone",
                Test::InLast {
                    amount: 1,
                    unit: Unit::Hour,
                },
            ),
            filter(
                "status",
                "text",
                Test::OneOf(["pending".into(), "o'k".into()].into()),
            ),
        ];
        let filtered = query("shop", "orders", &id, &filters);
        assert_eq!(
            page_sql(&filtered, Some(&["41".into()]), 0, 256).unwrap(),
            "SELECT * FROM shop.orders \
             WHERE (placed_at >= pg_catalog.now() - E'1 hour'::interval) \
             AND (status IN (E'pending'::text, E'o''k'::text)) \
             AND (id) > (E'41'::bigint) ORDER BY id LIMIT 256"
        );
        assert_eq!(
            where_clause(&filters),
            "WHERE placed_at >= pg_catalog.now() - E'1 hour'::interval\n\
             AND status IN (E'pending'::text, E'o''k'::text)"
        );
        // Only the columns the login may read, when it may not read all.
        let shown: [Box<str>; 2] = ["id".into(), "Brand".into()];
        let some = TableQuery {
            columns: Some(&shown),
            ..query("billing", "cards", &id, &[])
        };
        assert_eq!(
            page_sql(&some, None, 0, 10).unwrap(),
            "SELECT id, \"Brand\" FROM billing.cards ORDER BY id LIMIT 10"
        );
        // For the grid, each value but the key's is cut on the server.
        assert_eq!(
            super::page_sql_as(&some, None, 0, 10, Cells::Cut).unwrap(),
            "SELECT id, CASE WHEN \"Brand\" IS NULL THEN NULL \
             ELSE left(format('%s', \"Brand\"), 4097) END AS \"Brand\" \
             FROM billing.cards ORDER BY id LIMIT 10"
        );
    }

    #[test]
    fn each_test_is_written_as_its_condition() {
        let c = |test| condition(&filter("Total", "numeric(10,2)", test));
        assert_eq!(
            c(Test::Equals("5".into())),
            "\"Total\" = E'5'::numeric(10,2)"
        );
        assert_eq!(
            c(Test::NotEquals("5".into())),
            "\"Total\" <> E'5'::numeric(10,2)"
        );
        assert_eq!(
            c(Test::Above("5".into())),
            "\"Total\" > E'5'::numeric(10,2)"
        );
        assert_eq!(
            c(Test::Below("5".into())),
            "\"Total\" < E'5'::numeric(10,2)"
        );
        assert_eq!(c(Test::IsNull), "\"Total\" IS NULL");
        assert_eq!(c(Test::IsNotNull), "\"Total\" IS NOT NULL");
        // Nothing chosen: nothing passes.
        assert_eq!(c(Test::OneOf(Box::new([]))), "false");
        assert_eq!(
            condition(&filter(
                "meta",
                "jsonb",
                Test::PathEquals {
                    path: ["device".into(), "0".into()].into(),
                    value: "i'OS".into()
                }
            )),
            "meta #>> ARRAY[E'device', E'0']::text[] = E'i''OS'"
        );
        assert_eq!(
            c(Test::Contains("50%_".into())),
            "pg_catalog.strpos(pg_catalog.lower(\"Total\"::text), pg_catalog.lower(E'50%_')) > 0"
        );
    }

    #[test]
    fn a_json_path_reads_as_sql_to_paste() {
        let path = [
            Step::Key("device".into()),
            Step::Index(0),
            Step::Key("o'k".into()),
        ];
        assert_eq!(json_path("meta", &path), "meta->'device'->0->>'o''k'");
        assert_eq!(
            json_path("Meta", &[Step::Key("a\\b".into())]),
            "\"Meta\"->>E'a\\\\b'"
        );
        assert_eq!(json_path("meta", &[]), "meta");
    }

    #[test]
    fn a_plan_gives_its_estimate_and_the_index_it_reads() {
        let indexed = [
            "Bitmap Heap Scan on orders  (cost=12.4..520.1 rows=290 width=96)",
            "  Recheck Cond: (placed_at >= (now() - '01:00:00'::interval))",
            "  ->  Bitmap Index Scan on orders_placed_at_idx  (cost=0.00..12.3 rows=290 width=0)",
        ];
        assert_eq!(
            plan_of(&indexed),
            Some(super::RowsPlan {
                rows: 290,
                index: Some("orders_placed_at_idx".into())
            })
        );
        let scan = ["Index Scan using orders_pkey on orders  (cost=0.29..8.3 rows=1 width=96)"];
        assert_eq!(
            plan_of(&scan).unwrap().index.as_deref(),
            Some("orders_pkey")
        );
        let seq = [
            "Seq Scan on orders  (cost=0.00..1931.0 rows=48000 width=96)",
            "  Filter: x",
        ];
        assert_eq!(
            plan_of(&seq),
            Some(super::RowsPlan {
                rows: 48_000,
                index: None
            })
        );
        assert_eq!(plan_of(&[]), None);
    }

    #[test]
    fn a_literal_reads_the_same_whatever_the_string_setting() {
        assert_eq!(literal("plain"), "E'plain'");
        assert_eq!(literal("o'clock"), "E'o''clock'");
        assert_eq!(literal("a\\b"), "E'a\\\\b'");
    }

    #[test]
    fn the_next_page_starts_from_the_last_rows_key_unless_it_was_cut() {
        let page = Page::from_cells(
            0,
            3,
            [
                Some("1"),
                Some("eu"),
                Some("x"),
                Some("2"),
                Some("us"),
                None,
            ],
        )
        .unwrap();
        assert_eq!(
            last_key(&page, &[1, 0]).as_deref(),
            Some(&["us".into(), "2".into()][..])
        );
        assert_eq!(key_of(&page, 0, &[0]).as_deref(), Some(&["1".into()][..]));
        // A null where the key should be: no key to go on from.
        assert_eq!(key_of(&page, 1, &[2]), None);
        let long = "k".repeat(crate::results::CELL_LIMIT + 1);
        let cut = Page::from_cells(0, 1, [Some(long.as_str())]).unwrap();
        assert_eq!(last_key(&cut, &[0]), None);
        assert_eq!(last_key(&Page::from_cells(0, 1, []).unwrap(), &[0]), None);
    }
}
