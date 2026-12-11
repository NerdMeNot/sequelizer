//! The Admin surface's reads and actions on Postgres: sessions and what
//! they wait on (`pg_stat_activity`, `pg_blocking_pids`), and cancelling
//! or ending one (`pg_cancel_backend`, `pg_terminate_backend`).
//!
//! Admin reads statistics and the catalog only: no table row is read.
//! Admin runs on a connection of its own, so a stuck query in the
//! person's session never holds up the screen meant to unstick it.

use sequelizer_engine::admin::{Activity, Rights, Session, Signal, State};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Error, Result, Server};

/// The most sessions listed. More are counted, not drawn.
const LISTED: i64 = 200;

/// Every client session on this database worth showing: those not idle,
/// and any session (here or on another database) others wait on. Waits
/// are followed only for sessions waiting on a lock: `pg_blocking_pids`
/// reads the lock table each time it is called.
///
/// Without `pg_read_all_stats` the server hides another login's database,
/// state and kind of session: those with a login are listed as hidden,
/// since they may be on this database.
const SESSIONS: &str = "WITH s AS (
        SELECT a.pid, a.datname, a.usename::text AS usename, a.application_name,
               pg_catalog.host(a.client_addr) AS client, a.state,
               extract(epoch FROM pg_catalog.now() - a.xact_start)::float8 AS xact_for,
               extract(epoch FROM pg_catalog.now() - a.state_change)::float8 AS state_for,
               a.wait_event_type, a.wait_event,
               CASE WHEN a.wait_event_type = 'Lock'
                 THEN pg_catalog.pg_blocking_pids(a.pid) ELSE '{}'::int4[] END AS blocked_by,
               CASE WHEN a.query <> '<insufficient privilege>'
                 THEN pg_catalog.left(a.query, 1000) END AS query,
               COALESCE(r.rolsuper, false) AS superuser,
               a.usesysid
        FROM pg_catalog.pg_stat_activity a
        LEFT JOIN pg_catalog.pg_roles r ON r.oid = a.usesysid
        WHERE (a.backend_type = 'client backend'
               OR (a.backend_type IS NULL AND a.usename IS NOT NULL))
          AND a.pid <> pg_catalog.pg_backend_pid()),
     held AS (SELECT DISTINCT pg_catalog.unnest(s.blocked_by) AS pid FROM s),
     me AS (SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user)
     SELECT s.pid, s.usename, s.application_name, s.client, s.state, s.xact_for, s.state_for,
            s.wait_event_type, s.wait_event, s.blocked_by, s.query, s.superuser,
            CASE WHEN (SELECT me.rolsuper FROM me) THEN true
                 WHEN s.superuser THEN false
                 ELSE pg_catalog.pg_has_role(s.usesysid, 'MEMBER')
                   OR pg_catalog.pg_has_role('pg_signal_backend', 'MEMBER') END
     FROM s
     WHERE ((s.datname IS NULL OR s.datname = pg_catalog.current_database())
            AND s.state IS DISTINCT FROM 'idle')
        OR s.pid IN (SELECT held.pid FROM held)
     ORDER BY s.xact_for DESC NULLS LAST, s.pid
     LIMIT $1";

/// Client sessions on the server, idle ones on this database, the
/// server's limit, whether this login sees every session's query, and
/// what lets it signal others.
const COUNTS: &str = "SELECT
        pg_catalog.count(*)::int8,
        pg_catalog.count(*) FILTER (WHERE a.datname = pg_catalog.current_database()
                                      AND a.state = 'idle')::int8,
        pg_catalog.current_setting('max_connections')::int8,
        pg_catalog.pg_has_role('pg_read_all_stats', 'USAGE'),
        current_user::text,
        (SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user),
        pg_catalog.pg_has_role('pg_signal_backend', 'MEMBER')
     FROM pg_catalog.pg_stat_activity a
     WHERE (a.backend_type = 'client backend'
            OR (a.backend_type IS NULL AND a.usename IS NOT NULL))
       AND a.pid <> pg_catalog.pg_backend_pid()";

const CANCEL: &str = "SELECT pg_catalog.pg_cancel_backend($1)";
const TERMINATE: &str = "SELECT pg_catalog.pg_terminate_backend($1)";

/// What became of a signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signalled {
    /// The server sent it.
    Sent,
    /// No such session any more: it ended on its own first.
    Gone,
}

/// The statement a signal runs, as the person is shown it before it runs
/// and as the audit log keeps it.
#[must_use]
pub fn signal_sql(signal: Signal, pid: i32) -> String {
    match signal {
        Signal::Cancel => format!("SELECT pg_cancel_backend({pid});"),
        Signal::Terminate => format!("SELECT pg_terminate_backend({pid});"),
    }
}

impl Server {
    /// The sessions on this database, and the server's counts. One round
    /// trip.
    pub async fn activity(&self) -> Result<Activity> {
        let limit = LISTED + 1;
        let by: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 1] = [(&limit, Type::INT8)];
        let (sessions, counts) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(SESSIONS, &by),
                    self.client.query_typed(COUNTS, &[]),
                )?)
            })
            .await?;
        let counts = counts
            .first()
            .ok_or_else(|| Error::Unexpected("no session counts".into()))?;
        let more = sessions.len() > usize::try_from(LISTED).unwrap_or(usize::MAX);
        let sessions = sessions
            .iter()
            .take(usize::try_from(LISTED).unwrap_or(usize::MAX))
            .map(read_session)
            .collect::<Result<_>>()?;
        Ok(Activity {
            sessions,
            idle: unsigned(counts.try_get(1)?).unwrap_or(0),
            total: unsigned(counts.try_get(0)?).unwrap_or(0),
            max: unsigned(counts.try_get(2)?).unwrap_or(0),
            sees_all: counts.try_get(3)?,
            more,
            login: counts.try_get::<_, String>(4)?.into(),
            rights: if counts.try_get::<_, Option<bool>>(5)?.unwrap_or(false) {
                Rights::Superuser
            } else if counts.try_get(6)? {
                Rights::Others
            } else {
                Rights::Own
            },
        })
    }

    /// Cancels session `pid`'s statement or ends the session. The server
    /// decides whether this login may: an error says why not.
    pub async fn signal(&self, pid: i32, signal: Signal) -> Result<Signalled> {
        let sql = match signal {
            Signal::Cancel => CANCEL,
            Signal::Terminate => TERMINATE,
        };
        let rows = self.client.query_typed(sql, &[(&pid, Type::INT4)]).await?;
        let sent = rows
            .first()
            .map(|row| row.try_get::<_, Option<bool>>(0))
            .transpose()?
            .flatten()
            .unwrap_or(false);
        Ok(if sent {
            Signalled::Sent
        } else {
            Signalled::Gone
        })
    }
}

fn read_session(row: &Row) -> Result<Session> {
    let state = match row.try_get::<_, Option<&str>>(4)? {
        None => State::Hidden,
        Some("active") => State::Active,
        Some("idle") => State::Idle,
        Some("idle in transaction") => State::IdleInTransaction,
        Some("idle in transaction (aborted)") => State::Aborted,
        Some(_) => State::Other,
    };
    let waiting = match (
        row.try_get::<_, Option<&str>>(7)?,
        row.try_get::<_, Option<&str>>(8)?,
    ) {
        (Some(kind), Some(event)) => Some(format!("{kind}: {event}").into()),
        (Some(kind), None) => Some(kind.into()),
        _ => None,
    };
    Ok(Session {
        pid: row.try_get(0)?,
        user: row
            .try_get::<_, Option<String>>(1)?
            .unwrap_or_default()
            .into(),
        application: row
            .try_get::<_, Option<String>>(2)?
            .unwrap_or_default()
            .into(),
        client: row.try_get::<_, Option<String>>(3)?.map(Into::into),
        state,
        transaction_for: seconds(row.try_get(5)?),
        state_for: seconds(row.try_get(6)?),
        waiting,
        blocked_by: row
            .try_get::<_, Option<Vec<i32>>>(9)?
            .unwrap_or_default()
            .into(),
        query: row.try_get::<_, Option<String>>(10)?.map(Into::into),
        superuser: row.try_get(11)?,
        may_signal: row.try_get::<_, Option<bool>>(12)?.unwrap_or(false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signal_is_shown_as_the_statement_it_runs() {
        assert_eq!(
            signal_sql(Signal::Terminate, 4121),
            "SELECT pg_terminate_backend(4121);"
        );
        assert_eq!(
            signal_sql(Signal::Cancel, 7),
            "SELECT pg_cancel_backend(7);"
        );
    }
}
