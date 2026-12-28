//! Databases people work with: a group of saved connections, one per
//! environment and any read replicas. Knowledge, saved SQL and history
//! belong to the group; a login, its safety and AI settings stay with
//! each connection.

use rusqlite::{Transaction, params};
use sequelizer_context::{Catalog, Likeness, Name, Table, likeness};

use crate::{Environment, Error, Result, SavedConnection, Scope, Store};

/// A database, as the person named it: "orders".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: i64,
    pub name: Box<str>,
}

/// A saved database a connection standing alone looks like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub group: Group,
    pub likeness: Likeness,
    /// That database already has a connection in this one's environment:
    /// it would join as a replica.
    pub as_replica: bool,
}

/// Where what is known about database `group` is kept: the connection
/// half of its knowledge's [`Scope`], with an empty database.
#[must_use]
pub fn database_key(group: i64) -> String {
    format!("database:{group}")
}

/// A table as another environment of its database has it, from the
/// catalog last cached there: never read from its server here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elsewhere {
    pub connection: i64,
    pub environment: Environment,
    /// `None` when that environment has no such table.
    pub table: Option<Table>,
    /// Whether a catalog was cached there at all; without one, nothing is
    /// known of it yet.
    pub read: bool,
    /// Earlier in the pipeline than the one asking: a change there is on
    /// its way.
    pub ahead: bool,
}

/// Which database a connection being saved belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Joining<'a> {
    /// A database of its own, named so.
    New(&'a str),
    /// Another environment (or a replica) of one already saved.
    Group(i64),
}

/// Says of each that shares its database's environment with another what
/// is its own: its host, else its database, else its login.
pub(crate) fn told_apart(all: Vec<SavedConnection>) -> Vec<SavedConnection> {
    let apart: Vec<Option<Box<str>>> = all
        .iter()
        .map(|own| {
            let twins: Vec<&SavedConnection> = all
                .iter()
                .filter(|c| {
                    c.id != own.id
                        && (c.group.id, c.environment.id, c.replica)
                            == (own.group.id, own.environment.id, own.replica)
                })
                .collect();
            if twins.is_empty() {
                return None;
            }
            let says: [fn(&SavedConnection) -> &str; 4] = [
                |c| &c.host,
                |c| c.path().unwrap_or_default(),
                |c| &c.database,
                |c| &c.user,
            ];
            let told = says
                .into_iter()
                .find(|say| !say(own).is_empty() && twins.iter().all(|c| say(c) != say(own)))
                .map_or(&*own.name, |say| say(own));
            Some(told.into())
        })
        .collect();
    all.into_iter()
        .zip(apart)
        .map(|(own, apart)| SavedConnection { apart, ..own })
        .collect()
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

    /// Renames database `id`. A blank name, or another one's, is refused.
    pub fn rename_group(&self, id: i64, name: &str) -> Result<bool> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(false);
        }
        let changed = self.db.execute(
            "UPDATE database_group SET name = ?2 WHERE id = ?1 AND NOT EXISTS
             (SELECT 1 FROM database_group WHERE id <> ?1 AND name = ?2 COLLATE NOCASE)",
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
        let before: i64 = tx
            .query_row(
                "SELECT group_id FROM saved_connection WHERE id = ?1",
                [connection],
                |row| row.get(0),
            )
            .unwrap_or(group);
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
        carry_knowledge(&tx, before, group)?;
        tx.commit()?;
        Ok(group)
    }
}

impl Store {
    /// The saved database `connection` looks like, read from `catalog`
    /// (just read from its server) and the catalogs cached for the others:
    /// only while it stands alone, only for databases of its engine it
    /// wasn't kept apart from, and only when most of its tables match.
    pub fn suggest_group(&self, connection: i64, catalog: &Catalog) -> Result<Option<Suggestion>> {
        let alone: Option<(i64, i64, String)> = self
            .db
            .query_row(
                "SELECT c.group_id, c.environment_id, c.engine FROM saved_connection c
             WHERE c.id = ?1
               AND (SELECT count(*) FROM saved_connection o WHERE o.group_id = c.group_id) = 1",
                [connection],
                |row| Ok(Some((row.get(0)?, row.get(1)?, row.get(2)?))),
            )
            .or_else(|error| match error {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                error => Err(error),
            })?;
        let Some((own, environment, engine)) = alone else {
            return Ok(None);
        };
        let others: Vec<(i64, String, String, String, i64, bool)> = self
            .db
            .prepare(
                "SELECT c.group_id, g.name, c.name, c.database, c.environment_id, c.replica
                 FROM saved_connection c JOIN database_group g ON g.id = c.group_id
                 WHERE c.group_id <> ?1 AND c.engine = ?2
                   AND c.group_id NOT IN
                       (SELECT group_id FROM group_kept_apart WHERE connection = ?3)
                 ORDER BY c.group_id",
            )?
            .query_map(params![own, engine, connection], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let best = others
            .iter()
            .filter_map(|(group, name, label, database, ..)| {
                let scope = Scope {
                    connection: label,
                    database,
                };
                let (_, cached) = self.load_catalog(scope).ok().flatten()?;
                let found = likeness(catalog, &cached);
                found.looks_alike().then_some((*group, name, found))
            })
            .max_by_key(|(_, _, found)| (found.shared, std::cmp::Reverse(found.total)));
        Ok(best.map(|(group, name, found)| Suggestion {
            group: Group {
                id: group,
                name: name.as_str().into(),
            },
            likeness: found,
            as_replica: others
                .iter()
                .any(|(g, .., env, replica)| *g == group && *env == environment && !replica),
        }))
    }

    /// Table `name` on each other environment of database `group` (not
    /// `except`, the one asking, and not replicas, which copy another),
    /// in pipeline order.
    pub fn tables_elsewhere(&self, group: i64, except: i64, name: &Name) -> Result<Vec<Elsewhere>> {
        let order = self.environments()?;
        let at = |id: i64| order.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
        let members: Vec<_> = self
            .connections()?
            .into_iter()
            .filter(|c| c.group.id == group && !c.replica)
            .collect();
        let mine = members
            .iter()
            .find(|c| c.id == except)
            .map_or(usize::MAX, |c| at(c.environment.id));
        let mut found = members
            .into_iter()
            .filter(|c| c.id != except)
            .map(|c| {
                let cached = self.load_catalog(Scope {
                    connection: &c.name,
                    database: &c.database,
                })?;
                Ok(Elsewhere {
                    connection: c.id,
                    read: cached.is_some(),
                    table: cached.and_then(|(_, catalog)| catalog.get(name).cloned()),
                    ahead: at(c.environment.id) < mine,
                    environment: c.environment,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        found.sort_by_key(|e| at(e.environment.id));
        Ok(found)
    }

    /// Never asks again whether `connection` belongs in database `group`.
    pub fn keep_apart(&self, connection: i64, group: i64) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO group_kept_apart (connection, group_id) VALUES (?1, ?2)",
            params![connection, group],
        )?;
        Ok(())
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
                "INSERT INTO database_group (id, name, created_at)
                 VALUES ((SELECT id + 1 FROM last_id WHERE of = 'database_group'), ?1, unixepoch())",
                [name],
            )?;
            Ok(tx.last_insert_rowid())
        }
    }
}

/// When database `from` is gone (its last connection joined `to`), what
/// was known about it goes with it: every version, whose each line is, what
/// was said to hold on one environment only, and its proposals where `to`
/// has none waiting. Its questions, dashboards and events go too.
pub(crate) fn carry_knowledge(tx: &Transaction<'_>, from: i64, to: i64) -> Result<()> {
    let gone: bool = tx.query_row(
        "SELECT NOT EXISTS (SELECT 1 FROM database_group WHERE id = ?1)",
        [from],
        |row| row.get(0),
    )?;
    if !gone || from == to {
        return Ok(());
    }
    let (from, to) = (database_key(from), database_key(to));
    for kept in ["question", "dashboard", "event"] {
        tx.execute(
            &format!("UPDATE {kept} SET connection = ?2 WHERE connection = ?1 AND database = ''"),
            params![from, to],
        )?;
    }
    tx.execute(
        "UPDATE knowledge SET connection = ?2 WHERE connection = ?1 AND database = ''",
        params![from, to],
    )?;
    // One of each a line, a table or a word: where `to` has one, it stays.
    for one in [
        "knowledge_proposal",
        "atlas_mark",
        "atlas_check",
        "atlas_guess",
        "atlas_reading",
        "fit_choice",
        "column_stat",
        "value_column",
        "value_word",
        "verified_query",
    ] {
        tx.execute(
            &format!(
                "UPDATE OR IGNORE {one} SET connection = ?2 WHERE connection = ?1 AND database = ''"
            ),
            params![from, to],
        )?;
        tx.execute(
            &format!("DELETE FROM {one} WHERE connection = ?1 AND database = ''"),
            [&from],
        )?;
    }
    Ok(())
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
