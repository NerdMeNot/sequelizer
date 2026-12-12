//! Verified queries: a question a person ran and kept, with the SQL that
//! answered it right. A question that matches one runs its SQL as kept and
//! says so; each is also a test, written again with it hidden and its rows
//! compared. Kept under the database's key, for every environment.

use std::time::SystemTime;

use rusqlite::params;

use crate::{Result, Scope, Store, seconds, time};

/// One verified query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub id: i64,
    pub name: Box<str>,
    /// The ways it was asked, the first as it was first asked.
    pub phrasings: Vec<Box<str>>,
    pub sql: Box<str>,
    /// Who kept it.
    pub by: Box<str>,
    pub at: SystemTime,
    /// How many answers used it.
    pub uses: u32,
}

impl Store {
    /// Keeps a verified query. Returns its id.
    pub fn keep_verified(
        &self,
        database: Scope<'_>,
        name: &str,
        phrasings: &[&str],
        sql: &str,
        by: &str,
        at: SystemTime,
    ) -> Result<i64> {
        self.db.execute(
            "INSERT INTO verified_query (connection, database, name, phrasings, sql, by_who, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                database.connection,
                database.database,
                name,
                phrasings
                    .iter()
                    .map(|p| p.replace('\n', " "))
                    .collect::<Vec<_>>()
                    .join("\n"),
                sql,
                by,
                seconds(at),
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Every verified query of the database, most used first.
    pub fn verified(&self, database: Scope<'_>) -> Result<Vec<Verified>> {
        let mut statement = self.db.prepare(
            "SELECT id, name, phrasings, sql, by_who, at, uses FROM verified_query
             WHERE connection = ?1 AND database = ?2 ORDER BY uses DESC, id DESC",
        )?;
        let rows = statement.query_map(params![database.connection, database.database], |r| {
            let phrasings: String = r.get(2)?;
            Ok(Verified {
                id: r.get(0)?,
                name: r.get::<_, String>(1)?.into(),
                phrasings: phrasings.lines().map(Into::into).collect(),
                sql: r.get::<_, String>(3)?.into(),
                by: r.get::<_, String>(4)?.into(),
                at: time(r.get(5)?),
                uses: r.get(6)?,
            })
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Counts one more answer that used the query.
    pub fn used_verified(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE verified_query SET uses = uses + 1 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// Forgets a verified query. `false` if it wasn't kept.
    pub fn forget_verified(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .execute("DELETE FROM verified_query WHERE id = ?1", params![id])?
            > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_queries_are_kept_and_counted() {
        let store = Store::open_in_memory().unwrap();
        let database = Scope {
            connection: "database:1",
            database: "",
        };
        let id = store
            .keep_verified(
                database,
                "Category sales",
                &["Sales in clothing this quarter", "How did\nclothing sell?"],
                "SELECT 1",
                "ana",
                SystemTime::UNIX_EPOCH,
            )
            .unwrap();
        store.used_verified(id).unwrap();
        let kept = store.verified(database).unwrap();
        assert_eq!(kept[0].phrasings.len(), 2);
        assert_eq!(kept[0].uses, 1);
        assert!(store.forget_verified(id).unwrap());
        assert_eq!(store.verified(database).unwrap(), Vec::new());
    }
}
