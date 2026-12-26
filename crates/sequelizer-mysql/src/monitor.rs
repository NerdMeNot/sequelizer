//! Monitor's one look at the server: its sessions and who waits on whom,
//! how many there may be, what was found in memory, and what copies it.
//! Statistics only: no table row is read, and nothing is changed.
//!
//! Without `PROCESS` the server shows a login its own sessions alone;
//! what each part needs is left out where it isn't allowed.

use std::collections::BTreeMap;
use std::time::Duration;

use sequelizer_engine::Engine;
use sequelizer_engine::monitor::{Copied, Held, Now, Upstream};
use sequelizer_engine::sessions::{Activity, Session, State};
use sequelizer_engine::trouble::Trouble;

use crate::line::{Row, texts};
use crate::lists::{number, owned, text};
use crate::sql::literal;
use crate::{MySql, Result};

/// The most sessions listed. More are counted, not drawn.
const LISTED: usize = 200;

/// The seconds since a time the server's storage engine tells, which it
/// does in the time zone the server is in.
macro_rules! since {
    ($at:literal) => {
        concat!(
            "TIMESTAMPDIFF(MICROSECOND, ",
            $at,
            ", CONVERT_TZ(NOW(6), @@SESSION.time_zone, 'SYSTEM')) / 1000000"
        )
    };
}

const SESSIONS: &str = "SELECT ID, USER, HOST, DB, COMMAND, TIME, STATE, LEFT(INFO, 1000), \
     SUBSTRING_INDEX(CURRENT_USER(), '@', 1) \
     FROM information_schema.PROCESSLIST \
     WHERE ID <> CONNECTION_ID() AND COMMAND <> 'Daemon' AND USER <> 'system user'";

const TRANSACTIONS: &str = concat!(
    "SELECT trx_mysql_thread_id, ",
    since!("trx_started"),
    ", trx_state, ",
    since!("trx_wait_started"),
    " FROM information_schema.INNODB_TRX WHERE trx_mysql_thread_id > 0"
);

/// Who waits on whom for a row, then for a table (`ALTER TABLE` waits
/// for every transaction that has read it).
const WAITS: &str = "SELECT r.PROCESSLIST_ID, b.PROCESSLIST_ID \
     FROM performance_schema.data_lock_waits w \
     JOIN performance_schema.threads r ON r.THREAD_ID = w.REQUESTING_THREAD_ID \
     JOIN performance_schema.threads b ON b.THREAD_ID = w.BLOCKING_THREAD_ID \
     UNION SELECT r.PROCESSLIST_ID, b.PROCESSLIST_ID \
     FROM performance_schema.metadata_locks w \
     JOIN performance_schema.metadata_locks h ON h.OBJECT_TYPE = w.OBJECT_TYPE \
       AND h.OBJECT_SCHEMA = w.OBJECT_SCHEMA AND h.OBJECT_NAME = w.OBJECT_NAME \
       AND h.LOCK_STATUS = 'GRANTED' AND h.OWNER_THREAD_ID <> w.OWNER_THREAD_ID \
     JOIN performance_schema.threads r ON r.THREAD_ID = w.OWNER_THREAD_ID \
     JOIN performance_schema.threads b ON b.THREAD_ID = h.OWNER_THREAD_ID \
     WHERE w.LOCK_STATUS = 'PENDING' AND w.OBJECT_TYPE = 'TABLE'";

/// `MariaDB` tells it of rows only.
const MARIA_WAITS: &str = "SELECT r.trx_mysql_thread_id, b.trx_mysql_thread_id \
     FROM information_schema.INNODB_LOCK_WAITS w \
     JOIN information_schema.INNODB_TRX r ON r.trx_id = w.requesting_trx_id \
     JOIN information_schema.INNODB_TRX b ON b.trx_id = w.blocking_trx_id";

/// What each program calls itself, where it does.
const PROGRAMS: &str = "SELECT PROCESSLIST_ID, ATTR_VALUE \
     FROM performance_schema.session_connect_attrs WHERE ATTR_NAME = 'program_name'";

const COUNTS: &str = "SHOW GLOBAL STATUS WHERE Variable_name IN \
     ('Threads_connected', 'Innodb_buffer_pool_reads', 'Innodb_buffer_pool_read_requests')";

/// What lets a login see everything Monitor shows, for an administrator
/// to run. `login` is as the server says it: `shop@%`.
#[must_use]
pub fn monitor_grant(login: &str) -> String {
    let (user, host) = login.rsplit_once('@').unwrap_or((login, "%"));
    let to = format!("{}@{}", literal(user), literal(host));
    format!(
        "GRANT PROCESS, REPLICATION CLIENT ON *.* TO {to};\n\
         GRANT SELECT ON performance_schema.* TO {to};"
    )
}

fn seconds(row: &Row, at: usize) -> Option<Duration> {
    let seconds: f64 = number(row, at)?;
    Duration::try_from_secs_f64(seconds.max(0.0)).ok()
}

/// A transaction: how long it has been open, and how long it has waited
/// for a lock.
struct Open {
    session: i32,
    started: Option<Duration>,
    waits: bool,
    waited: Option<Duration>,
}

/// What the server counts.
#[derive(Default)]
struct Counts {
    connections: u64,
    read: f64,
    asked: f64,
}

impl MySql {
    fn counts(&self) -> Result<Counts> {
        let mut counts = Counts::default();
        for row in self.side.rows(COUNTS)? {
            match text(&row, 0) {
                "Threads_connected" => counts.connections = number(&row, 1).unwrap_or(0),
                "Innodb_buffer_pool_reads" => counts.read = number(&row, 1).unwrap_or(0.0),
                _ => counts.asked = number(&row, 1).unwrap_or(0.0),
            }
        }
        Ok(counts)
    }

    /// The transactions open, and whether this login may see them.
    fn transactions(&self) -> Result<(Vec<Open>, bool)> {
        let rows = match self.side.rows(TRANSACTIONS) {
            Err(error) if error.not_allowed() => return Ok((Vec::new(), false)),
            read => read?,
        };
        let open = rows.iter().filter_map(|row| {
            Some(Open {
                session: number(row, 0)?,
                started: seconds(row, 1),
                waits: text(row, 2) == "LOCK WAIT",
                waited: seconds(row, 3),
            })
        });
        Ok((open.collect(), true))
    }

    fn activity(&self, idle: bool, connections: u64) -> Result<Activity> {
        let rows = self.side.rows(SESSIONS)?;
        let (open, sees_all) = self.transactions()?;
        let mut waits: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for row in self.if_allowed(if self.engine == Engine::MariaDb {
            MARIA_WAITS
        } else {
            WAITS
        })? {
            if let (Some(waiter), Some(by)) = (number(&row, 0), number(&row, 1)) {
                waits.entry(waiter).or_default().push(by);
            }
        }
        let programs: BTreeMap<i32, Box<str>> = self
            .if_allowed(PROGRAMS)?
            .iter()
            .filter_map(|row| Some((number(row, 0)?, owned(row, 1)?)))
            .collect();
        let most = self.side.rows("SELECT @@max_connections")?;
        let here = |row: &&Row| text(row, 3).eq_ignore_ascii_case(&self.database);
        let is_copy = |row: &&Row| text(row, 4).starts_with("Binlog Dump");
        let mut asleep = 0;
        let mut sessions = Vec::new();
        for row in rows.iter().filter(|row| !is_copy(row)) {
            let Some(session) = session(row, &open, &programs, &mut waits) else {
                continue;
            };
            let is_idle = session.state == State::Idle;
            asleep += u64::from(is_idle && here(&row));
            sessions.push((here(&row) && (idle || !is_idle), session));
        }
        Ok(listed(
            sessions,
            asleep,
            connections,
            most.first(),
            sees_all,
        ))
    }

    /// The server as it is now.
    pub fn now(&self) -> Result<Now> {
        let counts = self.counts()?;
        let activity = self.activity(true, counts.connections)?;
        let said = self
            .side
            .rows("SELECT CURRENT_USER(), FLOOR(UNIX_TIMESTAMP())")?;
        let copies = self.if_allowed(
            "SELECT HOST FROM information_schema.PROCESSLIST WHERE COMMAND LIKE 'Binlog Dump%'",
        )?;
        Ok(Now {
            at: said.first().and_then(|row| number(row, 1)).unwrap_or(0),
            login: said
                .first()
                .and_then(|row| owned(row, 0))
                .unwrap_or_default(),
            activity,
            from_memory: (counts.asked > 0.0)
                .then(|| (1.0 - counts.read / counts.asked).clamp(0.0, 1.0) * 100.0),
            upstream: self.upstream()?,
            copies: copies
                .iter()
                .map(|row| Copied {
                    name: text(row, 0).split(':').next().unwrap_or_default().into(),
                    // Only the copy itself knows.
                    behind: None,
                    sent: None,
                    kept: None,
                    hidden: false,
                })
                .collect(),
        })
    }

    /// What this server copies, when it is a copy.
    fn upstream(&self) -> Result<Option<Upstream>> {
        let mut found = None;
        let read = self
            .side
            .each("SHOW REPLICA STATUS", None, &mut |said, row| {
                let row = texts(said, row, &mut String::new())?;
                // By name: the servers call them differently.
                let of = |ends: &str| {
                    let at = said.iter().position(|column| column.name.ends_with(ends));
                    at.and_then(|at| row.get(at)?.as_deref())
                };
                let behind = of("Seconds_Behind_Source").or_else(|| of("Seconds_Behind_Master"));
                found = Some(Upstream {
                    lag: behind.and_then(|s| s.parse().ok()).map(Duration::from_secs),
                    receiving: of("_IO_Running") == Some("Yes"),
                });
                Ok(())
            });
        match read {
            Err(error) if error.lost() => Err(error),
            // Not allowed to know.
            _ => Ok(found),
        }
    }

    /// Whether sessions have waited `longer` than that for one of
    /// `tables`, each a schema and a name, and whom they wait on.
    pub fn held(&self, tables: &[(&str, &str)], longer: Duration) -> Result<Option<Held>> {
        let (open, _) = self.transactions()?;
        let long: Vec<&Open> = open
            .iter()
            .filter(|one| one.waits && one.waited.is_some_and(|waited| waited >= longer))
            .collect();
        if long.is_empty() {
            return Ok(None);
        }
        let sessions: Vec<String> = long.iter().map(|one| one.session.to_string()).collect();
        let sessions = sessions.join(", ");
        // The table a lock is on: a column of its own, or `db`.`table`.
        let locks = if self.engine == Engine::MariaDb {
            format!(
                "SELECT t.trx_mysql_thread_id, l.lock_table FROM information_schema.INNODB_TRX t \
                 JOIN information_schema.INNODB_LOCKS l ON l.lock_id = t.trx_requested_lock_id \
                 WHERE t.trx_mysql_thread_id IN ({sessions})"
            )
        } else {
            format!(
                "SELECT t.PROCESSLIST_ID, CONCAT('`', l.OBJECT_SCHEMA, '`.`', l.OBJECT_NAME, '`') \
                 FROM performance_schema.data_locks l \
                 JOIN performance_schema.threads t ON t.THREAD_ID = l.THREAD_ID \
                 WHERE l.LOCK_STATUS = 'WAITING' AND t.PROCESSLIST_ID IN ({sessions})"
            )
        };
        let locks = self.if_allowed(&locks)?;
        let waits_for = |one: &&&Open| {
            locks.iter().find_map(|row| {
                let is_its = number::<i32>(row, 0) == Some(one.session);
                let table = text(row, 1).strip_prefix(&format!("`{}`.`", self.database))?;
                let table = table.trim_end_matches('`');
                tables.iter().find(|(_, name)| is_its && *name == table)
            })
        };
        let found = long
            .iter()
            .filter_map(|one| Some((*one, waits_for(&one)?)))
            .max_by_key(|(one, _)| one.waited);
        let Some((one, (schema, table))) = found else {
            return Ok(None);
        };
        let activity = self.activity(true, 0)?;
        // Let go meanwhile: nothing to say.
        let Some(chain) = activity.held_up_by(one.session) else {
            return Ok(None);
        };
        Ok(Some(Held {
            schema: (*schema).into(),
            table: (*table).into(),
            by: chain.head,
            open: activity
                .session(chain.head)
                .is_none_or(|head| head.transaction_for.is_some()),
            waiting: chain.waiters.len(),
            longest: one.waited.unwrap_or_default(),
        }))
    }

    /// Whether something here needs a person: sessions that have waited on
    /// a lock for `longer` than that, and how full the server is.
    pub fn trouble(&self, longer: Duration) -> Result<Trouble> {
        let counts = self.counts()?;
        let most = self.side.rows("SELECT @@max_connections")?;
        let (open, _) = self.transactions()?;
        let waited: Vec<Duration> = open
            .iter()
            .filter(|one| one.waits)
            .filter_map(|one| one.waited.filter(|waited| *waited > longer))
            .collect();
        Ok(Trouble {
            waiting: u64::try_from(waited.len()).unwrap_or(u64::MAX),
            waited: waited.iter().max().map_or(0, Duration::as_secs),
            connections: counts.connections,
            allowed: most.first().and_then(|row| number(row, 0)).unwrap_or(0),
        })
    }

    /// Who this session acts as. Tables have no owner here: whoever may
    /// grant them decides.
    pub fn acting(&self) -> Result<Box<str>> {
        let rows = self.side.rows("SELECT CURRENT_USER()")?;
        Ok(rows
            .first()
            .and_then(|row| owned(row, 0))
            .unwrap_or_default())
    }
}

fn session(
    row: &Row,
    open: &[Open],
    programs: &BTreeMap<i32, Box<str>>,
    waits: &mut BTreeMap<i32, Vec<i32>>,
) -> Option<Session> {
    let pid: i32 = number(row, 0)?;
    let transaction = open.iter().find(|one| one.session == pid);
    let blocked_by = waits.remove(&pid).unwrap_or_default();
    let doing = text(row, 6);
    let waiting = if transaction.is_some_and(|one| one.waits) {
        Some("Lock: row".into())
    } else if doing.starts_with("Waiting for ") && doing.ends_with("lock") {
        let lock = doing.trim_start_matches("Waiting for ");
        Some(format!("Lock: {}", lock.trim_end_matches(" lock")).into())
    } else {
        None
    };
    let application = programs.get(&pid).cloned().unwrap_or_default();
    Some(Session {
        pid,
        user: text(row, 1).into(),
        client: Some(text(row, 2).split(':').next().unwrap_or_default())
            .filter(|host| !host.is_empty())
            .map(Into::into),
        state: match (text(row, 4), transaction.is_some()) {
            ("Sleep", true) => State::IdleInTransaction,
            ("Sleep", false) => State::Idle,
            _ => State::Active,
        },
        transaction_for: transaction.and_then(|one| one.started),
        state_for: seconds(row, 5),
        waiting,
        blocked_by: blocked_by.into(),
        query: owned(row, 7),
        since: None,
        // The same login's, by what it calls itself.
        ours: &*application == "Sequelizer" && text(row, 1) == text(row, 8),
        application,
    })
}

/// The sessions worth showing: those here, and those anywhere others wait
/// on; the longest transaction first.
fn listed(
    sessions: Vec<(bool, Session)>,
    idle: u64,
    total: u64,
    most: Option<&Row>,
    sees_all: bool,
) -> Activity {
    let holding: Vec<i32> = sessions
        .iter()
        .flat_map(|(_, session)| session.blocked_by.iter().copied())
        .collect();
    let mut sessions: Vec<Session> = sessions
        .into_iter()
        .filter(|(shown, session)| *shown || holding.contains(&session.pid))
        .map(|(_, session)| session)
        .collect();
    sessions.sort_by_key(|s| (std::cmp::Reverse(s.transaction_for), s.pid));
    let more = sessions.len() > LISTED;
    sessions.truncate(LISTED);
    Activity {
        sessions,
        idle,
        total,
        max: most.and_then(|row| number(row, 0)).unwrap_or(0),
        sees_all,
        more,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grant_names_the_login_as_the_server_does() {
        let grant = monitor_grant("shop@10.0.%");
        assert!(grant.contains("TO 'shop'@'10.0.%';"), "{grant}");
        assert!(monitor_grant("o'neil").contains("TO 'o''neil'@'%'"));
    }
}
