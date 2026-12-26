//! Where each saved lake is, and how the files of a lake or a `DuckDB`
//! database are reached, beside the connection's own settings.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use sequelizer_engine::lake::{LakeCatalog, LakePlace};
use sequelizer_engine::storage::{ObjectStore, SignIn, StoreKeys, StoreOptions};

use crate::{Error, Result};

/// Keeps `place` for `connection`, or that it is no lake.
pub(crate) fn write(db: &Connection, connection: i64, place: Option<&LakePlace>) -> Result<()> {
    let Some(place) = place else {
        db.execute("DELETE FROM lake WHERE connection = ?1", [connection])?;
        return Ok(());
    };
    let schema = match &place.catalog {
        LakeCatalog::Postgres { schema } => schema.as_deref(),
        LakeCatalog::DuckDb { .. } | LakeCatalog::Sqlite { .. } => None,
    };
    db.execute(
        "INSERT OR REPLACE INTO lake (connection, catalog, path, schema) VALUES (?1, ?2, ?3, ?4)",
        params![
            connection,
            place.catalog.key(),
            place.catalog.path(),
            schema
        ],
    )?;
    Ok(())
}

/// Every lake's place, by its connection.
pub(crate) fn all(db: &Connection) -> Result<BTreeMap<i64, LakePlace>> {
    let mut statement = db.prepare("SELECT connection, catalog, path, schema FROM lake")?;
    let rows = statement.query_map([], |row| {
        let text = |at| Ok::<_, rusqlite::Error>(row.get::<_, Option<String>>(at)?.map(Box::from));
        Ok((row.get(0)?, row.get::<_, String>(1)?, text(2)?, text(3)?))
    })?;
    rows.map(|row| {
        let (connection, catalog, path, schema): (i64, _, Option<Box<str>>, _) = row?;
        let path = || path.ok_or_else(|| Error::Unreadable("a lake without its file".into()));
        let catalog = match &*catalog {
            "postgres" => LakeCatalog::Postgres { schema },
            "duckdb" => LakeCatalog::DuckDb { path: path()? },
            "sqlite" => LakeCatalog::Sqlite { path: path()? },
            other => return Err(unreadable("lake catalog", other)),
        };
        Ok((connection, LakePlace { catalog }))
    })
    .collect()
}

/// Keeps how `connection`'s files are reached, or that no key is needed.
pub(crate) fn write_keys(db: &Connection, connection: i64, keys: Option<&StoreKeys>) -> Result<()> {
    let Some(keys) = keys else {
        db.execute("DELETE FROM store_keys WHERE connection = ?1", [connection])?;
        return Ok(());
    };
    let more = &keys.more;
    db.execute(
        "INSERT OR REPLACE INTO store_keys
         (connection, store, way, key_id, region, endpoint, role, external_id, tenant, kms_key,
          project, bucket_in_host, requester_pays, unchecked)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            connection,
            keys.store.key(),
            keys.way.key(),
            keys.id,
            keys.region,
            keys.endpoint,
            more.role,
            more.external_id,
            more.tenant,
            more.kms_key,
            more.project,
            more.bucket_in_host,
            more.requester_pays,
            more.unchecked,
        ],
    )?;
    Ok(())
}

/// How files are reached, by the connection, for those that need a key.
pub(crate) fn all_keys(db: &Connection) -> Result<BTreeMap<i64, StoreKeys>> {
    let mut statement = db.prepare(
        "SELECT connection, store, way, key_id, region, endpoint, role, external_id, tenant,
                kms_key, project, bucket_in_host, requester_pays, unchecked
         FROM store_keys",
    )?;
    let rows = statement.query_map([], |row| {
        let more = StoreOptions {
            role: row.get(6)?,
            external_id: row.get(7)?,
            tenant: row.get(8)?,
            kms_key: row.get(9)?,
            project: row.get(10)?,
            bucket_in_host: row.get(11)?,
            requester_pays: row.get(12)?,
            unchecked: row.get(13)?,
        };
        Ok((
            (
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ),
            (row.get(3)?, row.get(4)?, row.get(5)?),
            more,
        ))
    })?;
    rows.map(|row| {
        let ((connection, store, way), (id, region, endpoint), more) = row?;
        let keys = StoreKeys {
            store: ObjectStore::from_key(&store)
                .ok_or_else(|| unreadable("object store", &store))?,
            way: SignIn::from_key(&way).ok_or_else(|| unreadable("way in to a store", &way))?,
            id,
            region,
            endpoint,
            more,
        };
        Ok((connection, keys))
    })
    .collect()
}

fn unreadable(what: &str, value: &str) -> Error {
    Error::Unreadable(format!("{what} {value:?}").into())
}
