//! What is known about the database as it is kept in Sequelizer's own
//! file: whose it is, its texts read into facts, what the person's own
//! queries teach, and each write recorded with where it came from. Store
//! jobs, off the UI thread; nothing is read from a database here.

use std::collections::BTreeMap;
use std::time::SystemTime;

use sequelizer_context::atlas::{Ledger, Mark, Source};
use sequelizer_context::facts::{self, DatabaseFacts, Facts, Field, SchemaFacts};
use sequelizer_context::meaning::term_key;
use sequelizer_context::{Catalog, Name};
use sequelizer_sql::{Dialect, Learned, learn};
use sequelizer_store::{Environment, Error, Proposal, SavedConnection, Scope, Store, Write};

/// Statements read from each environment's history to learn from.
const HISTORY: u32 = 500;

/// Where the facts are kept and what it compares them with.
#[derive(Debug, Clone)]
pub struct Place {
    /// The store's keys for the database's facts.
    pub key: (Box<str>, Box<str>),
    /// The database (its group) and this window's saved connection.
    pub group: Option<(i64, i64)>,
    /// The window's saved connection, on whichever database: its AI switch.
    pub connection: Option<i64>,
    /// This window's connection label and database: its history and
    /// cached catalog, when it isn't saved.
    pub label: Box<str>,
    pub database: Box<str>,
    /// This window's environment.
    pub environment: Option<Environment>,
    /// The engine's SQL, for learning from the person's statements.
    pub dialect: Dialect,
}

impl Place {
    /// The environment something can be said of alone: a saved
    /// connection's.
    pub fn alone(&self) -> Option<&Environment> {
        self.environment.as_ref().filter(|_| self.group.is_some())
    }

    pub fn scope(&self) -> Scope<'_> {
        Scope {
            connection: &self.key.0,
            database: &self.key.1,
        }
    }
}

/// What was written, read into each table's facts, each schema's and the
/// database's. Texts that aren't facts are left out.
pub(in crate::shell) fn sorted(
    written: &[sequelizer_store::Written],
) -> (
    BTreeMap<Name, Facts>,
    BTreeMap<Box<str>, SchemaFacts>,
    DatabaseFacts,
) {
    let mut facts = BTreeMap::new();
    let mut schemas = BTreeMap::new();
    let mut database = DatabaseFacts::default();
    for w in written {
        if w.text.is_empty() || !facts::is_facts(&w.text) {
            continue;
        }
        match &w.table {
            None => database = facts::read_database(&w.text).unwrap_or_default(),
            Some(name) if name.table.is_empty() => {
                if let Ok(read) = facts::read_schema(&w.text) {
                    schemas.insert(Box::clone(&name.schema), read);
                }
            }
            Some(name) => {
                if let Ok(read) = facts::read_table(&w.text) {
                    facts.insert(name.clone(), read);
                }
            }
        }
    }
    (facts, schemas, database)
}

/// The database's environments and replicas.
pub(in crate::shell) fn members(
    store: &Store,
    place: &Place,
) -> Result<Vec<SavedConnection>, Error> {
    let Some((group, _)) = place.group else {
        return Ok(Vec::new());
    };
    Ok(store
        .connections()?
        .into_iter()
        .filter(|saved| saved.group.id == group)
        .collect())
}

/// What the person's statements on every environment teach, and how many
/// there were.
pub(in crate::shell) fn learned(
    store: &Store,
    place: &Place,
    members: &[SavedConnection],
    catalog: &Catalog,
) -> Result<(Learned, usize), Error> {
    let scopes: Vec<(&str, &str)> = if members.is_empty() {
        vec![(&*place.label, &*place.database)]
    } else {
        members
            .iter()
            .map(|saved| (&*saved.name, &*saved.database))
            .collect()
    };
    let mut texts: Vec<Box<str>> = Vec::new();
    for (connection, database) in scopes {
        let entries = store.history(
            Scope {
                connection,
                database,
            },
            None,
            HISTORY,
        )?;
        texts.extend(
            entries
                .into_iter()
                .filter(|e| e.error.is_none())
                .map(|e| e.sql),
        );
    }
    let statements: Vec<&str> = texts.iter().map(|t| &**t).collect();
    let search_path: Vec<&str> = {
        let mut schemas: Vec<&str> = catalog.tables().iter().map(|t| &*t.name.schema).collect();
        schemas.dedup();
        // `public` first: where an unqualified name is looked for.
        schemas.sort_by_key(|s| *s != "public");
        schemas
    };
    let learned = learn(place.dialect, &statements, catalog, &search_path);
    Ok((learned, statements.len()))
}

/// The key a proposed fact's mark and checks wait under until kept.
pub fn proposed(field: &Field) -> String {
    format!("proposed:{}", field.key())
}

/// What keeping `after` in place of `before` on `table` records beside
/// it: each field added or changed marked as where it came from (a
/// proposal's own mark when it had one; else told by the person, or
/// drafted when the change was the AI's), each field taken away
/// forgotten. Called on the store's thread with every write of a
/// table's facts.
pub fn note_written(
    store: &mut Store,
    scope: Scope<'_>,
    table: &Name,
    before: &Facts,
    after: &Facts,
    by_ai: bool,
    at: SystemTime,
) -> Result<(), Error> {
    let ledger = store.ledger(scope)?;
    let changes = facts::changes(before, after);
    let mut marks = Vec::new();
    let mut checks = Vec::new();
    let mut forget = Vec::new();
    for change in changes {
        let key = change.field.key();
        let waiting = proposed(&change.field);
        if change.after.is_none() {
            forget.push(key);
            continue;
        }
        let mark = match ledger.mark(table, &waiting) {
            Some(mark) => mark.clone(),
            None if by_ai => Mark::new(Source::Drafted, at),
            None => Mark::new(Source::Told, at).by("you"),
        };
        marks.push((key.clone(), mark));
        for check in ledger.checks(table, &waiting) {
            checks.push((key.clone(), check.clone()));
        }
        forget.push(waiting);
    }
    store.mark_facts(scope, table, &marks)?;
    store.check_facts(scope, table, &checks)?;
    store.forget_marks(scope, table, &forget)?;
    Ok(())
}

/// What the person did to one word, by its name.
#[derive(Debug)]
pub enum Word {
    /// It is theirs now, whoever wrote it first.
    Confirmed(facts::Line),
    /// It is as it was, marked as it was then.
    TakenBack(facts::Line, Option<Mark>),
}

/// Records whose each of the database's terms is: one not marked yet is
/// the person's, and `word` is as they left it. Called with every write
/// of the database's facts by a person. The mark `word` had before.
pub fn note_terms(
    store: &mut Store,
    scope: Scope<'_>,
    facts: &DatabaseFacts,
    word: Option<Word>,
    at: SystemTime,
) -> Result<Option<Mark>, Error> {
    let ledger = store.ledger(scope)?;
    let database = Ledger::database();
    let told = || Mark::new(Source::Told, at).by("you");
    let mut marks: Vec<(String, Mark)> = facts
        .terms
        .iter()
        .map(term_key)
        .filter(|key| ledger.mark(&database, key).is_none())
        .map(|key| (key, told()))
        .collect();
    let mut before = None;
    match word {
        Some(Word::Confirmed(name)) => {
            let key = named(&name);
            // The ledger goes with this job; Undo needs the mark after it.
            before = ledger.mark(&database, &key).cloned();
            if before.is_some() {
                marks.push((key, told()));
            }
        }
        Some(Word::TakenBack(name, Some(mark))) => marks.push((named(&name), mark)),
        // Forgotten whole: a word the AI finds later isn't the person's.
        Some(Word::TakenBack(name, None)) => {
            store.forget_marks(scope, &database, &[named(&name)])?;
        }
        None => {}
    }
    store.mark_facts(scope, &database, &marks)?;
    Ok(before)
}

/// The key a word called `name` is marked under, as `term_key`'s.
fn named(name: &facts::Line) -> String {
    format!("term:{name}")
}

/// Keeps `after` as `table`'s facts (a new version saying `what`) and
/// records where each changed fact came from. A change still waiting
/// on the table is put back afterwards: keeping one field of it leaves
/// the rest waiting.
pub fn keep_facts(
    store: &mut Store,
    scope: Scope<'_>,
    table: &Name,
    shape: Option<&str>,
    after: &Facts,
    what: &str,
    by_ai: bool,
) -> Result<(), Error> {
    let at = SystemTime::now();
    let before = store
        .knowledge(scope, Some(table))?
        .and_then(|k| facts::read_table(&k.text).ok())
        .unwrap_or_default();
    let waiting = store.knowledge_proposal(scope, Some(table))?;
    let id = store.write_knowledge(
        scope,
        Some(table),
        Write {
            text: &after.to_yaml(),
            shape,
            by_ai,
            what,
            at,
        },
    )?;
    note_written(store, scope, table, &before, after, by_ai, at)?;
    if let Some(proposal) = waiting {
        let still =
            facts::read_table(&proposal.text).is_ok_and(|p| !facts::changes(after, &p).is_empty());
        if still {
            store.propose_knowledge(
                scope,
                Some(table),
                &Proposal {
                    base: Some(id),
                    ..proposal
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::atlas::{Check, only};
    use sequelizer_context::facts::{ColumnFacts, Line};

    fn scope() -> Scope<'static> {
        Scope {
            connection: "db",
            database: "shop",
        }
    }

    fn orders() -> Name {
        Name::new("shop", "orders")
    }

    /// A proposal of two fields: what status means, and email personal.
    fn proposal() -> Facts {
        Facts {
            columns: vec![
                ColumnFacts {
                    means: Line::new("Where the order is").ok(),
                    ..ColumnFacts::named("status")
                },
                ColumnFacts {
                    personal: true,
                    ..ColumnFacts::named("email")
                },
            ],
            ..Facts::default()
        }
    }

    fn proposed_store() -> Store {
        let mut store = Store::open_in_memory().unwrap();
        let table = orders();
        store
            .propose_knowledge(
                scope(),
                Some(&table),
                &Proposal {
                    base: None,
                    text: proposal().to_yaml().into(),
                    why: "Drafted".into(),
                    at: SystemTime::now(),
                },
            )
            .unwrap();
        let means = proposed(&Field::Means("status".into()));
        let mark = Mark::new(Source::Drafted, SystemTime::now()).by("a model");
        store
            .mark_facts(scope(), &table, &[(means.clone(), mark)])
            .unwrap();
        let check = Check {
            environment: "staging".into(),
            at: SystemTime::now(),
            ok: true,
            note: "every value seen is a status".into(),
        };
        store
            .check_facts(scope(), &table, &[(means, check)])
            .unwrap();
        store
    }

    #[test]
    fn keeping_one_field_of_a_proposal_moves_its_mark_and_leaves_the_rest_waiting() {
        let mut store = proposed_store();
        let table = orders();
        let field = Field::Means("status".into());
        let kept = only(&proposal(), &field);
        keep_facts(
            &mut store,
            scope(),
            &table,
            None,
            &kept,
            "You kept a fact",
            false,
        )
        .unwrap();

        let text = store
            .knowledge(scope(), Some(&table))
            .unwrap()
            .unwrap()
            .text;
        assert_eq!(facts::read_table(&text).unwrap(), kept);

        let ledger = store.ledger(scope()).unwrap();
        let mark = ledger.mark(&table, &field.key()).unwrap();
        assert_eq!(
            mark.source,
            Source::Drafted,
            "the draft's own mark, not Told"
        );
        assert_eq!(mark.by.as_deref(), Some("a model"));
        assert_eq!(ledger.checks(&table, &field.key()).len(), 1);
        assert!(ledger.mark(&table, &proposed(&field)).is_none());
        assert_eq!(ledger.checks(&table, &proposed(&field)), []);

        // The other field still waits, and only it.
        let waiting = store
            .knowledge_proposal(scope(), Some(&table))
            .unwrap()
            .unwrap();
        let waiting = facts::read_table(&waiting.text).unwrap();
        let left: Vec<Field> = facts::changes(&kept, &waiting)
            .into_iter()
            .map(|c| c.field)
            .collect();
        assert_eq!(left, vec![Field::Personal("email".into())]);
    }

    #[test]
    fn keeping_every_field_of_a_proposal_ends_it() {
        let mut store = proposed_store();
        let table = orders();
        keep_facts(
            &mut store,
            scope(),
            &table,
            None,
            &proposal(),
            "You kept it",
            false,
        )
        .unwrap();
        assert!(
            store
                .knowledge_proposal(scope(), Some(&table))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_fact_typed_by_the_person_is_told_and_one_taken_away_is_forgotten() {
        let mut store = Store::open_in_memory().unwrap();
        let table = orders();
        let field = Field::Personal("email".into());
        let one = only(&proposal(), &field);
        keep_facts(&mut store, scope(), &table, None, &one, "You edited", false).unwrap();
        let ledger = store.ledger(scope()).unwrap();
        let mark = ledger.mark(&table, &field.key()).unwrap();
        assert_eq!(mark.source, Source::Told);
        assert_eq!(mark.by.as_deref(), Some("you"));

        keep_facts(
            &mut store,
            scope(),
            &table,
            None,
            &Facts::default(),
            "You removed it",
            false,
        )
        .unwrap();
        let ledger = store.ledger(scope()).unwrap();
        assert!(ledger.mark(&table, &field.key()).is_none());
    }

    #[test]
    fn a_term_is_marked_told_once_and_keeps_its_first_mark() {
        let mut store = Store::open_in_memory().unwrap();
        let first = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        let about = facts::read_database(
            &DatabaseFacts {
                terms: vec![facts::Term {
                    name: Line::new("sales").unwrap(),
                    sql: "sum(total_cents) / 100".into(),
                    means: Line::new("Money taken").unwrap(),
                    also: Vec::new(),
                }],
                ..DatabaseFacts::default()
            }
            .to_yaml(),
        )
        .unwrap();
        note_terms(&mut store, scope(), &about, None, first).unwrap();
        note_terms(&mut store, scope(), &about, None, SystemTime::now()).unwrap();
        let ledger = store.ledger(scope()).unwrap();
        let mark = ledger.mark(&Ledger::database(), "term:sales").unwrap();
        assert_eq!((mark.source, mark.at), (Source::Told, first));
    }

    /// A word the AI wrote becomes the person's once they confirm it, so
    /// the next description leaves it alone; taken back, it is the AI's
    /// again, and one that is gone leaves no mark behind.
    #[test]
    fn a_word_confirmed_is_the_persons_until_taken_back() {
        let mut store = Store::open_in_memory().unwrap();
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000);
        let name = Line::new("sales").unwrap();
        let about = DatabaseFacts {
            terms: vec![facts::Term {
                name: name.clone(),
                sql: "sum(total)".into(),
                means: Line::new("Money taken").unwrap(),
                also: Vec::new(),
            }],
            ..DatabaseFacts::default()
        };
        let database = Ledger::database();
        let source = |store: &Store| {
            let ledger = store.ledger(scope()).unwrap();
            ledger.mark(&database, "term:sales").map(|m| m.source)
        };
        let drafted = Mark::new(Source::Drafted, at).by("ollama/none");
        let marks = [("term:sales".to_owned(), drafted.clone())];
        store.mark_facts(scope(), &database, &marks).unwrap();

        let confirmed = Some(Word::Confirmed(name.clone()));
        let before = note_terms(&mut store, scope(), &about, confirmed, at).unwrap();
        assert_eq!(before.as_ref(), Some(&drafted));
        assert_eq!(source(&store), Some(Source::Told));

        let back = Some(Word::TakenBack(name.clone(), before));
        note_terms(&mut store, scope(), &about, back, at).unwrap();
        assert_eq!(source(&store), Some(Source::Drafted));

        let gone = Some(Word::TakenBack(name, None));
        note_terms(&mut store, scope(), &DatabaseFacts::default(), gone, at).unwrap();
        assert_eq!(source(&store), None);
    }
}
