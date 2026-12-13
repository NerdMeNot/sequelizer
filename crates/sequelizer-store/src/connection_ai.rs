//! What the assistant may do and send on each saved connection: its AI
//! access level, its privacy, and what it may read. Every change lands in
//! the audit log in the same transaction.

use rusqlite::{OptionalExtension, params};
use sequelizer_engine::{AiAccess, AiPrivacy, AiScope, Personal, Protection};

use crate::{Audit, Error, Result, Store, insert_audit};

/// A connection's AI settings beyond its access level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionAi {
    pub privacy: AiPrivacy,
    /// What the AI may read, within what the login can.
    pub scope: AiScope,
}

impl ConnectionAi {
    /// What a connection without settings of its own has.
    #[must_use]
    pub fn default_for(protection: Protection) -> Self {
        Self {
            privacy: AiPrivacy::default_for(protection),
            scope: AiScope::everything(),
        }
    }
}

impl Store {
    /// The AI settings of connection `id`, or its environment kind's defaults.
    pub fn connection_ai(&self, id: i64, protection: Protection) -> Result<ConnectionAi> {
        let row = self
            .db
            .query_row(
                "SELECT query_text, sample_rows, personal, scope
                 FROM connection_ai WHERE connection = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, u16>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((query_text, sample_rows, personal, scope)) = row else {
            return Ok(ConnectionAi::default_for(protection));
        };
        Ok(ConnectionAi {
            privacy: AiPrivacy {
                query_text,
                sample_rows,
                personal: Personal::from_key(&personal).ok_or_else(|| {
                    Error::Unreadable(format!("personal columns {personal:?}").into())
                })?,
            },
            scope: match scope {
                Some(text) => AiScope::parse(&text)
                    .map_err(|error| Error::Unreadable(format!("AI scope: {error}").into()))?,
                None => AiScope::everything(),
            },
        })
    }

    /// Sets what the AI may read on connection `id`, and records the
    /// change. Its privacy, if it has none of its own yet, starts at its
    /// environment's defaults.
    pub fn set_ai_scope(
        &mut self,
        id: i64,
        protection: Protection,
        scope: &AiScope,
        audit: &Audit<'_>,
    ) -> Result<()> {
        let privacy = AiPrivacy::default_for(protection);
        let text = (!scope.is_everything()).then(|| scope.text());
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO connection_ai (connection, query_text, sample_rows, personal, scope)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (connection) DO UPDATE SET scope = excluded.scope",
            params![
                id,
                privacy.query_text,
                privacy.sample_rows,
                privacy.personal.key(),
                text
            ],
        )?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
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
    /// the change.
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
}
