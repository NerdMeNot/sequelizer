//! A file as what answers its database's SQL: read through connections of
//! this program's, where a scan is quick and a trip costs nothing.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Statement};
use sequelizer_engine::result::Page;

use crate::catalog::{number, owned, text};
use crate::keys::count;
use crate::rows::{columns_of, read_text};
use crate::source::{Named, Row, Source, Takes, Values};
use crate::sql::{literal, name};
use crate::{File, MAIN, Result, value, within};

/// How long counting every table's rows may take, all together.
const COUNTING: Duration = Duration::from_millis(150);

/// How long measuring one table's pages may take.
const MEASURING: Duration = Duration::from_millis(100);

impl Values for rusqlite::Row<'_> {
    fn value(&self, at: usize) -> Result<ValueRef<'_>> {
        Ok(self.get_ref(at)?)
    }
}

impl File {
    /// What the last `ANALYZE` counted: a table's rows are the first
    /// figure of any of its indexes.
    fn analyzed(&self) -> Result<BTreeMap<Box<str>, u64>> {
        if self
            .read("SELECT 1 FROM sqlite_schema WHERE name = 'sqlite_stat1'")?
            .is_empty()
        {
            return Ok(BTreeMap::new());
        }
        // One for some of a table's rows says too few.
        let sql = "SELECT s.tbl, max(CAST(s.stat AS INTEGER)) FROM sqlite_stat1 s GROUP BY s.tbl";
        Ok(self
            .read(sql)?
            .iter()
            .filter_map(|row| Some((owned(row, 0)?, number(row, 1)?)))
            .collect())
    }
}

/// Hands a statement's rows on, past its first `skip`. Whether its end was
/// seen.
pub(crate) fn give(
    connection: &Connection,
    statement: &mut Statement<'_>,
    skip: u64,
    takes: &mut dyn Takes,
) -> Result<bool> {
    takes.columns(columns_of(connection, statement)?);
    let mut rows = statement.raw_query();
    let mut at = 0_u64;
    while let Some(row) = rows.next()? {
        at += 1;
        if at > skip && !takes.row(row)? {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Source for File {
    fn read(&self, sql: &str) -> Result<Vec<Row>> {
        read_text(&self.side, sql, None)
    }

    fn read_within(&self, sql: &str, limit: Duration) -> Result<Option<Vec<Row>>> {
        within(&self.side, limit, || self.read(sql))
    }

    fn read_theirs(&self, sql: &str) -> Result<Vec<Row>> {
        read_text(self.reading(), sql, None)
    }

    fn page(&self, sql: &str, start: u64) -> Result<Page> {
        let mut statement = self.reading().prepare(sql)?;
        let width = statement.column_count();
        let mut page = Page::new(start, width);
        let mut spare = String::new();
        let mut rows = statement.raw_query();
        while let Some(row) = rows.next()? {
            for at in 0..width {
                page.push(value::text(row.get_ref(at)?, false, &mut spare))?;
            }
        }
        Ok(page)
    }

    fn stream(&self, sql: &str, skip: u64, takes: &mut dyn Takes) -> Result<bool> {
        give(&self.person, &mut self.person.prepare(sql)?, skip, takes)
    }

    /// Counted while that is quick, else as the last `ANALYZE` had them.
    fn counts(&self, tables: &[&Named]) -> Result<BTreeMap<Box<str>, u64>> {
        let mut counts = self.analyzed()?;
        let started = Instant::now();
        for table in tables {
            let Some(left) = COUNTING.checked_sub(started.elapsed()) else {
                break;
            };
            let sql = format!("SELECT count(*) FROM {}", name(&table.name));
            // A table of a kind this SQLite doesn't have can't be counted.
            if let Some(rows) = self.read_within(&sql, left).ok().flatten() {
                // The listing keeps its own.
                counts.insert(table.name.clone(), count(&rows));
            }
        }
        Ok(counts)
    }

    /// Every page of theirs is looked at, so nothing where that takes too
    /// long.
    fn sizes(&self, table: &str) -> BTreeMap<Box<str>, u64> {
        let sql = format!(
            "SELECT s.name, (SELECT sum(d.pgsize) FROM dbstat d \
             WHERE d.name = s.name AND d.aggregate = 1) \
             FROM sqlite_schema s WHERE s.rootpage > 0 AND s.tbl_name = {} COLLATE NOCASE",
            literal(table)
        );
        let read = self.read_within(&sql, MEASURING);
        // It is worth knowing, and nothing to fail over.
        let rows = read.ok().flatten().unwrap_or_default();
        rows.iter()
            .map(|row| (text(row, 0).into(), number(row, 1).unwrap_or(0)))
            .collect()
    }

    fn bytes(&self) -> u64 {
        // One just made has none yet.
        std::fs::metadata(&*self.path).map_or(0, |file| file.len())
    }

    fn can_write(&self) -> Result<bool> {
        Ok(!self.person.is_readonly(MAIN)?)
    }
}
