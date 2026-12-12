//! Values kept for questions: a column's values, read from one environment
//! when a person switched the column on, so a question's words are matched
//! on this Mac ("clothing" is `product_categories.name = 'Clothing'`).
//! Other words for a value are the team's, kept for the whole database,
//! each meaning one value.

use std::time::SystemTime;

use rusqlite::{OptionalExtension, params};
use sequelizer_context::Name;

use crate::{Result, Scope, Store, seconds, time};

/// One column's kept values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptColumn {
    pub table: Name,
    pub column: Box<str>,
    pub values: Vec<Box<str>>,
    /// They are all there is: a filter may only use one of them.
    pub complete: bool,
    /// Who read them, as which login.
    pub by: Box<str>,
    pub built_at: SystemTime,
}

/// Another word for one kept value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueWord {
    pub word: Box<str>,
    pub table: Name,
    pub column: Box<str>,
    pub value: Box<str>,
}

impl Store {
    /// Keeps `column`'s values, read just now, in place of any kept before.
    pub fn keep_values(&self, scope: Scope<'_>, kept: &KeptColumn) -> Result<()> {
        // A value never holds a new line once kept: one per line.
        let vals = kept
            .values
            .iter()
            .map(|v| v.replace(['\n', '\r'], " "))
            .collect::<Vec<_>>()
            .join("\n");
        self.db.execute(
            "INSERT OR REPLACE INTO value_column
                 (connection, database, schema, tbl, col, vals, complete, by_who, built_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                scope.connection,
                scope.database,
                &*kept.table.schema,
                &*kept.table.table,
                &*kept.column,
                vals,
                kept.complete,
                &*kept.by,
                seconds(kept.built_at),
            ],
        )?;
        Ok(())
    }

    /// Every column kept for one environment.
    pub fn kept_values(&self, scope: Scope<'_>) -> Result<Vec<KeptColumn>> {
        let mut statement = self.db.prepare(
            "SELECT schema, tbl, col, vals, complete, by_who, built_at FROM value_column
             WHERE connection = ?1 AND database = ?2 ORDER BY schema, tbl, col",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |r| {
            let vals: String = r.get(3)?;
            Ok(KeptColumn {
                table: Name::new(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?),
                column: r.get::<_, String>(2)?.into(),
                values: vals
                    .lines()
                    .filter(|v| !v.is_empty())
                    .map(Into::into)
                    .collect(),
                complete: r.get(4)?,
                by: r.get::<_, String>(5)?.into(),
                built_at: time(r.get(6)?),
            })
        })?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Stops keeping `column`'s values. `false` if none were kept.
    pub fn forget_values(&self, scope: Scope<'_>, table: &Name, column: &str) -> Result<bool> {
        Ok(self.db.execute(
            "DELETE FROM value_column
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4 AND col = ?5",
            params![
                scope.connection,
                scope.database,
                &*table.schema,
                &*table.table,
                column
            ],
        )? > 0)
    }

    /// Marks `column`'s kept values as all there is, or not.
    pub fn set_complete(
        &self,
        scope: Scope<'_>,
        table: &Name,
        column: &str,
        complete: bool,
    ) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE value_column SET complete = ?6
             WHERE connection = ?1 AND database = ?2 AND schema = ?3 AND tbl = ?4 AND col = ?5",
            params![
                scope.connection,
                scope.database,
                &*table.schema,
                &*table.table,
                column,
                complete
            ],
        )? > 0)
    }

    /// Keeps `word` as another word for a value, under the database's
    /// key. `Ok(Some(other))` when the word already means another value,
    /// which is left as it was: a word means one value.
    pub fn add_value_word(
        &self,
        database: Scope<'_>,
        word: &ValueWord,
    ) -> Result<Option<ValueWord>> {
        let had = self
            .db
            .query_row(
                "SELECT word, schema, tbl, col, value FROM value_word
                 WHERE connection = ?1 AND database = ?2 AND word = ?3",
                params![database.connection, database.database, &*word.word],
                value_word,
            )
            .optional()?;
        if let Some(had) = had {
            let same =
                had.table == word.table && had.column == word.column && had.value == word.value;
            return Ok((!same).then_some(had));
        }
        self.db.execute(
            "INSERT INTO value_word (connection, database, word, schema, tbl, col, value)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                database.connection,
                database.database,
                word.word.trim(),
                &*word.table.schema,
                &*word.table.table,
                &*word.column,
                &*word.value,
            ],
        )?;
        Ok(None)
    }

    /// Every other word kept for the database's values.
    pub fn value_words(&self, database: Scope<'_>) -> Result<Vec<ValueWord>> {
        let mut statement = self.db.prepare(
            "SELECT word, schema, tbl, col, value FROM value_word
             WHERE connection = ?1 AND database = ?2 ORDER BY word",
        )?;
        let rows =
            statement.query_map(params![database.connection, database.database], value_word)?;
        rows.map(|row| row.map_err(Into::into)).collect()
    }

    /// Forgets another word. `false` if it wasn't kept.
    pub fn forget_value_word(&self, database: Scope<'_>, word: &str) -> Result<bool> {
        Ok(self.db.execute(
            "DELETE FROM value_word WHERE connection = ?1 AND database = ?2 AND word = ?3",
            params![database.connection, database.database, word],
        )? > 0)
    }
}

fn value_word(r: &rusqlite::Row<'_>) -> rusqlite::Result<ValueWord> {
    Ok(ValueWord {
        word: r.get::<_, String>(0)?.into(),
        table: Name::new(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
        column: r.get::<_, String>(3)?.into(),
        value: r.get::<_, String>(4)?.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_kept_per_environment_and_words_mean_one_value() {
        let store = Store::open_in_memory().unwrap();
        let staging = Scope {
            connection: "staging",
            database: "orders",
        };
        let production = Scope {
            connection: "production",
            database: "orders",
        };
        let table = Name::new("public", "product_categories");
        let kept = KeptColumn {
            table: table.clone(),
            column: "name".into(),
            values: vec!["Clothing".into(), "Odd\nvalue".into()],
            complete: false,
            by: "ana".into(),
            built_at: SystemTime::UNIX_EPOCH,
        };
        store.keep_values(staging, &kept).unwrap();
        let read = store.kept_values(staging).unwrap();
        assert_eq!(
            read[0].values,
            vec![Box::from("Clothing"), Box::from("Odd value")]
        );
        assert_eq!(store.kept_values(production).unwrap(), Vec::new());
        assert!(store.set_complete(staging, &table, "name", true).unwrap());
        assert!(store.kept_values(staging).unwrap()[0].complete);

        let database = Scope {
            connection: "database:1",
            database: "",
        };
        let word = |word: &str, value: &str| ValueWord {
            word: word.into(),
            table: table.clone(),
            column: "name".into(),
            value: value.into(),
        };
        assert_eq!(
            store
                .add_value_word(database, &word("clothes", "Clothing"))
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .add_value_word(database, &word("Clothes", "Clothing"))
                .unwrap(),
            None
        );
        let clash = store
            .add_value_word(database, &word("CLOTHES", "Shoes"))
            .unwrap();
        assert_eq!(clash.map(|w| w.value), Some("Clothing".into()));
        assert_eq!(store.value_words(database).unwrap().len(), 1);
        assert!(store.forget_values(staging, &table, "name").unwrap());
    }
}
