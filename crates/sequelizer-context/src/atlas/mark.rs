//! Where a fact came from, and where it was last checked against the data.

use std::collections::BTreeMap;
use std::time::SystemTime;

use crate::Name;

/// Where a fact came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// Worked out on this Mac from names, types, keys and comments.
    Inferred,
    /// Written by the AI, from the catalog or sampled rows.
    Drafted,
    /// Seen in the person's own queries.
    Learned,
    /// Said by a person.
    Told,
}

impl Source {
    pub const ALL: [Self; 4] = [Self::Inferred, Self::Drafted, Self::Learned, Self::Told];

    /// As the store keeps it.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Inferred => "inferred",
            Self::Drafted => "drafted",
            Self::Learned => "learned",
            Self::Told => "told",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.key() == key)
    }
}

/// Where one fact came from: who said it and when, and what it was based
/// on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub source: Source,
    /// The person who said it, or the model that drafted it.
    pub by: Option<Box<str>>,
    pub at: SystemTime,
    /// What it was based on, a line each: "Values seen: 6 distinct in 412
    /// sampled rows", and the read that saw them.
    pub evidence: Vec<Box<str>>,
    /// The environment it was written on, by its id, where that is known.
    pub environment: Option<i64>,
}

impl Mark {
    #[must_use]
    pub const fn new(source: Source, at: SystemTime) -> Self {
        Self {
            source,
            by: None,
            at,
            evidence: Vec::new(),
            environment: None,
        }
    }

    #[must_use]
    pub fn by(self, by: &str) -> Self {
        Self {
            by: Some(by.into()),
            ..self
        }
    }

    #[must_use]
    pub fn with_evidence(self, evidence: Vec<Box<str>>) -> Self {
        Self { evidence, ..self }
    }

    /// Written on `environment`.
    #[must_use]
    pub fn on(self, environment: Option<i64>) -> Self {
        Self {
            environment,
            ..self
        }
    }
}

/// A fact checked against one environment's data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub environment: Box<str>,
    pub at: SystemTime,
    pub ok: bool,
    /// What was seen: "every value seen is 1 to 6", "values have decimals
    /// (12.50)".
    pub note: Box<str>,
}

/// How well a fact (or a table, or an area) is understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Unknown,
    /// Only worked out from names, or a check failed.
    Guessed,
    /// Drafted or learned, not yet checked.
    Partly,
    /// Said by a person, or checked against the data.
    Well,
}

impl Level {
    /// Out of 3, for weighing.
    #[must_use]
    pub const fn points(self) -> u64 {
        match self {
            Self::Unknown => 0,
            Self::Guessed => 1,
            Self::Partly => 2,
            Self::Well => 3,
        }
    }

    /// The level a share (0 to 100) of the points stands for.
    #[must_use]
    pub const fn of_percent(percent: u8) -> Self {
        match percent {
            0 => Self::Unknown,
            1..50 => Self::Guessed,
            50..80 => Self::Partly,
            _ => Self::Well,
        }
    }

    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Guessed => "guessed",
            Self::Partly => "partly",
            Self::Well => "well understood",
        }
    }
}

/// How well a fact that is said is understood: told by a person, or any
/// fact whose newest check passed, is well understood; one whose newest
/// check failed is a guess. A fact with no mark was kept before marks
/// were, by a person: told.
#[must_use]
pub fn level(mark: Option<&Mark>, checks: &[Check]) -> Level {
    let newest = checks.iter().max_by_key(|check| check.at);
    match (mark.map(|m| m.source), newest) {
        (_, Some(check)) if !check.ok => Level::Guessed,
        (None | Some(Source::Told), _) | (_, Some(_)) => Level::Well,
        (Some(Source::Drafted | Source::Learned), None) => Level::Partly,
        (Some(Source::Inferred), None) => Level::Guessed,
    }
}

/// What is kept about the facts of one database: each fact's mark and
/// its checks, by table and field key. The database's own facts are under
/// [`Ledger::DATABASE`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    marks: BTreeMap<(Name, Box<str>), Mark>,
    checks: BTreeMap<(Name, Box<str>), Vec<Check>>,
}

impl Ledger {
    /// Where the database's own facts (terms, rules) are kept.
    #[must_use]
    pub fn database() -> Name {
        Name::new("", "")
    }

    pub fn mark_fact(&mut self, table: Name, key: &str, mark: Mark) {
        self.marks.insert((table, key.into()), mark);
    }

    /// Keeps a check, in place of the last one on the same environment.
    pub fn check_fact(&mut self, table: Name, key: &str, check: Check) {
        let checks = self.checks.entry((table, key.into())).or_default();
        checks.retain(|c| c.environment != check.environment);
        checks.push(check);
    }

    #[must_use]
    pub fn mark(&self, table: &Name, key: &str) -> Option<&Mark> {
        // The map's key is owned; the lookup builds one, cheap and short.
        self.marks.get(&(table.clone(), key.into()))
    }

    #[must_use]
    pub fn checks(&self, table: &Name, key: &str) -> &[Check] {
        self.checks
            .get(&(table.clone(), key.into()))
            .map_or(&[], Vec::as_slice)
    }

    /// How well the fact `key` of `table`, which is said, is understood.
    #[must_use]
    pub fn level(&self, table: &Name, key: &str) -> Level {
        level(self.mark(table, key), self.checks(table, key))
    }

    /// The same marks and checks, each under the key `to` gives it.
    #[must_use]
    pub fn rekeyed(&self, to: impl Fn(&Name, &str) -> String) -> Self {
        let key = |(table, key): &(Name, Box<str>)| (table.clone(), to(table, key).into());
        Self {
            marks: self
                .marks
                .iter()
                .map(|(k, m)| (key(k), m.clone()))
                .collect(),
            checks: self
                .checks
                .iter()
                .map(|(k, c)| (key(k), c.clone()))
                .collect(),
        }
    }

    /// Every mark, by table and key.
    pub fn marks(&self) -> impl Iterator<Item = (&Name, &str, &Mark)> {
        self.marks
            .iter()
            .map(|((table, key), mark)| (table, &**key, mark))
    }

    /// Every fact checked, with its checks.
    pub fn all_checks(&self) -> impl Iterator<Item = (&Name, &str, &[Check])> {
        self.checks
            .iter()
            .map(|((table, key), checks)| (table, &**key, checks.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_fact_is_understood_by_where_it_came_from_and_its_newest_check() {
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let later = then + Duration::from_secs(60);
        let check = |ok, at| Check {
            environment: "staging".into(),
            at,
            ok,
            note: "".into(),
        };
        let drafted = Mark::new(Source::Drafted, then);
        assert_eq!(level(Some(&drafted), &[]), Level::Partly);
        assert_eq!(level(Some(&drafted), &[check(true, then)]), Level::Well);
        assert_eq!(
            level(Some(&drafted), &[check(true, then), check(false, later)]),
            Level::Guessed,
            "the newest check counts"
        );
        let told = Mark::new(Source::Told, then);
        assert_eq!(level(Some(&told), &[]), Level::Well);
        assert_eq!(
            level(None, &[]),
            Level::Well,
            "kept before marks: a person's"
        );
        assert_eq!(
            level(Some(&Mark::new(Source::Inferred, then)), &[]),
            Level::Guessed
        );
        assert_eq!(Source::from_key("learned"), Some(Source::Learned));
        assert_eq!(Level::of_percent(64), Level::Partly);
        assert_eq!(Level::of_percent(0), Level::Unknown);
    }
}
