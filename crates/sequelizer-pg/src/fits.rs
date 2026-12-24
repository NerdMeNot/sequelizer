//! What the server's own statistics say of the columns that are compared
//! between environments (`sequelizer_context::fits`): one query on
//! `pg_stats`, no table row read. It shows only columns the login may
//! read; one it hides, or a table never analysed, simply says nothing.

use std::collections::BTreeMap;

use sequelizer_context::Name;
use sequelizer_context::fits::{ColumnStat, Stats};
use tokio_postgres::types::Type;

use crate::{Result, Server};

/// The commonest values read of each column, cut to 40 characters.
///
/// A number's middle is that of the values the statistics name, the
/// common ones and the bounds between: near enough to tell cents from
/// euros. `NaN` and the infinities are left out.
const STATS: &str = "
WITH asked AS (
    SELECT * FROM ROWS FROM (pg_catalog.unnest($1::text[]), pg_catalog.unnest($2::text[]),
                             pg_catalog.unnest($3::text[])) AS a(sch, tbl, col)
), found AS (
    SELECT DISTINCT ON (a.sch, a.tbl, a.col)
           a.sch, a.tbl, a.col, s.n_distinct::float8 AS n_distinct,
           s.null_frac::float8 AS nulls,
           s.most_common_vals::text::text[] AS vals,
           s.most_common_freqs::float8[] AS freqs,
           s.histogram_bounds::text::text[] AS bounds,
           ty.typname IN ('int2', 'int4', 'int8', 'numeric', 'float4', 'float8') AS is_number
    FROM asked a
    JOIN pg_catalog.pg_stats s ON s.schemaname = a.sch AND s.tablename = a.tbl
                              AND s.attname = a.col
    JOIN pg_catalog.pg_namespace n ON n.nspname = a.sch
    JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = a.tbl
    JOIN pg_catalog.pg_attribute t ON t.attrelid = c.oid AND t.attname = a.col
                                  AND NOT t.attisdropped
    JOIN pg_catalog.pg_type ty ON ty.oid = t.atttypid
    -- A partitioned table's statistics are its partitions' together.
    ORDER BY a.sch, a.tbl, a.col, s.inherited DESC
)
SELECT f.sch, f.tbl, f.col, f.n_distinct, f.nulls,
       ARRAY(SELECT pg_catalog.left(v, 40) FROM pg_catalog.unnest(f.vals[1:12]) v),
       COALESCE(f.freqs[1:12], '{}'),
       num.low, num.middle, num.high, num.decimals
FROM found f
LEFT JOIN LATERAL (
    SELECT pg_catalog.min(x)::float8 AS low,
           (pg_catalog.percentile_disc(0.5) WITHIN GROUP (ORDER BY x))::float8 AS middle,
           pg_catalog.max(x)::float8 AS high,
           pg_catalog.bool_or(x <> pg_catalog.trunc(x)) AS decimals
    FROM (
        SELECT v::numeric AS x
        FROM pg_catalog.unnest(f.vals || f.bounds) v
        WHERE f.is_number AND v !~* '[a-z]*(nan|inf)'
    ) numbers
) num ON f.is_number";

impl Server {
    /// What the statistics say of each `(table, columns)` asked about, by
    /// table and column; one they say nothing of is missing. One round
    /// trip.
    pub async fn column_stats(
        &self,
        asked: &[(Name, Vec<Box<str>>)],
    ) -> Result<BTreeMap<Name, Stats>> {
        let each = asked
            .iter()
            .flat_map(|(name, columns)| columns.iter().map(move |column| (name, &**column)));
        let (schemas, tables, columns) = each.fold(
            (Vec::new(), Vec::new(), Vec::new()),
            |(mut schemas, mut tables, mut columns), (name, column)| {
                schemas.push(&*name.schema);
                tables.push(&*name.table);
                columns.push(column);
                (schemas, tables, columns)
            },
        );
        if columns.is_empty() {
            return Ok(BTreeMap::new());
        }
        let rows = self
            .guarded(async {
                Ok(self
                    .client
                    .query_typed(
                        STATS,
                        &[
                            (&schemas, Type::TEXT_ARRAY),
                            (&tables, Type::TEXT_ARRAY),
                            (&columns, Type::TEXT_ARRAY),
                        ],
                    )
                    .await?)
            })
            .await?;
        let mut all: BTreeMap<Name, Stats> = BTreeMap::new();
        for row in &rows {
            let name = Name::new(row.try_get(0)?, row.try_get(1)?);
            let values: Vec<Option<&str>> = row.try_get(5)?;
            let shares: Vec<f64> = row.try_get(6)?;
            let stat = ColumnStat {
                // The catalog says the type.
                type_name: Box::default(),
                read: true,
                distinct: row.try_get(3)?,
                nulls: row.try_get(4)?,
                common: values
                    .into_iter()
                    .zip(shares)
                    .filter_map(|(value, share)| Some((value?.into(), share)))
                    .collect(),
                low: row.try_get(7)?,
                middle: row.try_get(8)?,
                high: row.try_get(9)?,
                decimals: row.try_get(10)?,
            };
            all.entry(name)
                .or_default()
                .insert(row.try_get::<_, &str>(2)?.into(), stat);
        }
        Ok(all)
    }
}
