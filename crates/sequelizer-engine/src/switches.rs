//! Whether AI is on: one switch for the whole app and one per saved
//! connection. Both must be on.

use std::collections::BTreeSet;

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
}

impl Default for AiSwitches {
    fn default() -> Self {
        Self {
            app: true,
            off: BTreeSet::new(),
            protected_start_off: false,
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
}
