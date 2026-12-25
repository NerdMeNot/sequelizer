//! Changes to a table's rows that wait for the person to commit them:
//! new values for cells, rows to delete, rows to add. Nothing here talks to
//! a database; a driver turns [`Edits`] into its own statements and runs
//! them in one transaction, each row found again by its key.
//!
//! Values are text, as the server wrote them (`None` is NULL), so a cell's
//! old value is exactly what the person saw, and a statement can say "only
//! if nobody changed it" by comparing with it.

/// One statement of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub sql: String,
    /// Said after it in the script, as a comment.
    pub note: Option<&'static str>,
    /// For an existing row, its table and the conditions that find it as
    /// the person saw it, to look for when the statement touches none.
    pub seen: Option<(String, String)>,
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// Committed: every statement touched its row.
    Done { rows: u64 },
    /// Rolled back, and why.
    Refused(Refusal),
}

/// One column's new value in one row, and what it held when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub column: Box<str>,
    pub before: Option<Box<str>>,
    pub after: Option<Box<str>>,
}

/// What is to happen to one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// New values for some of an existing row's columns.
    Update {
        key: Box<[Box<str>]>,
        changes: Vec<Change>,
    },
    /// An existing row goes.
    Delete { key: Box<[Box<str>]> },
    /// A new row, with the columns the person filled in; the rest take
    /// their defaults.
    Insert {
        values: Vec<(Box<str>, Option<Box<str>>)>,
    },
}

impl Pending {
    /// The existing row this is about, by its key; `None` for a new row.
    #[must_use]
    pub fn key(&self) -> Option<&[Box<str>]> {
        match self {
            Self::Update { key, .. } | Self::Delete { key } => Some(key),
            Self::Insert { .. } => None,
        }
    }
}

/// How many of each kind are pending.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Cells with a new value.
    pub cells: usize,
    /// Rows with at least one.
    pub updated: usize,
    pub deleted: usize,
    pub inserted: usize,
}

impl Counts {
    /// Edits the person made, one each: a cell, a deleted row, a new row.
    #[must_use]
    pub const fn edits(&self) -> usize {
        self.cells + self.deleted + self.inserted
    }

    /// Rows the statements touch.
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.updated + self.deleted + self.inserted
    }
}

/// Every pending change to one table, in the order the person made them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edits {
    rows: Vec<Pending>,
}

/// Whether a stored key is the one given.
fn same(key: &[Box<str>], other: &[&str]) -> bool {
    key.len() == other.len() && key.iter().zip(other).all(|(a, b)| **a == **b)
}

impl Edits {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Each row's pending change, in the order made.
    pub fn iter(&self) -> impl Iterator<Item = &Pending> {
        self.rows.iter()
    }

    #[must_use]
    pub fn counts(&self) -> Counts {
        self.rows
            .iter()
            .fold(Counts::default(), |counts, pending| match pending {
                Pending::Update { changes, .. } => Counts {
                    cells: counts.cells + changes.len(),
                    updated: counts.updated + 1,
                    ..counts
                },
                Pending::Delete { .. } => Counts {
                    deleted: counts.deleted + 1,
                    ..counts
                },
                Pending::Insert { .. } => Counts {
                    inserted: counts.inserted + 1,
                    ..counts
                },
            })
    }

    /// What is pending for the existing row with this key.
    #[must_use]
    pub fn row(&self, key: &[&str]) -> Option<&Pending> {
        self.rows
            .iter()
            .find(|pending| pending.key().is_some_and(|k| same(k, key)))
    }

    /// The new value of one cell, if it has one: `Some(None)` is NULL.
    #[must_use]
    pub fn value(&self, key: &[&str], column: &str) -> Option<Option<&str>> {
        match self.row(key)? {
            Pending::Update { changes, .. } => changes
                .iter()
                .find(|change| *change.column == *column)
                .map(|change| change.after.as_deref()),
            Pending::Delete { .. } | Pending::Insert { .. } => None,
        }
    }

    /// Whether the existing row with this key is to be deleted.
    #[must_use]
    pub fn deleted(&self, key: &[&str]) -> bool {
        matches!(self.row(key), Some(Pending::Delete { .. }))
    }

    /// Gives one cell of an existing row a new value. Set back to what it
    /// held, the change is dropped (and the row's, with its last one). A
    /// row that is to be deleted is not changed.
    pub fn set(&mut self, key: &[&str], column: &str, before: Option<&str>, after: Option<&str>) {
        let at = self
            .rows
            .iter()
            .position(|pending| pending.key().is_some_and(|k| same(k, key)));
        match at.and_then(|at| self.rows.get_mut(at).map(|pending| (at, pending))) {
            Some((_, Pending::Delete { .. } | Pending::Insert { .. })) => {}
            Some((at, Pending::Update { changes, .. })) => {
                let found = changes.iter().position(|c| *c.column == *column);
                match found {
                    Some(i) if changes.get(i).is_some_and(|c| c.before.as_deref() == after) => {
                        changes.remove(i);
                    }
                    Some(i) => {
                        if let Some(change) = changes.get_mut(i) {
                            change.after = after.map(Into::into);
                        }
                    }
                    None if before == after => {}
                    None => changes.push(Change {
                        column: column.into(),
                        before: before.map(Into::into),
                        after: after.map(Into::into),
                    }),
                }
                if changes.is_empty() {
                    self.rows.remove(at);
                }
            }
            None if before == after => {}
            None => self.rows.push(Pending::Update {
                key: key.iter().map(|&k| Box::from(k)).collect(),
                changes: vec![Change {
                    column: column.into(),
                    before: before.map(Into::into),
                    after: after.map(Into::into),
                }],
            }),
        }
    }

    /// Marks an existing row to be deleted, dropping any new values it
    /// had; marked already, it is kept instead.
    pub fn toggle_delete(&mut self, key: &[&str]) {
        let at = self
            .rows
            .iter()
            .position(|pending| pending.key().is_some_and(|k| same(k, key)));
        match at {
            Some(at) if matches!(self.rows.get(at), Some(Pending::Delete { .. })) => {
                self.rows.remove(at);
            }
            Some(at) => {
                if let Some(pending) = self.rows.get_mut(at) {
                    *pending = Pending::Delete {
                        key: key.iter().map(|&k| Box::from(k)).collect(),
                    };
                }
            }
            None => self.rows.push(Pending::Delete {
                key: key.iter().map(|&k| Box::from(k)).collect(),
            }),
        }
    }

    /// Adds a new row with these values.
    pub fn insert(&mut self, values: Vec<(Box<str>, Option<Box<str>>)>) {
        self.rows.push(Pending::Insert { values });
    }
}

/// Why the server would not take the changes. Nothing was changed: they
/// ran in one transaction, and it was rolled back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The session is inside a transaction the person began: committing
    /// would commit theirs too.
    InTransaction,
    /// The login lacks a privilege the statement needs.
    Privilege { statement: usize, message: Box<str> },
    /// A row-level security policy refused it: the new row fails its
    /// check, or the policy lets the login read the row but not change it.
    RowPolicy { statement: usize, message: Box<str> },
    /// No row had the key and the values the person saw: someone changed
    /// or deleted it since it was read.
    Stale { statement: usize },
    /// Anything else the server said: a constraint, a bad value, a
    /// trigger's own error.
    Server {
        statement: usize,
        message: Box<str>,
        detail: Option<Box<str>>,
    },
}

impl Refusal {
    /// Which statement it was, among those run (from 0).
    #[must_use]
    pub const fn statement(&self) -> Option<usize> {
        match self {
            Self::InTransaction => None,
            Self::Privilege { statement, .. }
            | Self::RowPolicy { statement, .. }
            | Self::Stale { statement }
            | Self::Server { statement, .. } => Some(*statement),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Counts, Edits, Pending};

    #[test]
    fn a_cell_set_back_to_what_it_held_is_no_edit() {
        let mut edits = Edits::default();
        edits.set(&["7"], "status", Some("pending"), Some("cancelled"));
        edits.set(&["7"], "total", Some("1.00"), Some("2.00"));
        assert_eq!(edits.value(&["7"], "status"), Some(Some("cancelled")));
        assert_eq!(edits.counts().edits(), 2);

        // Changed again, the first value read is still what it held.
        edits.set(&["7"], "status", Some("cancelled"), None);
        assert_eq!(edits.value(&["7"], "status"), Some(None));
        edits.set(&["7"], "status", None, Some("pending"));
        assert_eq!(edits.value(&["7"], "status"), None);
        edits.set(&["7"], "total", Some("2.00"), Some("1.00"));
        assert!(edits.is_empty());

        // Typed as it was: nothing to do.
        edits.set(&["8"], "status", Some("paid"), Some("paid"));
        assert!(edits.is_empty());
    }

    #[test]
    fn a_deleted_row_drops_its_new_values_and_takes_no_more() {
        let mut edits = Edits::default();
        edits.set(&["1", "a"], "note", None, Some("hi"));
        edits.toggle_delete(&["1", "a"]);
        assert!(edits.deleted(&["1", "a"]));
        assert_eq!(edits.value(&["1", "a"], "note"), None);
        edits.set(&["1", "a"], "note", None, Some("again"));
        assert!(edits.deleted(&["1", "a"]));
        // A key of the same values in another order is another row.
        assert!(!edits.deleted(&["a", "1"]));
        edits.toggle_delete(&["1", "a"]);
        assert!(edits.is_empty());
    }

    #[test]
    fn counts_are_cells_deleted_rows_and_new_rows() {
        let mut edits = Edits::default();
        edits.set(&["1"], "a", None, Some("x"));
        edits.set(&["1"], "b", None, Some("y"));
        edits.toggle_delete(&["2"]);
        edits.insert(vec![("a".into(), Some("z".into()))]);
        let counts = edits.counts();
        assert_eq!(
            counts,
            Counts {
                cells: 2,
                updated: 1,
                deleted: 1,
                inserted: 1
            }
        );
        assert_eq!((counts.edits(), counts.rows()), (4, 3));
        assert!(matches!(
            edits.iter().last(),
            Some(Pending::Insert { values }) if values.len() == 1
        ));
    }
}
