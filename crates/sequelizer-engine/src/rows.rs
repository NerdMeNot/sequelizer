//! A table's rows read by a key, whichever engine holds them: the key,
//! what is asked for, and what comes back. A driver writes the SQL.

use crate::filter::Filter;
use crate::json::Step;
use crate::result::{Cell, Page, ResultColumn};

/// A key that orders a table's rows and tells each apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowKey {
    pub columns: Vec<KeyColumn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyColumn {
    pub name: Box<str>,
    /// As the engine writes it: `bigint`, `character varying(20)`.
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
    /// Values inside its JSON columns, read as columns after its own.
    pub members: &'a [Member],
    /// The order the person asked for; the key's own when `None`. Rows in
    /// another order than their key's can't be read after a key: their
    /// pages are found by skipping alone.
    pub order: Option<&'a Order>,
}

/// Rows in the order of one column, and of their key where it is the same.
/// Where NULL goes is the engine's own way, which an index has them in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    /// One of the table's columns, or a member.
    pub column: Box<str>,
    pub descending: bool,
}

impl Order {
    /// `value`, the column as SQL, as an `ORDER BY` has it.
    #[must_use]
    pub fn written(&self, mut value: String) -> String {
        if self.descending {
            value.push_str(" DESC");
        }
        value
    }
}

impl<'a> TableQuery<'a> {
    /// The member read as a column called `name`.
    #[must_use]
    pub fn member(&self, name: &str) -> Option<&'a Member> {
        self.members.iter().find(|member| *member.name == *name)
    }
}

/// A value inside a JSON column, read as a column of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// What the column is called: `doc.customer.city`.
    pub name: Box<str>,
    /// The JSON column it is in.
    pub column: Box<str>,
    pub path: Box<[Step]>,
}

impl Member {
    /// The longest name `PostgreSQL` keeps, in bytes.
    const NAME_MOST: usize = 63;

    #[must_use]
    pub fn of(column: &str, path: &[Step]) -> Self {
        let mut name = path.iter().fold(column.to_owned(), |mut name, step| {
            name.push('.');
            match step {
                Step::Key(key) => name.push_str(key),
                Step::Index(at) => name.push_str(&at.to_string()),
            }
            name
        });
        let end = (0..=Self::NAME_MOST)
            .rev()
            .find(|at| name.is_char_boundary(*at));
        name.truncate(end.unwrap_or(0));
        Self {
            name: name.into(),
            column: column.into(),
            // Its own copy: it stays with the table shown.
            path: path.into(),
        }
    }
}

/// What the server expects a filtered read of a table to cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsPlan {
    /// The planner's estimate of the rows that pass.
    pub rows: u64,
    /// The index it would read, if any: without one it reads the table.
    pub index: Option<Box<str>>,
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

/// How an export writes rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Export {
    Text(crate::export::Format),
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
