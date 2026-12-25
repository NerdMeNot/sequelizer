//! Where a lake is: what lists its tables, and how its files are reached.
//! What any saved connection has (host, login, database, encryption) is
//! kept with the connection; this is the rest. No secret is ever here.

/// A lake's place, besides its connection's own host, login and database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LakePlace {
    pub catalog: LakeCatalog,
    /// `None`: files on this computer, or a store anyone may read.
    pub keys: Option<StoreKeys>,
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

/// Whose store of objects it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectStore {
    /// Amazon S3, or `MinIO`, Ceph and others by their endpoint.
    S3,
    /// Cloudflare R2, by the account's id.
    R2,
    /// Google Cloud Storage, with its HMAC keys.
    Gcs,
}

impl ObjectStore {
    pub const ALL: [Self; 3] = [Self::S3, Self::R2, Self::Gcs];

    /// A stable name for saving, and `DuckDB`'s word for it.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::R2 => "r2",
            Self::Gcs => "gcs",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|store| store.key() == key)
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::S3 => "Amazon S3",
            Self::R2 => "Cloudflare R2",
            Self::Gcs => "Google Cloud",
        }
    }
}

/// How a store is signed in to; the secret half is kept with the
/// passwords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreKeys {
    pub store: ObjectStore,
    pub id: Box<str>,
    pub region: Option<Box<str>>,
    /// `host[:port]` of a store that isn't Amazon's, with `http://` one
    /// without TLS; for R2 the account's id.
    pub endpoint: Option<Box<str>>,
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

    #[test]
    fn stores_are_saved_by_a_name_that_stays() {
        for store in ObjectStore::ALL {
            assert_eq!(ObjectStore::from_key(store.key()), Some(store));
        }
        assert_eq!(ObjectStore::from_key("azure"), None);
    }
}
