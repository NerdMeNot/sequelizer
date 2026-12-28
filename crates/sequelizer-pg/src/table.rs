//! One table's details for the table view, read into
//! [`sequelizer_engine::TableDetails`]: twelve catalog queries that go out
//! together (one round trip), each finding the table by schema and name.
//! Sizes come from the files' sizes, one call each for this one table;
//! nothing is counted or scanned.
//!
//! What a login cannot see stays out rather than failing: `pg_stats` shows
//! only columns it may read, and grants list only what `aclexplode` says.

use std::time::SystemTime;

use sequelizer_engine::{
    About, ColumnDefault, ColumnDetail, Constraint, ConstraintKind, Dependency, Distinct, Fires,
    Grant, Index, IndexKind, Maintained, PartOf, Partition, Partitions, Policy, Privileges,
    Reference, Shape, TableDetails, Trigger, TriggerState, Writes,
};
use tokio_postgres::Row;
use tokio_postgres::types::Type;

use crate::{Result, Server};

/// The table by schema ($1) and name ($2): a plain, partitioned or foreign
/// table, as `t.oid`.
macro_rules! table {
    () => {
        "WITH t AS (
            SELECT c.oid, c.relnamespace FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r', 'p', 'f'))
        "
    };
}

/// The header: owner, comment, shape, rows and sizes (a partitioned
/// table's are its partitions' totals), row security, when statistics
/// were reset, and what DDL needs besides.
const ABOUT: &str = concat!(
    table!(),
    "SELECT pg_catalog.pg_get_userbyid(c.relowner),
            pg_catalog.obj_description(c.oid, 'pg_class'),
            c.relkind::text,
            CASE WHEN c.relkind = 'p' THEN (
                SELECT pg_catalog.sum(greatest(pc.reltuples, 0))::int8
                FROM pg_catalog.pg_partition_tree(c.oid) p
                JOIN pg_catalog.pg_class pc ON pc.oid = p.relid WHERE p.isleaf)
              WHEN c.reltuples < 0 THEN NULL ELSE c.reltuples::int8 END,
            sizes.heap, sizes.indexes, sizes.toast,
            c.relrowsecurity,
            (SELECT d.stats_reset FROM pg_catalog.pg_stat_database d
             WHERE d.datname = pg_catalog.current_database()),
            CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END,
            c.relpersistence = 'u',
            pg_catalog.array_to_string(c.reloptions, ', '),
            act.dead, act.live, act.vacuumed, act.autovacuumed, act.analyzed,
            act.autoanalyzed,
            (SELECT sp.spcname::text FROM pg_catalog.pg_tablespace sp
             WHERE sp.oid = c.reltablespace),
            pg_catalog.has_table_privilege(c.oid, 'INSERT'),
            pg_catalog.has_table_privilege(c.oid, 'DELETE'),
            whole.nspname, whole.relname,
            pg_catalog.pg_get_expr(c.relpartbound, c.oid)
     FROM t JOIN pg_catalog.pg_class c ON c.oid = t.oid
     LEFT JOIN LATERAL (
        SELECT pn.nspname, pc.relname
        FROM pg_catalog.pg_inherits i
        JOIN pg_catalog.pg_class pc ON pc.oid = i.inhparent
        JOIN pg_catalog.pg_namespace pn ON pn.oid = pc.relnamespace
        WHERE i.inhrelid = c.oid AND c.relispartition
     ) whole ON true
     -- Activity: a partitioned table's is its partitions' (counts summed,
     -- the latest time each).
     CROSS JOIN LATERAL (
        SELECT pg_catalog.sum(st.n_dead_tup)::int8 AS dead,
               pg_catalog.sum(st.n_live_tup)::int8 AS live,
               pg_catalog.max(st.last_vacuum) AS vacuumed,
               pg_catalog.max(st.last_autovacuum) AS autovacuumed,
               pg_catalog.max(st.last_analyze) AS analyzed,
               pg_catalog.max(st.last_autoanalyze) AS autoanalyzed
        FROM pg_catalog.pg_stat_all_tables st
        WHERE st.relid = c.oid
           OR st.relid IN (SELECT p.relid FROM pg_catalog.pg_partition_tree(c.oid) p)
     ) act
     CROSS JOIN LATERAL (
        SELECT coalesce(pg_catalog.sum(pg_catalog.pg_relation_size(r.oid)), 0)::int8 AS heap,
               coalesce(pg_catalog.sum(pg_catalog.pg_indexes_size(r.oid)), 0)::int8 AS indexes,
               coalesce(pg_catalog.sum(CASE WHEN r.reltoastrelid <> 0
                   THEN pg_catalog.pg_total_relation_size(r.reltoastrelid) END), 0)::int8 AS toast
        FROM pg_catalog.pg_class r
        -- A plain table has no partition tree: it is its own one leaf.
        WHERE r.oid = c.oid
           OR r.oid IN (SELECT p.relid FROM pg_catalog.pg_partition_tree(c.oid) p)
     ) sizes"
);

/// Columns in order, with their defaults and what `pg_stats` says of their
/// values (a partitioned table's statistics are the inherited ones).
const COLUMNS: &str = concat!(
    table!(),
    "SELECT a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod), NOT a.attnotnull,
            pg_catalog.pg_get_expr(d.adbin, d.adrelid), a.attidentity::text,
            a.attgenerated::text, pg_catalog.col_description(a.attrelid, a.attnum),
            s.null_frac, s.n_distinct,
            CASE WHEN a.attcollation <> ty.typcollation THEN co.collname END,
            pg_catalog.has_column_privilege(t.oid, a.attnum, 'SELECT'),
            pg_catalog.has_column_privilege(t.oid, a.attnum, 'UPDATE')
     FROM t
     JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid
     JOIN pg_catalog.pg_type ty ON ty.oid = a.atttypid
     LEFT JOIN pg_catalog.pg_collation co ON co.oid = a.attcollation
     LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
     LEFT JOIN LATERAL (
        SELECT st.null_frac, st.n_distinct FROM pg_catalog.pg_stats st
        JOIN pg_catalog.pg_namespace n ON n.nspname = st.schemaname AND n.oid = t.relnamespace
        WHERE st.tablename = $2 AND st.attname = a.attname
        ORDER BY st.inherited DESC LIMIT 1
     ) s ON true
     WHERE a.attnum > 0 AND NOT a.attisdropped
     ORDER BY a.attnum"
);

/// Constraints, keys first, as the server writes them.
const CONSTRAINTS: &str = concat!(
    table!(),
    "SELECT k.conname, k.contype::text, pg_catalog.pg_get_constraintdef(k.oid, true)
     FROM t JOIN pg_catalog.pg_constraint k ON k.conrelid = t.oid
     ORDER BY pg_catalog.array_position(ARRAY['p', 'u', 'f', 'c', 'x', 'n'], k.contype::text),
              k.conname COLLATE \"C\""
);

/// Indexes with their size and use since statistics were reset. `$LAST`
/// is replaced by when each was last scanned, where the server records it.
const INDEXES: &str = concat!(
    table!(),
    "SELECT ic.relname, pg_catalog.pg_get_indexdef(x.indexrelid), x.indisunique,
            x.indisprimary,
            EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.conindid = x.indexrelid
                    AND k.conrelid = x.indrelid),
            x.indisvalid, pg_catalog.pg_relation_size(x.indexrelid), st.idx_scan, $LAST
     FROM t JOIN pg_catalog.pg_index x ON x.indrelid = t.oid
     JOIN pg_catalog.pg_class ic ON ic.oid = x.indexrelid
     LEFT JOIN pg_catalog.pg_stat_all_indexes st ON st.indexrelid = x.indexrelid
     ORDER BY x.indisprimary DESC, ic.relname COLLATE \"C\""
);

/// Foreign keys both ways: those from this table first (a key from the
/// table to itself is both). Each with its columns in key order, and
/// whether the referencing table has an index led by the key's first
/// column.
const REFERENCES: &str = concat!(
    table!(),
    "SELECT side.outgoing, k.conname,
            CASE WHEN side.outgoing THEN k.confrelid ELSE k.conrelid END::regclass::text,
            ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(
                      CASE WHEN side.outgoing THEN k.conkey ELSE k.confkey END)
                      WITH ORDINALITY u(n, o)
                  JOIN pg_catalog.pg_attribute a ON a.attnum = u.n AND a.attrelid = t.oid
                  ORDER BY u.o),
            ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(
                      CASE WHEN side.outgoing THEN k.confkey ELSE k.conkey END)
                      WITH ORDINALITY u(n, o)
                  JOIN pg_catalog.pg_attribute a ON a.attnum = u.n
                   AND a.attrelid = CASE WHEN side.outgoing THEN k.confrelid
                                         ELSE k.conrelid END
                  ORDER BY u.o),
            EXISTS (SELECT 1 FROM pg_catalog.pg_index x
                    WHERE x.indrelid = k.conrelid AND x.indkey[0] = k.conkey[1]),
            (SELECT n.nspname::text FROM pg_catalog.pg_class c
               JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
              WHERE c.oid = CASE WHEN side.outgoing THEN k.confrelid ELSE k.conrelid END),
            (SELECT c.relname::text FROM pg_catalog.pg_class c
              WHERE c.oid = CASE WHEN side.outgoing THEN k.confrelid ELSE k.conrelid END)
     FROM t JOIN pg_catalog.pg_constraint k
       ON k.contype = 'f' AND (k.conrelid = t.oid OR k.confrelid = t.oid)
     CROSS JOIN (VALUES (true), (false)) side(outgoing)
     WHERE (side.outgoing AND k.conrelid = t.oid) OR (NOT side.outgoing AND k.confrelid = t.oid)
     ORDER BY 1 DESC, 3, 2"
);

/// Triggers a person made (not those behind foreign keys), with how they
/// fire as bits of `tgtype` and the columns an `UPDATE OF` names.
const TRIGGERS: &str = concat!(
    table!(),
    "SELECT g.tgname, g.tgtype::int4, g.tgenabled::text, g.tgfoid::regproc::text,
            ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(g.tgattr) u(n)
                  JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid AND a.attnum = u.n),
            pg_catalog.pg_get_triggerdef(g.oid, true)
     FROM t JOIN pg_catalog.pg_trigger g ON g.tgrelid = t.oid
     WHERE NOT g.tgisinternal
     ORDER BY g.tgname COLLATE \"C\""
);

/// Row-level policies.
const POLICIES: &str = concat!(
    table!(),
    "SELECT p.polname, p.polcmd::text, p.polpermissive,
            ARRAY(SELECT CASE WHEN r = 0 THEN 'public' ELSE pg_catalog.pg_get_userbyid(r) END
                  FROM pg_catalog.unnest(p.polroles) r),
            pg_catalog.pg_get_expr(p.polqual, p.polrelid),
            pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid)
     FROM t JOIN pg_catalog.pg_policy p ON p.polrelid = t.oid
     ORDER BY p.polname COLLATE \"C\""
);

/// Who was granted what on the table directly (the owner's own grant
/// included), and the login roles that hold it through membership: at
/// most 12 of them, the role itself first. Superusers hold every role, so
/// they are left out unless granted to by name.
const GRANTS: &str = concat!(
    table!(),
    "SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC'
                 ELSE pg_catalog.pg_get_userbyid(g.grantee) END,
            pg_catalog.array_agg(DISTINCT g.privilege_type),
            g.grantee = c.relowner,
            CASE WHEN g.grantee = 0 THEN ARRAY[]::text[] ELSE ARRAY(
                SELECT r.rolname::text FROM pg_catalog.pg_roles r
                WHERE r.rolcanlogin AND (r.oid = g.grantee OR (NOT r.rolsuper
                      AND pg_catalog.pg_has_role(r.oid, g.grantee, 'USAGE')))
                ORDER BY r.oid <> g.grantee, r.rolname COLLATE \"C\" LIMIT 12) END
     FROM t JOIN pg_catalog.pg_class c ON c.oid = t.oid
     CROSS JOIN LATERAL pg_catalog.aclexplode(
        coalesce(c.relacl, pg_catalog.acldefault('r', c.relowner))) g
     GROUP BY g.grantee, c.relowner
     ORDER BY g.grantee = c.relowner,
              CASE WHEN g.grantee = 0 THEN 'PUBLIC'
                   ELSE pg_catalog.pg_get_userbyid(g.grantee) END COLLATE \"C\""
);

/// The key Data pages by: the primary key, or else the narrowest valid
/// unique index on plain NOT NULL columns, without a predicate. Each
/// column's name and full type, in key order. No row when there is none.
const KEY: &str = concat!(
    table!(),
    "SELECT ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(x.indkey) WITH ORDINALITY u(n, o)
                  JOIN pg_catalog.pg_attribute a ON a.attrelid = x.indrelid AND a.attnum = u.n
                  ORDER BY u.o),
            ARRAY(SELECT pg_catalog.format_type(a.atttypid, a.atttypmod)
                  FROM pg_catalog.unnest(x.indkey) WITH ORDINALITY u(n, o)
                  JOIN pg_catalog.pg_attribute a ON a.attrelid = x.indrelid AND a.attnum = u.n
                  ORDER BY u.o)
     FROM t JOIN pg_catalog.pg_index x ON x.indrelid = t.oid
     WHERE x.indisunique AND x.indisvalid AND x.indpred IS NULL AND x.indexprs IS NULL
       AND x.indnkeyatts = x.indnatts
       AND NOT EXISTS (
           SELECT 1 FROM pg_catalog.unnest(x.indkey) u(n)
           JOIN pg_catalog.pg_attribute a ON a.attrelid = x.indrelid AND a.attnum = u.n
           WHERE NOT a.attnotnull)
     ORDER BY x.indisprimary DESC, x.indnatts, x.indexrelid
     LIMIT 1"
);

/// What the table's own parts use, outside the system's schemas: column
/// types, the functions its triggers and defaults call, the sequences its
/// defaults draw from, the tables its keys point to. Each with the parts
/// that use it.
const DEPENDS_ON: &str = concat!(
    table!(),
    ", parts AS (
        SELECT 'pg_catalog.pg_class'::regclass AS classid, t.oid AS objid, ''::text AS via
        FROM t
        UNION ALL
        SELECT 'pg_catalog.pg_attrdef'::regclass, ad.oid, 'default of ' || a.attname
        FROM t JOIN pg_catalog.pg_attrdef ad ON ad.adrelid = t.oid
        JOIN pg_catalog.pg_attribute a ON a.attrelid = ad.adrelid AND a.attnum = ad.adnum
        UNION ALL
        SELECT 'pg_catalog.pg_constraint'::regclass, k.oid, 'constraint ' || k.conname
        FROM t JOIN pg_catalog.pg_constraint k ON k.conrelid = t.oid
        UNION ALL
        SELECT 'pg_catalog.pg_trigger'::regclass, g.oid, 'trigger ' || g.tgname
        FROM t JOIN pg_catalog.pg_trigger g ON g.tgrelid = t.oid AND NOT g.tgisinternal
        UNION ALL
        SELECT 'pg_catalog.pg_policy'::regclass, p.oid, 'policy ' || p.polname
        FROM t JOIN pg_catalog.pg_policy p ON p.polrelid = t.oid)
     SELECT o.type, o.identity,
            pg_catalog.string_agg(DISTINCT CASE WHEN parts.via = '' THEN 'column ' || a.attname
                                                ELSE parts.via END, ', ')
     FROM t CROSS JOIN parts
     JOIN pg_catalog.pg_depend d
       ON d.classid = parts.classid AND d.objid = parts.objid AND d.deptype = 'n'
     LEFT JOIN pg_catalog.pg_attribute a
       ON parts.via = '' AND a.attrelid = t.oid AND a.attnum = d.objsubid
     CROSS JOIN LATERAL pg_catalog.pg_identify_object(d.refclassid, d.refobjid, 0) o
     WHERE NOT (d.refclassid = 'pg_catalog.pg_class'::regclass AND d.refobjid = t.oid)
       AND o.type NOT IN ('schema', 'index', 'collation')
       AND coalesce(o.schema, '') NOT IN ('pg_catalog', 'information_schema')
     GROUP BY o.type, o.identity
     ORDER BY o.type, o.identity COLLATE \"C\""
);

/// What uses the relation `t.oid`, outside its own parts: views and
/// materialized views (through their rules), functions with SQL bodies,
/// other relations' defaults, policies and triggers; each with the
/// relation's columns it uses. Foreign keys are left out (a table's
/// Relations tab has them).
macro_rules! used_by {
    () => {
        "SELECT o.type, o.identity,
            coalesce(pg_catalog.string_agg(DISTINCT 'column ' || a.attname, ', '), '')
     FROM t JOIN pg_catalog.pg_depend d
       ON d.refclassid = 'pg_catalog.pg_class'::regclass AND d.refobjid = t.oid
      AND d.deptype = 'n' AND d.classid <> 'pg_catalog.pg_constraint'::regclass
     LEFT JOIN pg_catalog.pg_rewrite rw
       ON d.classid = 'pg_catalog.pg_rewrite'::regclass AND rw.oid = d.objid
     LEFT JOIN pg_catalog.pg_attrdef ad
       ON d.classid = 'pg_catalog.pg_attrdef'::regclass AND ad.oid = d.objid
     LEFT JOIN pg_catalog.pg_policy po
       ON d.classid = 'pg_catalog.pg_policy'::regclass AND po.oid = d.objid
     LEFT JOIN pg_catalog.pg_trigger tg
       ON d.classid = 'pg_catalog.pg_trigger'::regclass AND tg.oid = d.objid
     LEFT JOIN pg_catalog.pg_attribute a
       ON a.attrelid = t.oid AND a.attnum = d.refobjsubid AND d.refobjsubid > 0
     CROSS JOIN LATERAL pg_catalog.pg_identify_object(
        CASE WHEN rw.oid IS NULL THEN d.classid ELSE 'pg_catalog.pg_class'::regclass END,
        coalesce(rw.ev_class, d.objid), 0) o
     -- The table's own parts (its rules, defaults, policies, triggers)
     -- use its columns too: they are the table, not its users.
     WHERE coalesce(rw.ev_class, ad.adrelid, po.polrelid, tg.tgrelid, 0) <> t.oid
       AND coalesce(o.schema, '') NOT IN ('pg_catalog', 'information_schema')
     GROUP BY o.type, o.identity
     ORDER BY o.type, o.identity COLLATE \"C\""
    };
}
pub(crate) use used_by;

/// What uses the table, outside its own parts: views and materialized
/// views (through their rules), functions with SQL bodies, other tables'
/// policies and triggers; each with the table's columns it uses. Foreign keys are on
/// the Relations tab, so they are left out.
const USED_BY: &str = concat!(table!(), used_by!());

/// The table's partitions, those right under it: one split again counts
/// what is under it as its own. One never analyzed has no estimate, which
/// isn't the same as no rows.
const PARTITIONS: &str = concat!(
    table!(),
    "SELECT n.nspname, c.relname, pg_catalog.pg_get_expr(c.relpartbound, c.oid),
            CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END,
            held.rows, held.bytes
     FROM t JOIN pg_catalog.pg_inherits i ON i.inhparent = t.oid
     JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid AND c.relispartition
     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
     CROSS JOIN LATERAL (
        SELECT pg_catalog.sum(CASE WHEN pc.reltuples >= 0 THEN pc.reltuples END)::int8 AS rows,
               pg_catalog.sum(pg_catalog.pg_total_relation_size(pc.oid))::int8 AS bytes
        FROM pg_catalog.pg_partition_tree(c.oid) p
        JOIN pg_catalog.pg_class pc ON pc.oid = p.relid WHERE p.isleaf
     ) held
     ORDER BY c.relname COLLATE \"C\", n.nspname COLLATE \"C\""
);

/// The pieces of DDL only the script needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shapes {
    /// `PARTITION BY RANGE (placed_at)`'s key, for a partitioned table.
    pub partition_key: Option<Box<str>>,
    pub unlogged: bool,
    /// Storage parameters: `fillfactor=90, autovacuum_enabled=false`.
    pub options: Option<Box<str>>,
    /// Each column's collation, where it differs from its type's.
    pub collations: Vec<Option<Box<str>>>,
}

/// One table's details, what its DDL needs besides, and the key its rows
/// are paged by, if it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub details: TableDetails,
    pub shapes: Shapes,
    pub key: Option<crate::keyset::RowKey>,
}

impl Server {
    /// The table `schema.name`'s details, in one round trip. `None` when
    /// there is no such table (it was dropped, or the login can't see it).
    pub async fn table(&self, schema: &str, name: &str) -> Result<Option<Table>> {
        let indexes = INDEXES.replace(
            "$LAST",
            if self.version.major >= 16 {
                "st.last_idx_scan"
            } else {
                "NULL::timestamptz"
            },
        );
        let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
            [(&schema, Type::TEXT), (&name, Type::TEXT)];
        let (
            (about, columns, constraints, indexes, references, triggers),
            (policies, grants, key, depends_on, used_by, parts),
        ) = tokio::try_join!(
            async {
                tokio::try_join!(
                    self.client.query_typed(ABOUT, &params),
                    self.client.query_typed(COLUMNS, &params),
                    self.client.query_typed(CONSTRAINTS, &params),
                    self.client.query_typed(&indexes, &params),
                    self.client.query_typed(REFERENCES, &params),
                    self.client.query_typed(TRIGGERS, &params),
                )
            },
            async {
                tokio::try_join!(
                    self.client.query_typed(POLICIES, &params),
                    self.client.query_typed(GRANTS, &params),
                    self.client.query_typed(KEY, &params),
                    self.client.query_typed(DEPENDS_ON, &params),
                    self.client.query_typed(USED_BY, &params),
                    self.client.query_typed(PARTITIONS, &params),
                )
            },
        )?;
        let Some(about) = about.first() else {
            return Ok(None);
        };
        let writes = Writes {
            insert: about.try_get(19)?,
            delete: about.try_get(20)?,
        };
        let part_of = read_part_of(about)?;
        let (about, row_security, mut shapes) = read_about(about)?;
        let parts = present(parts.iter().map(read_partition))?;
        let partitions = shapes.partition_key.as_ref().map(|by| Partitions {
            // The script keeps its own.
            by: by.clone(),
            parts,
        });
        let (columns, collations): (Vec<_>, Vec<_>) = columns
            .iter()
            .map(read_column)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        shapes.collations = collations;
        let references = references
            .iter()
            .map(|row| Ok((row.try_get::<_, bool>(0)?, read_reference(row)?)))
            .collect::<Result<Vec<_>>>()?;
        let (points_to, pointed_from): (Vec<_>, Vec<_>) =
            references.into_iter().partition(|(outgoing, _)| *outgoing);
        Ok(Some(Table {
            details: TableDetails {
                about,
                columns,
                constraints: present(constraints.iter().map(read_constraint))?,
                indexes: present(indexes.iter().map(read_index))?,
                points_to: points_to.into_iter().map(|(_, r)| r).collect(),
                pointed_from: pointed_from.into_iter().map(|(_, r)| r).collect(),
                triggers: present(triggers.iter().map(read_trigger))?,
                row_security,
                writes,
                policies: policies.iter().map(read_policy).collect::<Result<_>>()?,
                grants: grants.iter().map(read_grant).collect::<Result<_>>()?,
                depends_on: depends_on
                    .iter()
                    .map(read_dependency)
                    .collect::<Result<_>>()?,
                used_by: used_by.iter().map(read_dependency).collect::<Result<_>>()?,
                partitions,
                part_of,
            },
            shapes,
            key: key.first().map(read_key).transpose()?,
        }))
    }
}

/// The rows still there: one dropped since the query's snapshot reads as
/// `None` (the catalog's lookups see the drop, and its definition is null).
fn present<T>(rows: impl Iterator<Item = Result<Option<T>>>) -> Result<Vec<T>> {
    rows.filter_map(Result::transpose).collect()
}

/// A count or size from the catalog: never negative, so a negative one is
/// read as nothing.
pub(crate) fn unsigned(value: Option<i64>) -> Option<u64> {
    value.and_then(|n| u64::try_from(n).ok())
}

/// The later of a person's run and the daemon's.
fn latest(by_hand: Option<SystemTime>, automatic: Option<SystemTime>) -> Option<Maintained> {
    match (by_hand, automatic) {
        (Some(hand), Some(auto)) if auto > hand => Some(Maintained {
            at: auto,
            automatic: true,
        }),
        (Some(at), _) => Some(Maintained {
            at,
            automatic: false,
        }),
        (None, Some(at)) => Some(Maintained {
            at,
            automatic: true,
        }),
        (None, None) => None,
    }
}

pub(crate) fn read_dependency(row: &Row) -> Result<Dependency> {
    Ok(Dependency {
        kind: row.try_get::<_, &str>(0)?.into(),
        name: row.try_get::<_, &str>(1)?.into(),
        via: row
            .try_get::<_, Option<&str>>(2)?
            .unwrap_or_default()
            .into(),
    })
}

fn read_key(row: &Row) -> Result<crate::keyset::RowKey> {
    let names: Vec<&str> = row.try_get(0)?;
    let types: Vec<&str> = row.try_get(1)?;
    Ok(crate::keyset::RowKey {
        columns: names
            .into_iter()
            .zip(types)
            .map(|(name, type_name)| crate::keyset::KeyColumn {
                name: name.into(),
                type_name: type_name.into(),
            })
            .collect(),
    })
}

fn read_about(row: &Row) -> Result<(About, bool, Shapes)> {
    let shape = match row.try_get::<_, &str>(2)? {
        "p" => Shape::Partitioned,
        "f" => Shape::Foreign,
        _ => Shape::Plain,
    };
    let about = About {
        owner: row.try_get::<_, &str>(0)?.into(),
        comment: row.try_get::<_, Option<&str>>(1)?.map(Into::into),
        shape,
        rows: unsigned(row.try_get(3)?),
        heap_bytes: unsigned(row.try_get(4)?).unwrap_or(0),
        index_bytes: unsigned(row.try_get(5)?).unwrap_or(0),
        toast_bytes: unsigned(row.try_get(6)?).unwrap_or(0),
        stats_since: row.try_get::<_, Option<SystemTime>>(8)?,
        dead_rows: unsigned(row.try_get(12)?),
        live_rows: unsigned(row.try_get(13)?),
        vacuumed: latest(row.try_get(14)?, row.try_get(15)?),
        analyzed: latest(row.try_get(16)?, row.try_get(17)?),
        tablespace: row.try_get::<_, Option<&str>>(18)?.map(Into::into),
    };
    let shapes = Shapes {
        partition_key: row.try_get::<_, Option<&str>>(9)?.map(Into::into),
        unlogged: row.try_get(10)?,
        options: row
            .try_get::<_, Option<&str>>(11)?
            .filter(|o| !o.is_empty())
            .map(Into::into),
        collations: Vec::new(),
    };
    Ok((about, row.try_get(7)?, shapes))
}

/// `FOR VALUES FROM (…) TO (…)` as `FROM (…) TO (…)`: every one but the
/// default starts with the same words.
fn bounds(said: &str) -> &str {
    said.strip_prefix("FOR VALUES ").unwrap_or(said)
}

fn read_part_of(row: &Row) -> Result<Option<PartOf>> {
    let (Some(schema), Some(name), Some(holds)) = (
        row.try_get::<_, Option<&str>>(21)?,
        row.try_get::<_, Option<&str>>(22)?,
        row.try_get::<_, Option<&str>>(23)?,
    ) else {
        return Ok(None);
    };
    Ok(Some(PartOf {
        schema: schema.into(),
        name: name.into(),
        holds: bounds(holds).into(),
    }))
}

/// `None` for one dropped since the list was read.
fn read_partition(row: &Row) -> Result<Option<Partition>> {
    let Some(holds) = row.try_get::<_, Option<&str>>(2)? else {
        return Ok(None);
    };
    Ok(Some(Partition {
        schema: Some(row.try_get::<_, &str>(0)?.into()),
        name: row.try_get::<_, &str>(1)?.into(),
        holds: bounds(holds).into(),
        by: row.try_get::<_, Option<&str>>(3)?.map(Into::into),
        rows: unsigned(row.try_get(4)?),
        bytes: unsigned(row.try_get(5)?).unwrap_or(0),
    }))
}

fn read_column(row: &Row) -> Result<(ColumnDetail, Option<Box<str>>)> {
    let expression: Option<&str> = row.try_get(3)?;
    let identity: &str = row.try_get(4)?;
    let generated: &str = row.try_get(5)?;
    let default = match (identity, generated, expression) {
        ("a", _, _) => Some(ColumnDefault::Identity { always: true }),
        ("d", _, _) => Some(ColumnDefault::Identity { always: false }),
        (_, kept @ ("s" | "v"), Some(expression)) => Some(ColumnDefault::Generated {
            expression: expression.into(),
            stored: kept == "s",
        }),
        (_, _, Some(expression)) => Some(ColumnDefault::Expression(expression.into())),
        _ => None,
    };
    let distinct = row.try_get::<_, Option<f32>>(8)?.map(|n| {
        if n < 0. {
            Distinct::Share(-n)
        } else {
            Distinct::Count(f64::from(n))
        }
    });
    Ok((
        ColumnDetail {
            name: row.try_get::<_, &str>(0)?.into(),
            type_name: row.try_get::<_, &str>(1)?.into(),
            nullable: row.try_get(2)?,
            default,
            comment: row.try_get::<_, Option<&str>>(6)?.map(Into::into),
            null_fraction: row.try_get(7)?,
            distinct,
            readable: row.try_get(10)?,
            updatable: row.try_get(11)?,
        },
        row.try_get::<_, Option<&str>>(9)?.map(Into::into),
    ))
}

fn read_constraint(row: &Row) -> Result<Option<Constraint>> {
    let Some(definition) = row.try_get::<_, Option<&str>>(2)? else {
        return Ok(None);
    };
    let kind = match row.try_get::<_, &str>(1)? {
        "p" => ConstraintKind::PrimaryKey,
        "u" => ConstraintKind::Unique,
        "f" => ConstraintKind::ForeignKey,
        "x" => ConstraintKind::Exclusion,
        "n" => ConstraintKind::NotNull,
        _ => ConstraintKind::Check,
    };
    Ok(Some(Constraint {
        name: row.try_get::<_, &str>(0)?.into(),
        kind,
        definition: definition.into(),
    }))
}

pub(crate) fn read_index(row: &Row) -> Result<Option<Index>> {
    let Some(statement) = row.try_get::<_, Option<&str>>(1)? else {
        return Ok(None);
    };
    Ok(Some(Index {
        name: row.try_get::<_, &str>(0)?.into(),
        definition: short_index(statement).into(),
        statement: statement.into(),
        kind: match (row.try_get(3)?, row.try_get(2)?) {
            (true, _) => IndexKind::Primary,
            (false, true) => IndexKind::Unique,
            (false, false) => IndexKind::Plain,
        },
        constraint: row.try_get(4)?,
        valid: row.try_get(5)?,
        bytes: unsigned(row.try_get(6)?).unwrap_or(0),
        scans: unsigned(row.try_get(7)?),
        last_used: row.try_get(8)?,
    }))
}

/// `CREATE UNIQUE INDEX x ON s.t USING btree (id)` as `btree (id)`: the
/// method, key and any predicate, which is what tells indexes apart.
fn short_index(statement: &str) -> &str {
    statement
        .split_once(" USING ")
        .map_or(statement, |(_, rest)| rest)
}

fn read_reference(row: &Row) -> Result<Reference> {
    let names = |at| -> Result<Vec<Box<str>>> {
        Ok(row
            .try_get::<_, Vec<&str>>(at)?
            .into_iter()
            .map(Into::into)
            .collect())
    };
    Ok(Reference {
        constraint: row.try_get::<_, &str>(1)?.into(),
        table: row.try_get::<_, &str>(2)?.into(),
        columns: names(3)?,
        other_columns: names(4)?,
        indexed: row.try_get(5)?,
        other_schema: row.try_get::<_, &str>(6)?.into(),
        other_name: row.try_get::<_, &str>(7)?.into(),
    })
}

/// `tgtype`'s bits, from the server's `pg_trigger.h`.
const ROW: i32 = 1;
const BEFORE: i32 = 1 << 1;
const INSERT: i32 = 1 << 2;
const DELETE: i32 = 1 << 3;
const UPDATE: i32 = 1 << 4;
const TRUNCATE: i32 = 1 << 5;
const INSTEAD: i32 = 1 << 6;

/// How a trigger fires, the way the Triggers tab says it:
/// `BEFORE UPDATE OF status, each row`.
fn firing(bits: i32, columns: &[&str]) -> String {
    let timing = if bits & INSTEAD != 0 {
        "INSTEAD OF"
    } else if bits & BEFORE != 0 {
        "BEFORE"
    } else {
        "AFTER"
    };
    let update = if columns.is_empty() {
        "UPDATE".to_owned()
    } else {
        format!("UPDATE OF {}", columns.join(", "))
    };
    let events: Vec<&str> = [
        (INSERT, "INSERT"),
        (UPDATE, update.as_str()),
        (DELETE, "DELETE"),
        (TRUNCATE, "TRUNCATE"),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, name)| name)
    .collect();
    let each = if bits & ROW != 0 {
        "each row"
    } else {
        "each statement"
    };
    format!("{timing} {}, {each}", events.join(" OR "))
}

/// The changes a trigger runs on, briefly: `insert, update`.
pub(crate) fn runs_on(bits: i32) -> String {
    let events: Vec<&str> = [
        (INSERT, "insert"),
        (UPDATE, "update"),
        (DELETE, "delete"),
        (TRUNCATE, "truncate"),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, name)| name)
    .collect();
    events.join(", ")
}

pub(crate) fn read_trigger(row: &Row) -> Result<Option<Trigger>> {
    let Some(statement) = row.try_get::<_, Option<&str>>(5)? else {
        return Ok(None);
    };
    let columns: Vec<&str> = row.try_get(4)?;
    let bits: i32 = row.try_get(1)?;
    let state = match row.try_get::<_, &str>(2)? {
        "D" => TriggerState::Disabled,
        "R" => TriggerState::Replica,
        "A" => TriggerState::Always,
        _ => TriggerState::Enabled,
    };
    Ok(Some(Trigger {
        name: row.try_get::<_, &str>(0)?.into(),
        when: firing(bits, &columns).into(),
        fires: Fires {
            insert: bits & INSERT != 0,
            update: (bits & UPDATE != 0).then(|| columns.iter().map(|&c| c.into()).collect()),
            delete: bits & DELETE != 0,
        },
        calls: format!("{}()", row.try_get::<_, &str>(3)?).into(),
        state,
        statement: statement.into(),
    }))
}

fn read_policy(row: &Row) -> Result<Policy> {
    let command = match row.try_get::<_, &str>(1)? {
        "r" => "SELECT",
        "a" => "INSERT",
        "w" => "UPDATE",
        "d" => "DELETE",
        _ => "ALL",
    };
    Ok(Policy {
        name: row.try_get::<_, &str>(0)?.into(),
        command: command.into(),
        permissive: row.try_get(2)?,
        roles: row
            .try_get::<_, Vec<&str>>(3)?
            .into_iter()
            .map(Into::into)
            .collect(),
        using: row.try_get::<_, Option<&str>>(4)?.map(Into::into),
        check: row.try_get::<_, Option<&str>>(5)?.map(Into::into),
    })
}

fn read_grant(row: &Row) -> Result<Grant> {
    let privileges = row
        .try_get::<_, Vec<&str>>(1)?
        .into_iter()
        .filter_map(Privileges::named)
        .fold(Privileges::default(), Privileges::with);
    Ok(Grant {
        role: row.try_get::<_, &str>(0)?.into(),
        privileges,
        owner: row.try_get(2)?,
        logins: row
            .try_get::<_, Vec<&str>>(3)?
            .into_iter()
            .map(Into::into)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::{BEFORE, INSERT, INSTEAD, ROW, TRUNCATE, UPDATE, firing, short_index};

    #[test]
    fn a_trigger_says_when_it_fires() {
        assert_eq!(
            firing(BEFORE | UPDATE | ROW, &[]),
            "BEFORE UPDATE, each row"
        );
        assert_eq!(
            firing(UPDATE, &["status"]),
            "AFTER UPDATE OF status, each statement"
        );
        assert_eq!(
            firing(INSERT | UPDATE | ROW, &["a", "b"]),
            "AFTER INSERT OR UPDATE OF a, b, each row"
        );
        assert_eq!(
            firing(INSTEAD | INSERT | ROW, &[]),
            "INSTEAD OF INSERT, each row"
        );
        assert_eq!(firing(TRUNCATE, &[]), "AFTER TRUNCATE, each statement");
    }

    #[test]
    fn an_index_is_named_by_method_and_key() {
        assert_eq!(
            short_index("CREATE UNIQUE INDEX orders_pkey ON public.orders USING btree (id)"),
            "btree (id)"
        );
        assert_eq!(
            short_index(
                "CREATE INDEX open ON public.orders USING btree (placed_at) WHERE (status = 'open'::text)"
            ),
            "btree (placed_at) WHERE (status = 'open'::text)"
        );
        assert_eq!(short_index("odd"), "odd");
    }
}
