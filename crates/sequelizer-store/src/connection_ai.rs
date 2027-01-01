//! What the assistant may do and send on each saved connection: its AI
//! access level, its privacy, and what it may read. Every change lands in
//! the audit log in the same transaction.

use rusqlite::{Connection, OptionalExtension, params};
use sequelizer_engine::{AiAccess, AiPrivacy, AiScope, AiSwitches, Personal, Protection, Sharing};

use crate::{Audit, Error, Result, Store, insert_audit};

/// The setting that says AI is off in the whole app.
const APP: &str = "ai.off";
/// The setting that says new protected connections start with AI off.
const PROTECTED: &str = "ai.protected.off";
/// The setting that says other AI apps may ask through Sequelizer.
const OUTSIDE: &str = "ai.outside";

/// Sets or forgets the setting `key`.
fn flag(db: &Connection, key: &str, on: bool) -> Result<()> {
    if on {
        db.execute(
            "INSERT INTO setting (key, value) VALUES (?1, 'yes')
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [key],
        )?;
    } else {
        db.execute("DELETE FROM setting WHERE key = ?1", [key])?;
    }
    Ok(())
}

/// Turns AI on or off for connection `id`. Its privacy, if it has none of
/// its own yet, starts at its environment's defaults.
fn switch(db: &Connection, id: i64, protection: Protection, on: bool) -> Result<()> {
    let privacy = AiPrivacy::default_for(protection);
    db.execute(
        "INSERT INTO connection_ai (connection, query_text, sample_rows, personal, off)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (connection) DO UPDATE SET off = excluded.off",
        params![
            id,
            privacy.query_text,
            privacy.sample_rows,
            privacy.personal.key(),
            !on
        ],
    )?;
    Ok(())
}

/// A connection just saved for the first time: off at once where the
/// person has new protected ones start that way.
pub(crate) fn start_new(db: &Connection, id: i64, environment: i64) -> Result<()> {
    let starts_off: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM setting WHERE key = ?1)
            AND EXISTS (SELECT 1 FROM environment WHERE id = ?2 AND protection = ?3)",
        params![PROTECTED, environment, Protection::Protected.key()],
        |row| row.get(0),
    )?;
    if starts_off {
        switch(db, id, Protection::Protected, false)?;
    }
    Ok(())
}

/// A connection's AI settings beyond its access level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionAi {
    pub privacy: AiPrivacy,
    /// What the AI may read, within what the login can.
    pub scope: AiScope,
    /// Its reads run without asking, where its access lets it run them.
    pub unasked: bool,
    /// What other AI apps are shown of it, where they may ask at all.
    pub shared: Sharing,
}

impl ConnectionAi {
    /// What a connection without settings of its own has.
    #[must_use]
    pub fn default_for(protection: Protection) -> Self {
        Self {
            privacy: AiPrivacy::default_for(protection),
            scope: AiScope::everything(),
            unasked: false,
            shared: Sharing::Nothing,
        }
    }
}

impl Store {
    /// The app's AI switch and every connection's.
    pub fn ai_switches(&self) -> Result<AiSwitches> {
        Ok(AiSwitches {
            app: self.setting(APP)?.is_none(),
            off: self
                .db
                .prepare("SELECT connection FROM connection_ai WHERE off <> 0")?
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?,
            protected_start_off: self.setting(PROTECTED)?.is_some(),
            outside: self.setting(OUTSIDE)?.is_some(),
        })
    }

    /// Turns AI on or off in the whole app, and records it. Nothing else
    /// changes: conversations, keys and settings stay.
    pub fn set_ai_in_app(&mut self, on: bool, audit: &Audit<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        flag(&tx, APP, !on)?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Turns AI on or off for connection `id`, and records it.
    pub fn set_ai_on_connection(
        &mut self,
        id: i64,
        protection: Protection,
        on: bool,
        audit: &Audit<'_>,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        switch(&tx, id, protection, on)?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Whether new connections to a protected environment start with AI
    /// off, and records it. Those already saved are left as they are.
    pub fn set_ai_protected_start_off(&mut self, off: bool, audit: &Audit<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        flag(&tx, PROTECTED, off)?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Lets other AI apps ask through Sequelizer, or ends it, and records
    /// it. What each connection shares stays as it was set.
    pub fn set_ai_outside(&mut self, on: bool, audit: &Audit<'_>) -> Result<()> {
        let tx = self.db.transaction()?;
        flag(&tx, OUTSIDE, on)?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// Sets what other AI apps are shown of connection `id`, and records
    /// the change.
    pub fn set_ai_shared(
        &mut self,
        id: i64,
        protection: Protection,
        shared: Sharing,
        audit: &Audit<'_>,
    ) -> Result<()> {
        let privacy = AiPrivacy::default_for(protection);
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO connection_ai (connection, query_text, sample_rows, personal, shared)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (connection) DO UPDATE SET shared = excluded.shared",
            params![
                id,
                privacy.query_text,
                privacy.sample_rows,
                privacy.personal.key(),
                shared.key()
            ],
        )?;
        insert_audit(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }

    /// The AI settings of connection `id`, or its environment kind's defaults.
    pub fn connection_ai(&self, id: i64, protection: Protection) -> Result<ConnectionAi> {
        let row = self
            .db
            .query_row(
                "SELECT query_text, sample_rows, personal, scope, unasked, shared
                 FROM connection_ai WHERE connection = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, bool>(0)?,
                        row.get::<_, u16>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((query_text, sample_rows, personal, scope, unasked, shared)) = row else {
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
            unasked,
            // One this version doesn't know shares nothing.
            shared: shared
                .and_then(|key| Sharing::from_key(&key))
                .unwrap_or_default(),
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

    /// Sets who starts the queries the AI writes on connection `id`: its
    /// access level and whether its reads ask, together, and records the
    /// change.
    pub fn set_ai_running(
        &mut self,
        id: i64,
        protection: Protection,
        (access, unasked): (AiAccess, bool),
        audit: &Audit<'_>,
    ) -> Result<()> {
        let privacy = AiPrivacy::default_for(protection);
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
        tx.execute(
            "INSERT INTO connection_ai (connection, query_text, sample_rows, personal, unasked)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (connection) DO UPDATE SET unasked = excluded.unasked",
            params![
                id,
                privacy.query_text,
                privacy.sample_rows,
                privacy.personal.key(),
                unasked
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
        // Raised again later, it asks first.
        if access == AiAccess::SuggestOnly {
            tx.execute(
                "UPDATE connection_ai SET unasked = 0 WHERE connection = ?1",
                [id],
            )?;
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
