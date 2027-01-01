//! What another AI app is told of one saved database: its catalog as it
//! was last read, within what the AI may read there, and what people wrote
//! about it, as Converse is told; and which columns are held back from it.

use sequelizer_context::Catalog;
use sequelizer_engine::{AiScope, Marked};
use sequelizer_store::{SavedConnection, Scope, Store, Written, database_key};

use super::fit;
use crate::shell::assistant::known;

/// One saved database, as it was last read.
pub(crate) struct Told {
    /// All of it, for what is personal to be found wherever it is.
    whole: Catalog,
    /// The tables the AI may read.
    within: Catalog,
    written: Vec<Written>,
}

const UNREAD: &str = "Sequelizer couldn’t read its own file, so nothing was asked";

impl Told {
    /// As the store has it, for the AI's `scope`.
    ///
    /// # Errors
    /// It was never read, or can't be, in words for the other app.
    pub(crate) fn of(
        store: &Store,
        saved: &SavedConnection,
        scope: &AiScope,
    ) -> Result<Self, String> {
        let at = place(saved);
        let read = store.load_catalog(at).map_err(|_| UNREAD.to_owned())?;
        let Some((_, whole)) = read else {
            return Err(format!(
                "Sequelizer hasn’t read the tables of {} yet. Ask the person to open it in \
                 Sequelizer once.",
                saved.title()
            ));
        };
        let key = database_key(saved.group.id);
        let team = meant(&key);
        let written = store.all_knowledge(team).map_err(|_| UNREAD.to_owned())?;
        let here = (Some(saved.group.id), &saved.environment);
        let written = fit::fitted(store, team, here, &whole, written)
            .map_err(|_| UNREAD.to_owned())?
            .written;
        Ok(Self {
            within: whole.within(|name| scope.allows(&name.schema, &name.table)),
            whole,
            written,
        })
    }

    /// The tables whose names, columns or comments match `words`.
    pub(crate) fn find(&self, words: &str) -> String {
        sequelizer_context::find(&self.within, words)
    }

    /// One table, and what is known of it.
    ///
    /// # Errors
    /// There is no such table there, or more than one.
    pub(crate) fn describe(&self, table: &str) -> Result<String, String> {
        let card = sequelizer_context::describe(&self.within, table)?;
        let (_, known) = known(&self.written);
        // Most tables have nothing written of them.
        Ok(match sequelizer_context::facts_about(&known, table, "") {
            Ok(facts) => format!("{card}\n\n{facts}"),
            Err(_) => card,
        })
    }

    /// The columns marked personal in Sequelizer.
    ///
    /// # Errors
    /// They can't be known, so nothing may be read.
    pub(crate) fn marked(&self, store: &Store, saved: &SavedConnection) -> Result<Marked, String> {
        let here = (Some(saved.group.id), &saved.environment);
        let key = database_key(saved.group.id);
        fit::marked(store, meant(&key), Some(here), &self.whole)
    }
}

/// Where Meaning is kept: under the database, whichever of its
/// environments it is read on.
const fn meant(key: &str) -> Scope<'_> {
    Scope {
        connection: key,
        database: "",
    }
}

/// Where the connection's own catalog is.
fn place(saved: &SavedConnection) -> Scope<'_> {
    Scope {
        connection: &saved.name,
        database: &saved.database,
    }
}
