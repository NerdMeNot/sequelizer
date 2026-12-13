//! What an environment allows. Teams name their environments as they
//! like (uat, preprod, dr); what Sequelizer allows in each comes from its
//! kind, one of three, so safety never depends on a name.

/// How carefully an environment is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Protection {
    /// Production and anything like it: edits and Admin actions are
    /// confirmed by typing the database's name; the AI starts at suggest
    /// only and sends no values.
    Protected,
    /// Copies others rely on (staging, uat, qa): edits confirmed with a
    /// press; the AI may read, personal columns redacted.
    Shared,
    /// Copies only this person uses (local, a dump, a preview branch).
    Personal,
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
        let host = host.trim().to_ascii_lowercase();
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
                "Production and anything like it. Edits and Admin actions are confirmed by typing the database's name; the AI starts at suggest only and sends no values."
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

    /// The colours an environment of this kind may take. Red is
    /// protected's alone, so red always means take care.
    #[must_use]
    pub const fn hues(self) -> &'static [Hue] {
        match self {
            Self::Protected => &[Hue::Red],
            Self::Shared => &[Hue::Amber, Hue::Blue, Hue::Purple],
            Self::Personal => &[Hue::Green, Hue::Grey],
        }
    }

    /// Whether moving an environment from `self` to `to` must be
    /// confirmed by typing the names of the databases it affects: any
    /// step away from protected.
    #[must_use]
    pub fn lowering_to(self, to: Self) -> bool {
        self == Self::Protected && to != Self::Protected
    }
}

/// An environment's colour: the window's bar, its pill and its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hue {
    Red,
    Amber,
    Blue,
    Purple,
    Green,
    Grey,
}

impl Hue {
    pub const ALL: [Self; 6] = [
        Self::Red,
        Self::Amber,
        Self::Blue,
        Self::Purple,
        Self::Green,
        Self::Grey,
    ];

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Red => "red",
            Self::Amber => "amber",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Green => "green",
            Self::Grey => "grey",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|hue| hue.key() == key)
    }

    /// The colour `protection` takes when this one isn't one of its own.
    #[must_use]
    pub fn within(self, protection: Protection) -> Self {
        let hues = protection.hues();
        if hues.contains(&self) {
            self
        } else {
            hues.first().copied().unwrap_or(Self::Grey)
        }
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
    fn red_is_protected_alone() {
        for protection in Protection::ALL {
            assert_eq!(
                protection.hues().contains(&Hue::Red),
                protection == Protection::Protected
            );
        }
        assert_eq!(Hue::Red.within(Protection::Shared), Hue::Amber);
        assert_eq!(Hue::Green.within(Protection::Protected), Hue::Red);
        assert_eq!(Hue::Purple.within(Protection::Shared), Hue::Purple);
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
    fn the_starting_environments_keep_their_colours_within_their_kinds() {
        for (_, protection, hue) in STARTING_ENVIRONMENTS {
            assert_eq!(hue.within(protection), hue);
        }
    }
}
