//! What the assistant may do and send on each saved connection: its AI
//! access level, its privacy, and the AI's own login. Every change to
//! access or privacy lands in the audit log in the same transaction.

use std::time::SystemTime;

use rusqlite::{OptionalExtension, params};
use sequelizer_engine::{AiAccess, AiPrivacy, Environment, Personal};

use crate::{Audit, Error, Result, Store, insert_audit, seconds, time};

/// The AI's own login on a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiLogin {
    /// The PostgreSQL role.
    pub role: Box<str>,
    /// The schemas it was granted.
    pub schemas: Box<[Box<str>]>,
    /// When it last passed the checks of a connect; `None` before it has.
    pub checked_at: Option<SystemTime>,
}

/// A connection's AI settings beyond its access level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionAi {
    pub privacy: AiPrivacy,
    pub login: Option<AiLogin>,
}

impl ConnectionAi {
    /// What a connection without settings of its own has.
    #[must_use]
    pub const fn default_for(environment: Environment) -> Self {
        Self {
            privacy: AiPrivacy::default_for(environment),
            login: None,
        }
    }
}

impl Store {
    /// The AI settings of connection `id`, or its environment's defaults.
    pub fn connection_ai(&self, id: i64, environment: Environment) -> Result<ConnectionAi> {
        let row = self
            .db
            .query_row(
                "SELECT query_text, sample_rows, personal, login, login_schemas, login_checked_at
                 FROM connection_ai WHERE connection = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, u16>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<i64>>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((query_text, sample_rows, personal, login, schemas, checked_at)) = row else {
            return Ok(ConnectionAi::default_for(environment));
        };
        Ok(ConnectionAi {
            privacy: AiPrivacy {
                query_text,
                sample_rows,
                personal: Personal::from_key(&personal).ok_or_else(|| {
                    Error::Unreadable(format!("personal columns {personal:?}").into())
                })?,
            },
            login: login.map(|role| AiLogin {
                role: role.into(),
                schemas: schemas
                    .as_deref()
                    .unwrap_or_default()
                    .lines()
                    .map(Box::from)
                    .collect(),
                checked_at: checked_at.map(time),
            }),
        })
    }

    /// Sets connection `id`'s AI access, and records the change.
    pub fn set_ai_access(&mut self, id: i64, access: AiAccess, audit: &Audit<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "UPDATE saved_connection SET ai_access = ?2 WHERE id = ?1",
            params![id, access.key()],
        )?;
        if changed == 0 {
            return Err(Error::Unreadable(
                format!("no saved connection {id}").into(),
            ));
        }
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Sets what the assistant may send about connection `id`, and records
    /// the change. Its AI login, if any, stays.
    pub fn set_ai_privacy(&mut self, id: i64, privacy: AiPrivacy, audit: &Audit<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO connection_ai (connection, query_text, sample_rows, personal)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (connection) DO UPDATE SET
                query_text = excluded.query_text,
                sample_rows = excluded.sample_rows,
                personal = excluded.personal",
            params![
                id,
                privacy.query_text,
                privacy.sample_rows,
                privacy.personal.key()
            ],
        )?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Notes that connection `id` has an AI login, `role`, granted
    /// `schemas`. It is not trusted until a connect checks it.
    pub fn set_ai_login(
        &self,
        id: i64,
        environment: Environment,
        role: &str,
        schemas: &[&str],
    ) -> Result<()> {
        if let Some(schema) = schemas.iter().find(|schema| schema.contains('\n')) {
            return Err(Error::Unreadable(
                format!("a schema name with a line break, {schema:?}").into(),
            ));
        }
        let privacy = AiPrivacy::default_for(environment);
        self.db.execute(
            "INSERT INTO connection_ai
                (connection, query_text, sample_rows, personal, login, login_schemas)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (connection) DO UPDATE SET
                login = excluded.login,
                login_schemas = excluded.login_schemas,
                login_checked_at = NULL",
            params![
                id,
                privacy.query_text,
                privacy.sample_rows,
                privacy.personal.key(),
                role,
                schemas.join("\n"),
            ],
        )?;
        Ok(())
    }

    /// Notes that connection `id`'s AI login passed its checks at `at`.
    /// Returns whether it has one.
    pub fn ai_login_checked(&self, id: i64, at: SystemTime) -> Result<bool> {
        let changed = self.db.execute(
            "UPDATE connection_ai SET login_checked_at = ?2
             WHERE connection = ?1 AND login IS NOT NULL",
            params![id, seconds(at)],
        )?;
        Ok(changed > 0)
    }

    /// Stops using an AI login on connection `id`. The role stays on the
    /// server, and its password in the Keychain is the caller's to remove.
    pub fn forget_ai_login(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE connection_ai SET login = NULL, login_schemas = NULL, login_checked_at = NULL
             WHERE connection = ?1",
            [id],
        )?;
        Ok(())
    }
}
