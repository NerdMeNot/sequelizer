//! The tables of a database that is somewhere else, made empty in memory,
//! to say which of them a result's columns come from: a server that speaks
//! `SQLite` doesn't.

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OptionalExtension as _};
use sequelizer_context::Name;
use sequelizer_engine::result::Origin;

use crate::judge::{Made, make};
use crate::rows::Found;
use crate::{MAIN, Result};

#[derive(Debug)]
pub struct Empty(Connection);

impl Empty {
    /// With no tables yet.
    pub fn new() -> Result<Self> {
        let connection = Connection::open_in_memory()?;
        connection.execute_batch(
            "CREATE TEMP TABLE sequelizer_place (name TEXT PRIMARY KEY COLLATE NOCASE, id INTEGER)",
        )?;
        Ok(Self(connection))
    }

    /// Has the tables and views in `made` instead of those it had, each
    /// with its row in the database's own list.
    pub fn fill(&self, made: &[(u32, Made<'_>)]) -> Result<()> {
        // How SQLite empties a database: https://sqlite.org/c3ref/c_dbconfig_defensive.html
        self.0
            .set_db_config(DbConfig::SQLITE_DBCONFIG_RESET_DATABASE, true)?;
        let emptied = self.0.execute_batch("VACUUM");
        self.0
            .set_db_config(DbConfig::SQLITE_DBCONFIG_RESET_DATABASE, false)?;
        emptied?;
        let made_here: Vec<Made<'_>> = made.iter().map(|(_, one)| *one).collect();
        make(&self.0, &made_here);
        self.0
            .execute_batch("BEGIN; DELETE FROM sequelizer_place")?;
        let mut place = self
            .0
            .prepare("INSERT OR IGNORE INTO sequelizer_place VALUES (?1, ?2)")?;
        for (id, one) in made {
            place.execute((one.name, id))?;
        }
        self.0.execute_batch("COMMIT")?;
        Ok(())
    }

    /// The table's column each of the query's comes from. `None` where it
    /// can't be told: a table made since, a function only the server has.
    #[must_use]
    pub fn places(&self, sql: &str) -> Option<Vec<Option<Origin>>> {
        let statement = self.0.prepare(sql).ok()?;
        let mut place = self
            .0
            .prepare(
                "SELECT p.id, c.cid FROM sequelizer_place p, pragma_table_xinfo(p.name) c \
                 WHERE p.name = ?1 AND c.name = ?2",
            )
            .ok()?;
        let places = statement
            .columns_with_metadata()
            .map(|column| {
                let (Some(MAIN), Some(table), Some(name)) = (
                    column.database_name(),
                    column.table_name(),
                    column.origin_name(),
                ) else {
                    return None;
                };
                place
                    .query_row([table, name], |row| Ok((row.get(0)?, row.get(1)?)))
                    .optional()
                    .ok()?
            })
            .collect();
        Some(places)
    }

    /// The names of `origins`, those still there.
    pub fn origins(&self, origins: &[Origin]) -> Result<Vec<Found>> {
        let mut named = self.0.prepare(
            "SELECT p.name, c.name FROM sequelizer_place p, pragma_table_xinfo(p.name) c \
             WHERE p.id = ?1 AND c.cid = ?2",
        )?;
        let mut found = Vec::new();
        for origin in origins {
            let read = |row: &rusqlite::Row<'_>| {
                let table: String = row.get(0)?;
                Ok((*origin, Name::new(MAIN, &table), row.get(1)?))
            };
            found.extend(named.query_row(*origin, read).optional()?);
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made<'a>(id: u32, name: &'a str, sql: &'a str) -> (u32, Made<'a>) {
        (id, Made { name, sql })
    }

    #[test]
    fn a_results_columns_are_known_by_the_servers_own_numbers() {
        let empty = Empty::new().unwrap();
        let orders = "CREATE TABLE orders (id INTEGER PRIMARY KEY, total REAL)";
        empty
            .fill(&[
                made(7, "orders", orders),
                made(9, "big", "CREATE VIEW big AS SELECT total t FROM orders"),
            ])
            .unwrap();
        let places = empty.places("SELECT total * 2, total AS t, id FROM Orders");
        assert_eq!(places, Some(vec![None, Some((7, 1)), Some((7, 0))]));
        assert_eq!(empty.places("SELECT t FROM big"), Some(vec![Some((7, 1))]));
        assert_eq!(empty.places("SELECT * FROM made_since"), None);
        let found = empty.origins(&[(7, 1), (8, 0)]).unwrap();
        assert_eq!(
            found,
            [((7, 1), Name::new("main", "orders"), "total".into())]
        );
        // Filled again, what was there is gone.
        empty.fill(&[made(3, "k", "CREATE TABLE k (a)")]).unwrap();
        assert_eq!(empty.places("SELECT a FROM k"), Some(vec![Some((3, 0))]));
        assert_eq!(empty.places("SELECT total FROM orders"), None);
        assert_eq!(empty.origins(&[(7, 1)]).unwrap().len(), 0);
    }
}
