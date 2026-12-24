//! Holds a query against the same one written another way: both run with
//! the same values, read-only, and whether their rows are the same is
//! worked out on the server, so none are brought here.

use std::time::Instant;

use sequelizer_engine::optimise::{Comparison, Query, Same};
use tokio_postgres::types::Type;

use super::CantTry;
use crate::ai::server_action;
use crate::personal;
use crate::{Error, Result, Server};

/// How many different values both are run with.
const TIMES: usize = 6;

const BEGIN: &str = "BEGIN READ ONLY; SET LOCAL lock_timeout = '2s'; \
     SET LOCAL statement_timeout = '30s'; SET LOCAL plan_cache_mode = force_custom_plan";

/// How many rows `sql` returns and a number that is the same only for the
/// same rows, in any order.
fn weighed(sql: &str) -> String {
    let sql = sql.trim().trim_end_matches(';');
    format!(
        "SELECT pg_catalog.count(*)::int8, COALESCE(pg_catalog.sum(
            pg_catalog.hashtextextended(sequelizer_row::text, 0)::numeric), 0)::text
         FROM ({sql}\n) sequelizer_row"
    )
}

impl Server {
    /// `query` beside `rewritten`, which takes the same parameters in the
    /// same places, for up to six different sets of values the tables
    /// hold.
    pub async fn compare_rewrite(&self, query: &Query, rewritten: &str) -> Result<Vec<Comparison>> {
        self.client.batch_execute(BEGIN).await?;
        let compared = self.compared(query, rewritten).await;
        let undone = self.client.batch_execute("ROLLBACK; DEALLOCATE ALL").await;
        let compared = compared?;
        undone?;
        Ok(compared)
    }

    async fn compared(&self, query: &Query, rewritten: &str) -> Result<Vec<Comparison>> {
        let (before, now) = (weighed(&query.sql), weighed(rewritten));
        let prepare = |name, sql| format!("PREPARE {name} AS {sql}");
        self.client
            .execute_typed(&prepare("sequelizer_before", &before), &[])
            .await?;
        let types = self.parameter_types("sequelizer_before").await?;
        // Told the same types, so a value means the same to both.
        let given = if types.is_empty() {
            String::new()
        } else {
            format!("({})", types.join(", "))
        };
        self.client
            .execute_typed(&prepare(&format!("sequelizer_now{given}"), &now), &[])
            .await?;
        let values = self.values(query, &types).await?;
        let mut tried: Vec<&String> = Vec::new();
        for value in &values {
            if tried.len() < TIMES && !tried.contains(&value) {
                tried.push(value);
            }
        }
        let first = tried.first().map_or("", |values| values.as_str());
        let before_plan = self.plan_of("sequelizer_before", first).await?;
        let now_plan = self.plan_of("sequelizer_now", first).await?;
        // A model may have written the second: what a function defined
        // here does isn't in its plan, so one it brought in isn't run.
        let functions = self.client.query_typed(personal::FUNCTIONS, &[]).await?;
        let brought: Vec<_> = personal::functions(&functions)
            .into_iter()
            .filter(|f| personal::called(&before_plan, std::slice::from_ref(f)).is_none())
            .collect();
        if let Some(function) = personal::called(&now_plan, &brought) {
            return Err(CantTry::Acts(function).into());
        }
        let mut compared = Vec::with_capacity(tried.len());
        for values in tried {
            let (rows, sum, before_ms) = self.weigh("sequelizer_before", values).await?;
            let (now_rows, now_sum, now_ms) = self.weigh("sequelizer_now", values).await?;
            let same = if (rows, &sum) == (now_rows, &now_sum) {
                Same::Yes
            } else {
                Same::No { rows: now_rows }
            };
            compared.push(Comparison {
                values: values.trim_matches(['(', ')']).replace('\'', "").into(),
                rows,
                before_ms,
                now_ms,
                same,
            });
        }
        Ok(compared)
    }

    /// The plan of a prepared statement, refused if it acts on the server.
    async fn plan_of(&self, prepared: &str, values: &str) -> Result<[Box<str>; 1]> {
        let explain = format!("EXPLAIN (VERBOSE, FORMAT JSON) EXECUTE {prepared}{values}");
        let plan = self.document(&explain).await?;
        match server_action(&plan) {
            Some(function) => Err(CantTry::Acts(function.into()).into()),
            None => Ok([plan.into()]),
        }
    }

    pub(super) async fn parameter_types(&self, prepared: &str) -> Result<Vec<String>> {
        let rows = self
            .client
            .query_typed(
                "SELECT p.parameter_types::text[] FROM pg_catalog.pg_prepared_statements p
                 WHERE p.name = $1",
                &[(&prepared, Type::TEXT)],
            )
            .await?;
        let types = rows.first().map(|row| row.try_get(0)).transpose()?;
        Ok(types.unwrap_or_default())
    }

    async fn weigh(&self, prepared: &str, values: &str) -> Result<(u64, String, f64)> {
        let started = Instant::now();
        let messages = self
            .client
            .simple_query(&format!("EXECUTE {prepared}{values}"))
            .await?;
        let took = started.elapsed().as_secs_f64() * 1_000.;
        let found = messages.iter().find_map(|message| match message {
            tokio_postgres::SimpleQueryMessage::Row(row) => {
                Some((row.get(0)?.parse().ok()?, row.get(1)?.to_owned()))
            }
            _ => None,
        });
        let (rows, sum) = found.ok_or_else(|| Error::Unexpected("a count without a row".into()))?;
        Ok((rows, sum, took))
    }
}
