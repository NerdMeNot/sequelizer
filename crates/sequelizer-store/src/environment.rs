//! The person's environments: their names, pipeline order, kind and
//! colour. A saved connection is in one of them.

use rusqlite::{OptionalExtension, params};
use sequelizer_engine::{AiAccess, AiPrivacy, Hue, Personal, Protection, STARTING_ENVIRONMENTS};

use crate::{Error, Result, Store};

/// One environment, as the person named it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub id: i64,
    pub name: Box<str>,
    pub protection: Protection,
    pub hue: Hue,
}

impl Environment {
    #[must_use]
    pub fn is_protected(&self) -> bool {
        self.protection == Protection::Protected
    }

    /// One of the environments a new store starts with, by name, as it is
    /// before anyone changes it: for a connection that isn't saved.
    #[must_use]
    pub fn starting(name: &str) -> Option<Self> {
        STARTING_ENVIRONMENTS
            .into_iter()
            .zip(1_i64..)
            .find(|((starting, ..), _)| starting.eq_ignore_ascii_case(name))
            .map(|((name, protection, hue), id)| Self {
                id,
                name: name.into(),
                protection,
                hue,
            })
    }
}

/// What the store refuses about an environment.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EnvironmentProblem {
    #[error("an environment needs a name")]
    NoName,
    #[error("an environment named {0:?} already exists")]
    NameTaken(Box<str>),
    #[error("{used} saved connections are in {name}: move them first")]
    InUse { name: Box<str>, used: u32 },
    #[error("there must be at least one environment")]
    Last,
}

impl Store {
    /// Every environment, in pipeline order.
    pub fn environments(&self) -> Result<Vec<Environment>> {
        let mut statement = self
            .db
            .prepare("SELECT id, name, protection, hue FROM environment ORDER BY position, id")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (id, name, protection, hue) = row?;
            read_environment(id, name, &protection, &hue)
        })
        .collect()
    }

    /// How many saved connections are in each environment, by id.
    pub fn environment_use(&self) -> Result<Vec<(i64, u32)>> {
        let mut statement = self.db.prepare(
            "SELECT environment_id, count(*) FROM saved_connection
             WHERE environment_id IS NOT NULL GROUP BY environment_id",
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.map(|row| row.map_err(Error::from)).collect()
    }

    /// Adds an environment just before the first protected one, where a
    /// new step in a pipeline usually goes. Returns its id.
    pub fn add_environment(
        &mut self,
        name: &str,
        protection: Protection,
        hue: Hue,
    ) -> Result<std::result::Result<i64, EnvironmentProblem>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(Err(EnvironmentProblem::NoName));
        }
        let tx = self.db.transaction()?;
        let position: i64 = tx.query_row(
            "SELECT coalesce(
                 (SELECT min(position) FROM environment WHERE protection = 'protected'),
                 (SELECT coalesce(max(position), -1) + 1 FROM environment))",
            [],
            |row| row.get(0),
        )?;
        tx.execute(
            "UPDATE environment SET position = position + 1 WHERE position >= ?1",
            [position],
        )?;
        let added = tx.execute(
            "INSERT INTO environment (name, protection, hue, position) VALUES (?1, ?2, ?3, ?4)",
            params![
                name,
                protection.key(),
                hue.within(protection).key(),
                position
            ],
        );
        if let Err(problem) = taken(added, name)? {
            return Ok(Err(problem));
        }
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(Ok(id))
    }

    /// Renames environment `id`, or changes its kind or colour. A colour
    /// outside the kind's own is replaced by the kind's first. Becoming
    /// protected lowers its connections at once: the AI back to suggest
    /// only, no data values, no personal columns. Leaving protected
    /// changes no connection: each keeps what it had until a person
    /// raises it.
    pub fn change_environment(
        &mut self,
        id: i64,
        name: &str,
        protection: Protection,
        hue: Hue,
    ) -> Result<std::result::Result<(), EnvironmentProblem>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(Err(EnvironmentProblem::NoName));
        }
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "UPDATE environment SET name = ?2, protection = ?3, hue = ?4 WHERE id = ?1",
            params![id, name, protection.key(), hue.within(protection).key()],
        );
        if let Err(problem) = taken(changed, name)? {
            return Ok(Err(problem));
        }
        if protection == Protection::Protected {
            let strict = AiPrivacy::default_for(Protection::Protected);
            tx.execute(
                "UPDATE saved_connection SET ai_access = ?2 WHERE environment_id = ?1",
                params![id, AiAccess::default_for(Protection::Protected).key()],
            )?;
            tx.execute(
                "UPDATE connection_ai SET sample_rows = min(sample_rows, ?2), personal = ?3
                 WHERE connection IN (SELECT id FROM saved_connection WHERE environment_id = ?1)",
                params![id, strict.sample_rows, Personal::Never.key()],
            )?;
        }
        tx.commit()?;
        Ok(Ok(()))
    }

    /// Puts saved connection `connection` in environment `environment`,
    /// and returns what the assistant may now do there. Into a protected
    /// one it drops to that kind's access and privacy at once; out of one
    /// it keeps what it had until a person raises it.
    pub fn move_connection(&mut self, connection: i64, environment: i64) -> Result<AiAccess> {
        let tx = self.db.transaction()?;
        let protection: String = tx.query_row(
            "SELECT protection FROM environment WHERE id = ?1",
            [environment],
            |row| row.get(0),
        )?;
        let moved = tx.execute(
            "UPDATE saved_connection SET environment_id = ?2 WHERE id = ?1",
            params![connection, environment],
        )?;
        if moved == 0 {
            return Err(Error::Unreadable(
                format!("no saved connection {connection}").into(),
            ));
        }
        if Protection::from_key(&protection) == Some(Protection::Protected) {
            let strict = AiPrivacy::default_for(Protection::Protected);
            tx.execute(
                "UPDATE saved_connection SET ai_access = ?2 WHERE id = ?1",
                params![
                    connection,
                    AiAccess::default_for(Protection::Protected).key()
                ],
            )?;
            tx.execute(
                "UPDATE connection_ai SET sample_rows = min(sample_rows, ?2), personal = ?3
                 WHERE connection = ?1",
                params![connection, strict.sample_rows, Personal::Never.key()],
            )?;
        }
        let access: String = tx.query_row(
            "SELECT ai_access FROM saved_connection WHERE id = ?1",
            [connection],
            |row| row.get(0),
        )?;
        tx.commit()?;
        AiAccess::from_key(&access)
            .ok_or_else(|| Error::Unreadable(format!("AI access {access:?}").into()))
    }

    /// Moves environment `id` to `to` in the pipeline (from 0; past the
    /// end means last).
    pub fn move_environment(&mut self, id: i64, to: usize) -> Result<()> {
        let tx = self.db.transaction()?;
        let order: Vec<i64> = tx
            .prepare("SELECT id FROM environment ORDER BY position, id")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let found = order.contains(&id);
        let mut order: Vec<i64> = order.into_iter().filter(|&other| other != id).collect();
        if found {
            order.insert(to.min(order.len()), id);
        }
        order.iter().zip(0_i64..).try_for_each(|(id, position)| {
            tx.execute(
                "UPDATE environment SET position = ?2 WHERE id = ?1",
                params![id, position],
            )
            .map(drop)
        })?;
        tx.commit()?;
        Ok(())
    }

    /// Removes environment `id`. Refused while a saved connection is in
    /// it, and for the last one.
    pub fn remove_environment(
        &self,
        id: i64,
    ) -> Result<std::result::Result<(), EnvironmentProblem>> {
        let (name, used, all): (Option<String>, u32, u32) = self.db.query_row(
            "SELECT (SELECT name FROM environment WHERE id = ?1),
                    (SELECT count(*) FROM saved_connection WHERE environment_id = ?1),
                    (SELECT count(*) FROM environment)",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let Some(name) = name else {
            return Ok(Ok(()));
        };
        if used > 0 {
            return Ok(Err(EnvironmentProblem::InUse {
                name: name.into(),
                used,
            }));
        }
        if all <= 1 {
            return Ok(Err(EnvironmentProblem::Last));
        }
        self.db
            .execute("DELETE FROM environment WHERE id = ?1", [id])?;
        Ok(Ok(()))
    }

    /// Environment `id`, if it exists.
    pub fn environment(&self, id: i64) -> Result<Option<Environment>> {
        let row = self
            .db
            .query_row(
                "SELECT name, protection, hue FROM environment WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        row.map(|(name, protection, hue)| read_environment(id, name, &protection, &hue))
            .transpose()
    }
}

/// An environment read back from its columns.
pub(crate) fn read_environment(
    id: i64,
    name: String,
    protection: &str,
    hue: &str,
) -> Result<Environment> {
    Ok(Environment {
        id,
        name: name.into(),
        protection: Protection::from_key(protection)
            .ok_or_else(|| Error::Unreadable(format!("environment kind {protection:?}").into()))?,
        hue: Hue::from_key(hue)
            .ok_or_else(|| Error::Unreadable(format!("environment colour {hue:?}").into()))?,
    })
}

/// A write that may have hit the unique name, as a problem to show.
fn taken(
    written: rusqlite::Result<usize>,
    name: &str,
) -> Result<std::result::Result<usize, EnvironmentProblem>> {
    match written {
        Ok(rows) => Ok(Ok(rows)),
        Err(error)
            if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
        {
            Ok(Err(EnvironmentProblem::NameTaken(name.into())))
        }
        Err(error) => Err(error.into()),
    }
}
