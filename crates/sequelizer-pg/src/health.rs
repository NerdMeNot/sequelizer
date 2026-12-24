//! Admin's Health, for PostgreSQL: where the database spends its time
//! (`pg_stat_statements`, when the server loads it and this database has
//! created it), the tables vacuum and freeze should watch, replication and
//! the write-ahead log archive, and reads (`pg_stat_database`, and from 16
//! `pg_stat_io`). Each panel is read in one round trip with the others; a
//! login without the rights sees what Postgres shows it, and is told.

use sequelizer_engine::Version;
use sequelizer_engine::health::{
    Archive, Counter, Health, Io, Replica, Replication, Statement, Statements, TableHealth, Totals,
    Upstream, VacuumFacts,
};
use tokio_postgres::Row;

use crate::ddl::name;
use crate::overview::seconds;
use crate::table::unsigned;
use crate::{Result, Server};

/// Where the page's facts come from, said under it.
pub const SOURCES: &str = "pg_stat_statements (time per statement, since its reset), \
     pg_stat_user_tables and age(relfrozenxid) (vacuum and freeze), pg_stat_replication and \
     pg_stat_archiver (replication), pg_stat_database and pg_stat_io (reads). Read every 60 s \
     while Health is shown.";

/// What creates the statement statistics in this database, once the
/// server loads the module.
pub const CREATE_STATEMENTS_SQL: &str = "CREATE EXTENSION IF NOT EXISTS pg_stat_statements;";

/// Whether the module is loaded, where its extension is, whether this
/// login may create it, and the server's clock.
const PROBE: &str = "SELECT (SELECT s.setting FROM pg_catalog.pg_settings s
                WHERE s.name = 'shared_preload_libraries'),
        (SELECT n.nspname::text FROM pg_catalog.pg_extension e
           JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
          WHERE e.extname = 'pg_stat_statements'),
        (SELECT r.rolsuper FROM pg_catalog.pg_roles r WHERE r.rolname = current_user),
        pg_catalog.date_part('epoch', pg_catalog.now())::int8";

/// The statements this login may read, most time first. `{s}` is the
/// extension's schema.
const STATEMENTS: &str = "SELECT s.queryid, r.rolname::text, s.query, s.calls,
        s.total_exec_time, s.rows
     FROM {s}.pg_stat_statements s
     LEFT JOIN pg_catalog.pg_roles r ON r.oid = s.userid
     WHERE s.dbid = (SELECT d.oid FROM pg_catalog.pg_database d
                     WHERE d.datname = pg_catalog.current_database())
       AND s.queryid IS NOT NULL
     ORDER BY s.total_exec_time DESC
     LIMIT 1000";

/// Every statement on this database added up, and those hidden from this
/// login (their id and text are withheld).
const SUMS: &str = "SELECT pg_catalog.count(*)::int8, COALESCE(pg_catalog.sum(s.calls), 0)::int8,
        COALESCE(pg_catalog.sum(s.total_exec_time), 0)::float8,
        pg_catalog.count(*) FILTER (WHERE s.queryid IS NULL)::int8,
        COALESCE(pg_catalog.sum(s.calls) FILTER (WHERE s.queryid IS NULL), 0)::int8,
        COALESCE(pg_catalog.sum(s.total_exec_time) FILTER (WHERE s.queryid IS NULL), 0)::float8
     FROM {s}.pg_stat_statements s
     WHERE s.dbid = (SELECT d.oid FROM pg_catalog.pg_database d
                     WHERE d.datname = pg_catalog.current_database())";

/// When the statements were last reset (the extension's 1.9, PostgreSQL
/// 14's, has this view).
const RESET: &str = "SELECT pg_catalog.date_part('epoch', i.stats_reset)::int8
     FROM {s}.pg_stat_statements_info i";

/// The five tables oldest to freeze and the five with most dead rows.
const TABLES: &str = "SELECT * FROM (
       (SELECT n.nspname::text, c.relname::text, pg_catalog.age(c.relfrozenxid)::int8,
               s.n_live_tup, s.n_dead_tup,
               pg_catalog.date_part('epoch', pg_catalog.now()
                   - GREATEST(s.last_vacuum, s.last_autovacuum))::float8,
               s.vacuum_count + s.autovacuum_count
          FROM pg_catalog.pg_stat_user_tables s
          JOIN pg_catalog.pg_class c ON c.oid = s.relid
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'm')
         ORDER BY pg_catalog.age(c.relfrozenxid) DESC, c.oid LIMIT 5)
       UNION
       (SELECT n.nspname::text, c.relname::text, pg_catalog.age(c.relfrozenxid)::int8,
               s.n_live_tup, s.n_dead_tup,
               pg_catalog.date_part('epoch', pg_catalog.now()
                   - GREATEST(s.last_vacuum, s.last_autovacuum))::float8,
               s.vacuum_count + s.autovacuum_count
          FROM pg_catalog.pg_stat_user_tables s
          JOIN pg_catalog.pg_class c ON c.oid = s.relid
          JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r', 'm') AND s.n_live_tup + s.n_dead_tup >= 1000
         ORDER BY s.n_dead_tup::float8 / (s.n_live_tup + s.n_dead_tup) DESC, c.oid
         LIMIT 5)) t
     ORDER BY 3 DESC";

const VACUUM: &str = "SELECT pg_catalog.current_setting('autovacuum_freeze_max_age')::int8,
        pg_catalog.current_setting('autovacuum_vacuum_scale_factor')::float8,
        pg_catalog.current_setting('autovacuum_vacuum_threshold')::int8";

/// This server as a replica: how far behind it replays, and whether
/// changes are arriving.
pub(crate) const UPSTREAM: &str = "SELECT pg_catalog.pg_is_in_recovery(),
        pg_catalog.date_part('epoch', pg_catalog.now()
            - pg_catalog.pg_last_xact_replay_timestamp())::float8,
        EXISTS (SELECT 1 FROM pg_catalog.pg_stat_wal_receiver)";

/// Servers replaying this one. Their state is null for a login without
/// `pg_read_all_stats`.
const REPLICAS: &str = "SELECT r.application_name::text, r.state::text, r.sync_state::text,
        pg_catalog.date_part('epoch', r.replay_lag)::float8
     FROM pg_catalog.pg_stat_replication r ORDER BY r.application_name";

const ARCHIVE: &str = "SELECT pg_catalog.current_setting('archive_mode'), a.archived_count,
        pg_catalog.date_part('epoch', a.last_archived_time)::int8, a.failed_count,
        pg_catalog.date_part('epoch', a.last_failed_time)::int8
     FROM pg_catalog.pg_stat_archiver a";

const DATABASE: &str = "SELECT d.blks_hit, d.blks_read, d.temp_bytes, d.temp_files, d.deadlocks,
        pg_catalog.date_part('epoch', d.stats_reset)::int8
     FROM pg_catalog.pg_stat_database d WHERE d.datname = pg_catalog.current_database()";

/// Reads from disk by kind of process (PostgreSQL 16 and later).
const READS: &str = "SELECT i.backend_type::text, pg_catalog.sum(i.reads)::int8
     FROM pg_catalog.pg_stat_io i WHERE i.object = 'relation'
     GROUP BY 1 HAVING pg_catalog.sum(i.reads) > 0 ORDER BY 2 DESC";

impl Server {
    /// Everything Health shows. A panel this login may not read in full
    /// comes back with what it may.
    pub async fn health(&self) -> Result<Health> {
        let with_io = self.version() >= Version::new(16, 0);
        let (probe, tables, vacuum, upstream, replicas, archive, database, reads) = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(PROBE, &[]),
                    self.client.query_typed(TABLES, &[]),
                    self.client.query_typed(VACUUM, &[]),
                    self.client.query_typed(UPSTREAM, &[]),
                    self.client.query_typed(REPLICAS, &[]),
                    self.client.query_typed(ARCHIVE, &[]),
                    self.client.query_typed(DATABASE, &[]),
                    async {
                        if with_io {
                            self.client.query_typed(READS, &[]).await.map(Some)
                        } else {
                            Ok(None)
                        }
                    },
                )?)
            })
            .await?;
        let probe = probe.first();
        let at = match probe {
            Some(row) => row.try_get::<_, i64>(3)?,
            None => 0,
        };
        Ok(Health {
            at,
            statements: self.statement_totals(probe).await?,
            tables: tables.iter().map(table).collect::<Result<_>>()?,
            vacuum: vacuum
                .first()
                .map(vacuum_facts)
                .transpose()?
                .unwrap_or_default(),
            replication: Replication {
                upstream: upstream.first().map(read_upstream).transpose()?.flatten(),
                replicas: replicas.iter().map(replica).collect::<Result<_>>()?,
                archive: archive.first().map(read_archive).transpose()?.flatten(),
            },
            io: io(database.first(), reads.as_deref())?,
        })
    }

    /// Creates the statement statistics in this database. A superuser's
    /// to do: the extension isn't trusted.
    pub async fn create_statement_stats(&self) -> Result<()> {
        self.client.batch_execute(CREATE_STATEMENTS_SQL).await?;
        Ok(())
    }

    /// The statements, once the probe says where the extension is.
    async fn statement_totals(&self, probe: Option<&Row>) -> Result<Statements> {
        let Some(row) = probe else {
            return Ok(Statements::NotLoaded);
        };
        let preload: Option<String> = row.try_get(0)?;
        let schema: Option<String> = row.try_get(1)?;
        let superuser = row.try_get::<_, Option<bool>>(2)?.unwrap_or(false);
        // The setting is hidden from a login without pg_read_all_settings:
        // then only trying tells.
        let loaded = preload.as_deref().map(preloads);
        let Some(schema) = schema else {
            return Ok(if loaded == Some(false) {
                Statements::NotLoaded
            } else {
                Statements::NotCreated { may: superuser }
            });
        };
        let schema = name(&schema);
        let (top, sums, reset) = (
            STATEMENTS.replace("{s}", &schema),
            SUMS.replace("{s}", &schema),
            RESET.replace("{s}", &schema),
        );
        let read = self
            .guarded(async {
                Ok(tokio::try_join!(
                    self.client.query_typed(&top, &[]),
                    self.client.query_typed(&sums, &[]),
                )?)
            })
            .await;
        let (top, sums) = match read {
            Ok(read) => read,
            // "must be loaded via shared_preload_libraries"
            Err(error) if error.sql_state() == Some("55000") => {
                return Ok(Statements::NotLoaded);
            }
            Err(error) => return Err(error),
        };
        // An extension older than 1.9 has no info view: no reset time.
        let reset = self
            .guarded(async { Ok(self.client.query_typed(&reset, &[]).await?) })
            .await
            .ok()
            .and_then(|rows| rows.first().and_then(|row| row.try_get(0).ok()));
        Ok(Statements::Ready(Box::new(totals(
            &top,
            sums.first(),
            reset,
        )?)))
    }
}

/// Whether `shared_preload_libraries` names the module.
fn preloads(setting: &str) -> bool {
    setting
        .split(',')
        .any(|library| library.trim().trim_matches('"') == "pg_stat_statements")
}

fn totals(top: &[Row], sums: Option<&Row>, reset: Option<i64>) -> Result<Totals> {
    let statements = top
        .iter()
        .map(|row| {
            Ok(Statement {
                id: row.try_get(0)?,
                login: row
                    .try_get::<_, Option<String>>(1)?
                    .unwrap_or_default()
                    .into(),
                query: row
                    .try_get::<_, Option<String>>(2)?
                    .unwrap_or_default()
                    .into(),
                calls: unsigned(row.try_get(3)?).unwrap_or(0),
                total_ms: row.try_get(4)?,
                rows: unsigned(row.try_get(5)?).unwrap_or(0),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let counter = |row: &Row, at: usize| -> Result<Counter> {
        Ok(Counter {
            count: unsigned(row.try_get(at)?).unwrap_or(0),
            calls: unsigned(row.try_get(at + 1)?).unwrap_or(0),
            total_ms: row.try_get(at + 2)?,
        })
    };
    let (all, hidden) = match sums {
        Some(row) => (counter(row, 0)?, counter(row, 3)?),
        None => (Counter::default(), Counter::default()),
    };
    Ok(Totals {
        reset,
        statements,
        hidden,
        all,
    })
}

fn table(row: &Row) -> Result<TableHealth> {
    let schema: String = row.try_get(0)?;
    let table: String = row.try_get(1)?;
    Ok(TableHealth {
        schema: schema.into(),
        table: table.into(),
        age: unsigned(row.try_get(2)?).unwrap_or(0),
        live: unsigned(row.try_get(3)?).unwrap_or(0),
        dead: unsigned(row.try_get(4)?).unwrap_or(0),
        vacuumed: seconds(row.try_get(5)?),
        vacuums: unsigned(row.try_get(6)?).unwrap_or(0),
    })
}

fn vacuum_facts(row: &Row) -> Result<VacuumFacts> {
    Ok(VacuumFacts {
        freeze_max: unsigned(row.try_get(0)?).unwrap_or(200_000_000),
        scale: row.try_get(1)?,
        threshold: unsigned(row.try_get(2)?).unwrap_or(50),
    })
}

pub(crate) fn read_upstream(row: &Row) -> Result<Option<Upstream>> {
    let replaying: bool = row.try_get(0)?;
    Ok(replaying.then(|| Upstream {
        lag: seconds(row.try_get(1).ok().flatten()),
        receiving: row.try_get(2).unwrap_or(false),
    }))
}

fn replica(row: &Row) -> Result<Replica> {
    let state: Option<String> = row.try_get(1)?;
    Ok(Replica {
        name: row
            .try_get::<_, Option<String>>(0)?
            .unwrap_or_default()
            .into(),
        hidden: state.is_none(),
        state: state.unwrap_or_default().into(),
        sync: row
            .try_get::<_, Option<String>>(2)?
            .unwrap_or_default()
            .into(),
        replay_lag: seconds(row.try_get(3)?),
    })
}

fn read_archive(row: &Row) -> Result<Option<Archive>> {
    let mode: String = row.try_get(0)?;
    if mode == "off" {
        return Ok(None);
    }
    Ok(Some(Archive {
        archived: unsigned(row.try_get(1)?).unwrap_or(0),
        last_archived: row.try_get(2)?,
        failed: unsigned(row.try_get(3)?).unwrap_or(0),
        last_failed: row.try_get(4)?,
    }))
}

fn io(database: Option<&Row>, reads: Option<&[Row]>) -> Result<Io> {
    let reads = reads
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let kind: String = row.try_get(0)?;
                    Ok((kind.into(), unsigned(row.try_get(1)?).unwrap_or(0)))
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    let Some(row) = database else {
        return Ok(Io {
            reads,
            ..Io::default()
        });
    };
    let hit = unsigned(row.try_get(0)?).unwrap_or(0);
    let read = unsigned(row.try_get(1)?).unwrap_or(0);
    Ok(Io {
        hit: share(hit, hit.saturating_add(read)),
        temp_bytes: unsigned(row.try_get(2)?).unwrap_or(0),
        temp_files: unsigned(row.try_get(3)?).unwrap_or(0),
        deadlocks: unsigned(row.try_get(4)?).unwrap_or(0),
        since: row.try_get(5)?,
        reads,
    })
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a ratio shown to one decimal place"
)]
fn share(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| part as f64 / whole as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_is_found_among_the_preloaded_libraries() {
        assert!(preloads("pg_stat_statements"));
        assert!(preloads("auto_explain, pg_stat_statements"));
        assert!(preloads("\"pg_stat_statements\""));
        assert!(!preloads(""));
        assert!(!preloads("pg_stat_statements_extra"));
    }
}
