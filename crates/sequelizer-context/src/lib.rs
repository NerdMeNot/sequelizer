//! What the assistant is told about a database.
//!
//! A driver reads the catalog (names, types, comments, keys, row estimates,
//! how often the workload uses each table) into a [`Catalog`]. For each
//! question, [`select`] picks the tables it needs and packs them into a
//! token budget as short, readable cards.
//!
//! Nothing here holds table rows: a [`Catalog`] is built from catalog views
//! and statistics only. Values from statistics that are real data (most
//! common values) never enter a `Catalog`; the connection's AI privacy
//! setting decides elsewhere whether any data is sent.
//!
//! The crate is engine-neutral and does no IO. Picking tables is mostly
//! structure, not meaning: words in the question matched against names and
//! comments, then one hop along foreign keys, then real usage as a tiebreak.

pub mod against;
pub mod ask;
pub mod atlas;
mod blocks;
mod brief;
pub use blocks::{Block, blocks, choices};
mod card;
pub use brief::{
    Behind, Brief, DESCRIBE_TABLE, EXPLAIN, EXPLAIN_ANALYZE, FACTS, FIND_TABLES,
    KNOWLEDGE_TOTAL_BYTES, Known, LOOKING_AT_CHARS, Part, RUN_QUERY, Reads, ToolSpec, Used,
    Writing, describe, drawable, facts_about, find, parts, result_text, result_within, tools,
};
mod changes;
pub use changes::{Change, Shift, Told, What, changes, net, shifts, told};
pub mod drift;
pub mod facts;
pub mod fits;
pub mod history;
pub mod knowledge;
mod likeness;
pub mod mask;
pub mod meaning;
pub use likeness::{Likeness, likeness};
mod place;
pub use place::Place;
mod rank;
pub mod renamed;
pub mod wording;

use std::fmt;

pub use rank::{Budget, Pick, Selection, Why, picks, select, select_with};

/// A table's name inside its connection.
///
/// `schema` is the level a table sits in directly (a Postgres or Snowflake
/// schema, a MySQL or ClickHouse database, SQLite's `main`); the engine's
/// word for it is `Capabilities::table_container`. `database` is set only
/// where one connection sees several databases and names reach across them
/// (Snowflake's `database.schema.table`); elsewhere it is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name {
    pub database: Option<Box<str>>,
    pub schema: Box<str>,
    pub table: Box<str>,
}

impl Name {
    #[must_use]
    pub fn new(schema: &str, table: &str) -> Self {
        Self {
            database: None,
            schema: schema.into(),
            table: table.into(),
        }
    }

    /// How it is said beside `other`: its schema only where that is another.
    #[must_use]
    pub fn beside(&self, other: &Self) -> String {
        if self.schema == other.schema {
            self.table.to_string()
        } else {
            self.to_string()
        }
    }

    /// The same name, qualified by a database.
    #[must_use]
    pub fn with_database(self, database: &str) -> Self {
        Self {
            database: Some(database.into()),
            ..self
        }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(database) = &self.database {
            write!(f, "{database}.")?;
        }
        write!(f, "{}.{}", self.schema, self.table)
    }
}

/// A column: its name, its type as the engine spells it, and its comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Box<str>,
    pub type_name: Box<str>,
    pub comment: Option<Box<str>>,
}

impl Column {
    #[must_use]
    pub fn new(name: &str, type_name: &str) -> Self {
        Self {
            name: name.into(),
            type_name: type_name.into(),
            comment: None,
        }
    }

    #[must_use]
    pub fn with_comment(self, comment: &str) -> Self {
        Self {
            comment: Some(comment.into()),
            ..self
        }
    }
}

/// A foreign key from this table's `columns` to `target`'s `target_columns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub columns: Box<[Box<str>]>,
    pub target: Name,
    pub target_columns: Box<[Box<str>]>,
}

impl Reference {
    #[must_use]
    pub fn new(columns: &[&str], target: Name, target_columns: &[&str]) -> Self {
        Self {
            columns: columns.iter().map(|&c| Box::from(c)).collect(),
            target,
            target_columns: target_columns.iter().map(|&c| Box::from(c)).collect(),
        }
    }
}

/// What holds the rows a name stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TableKind {
    #[default]
    Table,
    /// Worked out from other tables each time it is read.
    View,
    /// A view whose rows are kept until it is refreshed.
    Kept,
}

/// One table (or view) as the catalog describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: Name,
    pub comment: Option<Box<str>>,
    /// The engine's free estimate, when it has one. Never a `COUNT(*)`.
    pub row_estimate: Option<u64>,
    pub columns: Box<[Column]>,
    pub references: Box<[Reference]>,
    /// How many statements in the workload statistics touched it. Zero when
    /// the engine keeps no such statistics.
    pub uses: u32,
    pub kind: TableKind,
}

impl Table {
    #[must_use]
    pub fn new(name: Name, columns: Vec<Column>) -> Self {
        Self {
            name,
            comment: None,
            row_estimate: None,
            columns: columns.into_boxed_slice(),
            references: Box::new([]),
            uses: 0,
            kind: TableKind::Table,
        }
    }

    #[must_use]
    pub fn with_kind(self, kind: TableKind) -> Self {
        Self { kind, ..self }
    }

    #[must_use]
    pub fn with_comment(self, comment: &str) -> Self {
        Self {
            comment: Some(comment.into()),
            ..self
        }
    }

    #[must_use]
    pub fn with_rows(self, row_estimate: u64) -> Self {
        Self {
            row_estimate: Some(row_estimate),
            ..self
        }
    }

    #[must_use]
    pub fn with_references(self, references: Vec<Reference>) -> Self {
        Self {
            references: references.into_boxed_slice(),
            ..self
        }
    }

    #[must_use]
    pub fn with_uses(self, uses: u32) -> Self {
        Self { uses, ..self }
    }
}

/// Every table and view of one database, sorted by name so that lookups
/// and output are deterministic. The views are kept apart: what counts,
/// ranks or compares tables never meets one, while a name finds either.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Catalog {
    tables: Box<[Table]>,
    views: Box<[Table]>,
}

impl Catalog {
    /// Takes ownership: the catalog keeps the tables for as long as the
    /// connection's context is cached.
    #[must_use]
    pub fn new(all: Vec<Table>) -> Self {
        let sorted = {
            let mut all = all;
            all.sort_by(|a, b| a.name.cmp(&b.name));
            all
        };
        let (tables, views): (Vec<_>, Vec<_>) =
            sorted.into_iter().partition(|t| t.kind == TableKind::Table);
        Self {
            tables: tables.into_boxed_slice(),
            views: views.into_boxed_slice(),
        }
    }

    /// The views, kept ones too.
    #[must_use]
    pub fn views(&self) -> &[Table] {
        &self.views
    }

    /// The tables, then the views: all a query can read from.
    pub fn readable(&self) -> impl Iterator<Item = &Table> {
        self.tables.iter().chain(&self.views)
    }

    #[must_use]
    pub fn tables(&self) -> &[Table] {
        &self.tables
    }

    #[must_use]
    pub fn get(&self, name: &Name) -> Option<&Table> {
        let find = |all| find_in(all, |of| of.cmp(name));
        find(&self.tables).or_else(|| find(&self.views))
    }

    /// The table or view named exactly `schema.table`, without a [`Name`]
    /// made for it.
    #[must_use]
    pub fn exact(&self, schema: &str, table: &str) -> Option<&Table> {
        let find = |all| find_in(all, |of| (&*of.schema, &*of.table).cmp(&(schema, table)));
        find(&self.tables).or_else(|| find(&self.views))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.tables.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    /// The tables `keep` keeps, with their references to the rest left
    /// out: what the assistant is told when it may read only some of the
    /// database. A copy, since the whole catalog stays for the person.
    #[must_use]
    pub fn within(&self, keep: impl Fn(&Name) -> bool) -> Self {
        let kept = |all: &[Table]| -> Box<[Table]> {
            all.iter()
                .filter(|table| keep(&table.name))
                .map(|table| Table {
                    name: table.name.clone(),
                    comment: table.comment.clone(),
                    row_estimate: table.row_estimate,
                    columns: table.columns.clone(),
                    references: table
                        .references
                        .iter()
                        .filter(|reference| keep(&reference.target))
                        .cloned()
                        .collect(),
                    uses: table.uses,
                    kind: table.kind,
                })
                .collect()
        };
        Self {
            tables: kept(&self.tables),
            views: kept(&self.views),
        }
    }
}

/// The one of `all`, sorted by name, whose name `is` equal.
fn find_in(all: &[Table], is: impl Fn(&Name) -> std::cmp::Ordering) -> Option<&Table> {
    let at = all.binary_search_by(|t| is(&t.name)).ok()?;
    all.get(at)
}
