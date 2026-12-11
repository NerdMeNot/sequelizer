//! The login Admin signs in as on each saved connection, when it isn't the
//! connection's own (a read-only login for Work, a DBA's for Admin). Only
//! the login's name is kept here: its password is in the Keychain.

use rusqlite::{OptionalExtension, params};

use crate::{Result, Store};

impl Store {
    /// The login Admin uses on saved connection `id`, if one was chosen.
    pub fn admin_login(&self, id: i64) -> Result<Option<Box<str>>> {
        Ok(self
            .db
            .query_row(
                "SELECT login FROM connection_admin WHERE connection = ?1",
                [id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(Into::into))
    }

    /// Admin signs in as `login` on connection `id` from now on.
    pub fn set_admin_login(&self, id: i64, login: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO connection_admin (connection, login) VALUES (?1, ?2)
             ON CONFLICT (connection) DO UPDATE SET login = excluded.login",
            params![id, login],
        )?;
        Ok(())
    }

    /// Admin signs in as the connection's own login again.
    pub fn forget_admin_login(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM connection_admin WHERE connection = ?1", [id])?;
        Ok(())
    }

    /// How far this Mac's clock is ahead of UTC now, in seconds, as the
    /// system's time zone says: SQLite reads it for us, so a time of day
    /// can be shown without a time-zone library.
    pub fn local_offset(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT CAST(strftime('%s', 'now', 'localtime') AS INTEGER)
                  - CAST(strftime('%s', 'now') AS INTEGER)",
            [],
            |row| row.get(0),
        )?)
    }
}
