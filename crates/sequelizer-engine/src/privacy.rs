//! What the assistant may send to a model, per connection. The catalog's
//! facts (names, types, keys, sizes) always go; everything else here is
//! the person's choice, and starts strictest on production.

use std::sync::Arc;

use crate::Protection;

/// How many rows of a table (or of `pg_stats`' common values) may be sent.
pub const SAMPLE_ROWS: u16 = 50;

/// What happens to the values of personal columns (marked by the person,
/// or commented `[pii]`) when rows are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Personal {
    /// Never sent, not even redacted: their rows are left out.
    Never,
    /// Sent as `<redacted>`.
    Redacted,
    /// Sent as they are.
    Sent,
}

impl Personal {
    pub const ALL: [Self; 3] = [Self::Never, Self::Redacted, Self::Sent];

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Redacted => "redacted",
            Self::Sent => "sent",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|personal| personal.key() == key)
    }
}

/// What the assistant may send about one connection, beyond its catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AiPrivacy {
    /// The SQL the person is working on, and statements from the history.
    pub query_text: bool,
    /// Up to this many rows of a table, and common values from statistics.
    /// Zero sends no data values at all.
    pub sample_rows: u16,
    pub personal: Personal,
}

impl AiPrivacy {
    /// Where a new connection starts: a protected environment sends no data
    /// values.
    #[must_use]
    pub const fn default_for(protection: Protection) -> Self {
        match protection {
            Protection::Protected => Self {
                query_text: true,
                sample_rows: 0,
                personal: Personal::Never,
            },
            Protection::Shared => Self {
                query_text: true,
                sample_rows: SAMPLE_ROWS,
                personal: Personal::Redacted,
            },
            Protection::Personal => Self {
                query_text: true,
                sample_rows: SAMPLE_ROWS,
                personal: Personal::Sent,
            },
        }
    }

    /// Whether any value from a table may be sent.
    #[must_use]
    pub const fn sends_data(self) -> bool {
        self.sample_rows > 0
    }

    /// Whether moving to `self` from `now` must be confirmed by typing the
    /// database's name: sending more of production than before.
    #[must_use]
    pub fn needs_typed_confirmation(self, now: Self, protection: Protection) -> bool {
        protection == Protection::Protected
            && ((self.query_text && !now.query_text)
                || self.sample_rows > now.sample_rows
                || self.personal > now.personal)
    }
}

/// The columns people (or the AI, describing the database) marked personal
/// in Sequelizer, which the database itself says nothing of: they are
/// withheld as those commented `[pii]` are. Cloning is a pointer copy: it
/// travels with each read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Marked(Arc<[MarkedColumn]>);

/// One marked column, by the names the database has for it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MarkedColumn {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub column: Box<str>,
}

impl Marked {
    #[must_use]
    pub fn columns(&self) -> &[MarkedColumn] {
        &self.0
    }
}

impl FromIterator<MarkedColumn> for Marked {
    fn from_iter<I: IntoIterator<Item = MarkedColumn>>(columns: I) -> Self {
        Self(columns.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_sends_no_data_values() {
        let privacy = AiPrivacy::default_for(Protection::Protected);
        assert!(!privacy.sends_data());
        assert_eq!(privacy.personal, Personal::Never);
        assert_eq!(
            AiPrivacy::default_for(Protection::Shared).personal,
            Personal::Redacted
        );
        assert_eq!(
            AiPrivacy::default_for(Protection::Personal).personal,
            Personal::Sent
        );
    }

    #[test]
    fn sending_more_of_production_needs_the_name_and_less_never_does() {
        let strict = AiPrivacy::default_for(Protection::Protected);
        let rows = AiPrivacy {
            sample_rows: SAMPLE_ROWS,
            ..strict
        };
        let no_text = AiPrivacy {
            query_text: false,
            ..strict
        };
        assert!(rows.needs_typed_confirmation(strict, Protection::Protected));
        assert!(!strict.needs_typed_confirmation(rows, Protection::Protected));
        assert!(!no_text.needs_typed_confirmation(strict, Protection::Protected));
        assert!(strict.needs_typed_confirmation(no_text, Protection::Protected));
        assert!(!rows.needs_typed_confirmation(strict, Protection::Shared));
    }

    #[test]
    fn personal_keys_round_trip() {
        for personal in Personal::ALL {
            assert_eq!(Personal::from_key(personal.key()), Some(personal));
        }
        assert_eq!(Personal::from_key("yes"), None);
    }
}
