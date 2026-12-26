//! How the catalog itself is doing: the database that lists the lake. All
//! who use the lake wait on it, whatever their files are on. What it holds
//! is told by kind, as the lake's own tables are named for `DuckLake` and
//! not for people. Where it is a PostgreSQL server that server's own
//! statistics are read; a file has only its size.

use std::time::{Duration, Instant};

use sequelizer_engine::trouble::Trouble;

use crate::catalog::{Row, number, text};
use crate::sql::literal;
use crate::{Error, Holds, Lake, Result};

/// The catalog as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogNow {
    /// How long it took to answer the smallest question.
    pub answered_in: Duration,
    /// What lists this lake takes up there.
    pub bytes: u64,
    /// What that is made of, the largest first; none for a file, which
    /// doesn't say.
    pub parts: Box<[Part]>,
    /// The server it is on; `None` for a file.
    pub server: Option<CatalogServer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogServer {
    /// `17.10`.
    pub version: Box<str>,
    /// The whole database, which may hold more than the lake's catalog.
    pub database_bytes: u64,
    /// Who waits on a lock there and how full it is; `None` where the
    /// server is too old to say how long a wait has lasted.
    pub trouble: Option<Trouble>,
}

/// One kind of what the catalog keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub kind: PartKind,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// Each file's lowest and highest value a column at a time.
    Figures,
    /// The files, and those that say which rows are deleted.
    Files,
    /// Rows too few for a file of their own.
    Rows,
    Snapshots,
    /// Schemas, tables, columns and views, as each has been.
    Structure,
}

impl PartKind {
    const ALL: [Self; 5] = [
        Self::Figures,
        Self::Files,
        Self::Rows,
        Self::Snapshots,
        Self::Structure,
    ];

    /// What one of the lake's own tables is for.
    fn of(table: &str) -> Self {
        let name = table.strip_prefix("ducklake_").unwrap_or(table);
        if name.starts_with("inlined_") {
            Self::Rows
        } else if name.starts_with("snapshot") {
            Self::Snapshots
        } else if name.ends_with("_stats") {
            Self::Figures
        } else if name.contains("file") {
            Self::Files
        } else {
            Self::Structure
        }
    }

    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Figures => "What each file’s columns hold",
            Self::Files => "The list of files",
            Self::Rows => "Rows not yet in files",
            Self::Snapshots => "Snapshots",
            Self::Structure => "Tables and columns",
        }
    }
}

/// Where the catalog is, as its lake's sessions reach it.
#[derive(Debug)]
pub(crate) enum Listed {
    Server {
        /// What the session calls the server's database.
        attached: Box<str>,
        schema: Box<str>,
    },
    File(Box<str>),
}

/// The lake's own tables with their sizes. One that is locked is sized
/// from the server's own figures: measuring it would wait for the lock.
const TABLES: &str = "SELECT pg_catalog.current_setting('server_version'),
        pg_catalog.pg_database_size(pg_catalog.current_database()), c.relname::text,
        CASE WHEN EXISTS (SELECT 1 FROM pg_catalog.pg_locks l
                          WHERE l.relation = c.oid AND l.mode = 'AccessExclusiveLock')
             THEN c.relpages::int8 * 8192
             ELSE pg_catalog.pg_total_relation_size(c.oid) END
     FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE c.relkind = 'r' AND pg_catalog.starts_with(c.relname, 'ducklake_') AND n.nspname = ";

impl Lake {
    /// The catalog as it is now. `trouble` is the statement that asks a
    /// PostgreSQL server what [`Trouble`] holds.
    pub fn catalog_now(&self, trouble: &str) -> Result<CatalogNow> {
        let Holds::Lake { meta, listed } = &self.holds else {
            return Err(Error::Unexpected("only a lake has a catalog".into()));
        };
        let (attached, schema) = match listed {
            Listed::Server { attached, schema } => (attached, schema),
            Listed::File(path) => {
                let started = Instant::now();
                self.read(&format!("SELECT count(*) FROM {meta}.ducklake_metadata"), 1)?;
                return Ok(CatalogNow {
                    answered_in: started.elapsed(),
                    // Gone since it answered: nothing to measure.
                    bytes: std::fs::metadata(&**path).map_or(0, |file| file.len()),
                    parts: Box::default(),
                    server: None,
                });
            }
        };
        let started = Instant::now();
        self.on_server(attached, "SELECT 1", 1)?;
        let answered_in = started.elapsed();
        let tables = self.on_server(attached, &format!("{TABLES}{}", literal(schema)), 4)?;
        let parts = parts(&tables);
        Ok(CatalogNow {
            answered_in,
            bytes: parts.iter().map(|part| part.bytes).sum(),
            parts,
            server: tables.first().map(|row| CatalogServer {
                // `17.10 (Debian 17.10-1)`.
                version: text(row, 0)
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .into(),
                database_bytes: number(row, 1).unwrap_or(0),
                // PostgreSQL 13 and older don't say.
                trouble: self.trouble(trouble).ok().flatten(),
            }),
        })
    }

    /// Whether something on the catalog's server needs a person, by the
    /// statement `sql`; `None` for a file, which nobody waits for.
    pub fn trouble(&self, sql: &str) -> Result<Option<Trouble>> {
        let Holds::Lake {
            listed: Listed::Server { attached, .. },
            ..
        } = &self.holds
        else {
            return Ok(None);
        };
        let read = self.on_server(attached, sql, 4)?;
        let figure = |at| {
            read.first()
                .and_then(|row| number(row, at))
                .unwrap_or_default()
        };
        Ok(Some(Trouble {
            waiting: figure(0),
            waited: figure(1),
            connections: figure(2),
            allowed: figure(3),
        }))
    }

    /// Whether its catalog is on a server, which others use too.
    #[must_use]
    pub const fn is_on_server(&self) -> bool {
        matches!(
            self.holds,
            Holds::Lake {
                listed: Listed::Server { .. },
                ..
            }
        )
    }

    /// Asks the catalog's own server, in its own SQL.
    fn on_server(&self, attached: &str, sql: &str, columns: usize) -> Result<Vec<Row>> {
        self.read(
            &format!(
                "SELECT * FROM postgres_query({}, {})",
                literal(attached),
                literal(sql)
            ),
            columns,
        )
    }
}

/// The tables' sizes added up by what they are for, the largest first.
fn parts(tables: &[Row]) -> Box<[Part]> {
    let mut parts: Vec<Part> = PartKind::ALL
        .into_iter()
        .map(|kind| Part {
            kind,
            bytes: tables
                .iter()
                .filter(|row| PartKind::of(text(row, 2)) == kind)
                .filter_map(|row| number::<u64>(row, 3))
                .sum(),
        })
        .filter(|part| part.bytes > 0)
        .collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
    parts.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lakes_own_tables_are_told_by_what_they_are_for() {
        for (table, kind) in [
            ("ducklake_file_column_stats", PartKind::Figures),
            ("ducklake_table_column_stats", PartKind::Figures),
            ("ducklake_data_file", PartKind::Files),
            ("ducklake_delete_file", PartKind::Files),
            ("ducklake_files_scheduled_for_deletion", PartKind::Files),
            ("ducklake_inlined_data_4_2", PartKind::Rows),
            ("ducklake_inlined_data_tables", PartKind::Rows),
            ("ducklake_snapshot_changes", PartKind::Snapshots),
            ("ducklake_column_tag", PartKind::Structure),
            ("ducklake_schema", PartKind::Structure),
        ] {
            assert_eq!(PartKind::of(table), kind, "{table}");
        }
    }

    #[test]
    fn sizes_add_up_by_kind_the_largest_first() {
        let row = |table: &str, bytes: &str| -> Row {
            ["17.10", "1", table, bytes]
                .map(|cell| Some(cell.into()))
                .into()
        };
        let all = parts(&[
            row("ducklake_table", "10"),
            row("ducklake_column", "5"),
            row("ducklake_data_file", "40"),
            row("ducklake_snapshot", "0"),
        ]);
        let part = |kind, bytes| Part { kind, bytes };
        assert_eq!(
            *all,
            [part(PartKind::Files, 40), part(PartKind::Structure, 15)]
        );
    }
}
