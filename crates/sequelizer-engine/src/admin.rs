//! What the Admin surface shows about a server: who is connected, what
//! each session is doing, and which sessions wait on which.
//!
//! Engine-neutral: a driver reads these from its own views
//! (`pg_stat_activity` and `pg_blocking_pids` for Postgres). No table row
//! is ever part of them.

use std::collections::BTreeSet;
use std::time::Duration;

/// The sessions on a database, read at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Activity {
    /// The sessions worth showing: those doing something, in a
    /// transaction, or holding up another session, longest transaction
    /// first. Idle sessions are counted in `idle`, not listed.
    pub sessions: Vec<Session>,
    /// Idle sessions on this database, folded out of the list.
    pub idle: u64,
    /// Client sessions on the whole server, and how many it allows.
    pub total: u64,
    pub max: u64,
    /// Whether this login sees every session's query and wait. Without it
    /// the server hides them for other logins' sessions, and chains of
    /// waits can't be followed.
    pub sees_all: bool,
    /// More sessions were worth showing than were read.
    pub more: bool,
}

/// What a login may see and do on the Admin surface, area by area, read
/// from the server's own grants. The words come from the driver: each
/// engine names its own rights and the statement that would grant them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub login: Box<str>,
    /// What lets it cancel or end sessions other than its own.
    pub rights: Rights,
    /// Why it may end a session, in the engine's words, said before it
    /// does.
    pub because: Box<str>,
    pub areas: Vec<Area>,
}

impl Access {
    /// The area `key`, if the engine has it.
    #[must_use]
    pub fn area(&self, key: AreaKey) -> Option<&Area> {
        self.areas.iter().find(|area| area.key == key)
    }

    /// Whether anything on the Admin surface is closed to this login.
    #[must_use]
    pub fn limited(&self) -> bool {
        self.areas.iter().any(|area| area.needs.is_some())
    }
}

/// One part of Admin, and how much of it this login has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Area {
    pub key: AreaKey,
    pub level: Level,
    /// What the login sees or may do there.
    pub sees: Box<str>,
    /// What would give it the rest: a statement a DBA can run, or who
    /// must do it. `None` when it has all of it.
    pub needs: Option<Box<str>>,
}

/// The parts of Admin a login's rights decide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AreaKey {
    Sessions,
    EndSession,
    Maintenance,
    Settings,
    Roles,
    Replication,
    Freeze,
}

impl AreaKey {
    /// Its name on screen.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sessions => "Sessions and locks",
            Self::EndSession => "End or cancel a session",
            Self::Maintenance => "Maintenance",
            Self::Settings => "Server settings",
            Self::Roles => "Roles and access",
            Self::Replication => "Replication",
            Self::Freeze => "Freeze and dead rows",
        }
    }
}

/// How much of an area a login has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// All of it.
    Full,
    /// Some of it: its own sessions, the tables it owns.
    Partly,
    /// It sees everything and may change nothing.
    Read,
    /// None of it.
    No,
}

impl Level {
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Full => "Yes",
            Self::Partly => "Partly",
            Self::Read => "Read",
            Self::No => "No",
        }
    }
}

/// What lets a login cancel or end sessions other than its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Rights {
    /// Only its own login's sessions.
    #[default]
    Own,
    /// Any session but a superuser's (Postgres: `pg_signal_backend`).
    Others,
    /// Any session.
    Superuser,
}

/// One client session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The server's id for it (a Postgres pid).
    pub pid: i32,
    /// The login it signed in as.
    pub user: Box<str>,
    /// What the client called itself; empty when it didn't say.
    pub application: Box<str>,
    /// Where it connects from; `None` for a local socket or when hidden.
    pub client: Option<Box<str>>,
    pub state: State,
    /// How long its transaction has been open.
    pub transaction_for: Option<Duration>,
    /// How long it has been in `state`.
    pub state_for: Option<Duration>,
    /// What it is waiting for ("Lock: transactionid"), if anything.
    pub waiting: Option<Box<str>>,
    /// The sessions it waits on for a lock.
    pub blocked_by: Box<[i32]>,
    /// Its current or last statement, cut short; `None` when the server
    /// hides it from this login.
    pub query: Option<Box<str>>,
    /// Whether this login may cancel or end it: its own login's, with the
    /// right to signal others' (`pg_signal_backend`), or as a superuser.
    pub may_signal: bool,
    /// The session is a superuser's: only a superuser may signal it.
    pub superuser: bool,
    /// The idle-in-transaction timeout its login's new sessions get from a
    /// login or database default ("5min"), if one is set: the session may
    /// predate it.
    pub idle_timeout: Option<Box<str>>,
    /// When it connected, in seconds since 1970; `None` when hidden.
    pub since: Option<i64>,
    /// Sequelizer's own, as the login that asks.
    pub ours: bool,
}

/// What a session is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Running a statement.
    Active,
    /// Connected, doing nothing, holding no transaction.
    Idle,
    /// Inside a transaction, between statements: it holds its locks while
    /// the client does something else.
    IdleInTransaction,
    /// Inside a transaction a statement failed in; it holds its locks
    /// until the client rolls back.
    Aborted,
    /// Another state the engine reports (a fast-path call, disabled).
    Other,
    /// The server doesn't tell this login.
    Hidden,
}

impl State {
    /// The words for it on screen.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
            Self::IdleInTransaction => "idle in transaction",
            Self::Aborted => "idle in failed transaction",
            Self::Other => "other",
            Self::Hidden => "hidden",
        }
    }

    /// Whether it holds a transaction open without running anything.
    #[must_use]
    pub const fn idle_in_transaction(self) -> bool {
        matches!(self, Self::IdleInTransaction | Self::Aborted)
    }
}

impl Session {
    /// Whether cancelling would do anything: only a running statement can
    /// be cancelled. A session idle in a transaction has nothing to
    /// cancel; only ending it releases its locks.
    #[must_use]
    pub const fn cancel_helps(&self) -> bool {
        matches!(self.state, State::Active)
    }
}

/// A session that others wait on, and who waits, directly or behind
/// another waiter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// The session at the head: it waits on nobody shown.
    pub head: i32,
    /// The waiters in tree order, each with its depth (1 waits on the
    /// head directly).
    pub waiters: Vec<(i32, u32)>,
}

impl Activity {
    /// The session with this pid, if listed.
    #[must_use]
    pub fn session(&self, pid: i32) -> Option<&Session> {
        self.sessions.iter().find(|session| session.pid == pid)
    }

    /// Sessions waiting on a lock.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.sessions
            .iter()
            .filter(|session| !session.blocked_by.is_empty())
            .count()
    }

    /// Who holds up whom, worst first: one chain per session at the head
    /// of a wait, most waiters first. A cycle (a deadlock, which the
    /// server breaks within `deadlock_timeout`) is shown from its
    /// lowest pid.
    #[must_use]
    pub fn chains(&self) -> Vec<Chain> {
        let blocked: BTreeSet<i32> = self
            .sessions
            .iter()
            .filter(|session| !session.blocked_by.is_empty())
            .map(|session| session.pid)
            .collect();
        let blockers: BTreeSet<i32> = self
            .sessions
            .iter()
            .flat_map(|session| session.blocked_by.iter().copied())
            .collect();
        // Heads wait on nobody; a cycle has none, so its lowest pid leads.
        let heads: Vec<i32> = blockers
            .iter()
            .copied()
            .filter(|pid| !blocked.contains(pid))
            .collect();
        let mut seen = BTreeSet::new();
        let mut chains: Vec<Chain> = heads
            .into_iter()
            .map(|head| self.chain(head, &mut seen))
            .collect();
        for pid in &blockers {
            if !seen.contains(pid) {
                let chain = self.chain(*pid, &mut seen);
                chains.push(chain);
            }
        }
        chains.sort_by_key(|chain| std::cmp::Reverse(chain.waiters.len()));
        chains
    }

    fn chain(&self, head: i32, seen: &mut BTreeSet<i32>) -> Chain {
        seen.insert(head);
        let mut waiters = Vec::new();
        let mut stack = vec![(head, 0_u32)];
        while let Some((pid, depth)) = stack.pop() {
            if depth > 0 {
                waiters.push((pid, depth));
            }
            // Pushed in reverse so the lowest pid comes out first.
            let mut next: Vec<i32> = self
                .sessions
                .iter()
                .filter(|session| session.blocked_by.contains(&pid))
                .map(|session| session.pid)
                .filter(|waiter| seen.insert(*waiter))
                .collect();
            next.sort_unstable_by(|a, b| b.cmp(a));
            stack.extend(next.into_iter().map(|waiter| (waiter, depth + 1)));
        }
        Chain { head, waiters }
    }
}

/// Where a default for new sessions goes: one login's sessions, or every
/// session on the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applies {
    Login(Box<str>),
    Database,
}

/// What to ask of another session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// Stop its running statement; the session stays connected.
    Cancel,
    /// End the session: its open transaction rolls back and its locks
    /// are released.
    Terminate,
}

impl Signal {
    /// The words on its button.
    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::Cancel => "Cancel its query",
            Self::Terminate => "End session",
        }
    }
}

/// The server's housekeeping, as Admin's overview and Maintenance read
/// it: what needs doing, and the facts that say how urgent it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Upkeep {
    /// What needs doing, most urgent first.
    pub jobs: Vec<Job>,
    /// How old the database's oldest unfrozen transaction is.
    pub oldest: Option<Oldest>,
    /// The table with the most dead rows, if any has many.
    pub dead: Option<Dead>,
    pub replicas: Replicas,
    /// A server setting worth changing for the server's sake, worded as a
    /// job: its SQL is shown, and it is changed on Server settings.
    pub setting: Option<Note>,
}

/// Advice that is acted on elsewhere, worded by the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub urgency: Urgency,
    pub title: Box<str>,
    pub why: Box<str>,
    pub sql: Box<str>,
}

/// How close the database is to running out of transaction ids.
#[derive(Debug, Clone, PartialEq)]
pub struct Oldest {
    pub age: u64,
    /// The table holding it back, if this login can see it.
    pub table: Option<Box<str>>,
    /// Of the way to the point where the server stops taking writes, 0–1.
    pub share: f64,
    /// Past the age at which the server vacuums to freeze on its own.
    pub overdue: bool,
}

/// The table with the most dead rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dead {
    pub table: Box<str>,
    pub rows: u64,
    /// Their share of the table's rows, in percent.
    pub percent: u64,
    /// Roughly the space they take.
    pub bytes: u64,
}

/// The replicas streaming from this server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Replicas {
    #[default]
    None,
    /// Connected, but how far behind is hidden from this login.
    Hidden(u32),
    /// The furthest behind: its name and how far.
    Lag {
        count: u32,
        name: Box<str>,
        behind: Option<Duration>,
    },
}

/// One piece of housekeeping, worded by the driver: why, the exact SQL,
/// what it locks and what that does to others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub urgency: Urgency,
    pub work: Work,
    pub title: Box<str>,
    pub why: Box<str>,
    pub sql: Box<str>,
    pub lock: Box<str>,
    pub impact: Box<str>,
    /// This login may run it.
    pub may: bool,
}

/// What a job does, and to which table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub kind: WorkKind,
    pub schema: Box<str>,
    pub table: Box<str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    /// Mark old rows frozen, before the transaction counter wraps.
    Freeze,
    /// Reclaim dead rows' space, and refresh statistics.
    Vacuum,
    /// Refresh statistics only.
    Analyze,
    /// Have the server vacuum this table sooner from now on.
    Sooner,
}

/// How soon a job matters, most urgent first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Now,
    ThisWeek,
    Soon,
    Tidy,
}

impl Urgency {
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::ThisWeek => "This week",
            Self::Soon => "Soon",
            Self::Tidy => "Tidy",
        }
    }
}

/// How far a running job has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// What it is doing now, in the engine's words.
    pub phase: Box<str>,
    pub done: u64,
    pub total: u64,
}

/// One server setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    pub name: Box<str>,
    pub value: Box<str>,
    pub default: Box<str>,
    pub effect: Effect,
    /// Not its built-in default.
    pub changed: bool,
    /// Changed in the file, waiting for a restart.
    pub pending: bool,
    pub description: Box<str>,
    /// Why it is worth a look, if it is.
    pub why: Option<Box<str>>,
    /// A common value to change it to, when there is one.
    pub suggest: Option<Box<str>>,
    /// This login may change it.
    pub may: bool,
}

/// When a change to a setting takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Once the configuration is reloaded.
    Reload,
    /// In sessions opened after the reload.
    NewSessions,
    /// Only when the server restarts.
    Restart,
    /// Fixed when the server was built or created.
    Fixed,
}

impl Effect {
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::NewSessions => "new sessions",
            Self::Restart => "restart",
            Self::Fixed => "fixed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(pid: i32, state: State, blocked_by: &[i32]) -> Session {
        Session {
            pid,
            user: "app".into(),
            application: "checkout".into(),
            client: None,
            state,
            transaction_for: None,
            state_for: None,
            waiting: None,
            blocked_by: blocked_by.into(),
            query: None,
            may_signal: true,
            superuser: false,
            idle_timeout: None,
            since: None,
            ours: false,
        }
    }

    fn activity(sessions: Vec<Session>) -> Activity {
        Activity {
            sessions,
            ..Activity::default()
        }
    }

    #[test]
    fn three_waiters_behind_an_idle_transaction_are_one_chain() {
        let activity = activity(vec![
            session(4121, State::IdleInTransaction, &[]),
            session(5530, State::Active, &[4121]),
            session(5534, State::Active, &[4121]),
            session(5541, State::Active, &[4121]),
            session(6000, State::Active, &[]),
        ]);
        assert_eq!(
            activity.chains(),
            vec![Chain {
                head: 4121,
                waiters: vec![(5530, 1), (5534, 1), (5541, 1)],
            }]
        );
        assert_eq!(activity.waiting(), 3);
    }

    #[test]
    fn a_waiter_behind_a_waiter_is_one_deeper_and_the_longest_chain_leads() {
        let activity = activity(vec![
            session(10, State::Active, &[]),
            session(11, State::Active, &[10]),
            session(20, State::IdleInTransaction, &[]),
            session(21, State::Active, &[20]),
            session(22, State::Active, &[21]),
            session(23, State::Active, &[20]),
        ]);
        let chains = activity.chains();
        assert_eq!(chains.len(), 2);
        assert_eq!(chains[0].head, 20);
        assert_eq!(chains[0].waiters, vec![(21, 1), (22, 2), (23, 1)]);
        assert_eq!(chains[1].head, 10);
    }

    #[test]
    fn a_deadlock_cycle_is_shown_once_and_ends() {
        let activity = activity(vec![
            session(7, State::Active, &[8]),
            session(8, State::Active, &[7]),
        ]);
        let chains = activity.chains();
        assert_eq!(chains.len(), 1);
        assert_eq!(chains[0].head, 7);
        assert_eq!(chains[0].waiters, vec![(8, 1)]);
    }

    #[test]
    fn a_head_the_list_does_not_show_still_leads_its_chain() {
        // The blocker is on another database, or hidden: its waiters are
        // still grouped under its pid.
        let activity = activity(vec![session(31, State::Active, &[30])]);
        assert_eq!(
            activity.chains(),
            vec![Chain {
                head: 30,
                waiters: vec![(31, 1)],
            }]
        );
        assert!(activity.session(30).is_none());
    }

    #[test]
    fn only_a_running_statement_can_be_cancelled() {
        assert!(session(1, State::Active, &[]).cancel_helps());
        assert!(!session(1, State::IdleInTransaction, &[]).cancel_helps());
        assert!(State::Aborted.idle_in_transaction());
        assert!(!State::Hidden.idle_in_transaction());
    }
}
