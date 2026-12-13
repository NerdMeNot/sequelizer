//! What the assistant may do and send on each saved connection: its AI
//! access level and its privacy. Every change to
//! access or privacy lands in the audit log in the same transaction.

use rusqlite::{OptionalExtension, params};
use sequelizer_engine::{AiAccess, AiPrivacy, Personal, Protection};

use crate::{Audit, Error, Result, Store, insert_audit};

/// A connection's AI settings beyond its access level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionAi {
    pub privacy: AiPrivacy,
}

impl ConnectionAi {
    /// What a connection without settings of its own has.
    #[must_use]
    pub const fn default_for(protection: Protection) -> Self {
        Self {
            privacy: AiPrivacy::default_for(protection),
        }
    }
}

impl Store {
    /// The AI settings of connection `id`, or its environment kind's defaults.
    pub fn connection_ai(&self, id: i64, protection: Protection) -> Result<ConnectionAi> {
        let row = self
            .db
            .query_row(
                "SELECT query_text, sample_rows, personal
                 FROM connection_ai WHERE connection = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, u16>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((query_text, sample_rows, personal)) = row else {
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
