//! What Monitor shows of a server as it is now: its sessions and what
//! they wait on, how full it is, and the copies that follow it.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::time::Duration;

use crate::sessions::{Activity, Chain, Session, State};
use crate::trouble::Trouble;

/// A table others are waiting for, and the session at the head of the wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub schema: Box<str>,
    pub table: Box<str>,
    /// The session that waits on nobody and whom the others wait on.
    pub by: i32,
    /// It has a transaction open, which ending it undoes.
    pub open: bool,
    /// How many wait behind it, and how long the longest of those waiting
    /// for the table has.
    pub waiting: usize,
    pub longest: Duration,
}

impl Held {
    /// "Session 4121 holds a lock on sales.refunds. 3 others wait, the
    /// longest for 6 minutes."
    #[must_use]
    pub fn said(&self) -> String {
        let Self {
            schema, table, by, ..
        } = self;
        let count = |n: u64, one: &str| {
            let s = if n == 1 { "" } else { "s" };
            format!("{n} {one}{s}")
        };
        let long = match self.longest.as_secs() {
            seconds @ 0..60 => count(seconds, "second"),
            seconds @ 60..3_600 => count(seconds / 60, "minute"),
            seconds => count(seconds / 3_600, "hour"),
        };
        let wait = match self.waiting {
            0 | 1 => format!("1 other has waited for {long}."),
            n => format!("{n} others wait, the longest for {long}."),
        };
        format!("Session {by} holds a lock on {schema}.{table}. {wait}")
    }
}

impl Activity {
    /// Who holds up `waiter`: the head of the wait it is in.
    #[must_use]
    pub fn held_up_by(&self, waiter: i32) -> Option<Chain> {
        self.chains()
            .into_iter()
            .find(|chain| chain.waiters.iter().any(|(pid, _)| *pid == waiter))
    }
}

/// The server this one replays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upstream {
    /// How far behind the last replayed change is.
    pub lag: Option<Duration>,
    /// Changes are arriving now.
    pub receiving: bool,
}

/// The shortest wait worth saying: a lock is taken and given many times a
/// second on a healthy server.
const STUCK: Duration = Duration::from_secs(1);
/// And one a person is called for, whatever they are looking at.
const TROUBLING: Duration = Duration::from_secs(10);

/// One read of the server.
#[derive(Debug, Clone, PartialEq)]
pub struct Now {
    /// The server's clock, in seconds since 1970.
    pub at: i64,
    /// Who is asking.
    pub login: Box<str>,
    pub activity: Activity,
    /// Of a hundred reads, how many were found in memory.
    pub from_memory: Option<f64>,
    /// This server is itself a copy of another.
    pub upstream: Option<Upstream>,
    pub copies: Vec<Copied>,
}

/// A server replaying this one's changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub name: Box<str>,
    /// How far behind it is; none where the server doesn't say.
    pub behind: Option<Duration>,
    /// The bytes sent to it so far, to be held against the read before.
    pub sent: Option<u64>,
    /// The log kept for it, in bytes.
    pub kept: Option<u64>,
    /// Hidden from this login.
    pub hidden: bool,
}

/// Which sessions are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Which {
    #[default]
    All,
    Running,
    Waiting,
    Idle,
}

impl Which {
    pub const ALL: [Self; 4] = [Self::All, Self::Running, Self::Waiting, Self::Idle];

    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Idle => "Idle",
        }
    }

    fn holds(self, session: &Session) -> bool {
        let waits = !session.blocked_by.is_empty();
        match self {
            Self::All => true,
            Self::Running => session.state == State::Active && !waits,
            Self::Waiting => waits,
            Self::Idle => session.state == State::Idle || session.state.idle_in_transaction(),
        }
    }
}

impl Session {
    /// What it calls itself, or the login it signed in as.
    #[must_use]
    pub fn who(&self) -> &str {
        if self.application.is_empty() {
            &self.user
        } else {
            &self.application
        }
    }

    /// How long it has been at what it is doing: a transaction left open
    /// counts from its start, anything else from when it began.
    #[must_use]
    pub fn doing_for(&self) -> Option<Duration> {
        let open = self
            .state
            .idle_in_transaction()
            .then_some(self.transaction_for);
        open.flatten().or(self.state_for)
    }

    /// "Waiting on 4121", "Idle in a transaction", "Running (you)".
    #[must_use]
    pub fn doing(&self) -> String {
        if let Some(on) = self.blocked_by.first() {
            return format!("Waiting on {on}");
        }
        let doing = match self.state {
            State::Active => "Running",
            State::Idle => "Idle",
            State::IdleInTransaction => "Idle in a transaction",
            State::Aborted => "Idle in a failed transaction",
            State::Other => "Busy",
            State::Hidden => "Hidden from this login",
        };
        if self.ours {
            format!("{doing} (you)")
        } else {
            doing.to_owned()
        }
    }
}

impl Now {
    /// What a person is needed for, as the dot on the rail says it;
    /// `None` for a login that isn't told how long the others wait.
    #[must_use]
    pub fn trouble(&self) -> Option<Trouble> {
        let sessions = self.activity.sessions.iter();
        let waits = sessions
            .filter(|session| !session.blocked_by.is_empty())
            .filter_map(|session| session.state_for)
            .filter(|long| *long >= TROUBLING);
        self.activity.sees_all.then(|| Trouble {
            waiting: u64::try_from(waits.clone().count()).unwrap_or(u64::MAX),
            waited: waits.max().unwrap_or_default().as_secs(),
            connections: self.activity.total,
            allowed: self.activity.max,
        })
    }

    /// The chains someone has waited on for a while, the longest first.
    #[must_use]
    pub fn stuck(&self) -> Vec<Chain> {
        let waited = |chain: &Chain| {
            let waiters = chain.waiters.iter();
            waiters
                .filter_map(|(pid, _)| self.activity.session(*pid)?.state_for)
                .max()
                .unwrap_or_default()
        };
        let mut chains = self.activity.chains();
        // A login that can't see how long is told all the same.
        chains.retain(|chain| !self.activity.sees_all || waited(chain) >= STUCK);
        chains.sort_by_key(|chain| Reverse((chain.waiters.len(), waited(chain))));
        chains
    }

    /// The session whose transaction has been open longest.
    #[must_use]
    pub fn longest(&self) -> Option<(&Session, Duration)> {
        let open = self.activity.sessions.iter().filter(|s| !s.ours);
        open.filter_map(|session| Some((session, session.transaction_for?)))
            .max_by_key(|(_, long)| *long)
    }

    /// The sessions of `which`: whoever holds others up and who waits
    /// first, then what runs, then the idle; each the longest first.
    #[must_use]
    pub fn listed(&self, which: Which) -> Vec<&Session> {
        let holds_up: BTreeSet<i32> = self
            .activity
            .sessions
            .iter()
            .flat_map(|session| session.blocked_by.iter().copied())
            .collect();
        let rank = |session: &Session| match session.state {
            _ if holds_up.contains(&session.pid) => 0,
            _ if !session.blocked_by.is_empty() => 1,
            State::IdleInTransaction | State::Aborted => 2,
            State::Active | State::Other => 3,
            State::Hidden => 4,
            State::Idle => 5,
        };
        let sessions = self.activity.sessions.iter();
        let mut listed: Vec<&Session> = sessions.filter(|s| which.holds(s)).collect();
        listed.sort_by_key(|s| (rank(s), Reverse(s.doing_for()), s.pid));
        listed
    }
}

/// Bytes a second between two reads of one copy; none when it began again
/// meanwhile, or no time went by.
#[must_use]
pub fn rate(before: u64, now: u64, went_by: Duration) -> Option<f64> {
    let sent = now.checked_sub(before)?;
    let sent = u32::try_from(sent / 1_024).unwrap_or(u32::MAX);
    let seconds = went_by.as_secs_f64();
    (seconds > 0.).then(|| f64::from(sent) * 1_024. / seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(pid: i32, state: State, secs: u64, blocked_by: &[i32]) -> Session {
        let long = Some(Duration::from_secs(secs));
        Session {
            pid,
            user: "app".into(),
            application: Box::default(),
            client: None,
            state,
            transaction_for: long.filter(|_| state != State::Idle),
            state_for: long,
            waiting: None,
            blocked_by: blocked_by.into(),
            query: None,
            since: None,
            ours: false,
        }
    }

    fn now(sessions: Vec<Session>) -> Now {
        Now {
            at: 0,
            login: "app".into(),
            activity: Activity {
                sessions,
                sees_all: true,
                ..Activity::default()
            },
            from_memory: None,
            upstream: None,
            copies: Vec::new(),
        }
    }

    #[test]
    fn who_holds_others_up_is_listed_first() {
        let now = now(vec![
            session(1, State::Idle, 900, &[]),
            session(2, State::Active, 5, &[]),
            session(3, State::Active, 40, &[4]),
            session(4, State::IdleInTransaction, 372, &[]),
            session(5, State::Active, 90, &[4]),
            session(6, State::Active, 60, &[]),
        ]);
        let pids = |which| -> Vec<i32> { now.listed(which).iter().map(|s| s.pid).collect() };
        assert_eq!(pids(Which::All), [4, 5, 3, 6, 2, 1]);
        assert_eq!(pids(Which::Running), [6, 2]);
        assert_eq!(pids(Which::Waiting), [5, 3]);
        assert_eq!(pids(Which::Idle), [4, 1]);
        assert_eq!(now.longest().map(|(s, _)| s.pid), Some(4));
        assert_eq!(now.stuck().len(), 1);
        let trouble = now.trouble().unwrap();
        assert_eq!((trouble.waiting, trouble.waited), (2, 90));
    }

    #[test]
    fn a_moment_on_a_lock_is_not_stuck() {
        let mut now = now(vec![
            session(1, State::Active, 0, &[]),
            session(2, State::Active, 0, &[1]),
        ]);
        assert_eq!(now.stuck().len(), 0);
        assert_eq!(now.activity.waiting(), 1);
        now.activity.sees_all = false;
        assert_eq!(now.stuck().len(), 1, "how long isn't told, that it is is");
    }

    #[test]
    fn what_a_session_does_is_said_in_words() {
        let mut one = session(1, State::Active, 3, &[]);
        assert_eq!((one.doing().as_str(), one.who()), ("Running", "app"));
        one.ours = true;
        one.application = "Sequelizer".into();
        assert_eq!(
            (one.doing().as_str(), one.who()),
            ("Running (you)", "Sequelizer")
        );
        assert_eq!(session(1, State::Active, 3, &[9]).doing(), "Waiting on 9");
        let mut left = session(1, State::IdleInTransaction, 300, &[]);
        left.state_for = Some(Duration::from_secs(2));
        assert_eq!(left.doing_for(), Some(Duration::from_secs(300)));
    }

    #[test]
    fn a_rate_needs_time_and_the_same_copy() {
        let ten = Duration::from_secs(10);
        assert_eq!(rate(0, 10_240, ten), Some(1_024.));
        assert_eq!(rate(5, 4, ten), None);
        assert_eq!(rate(0, 5, Duration::ZERO), None);
    }

    #[test]
    fn a_held_table_is_said_with_who_holds_it_and_who_waits() {
        let held = |waiting, longest| Held {
            schema: "sales".into(),
            table: "refunds".into(),
            by: 4121,
            open: true,
            waiting,
            longest: Duration::from_secs(longest),
        };
        assert_eq!(
            held(3, 372).said(),
            "Session 4121 holds a lock on sales.refunds. 3 others wait, the longest for 6 minutes."
        );
        assert_eq!(
            held(1, 60).said(),
            "Session 4121 holds a lock on sales.refunds. 1 other has waited for 1 minute."
        );
    }
}
