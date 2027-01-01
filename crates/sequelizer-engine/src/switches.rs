//! Whether AI is on: one switch for the whole app and one per saved
//! connection. Both must be on. Beside it, whether other AI apps may ask
//! through Sequelizer, and what of each connection they are shown.

use std::collections::BTreeSet;

use crate::Protection;

/// The AI switches, as the person set them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSwitches {
    /// AI in Sequelizer at all.
    pub app: bool,
    /// The saved connections it is turned off for, by id.
    pub off: BTreeSet<i64>,
    /// New connections to a protected environment start with it off,
    /// rather than on and only suggesting.
    pub protected_start_off: bool,
    /// Other AI apps may ask through Sequelizer: off until turned on.
    pub outside: bool,
}

/// What other AI apps are shown of one connection. Ordered: each level
/// shows all the one before it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Sharing {
    /// They aren't told it exists.
    #[default]
    Nothing,
    /// Names, columns and what is known of them. They run nothing.
    Tables,
    /// They run reads and are sent the rows.
    Rows,
}

impl Sharing {
    pub const ALL: [Self; 3] = [Self::Nothing, Self::Tables, Self::Rows];

    /// A stable name for saving, never shown.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Tables => "tables",
            Self::Rows => "rows",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sharing| sharing.key() == key)
    }

    /// Whether moving to `self` must be confirmed by typing the database's
    /// name: rows of a protected environment leaving this Mac.
    #[must_use]
    pub fn needs_typed_confirmation(self, now: Self, protection: Protection) -> bool {
        protection == Protection::Protected && self == Self::Rows && now != Self::Rows
    }
}

impl Default for AiSwitches {
    fn default() -> Self {
        Self {
            app: true,
            off: BTreeSet::new(),
            protected_start_off: false,
            outside: false,
        }
    }
}

impl AiSwitches {
    /// Whether AI is on for `connection`; one that isn't saved has the
    /// app's switch alone.
    #[must_use]
    pub fn on(&self, connection: Option<i64>) -> bool {
        self.app && connection.is_none_or(|id| !self.off.contains(&id))
    }

    /// Whether other AI apps are answered at all.
    #[must_use]
    pub const fn answers_outside(&self) -> bool {
        self.app && self.outside
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_on_only_when_both_switches_are() {
        let both = AiSwitches::default();
        assert!(both.on(Some(1)) && both.on(None));
        let one = AiSwitches {
            off: BTreeSet::from([1]),
            ..AiSwitches::default()
        };
        assert!(!one.on(Some(1)));
        assert!(one.on(Some(2)) && one.on(None));
        let none = AiSwitches { app: false, ..one };
        assert!(!none.on(Some(1)) && !none.on(Some(2)) && !none.on(None));
    }

    #[test]
    fn other_apps_are_answered_only_once_turned_on_and_never_with_ai_off() {
        assert!(!AiSwitches::default().answers_outside());
        let on = AiSwitches {
            outside: true,
            ..AiSwitches::default()
        };
        assert!(on.answers_outside());
        assert!(!AiSwitches { app: false, ..on }.answers_outside());
    }

    #[test]
    fn rows_of_production_alone_wait_for_its_name() {
        let asks = |to: Sharing, now, protection| to.needs_typed_confirmation(now, protection);
        assert_eq!(Sharing::default(), Sharing::Nothing);
        assert!(asks(Sharing::Rows, Sharing::Tables, Protection::Protected));
        assert!(!asks(Sharing::Rows, Sharing::Rows, Protection::Protected));
        assert!(!asks(
            Sharing::Tables,
            Sharing::Nothing,
            Protection::Protected
        ));
        assert!(!asks(Sharing::Rows, Sharing::Nothing, Protection::Shared));
        for one in Sharing::ALL {
            assert_eq!(Sharing::from_key(one.key()), Some(one));
        }
    }
}
