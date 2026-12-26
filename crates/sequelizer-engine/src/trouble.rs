//! Whether something on a server needs a person: one small read, for the
//! dot on the rail. Only what any login may see.

/// What a check found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Trouble {
    /// Sessions on this database that have waited on a lock for a while.
    pub waiting: u64,
    /// How long the longest of them has, in seconds.
    pub waited: u64,
    /// Connections open on the whole server, and how many it allows.
    pub connections: u64,
    pub allowed: u64,
}

impl Trouble {
    /// What is wrong, in a line; `None` when nothing is.
    #[must_use]
    pub fn said(&self) -> Option<String> {
        if self.waiting > 0 {
            let who = if self.waiting == 1 {
                "1 session has".to_owned()
            } else {
                format!("{} sessions have", self.waiting)
            };
            let long = match self.waited {
                0..60 => format!("{} s", self.waited),
                60..3_600 => format!("{} min", self.waited / 60),
                _ => format!("{} h", self.waited / 3_600),
            };
            return Some(format!("{who} waited on a lock, up to {long}"));
        }
        self.is_almost_full().then(|| {
            format!(
                "{} of {} connections are in use",
                self.connections, self.allowed
            )
        })
    }

    /// Nine tenths full: new connections are about to be refused.
    #[must_use]
    pub const fn is_almost_full(&self) -> bool {
        self.allowed > 0 && self.connections.saturating_mul(10) >= self.allowed.saturating_mul(9)
    }
}

#[cfg(test)]
mod tests {
    use super::Trouble;

    #[test]
    fn only_what_needs_a_person_is_said() {
        let of = |waiting, waited, connections, allowed| {
            Trouble {
                waiting,
                waited,
                connections,
                allowed,
            }
            .said()
        };
        assert_eq!(of(0, 0, 42, 100), None);
        assert_eq!(of(0, 0, 89, 100), None);
        assert_eq!(of(0, 0, 0, 0), None, "a limit unknown is no trouble");
        assert_eq!(
            of(0, 0, 90, 100).as_deref(),
            Some("90 of 100 connections are in use")
        );
        assert_eq!(
            of(1, 45, 99, 100).as_deref(),
            Some("1 session has waited on a lock, up to 45 s")
        );
        assert_eq!(
            of(3, 845, 5, 100).as_deref(),
            Some("3 sessions have waited on a lock, up to 14 min")
        );
    }
}
