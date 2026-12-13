//! What a window shows when a database is first opened in it: its size,
//! its largest and busiest tables, and its schemas. Read in one round
//! trip, from the catalog and the activity statistics; no row is read.

use std::time::SystemTime;

/// A database at first sight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrival {
    /// The database's size on disk.
    pub bytes: u64,
    /// Tables, a partitioned table counted once, outside the system's
    /// schemas.
    pub tables: u64,
    /// Schemas holding at least one of them.
    pub schemas: u64,
    /// The largest tables, largest first, in bytes with their indexes.
    pub largest: Vec<Ranked>,
    /// The tables read most often since `stats_since`, most first: scans
    /// of the table and of its indexes.
    pub busiest: Vec<Ranked>,
    /// The schemas with the most tables first, with what their comment
    /// says.
    pub by_schema: Vec<SchemaTables>,
    /// When the server's activity statistics began.
    pub stats_since: Option<SystemTime>,
}

/// A table and how much of something it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub value: u64,
}

/// A schema, how many tables it holds, its comment, and its largest
/// tables (up to three).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaTables {
    pub name: Box<str>,
    pub tables: u64,
    pub comment: Option<Box<str>>,
    pub largest: Vec<Box<str>>,
}
