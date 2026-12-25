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
}
