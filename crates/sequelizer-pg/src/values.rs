//! Values for questions: which text columns could have their values kept
//! on the person's Mac (read from the server's statistics, so deciding
//! reads no rows), and one column's values, bounded. Run on a connection
//! of its own, as the person, when they switch a column on.

use std::time::Duration;

use crate::ai_login::{quote_ident, quote_literal};
use crate::{Result, Server};

/// A text column, with what the statistics say of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueColumn {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub column: Box<str>,
    pub type_name: Box<str>,
    /// About how many different values it holds; `None` before the table
    /// was analysed.
    pub distinct: Option<u64>,
    /// The average value's width in bytes, if analysed.
    pub width: Option<i32>,
    /// The table has row security: who sees which values differs.
    pub secured: bool,
}

/// One column's values, sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnValues {
    pub values: Vec<Box<str>>,
    /// It holds more than were read.
    pub more: bool,
}

/// The most columns listed: a database with more text columns shows these.
const LISTED: i64 = 2_000;

const COLUMNS: &str = "
SELECT n.nspname::text, c.relname::text, a.attname::text,
       format_type(a.atttypid, a.atttypmod),
       (CASE WHEN s.n_distinct >= 0 THEN s.n_distinct
             ELSE -s.n_distinct * greatest(c.reltuples, 0) END)::bigint,
       s.avg_width,
       c.relrowsecurity
FROM pg_class c
JOIN pg_namespace n ON n.oid = c.relnamespace
JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
JOIN pg_type t ON t.oid = a.atttypid
LEFT JOIN pg_stats s ON s.schemaname = n.nspname AND s.tablename = c.relname
                    AND s.attname = a.attname AND NOT s.inherited
WHERE c.relkind IN ('r', 'p')
  AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%'
  AND (t.typtype = 'e' OR t.typname IN ('text', 'varchar', 'bpchar', 'citext'))
  AND has_column_privilege(c.oid, a.attnum, 'SELECT')
ORDER BY 1, 2, a.attnum
LIMIT $1";

/// A query that returns one row if `schema.table.column` holds `value`
/// (compared as text), and none if it doesn't: whether a value proposed
/// for a question's words is really there. Read through the AI's
/// read-only session, so its checks apply; only whether a row came back
/// is used, and nothing of it is sent to a model.
#[must_use]
pub fn value_probe((schema, table, column): (&str, &str, &str), value: &str) -> String {
    format!(
        "SELECT 1 AS found FROM {}.{} WHERE {}::text = {} LIMIT 1",
        quote_ident(schema),
        quote_ident(table),
        quote_ident(column),
        quote_literal(value)
    )
}

impl Server {
    /// The text columns this login may read, in tables (never views), with
    /// what the statistics say of each.
    pub async fn value_columns(&self) -> Result<Vec<ValueColumn>> {
        let rows = self
            .guarded(async {
                Ok(self
                    .client
                    .query_typed(COLUMNS, &[(&LISTED, tokio_postgres::types::Type::INT8)])
                    .await?)
            })
            .await?;
        rows.iter()
            .map(|row| {
                Ok(ValueColumn {
                    schema: row.try_get::<_, &str>(0)?.into(),
                    table: row.try_get::<_, &str>(1)?.into(),
                    column: row.try_get::<_, &str>(2)?.into(),
                    type_name: row.try_get::<_, &str>(3)?.into(),
                    distinct: row
                        .try_get::<_, Option<i64>>(4)?
                        .and_then(|n| u64::try_from(n).ok()),
                    width: row.try_get(5)?,
                    secured: row.try_get(6)?,
                })
            })
            .collect()
    }

    /// The different values of `schema.table.column`, sorted, at most
    /// `most`, read in a read-only transaction that stops after `timeout`.
    pub async fn column_values(
        &mut self,
        (schema, table, column): (&str, &str, &str),
        most: u32,
        timeout: Duration,
    ) -> Result<ColumnValues> {
        let column = quote_ident(column);
        let read = format!(
            "SELECT DISTINCT {column}::text FROM {}.{} WHERE {column} IS NOT NULL ORDER BY 1 LIMIT {}",
            quote_ident(schema),
            quote_ident(table),
            u64::from(most) + 1
        );
        let tx = self
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .await?;
        tx.batch_execute(&format!(
            "SET LOCAL statement_timeout = {}; SET LOCAL lock_timeout = 2000",
            timeout.as_millis()
        ))
        .await?;
        let rows = tx.query(&read, &[]).await?;
        tx.rollback().await?;
        let mut values = rows
            .iter()
            .map(|row| row.try_get::<_, &str>(0).map(Box::from))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let more = values.len() > usize::try_from(most).unwrap_or(usize::MAX);
        values.truncate(usize::try_from(most).unwrap_or(usize::MAX));
        Ok(ColumnValues { values, more })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_probe_quotes_every_name_and_the_value() {
        assert_eq!(
            value_probe(("public", "Customers", "country"), "D'E"),
            "SELECT 1 AS found FROM \"public\".\"Customers\" WHERE \"country\"::text = 'D''E' LIMIT 1"
        );
    }
}
