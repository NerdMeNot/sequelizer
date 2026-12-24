//! Monitor's one read of the server, in one round trip: its sessions, the
//! idle among them, how many there are and may be, what was found in
//! memory, and the copies that follow it. Statistics only: no table row
//! is read, and nothing is changed.

use std::time::Duration;

use sequelizer_engine::monitor::{Copied, Held, Now, Upstream};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Error, Result, Server};

const SERVER: &str = "SELECT current_user::text,
        pg_catalog.date_part('epoch', pg_catalog.now())::int8,
        100.0::float8 * d.blks_hit / NULLIF(d.blks_hit + d.blks_read, 0)
     FROM pg_catalog.pg_stat_database d WHERE d.datname = pg_catalog.current_database()";

/// Whether this server is itself a copy, and how far behind.
const UPSTREAM: &str = "SELECT pg_catalog.pg_is_in_recovery(),
        pg_catalog.date_part('epoch', pg_catalog.now()
            - pg_catalog.pg_last_xact_replay_timestamp())::float8,
        EXISTS (SELECT 1 FROM pg_catalog.pg_stat_wal_receiver)";

/// The copies: how far behind (a copy that has replayed all it was sent
/// is not behind, though the server then says nothing of its lag), what
/// was sent, and the log a slot keeps for it. The two reading the log's
/// place differ on a server that is itself a copy.
const COPIES: &str = "SELECT r.application_name::text, r.state IS NULL,
        CASE WHEN r.replay_lsn = r.sent_lsn THEN 0
             ELSE pg_catalog.date_part('epoch', r.replay_lag) END::float8,
        pg_catalog.pg_wal_lsn_diff(r.sent_lsn, '0/0')::int8,
        pg_catalog.pg_wal_lsn_diff(
            CASE WHEN pg_catalog.pg_is_in_recovery() THEN pg_catalog.pg_last_wal_replay_lsn()
                 ELSE pg_catalog.pg_current_wal_lsn() END, s.restart_lsn)::int8
     FROM pg_catalog.pg_stat_replication r
     LEFT JOIN pg_catalog.pg_replication_slots s ON s.active_pid = r.pid
     ORDER BY 1, r.pid";

/// Sessions that have waited longer than `$3` seconds for one of the
/// tables named in `$1` and `$2`, the longest first. One waiting for a row
/// waits on the transaction that changed it, and holds the row's place in
/// the queue meanwhile: that names the table.
const WAITING_FOR: &str = "SELECT w.pid, n.nspname::text, c.relname::text,
        pg_catalog.date_part('epoch', pg_catalog.clock_timestamp() - w.waitstart)::float8
     FROM ROWS FROM (pg_catalog.unnest($1::text[]), pg_catalog.unnest($2::text[])) asked(schema, name)
     JOIN pg_catalog.pg_namespace n ON n.nspname = asked.schema
     JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = asked.name
     JOIN pg_catalog.pg_locks l ON l.relation = c.oid
          AND l.database = (SELECT d.oid FROM pg_catalog.pg_database d
                            WHERE d.datname = pg_catalog.current_database())
          AND (NOT l.granted OR l.locktype = 'tuple')
     JOIN pg_catalog.pg_locks w ON w.pid = l.pid AND NOT w.granted
     WHERE w.waitstart < pg_catalog.clock_timestamp() - pg_catalog.make_interval(secs => $3)
     ORDER BY 4 DESC";

/// What lets a login see everything Monitor shows.
#[must_use]
pub fn monitor_grant(login: &str) -> String {
    format!("GRANT pg_monitor TO {};", crate::quote::quote_ident(login))
}

impl Server {
    /// The server as it is now.
    pub async fn now(&self) -> Result<Now> {
        let (activity, server, upstream, copies) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.sessions(true),
                    async { Ok(self.client.query_typed(SERVER, &[]).await?) },
                    async { Ok(self.client.query_typed(UPSTREAM, &[]).await?) },
                    async { Ok(self.client.query_typed(COPIES, &[]).await?) },
                )?)
            })
            .await?;
        let server = server
            .first()
            .ok_or_else(|| Error::Unexpected("no database statistics".into()))?;
        Ok(Now {
            at: server.try_get(1)?,
            login: server.try_get::<_, String>(0)?.into(),
            activity,
            from_memory: server.try_get(2)?,
            upstream: upstream.first().map(read_upstream).transpose()?.flatten(),
            copies: copies.iter().map(copied).collect::<Result<_>>()?,
        })
    }
}

impl Server {
    /// Whether sessions have waited `longer` than that for one of
    /// `tables`, each a schema and a name, and whom they wait on. One
    /// round trip, and a second only when some do.
    pub async fn held(&self, tables: &[(&str, &str)], longer: Duration) -> Result<Option<Held>> {
        let (schemas, names): (Vec<&str>, Vec<&str>) = tables.iter().copied().unzip();
        let longer = longer.as_secs_f64();
        let by: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 3] = [
            (&schemas, Type::TEXT_ARRAY),
            (&names, Type::TEXT_ARRAY),
            (&longer, Type::FLOAT8),
        ];
        let waiting = self
            .guarded(async { Ok(self.client.query_typed(WAITING_FOR, &by).await?) })
            .await?;
        let Some(first) = waiting.first() else {
            return Ok(None);
        };
        let activity = self.guarded(self.sessions(false)).await?;
        // Let go meanwhile: nothing to say.
        let Some(chain) = activity.held_up_by(first.try_get(0)?) else {
            return Ok(None);
        };
        Ok(Some(Held {
            schema: first.try_get(1)?,
            table: first.try_get(2)?,
            by: chain.head,
            open: activity
                .session(chain.head)
                .is_none_or(|head| head.transaction_for.is_some()),
            waiting: chain.waiters.len(),
            longest: seconds(first.try_get(3)?).unwrap_or_default(),
        }))
    }
}

fn read_upstream(row: &Row) -> Result<Option<Upstream>> {
    let replaying: bool = row.try_get(0)?;
    Ok(replaying.then(|| Upstream {
        lag: seconds(row.try_get(1).ok().flatten()),
        receiving: row.try_get(2).unwrap_or(false),
    }))
}

fn copied(row: &Row) -> Result<Copied> {
    let count = |at: usize| -> Result<Option<u64>> {
        let bytes: Option<i64> = row.try_get(at)?;
        // A slot ahead of what is replayed here keeps nothing.
        Ok(unsigned(bytes.map(|bytes| bytes.max(0))))
    };
    let name: Option<String> = row.try_get(0)?;
    Ok(Copied {
        name: name.unwrap_or_default().into(),
        hidden: row.try_get(1)?,
        behind: seconds(row.try_get(2)?),
        sent: count(3)?,
        kept: count(4)?,
    })
}
