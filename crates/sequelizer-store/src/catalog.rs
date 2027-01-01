//! Saving and loading a database's [`Catalog`], table by table, so the
//! assistant has its context without reading the catalog again on connect.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};
use sequelizer_context::{Catalog, Column, Name, Reference, Table, TableKind};

use crate::{Error, Result, Scope, non_negative};

/// A table's name as stored: qualifier ('' for none), schema, table.
type Key = (String, String, String);

/// The stored form of a name's database part: '' stands for none, which no
/// engine allows as a database name.
fn qualifier(name: &Name) -> &str {
    name.database.as_deref().unwrap_or("")
}

/// A name back from its stored parts.
fn name_of(qualifier: &str, schema: &str, table: &str) -> Name {
    let name = Name::new(schema, table);
    if qualifier.is_empty() {
        name
    } else {
        name.with_database(qualifier)
    }
}

/// What a catalog's `kind` column holds.
const fn kind_kept(kind: TableKind) -> i64 {
    match kind {
        TableKind::Table => 0,
        TableKind::View => 1,
        TableKind::Kept => 2,
    }
}

/// A reference being read, one column pair per row.
struct OpenReference {
    key: Key,
    ordinal: i64,
    target: Name,
    from: Vec<Box<str>>,
    to: Vec<Box<str>>,
}

impl OpenReference {
    /// Splits into the table it belongs to and the finished reference.
    fn finish(self) -> (Key, Reference) {
        let reference = Reference {
            columns: self.from.into_boxed_slice(),
            target: self.target,
            target_columns: self.to.into_boxed_slice(),
        };
        (self.key, reference)
    }
}

pub fn save(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    fingerprint: &str,
    catalog: &Catalog,
    read_at: i64,
) -> Result<()> {
    let (c, d) = (scope.connection, scope.database);
    // Cascades to every table, column and reference of this scope.
    tx.execute(
        "DELETE FROM ctx_meta WHERE connection = ?1 AND database = ?2",
        params![c, d],
    )?;
    tx.execute(
        "INSERT INTO ctx_meta (connection, database, fingerprint, read_at) VALUES (?1, ?2, ?3, ?4)",
        params![c, d, fingerprint, read_at],
    )?;
    let mut table = tx.prepare(
        "INSERT INTO ctx_table (connection, database, qualifier, schema, tbl, comment, row_estimate, uses, kind)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut column = tx.prepare(
        "INSERT INTO ctx_column (connection, database, qualifier, schema, tbl, position, name, type_name, comment)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    let mut reference = tx.prepare(
        "INSERT INTO ctx_reference (connection, database, qualifier, schema, tbl, ordinal, position, col,
                                    target_qualifier, target_schema, target_tbl, target_col)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for t in catalog.readable() {
        let (part, schema, name) = (qualifier(&t.name), &*t.name.schema, &*t.name.table);
        let rows = t
            .row_estimate
            .map(i64::try_from)
            .transpose()
            .map_err(|_| Error::Unreadable(format!("row estimate of {}", t.name).into()))?;
        table.execute(params![
            c,
            d,
            part,
            schema,
            name,
            t.comment.as_deref(),
            rows,
            t.uses,
            kind_kept(t.kind)
        ])?;
        for (position, col) in (0_i64..).zip(t.columns.iter()) {
            column.execute(params![
                c,
                d,
                part,
                schema,
                name,
                position,
                &*col.name,
                &*col.type_name,
                col.comment.as_deref()
            ])?;
        }
        for (ordinal, r) in (0_i64..).zip(t.references.iter()) {
            for (position, (from, to)) in
                (0_i64..).zip(r.columns.iter().zip(r.target_columns.iter()))
            {
                reference.execute(params![
                    c,
                    d,
                    part,
                    schema,
                    name,
                    ordinal,
                    position,
                    &**from,
                    qualifier(&r.target),
                    &*r.target.schema,
                    &*r.target.table,
                    &**to
                ])?;
            }
        }
    }
    Ok(())
}

/// Every column of the scope, by table, in position order.
fn load_columns(db: &Connection, scope: Scope<'_>) -> Result<HashMap<Key, Vec<Column>>> {
    let mut columns: HashMap<Key, Vec<Column>> = HashMap::new();
    let mut statement = db.prepare(
        "SELECT qualifier, schema, tbl, name, type_name, comment FROM ctx_column
         WHERE connection = ?1 AND database = ?2 ORDER BY qualifier, schema, tbl, position",
    )?;
    let rows = statement.query_map(params![scope.connection, scope.database], |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ),
            Column {
                name: r.get::<_, String>(3)?.into_boxed_str(),
                type_name: r.get::<_, String>(4)?.into_boxed_str(),
                comment: r.get::<_, Option<String>>(5)?.map(String::into_boxed_str),
            },
        ))
    })?;
    for row in rows {
        let (key, column) = row?;
        columns.entry(key).or_default().push(column);
    }
    Ok(columns)
}

/// The tables by name alone, to set beside another database's: a large
/// one's columns are most of it.
pub fn load_names(db: &Connection, scope: Scope<'_>) -> Result<Catalog> {
    let mut statement = db.prepare(
        "SELECT qualifier, schema, tbl FROM ctx_table WHERE connection = ?1 AND database = ?2",
    )?;
    let rows = statement.query_map(params![scope.connection, scope.database], |r| {
        let name = name_of(
            &r.get::<_, String>(0)?,
            &r.get::<_, String>(1)?,
            &r.get::<_, String>(2)?,
        );
        Ok(Table::new(name, Vec::new()))
    })?;
    Ok(Catalog::new(rows.collect::<rusqlite::Result<Vec<_>>>()?))
}

pub fn load(db: &Connection, scope: Scope<'_>) -> Result<Catalog> {
    let scope_params = params![scope.connection, scope.database];

    let mut columns = load_columns(db, scope)?;

    // Each reference arrives as one row per column pair, in order.
    let mut references: HashMap<Key, Vec<Reference>> = HashMap::new();
    let mut statement = db.prepare(
        "SELECT qualifier, schema, tbl, ordinal, col, target_qualifier, target_schema, target_tbl, target_col
         FROM ctx_reference
         WHERE connection = ?1 AND database = ?2 ORDER BY qualifier, schema, tbl, ordinal, position",
    )?;
    let rows = statement.query_map(scope_params, |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ),
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            name_of(
                &r.get::<_, String>(5)?,
                &r.get::<_, String>(6)?,
                &r.get::<_, String>(7)?,
            ),
            r.get::<_, String>(8)?,
        ))
    })?;
    // Rows arrive ordered by table, reference and column, so one pass folds
    // each run of rows with the same (table, ordinal) into one reference.
    let mut open: Option<OpenReference> = None;
    for row in rows {
        let (key, ordinal, from, target, to) = row?;
        let same = open
            .as_ref()
            .is_some_and(|o| o.key == key && o.ordinal == ordinal);
        if !same {
            if let Some(done) = open.take() {
                let (key, reference) = done.finish();
                references.entry(key).or_default().push(reference);
            }
            open = Some(OpenReference {
                key,
                ordinal,
                target,
                from: Vec::new(),
                to: Vec::new(),
            });
        }
        if let Some(o) = open.as_mut() {
            o.from.push(from.into_boxed_str());
            o.to.push(to.into_boxed_str());
        }
    }
    if let Some(done) = open {
        let (key, reference) = done.finish();
        references.entry(key).or_default().push(reference);
    }

    let mut statement = db.prepare(
        "SELECT qualifier, schema, tbl, comment, row_estimate, uses, kind FROM ctx_table
         WHERE connection = ?1 AND database = ?2 ORDER BY qualifier, schema, tbl",
    )?;
    let rows = statement.query_map(scope_params, |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ),
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<i64>>(4)?,
            r.get::<_, i64>(5)?,
            r.get::<_, i64>(6)?,
        ))
    })?;
    let tables = rows
        .map(|row| {
            let (key, comment, rows, uses, kind) = row?;
            let table = Table {
                name: name_of(&key.0, &key.1, &key.2),
                comment: comment.map(String::into_boxed_str),
                row_estimate: rows.map(non_negative).transpose()?,
                columns: columns.remove(&key).unwrap_or_default().into_boxed_slice(),
                references: references
                    .remove(&key)
                    .unwrap_or_default()
                    .into_boxed_slice(),
                uses: u32::try_from(uses)
                    .map_err(|_| Error::Unreadable(format!("use count {uses}").into()))?,
                kind: match kind {
                    1 => TableKind::View,
                    2 => TableKind::Kept,
                    _ => TableKind::Table,
                },
            };
            Ok(table)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Catalog::new(tables))
}
