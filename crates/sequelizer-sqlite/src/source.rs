//! Who answers `SQLite`'s SQL: a file on this Mac, or a server somewhere
//! else that speaks it.
//!
//! What a database holds, how its tables are keyed and how their rows are
//! paged is the same SQL for both ([`Database`]). What isn't the same is
//! here: how a read gets there, what a round trip or a scan costs, and
//! what can be known of sizes.

use std::collections::BTreeMap;
use std::time::Duration;

use rusqlite::types::ValueRef;
use sequelizer_engine::result::{Page, ResultColumn};

use crate::{File, Result};

/// One row of a read of Sequelizer's own, whole values as text.
pub type Row = Box<[Option<Box<str>>]>;

/// A database whose SQL is `SQLite`'s, asked through `S`.
#[derive(Debug)]
pub struct Database<S = File> {
    pub(crate) source: S,
}

impl<S> Database<S> {
    pub const fn over(source: S) -> Self {
        Self { source }
    }

    pub const fn source(&self) -> &S {
        &self.source
    }
}

/// One row as it arrives, its values as they are kept.
pub trait Values {
    fn value(&self, at: usize) -> Result<ValueRef<'_>>;
}

/// Takes a query's rows as they arrive.
pub trait Takes {
    /// What the columns are, before any row.
    fn columns(&mut self, columns: Vec<ResultColumn>);
    /// One row; `false` once no more are wanted.
    fn row(&mut self, values: &dyn Values) -> Result<bool>;
}

/// A table or a view of the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: Box<str>,
    pub is_view: bool,
    /// Its rows have numbers of their own.
    pub has_rowid: bool,
}

pub trait Source {
    /// A read of Sequelizer's own.
    fn read(&self, sql: &str) -> Result<Vec<Row>>;

    /// Several at once, where each trip counts.
    fn read_together(&self, asked: &[String]) -> Result<Vec<Vec<Row>>> {
        asked.iter().map(|sql| self.read(sql)).collect()
    }

    /// One that is stopped after `limit`; `None` when it was.
    fn read_within(&self, sql: &str, limit: Duration) -> Result<Option<Vec<Row>>>;

    /// One that sees what the person changed in their open transaction.
    fn read_theirs(&self, sql: &str) -> Result<Vec<Row>>;

    /// What reads a column, written as SQL, with long values cut where
    /// they are; `None` where bringing them whole costs nothing.
    fn cut(&self, _column: &str) -> Option<String> {
        None
    }

    /// The same, for the grid: long values cut.
    fn page(&self, sql: &str, start: u64) -> Result<Page>;

    /// Runs the person's query past its first `skip` rows. Whether its end
    /// was seen: `false` where `takes` had enough.
    fn stream(&self, sql: &str, skip: u64, takes: &mut dyn Takes) -> Result<bool>;

    /// How many rows tables have, as far as that is quick to know.
    fn counts(&self, tables: &[&Named]) -> Result<BTreeMap<Box<str>, u64>>;

    /// The bytes of a table and of each of its indexes, by name; nothing
    /// where that takes too long to know.
    fn sizes(&self, table: &str) -> BTreeMap<Box<str>, u64>;

    /// The whole database's size.
    fn bytes(&self) -> u64;

    /// Whether anything here may be changed.
    fn can_write(&self) -> Result<bool>;
}
