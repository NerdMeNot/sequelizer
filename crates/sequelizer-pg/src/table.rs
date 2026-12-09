//! One table's details for the table view, read into
//! [`sequelizer_engine::TableDetails`]: eight catalog queries that go out
//! together (one round trip), each finding the table by schema and name.
//! Sizes come from the files' sizes, one call each for this one table;
//! nothing is counted or scanned.
//!
//! What a login cannot see stays out rather than failing: `pg_stats` shows
//! only columns it may read, and grants list only what `aclexplode` says.

use std::time::SystemTime;

use sequelizer_engine::{
    About, ColumnDefault, ColumnDetail, Constraint, ConstraintKind, Distinct, Grant, Index,
    IndexKind, Policy, Privileges, Reference, Shape, TableDetails, Trigger, TriggerState,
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
            pg_catalog.array_to_string(c.reloptions, ', ')
     FROM t JOIN pg_catalog.pg_class c ON c.oid = t.oid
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
            CASE WHEN a.attcollation <> ty.typcollation THEN co.collname END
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
                    WHERE x.indrelid = k.conrelid AND x.indkey[0] = k.conkey[1])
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

/// One table's details, and what its DDL needs besides.
#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    pub details: TableDetails,
    pub shapes: Shapes,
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
        let (about, columns, constraints, indexes, references, triggers, policies, grants) = tokio::try_join!(
            self.client.query_typed(ABOUT, &params),
            self.client.query_typed(COLUMNS, &params),
            self.client.query_typed(CONSTRAINTS, &params),
            self.client.query_typed(&indexes, &params),
            self.client.query_typed(REFERENCES, &params),
            self.client.query_typed(TRIGGERS, &params),
            self.client.query_typed(POLICIES, &params),
            self.client.query_typed(GRANTS, &params),
        )?;
        let Some(about) = about.first() else {
            return Ok(None);
        };
        let (about, row_security, mut shapes) = read_about(about)?;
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
                policies: policies.iter().map(read_policy).collect::<Result<_>>()?,
                grants: grants.iter().map(read_grant).collect::<Result<_>>()?,
            },
            shapes,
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
fn unsigned(value: Option<i64>) -> Option<u64> {
    value.and_then(|n| u64::try_from(n).ok())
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

fn read_column(row: &Row) -> Result<(ColumnDetail, Option<Box<str>>)> {
    let expression: Option<&str> = row.try_get(3)?;
    let identity: &str = row.try_get(4)?;
    let generated: &str = row.try_get(5)?;
    let default = match (identity, generated, expression) {
        ("a", _, _) => Some(ColumnDefault::Identity { always: true }),
        ("d", _, _) => Some(ColumnDefault::Identity { always: false }),
        (_, "s", Some(expression)) => Some(ColumnDefault::Generated(expression.into())),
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

fn read_index(row: &Row) -> Result<Option<Index>> {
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

fn read_trigger(row: &Row) -> Result<Option<Trigger>> {
    let Some(statement) = row.try_get::<_, Option<&str>>(5)? else {
        return Ok(None);
    };
    let columns: Vec<&str> = row.try_get(4)?;
    let state = match row.try_get::<_, &str>(2)? {
        "D" => TriggerState::Disabled,
        "R" => TriggerState::Replica,
        "A" => TriggerState::Always,
        _ => TriggerState::Enabled,
    };
    Ok(Some(Trigger {
        name: row.try_get::<_, &str>(0)?.into(),
        when: firing(row.try_get(1)?, &columns).into(),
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
