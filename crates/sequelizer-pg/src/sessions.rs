//! Sessions and what they wait on (`pg_stat_activity`,
//! `pg_blocking_pids`): statistics only, no table row is read.

use sequelizer_engine::sessions::{Activity, Session, State};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Error, Result, Server};

/// The most sessions listed. More are counted, not drawn.
const LISTED: i64 = 200;

/// Every client session on this database worth showing: those not idle,
/// and any session (here or on another database) others wait on; with
/// `$2`, the idle ones too. Waits are followed only for sessions waiting
/// on a lock: `pg_blocking_pids` reads the lock table each time it is
/// called. What a hidden session waits for isn't told, but any login may
/// see in the lock table that it does.
///
/// Without `pg_read_all_stats` the server hides another login's state and
/// kind of session, but not its database: a hidden session with a login
/// on this database is a client's (a background worker has no database).
const SESSIONS: &str = "WITH s AS (
        SELECT a.pid, a.datname, a.usename::text AS usename, a.application_name,
               pg_catalog.host(a.client_addr) AS client, a.state,
               extract(epoch FROM pg_catalog.now() - a.xact_start)::float8 AS xact_for,
               extract(epoch FROM pg_catalog.now() - a.state_change)::float8 AS state_for,
               a.wait_event_type, a.wait_event,
               CASE WHEN a.wait_event_type = 'Lock'
                      OR (a.backend_type IS NULL
                          AND a.pid IN (SELECT l.pid FROM pg_catalog.pg_locks l
                                         WHERE NOT l.granted))
                 THEN pg_catalog.pg_blocking_pids(a.pid) ELSE '{}'::int4[] END AS blocked_by,
               CASE WHEN a.query <> '<insufficient privilege>'
                 THEN pg_catalog.left(a.query, 1000) END AS query,
               a.backend_start
        FROM pg_catalog.pg_stat_activity a
        WHERE (a.backend_type = 'client backend'
               OR (a.backend_type IS NULL AND a.usename IS NOT NULL
                   AND a.datname = pg_catalog.current_database()))
          AND a.pid <> pg_catalog.pg_backend_pid()),
     held AS (SELECT DISTINCT pg_catalog.unnest(s.blocked_by) AS pid FROM s)
     SELECT s.pid, s.usename, s.application_name, s.client, s.state, s.xact_for, s.state_for,
            s.wait_event_type, s.wait_event, s.blocked_by, s.query,
            pg_catalog.date_part('epoch', s.backend_start)::int8,
            s.application_name = 'Sequelizer' AND s.usename = current_user
     FROM s
     WHERE (s.datname = pg_catalog.current_database() AND ($2 OR s.state IS DISTINCT FROM 'idle'))
        OR s.pid IN (SELECT held.pid FROM held)
     ORDER BY s.xact_for DESC NULLS LAST, s.pid
     LIMIT $1";

/// Client sessions on the server, idle ones on this database, the
/// server's limit, and whether this login sees every session's query.
const COUNTS: &str = "SELECT
        pg_catalog.count(*)::int8,
        pg_catalog.count(*) FILTER (WHERE a.datname = pg_catalog.current_database()
                                      AND a.state = 'idle')::int8,
        pg_catalog.current_setting('max_connections')::int8,
        pg_catalog.pg_has_role('pg_read_all_stats', 'USAGE')
     FROM pg_catalog.pg_stat_activity a
     WHERE (a.backend_type = 'client backend'
            OR (a.backend_type IS NULL AND a.usename IS NOT NULL
                AND a.datname = pg_catalog.current_database()))
       AND a.pid <> pg_catalog.pg_backend_pid()";

impl Server {
    /// The sessions on this database, the `idle` ones too if they are
    /// wanted, and the server's counts.
    pub(crate) async fn sessions(&self, idle: bool) -> Result<Activity> {
        let limit = LISTED + 1;
        let by: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
            [(&limit, Type::INT8), (&idle, Type::BOOL)];
        let (sessions, counts) = tokio::try_join!(
            self.client.query_typed(SESSIONS, &by),
            self.client.query_typed(COUNTS, &[]),
        )?;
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
        since: row.try_get(11)?,
        ours: row.try_get::<_, Option<bool>>(12)?.unwrap_or(false),
    })
}
