//! What the explorer lists, read into [`sequelizer_engine::Listing`]: every
//! schema the login may use, and the tables, views, functions, triggers,
//! indexes, sequences and types in them, with catalog estimates of rows and size, and the
//! database's event triggers. Seven queries go out together (one round
//! trip); nothing is counted or
//! scanned, so a schema of 2,000 tables costs what one of 20 does.
//!
//! Objects that belong to an extension say which: the explorer lists them
//! apart, or they would bury the database's own under hundreds of
//! `pg_trgm` functions.

use sequelizer_context::Column;
use sequelizer_engine::{Care, DatabaseObject, Listing, Object, ObjectKind, Schema};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::table::runs_on;
use crate::{Result, Server};

/// The schemas listed: the login may use them, and they are not the
/// system's own.
macro_rules! visible {
    ($n:literal) => {
        concat!(
            $n,
            ".nspname <> 'information_schema' AND ",
            $n,
            ".nspname !~ '^pg_' AND pg_catalog.has_schema_privilege(",
            $n,
            ".oid, 'USAGE')"
        )
    };
}

/// Not part of an extension. `$class` is the object's catalog.
macro_rules! own {
    ($oid:literal, $class:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid = '",
            $class,
            "'::pg_catalog.regclass AND d.objid = ",
            $oid,
            " AND d.deptype = 'e')"
        )
    };
}

/// The extension an object came with, null for one people made. `$class`
/// is the object's catalog.
macro_rules! brought_by {
    ($oid:literal, $class:literal) => {
        concat!(
            "(SELECT x.extname FROM pg_catalog.pg_depend d
               JOIN pg_catalog.pg_extension x ON x.oid = d.refobjid
               WHERE d.classid = '",
            $class,
            "'::pg_catalog.regclass AND d.objid = ",
            $oid,
            " AND d.refclassid = 'pg_catalog.pg_extension'::pg_catalog.regclass
               AND d.deptype = 'e' LIMIT 1)"
        )
    };
}

const SCHEMAS: &str = concat!(
    "SELECT n.nspname, pg_catalog.pg_get_userbyid(n.nspowner),
            pg_catalog.has_schema_privilege(n.oid, 'CREATE')
     FROM pg_catalog.pg_namespace n
     WHERE ",
    visible!("n"),
    " ORDER BY n.nspname COLLATE \"C\""
);

/// Tables (a partitioned one with its partitions' totals, the partitions
/// themselves not listed), views, materialized views, foreign tables and
/// sequences. Size is pages times the block size: what VACUUM and ANALYZE
/// last recorded, without a file system call per table.
///
/// A table wants care when over a fifth of its rows are dead and it is
/// over 1 GB, or when its oldest transaction id is past
/// `autovacuum_freeze_max_age`.
///
/// Last, how often a table this login may open was read (a partitioned
/// one, its partitions together), as the database's own page counts it.
const RELATIONS: &str = concat!(
    "WITH sized AS (
        SELECT c.oid, n.nspname, c.relname, c.relkind, c.relfrozenxid,
               CASE WHEN c.relkind = 'p' THEN (
                   SELECT pg_catalog.sum(greatest(pc.reltuples, 0))::int8
                   FROM pg_catalog.pg_partition_tree(c.oid) t
                   JOIN pg_catalog.pg_class pc ON pc.oid = t.relid
                   WHERE t.isleaf)
                 WHEN c.reltuples < 0 THEN NULL
                 ELSE c.reltuples::int8 END AS estimate,
               CASE WHEN c.relkind = 'p' THEN (
                   SELECT pg_catalog.sum(pc.relpages)::int8
                   FROM pg_catalog.pg_partition_tree(c.oid) t
                   JOIN pg_catalog.pg_class pc ON pc.oid = t.relid
                   WHERE t.isleaf)
                 ELSE c.relpages::int8 END
                 * pg_catalog.current_setting('block_size')::int8 AS bytes
        FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S') AND NOT c.relispartition
          AND ",
    visible!("n"),
    "
    )
    SELECT s.nspname, s.relname, s.relkind::text, s.estimate, s.bytes,
           CASE WHEN st.n_dead_tup + st.n_live_tup > 0
                THEN (100 * st.n_dead_tup / (st.n_dead_tup + st.n_live_tup))::int4 END,
           s.relkind IN ('r', 'm') AND pg_catalog.age(s.relfrozenxid)
               > pg_catalog.current_setting('autovacuum_freeze_max_age')::int8,
           CASE WHEN s.relkind IN ('r', 'p')
                 AND (pg_catalog.has_table_privilege(s.oid, 'SELECT')
                   OR pg_catalog.has_any_column_privilege(s.oid, 'SELECT'))
             THEN CASE WHEN s.relkind = 'r'
               THEN coalesce(st.seq_scan, 0) + coalesce(st.idx_scan, 0)
               ELSE coalesce((
                 SELECT pg_catalog.sum(pg_catalog.pg_stat_get_numscans(t.relid) + coalesce((
                          SELECT pg_catalog.sum(pg_catalog.pg_stat_get_numscans(i.indexrelid))
                          FROM pg_catalog.pg_index i WHERE i.indrelid = t.relid), 0))::int8
                 FROM pg_catalog.pg_partition_tree(s.oid) t WHERE t.isleaf), 0) END
           END,
           ",
    brought_by!("s.oid", "pg_catalog.pg_class"),
    "
    FROM sized s
    LEFT JOIN pg_catalog.pg_stat_all_tables st ON st.relid = s.oid"
);

/// Functions, procedures and aggregates, named with their argument types,
/// and what they return. The name is null for one dropped after the
/// query's snapshot was taken: the catalog lookups see the drop. Naming a
/// function whose argument's type has just gone is an error, which would
/// end a transaction the person has open, so its types are looked up
/// first, by the one function that says `???` for a type it can't find.
const ROUTINES: &str = concat!(
    "SELECT n.nspname,
            CASE WHEN NOT EXISTS (
                SELECT 1 FROM pg_catalog.unnest(
                    coalesce(p.proallargtypes, p.proargtypes::pg_catalog.oid[])) a(type)
                WHERE pg_catalog.format_type(a.type, NULL) = '???')
            THEN p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')'
            END,
            p.prokind::text,
            CASE WHEN p.prokind = 'p' THEN NULL
                 ELSE pg_catalog.format_type(p.prorettype, NULL) END,
            ",
    brought_by!("p.oid", "pg_catalog.pg_proc"),
    "
     FROM pg_catalog.pg_proc p
     JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
     WHERE ",
    visible!("n")
);

/// Triggers people made (not those behind foreign keys), called by their
/// name and their table's; a partition's are its table's.
const TRIGGERS: &str = concat!(
    "SELECT n.nspname, g.tgname || ' on ' || c.relname, g.tgtype::int4, g.tgenabled::text,
            ",
    brought_by!("g.oid", "pg_catalog.pg_trigger"),
    "
     FROM pg_catalog.pg_trigger g
     JOIN pg_catalog.pg_class c ON c.oid = g.tgrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE NOT g.tgisinternal AND NOT c.relispartition AND ",
    visible!("n")
);

/// Indexes, with the table each is on; a partition's are its table's.
const INDEXES: &str = concat!(
    "SELECT n.nspname, i.relname,
            CASE WHEN x.indisvalid OR i.relkind = 'I' THEN c.relname ELSE 'not finished' END,
            ",
    brought_by!("c.oid", "pg_catalog.pg_class"),
    "
     FROM pg_catalog.pg_index x
     JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
     JOIN pg_catalog.pg_class c ON c.oid = x.indrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = i.relnamespace
     WHERE NOT i.relispartition AND ",
    visible!("n")
);

/// Enums, domains, ranges, stand-alone composite types and those written
/// in C (an extension's `geometry`): not the row type every table has,
/// nor arrays.
const TYPES: &str = concat!(
    "SELECT n.nspname, t.typname, t.typtype::text, ",
    brought_by!("t.oid", "pg_catalog.pg_type"),
    "
     FROM pg_catalog.pg_type t
     JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
     LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
     WHERE (t.typtype IN ('e', 'd', 'r') OR (t.typtype = 'b' AND t.typcategory <> 'A')
            OR (t.typtype = 'c' AND c.relkind = 'c'))
       AND ",
    visible!("n")
);

/// The database's own objects, each with a word on it: its extensions and
/// their versions; its event triggers, the event each fires on and whether
/// it is off, extensions' own left out; its publications and how many
/// tables each sends; its subscriptions; and the servers its foreign
/// tables are on. Any login may read them all.
///
/// How many is counted from the catalog: PostgreSQL's own view of them
/// (`pg_publication_tables`) opens each table, and fails, ending the
/// person's transaction with it, when another session drops one meanwhile.
macro_rules! in_database {
    ($in_its_schemas:expr) => {
        concat!(
            "SELECT x.extname, x.extversion, 'extension'
     FROM pg_catalog.pg_extension x
     UNION ALL
     SELECT e.evtname, e.evtevent || CASE WHEN e.evtenabled = 'D' THEN ', off' ELSE '' END,
            'event_trigger'
     FROM pg_catalog.pg_event_trigger e
     WHERE ",
            own!("e.oid", "pg_catalog.pg_event_trigger"),
            "
     UNION ALL
     SELECT p.pubname,
            CASE WHEN p.puballtables THEN 'all tables' ELSE (
                SELECT sent.n || CASE WHEN sent.n = 1 THEN ' table' ELSE ' tables' END
                FROM (SELECT (SELECT pg_catalog.count(*) FROM pg_catalog.pg_publication_rel r
                              WHERE r.prpubid = p.oid)",
            $in_its_schemas,
            " AS n) sent) END,
            'publication'
     FROM pg_catalog.pg_publication p
     UNION ALL
     SELECT s.subname, CASE WHEN s.subenabled THEN 'on' ELSE 'off' END, 'subscription'
     FROM pg_catalog.pg_subscription s
     WHERE s.subdbid = (SELECT d.oid FROM pg_catalog.pg_database d
                        WHERE d.datname = pg_catalog.current_database())
     UNION ALL
     SELECT v.srvname, w.fdwname, 'foreign_server'
     FROM pg_catalog.pg_foreign_server v
     JOIN pg_catalog.pg_foreign_data_wrapper w ON w.oid = v.srvfdw"
        )
    };
}

/// `PostgreSQL` 14 publishes tables one by one.
const IN_DATABASE_14: &str = in_database!("");

/// Since 15 a publication may be of whole schemas.
const IN_DATABASE: &str = in_database!(
    " + (SELECT pg_catalog.count(*)
         FROM pg_catalog.pg_publication_namespace pn
         JOIN pg_catalog.pg_class t ON t.relnamespace = pn.pnnspid
         WHERE pn.pnpubid = p.oid AND t.relkind IN ('r', 'p') AND t.relpersistence = 'p'
           AND NOT t.relispartition
           AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_publication_rel r
                           WHERE r.prpubid = p.oid AND r.prrelid = t.oid))"
);

/// One relation's columns, by name, in their order; the kinds whose
/// columns peeking shows. Parameters: schema, name.
const COLUMNS: &str = "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
            pg_catalog.col_description(c.oid, a.attnum)
     FROM pg_catalog.pg_class c
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
     WHERE n.nspname = $1 AND c.relname = $2
       AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
       AND a.attnum > 0 AND NOT a.attisdropped
     ORDER BY a.attnum";

/// The databases this login may connect to, for the scope bar.
const DATABASES: &str = "SELECT d.datname FROM pg_catalog.pg_database d
     WHERE d.datallowconn AND NOT d.datistemplate
       AND pg_catalog.has_database_privilege(d.oid, 'CONNECT')
     ORDER BY d.datname COLLATE \"C\"";

/// Dead rows past this share of a table's rows, in a table this large,
/// earn it a maintenance mark.
const BLOAT_PERCENT: i32 = 20;
const BLOAT_BYTES: i64 = 1 << 30;

/// Views whose stored query holds `$1`: the `_RETURN` rule's query tree
/// as the catalog keeps it, which names each table the view reads (with
/// its columns) and each column the view returns. Searched as text, never
/// printed: printing a view (`pg_get_viewdef`, `pg_get_ruledef`) opens it
/// and what it reads, and fails when another session drops one of them
/// meanwhile; it also costs a deparse per view. `strpos` rather than
/// `LIKE`, so `%` and `_` in what was typed are only themselves.
const VIEWS_MENTIONING: &str = "SELECT n.nspname, c.relname, c.relkind::text
     FROM pg_catalog.pg_rewrite r
     JOIN pg_catalog.pg_class c ON c.oid = r.ev_class
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     WHERE r.rulename = '_RETURN' AND c.relkind IN ('v', 'm')
       AND n.nspname <> 'information_schema' AND n.nspname !~ '^pg_'
       AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
       AND pg_catalog.strpos(pg_catalog.lower(r.ev_action::text), pg_catalog.lower($1)) > 0
     ORDER BY n.nspname COLLATE \"C\", c.relname COLLATE \"C\"
     LIMIT 20";

/// How many times a listing query is tried when the server loses track of
/// an object that another session dropped while the query read it.
const LISTING_TRIES: u32 = 5;

/// The server printed an object (a function's argument types, say) that
/// another session dropped while the statement ran. The next statement
/// sees the catalog after the drop, so it is worth asking again.
fn dropped_while_read(error: &tokio_postgres::Error) -> bool {
    error.code() == Some(&tokio_postgres::error::SqlState::INTERNAL_ERROR)
        && error
            .as_db_error()
            .is_some_and(|db| db.message().starts_with("cache lookup failed"))
}

impl Server {
    /// One of the listing's queries, asked again if a concurrent drop got
    /// in its way.
    async fn listing_query(
        &self,
        sql: &str,
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error> {
        self.retrying(sql, &[]).await
    }

    async fn retrying(
        &self,
        sql: &str,
        params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)],
    ) -> std::result::Result<Vec<Row>, tokio_postgres::Error> {
        let mut tried = 1;
        loop {
            match self.client.query_typed(sql, params).await {
                Err(error) if tried < LISTING_TRIES && dropped_while_read(&error) => tried += 1,
                answer => return answer,
            }
        }
    }

    /// Views and materialized views whose stored queries mention `text`
    /// (ignoring case): a table they read, one of its columns, or a column
    /// they return. At most 20 of them, by schema and
    /// name: for "go to anything" to find a view by what it reads.
    pub async fn views_mentioning(
        &self,
        text: &str,
    ) -> Result<Vec<(Box<str>, Box<str>, ObjectKind)>> {
        let rows = self
            .retrying(VIEWS_MENTIONING, &[(&text, Type::TEXT)])
            .await?;
        rows.iter()
            .map(|row| {
                let kind = if row.try_get::<_, &str>(2)? == "m" {
                    ObjectKind::MaterializedView
                } else {
                    ObjectKind::View
                };
                Ok((
                    row.try_get::<_, &str>(0)?.into(),
                    row.try_get::<_, &str>(1)?.into(),
                    kind,
                ))
            })
            .collect()
    }

    /// Every schema this login may use and the objects in them.
    pub async fn objects(&self) -> Result<Listing> {
        let in_database = if self.version.major < 15 {
            IN_DATABASE_14
        } else {
            IN_DATABASE
        };
        let (schemas, relations, routines, triggers, indexes, types, in_database) = tokio::try_join!(
            self.listing_query(SCHEMAS),
            self.listing_query(RELATIONS),
            self.listing_query(ROUTINES),
            self.listing_query(TRIGGERS),
            self.listing_query(INDEXES),
            self.listing_query(TYPES),
            self.listing_query(in_database),
        )?;
        let schemas = schemas
            .iter()
            .map(|row| {
                Ok(Schema {
                    name: row.try_get::<_, &str>(0)?.into(),
                    owner: row.try_get::<_, &str>(1)?.into(),
                    can_create: row.try_get(2)?,
                    busiest: None,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let schemas = with_busiest(schemas, &relations)?;
        let objects = relations
            .iter()
            .map(|row| relation(&schemas, row))
            .chain(routines.iter().map(|row| routine(&schemas, row)))
            .chain(triggers.iter().map(|row| trigger(&schemas, row)))
            .chain(indexes.iter().map(|row| index(&schemas, row)))
            .chain(types.iter().map(|row| type_(&schemas, row)))
            .filter_map(Result::transpose)
            .collect::<Result<Vec<_>>>()?;
        let in_database = in_database
            .iter()
            .map(|row| {
                // The query's own words for them.
                let kind = ObjectKind::from_key(row.try_get(2)?).unwrap_or(ObjectKind::Extension);
                Ok(DatabaseObject {
                    name: row.try_get::<_, &str>(0)?.into(),
                    kind,
                    detail: Some(row.try_get::<_, &str>(1)?.into()),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Listing::new(schemas, objects).with_database_objects(in_database))
    }

    /// One relation's columns and their types, in order: for peeking at a
    /// view, materialized view or foreign table, which the catalog for
    /// completion leaves out. Empty when there is no such relation.
    pub async fn columns(&self, schema: &str, name: &str) -> Result<Vec<Column>> {
        let rows = self
            .client
            .query_typed(COLUMNS, &[(&schema, Type::TEXT), (&name, Type::TEXT)])
            .await?;
        rows.iter()
            .map(|row| {
                Ok(Column {
                    name: row.try_get::<_, &str>(0)?.into(),
                    type_name: row.try_get::<_, &str>(1)?.into(),
                    comment: row.try_get::<_, Option<&str>>(2)?.map(Into::into),
                })
            })
            .collect()
    }

    /// The databases this login may connect to.
    pub async fn databases(&self) -> Result<Vec<Box<str>>> {
        let rows = self.client.query_typed(DATABASES, &[]).await?;
        rows.iter()
            .map(|row| Ok(row.try_get::<_, &str>(0)?.into()))
            .collect()
    }
}

/// The statement that opens an object from the explorer, shown in the
/// editor before it runs, so nothing happens that the person can't read:
/// a table, view or sequence's rows (read a page at a time), a function's
/// definition. `None` for a kind that opens nothing yet (types,
/// aggregates).
#[must_use]
pub fn open_sql(schema: &str, name: &str, kind: ObjectKind) -> Option<String> {
    if kind.has_rows() || kind == ObjectKind::Sequence {
        return Some(format!(
            "SELECT * FROM {}.{}",
            identifier(schema),
            identifier(name)
        ));
    }
    (kind == ObjectKind::Function).then(|| {
        format!(
            "SELECT pg_catalog.pg_get_functiondef(p.oid) AS definition
FROM pg_catalog.pg_proc p
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE n.nspname = {}
  AND p.proname = {}
  AND p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' = {}",
            literal(schema),
            literal(name.split('(').next().unwrap_or(name)),
            literal(name)
        )
    })
}

/// A table's rows, only `columns` of them: for a login that may read
/// only those.
#[must_use]
pub fn columns_sql(schema: &str, name: &str, columns: &[&str]) -> String {
    let columns: Vec<String> = columns.iter().map(|c| identifier(c)).collect();
    format!(
        "SELECT {} FROM {}.{}",
        columns.join(", "),
        identifier(schema),
        identifier(name)
    )
}

/// How the server is asked which columns `login` may read, in its words.
#[must_use]
pub fn column_privilege_check(login: &str, schema: &str, name: &str) -> String {
    format!("has_column_privilege('{login}', '{schema}.{name}', col, 'SELECT') for each column")
}

/// A name as SQL: always quoted, so case and odd characters survive.
fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Text as an SQL literal. The server's `standard_conforming_strings` has
/// been on by default since 9.1 and is required by 14, so backslashes are
/// plain characters.
fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The schema's index; `None` for a schema not listed (the login lost
/// USAGE between the queries).
fn schema_of(schemas: &[Schema], row: &Row) -> Result<Option<u32>> {
    let name: &str = row.try_get(0)?;
    // The schemas came back in byte order, which is how they compare here.
    Ok(schemas
        .binary_search_by(|s| s.name.as_bytes().cmp(name.as_bytes()))
        .ok()
        .and_then(|at| u32::try_from(at).ok()))
}

/// Each schema with the reads of its busiest table.
fn with_busiest(schemas: Vec<Schema>, relations: &[Row]) -> Result<Vec<Schema>> {
    relations.iter().try_fold(schemas, |mut schemas, row| {
        let reads: Option<i64> = row.try_get(7)?;
        if let Some(reads) = reads.and_then(|n| u64::try_from(n).ok())
            && let Some(at) = schema_of(&schemas, row)?
            && let Some(schema) = usize::try_from(at).ok().and_then(|at| schemas.get_mut(at))
        {
            schema.busiest = schema.busiest.max(Some(reads));
        }
        Ok(schemas)
    })
}

fn plain(schema: u32, name: &str, kind: ObjectKind) -> Object {
    Object {
        schema,
        name: name.into(),
        kind,
        detail: None,
        rows: None,
        bytes: None,
        care: None,
        extension: None,
    }
}

/// The extension a row's object came with, its last column.
fn extension(row: &Row, at: usize) -> Result<Option<Box<str>>> {
    Ok(row.try_get::<_, Option<&str>>(at)?.map(Into::into))
}

fn relation(schemas: &[Schema], row: &Row) -> Result<Option<Object>> {
    let Some(schema) = schema_of(schemas, row)? else {
        return Ok(None);
    };
    let kind = match row.try_get::<_, &str>(2)? {
        "v" => ObjectKind::View,
        "m" => ObjectKind::MaterializedView,
        "f" => ObjectKind::ForeignTable,
        "S" => ObjectKind::Sequence,
        _ => ObjectKind::Table,
    };
    let rows = row
        .try_get::<_, Option<i64>>(3)?
        .and_then(|n| u64::try_from(n).ok());
    let bytes: Option<i64> = row.try_get(4)?;
    let dead: Option<i32> = row.try_get(5)?;
    let frozen: Option<bool> = row.try_get(6)?;
    let care = if frozen == Some(true) {
        Some(Care::Wraparound)
    } else {
        dead.filter(|d| *d > BLOAT_PERCENT && bytes.is_some_and(|b| b > BLOAT_BYTES))
            .and_then(|d| u8::try_from(d).ok())
            .map(|dead_percent| Care::Bloat { dead_percent })
    };
    let sized = kind.has_rows() && kind != ObjectKind::View;
    Ok(Some(Object {
        rows: rows.filter(|_| sized),
        bytes: bytes.and_then(|b| u64::try_from(b).ok()).filter(|_| sized),
        care,
        extension: extension(row, 8)?,
        ..plain(schema, row.try_get(1)?, kind)
    }))
}

fn routine(schemas: &[Schema], row: &Row) -> Result<Option<Object>> {
    let Some(schema) = schema_of(schemas, row)? else {
        return Ok(None);
    };
    let kind = match row.try_get::<_, &str>(2)? {
        "a" => ObjectKind::Aggregate,
        _ => ObjectKind::Function,
    };
    // Dropped since the listing's snapshot: it has no arguments left to
    // name, and nothing to open.
    let Some(name) = row.try_get::<_, Option<&str>>(1)? else {
        return Ok(None);
    };
    let returns: Option<&str> = row.try_get(3)?;
    Ok(Some(Object {
        detail: Some(returns.unwrap_or("procedure").into()),
        extension: extension(row, 4)?,
        ..plain(schema, name, kind)
    }))
}

fn trigger(schemas: &[Schema], row: &Row) -> Result<Option<Object>> {
    let Some(schema) = schema_of(schemas, row)? else {
        return Ok(None);
    };
    let detail = match row.try_get::<_, &str>(3)? {
        "D" => "off".to_owned(),
        _ => runs_on(row.try_get(2)?),
    };
    Ok(Some(Object {
        detail: Some(detail.into()),
        extension: extension(row, 4)?,
        ..plain(schema, row.try_get(1)?, ObjectKind::Trigger)
    }))
}

fn index(schemas: &[Schema], row: &Row) -> Result<Option<Object>> {
    let Some(schema) = schema_of(schemas, row)? else {
        return Ok(None);
    };
    Ok(Some(Object {
        detail: Some(row.try_get::<_, &str>(2)?.into()),
        extension: extension(row, 3)?,
        ..plain(schema, row.try_get(1)?, ObjectKind::Index)
    }))
}

fn type_(schemas: &[Schema], row: &Row) -> Result<Option<Object>> {
    let Some(schema) = schema_of(schemas, row)? else {
        return Ok(None);
    };
    let what = match row.try_get::<_, &str>(2)? {
        "e" => "enum",
        "d" => "domain",
        "r" => "range",
        "b" => "base",
        _ => "composite",
    };
    Ok(Some(Object {
        detail: Some(what.into()),
        extension: extension(row, 3)?,
        ..plain(schema, row.try_get(1)?, ObjectKind::Type)
    }))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::ObjectKind;

    use super::open_sql;

    #[test]
    fn opening_quotes_every_name() {
        assert_eq!(
            open_sql("public", "orders", ObjectKind::Table).as_deref(),
            Some(r#"SELECT * FROM "public"."orders""#)
        );
        assert_eq!(
            open_sql("Sales", r#"we"ird"#, ObjectKind::View).as_deref(),
            Some(r#"SELECT * FROM "Sales"."we""ird""#)
        );
        let function = open_sql("o'brien", "f(text)", ObjectKind::Function).unwrap();
        assert!(function.contains("n.nspname = 'o''brien'"), "{function}");
        assert!(function.contains("= 'f(text)'"), "{function}");
        // The bare name narrows the search first.
        assert!(function.contains("p.proname = 'f'"), "{function}");
        assert_eq!(open_sql("public", "status", ObjectKind::Type), None);
    }
}
