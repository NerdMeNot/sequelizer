//! Databases people work with: a group of saved connections, one per
//! environment and any read replicas. Knowledge, saved SQL and history
//! belong to the group; a login, its safety and AI settings stay with
//! each connection.

use rusqlite::{Transaction, params};

use crate::{Error, Result, Store};

/// A database, as the person named it: "orders".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: i64,
    pub name: Box<str>,
}

/// Which database a connection being saved belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Joining<'a> {
    /// A database of its own, named so.
    New(&'a str),
    /// Another environment (or a replica) of one already saved.
    Group(i64),
}

impl Store {
    /// Every database, by name.
    pub fn groups(&self) -> Result<Vec<Group>> {
        let mut statement = self
            .db
            .prepare("SELECT id, name FROM database_group ORDER BY name COLLATE NOCASE, id")?;
        let rows = statement.query_map([], |row| {
            Ok(Group {
                id: row.get(0)?,
                name: row.get::<_, String>(1)?.into(),
            })
        })?;
        rows.map(|row| row.map_err(Error::from)).collect()
    }

    /// Renames database `id`. A blank name is refused.
    pub fn rename_group(&self, id: i64, name: &str) -> Result<bool> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(false);
        }
        let changed = self.db.execute(
            "UPDATE database_group SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(changed > 0)
    }

    /// Moves saved connection `connection` into `joining`, as a replica
    /// or not, and forgets a database left with nothing in it. Returns the
    /// database it is now in.
    pub fn move_to_group(
        &mut self,
        connection: i64,
        joining: Joining<'_>,
        replica: bool,
    ) -> Result<i64> {
        let tx = self.db.transaction()?;
        let group = place(&tx, joining)?;
        let changed = tx.execute(
            "UPDATE saved_connection SET group_id = ?2, replica = ?3 WHERE id = ?1",
            params![connection, group, replica],
        )?;
        if changed == 0 {
            return Err(Error::Unreadable(
                format!("no saved connection {connection}").into(),
            ));
        }
        forget_empty(&tx)?;
        tx.commit()?;
        Ok(group)
    }
}

/// The database `joining` names, made first when it is new.
pub(crate) fn place(tx: &Transaction<'_>, joining: Joining<'_>) -> Result<i64> {
    match joining {
        Joining::Group(id) => {
            let found: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM database_group WHERE id = ?1)",
                [id],
                |row| row.get(0),
            )?;
            if found {
                Ok(id)
            } else {
                Err(Error::Unreadable(format!("no database {id}").into()))
            }
        }
        Joining::New(name) => {
            let name = name.trim();
            if name.is_empty() {
                return Err(Error::Unreadable("a database without a name".into()));
            }
            tx.execute(
                "INSERT INTO database_group (name, created_at) VALUES (?1, unixepoch())",
                [name],
            )?;
            Ok(tx.last_insert_rowid())
        }
    }
}

/// Forgets databases no saved connection is in any more.
pub(crate) fn forget_empty(tx: &Transaction<'_>) -> Result<()> {
    tx.execute(
        "DELETE FROM database_group WHERE id NOT IN
             (SELECT group_id FROM saved_connection WHERE group_id IS NOT NULL)",
        [],
    )?;
    Ok(())
}
