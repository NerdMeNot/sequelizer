//! Where each saved lake is, beside its connection's own settings.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use sequelizer_engine::lake::{LakeCatalog, LakePlace, ObjectStore, StoreKeys};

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
    let keys = place.keys.as_ref();
    db.execute(
        "INSERT OR REPLACE INTO lake
         (connection, catalog, path, schema, store, key_id, region, endpoint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            connection,
            place.catalog.key(),
            place.catalog.path(),
            schema,
            keys.map(|keys| keys.store.key()),
            keys.map(|keys| &*keys.id),
            keys.and_then(|keys| keys.region.as_deref()),
            keys.and_then(|keys| keys.endpoint.as_deref()),
        ],
    )?;
    Ok(())
}

/// Every lake's place, by its connection.
pub(crate) fn all(db: &Connection) -> Result<BTreeMap<i64, LakePlace>> {
    let mut statement = db.prepare(
        "SELECT connection, catalog, path, schema, store, key_id, region, endpoint FROM lake",
    )?;
    let rows = statement.query_map([], |row| {
        let text = |at| Ok::<_, rusqlite::Error>(row.get::<_, Option<String>>(at)?.map(Box::from));
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            [text(2)?, text(3)?, text(4)?, text(5)?, text(6)?, text(7)?],
        ))
    })?;
    rows.map(|row| {
        let (connection, catalog, [own_path, schema, store, id, region, endpoint]) = row?;
        let unreadable =
            |what: &str, value: &str| Error::Unreadable(format!("{what} {value:?}").into());
        let path = |path: Option<Box<str>>| {
            path.ok_or_else(|| Error::Unreadable("a lake without its file".into()))
        };
        let catalog = match &*catalog {
            "postgres" => LakeCatalog::Postgres { schema },
            "duckdb" => LakeCatalog::DuckDb {
                path: path(own_path)?,
            },
            "sqlite" => LakeCatalog::Sqlite {
                path: path(own_path)?,
            },
            other => return Err(unreadable("lake catalog", other)),
        };
        let keys = match store {
            Some(store) => Some(StoreKeys {
                store: ObjectStore::from_key(&store)
                    .ok_or_else(|| unreadable("object store", &store))?,
                id: id.unwrap_or_default(),
                region,
                endpoint,
            }),
            None => None,
        };
        Ok((connection, LakePlace { catalog, keys }))
    })
    .collect()
}
