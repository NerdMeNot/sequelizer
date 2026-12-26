//! Where the database spends its time (`pg_stat_statements`, when the
//! server loads it and this database has created it), for Optimise.

use sequelizer_engine::health::{Counter, Health, Statement, Statements, Totals};
use tokio_postgres::Row;

use crate::ddl::name;
use crate::table::unsigned;
use crate::{Result, Server};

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

impl Server {
    /// The statement statistics, or why there are none.
    pub async fn health(&self) -> Result<Health> {
        let probe = self
            .guarded(async { Ok(self.client.query_typed(PROBE, &[]).await?) })
            .await?;
        let probe = probe.first();
        Ok(Health {
            at: probe.map_or(Ok(0), |row| row.try_get::<_, i64>(3))?,
            statements: self.statement_totals(probe).await?,
        })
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
        // It forgets those run least to make room for new ones.
        missed: 0,
    })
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
