//! Which table's column each column of a result is, as the server said when
//! it described the statement: a column under another name is still itself,
//! and a computed one is nobody's.

use sequelizer_context::Name;
use tokio_postgres::types::Type;

use crate::{Result, Server};

/// A result column's table and its place there, by the catalog's numbers.
pub type Origin = (u32, i16);

/// A column found: its numbers, its table and its name there.
pub type Named = (Origin, Name, Box<str>);

const NAMED: &str = "\
    SELECT a.attrelid, a.attnum, n.nspname, c.relname, a.attname
    FROM ROWS FROM (pg_catalog.unnest($1::pg_catalog.oid[]),
                    pg_catalog.unnest($2::pg_catalog.int2[])) AS o (rel, num)
    JOIN pg_catalog.pg_attribute a ON a.attrelid = o.rel AND a.attnum = o.num
    JOIN pg_catalog.pg_class c ON c.oid = a.attrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace";

impl Server {
    /// The names of `origins`, those still there: each one's table and
    /// column. One round trip, or none for none.
    pub async fn origins(&self, origins: &[Origin]) -> Result<Vec<Named>> {
        if origins.is_empty() {
            return Ok(Vec::new());
        }
        let (tables, columns): (Vec<u32>, Vec<i16>) = origins.iter().copied().unzip();
        self.guarded(async {
            let rows = self
                .client
                .query_typed(
                    NAMED,
                    &[(&tables, Type::OID_ARRAY), (&columns, Type::INT2_ARRAY)],
                )
                .await?;
            rows.iter()
                .map(|row| {
                    let name = Name::new(row.try_get(2)?, row.try_get(3)?);
                    Ok(((row.try_get(0)?, row.try_get(1)?), name, row.try_get(4)?))
                })
                .collect()
        })
        .await
    }
}
