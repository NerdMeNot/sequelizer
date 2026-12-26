//! Where a lake is: what lists its tables.
//! What any saved connection has (host, login, database, encryption) is
//! kept with the connection; this is the rest. No secret is ever here.

/// A lake's place, besides its connection's own host, login and database,
/// and what its files are reached with (`storage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LakePlace {
    pub catalog: LakeCatalog,
}

/// The database that lists a lake's tables, files and snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LakeCatalog {
    /// A PostgreSQL database, the connection's: many people at once.
    Postgres {
        /// The schema the lake's own tables are in, when not `public`.
        schema: Option<Box<str>>,
    },
    /// A `DuckDB` file: one program at a time.
    DuckDb { path: Box<str> },
    /// An `SQLite` file: a few programs on one computer.
    Sqlite { path: Box<str> },
}

impl LakeCatalog {
    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Postgres { .. } => "postgres",
            Self::DuckDb { .. } => "duckdb",
            Self::Sqlite { .. } => "sqlite",
        }
    }

    /// The file it is, when it is one.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Postgres { .. } => None,
            Self::DuckDb { path } | Self::Sqlite { path } => Some(path),
        }
    }

    #[must_use]
    pub const fn display_name(&self) -> &'static str {
        match self {
            Self::Postgres { .. } => "PostgreSQL",
            Self::DuckDb { .. } => "DuckDB file",
            Self::Sqlite { .. } => "SQLite file",
        }
    }
}

/// What people would call the lake listed in the file at `path`: the
/// file's name without what follows its first dot.
#[must_use]
pub fn name_of(path: &str) -> &str {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.split_once('.').map_or(file, |(stem, _)| stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_called_by_its_name() {
        assert_eq!(name_of("/data/lakes/shop.ducklake"), "shop");
        assert_eq!(name_of("shop.meta.sqlite"), "shop");
        assert_eq!(name_of("C:\\lakes\\shop"), "shop");
        assert_eq!(name_of(""), "");
    }
}
