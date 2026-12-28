//! "This doesn't look like orders": a saved connection said to be another
//! environment of a database whose tables are mostly not the same. Asked
//! of a person once; what they say holds.

use std::collections::BTreeSet;

use sequelizer_context::Catalog;

use crate::{Error, Joining, OwnSetting, Result, SavedConnection, Scope, Store};

/// Tables named on each side.
const NAMED: usize = 6;

/// Two databases said to be one, and what each holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Misfit {
    /// The environment it is most like, of the database it was added to.
    pub like: SavedConnection,
    pub theirs: Side,
    pub ours: Side,
    /// Tables both have, by schema and name.
    pub shared: usize,
}

/// One side's tables: those both have first, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    /// The first few, and whether the other has it.
    pub tables: Vec<(Box<str>, bool)>,
    pub count: usize,
}

impl Side {
    /// Tables not named.
    #[must_use]
    pub const fn more(&self) -> usize {
        self.count - self.tables.len()
    }
}

type Names<'c> = BTreeSet<(&'c str, &'c str)>;

fn names(catalog: &Catalog) -> Names<'_> {
    let named = catalog.tables().iter();
    named.map(|t| (&*t.name.schema, &*t.name.table)).collect()
}

fn side(mine: &Names<'_>, other: &Names<'_>) -> Side {
    let (both, only): (Vec<_>, Vec<_>) = mine.iter().partition(|name| other.contains(*name));
    let both = both.into_iter().map(|(_, table)| ((*table).into(), true));
    let only = only.into_iter().map(|(_, table)| ((*table).into(), false));
    Side {
        tables: both.chain(only).take(NAMED).collect(),
        count: mine.len(),
    }
}

/// Few enough in common that one is hardly a copy of the other: a small
/// environment that holds part of a large one is still a copy.
const fn apart(shared: usize, fewest: usize) -> bool {
    fewest >= sequelizer_context::Likeness::FEWEST && shared * 2 < fewest
}

impl Store {
    /// Whether `connection`, whose tables are `catalog`, hardly looks like
    /// the other environments of its database, as last cached; `None` once
    /// a person said it is one, or where nothing is cached to compare.
    pub fn misfit(&self, connection: i64, catalog: &Catalog) -> Result<Option<Misfit>> {
        let all = self.connections()?;
        let Some(own) = all.iter().find(|c| c.id == connection) else {
            return Ok(None);
        };
        let said = self.setting(&OwnSetting::SameDatabase.key(connection))?;
        if said.is_some_and(|group| *group == *own.group.id.to_string()) {
            return Ok(None);
        }
        let group = own.group.id;
        let ours = names(catalog);
        let mut closest: Option<(usize, Misfit)> = None;
        let others = all
            .into_iter()
            .filter(|c| c.group.id == group && c.id != connection);
        for other in others {
            let scope = Scope {
                connection: &other.name,
                database: &other.database,
            };
            let Some((_, cached)) = self.load_catalog(scope)? else {
                continue;
            };
            let theirs = names(&cached);
            let shared = ours.intersection(&theirs).count();
            if !apart(shared, ours.len().min(theirs.len())) {
                return Ok(None);
            }
            if closest.as_ref().is_none_or(|(most, _)| shared > *most) {
                let found = Misfit {
                    theirs: side(&theirs, &ours),
                    ours: side(&ours, &theirs),
                    shared,
                    like: other,
                };
                closest = Some((shared, found));
            }
        }
        Ok(closest.map(|(_, found)| found))
    }

    /// The person says it is the same database: not asked again.
    pub fn insist(&self, connection: i64, group: i64) -> Result<()> {
        self.set_setting(
            &OwnSetting::SameDatabase.key(connection),
            &group.to_string(),
        )
    }

    /// Moves `connection` to another database, as the person said: whether
    /// it belongs there isn't asked again, nor whether it belongs with the
    /// one it leaves for a database of its own.
    pub fn move_between(&mut self, connection: i64, joining: Joining<'_>) -> Result<()> {
        let before = self
            .connections()?
            .into_iter()
            .find(|c| c.id == connection)
            .ok_or_else(|| Error::Unreadable(format!("no saved connection {connection}").into()))?;
        let now = self.move_to_group(connection, joining, false)?;
        match joining {
            Joining::Group(_) => self.insist(connection, now),
            Joining::New(_) => self.keep_apart(connection, before.group.id),
        }
    }

    /// Makes `connection` a database of its own, called as it is on its
    /// server, and never suggests the one it leaves.
    pub fn separate(&mut self, connection: i64) -> Result<SavedConnection> {
        let find = |all: Vec<SavedConnection>| all.into_iter().find(|c| c.id == connection);
        let gone = || Error::Unreadable(format!("no saved connection {connection}").into());
        let own = find(self.connections()?).ok_or_else(gone)?;
        self.move_to_group(connection, Joining::New(&own.database), false)?;
        self.keep_apart(connection, own.group.id)?;
        find(self.connections()?).ok_or_else(gone)
    }
}
