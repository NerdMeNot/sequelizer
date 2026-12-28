//! A database's overview and a table's profile, read into
//! [`sequelizer_engine::overview`] and [`sequelizer_engine::profile`].
//!
//! The overview is two round trips: the catalog and activity views
//! together, then the statement statistics, whose schema the first one
//! finds (and which fail where the extension isn't loaded). Sizes come
//! from the files' sizes; nothing is counted or scanned. A profile is one
//! query on `pg_stats`: no table row is read.
//!
//! Inside the person's transaction, each round trip goes in a savepoint
//! sent with it, so a read that fails leaves their transaction as it was.

use std::future::Future;
use std::time::{Duration, SystemTime};

use sequelizer_engine::Distinct;
use sequelizer_engine::arrival::{Arrival, Elsewhere, Held, Listed, MANY};
use sequelizer_engine::overview::{
    Blocker, Busy, Cache, DeadRows, Overview, Replica, SchemaSize, Sessions, Standby, TableSize,
    TopStatement, UnusedIndex, UnusedIndexes, XidAge,
};
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::trouble::Trouble;
use tokio_postgres::types::Type;
use tokio_postgres::{Row, SimpleQueryMessage};

use crate::quote::quote_ident;
use crate::table::unsigned;
use crate::{Error, Result, Server};

const SAVEPOINT_BEGIN: &str = "SAVEPOINT sequelizer_overview";
const SAVEPOINT_RELEASE: &str = "RELEASE SAVEPOINT sequelizer_overview";
const SAVEPOINT_UNDO: &str =
    "ROLLBACK TO SAVEPOINT sequelizer_overview; RELEASE SAVEPOINT sequelizer_overview";

/// Schemas that are the server's own.
macro_rules! users {
    ($n:literal) => {
        concat!(
            $n,
            ".nspname NOT IN ('pg_catalog', 'information_schema') AND ",
            $n,
            ".nspname !~ '^pg_(toast|temp_|toast_temp_)'"
        )
    };
}

/// The database, its size, what it holds, its cache, who may see what,
/// its place in replication, and where the statement statistics are.
const HEAD: &str = concat!(
    "SELECT pg_catalog.current_database()::text, current_user::text,
            pg_catalog.pg_database_size(pg_catalog.current_database())::int8,
            (SELECT pg_catalog.count(*) FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND ",
    users!("n"),
    ")::int8,
            (SELECT pg_catalog.count(DISTINCT c.relnamespace) FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p') AND NOT c.relispartition AND ",
    users!("n"),
    ")::int8,
            d.blks_hit, d.blks_read, d.stats_reset,
            pg_catalog.current_setting('shared_buffers'),
            pg_catalog.pg_has_role('pg_read_all_stats', 'USAGE'),
            pg_catalog.pg_is_in_recovery(),
            CASE WHEN pg_catalog.pg_is_in_recovery() THEN
              CASE WHEN pg_catalog.pg_last_wal_receive_lsn() = pg_catalog.pg_last_wal_replay_lsn()
                THEN 0::float8
                ELSE extract(epoch FROM pg_catalog.now()
                             - pg_catalog.pg_last_xact_replay_timestamp())::float8 END
            END,
            pg_catalog.pg_snapshot_xmax(pg_catalog.pg_current_snapshot())::text::int8,
            (SELECT pg_catalog.quote_ident(n.nspname) FROM pg_catalog.pg_extension e
             JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
             WHERE e.extname = 'pg_stat_statements')
     FROM pg_catalog.pg_stat_database d WHERE d.datname = pg_catalog.current_database()"
);

/// Relations someone holds or waits for an exclusive lock on (a
/// migration's `ALTER TABLE`, a `DROP INDEX`): asking their files' sizes
/// would wait behind that lock, so their size is the catalog's page count
/// instead, which waits on nothing.
macro_rules! locked {
    () => {
        "locked AS MATERIALIZED (
            SELECT l.relation FROM pg_catalog.pg_locks l
            WHERE l.locktype = 'relation' AND l.mode = 'AccessExclusiveLock'
              AND l.database = (SELECT d.oid FROM pg_catalog.pg_database d
                                WHERE d.datname = pg_catalog.current_database()))"
    };
}

/// Space by schema (each relation where it lives, with its indexes and
/// out-of-line storage), then the largest tables, a partitioned table as
/// its partitions together. Each file's size is asked for once; the last
/// column says whether any part is the catalog's estimate.
const SPACE: &str = concat!(
    "WITH ",
    locked!(),
    ", leaf AS MATERIALIZED (
        SELECT n.nspname, c.relkind,
               coalesce(pg_catalog.pg_partition_root(c.oid), c.oid) AS root,
               CASE WHEN busy.locked
                 THEN (c.relpages::int8 + coalesce(x.pages, 0))
                      * pg_catalog.current_setting('block_size')::int8
                 ELSE pg_catalog.pg_total_relation_size(c.oid) END AS bytes,
               busy.locked,
               CASE WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples END AS rows,
               st.n_tup_ins
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_catalog.pg_stat_all_tables st ON st.relid = c.oid
        CROSS JOIN LATERAL (
            SELECT EXISTS (SELECT 1 FROM locked l WHERE l.relation = c.oid
                             OR l.relation IN (SELECT i.indexrelid FROM pg_catalog.pg_index i
                                               WHERE i.indrelid = c.oid))
        ) busy(locked)
        LEFT JOIN LATERAL (
            SELECT pg_catalog.sum(ic.relpages)::int8 AS pages
            FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
            WHERE busy.locked AND i.indrelid = c.oid
        ) x ON true
        WHERE c.relkind IN ('r', 'm') AND ",
    users!("n"),
    ")
     SELECT 's', l.nspname::text, NULL::text, NULL::int8, pg_catalog.sum(l.bytes)::int8, NULL::int8,
            pg_catalog.bool_or(l.locked)
     FROM leaf l GROUP BY l.nspname
     UNION ALL
     (SELECT 't', rn.nspname::text, r.relname::text, pg_catalog.sum(l.rows)::int8,
             pg_catalog.sum(l.bytes)::int8, pg_catalog.sum(l.n_tup_ins)::int8,
             pg_catalog.bool_or(l.locked)
      FROM leaf l
      JOIN pg_catalog.pg_class r ON r.oid = l.root
      JOIN pg_catalog.pg_namespace rn ON rn.oid = r.relnamespace
      WHERE r.relkind IN ('r', 'p')
      GROUP BY rn.nspname, r.relname
      ORDER BY 5 DESC, 2, 3 LIMIT 50)"
);

/// Waits on a lock are read from `pg_locks`, which hides nothing from a
/// plain login; whose they are from `pg_stat_activity`'s database.
const TROUBLE: &str = "
    SELECT pg_catalog.count(DISTINCT w.pid)::int8,
           pg_catalog.max(w.waited)::int8,
           (SELECT pg_catalog.sum(d.numbackends) FROM pg_catalog.pg_stat_database d)::int8,
           pg_catalog.current_setting('max_connections')::int8
    FROM (SELECT l.pid,
                 EXTRACT(epoch FROM pg_catalog.clock_timestamp() - l.waitstart)::float8 AS waited
          FROM pg_catalog.pg_locks l
          JOIN pg_catalog.pg_stat_activity a ON a.pid = l.pid
          WHERE NOT l.granted AND a.datname = pg_catalog.current_database()) w
    WHERE w.waited > $1";

/// What [`Server::trouble`] asks, as one statement: for a server reached
/// some other way, such as the one a lake's catalog is on.
#[must_use]
pub fn trouble_sql(longer: Duration) -> String {
    TROUBLE.replace("$1", &longer.as_secs().to_string())
}

/// The database at first sight: how many tables it has and how many of
/// them this login may read, the first of them (`t` rows), and, with none
/// at all, the server's other databases (`d` rows; their sizes are asked
/// for only then). With more tables than `$1`, the schemas they are in too
/// (`g` rows). A table another session has locked is sized from the
/// catalog, so the read never waits.
const ARRIVAL: &str = concat!(
    "WITH ",
    locked!(),
    ", leaf AS MATERIALIZED (
        SELECT coalesce(pg_catalog.pg_partition_root(c.oid), c.oid) AS root,
               CASE WHEN EXISTS (SELECT 1 FROM locked l WHERE l.relation = c.oid
                                   OR l.relation IN (SELECT i.indexrelid FROM pg_catalog.pg_index i
                                                     WHERE i.indrelid = c.oid))
                 THEN c.relpages::int8 * pg_catalog.current_setting('block_size')::int8
                 ELSE pg_catalog.pg_total_relation_size(c.oid) END AS bytes,
               coalesce(st.seq_scan, 0) + coalesce(st.idx_scan, 0) AS reads,
               c.reltuples::float8 AS tuples
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        LEFT JOIN pg_catalog.pg_stat_all_tables st ON st.relid = c.oid
        WHERE c.relkind = 'r' AND ",
    users!("n"),
    "), roots AS MATERIALIZED (
        SELECT rn.nspname::text AS s, r.relname::text AS t,
               pg_catalog.sum(l.bytes)::int8 AS bytes, pg_catalog.sum(l.reads)::int8 AS reads,
               -- An empty partition was never counted; the others were.
               pg_catalog.sum(l.tuples) FILTER (WHERE l.tuples >= 0)::int8 AS tuples,
               coalesce(pg_catalog.has_schema_privilege(rn.oid, 'USAGE')
                 AND (pg_catalog.has_table_privilege(r.oid, 'SELECT')
                   OR pg_catalog.has_any_column_privilege(r.oid, 'SELECT')), false) AS readable
        FROM leaf l
        JOIN pg_catalog.pg_class r ON r.oid = l.root
        JOIN pg_catalog.pg_namespace rn ON rn.oid = r.relnamespace
        WHERE r.relkind IN ('r', 'p')
        GROUP BY rn.oid, rn.nspname, r.oid, r.relname)
     SELECT 'h', current_user::text, NULL::text,
            pg_catalog.pg_database_size(pg_catalog.current_database())::int8,
            (SELECT pg_catalog.count(*) FROM roots)::int8,
            (SELECT pg_catalog.count(*) FROM roots WHERE readable)::int8,
            NULL::bool,
            (SELECT pg_catalog.array_agg(DISTINCT s ORDER BY s) FROM roots WHERE NOT readable),
            NULL::int8, NULL::int8, NULL::int8
     UNION ALL
     (SELECT 't', s, t, bytes, tuples, reads, readable, NULL, NULL, NULL, NULL FROM roots
      ORDER BY readable DESC, reads DESC, bytes DESC, s, t LIMIT 30)
     UNION ALL
     (SELECT 'g', s, NULL, pg_catalog.sum(bytes)::int8,
             CASE WHEN pg_catalog.bool_and(tuples IS NOT NULL)
               THEN pg_catalog.sum(tuples)::int8 END,
             pg_catalog.max(reads)::int8, NULL, NULL,
             pg_catalog.count(*)::int8, pg_catalog.count(*) FILTER (WHERE readable)::int8,
             pg_catalog.count(*) OVER ()::int8
      FROM roots WHERE (SELECT pg_catalog.count(*) FROM roots) > $1
      GROUP BY s
      ORDER BY pg_catalog.bool_or(readable) DESC, 6 DESC, 4 DESC, 2 LIMIT 100)
     UNION ALL
     (SELECT 'd', d.datname::text, NULL, pg_catalog.pg_database_size(d.oid)::int8,
             NULL, NULL, NULL, NULL, NULL, NULL, NULL
      FROM pg_catalog.pg_database d
      WHERE (SELECT pg_catalog.count(*) FROM roots) = 0
        AND d.datallowconn AND NOT d.datistemplate
        AND d.datname <> pg_catalog.current_database()
        AND pg_catalog.has_database_privilege(d.oid, 'CONNECT')
      ORDER BY 4 DESC, 2 LIMIT 8)"
);

/// Client sessions on the server, those idle in a transaction (seen
/// only with the right to read all statistics), and the limit.
const SESSIONS: &str = "SELECT pg_catalog.count(*)::int8,
        pg_catalog.count(*) FILTER (WHERE a.state LIKE 'idle in transaction%')::int8,
        pg_catalog.current_setting('max_connections')::int8
     FROM pg_catalog.pg_stat_activity a WHERE a.backend_type = 'client backend'";

/// Sessions others in this database wait on for a lock, most waited on
/// first. Only sessions waiting on a lock are asked about, since
/// `pg_blocking_pids` looks through the lock table each time.
const BLOCKING: &str = "SELECT b.pid, coalesce(b.application_name, '')::text,
        coalesce(b.state, '')::text,
        extract(epoch FROM pg_catalog.now() - b.state_change)::float8, pg_catalog.count(*)::int8
     FROM pg_catalog.pg_stat_activity w
     CROSS JOIN LATERAL pg_catalog.unnest(pg_catalog.pg_blocking_pids(w.pid)) AS bp(pid)
     JOIN pg_catalog.pg_stat_activity b ON b.pid = bp.pid
     WHERE w.wait_event_type = 'Lock' AND w.datname = pg_catalog.current_database()
     GROUP BY 1, 2, 3, 4 ORDER BY 5 DESC, 1 LIMIT 3";

const REPLICAS: &str = "SELECT coalesce(r.application_name, '')::text, coalesce(r.state, '')::text,
        extract(epoch FROM r.replay_lag)::float8
     FROM pg_catalog.pg_stat_replication r ORDER BY 1";

/// The relation furthest from its last freeze (out-of-line storage
/// named for its table), and the age that forces a freeze.
const OLDEST: &str = "SELECT coalesce(owner_ns.nspname, n.nspname)::text,
        coalesce(owner.relname, c.relname)::text, pg_catalog.age(c.relfrozenxid)::int8,
        pg_catalog.current_setting('autovacuum_freeze_max_age')::int8
     FROM pg_catalog.pg_class c
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     LEFT JOIN pg_catalog.pg_class owner ON owner.reltoastrelid = c.oid
     LEFT JOIN pg_catalog.pg_namespace owner_ns ON owner_ns.oid = owner.relnamespace
     WHERE c.relkind IN ('r', 'm', 't') AND c.relfrozenxid::text <> '0'
     ORDER BY 3 DESC LIMIT 1";

/// Tables with many dead rows, the deadest first.
const DEAD: &str = "SELECT st.schemaname::text, st.relname::text, st.n_dead_tup, st.n_live_tup
     FROM pg_catalog.pg_stat_user_tables st WHERE st.n_dead_tup >= 10000
     ORDER BY st.n_dead_tup::float8 / greatest(st.n_live_tup + st.n_dead_tup, 1) DESC, 1, 2
     LIMIT 5";

/// Indexes never scanned that enforce nothing and can be dropped on
/// their own (not a partition's copy of its parent's): the largest few,
/// with how many and how large in all. A locked one's size is the
/// catalog's, as above.
const UNUSED: &str = concat!(
    "WITH ",
    locked!(),
    ", unused AS (
     SELECT s.schemaname, s.relname, s.indexrelname,
        CASE WHEN EXISTS (SELECT 1 FROM locked l WHERE l.relation IN (s.indexrelid, s.relid))
          THEN ic.relpages::int8 * pg_catalog.current_setting('block_size')::int8
          ELSE pg_catalog.pg_relation_size(s.indexrelid) END AS bytes
     FROM pg_catalog.pg_stat_user_indexes s
     JOIN pg_catalog.pg_index i ON i.indexrelid = s.indexrelid
     JOIN pg_catalog.pg_class ic ON ic.oid = s.indexrelid
     WHERE s.idx_scan = 0 AND NOT i.indisunique AND NOT i.indisprimary
       AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conindid = s.indexrelid)
       AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_inherits h WHERE h.inhrelid = s.indexrelid))
     SELECT u.schemaname::text, u.relname::text, u.indexrelname::text, u.bytes::int8,
            pg_catalog.count(*) OVER ()::int8, pg_catalog.sum(u.bytes) OVER ()::int8
     FROM unused u ORDER BY 4 DESC, 1, 2, 3 LIMIT 3"
);

/// The statement statistics of this database (`$NS` is the extension's
/// schema): how long they cover, all statements' time, and the one
/// taking the most. One call of the function behind the view: it reads
/// every statement's text, so it is called once.
const STATEMENTS: &str = "SELECT extract(epoch FROM pg_catalog.now() - i.stats_reset)::float8,
        top.all_ms, top.text, top.calls, top.total_ms, top.mean_ms
     FROM $NS.pg_stat_statements_info i
     LEFT JOIN LATERAL (
        SELECT pg_catalog.sum(s.total_exec_time) OVER ()::float8 AS all_ms,
               CASE WHEN s.query <> '<insufficient privilege>'
                 THEN pg_catalog.left(s.query, 2000) END AS text,
               s.calls, s.total_exec_time::float8 AS total_ms, s.mean_exec_time::float8 AS mean_ms
        FROM $NS.pg_stat_statements s
        WHERE s.dbid = (SELECT d.oid FROM pg_catalog.pg_database d
                        WHERE d.datname = pg_catalog.current_database())
        ORDER BY s.total_exec_time DESC LIMIT 1
     ) top ON true";

/// One table's columns with their statistics: nulls, distinct values,
/// width, the commonest values, and the histogram's bounds as numbers
/// (numbers and points in time) or, for text, its first and last.
const PROFILE: &str = "WITH t AS (
        SELECT c.oid, c.relnamespace FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'm', 'f'))
     SELECT a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod),
            s.null_frac, s.n_distinct, s.avg_width,
            s.most_common_vals::text::text[], s.most_common_freqs,
            CASE
              WHEN s.histogram_bounds IS NULL THEN NULL
              WHEN a.atttypid IN ('int2'::regtype, 'int4'::regtype, 'int8'::regtype,
                                  'float4'::regtype, 'float8'::regtype, 'numeric'::regtype)
                THEN s.histogram_bounds::text::float8[]
              WHEN a.atttypid = 'date'::regtype THEN ARRAY(
                SELECT extract(epoch FROM b.v)::float8
                FROM pg_catalog.unnest(s.histogram_bounds::text::date[]) WITH ORDINALITY b(v, i)
                ORDER BY b.i)
              WHEN a.atttypid = 'timestamp'::regtype THEN ARRAY(
                SELECT extract(epoch FROM b.v)::float8
                FROM pg_catalog.unnest(s.histogram_bounds::text::timestamp[]) WITH ORDINALITY b(v, i)
                ORDER BY b.i)
              WHEN a.atttypid = 'timestamptz'::regtype THEN ARRAY(
                SELECT extract(epoch FROM b.v)::float8
                FROM pg_catalog.unnest(s.histogram_bounds::text::timestamptz[]) WITH ORDINALITY b(v, i)
                ORDER BY b.i)
            END,
            CASE
              WHEN a.atttypid IN ('int2'::regtype, 'int4'::regtype, 'int8'::regtype,
                                  'float4'::regtype, 'float8'::regtype, 'numeric'::regtype)
                THEN 'n'
              WHEN a.atttypid IN ('date'::regtype, 'timestamp'::regtype, 'timestamptz'::regtype)
                THEN 't'
            END,
            CASE WHEN ty.typcategory = 'S' AND s.histogram_bounds IS NOT NULL
              THEN (s.histogram_bounds::text::text[])[1] END,
            CASE WHEN ty.typcategory = 'S' AND s.histogram_bounds IS NOT NULL
              THEN (s.histogram_bounds::text::text[])[
                     pg_catalog.array_length(s.histogram_bounds::text::text[], 1)] END
     FROM t
     JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid
     JOIN pg_catalog.pg_type ty ON ty.oid = a.atttypid
     -- A partitioned table's statistics are its partitions' together.
     JOIN LATERAL (
        SELECT st.null_frac, st.n_distinct, st.avg_width, st.most_common_vals,
               st.most_common_freqs, st.histogram_bounds
        FROM pg_catalog.pg_stats st
        JOIN pg_catalog.pg_namespace n ON n.nspname = st.schemaname AND n.oid = t.relnamespace
        WHERE st.tablename = $2 AND st.attname = a.attname
        ORDER BY st.inherited DESC LIMIT 1
     ) s ON true
     WHERE a.attnum > 0 AND NOT a.attisdropped
     ORDER BY a.attnum";

impl Server {
    /// The database at a glance. Two round trips.
    pub async fn overview(&self) -> Result<Overview> {
        let no: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 0] = [];
        let (head, space, sessions, blocking, replicas, oldest, dead, unused) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(HEAD, &no),
                    self.client.query_typed(SPACE, &no),
                    self.client.query_typed(SESSIONS, &no),
                    self.client.query_typed(BLOCKING, &no),
                    self.client.query_typed(REPLICAS, &no),
                    self.client.query_typed(OLDEST, &no),
                    self.client.query_typed(DEAD, &no),
                    self.client.query_typed(UNUSED, &no),
                )?)
            })
            .await?;
        let head = head
            .first()
            .ok_or_else(|| Error::Unexpected("no statistics for this database".into()))?;
        let sees_all: bool = head.try_get(9)?;
        let busy = match head.try_get::<_, Option<String>>(13)? {
            None => Busy::NotInstalled,
            Some(schema) => self.statements(&schema).await,
        };
        let session = sessions.first();
        let count = |i: usize| -> Result<u64> {
            Ok(unsigned(session.map(|r| r.try_get(i)).transpose()?.flatten()).unwrap_or(0))
        };
        let (by_schema, largest) = read_space(&space)?;
        let standby = if head.try_get(10)? {
            Standby::Replaying(seconds(head.try_get(11)?))
        } else {
            let replicas = replicas
                .iter()
                .map(|r| {
                    Ok(Replica {
                        name: r.try_get::<_, String>(0)?.into(),
                        state: r.try_get::<_, String>(1)?.into(),
                        lag: seconds(r.try_get(2)?),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            if replicas.is_empty() {
                Standby::Alone
            } else {
                Standby::Primary(replicas)
            }
        };
        Ok(Overview {
            database: head.try_get::<_, String>(0)?.into(),
            user: head.try_get::<_, String>(1)?.into(),
            bytes: unsigned(head.try_get(2)?).unwrap_or(0),
            tables: unsigned(head.try_get(3)?).unwrap_or(0),
            schemas: unsigned(head.try_get(4)?).unwrap_or(0),
            by_schema,
            largest,
            cache: Some(Cache {
                hits: unsigned(head.try_get(5)?).unwrap_or(0),
                reads: unsigned(head.try_get(6)?).unwrap_or(0),
                buffers: head.try_get::<_, String>(8)?.into(),
            }),
            sessions: Sessions {
                total: count(0)?,
                max: count(2)?,
                idle_in_transaction: if sees_all { Some(count(1)?) } else { None },
            },
            standby,
            busy,
            blocking: if sees_all {
                Some(blocking.iter().map(read_blocker).collect::<Result<_>>()?)
            } else {
                None
            },
            oldest_xid: oldest.first().map(read_oldest).transpose()?,
            dead: dead
                .iter()
                .map(|r| {
                    Ok(DeadRows {
                        schema: r.try_get::<_, String>(0)?.into(),
                        table: r.try_get::<_, String>(1)?.into(),
                        dead: unsigned(r.try_get(2)?).unwrap_or(0),
                        live: unsigned(r.try_get(3)?).unwrap_or(0),
                    })
                })
                .collect::<Result<_>>()?,
            unused: read_unused(&unused)?,
            stats_since: head.try_get::<_, Option<SystemTime>>(7)?,
            next_xid: unsigned(head.try_get(12)?),
        })
    }

    /// The database at first sight: one round trip, catalog and activity
    /// statistics only.
    pub async fn arrival(&self) -> Result<Arrival> {
        let many = i64::from(MANY);
        let rows = self
            .guarded(async {
                let many: &(dyn tokio_postgres::types::ToSql + Sync) = &many;
                Ok(self
                    .client
                    .query_typed(ARRIVAL, &[(many, Type::INT8)])
                    .await?)
            })
            .await?;
        read_arrival(&rows)
    }

    /// Whether something here needs a person: sessions that have waited on
    /// a lock for `longer` than that, and how full the server is. One row,
    /// of what any login may see.
    pub async fn trouble(&self, longer: Duration) -> Result<Trouble> {
        let rows = self
            .guarded(async {
                Ok(self
                    .client
                    .query_typed(TROUBLE, &[(&longer.as_secs_f64(), Type::FLOAT8)])
                    .await?)
            })
            .await?;
        let Some(row) = rows.first() else {
            return Ok(Trouble::default());
        };
        let figure =
            |column| -> Result<u64> { Ok(unsigned(row.try_get(column)?).unwrap_or_default()) };
        Ok(Trouble {
            waiting: figure(0)?,
            waited: figure(1)?,
            connections: figure(2)?,
            allowed: figure(3)?,
        })
    }

    /// The statement statistics in schema `schema` (already quoted). An
    /// error here is the extension's state, not the overview's failure.
    async fn statements(&self, schema: &str) -> Busy {
        let sql = STATEMENTS.replace("$NS", schema);
        match self.read(&sql).await {
            Ok(messages) => read_statements(&messages),
            Err(error) => Busy::Unreadable(error.to_string().into()),
        }
    }

    /// What the planner's statistics say about each column of
    /// `schema.table` the login may read. One round trip; no row is read.
    pub async fn profile(&self, schema: &str, table: &str) -> Result<Profile> {
        let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
            [(&schema, Type::TEXT), (&table, Type::TEXT)];
        let rows = self
            .guarded(async { Ok(self.client.query_typed(PROFILE, &params).await?) })
            .await?;
        Ok(Profile {
            columns: rows.iter().map(read_profile).collect::<Result<_>>()?,
        })
    }

    /// Runs `work`, inside the person's transaction (or one an open result
    /// holds) in a savepoint sent with it, undone if `work` fails.
    pub(crate) async fn guarded<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        if !self.in_transaction && self.open.is_none() {
            return work.await;
        }
        // Sent in this order: the savepoint, the work, its release.
        let (opened, done, released) = tokio::join!(
            self.client.batch_execute(SAVEPOINT_BEGIN),
            work,
            self.client.batch_execute(SAVEPOINT_RELEASE),
        );
        match (opened, done, released) {
            (Ok(()), Ok(done), Ok(())) => Ok(done),
            (opened, done, _) => {
                self.client.batch_execute(SAVEPOINT_UNDO).await.ok();
                opened?;
                done
            }
        }
    }
}

/// Seconds as a duration; nothing for none, a negative or not a number.
pub(crate) fn seconds(value: Option<f64>) -> Option<Duration> {
    value.and_then(|s| Duration::try_from_secs_f64(s).ok())
}

fn read_arrival(rows: &[Row]) -> Result<Arrival> {
    rows.iter()
        .try_fold(Arrival::default(), |mut arrival, row| {
            let name =
                |column| -> Result<Box<str>> { Ok(row.try_get::<_, String>(column)?.into()) };
            let bytes = unsigned(row.try_get(3)?).unwrap_or(0);
            match row.try_get::<_, &str>(0)? {
                "h" => {
                    arrival.bytes = bytes;
                    arrival.tables = unsigned(row.try_get(4)?).unwrap_or(0);
                    arrival.readable = unsigned(row.try_get(5)?).unwrap_or(0);
                    let closed: Option<Vec<&str>> = row.try_get(7)?;
                    let login = name(1)?;
                    arrival.allow = closed.map(|schemas| allow_reading(&schemas, &login));
                }
                "t" => arrival.listed.push(Listed {
                    schema: name(1)?,
                    name: name(2)?,
                    bytes,
                    rows: unsigned(row.try_get(4)?),
                    reads: unsigned(row.try_get(5)?).unwrap_or(0),
                    readable: row.try_get::<_, Option<bool>>(6)?.unwrap_or(false),
                }),
                "g" => {
                    let figure = |column| -> Result<u64> {
                        Ok(unsigned(row.try_get(column)?).unwrap_or_default())
                    };
                    arrival.schemas_in_all = figure(10)?;
                    arrival.schemas.push(Held {
                        name: name(1)?,
                        tables: figure(8)?,
                        readable: figure(9)?,
                        rows: unsigned(row.try_get(4)?),
                        bytes,
                        reads: figure(5)?,
                    });
                }
                _ => arrival.elsewhere.push(Elsewhere {
                    name: name(1)?,
                    bytes,
                }),
            }
            Ok(arrival)
        })
}

/// What an admin would run to let `login` read every table in `schemas`:
/// reading only, and only what exists today.
fn allow_reading(schemas: &[&str], login: &str) -> Box<str> {
    let login = quote_ident(login);
    schemas
        .iter()
        .map(|schema| {
            let schema = quote_ident(schema);
            format!(
                "GRANT USAGE ON SCHEMA {schema} TO {login};\n\
                 GRANT SELECT ON ALL TABLES IN SCHEMA {schema} TO {login};"
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
        .into()
}

fn read_space(rows: &[Row]) -> Result<(Vec<SchemaSize>, Vec<TableSize>)> {
    let mut by_schema = Vec::new();
    let mut largest = Vec::new();
    for row in rows {
        let bytes = unsigned(row.try_get(4)?).unwrap_or(0);
        let schema: Box<str> = row.try_get::<_, String>(1)?.into();
        if row.try_get::<_, &str>(0)? == "s" {
            by_schema.push(SchemaSize {
                name: schema,
                bytes,
            });
        } else {
            largest.push(TableSize {
                schema,
                name: row.try_get::<_, String>(2)?.into(),
                rows: unsigned(row.try_get(3)?),
                bytes,
                inserted: unsigned(row.try_get(5)?),
                locked: row.try_get::<_, Option<bool>>(6)?.unwrap_or(false),
            });
        }
    }
    by_schema.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    Ok((by_schema, largest))
}

fn read_blocker(row: &Row) -> Result<Blocker> {
    Ok(Blocker {
        pid: row.try_get(0)?,
        application: row.try_get::<_, String>(1)?.into(),
        state: row.try_get::<_, String>(2)?.into(),
        for_: seconds(row.try_get(3)?),
        waiting: unsigned(row.try_get(4)?).unwrap_or(0),
    })
}

fn read_oldest(row: &Row) -> Result<XidAge> {
    Ok(XidAge {
        schema: row.try_get::<_, String>(0)?.into(),
        table: row.try_get::<_, String>(1)?.into(),
        age: unsigned(row.try_get(2)?).unwrap_or(0),
        freeze_max_age: unsigned(row.try_get(3)?).unwrap_or(0),
    })
}

fn read_unused(rows: &[Row]) -> Result<UnusedIndexes> {
    let Some(first) = rows.first() else {
        return Ok(UnusedIndexes::default());
    };
    Ok(UnusedIndexes {
        count: unsigned(first.try_get(4)?).unwrap_or(0),
        bytes: unsigned(first.try_get(5)?).unwrap_or(0),
        largest: rows
            .iter()
            .map(|r| {
                Ok(UnusedIndex {
                    schema: r.try_get::<_, String>(0)?.into(),
                    table: r.try_get::<_, String>(1)?.into(),
                    name: r.try_get::<_, String>(2)?.into(),
                    bytes: unsigned(r.try_get(3)?).unwrap_or(0),
                })
            })
            .collect::<Result<_>>()?,
    })
}

/// The statement statistics' one row, as text.
fn read_statements(messages: &[SimpleQueryMessage]) -> Busy {
    let Some(row) = messages.iter().find_map(|m| match m {
        SimpleQueryMessage::Row(row) => Some(row),
        _ => None,
    }) else {
        return Busy::Unreadable("the statement statistics returned nothing".into());
    };
    let number = |i: usize| row.get(i).and_then(|v| v.parse::<f64>().ok());
    let over = number(0).and_then(|s| Duration::try_from_secs_f64(s).ok());
    let Some(over) = over.filter(|o| !o.is_zero()) else {
        return Busy::Unreadable("the statement statistics haven't begun".into());
    };
    let all_ms = number(1).unwrap_or(0.0);
    let top = number(4).map(|total_ms| TopStatement {
        text: row.get(2).map(Box::from),
        calls: row.get(3).and_then(|v| v.parse().ok()).unwrap_or(0),
        share: if all_ms > 0.0 { total_ms / all_ms } else { 0.0 },
        mean_ms: number(5).unwrap_or(0.0),
    });
    Busy::Measured {
        busy: all_ms / 1000.0 / over.as_secs_f64(),
        over,
        top,
    }
}

fn read_profile(row: &Row) -> Result<ColumnProfile> {
    let distinct = row.try_get::<_, Option<f32>>(3)?.and_then(|n| {
        if n < 0.0 {
            Some(Distinct::Share(-n))
        } else if n > 0.0 {
            Some(Distinct::Count(f64::from(n)))
        } else {
            None
        }
    });
    let values: Option<Vec<Option<String>>> = row.try_get(5)?;
    let shares: Option<Vec<f32>> = row.try_get(6)?;
    let common = values
        .unwrap_or_default()
        .into_iter()
        .zip(shares.unwrap_or_default())
        .map(|(value, share)| (value.unwrap_or_default().into_boxed_str(), share))
        .collect();
    let bounds: Option<Vec<Option<f64>>> = row.try_get(7)?;
    let bounds: Vec<f64> = bounds.unwrap_or_default().into_iter().flatten().collect();
    let spread = match (
        row.try_get::<_, Option<&str>>(8)?,
        row.try_get(9)?,
        row.try_get(10)?,
    ) {
        (Some("n"), _, _) => Spread::Numbers(bounds),
        (Some("t"), _, _) => Spread::Times(bounds),
        (_, Some::<String>(first), Some::<String>(last)) => Spread::Ordered {
            first: first.into(),
            last: last.into(),
        },
        _ => Spread::None,
    };
    Ok(ColumnProfile {
        name: row.try_get::<_, String>(0)?.into(),
        type_name: row.try_get::<_, String>(1)?.into(),
        null_fraction: row.try_get::<_, Option<f32>>(2)?.unwrap_or(0.0),
        distinct,
        width: row
            .try_get::<_, Option<i32>>(4)?
            .and_then(|w| u32::try_from(w).ok())
            .unwrap_or(0),
        common,
        spread,
    })
}
