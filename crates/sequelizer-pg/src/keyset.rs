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

/// Savepoint around a page read inside the person's transaction.
const SAVEPOINT: &str = "sequelizer_page";

/// A string literal that reads the same whatever
/// `standard_conforming_strings` is: `E'…'`, quotes and backslashes
/// doubled.
fn literal(text: &str) -> String {
    format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

/// The statement for one page of `schema.table`: after `after` (the key's
/// values, as the server wrote them), skipping `skip` rows, `count` rows.
///
/// # Errors
/// When `after` has a different number of values than the key.
pub fn page_sql(
    schema: &str,
    table: &str,
    key: &RowKey,
    after: Option<&[Box<str>]>,
    skip: u64,
    count: u32,
) -> Result<String> {
    let columns: Vec<String> = key.columns.iter().map(|c| name(&c.name)).collect();
    let mut sql = format!("SELECT * FROM {}.{}", name(schema), name(table));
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
            " WHERE ({}) > ({})",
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

impl Server {
    /// The first `count` rows of `schema.table` in key order, with its
    /// columns described: one round trip.
    pub async fn open_table_rows(
        &mut self,
        schema: &str,
        table: &str,
        key: &RowKey,
        count: u32,
    ) -> Result<TableRows> {
        let sql = page_sql(schema, table, key, None, 0, count)?;
        let (described, first) = tokio::join!(self.client.prepare(&sql), self.read(&sql));
        let described = described?;
        let columns: Box<[ResultColumn]> = described
            .columns()
            .iter()
            .map(|c| ResultColumn {
                name: c.name().into(),
                type_name: c.type_().name().into(),
                numeric: numeric(c.type_()),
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
    #[expect(
        clippy::too_many_arguments,
        reason = "where the page is, spelled out for the statement"
    )]
    pub async fn table_page(
        &mut self,
        schema: &str,
        table: &str,
        key: &RowKey,
        after: Option<&[Box<str>]>,
        skip: u64,
        start: u64,
        count: u32,
        columns: usize,
    ) -> Result<Page> {
        let sql = page_sql(schema, table, key, after, skip, count)?;
        let messages = self.read(&sql).await?;
        page_of(&messages, start, columns)
    }

    /// The table's rows, counted: the server reads it all, so only when
    /// the person asks.
    pub async fn count_table(&mut self, schema: &str, table: &str) -> Result<u64> {
        let sql = format!("SELECT count(*) FROM {}.{}", name(schema), name(table));
        let messages = self.read(&sql).await?;
        messages
            .iter()
            .find_map(|m| match m {
                SimpleQueryMessage::Row(row) => row.get(0)?.parse().ok(),
                _ => None,
            })
            .ok_or_else(|| Error::Unexpected("no count came back".into()))
    }

    /// Runs a read the app makes on its own. Inside a transaction (the
    /// person's, or the one an open result holds) it goes in a savepoint
    /// sent with it, so if it fails only the savepoint is undone.
    async fn read(&self, sql: &str) -> Result<Vec<SimpleQueryMessage>> {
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

#[cfg(test)]
mod tests {
    use super::{KeyColumn, RowKey, key_of, last_key, literal, page_sql};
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
        assert_eq!(
            page_sql("shop", "orders", &id, None, 0, 256).unwrap(),
            "SELECT * FROM shop.orders ORDER BY id LIMIT 256"
        );
        assert_eq!(
            page_sql("shop", "orders", &id, Some(&["41".into()]), 0, 256).unwrap(),
            "SELECT * FROM shop.orders WHERE (id) > (E'41'::bigint) ORDER BY id LIMIT 256"
        );
        let both = key(&[("Region", "text"), ("at", "timestamp with time zone")]);
        assert_eq!(
            page_sql(
                "Sales",
                "by day",
                &both,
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
        assert!(page_sql("s", "t", &both, Some(&["x".into()]), 0, 1).is_err());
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
