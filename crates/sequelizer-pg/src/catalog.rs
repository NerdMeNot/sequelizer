//! Reading the catalog into [`sequelizer_context::Catalog`]: catalog facts only,
//! never rows.
//!
//! Three queries go out together (one round trip), each sorted the same way
//! in byte order, and are walked side by side: no maps, no copies of keys.

use std::iter::Peekable;
use std::slice;

use sequelizer_context::{Catalog, Column, Name, Reference, Table, TableKind};
use tokio_postgres::{Client, Row};

use crate::{Result, Server};

/// What Sequelizer describes: ordinary and partitioned tables, not the
/// partitions under them, and views, outside the system schemas.
macro_rules! rels {
    () => {
        "WITH rels AS (
            SELECT c.oid, n.nspname, c.relname, c.reltuples, c.relkind::text AS kind
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE c.relkind IN ('r', 'p', 'v', 'm') AND NOT c.relispartition
              AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
        ) "
    };
}

const TABLES: &str = concat!(
    rels!(),
    "SELECT r.nspname, r.relname, pg_catalog.obj_description(r.oid, 'pg_class'),
            CASE WHEN r.reltuples < 0 OR r.kind = 'v' THEN NULL ELSE r.reltuples::int8 END, r.kind
     FROM rels r
     ORDER BY r.nspname COLLATE \"C\", r.relname COLLATE \"C\""
);

const COLUMNS: &str = concat!(
    rels!(),
    "SELECT r.nspname, r.relname, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
            pg_catalog.col_description(r.oid, a.attnum)
     FROM rels r
     JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid
     WHERE a.attnum > 0 AND NOT a.attisdropped
     ORDER BY r.nspname COLLATE \"C\", r.relname COLLATE \"C\", a.attnum"
);

/// One row per column pair of each foreign key, in key order.
const REFERENCES: &str = concat!(
    rels!(),
    "SELECT r.nspname, r.relname, k.conname, a.attname, tn.nspname, tc.relname, ta.attname
     FROM rels r
     JOIN pg_catalog.pg_constraint k ON k.conrelid = r.oid AND k.contype = 'f'
     JOIN pg_catalog.pg_class tc ON tc.oid = k.confrelid
     JOIN pg_catalog.pg_namespace tn ON tn.oid = tc.relnamespace
     CROSS JOIN LATERAL unnest(k.conkey, k.confkey) WITH ORDINALITY AS u (col, tcol, ord)
     JOIN pg_catalog.pg_attribute a ON a.attrelid = k.conrelid AND a.attnum = u.col
     JOIN pg_catalog.pg_attribute ta ON ta.attrelid = k.confrelid AND ta.attnum = u.tcol
     ORDER BY r.nspname COLLATE \"C\", r.relname COLLATE \"C\", k.conname COLLATE \"C\", u.ord"
);

/// Changes whenever a table, column, foreign key or comment does: every
/// change to those writes a new catalog row with a new `xmin`. ANALYZE
/// updates row estimates in place, so estimates alone do not change it.
/// Refreshing a kept view writes its row again: it goes by its name.
const FINGERPRINT: &str = concat!(
    rels!(),
    "SELECT pg_catalog.md5(coalesce(string_agg(x, ',' ORDER BY x), '')) FROM (
        SELECT 'c' || r.oid || '.' || CASE r.kind
               WHEN 'm' THEN pg_catalog.format('%I.%I', r.nspname, r.relname)
               ELSE c.xmin::text END
          FROM rels r JOIN pg_catalog.pg_class c ON c.oid = r.oid
        UNION ALL
        SELECT 'n' || n.oid || '.' || n.xmin::text FROM pg_catalog.pg_namespace n
        UNION ALL
        SELECT 'a' || a.attrelid || '.' || a.attnum || '.' || a.xmin::text
          FROM rels r JOIN pg_catalog.pg_attribute a ON a.attrelid = r.oid WHERE a.attnum > 0
        UNION ALL
        SELECT 'k' || k.oid || '.' || k.xmin::text
          FROM rels r JOIN pg_catalog.pg_constraint k ON k.conrelid = r.oid AND k.contype = 'f'
        UNION ALL
        SELECT 'd' || d.objoid || '.' || d.objsubid || '.' || d.xmin::text
          FROM rels r JOIN pg_catalog.pg_description d
            ON d.objoid = r.oid AND d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass
     ) f (x)"
);

impl Server {
    /// Every table's and view's name, columns, foreign keys, comments and row estimate.
    pub async fn catalog(&self) -> Result<Catalog> {
        read(&self.client).await
    }

    /// A short text that changes when [`Server::catalog`] would. Compare it
    /// with the cached one before reading the whole catalog again.
    pub async fn fingerprint(&self) -> Result<Box<str>> {
        let row = self.client.query_typed_one(FINGERPRINT, &[]).await?;
        let text: &str = row.try_get(0)?;
        Ok(text.into())
    }
}

async fn read(client: &Client) -> Result<Catalog> {
    let (tables, columns, references) = tokio::try_join!(
        client.query_typed(TABLES, &[]),
        client.query_typed(COLUMNS, &[]),
        client.query_typed(REFERENCES, &[]),
    )?;
    // Walked forward once, alongside the tables.
    let mut columns = columns.iter().peekable();
    let mut references = references.iter().peekable();
    let tables = tables
        .iter()
        .map(|row| {
            let (schema, table) = key(row)?;
            let columns = take_for(&mut columns, (schema, table))?
                .into_iter()
                .map(column)
                .collect::<Result<Vec<_>>>()?;
            let references = take_for(&mut references, (schema, table))?
                .chunk_by(|a, b| a.try_get::<_, &str>(2).ok() == b.try_get::<_, &str>(2).ok())
                .map(reference)
                .collect::<Result<Vec<_>>>()?;
            let comment: Option<&str> = row.try_get(2)?;
            let rows: Option<i64> = row.try_get(3)?;
            let kind = match row.try_get::<_, &str>(4)? {
                "v" => TableKind::View,
                "m" => TableKind::Kept,
                _ => TableKind::Table,
            };
            let built = Table::new(Name::new(schema, table), columns)
                .with_references(references)
                .with_kind(kind);
            let built = match comment {
                Some(comment) => built.with_comment(comment),
                None => built,
            };
            // A negative estimate cannot come from the CASE above; treat it as unknown.
            Ok(match rows.and_then(|n| u64::try_from(n).ok()) {
                Some(rows) => built.with_rows(rows),
                None => built,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Catalog::new(tables))
}

fn key(row: &Row) -> Result<(&str, &str)> {
    Ok((row.try_get(0)?, row.try_get(1)?))
}

/// Takes the rows that belong to table `want` off the front of `rows`,
/// passing over any for tables that sort before it.
fn take_for<'r>(
    rows: &mut Peekable<slice::Iter<'r, Row>>,
    want: (&str, &str),
) -> Result<Vec<&'r Row>> {
    let mut taken = Vec::new();
    while let Some(row) = rows.peek() {
        match key(row)?.cmp(&want) {
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => taken.push(*row),
            std::cmp::Ordering::Greater => break,
        }
        rows.next();
    }
    Ok(taken)
}

fn column(row: &Row) -> Result<Column> {
    let column = Column::new(row.try_get(2)?, row.try_get(3)?);
    Ok(match row.try_get::<_, Option<&str>>(4)? {
        Some(comment) => column.with_comment(comment),
        None => column,
    })
}

/// One foreign key from its rows (one per column pair).
fn reference(rows: &[&Row]) -> Result<Reference> {
    let from = rows
        .iter()
        .map(|r| r.try_get::<_, &str>(3))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let to = rows
        .iter()
        .map(|r| r.try_get::<_, &str>(6))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let target = match rows.first() {
        Some(first) => Name::new(first.try_get(4)?, first.try_get(5)?),
        None => {
            return Err(crate::Error::Unexpected(
                "a foreign key with no columns".into(),
            ));
        }
    };
    Ok(Reference::new(&from, target, &to))
}
