//! What only a lake has: every change kept as a snapshot, a table as it
//! was at any of them, what changed between two, and the files under it.

use crate::catalog::{number, owned, text};
use crate::sql::{literal, plain_name, plain_table};
use crate::{Lake, Result};

/// One change to the lake, as whoever made it left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub id: u64,
    /// When, in milliseconds since 1970.
    pub at_ms: i64,
    pub author: Option<Box<str>>,
    pub message: Option<Box<str>>,
    pub changes: Vec<Change>,
}

/// What a snapshot did to one thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub did: Did,
    /// `schema.table`, or a schema's name.
    pub what: Box<str>,
    /// The table, when it is one: its schema and its name.
    pub table: Option<(Box<str>, Box<str>)>,
    /// The table is still there, to be opened.
    pub there: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Did {
    Created,
    Dropped,
    Altered,
    Inserted,
    Deleted,
    /// Files rewritten or merged; the rows are the same.
    Tidied,
    Other,
}

impl Did {
    /// `DuckLake`'s word for a kind of change.
    fn of(key: &str) -> Self {
        if key.contains("created") {
            Self::Created
        } else if key.contains("dropped") {
            Self::Dropped
        } else if key.contains("altered") {
            Self::Altered
        } else if key.contains("insert") {
            Self::Inserted
        } else if key.contains("delete") && !key.contains("rewrite") {
            Self::Deleted
        } else if ["compact", "merge", "rewrite", "flush"]
            .iter()
            .any(|word| key.contains(word))
        {
            Self::Tidied
        } else {
            Self::Other
        }
    }

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Dropped => "Dropped",
            Self::Altered => "Altered",
            Self::Inserted => "Added rows to",
            Self::Deleted => "Took rows from",
            Self::Tidied => "Tidied the files of",
            Self::Other => "Changed",
        }
    }
}

/// A file of a table's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFile {
    pub path: Box<str>,
    pub rows: u64,
    pub bytes: u64,
    /// Rows in it since deleted.
    pub deleted: u64,
    /// The snapshot that added it.
    pub since: u64,
    /// `month=3`, for a partitioned table.
    pub partition: Option<Box<str>>,
}

/// How a table lies in storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files {
    /// The newest first, at most [`FILES_LISTED`].
    pub listed: Vec<DataFile>,
    pub count: u64,
    pub bytes: u64,
    /// Files so small that merging them would make reads quicker.
    pub small: u64,
    pub deleted_rows: u64,
    /// What the rows are split by: `month(placed_at)`.
    pub partitions: Vec<Box<str>>,
}

pub const FILES_LISTED: usize = 500;

/// Below this a file costs about as much to open as to read.
const SMALL_BYTES: u64 = 16 * 1024 * 1024;

/// What the whole lake could be tidied of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Upkeep {
    pub snapshots: u64,
    /// When the oldest snapshot was made, in milliseconds since 1970.
    pub oldest_ms: Option<i64>,
    pub files: u64,
    pub bytes: u64,
    /// Small files in tables that have at least two of them.
    pub small_files: u64,
    /// Files only older snapshots still need, and their size.
    pub old_files: u64,
    pub old_bytes: u64,
    /// Files no snapshot needs, waiting to be removed.
    pub waiting: u64,
    /// Rows deleted but still in their files.
    pub deleted_rows: u64,
    /// Where the lake's files are.
    pub data_path: Box<str>,
}

impl Lake {
    /// Snapshots, newest first: `count` of them, before `before` if
    /// given, of one table if given.
    pub fn snapshots(
        &self,
        table: Option<(&str, &str)>,
        before: Option<u64>,
        count: u32,
    ) -> Result<Vec<Snapshot>> {
        let meta = self.meta()?;
        // The lake says what changed by number; its own names are for now,
        // and for what is gone the last it had.
        let tables = self.read(
            &format!(
                "SELECT t.table_id, s.schema_name, arg_max(t.table_name, t.begin_snapshot), \
                   bool_or(t.end_snapshot IS NULL) \
                 FROM {meta}.ducklake_table t \
                 JOIN {meta}.ducklake_schema s ON s.schema_id = t.schema_id GROUP BY 1, 2"
            ),
            4,
        )?;
        let named = |id: &str| tables.iter().find(|row| text(row, 0) == id);
        let of = table.map_or_else(String::new, |(schema, table)| {
            let ids: Vec<String> = tables
                .iter()
                .filter(|row| text(row, 1) == schema && text(row, 2) == table)
                .map(|row| literal(text(row, 0)))
                .collect();
            let made = literal(&format!("{schema}.{table}"));
            format!(
                " AND list_has_any(flatten(map_values(changes)), [{made}{}{}])",
                if ids.is_empty() { "" } else { ", " },
                ids.join(", ")
            )
        });
        let before = before.map_or_else(String::new, |id| format!(" AND snapshot_id < {id}"));
        let sql = format!(
            "WITH s AS (SELECT * FROM ducklake_snapshots({}) WHERE true{before}{of} \
               ORDER BY snapshot_id DESC LIMIT {count}), \
             e AS (SELECT snapshot_id, unnest(map_entries(changes)) AS entry FROM s) \
             SELECT s.snapshot_id, epoch_ms(s.snapshot_time), s.author, s.commit_message, \
               c.key, c.what FROM s LEFT JOIN \
               (SELECT snapshot_id, entry.key AS key, unnest(entry.value) AS what FROM e) c \
               ON c.snapshot_id = s.snapshot_id \
             ORDER BY s.snapshot_id DESC, c.key, c.what",
            literal(&self.alias)
        );
        let mut snapshots: Vec<Snapshot> = Vec::new();
        for row in &self.read(&sql, 6)? {
            let id = number(row, 0).unwrap_or(0);
            if snapshots.last().is_none_or(|last| last.id != id) {
                snapshots.push(Snapshot {
                    id,
                    at_ms: number(row, 1).unwrap_or(0),
                    author: owned(row, 2),
                    message: owned(row, 3),
                    changes: Vec::new(),
                });
            }
            let (Some(key), Some(what)) = (owned(row, 4), owned(row, 5)) else {
                continue;
            };
            let known = named(&what);
            // One made again under its old name is there too.
            let called = known.map_or_else(
                || what.clone(),
                |row| format!("{}.{}", text(row, 1), text(row, 2)).into(),
            );
            let there = tables.iter().find(|row| {
                text(row, 3) == "true" && format!("{}.{}", text(row, 1), text(row, 2)) == *called
            });
            let change = Change {
                did: Did::of(&key),
                what: called,
                table: there
                    .or(known)
                    .map(|row| (text(row, 1).into(), text(row, 2).into())),
                there: there.is_some(),
            };
            if let Some(last) = snapshots.last_mut()
                && !last.changes.contains(&change)
            {
                last.changes.push(change);
            }
        }
        Ok(snapshots)
    }

    /// What a table's rows are split by, as the lake's owner wrote it.
    pub(crate) fn partitions(&self, schema: &str, table: &str) -> Result<Vec<Box<str>>> {
        let meta = self.meta()?;
        let sql = format!(
            "SELECT p.transform, c.column_name FROM {meta}.ducklake_partition_column p \
             JOIN {meta}.ducklake_partition_info i ON i.partition_id = p.partition_id \
               AND i.end_snapshot IS NULL \
             JOIN {meta}.ducklake_table t ON t.table_id = i.table_id AND t.end_snapshot IS NULL \
             JOIN {meta}.ducklake_schema s ON s.schema_id = t.schema_id \
               AND s.end_snapshot IS NULL \
             JOIN {meta}.ducklake_column c ON c.table_id = t.table_id \
               AND c.column_id = p.column_id AND c.end_snapshot IS NULL \
             WHERE s.schema_name = {} AND t.table_name = {} ORDER BY p.partition_key_index",
            literal(schema),
            literal(table)
        );
        Ok(self
            .read(&sql, 2)?
            .iter()
            .map(|row| {
                let column = plain_name(text(row, 1));
                match text(row, 0) {
                    "" | "identity" => column.into(),
                    transform => format!("{transform}({column})").into(),
                }
            })
            .collect())
    }

    pub(crate) fn files_bytes(&self, schema: &str, table: &str) -> Result<u64> {
        let sql = format!(
            "SELECT coalesce(sum(f.file_size_bytes), 0)::BIGINT {}",
            self.files_from(schema, table)?
        );
        Ok(self
            .read(&sql, 1)?
            .first()
            .and_then(|row| number(row, 0))
            .unwrap_or(0))
    }

    /// The files a table's rows are in now.
    fn files_from(&self, schema: &str, table: &str) -> Result<String> {
        let meta = self.meta()?;
        Ok(format!(
            "FROM {meta}.ducklake_data_file f \
             JOIN {meta}.ducklake_table t ON t.table_id = f.table_id AND t.end_snapshot IS NULL \
             JOIN {meta}.ducklake_schema s ON s.schema_id = t.schema_id \
               AND s.end_snapshot IS NULL \
             LEFT JOIN {meta}.ducklake_delete_file d ON d.data_file_id = f.data_file_id \
               AND d.end_snapshot IS NULL \
             WHERE f.end_snapshot IS NULL AND s.schema_name = {} AND t.table_name = {}",
            literal(schema),
            literal(table)
        ))
    }

    /// How a table lies in storage.
    pub fn files(&self, schema: &str, table: &str) -> Result<Files> {
        let from = self.files_from(schema, table)?;
        let whole = self.read(
            &format!(
                "SELECT count(*), coalesce(sum(f.file_size_bytes), 0)::BIGINT, \
                   count(*) FILTER (f.file_size_bytes < {SMALL_BYTES}), \
                   coalesce(sum(d.delete_count), 0)::BIGINT {from}"
            ),
            4,
        )?;
        let figure = |at| whole.first().and_then(|row| number(row, at)).unwrap_or(0);
        let listed = self
            .read(
                &format!(
                    "SELECT f.path, f.record_count, f.file_size_bytes, \
                       coalesce(d.delete_count, 0), f.begin_snapshot {from} \
                     ORDER BY f.begin_snapshot DESC, f.data_file_id DESC LIMIT {FILES_LISTED}"
                ),
                5,
            )?
            .iter()
            .map(|row| DataFile {
                path: text(row, 0).into(),
                rows: number(row, 1).unwrap_or(0),
                bytes: number(row, 2).unwrap_or(0),
                deleted: number(row, 3).unwrap_or(0),
                since: number(row, 4).unwrap_or(0),
                partition: partition(text(row, 0)),
            })
            .collect();
        Ok(Files {
            listed,
            count: figure(0),
            bytes: figure(1),
            small: figure(2),
            deleted_rows: figure(3),
            partitions: self.partitions(schema, table)?,
        })
    }

    /// What the lake could be tidied of. Nothing changes.
    pub fn upkeep(&self) -> Result<Upkeep> {
        let meta = self.meta()?;
        let sql = format!(
            "SELECT (SELECT count(*) FROM {meta}.ducklake_snapshot), \
               (SELECT epoch_ms(min(snapshot_time)) FROM {meta}.ducklake_snapshot), \
               count(*) FILTER (end_snapshot IS NULL), \
               coalesce(sum(file_size_bytes) FILTER (end_snapshot IS NULL), 0)::BIGINT, \
               (SELECT coalesce(sum(n), 0)::BIGINT FROM (SELECT count(*) AS n \
                  FROM {meta}.ducklake_data_file \
                  WHERE end_snapshot IS NULL AND file_size_bytes < {SMALL_BYTES} \
                  GROUP BY table_id, partition_id HAVING count(*) > 1)), \
               count(*) FILTER (end_snapshot IS NOT NULL), \
               coalesce(sum(file_size_bytes) FILTER (end_snapshot IS NOT NULL), 0)::BIGINT, \
               (SELECT count(*) FROM {meta}.ducklake_files_scheduled_for_deletion), \
               (SELECT coalesce(sum(delete_count), 0)::BIGINT \
                  FROM {meta}.ducklake_delete_file WHERE end_snapshot IS NULL), \
               (SELECT value FROM {meta}.ducklake_metadata \
                  WHERE key = 'data_path' AND scope IS NULL) \
             FROM {meta}.ducklake_data_file"
        );
        let read = self.read(&sql, 10)?;
        let Some(row) = read.first() else {
            return Ok(Upkeep::default());
        };
        let figure = |at| number(row, at).unwrap_or(0);
        Ok(Upkeep {
            snapshots: figure(0),
            oldest_ms: number(row, 1),
            files: figure(2),
            bytes: figure(3),
            small_files: figure(4),
            old_files: figure(5),
            old_bytes: figure(6),
            waiting: figure(7),
            deleted_rows: figure(8),
            data_path: text(row, 9).into(),
        })
    }
}

/// `year=2025/month=1` of a file's path.
fn partition(path: &str) -> Option<Box<str>> {
    let parts: Vec<&str> = path.split('/').filter(|part| part.contains('=')).collect();
    (!parts.is_empty()).then(|| parts.join(", ").into())
}

/// A table as it was at a snapshot, for a query tab.
#[must_use]
pub fn as_of_sql(schema: &str, table: &str, snapshot: u64) -> String {
    format!(
        "SELECT *\nFROM {} AT (VERSION => {snapshot})\nLIMIT 100;",
        plain_table(schema, table)
    )
}

/// The rows of a table that changed after snapshot `from`, up to and
/// with `to`.
#[must_use]
pub fn changes_sql(lake: &str, schema: &str, table: &str, from: u64, to: u64) -> String {
    format!(
        "-- What changed in {} from snapshot {from} to {to}\n\
         SELECT *\nFROM ducklake_table_changes({}, {}, {}, {}, {to})\nORDER BY snapshot_id, rowid;",
        plain_table(schema, table),
        literal(lake),
        literal(schema),
        literal(table),
        from.saturating_add(1),
    )
}

/// Puts a table's rows back as they were at a snapshot: a change like any
/// other, itself a snapshot.
#[must_use]
pub fn restore_sql(schema: &str, table: &str, snapshot: u64) -> String {
    let table = plain_table(schema, table);
    format!(
        "-- Puts {table} back as it was at snapshot {snapshot}.\n\
         -- What is there now stays in the history.\n\
         BEGIN;\nDELETE FROM {table};\n\
         INSERT INTO {table} BY NAME\nSELECT * FROM {table} AT (VERSION => {snapshot});\nCOMMIT;"
    )
}

/// Brings back a table that was dropped, as it was at a snapshot before.
#[must_use]
pub fn undrop_sql(schema: &str, table: &str, snapshot: u64) -> String {
    let table = plain_table(schema, table);
    format!(
        "-- Brings {table} back as it was at snapshot {snapshot}, before it was dropped.\n\
         CREATE TABLE {table} AS\nSELECT * FROM {table} AT (VERSION => {snapshot});"
    )
}

/// A job that tidies a lake, as SQL to run in Query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tidy {
    /// Rows kept in the catalog are written to files.
    Flush,
    /// Small files next to each other become one.
    Merge,
    /// Files with many deleted rows are written without them.
    Rewrite,
    /// Snapshots older than a month are let go of.
    Expire,
    /// Files no snapshot needs are removed from storage.
    Clean,
}

impl Tidy {
    pub const ALL: [Self; 5] = [
        Self::Flush,
        Self::Merge,
        Self::Rewrite,
        Self::Expire,
        Self::Clean,
    ];

    #[must_use]
    pub fn sql(self, lake: &str) -> String {
        let lake = literal(lake);
        match self {
            Self::Flush => format!("CALL ducklake_flush_inlined_data({lake});"),
            Self::Merge => format!("CALL ducklake_merge_adjacent_files({lake});"),
            Self::Rewrite => format!("CALL ducklake_rewrite_data_files({lake});"),
            Self::Expire => format!(
                "-- The snapshots this would let go of. After that a table can't be read as it\n\
                 -- was then. Take out dry_run to do it.\n\
                 CALL ducklake_expire_snapshots({lake},\n  \
                 older_than => now() - INTERVAL 30 DAY, dry_run => true);"
            ),
            Self::Clean => format!(
                "-- The files this would remove from storage, for good.\n\
                 -- Take out dry_run to do it.\n\
                 CALL ducklake_cleanup_old_files({lake},\n  \
                 older_than => now() - INTERVAL 7 DAY, dry_run => true);"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_told_by_what_it_did() {
        assert_eq!(Did::of("tables_created"), Did::Created);
        assert_eq!(Did::of("inlined_insert"), Did::Inserted);
        assert_eq!(Did::of("tables_inserted_into"), Did::Inserted);
        assert_eq!(Did::of("tables_deleted_from"), Did::Deleted);
        assert_eq!(Did::of("rewrite_delete"), Did::Tidied);
        assert_eq!(Did::of("something_new"), Did::Other);
    }

    #[test]
    fn a_files_partition_is_in_its_path() {
        assert_eq!(
            partition("year=2025/month=1/a.parquet").as_deref(),
            Some("year=2025, month=1")
        );
        assert_eq!(partition("a.parquet"), None);
    }

    #[test]
    fn nothing_is_let_go_of_without_a_dry_run_first() {
        for tidy in [Tidy::Expire, Tidy::Clean] {
            assert!(tidy.sql("shop").contains("dry_run => true"));
        }
        assert!(changes_sql("shop", "a", "b", 3, 5).contains("'b', 4, 5"));
    }
}
