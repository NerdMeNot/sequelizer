//! The object screens' details for kinds other than tables, read into
//! [`sequelizer_engine::ObjectDetails`]: each kind's catalog queries go out
//! together (one round trip), finding the object by schema and name. A
//! function is found by name and argument types, as the explorer lists it.
//!
//! Nothing is counted or scanned: row counts are the catalog's estimates,
//! sizes the files' sizes, and "similar data" reads `pg_stats`, which
//! shows only columns the login may read.

use sequelizer_engine::{
    Calls, Exposure, FunctionDetails, IndexDetails, MatviewDetails, ObjectDetails, ObjectKind,
    SearchPath, SequenceInfo, Similar, TriggerDetails, TypeDetails, TypeShape, ViewColumn,
    ViewDetails, Volatility,
};
use tokio_postgres::Row;
use tokio_postgres::types::{ToSql, Type};

use crate::table::{read_dependency, read_index, read_trigger, unsigned, used_by};
use crate::{Error, Result, Server};

/// The view or materialized view by schema ($1), name ($2) and kind ($3:
/// `v` or `m`), as `t`.
macro_rules! relation {
    () => {
        "WITH t AS (
            SELECT c.oid, c.relowner, c.relacl, c.reloptions, c.reltuples,
                   c.relispopulated
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind::text = $3)
        "
    };
}

/// Owner, comment, definition, whether it runs as its owner, and
/// for a materialized view its estimate, size and whether it holds rows.
const RELATION: &str = concat!(
    relation!(),
    "SELECT pg_catalog.pg_get_userbyid(t.relowner),
            pg_catalog.obj_description(t.oid, 'pg_class'),
            pg_catalog.pg_get_viewdef(t.oid, true),
            NOT coalesce((SELECT pg_catalog.bool_or(pg_catalog.lower(pg_catalog.split_part(o, '=', 2))
                                                    IN ('true', 'on', '1', 'yes'))
                          FROM pg_catalog.unnest(t.reloptions) o
                          WHERE pg_catalog.split_part(o, '=', 1) = 'security_invoker'), false),
            CASE WHEN t.reltuples < 0 THEN NULL ELSE t.reltuples::int8 END,
            pg_catalog.pg_total_relation_size(t.oid),
            t.relispopulated
     FROM t"
);

/// Its columns, in order.
const VIEW_COLUMNS: &str = concat!(
    relation!(),
    "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
            pg_catalog.col_description(t.oid, a.attnum)
     FROM t JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid
     WHERE a.attnum > 0 AND NOT a.attisdropped
     ORDER BY a.attnum"
);

/// The relations it reads (through its rule), with their sizes.
const READS: &str = concat!(
    relation!(),
    ", read AS (
        SELECT DISTINCT rc.oid, rc.relkind
        FROM t JOIN pg_catalog.pg_rewrite rw ON rw.ev_class = t.oid
        JOIN pg_catalog.pg_depend d
          ON d.classid = 'pg_catalog.pg_rewrite'::regclass AND d.objid = rw.oid
         AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.refobjid <> t.oid
        JOIN pg_catalog.pg_class rc ON rc.oid = d.refobjid)
     SELECT o.identity,
            CASE WHEN read.relkind IN ('r', 'm', 't') THEN pg_catalog.pg_total_relation_size(read.oid)
                 ELSE 0 END
     FROM read
     CROSS JOIN LATERAL pg_catalog.pg_identify_object('pg_catalog.pg_class'::regclass, read.oid, 0) o
     ORDER BY o.identity COLLATE \"C\""
);

/// Roles granted SELECT on it (not its owner) that may not read a table it
/// reads: as its owner, the view shows them that table's rows anyway.
const EXPOSES: &str = concat!(
    relation!(),
    ", readers AS (
        SELECT DISTINCT a.grantee
        FROM t CROSS JOIN LATERAL pg_catalog.aclexplode(t.relacl) a
        WHERE a.privilege_type = 'SELECT' AND a.grantee <> t.relowner),
     read AS (
        SELECT DISTINCT rc.oid
        FROM t JOIN pg_catalog.pg_rewrite rw ON rw.ev_class = t.oid
        JOIN pg_catalog.pg_depend d
          ON d.classid = 'pg_catalog.pg_rewrite'::regclass AND d.objid = rw.oid
         AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.refobjid <> t.oid
        JOIN pg_catalog.pg_class rc ON rc.oid = d.refobjid AND rc.relkind IN ('r', 'p', 'f', 'm'))
     SELECT CASE WHEN r.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(r.grantee) END,
            o.identity
     FROM readers r CROSS JOIN read
     CROSS JOIN LATERAL pg_catalog.pg_identify_object('pg_catalog.pg_class'::regclass, read.oid, 0) o
     WHERE NOT CASE WHEN r.grantee = 0
                    THEN pg_catalog.has_table_privilege('public', read.oid, 'SELECT')
                    ELSE pg_catalog.has_table_privilege(r.grantee, read.oid, 'SELECT') END
     ORDER BY 1, 2"
);

/// A unique index with no predicate and no expression, on a materialized
/// view: what `REFRESH … CONCURRENTLY` needs.
const UNIQUE_INDEX: &str = concat!(
    relation!(),
    "SELECT i.relname
     FROM t JOIN pg_catalog.pg_index x ON x.indrelid = t.oid
     JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
     WHERE x.indisunique AND x.indisvalid AND x.indpred IS NULL AND x.indexprs IS NULL
     ORDER BY x.indnatts, i.relname LIMIT 1"
);

const RELATION_USED_BY: &str = concat!(relation!(), used_by!());

/// The function by schema ($1) and name with argument types ($2).
const FUNCTION: &str = "
    SELECT p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           p.prokind::text, l.lanname, p.provolatile::text, p.prosecdef,
           CASE WHEN p.prokind <> 'p' THEN pg_catalog.pg_get_function_result(p.oid) END,
           pg_catalog.pg_get_userbyid(p.proowner), r.rolsuper,
           pg_catalog.obj_description(p.oid, 'pg_proc'),
           CASE WHEN p.prokind <> 'a' THEN pg_catalog.pg_get_functiondef(p.oid) END,
           pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE'),
           ARRAY(SELECT DISTINCT pg_catalog.pg_get_userbyid(a.grantee)
                 FROM pg_catalog.aclexplode(coalesce(p.proacl,
                                                     pg_catalog.acldefault('f', p.proowner))) a
                 WHERE a.grantee NOT IN (0, p.proowner) AND a.privilege_type = 'EXECUTE'
                 ORDER BY 1)::text[],
           (SELECT pg_catalog.substr(c, 13) FROM pg_catalog.unnest(p.proconfig) c
            WHERE c LIKE 'search\\_path=%' LIMIT 1),
           pg_catalog.current_setting('track_functions'),
           s.calls, s.total_time
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    JOIN pg_catalog.pg_language l ON l.oid = p.prolang
    LEFT JOIN pg_catalog.pg_roles r ON r.oid = p.proowner
    LEFT JOIN pg_catalog.pg_stat_user_functions s ON s.funcid = p.oid
    -- By bare name first, so the arguments are printed only for the
    -- few that share it, never for a function being dropped elsewhere.
    WHERE n.nspname = $1 AND p.proname = pg_catalog.split_part($2, '(', 1)
      AND p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' = $2";

/// The trigger by schema ($1) and `name on table` ($2), its first six
/// columns as a table's triggers are read; then where it is, its comment,
/// and the function it calls where that has a text.
const TRIGGER: &str = "
    SELECT g.tgname, g.tgtype::int4, g.tgenabled::text, g.tgfoid::regproc::text,
           ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(g.tgattr) u(n)
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = u.n),
           pg_catalog.pg_get_triggerdef(g.oid, true),
           c.relname, c.relkind::text, pg_catalog.obj_description(g.oid, 'pg_trigger'),
           CASE WHEN l.lanname NOT IN ('c', 'internal')
                THEN pg_catalog.pg_get_functiondef(p.oid) END
    FROM pg_catalog.pg_trigger g
    JOIN pg_catalog.pg_class c ON c.oid = g.tgrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_proc p ON p.oid = g.tgfoid
    JOIN pg_catalog.pg_language l ON l.oid = p.prolang
    WHERE n.nspname = $1 AND g.tgname || ' on ' || c.relname = $2
      AND NOT g.tgisinternal AND NOT c.relispartition";

/// The index by schema ($1) and name ($2), its first nine columns as a
/// table's indexes are read; then what it is on, and its comment.
const INDEX: &str = "
    SELECT i.relname, pg_catalog.pg_get_indexdef(i.oid), x.indisunique, x.indisprimary,
           EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k
                   WHERE k.conindid = i.oid AND k.conrelid = x.indrelid),
           x.indisvalid OR i.relkind = 'I', pg_catalog.pg_relation_size(i.oid),
           st.idx_scan, NULL::pg_catalog.timestamptz,
           c.relname, c.relkind::text, pg_catalog.obj_description(i.oid, 'pg_class')
    FROM pg_catalog.pg_index x
    JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
    JOIN pg_catalog.pg_class c ON c.oid = x.indrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = i.relnamespace
    LEFT JOIN pg_catalog.pg_stat_all_indexes st ON st.indexrelid = i.oid
    WHERE n.nspname = $1 AND i.relname = $2";

/// Every sequence in the schema ($1), with the column it fills and the
/// limit that column's type sets. `last_value` only where the login may
/// read it, as `pg_sequences` does.
const SEQUENCES: &str = "
    SELECT c.relname, tc.relname || '.' || a.attname, coalesce(d.deptype = 'i', false),
           pg_catalog.format_type(coalesce(a.atttypid, s.seqtypid), NULL),
           CASE WHEN pg_catalog.has_sequence_privilege(c.oid, 'SELECT,USAGE')
                THEN pg_catalog.pg_sequence_last_value(c.oid) END,
           CASE WHEN s.seqincrement > 0
                THEN least(s.seqmax, CASE a.atttypid WHEN 'pg_catalog.int2'::regtype THEN 32767
                                                    WHEN 'pg_catalog.int4'::regtype THEN 2147483647
                                                    ELSE s.seqmax END)
                ELSE greatest(s.seqmin, CASE a.atttypid WHEN 'pg_catalog.int2'::regtype THEN -32768
                                                       WHEN 'pg_catalog.int4'::regtype THEN -2147483648
                                                       ELSE s.seqmin END) END,
           s.seqincrement
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_sequence s ON s.seqrelid = c.oid
    LEFT JOIN pg_catalog.pg_depend d
      ON d.classid = 'pg_catalog.pg_class'::regclass AND d.objid = c.oid
     AND d.refclassid = 'pg_catalog.pg_class'::regclass AND d.deptype IN ('a', 'i')
    LEFT JOIN pg_catalog.pg_class tc ON tc.oid = d.refobjid
    LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
    WHERE n.nspname = $1 AND c.relkind = 'S'
    ORDER BY c.relname COLLATE \"C\"";

/// The type by schema ($1) and name ($2), as `ty`; not an array type, a
/// table's row type, or a range's multirange.
macro_rules! of_type {
    () => {
        "WITH ty AS (
            SELECT t.oid, t.typtype, t.typowner, t.typbasetype, t.typtypmod, t.typnotnull,
                   t.typdefault, t.typrelid, t.typarray
            FROM pg_catalog.pg_type t
            JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
            WHERE n.nspname = $1 AND t.typname = $2
              AND (t.typrelid = 0 OR (SELECT c.relkind FROM pg_catalog.pg_class c
                                      WHERE c.oid = t.typrelid) = 'c'))
        "
    };
}

const TYPE: &str = concat!(
    of_type!(),
    "SELECT pg_catalog.pg_get_userbyid(ty.typowner),
            pg_catalog.obj_description(ty.oid, 'pg_type'),
            ty.typtype::text,
            pg_catalog.format_type(ty.typbasetype, ty.typtypmod),
            ty.typnotnull, ty.typdefault,
            (SELECT pg_catalog.format_type(r.rngsubtype, NULL) FROM pg_catalog.pg_range r
             WHERE r.rngtypid = ty.oid),
            ARRAY(SELECT e.enumlabel::text FROM pg_catalog.pg_enum e WHERE e.enumtypid = ty.oid
                  ORDER BY e.enumsortorder),
            ARRAY(SELECT pg_catalog.pg_get_constraintdef(k.oid) FROM pg_catalog.pg_constraint k
                  WHERE k.contypid = ty.oid AND k.contype = 'c' ORDER BY k.conname),
            ARRAY(SELECT a.attname::text FROM pg_catalog.pg_attribute a
                  WHERE a.attrelid = ty.typrelid AND a.attnum > 0 AND NOT a.attisdropped
                  ORDER BY a.attnum),
            ARRAY(SELECT pg_catalog.format_type(a.atttypid, a.atttypmod)
                  FROM pg_catalog.pg_attribute a
                  WHERE a.attrelid = ty.typrelid AND a.attnum > 0 AND NOT a.attisdropped
                  ORDER BY a.attnum)
     FROM ty"
);

/// What uses the type or its array: columns, views (through their rules),
/// functions, other types.
const TYPE_USED_BY: &str = concat!(
    of_type!(),
    "SELECT CASE WHEN o.type IN ('table column', 'view column', 'materialized view column',
                                 'foreign table column', 'composite type column')
                 THEN 'column' ELSE o.type END,
            o.identity, ''
     FROM ty JOIN pg_catalog.pg_depend d
       ON d.refclassid = 'pg_catalog.pg_type'::regclass
      AND d.refobjid IN (ty.oid, ty.typarray) AND d.deptype = 'n'
     LEFT JOIN pg_catalog.pg_rewrite rw
       ON d.classid = 'pg_catalog.pg_rewrite'::regclass AND rw.oid = d.objid
     CROSS JOIN LATERAL pg_catalog.pg_identify_object(
        CASE WHEN rw.oid IS NULL THEN d.classid ELSE 'pg_catalog.pg_class'::regclass END,
        coalesce(rw.ev_class, d.objid), CASE WHEN rw.oid IS NULL THEN d.objsubid ELSE 0 END) o
     WHERE coalesce(o.schema, '') NOT IN ('pg_catalog', 'information_schema')
     GROUP BY 1, 2
     ORDER BY 1, o.identity COLLATE \"C\""
);

/// For an enum: columns of text in the same schema whose common values
/// are mostly its values, with the common values it lacks.
const SIMILAR: &str = concat!(
    of_type!(),
    ", labels AS (
        SELECT pg_catalog.array_agg(e.enumlabel::text) AS l
        FROM ty JOIN pg_catalog.pg_enum e ON e.enumtypid = ty.oid),
     common AS (
        SELECT st.tablename || '.' || st.attname AS col,
               pg_catalog.format_type(a.atttypid, a.atttypmod) AS type,
               st.most_common_vals::text::text[] AS v
        FROM pg_catalog.pg_stats st
        JOIN pg_catalog.pg_namespace n ON n.nspname = st.schemaname
        JOIN pg_catalog.pg_class c ON c.relnamespace = n.oid AND c.relname = st.tablename
        JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attname = st.attname
        WHERE st.schemaname = $1 AND st.most_common_vals IS NOT NULL
          AND a.atttypid IN ('pg_catalog.text'::regtype, 'pg_catalog.varchar'::regtype,
                             'pg_catalog.bpchar'::regtype))
     SELECT common.col, common.type,
            pg_catalog.cardinality(ARRAY(SELECT pg_catalog.unnest(common.v)
                                         INTERSECT SELECT pg_catalog.unnest(labels.l)))::int4,
            ARRAY(SELECT x FROM (SELECT pg_catalog.unnest(common.v)
                                 EXCEPT SELECT pg_catalog.unnest(labels.l)) e(x)
                  ORDER BY x COLLATE \"C\")
     FROM common, labels
     WHERE labels.l IS NOT NULL
       AND pg_catalog.cardinality(ARRAY(SELECT pg_catalog.unnest(common.v)
                                        INTERSECT SELECT pg_catalog.unnest(labels.l))) * 2
           >= pg_catalog.cardinality(labels.l)
     ORDER BY 3 DESC, common.col COLLATE \"C\"
     LIMIT 5"
);

impl Server {
    /// The details of `schema.name`, a view, materialized view, function,
    /// sequence (the schema's sequences), type, trigger or index, in one round trip.
    /// `None` when there is no such object, or for kinds with no screen.
    pub async fn object(
        &self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>> {
        match kind {
            ObjectKind::View => self.relation(schema, name, "v").await,
            ObjectKind::MaterializedView => self.relation(schema, name, "m").await,
            ObjectKind::Function | ObjectKind::Aggregate => self.function(schema, name).await,
            ObjectKind::Sequence => self.sequences(schema).await,
            ObjectKind::Type => self.of_type(schema, name).await,
            ObjectKind::Trigger => self.trigger(schema, name).await,
            ObjectKind::Index => self.index(schema, name).await,
            _ => Ok(None),
        }
    }

    async fn relation(
        &self,
        schema: &str,
        name: &str,
        kind: &str,
    ) -> Result<Option<ObjectDetails>> {
        let params: [(&(dyn ToSql + Sync), Type); 3] = [
            (&schema, Type::TEXT),
            (&name, Type::TEXT),
            (&kind, Type::TEXT),
        ];
        let (about, columns, reads, exposes, unique, used_by) = tokio::try_join!(
            self.client.query_typed(RELATION, &params),
            self.client.query_typed(VIEW_COLUMNS, &params),
            self.client.query_typed(READS, &params),
            self.client.query_typed(EXPOSES, &params),
            self.client.query_typed(UNIQUE_INDEX, &params),
            self.client.query_typed(RELATION_USED_BY, &params),
        )?;
        let Some(about) = about.first() else {
            return Ok(None);
        };
        // A view dropped since the query's snapshot has no definition.
        let Some(definition) = about.try_get::<_, Option<&str>>(2)? else {
            return Ok(None);
        };
        let owner: &str = about.try_get(0)?;
        let comment: Option<&str> = about.try_get(1)?;
        let used_by = used_by.iter().map(read_dependency).collect::<Result<_>>()?;
        let reads = reads
            .iter()
            .map(|row| {
                let size: i64 = row.try_get(1)?;
                Ok((
                    row.try_get::<_, &str>(0)?.into(),
                    u64::try_from(size).unwrap_or(0),
                ))
            })
            .collect::<Result<Vec<(Box<str>, u64)>>>()?;
        let columns = columns
            .iter()
            .map(|row| {
                Ok(ViewColumn {
                    name: row.try_get::<_, &str>(0)?.into(),
                    type_name: row.try_get::<_, &str>(1)?.into(),
                    comment: row.try_get::<_, Option<&str>>(2)?.map(Into::into),
                })
            })
            .collect::<Result<_>>()?;
        if kind == "m" {
            return Ok(Some(ObjectDetails::Materialized(MatviewDetails {
                owner: owner.into(),
                comment: comment.map(Into::into),
                definition: definition.into(),
                columns,
                rows: unsigned(about.try_get(4)?),
                bytes: unsigned(Some(about.try_get(5)?)).unwrap_or(0),
                populated: about.try_get(6)?,
                unique_index: unique
                    .first()
                    .map(|row| row.try_get::<_, &str>(0).map(Into::into))
                    .transpose()?,
                reads,
                used_by,
            })));
        }
        let runs_as_owner: bool = about.try_get(3)?;
        // Before 15 a view always runs as its owner: there is no choice to show.
        let choice = self.version.major >= 15;
        let exposes = if runs_as_owner {
            exposes
                .iter()
                .map(|row| {
                    Ok(Exposure {
                        role: row.try_get::<_, &str>(0)?.into(),
                        table: row.try_get::<_, &str>(1)?.into(),
                    })
                })
                .collect::<Result<_>>()?
        } else {
            Vec::new()
        };
        Ok(Some(ObjectDetails::View(ViewDetails {
            owner: owner.into(),
            comment: comment.map(Into::into),
            definition: definition.into(),
            columns,
            reads: reads.into_iter().map(|(name, _)| name).collect(),
            used_by,
            runs_as_owner: choice.then_some(runs_as_owner),
            exposes,
        })))
    }

    async fn function(&self, schema: &str, name: &str) -> Result<Option<ObjectDetails>> {
        let rows = self
            .client
            .query_typed(FUNCTION, &[(&schema, Type::TEXT), (&name, Type::TEXT)])
            .await?;
        rows.first().map(read_function).transpose()
    }

    async fn trigger(&self, schema: &str, name: &str) -> Result<Option<ObjectDetails>> {
        let rows = self
            .client
            .query_typed(TRIGGER, &[(&schema, Type::TEXT), (&name, Type::TEXT)])
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        // Dropped since the query's snapshot: it has no statement.
        let Some(trigger) = read_trigger(row)? else {
            return Ok(None);
        };
        Ok(Some(ObjectDetails::Trigger(TriggerDetails {
            trigger,
            on: row.try_get::<_, &str>(6)?.into(),
            on_kind: match row.try_get::<_, &str>(7)? {
                "v" => ObjectKind::View,
                "f" => ObjectKind::ForeignTable,
                _ => ObjectKind::Table,
            },
            comment: row.try_get::<_, Option<&str>>(8)?.map(Into::into),
            runs: row.try_get::<_, Option<&str>>(9)?.map(Into::into),
        })))
    }

    async fn index(&self, schema: &str, name: &str) -> Result<Option<ObjectDetails>> {
        let rows = self
            .client
            .query_typed(INDEX, &[(&schema, Type::TEXT), (&name, Type::TEXT)])
            .await?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        // Dropped since the query's snapshot: it has no statement.
        let Some(index) = read_index(row)? else {
            return Ok(None);
        };
        Ok(Some(ObjectDetails::Index(IndexDetails {
            index,
            on: row.try_get::<_, &str>(9)?.into(),
            on_kind: if row.try_get::<_, &str>(10)? == "m" {
                ObjectKind::MaterializedView
            } else {
                ObjectKind::Table
            },
            comment: row.try_get::<_, Option<&str>>(11)?.map(Into::into),
        })))
    }

    async fn sequences(&self, schema: &str) -> Result<Option<ObjectDetails>> {
        let rows = self
            .client
            .query_typed(SEQUENCES, &[(&schema, Type::TEXT)])
            .await?;
        let sequences = rows
            .iter()
            .map(|row| {
                Ok(SequenceInfo {
                    name: row.try_get::<_, &str>(0)?.into(),
                    column: row.try_get::<_, Option<&str>>(1)?.map(Into::into),
                    identity: row.try_get(2)?,
                    type_name: row.try_get::<_, &str>(3)?.into(),
                    last_value: row.try_get(4)?,
                    limit: row.try_get(5)?,
                    increment: row.try_get(6)?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(ObjectDetails::Sequences(sequences)))
    }

    async fn of_type(&self, schema: &str, name: &str) -> Result<Option<ObjectDetails>> {
        let params: [(&(dyn ToSql + Sync), Type); 2] = [(&schema, Type::TEXT), (&name, Type::TEXT)];
        let (about, used_by, similar) = tokio::try_join!(
            self.client.query_typed(TYPE, &params),
            self.client.query_typed(TYPE_USED_BY, &params),
            self.client.query_typed(SIMILAR, &params),
        )?;
        let Some(about) = about.first() else {
            return Ok(None);
        };
        let similar = similar
            .iter()
            .map(|row| {
                let extra: Vec<&str> = row.try_get(3)?;
                Ok(Similar {
                    column: row.try_get::<_, &str>(0)?.into(),
                    type_name: row.try_get::<_, &str>(1)?.into(),
                    shared: u32::try_from(row.try_get::<_, i32>(2)?).unwrap_or(0),
                    extra: extra.into_iter().map(Into::into).collect(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(ObjectDetails::Type(TypeDetails {
            owner: about.try_get::<_, &str>(0)?.into(),
            comment: about.try_get::<_, Option<&str>>(1)?.map(Into::into),
            shape: read_shape(about)?,
            used_by: used_by.iter().map(read_dependency).collect::<Result<_>>()?,
            similar,
        })))
    }
}

fn read_function(row: &Row) -> Result<ObjectDetails> {
    let kind = match row.try_get::<_, &str>(1)? {
        "p" => "procedure",
        "a" => "aggregate",
        "w" => "window function",
        _ => "function",
    };
    let volatility = match row.try_get::<_, &str>(3)? {
        "i" => Volatility::Immutable,
        "s" => Volatility::Stable,
        _ => Volatility::Volatile,
    };
    let language: &str = row.try_get(2)?;
    let tracking: &str = row.try_get(13)?;
    // `pl` counts functions in procedural languages only.
    let tracked = match tracking {
        "all" => true,
        "pl" => !matches!(language, "sql" | "c" | "internal"),
        _ => false,
    };
    let calls = if tracked {
        Calls::Counted {
            calls: unsigned(row.try_get(14)?).unwrap_or(0),
            total_ms: row.try_get::<_, Option<f64>>(15)?.unwrap_or(0.),
        }
    } else {
        Calls::NotTracked
    };
    let executable_by: Vec<&str> = row.try_get(11)?;
    Ok(ObjectDetails::Function(FunctionDetails {
        signature: row.try_get::<_, &str>(0)?.into(),
        kind: kind.into(),
        language: language.into(),
        volatility,
        security_definer: row.try_get(4)?,
        returns: row.try_get::<_, Option<&str>>(5)?.map(Into::into),
        owner: row.try_get::<_, &str>(6)?.into(),
        owner_superuser: row.try_get::<_, Option<bool>>(7)?.unwrap_or(false),
        comment: row.try_get::<_, Option<&str>>(8)?.map(Into::into),
        source: row.try_get::<_, Option<&str>>(9)?.map(Into::into),
        public_execute: row.try_get(10)?,
        executable_by: Some(executable_by.into_iter().map(Into::into).collect()),
        search_path: row
            .try_get::<_, Option<&str>>(12)?
            .map_or(SearchPath::Callers, |path| SearchPath::Fixed(path.into())),
        calls,
    }))
}

fn read_shape(row: &Row) -> Result<TypeShape> {
    let texts = |at: usize| -> Result<Vec<Box<str>>> {
        let values: Vec<&str> = row.try_get(at)?;
        Ok(values.into_iter().map(Into::into).collect())
    };
    Ok(match row.try_get::<_, &str>(2)? {
        "e" => TypeShape::Enum(texts(7)?),
        "d" => TypeShape::Domain {
            base: row.try_get::<_, &str>(3)?.into(),
            not_null: row.try_get(4)?,
            default: row.try_get::<_, Option<&str>>(5)?.map(Into::into),
            checks: texts(8)?,
        },
        "c" => {
            let names = texts(9)?;
            let types = texts(10)?;
            if names.len() != types.len() {
                return Err(Error::Unexpected(
                    "a type's attributes came back uneven".into(),
                ));
            }
            TypeShape::Composite(names.into_iter().zip(types).collect())
        }
        "r" => TypeShape::Range {
            subtype: row
                .try_get::<_, Option<&str>>(6)?
                .unwrap_or_default()
                .into(),
        },
        _ => TypeShape::Other,
    })
}
