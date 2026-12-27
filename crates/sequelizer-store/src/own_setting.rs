//! The settings one saved connection has to itself: forgotten with it.

/// A setting of one saved connection's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnSetting {
    /// What its token allowed when it was last opened.
    Token,
    /// It isn't watched.
    Unwatched,
    /// New tables are described by themselves.
    DescribeNew,
    /// A person said it is the database it is kept under, unlike as it is.
    SameDatabase,
}

impl OwnSetting {
    pub(crate) const ALL: [Self; 4] = [
        Self::Token,
        Self::Unwatched,
        Self::DescribeNew,
        Self::SameDatabase,
    ];

    /// Its key, for `connection`.
    #[must_use]
    pub fn key(self, connection: i64) -> String {
        let name = match self {
            Self::Token => "token",
            Self::Unwatched => "watch.off",
            Self::DescribeNew => "describe.new",
            Self::SameDatabase => "same.database",
        };
        format!("{name}:{connection}")
    }
}
