//! What an environment allows. Teams name their environments as they
//! like (uat, preprod, dr); what Sequelizer allows in each comes from its
//! kind, one of three, so safety never depends on a name.

/// How carefully an environment is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protection {
    /// Production and anything like it: edits are
    /// confirmed by typing the database's name; the AI starts at suggest
    /// only and sends no values.
    Protected,
    /// Copies others rely on (staging, uat, qa): edits confirmed with a
    /// press; the AI may read, personal columns redacted.
    Shared,
    /// Copies only this person uses (local, a dump, a preview branch).
    Personal,
}

/// `host` without the domain every name in a Kubernetes cluster ends in,
/// which says nothing of whose it is: `cluster.local` isn't this machine.
#[must_use]
pub fn told_by(host: &str) -> &str {
    let ends = ".cluster.local";
    match host
        .len()
        .checked_sub(ends.len())
        .and_then(|at| host.split_at_checked(at))
    {
        Some((name, end)) if end.eq_ignore_ascii_case(ends) => name,
        _ => host,
    }
}

impl Protection {
    /// Strictest first: the order a person picks from.
    pub const ALL: [Self; 3] = [Self::Protected, Self::Shared, Self::Personal];

    /// A first guess at a new connection's kind, from its host and
    /// database names alone, for the person to confirm: a server on this
    /// Mac is personal, a name with a word such as `prod` or `live` is
    /// protected, one with `staging`, `uat`, `qa` or `test` is shared.
    /// `None` when the names say nothing.
    #[must_use]
    pub fn guess(host: &str, database: &str) -> Option<Self> {
        let host = told_by(host.trim()).to_ascii_lowercase();
        if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")
            || host.ends_with(".localhost")
        {
            return Some(Self::Personal);
        }
        let database = database.to_ascii_lowercase();
        let words = || {
            host.split(|c: char| !c.is_ascii_alphanumeric())
                .chain(database.split(|c: char| !c.is_ascii_alphanumeric()))
                .filter(|word| !word.is_empty())
        };
        let any = |names: &[&str]| words().any(|word| names.contains(&word));
        if any(&["prod", "production", "prd", "live"]) {
            Some(Self::Protected)
        } else if any(&[
            "staging", "stg", "stage", "uat", "qa", "test", "preprod", "sandbox",
        ]) {
            Some(Self::Shared)
        } else if any(&["dev", "local", "development"]) {
            Some(Self::Personal)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Protected => "Protected",
            Self::Shared => "Shared",
            Self::Personal => "Personal",
        }
    }

    /// What the kind decides, in a sentence.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Protected => {
                "Production and anything like it. Edits are confirmed by typing the database's name; the AI starts at suggest only and sends no values."
            }
            Self::Shared => {
                "Copies others rely on. Edits are confirmed with a press; the AI may read, with personal columns redacted."
            }
            Self::Personal => {
                "Copies only you use. Nothing is confirmed; the AI may read, personal columns included."
            }
        }
    }

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Protected => "protected",
            Self::Shared => "shared",
            Self::Personal => "personal",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|protection| protection.key() == key)
    }

    /// Whether moving an environment from `self` to `to` must be
    /// confirmed by typing the names of the databases it affects: any
    /// step away from protected.
    #[must_use]
    pub fn lowering_to(self, to: Self) -> bool {
        self == Self::Protected && to != Self::Protected
    }
}

/// An environment's colour: the window's bar, its pill and its dot. A
/// colour means nothing by itself: any environment takes any of them (the
/// person decided, 2026-12-23); how careful to be is its [`Protection`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hue {
    Red,
    Orange,
    Amber,
    Green,
    Teal,
    Cyan,
    Blue,
    Indigo,
    Purple,
    Pink,
    Brown,
    Grey,
}

impl Hue {
    /// Every colour, in the order a picker shows them.
    pub const ALL: [Self; 12] = [
        Self::Red,
        Self::Orange,
        Self::Amber,
        Self::Green,
        Self::Teal,
        Self::Cyan,
        Self::Blue,
        Self::Indigo,
        Self::Purple,
        Self::Pink,
        Self::Brown,
        Self::Grey,
    ];

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Amber => "amber",
            Self::Green => "green",
            Self::Teal => "teal",
            Self::Cyan => "cyan",
            Self::Blue => "blue",
            Self::Indigo => "indigo",
            Self::Purple => "purple",
            Self::Pink => "pink",
            Self::Brown => "brown",
            Self::Grey => "grey",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|hue| hue.key() == key)
    }

    /// The colour a new environment starts on until the person picks one:
    /// the first, in an order that keeps neighbours easy to tell apart,
    /// that none of `taken` has; with every colour taken, the first.
    #[must_use]
    pub fn free(taken: &[Self]) -> Self {
        const ORDER: [Hue; 12] = [
            Hue::Blue,
            Hue::Green,
            Hue::Purple,
            Hue::Orange,
            Hue::Teal,
            Hue::Pink,
            Hue::Amber,
            Hue::Indigo,
            Hue::Cyan,
            Hue::Brown,
            Hue::Grey,
            Hue::Red,
        ];
        ORDER
            .into_iter()
            .find(|hue| !taken.contains(hue))
            .unwrap_or(Self::Blue)
    }
}

/// The environments a new store starts with, in pipeline order: today's
/// four, which people rename, reorder or remove.
pub const STARTING_ENVIRONMENTS: [(&str, Protection, Hue); 4] = [
    ("local", Protection::Personal, Hue::Grey),
    ("development", Protection::Shared, Hue::Blue),
    ("staging", Protection::Shared, Hue::Amber),
    ("production", Protection::Protected, Hue::Red),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_and_unknown_keys_are_none() {
        for protection in Protection::ALL {
            assert_eq!(Protection::from_key(protection.key()), Some(protection));
        }
        for hue in Hue::ALL {
            assert_eq!(Hue::from_key(hue.key()), Some(hue));
        }
        assert_eq!(Protection::from_key("Production"), None);
        assert_eq!(Hue::from_key(""), None);
    }

    #[test]
    fn a_new_environment_starts_on_a_colour_nobody_has() {
        assert_eq!(Hue::free(&[]), Hue::Blue);
        assert_eq!(Hue::free(&[Hue::Blue, Hue::Green]), Hue::Purple);
        // The starting four leave eight free.
        let starting = STARTING_ENVIRONMENTS.map(|(_, _, hue)| hue);
        assert!(!starting.contains(&Hue::free(&starting)));
        // With every colour taken it still answers.
        assert_eq!(Hue::free(&Hue::ALL), Hue::Blue);
    }

    #[test]
    fn only_leaving_protected_needs_the_names_typed() {
        assert!(Protection::Protected.lowering_to(Protection::Shared));
        assert!(Protection::Protected.lowering_to(Protection::Personal));
        assert!(!Protection::Shared.lowering_to(Protection::Protected));
        assert!(!Protection::Shared.lowering_to(Protection::Personal));
        assert!(!Protection::Protected.lowering_to(Protection::Protected));
    }

    #[test]
    fn the_starting_environments_each_have_their_own_colour() {
        let hues = STARTING_ENVIRONMENTS.map(|(_, _, hue)| hue);
        for (at, hue) in hues.iter().enumerate() {
            assert!(!hues[..at].contains(hue), "{hue:?}");
        }
    }
}
