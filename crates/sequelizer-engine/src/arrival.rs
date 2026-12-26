//! What a window shows when a database is first opened in it: its tables,
//! most used first, and which of them this login may open. Read in one
//! round trip, from the catalog and the activity statistics; no row is
//! read.

/// A database at first sight.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrival {
    /// The database's size on disk.
    pub bytes: u64,
    /// Tables, a partitioned table counted once, outside the system's
    /// schemas.
    pub tables: u64,
    /// Those of them this login may read at least one column of.
    pub readable: u64,
    /// The first of them: those it may open, then by reads since the
    /// server's statistics began, then by size.
    pub listed: Vec<Listed>,
    /// What an admin would run to let this login read the rest, when
    /// there is a rest.
    pub allow: Option<Box<str>>,
    /// With no table at all: the other databases on this server the login
    /// may connect to, largest first. The wrong one is the usual reason.
    pub elsewhere: Vec<Elsewhere>,
    /// With more than [`MANY`] tables, the schemas they are in: the first of
    /// them, in the tables' order. A list of tables says little there.
    pub schemas: Vec<Held>,
    /// How many schemas have tables, when `schemas` says any.
    pub schemas_in_all: u64,
}

/// More tables than a person reads through.
pub const MANY: u32 = 500;

impl Arrival {
    /// Whether the engine says how big each table is. One that doesn't
    /// says none is any size, which would read as empty tables.
    #[must_use]
    pub fn is_sized(&self) -> bool {
        self.listed.iter().any(|table| table.bytes > 0)
    }

    /// Whether the server has counted any read, so that the tables are in
    /// order of use; otherwise they are in order of size.
    #[must_use]
    pub fn by_use(&self) -> bool {
        self.listed.iter().any(|table| table.reads > 0)
    }

    /// The schemas to say instead of every table: many tables, in more than
    /// one.
    #[must_use]
    pub fn by_schema(&self) -> Option<&[Held]> {
        (self.schemas.len() > 1).then_some(&self.schemas)
    }
}

/// A table, how big it is and how much it is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub schema: Box<str>,
    pub name: Box<str>,
    /// The planner's estimate; none before the table is first analysed.
    pub rows: Option<u64>,
    /// On disk, with its indexes.
    pub bytes: u64,
    /// Scans of it and of its indexes since the statistics began.
    pub reads: u64,
    pub readable: bool,
}

/// A schema and what its tables come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub name: Box<str>,
    pub tables: u64,
    /// Those of them this login may open.
    pub readable: u64,
    /// The planner's estimates together; none while a table isn't analysed.
    pub rows: Option<u64>,
    pub bytes: u64,
    /// Those of its busiest table: making a key scans a table once, which
    /// in hundreds of idle ones would add up to more than real use.
    pub reads: u64,
}

/// Another database on the same server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub name: Box<str>,
    pub bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::{Arrival, Listed};

    #[test]
    fn tables_are_by_use_only_once_a_read_was_counted() {
        let table = |reads| Listed {
            schema: "public".into(),
            name: "orders".into(),
            rows: None,
            bytes: 8_192,
            reads,
            readable: true,
        };
        let of = |listed| Arrival {
            listed,
            ..Arrival::default()
        };
        assert!(!of(vec![]).by_use());
        assert!(!of(vec![table(0)]).by_use());
        assert!(of(vec![table(0), table(3)]).by_use());
    }
}
