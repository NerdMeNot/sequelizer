//! What is read at a glance: a database at first sight, whether something
//! in it needs a person, and a table's profile from `pg_stats`. Catalog and
//! statistics only: no table row is read, and nothing is counted.
//!
//! Inside the person's transaction, each round trip goes in a savepoint
//! sent with it, so a read that fails leaves their transaction as it was.

use std::future::Future;
use std::time::Duration;

use sequelizer_engine::Distinct;
use sequelizer_engine::arrival::{Arrival, Elsewhere, Held, Listed, MANY};
use sequelizer_engine::profile::{ColumnProfile, Profile, Spread};
use sequelizer_engine::trouble::Trouble;
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::quote::quote_ident;
use crate::table::unsigned;
use crate::{Result, Server};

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
