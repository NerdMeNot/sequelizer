//! Everything the Atlas shows, read from Sequelizer's own file in one job
//! on the store's thread and worked out there: each table's facts and the
//! change waiting on it, where each fact came from and where it was
//! checked, the database's areas and how well each is understood, what
//! the person's own queries teach, and what waits for review. Nothing is
//! read from a database here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use sequelizer_context::atlas::{
    self, Area, Check, Ledger, Mark, Source, Understanding, infer, merged, only,
};
use sequelizer_context::facts::{
    self, DatabaseFacts, Facts, Field, FieldChange, Filter, Join, Line, SchemaFacts,
};
use sequelizer_context::{Catalog, Name};
use sequelizer_sql::{Dialect, Learned, learn};
use sequelizer_store::{
    Environment, Error, Guess, Knowledge, Proposal, SavedConnection, Scope, Store, Understood,
    Write,
};

use super::known;

/// Statements read from each environment's history to learn from.
const HISTORY: u32 = 500;
/// Versions shown on the Atlas's History.
const VERSIONS: u32 = 60;

/// Where the Atlas's facts are kept and what it compares them with.
#[derive(Debug, Clone)]
pub struct Place {
    /// The store's keys for the database's facts (as `KnowledgeScope`).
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
    /// The login the window signs in as: the AI's too.
    pub login: Box<str>,
    /// The engine's SQL, for learning from the person's statements.
    pub dialect: Dialect,
}

impl Place {
    pub fn scope(&self) -> Scope<'_> {
        Scope {
            connection: &self.key.0,
            database: &self.key.1,
        }
    }
}

/// One environment or replica of the database.
pub struct Member {
    pub saved: SavedConnection,
    /// Its cached catalog, if it was ever opened on this Mac.
    pub catalog: Option<Catalog>,
}

/// One item waiting for review.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A field of a change the AI proposed (from a build or a table's
    /// draft), waiting on its table.
    Proposed {
        table: Name,
        change: FieldChange,
        source: Source,
        by: Option<Box<str>>,
        evidence: Vec<Box<str>>,
        check: Option<Check>,
    },
    /// A fact worked out on this Mac from names and keys, or learned from
    /// the person's queries: not kept until reviewed.
    Suggested {
        table: Name,
        field: Field,
        words: String,
        facts: Facts,
        source: Source,
        evidence: Vec<Box<str>>,
    },
    /// Facts about a column the table no longer has.
    Gone { table: Name, column: Box<str> },
    /// A kept fact whose newest check failed.
    Failed {
        table: Name,
        field: Field,
        words: String,
        check: Check,
    },
}

impl Item {
    pub fn table(&self) -> &Name {
        match self {
            Self::Proposed { table, .. }
            | Self::Suggested { table, .. }
            | Self::Gone { table, .. }
            | Self::Failed { table, .. } => table,
        }
    }

    /// A key that stays the same for the item while it waits.
    pub fn key(&self) -> String {
        match self {
            Self::Proposed { table, change, .. } => format!("p:{table}:{}", change.field.key()),
            Self::Suggested { table, field, .. } => format!("s:{table}:{}", field.key()),
            Self::Gone { table, column } => format!("g:{table}:{column}"),
            Self::Failed { table, field, .. } => format!("f:{table}:{}", field.key()),
        }
    }

    /// What it says, in a line: "reason is a code: 1–6".
    pub fn words(&self) -> String {
        match self {
            Self::Proposed { change, .. } => {
                let label = change.field.label();
                match (&change.before, &change.after) {
                    (_, Some(after)) => format!("{label}: {after}"),
                    (Some(before), None) => format!("{label}: no longer “{before}”"),
                    (None, None) => label,
                }
            }
            Self::Suggested { field, words, .. } | Self::Failed { field, words, .. } => {
                format!("{}: {words}", field.label())
            }
            Self::Gone { column, .. } => format!("{column} is gone: its facts no longer apply"),
        }
    }

    /// Which of Review's filters it falls under.
    pub fn kind(&self) -> Pile {
        match self {
            Self::Proposed {
                check: Some(check), ..
            } if !check.ok => Pile::Failed,
            Self::Proposed { source, .. } | Self::Suggested { source, .. } => match source {
                Source::Inferred => Pile::Inferred,
                Source::Learned => Pile::Learned,
                Source::Drafted | Source::Told => Pile::Drafted,
            },
            Self::Gone { .. } => Pile::Gone,
            Self::Failed { .. } => Pile::Failed,
        }
    }
}

/// Review's piles: what kind of item it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pile {
    All,
    Drafted,
    Inferred,
    Learned,
    Gone,
    Failed,
}

impl Pile {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Drafted,
        Self::Inferred,
        Self::Learned,
        Self::Gone,
        Self::Failed,
    ];

    pub const fn words(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Drafted => "Drafted",
            Self::Inferred => "Inferred",
            Self::Learned => "Learned",
            Self::Gone => "Out of date",
            Self::Failed => "Failed",
        }
    }

    pub fn holds(self, item: &Item) -> bool {
        self == Self::All || item.kind() == self
    }
}

/// Everything the Atlas shows.
pub struct Ready {
    /// In pipeline order, replicas after the environment they copy; empty
    /// for a connection that isn't saved.
    pub members: Vec<Member>,
    /// The members compared (not replicas), as indexes into `members`.
    pub compared: Vec<usize>,
    /// This window's catalog: the live one, else the one last cached.
    pub catalog: Option<Arc<Catalog>>,
    pub facts: BTreeMap<Name, Facts>,
    pub proposals: BTreeMap<Name, (Facts, Proposal)>,
    pub database: DatabaseFacts,
    pub schemas: BTreeMap<Box<str>, SchemaFacts>,
    pub ledger: Ledger,
    pub guesses: Vec<Guess>,
    pub readings: Vec<Understood>,
    pub areas: Vec<Area>,
    pub understanding: Understanding,
    pub review: Vec<Item>,
    pub versions: Vec<(Option<Name>, Knowledge)>,
    /// The model answers (and drafts) use, as `vendor/model`.
    pub model: Option<Box<str>>,
    /// Sample rows a draft may send, from AI privacy.
    pub sample_rows: u16,
    /// What Database › Knowledge showed: each text against each
    /// environment, the database's and schemas' facts.
    pub(super) known: known::Knowledge,
}

impl Ready {
    pub fn facts(&self, table: &Name) -> Option<&Facts> {
        self.facts.get(table)
    }

    /// Schemas whose tables are left out of answers.
    pub fn left_out(&self) -> Vec<&str> {
        self.schemas
            .iter()
            .filter(|(_, f)| f.leave_out)
            .map(|(name, _)| &**name)
            .collect()
    }

    /// The area `table` is in.
    pub fn area_of(&self, table: &Name) -> Option<&Area> {
        self.areas.iter().find(|a| a.tables.contains(table))
    }
}

/// Days since 1970, for a reading.
pub fn day(at: SystemTime) -> u32 {
    let days = at
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    u32::try_from(days).unwrap_or(u32::MAX)
}

/// Reads and works out everything for `place`. `live` is this window's
/// catalog as last read, if it was.
pub fn read(store: &mut Store, place: &Place, live: Option<Arc<Catalog>>) -> Result<Ready, Error> {
    let members = members(store, place)?;
    let compared: Vec<usize> = (0..members.len())
        .filter(|&i| members.get(i).is_some_and(|m| !m.saved.replica))
        .collect();
    let catalog = match live {
        Some(live) => Some(live),
        None => store
            .load_catalog(Scope {
                connection: &place.label,
                database: &place.database,
            })?
            .map(|(_, catalog)| Arc::new(catalog)),
    };
    let scope = place.scope();
    let written = store.all_knowledge(scope)?;
    let (facts, schemas, database) = sorted(&written);
    let proposals: BTreeMap<Name, (Facts, Proposal)> = store
        .all_proposals(scope)?
        .into_iter()
        .filter_map(|(name, proposal)| {
            let read = facts::read_table(&proposal.text).ok()?;
            Some((name, (read, proposal)))
        })
        .collect();
    let ledger = store.ledger(scope)?;
    let guesses = store.guesses(scope)?;
    let versions = store.knowledge_history(scope, VERSIONS)?;
    let catalogs: Vec<Option<&Catalog>> = compared
        .iter()
        .map(|&i| members.get(i).and_then(|m| m.catalog.as_ref()))
        .collect();
    let known = known::knowledge(written, &catalogs);
    let learned = match &catalog {
        Some(catalog) => learned(store, place, &members, catalog)?.0,
        None => Learned::default(),
    };
    let left: Vec<&str> = schemas
        .iter()
        .filter(|(_, f)| f.leave_out)
        .map(|(name, _)| &**name)
        .collect();
    let (areas, understanding, review) = match &catalog {
        Some(catalog) => {
            let areas = atlas::areas(catalog, &left);
            let understanding =
                atlas::understanding(catalog, |n| facts.get(n), &database, &ledger, &left);
            let review = review(catalog, &facts, &proposals, &ledger, &learned);
            (areas, understanding, review)
        }
        None => (Vec::new(), Understanding::default(), Vec::new()),
    };
    if catalog.is_some() {
        store.note_reading(
            scope,
            Understood {
                day: day(SystemTime::now()),
                percent: understanding.percent,
            },
        )?;
    }
    let readings = store.readings(scope)?;
    let model = store.ai_job_model("answers")?;
    let sample_rows = match (place.group, &place.environment) {
        (Some((_, me)), Some(environment)) => {
            store
                .connection_ai(me, environment.protection)?
                .privacy
                .sample_rows
        }
        _ => 0,
    };
    Ok(Ready {
        members,
        compared,
        catalog,
        facts,
        proposals,
        database,
        schemas,
        ledger,
        guesses,
        readings,
        areas,
        understanding,
        review,
        versions,
        model,
        sample_rows,
        known,
    })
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

/// The database's environments and replicas, in pipeline order, each
/// with its cached catalog.
pub(in crate::shell) fn members(store: &Store, place: &Place) -> Result<Vec<Member>, Error> {
    let Some((group, _)) = place.group else {
        return Ok(Vec::new());
    };
    let order = store.environments()?;
    let at = |id: i64| order.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
    let mut saved: Vec<SavedConnection> = store
        .connections()?
        .into_iter()
        .filter(|c| c.group.id == group)
        .collect();
    saved.sort_by_key(|c| (at(c.environment.id), c.replica));
    saved
        .into_iter()
        .map(|saved| {
            let catalog = store
                .load_catalog(Scope {
                    connection: &saved.name,
                    database: &saved.database,
                })?
                .map(|(_, catalog)| catalog);
            Ok(Member { saved, catalog })
        })
        .collect()
}

/// What the person's statements on every environment teach, and how many
/// there were.
pub(in crate::shell) fn learned(
    store: &Store,
    place: &Place,
    members: &[Member],
    catalog: &Catalog,
) -> Result<(Learned, usize), Error> {
    let scopes: Vec<(&str, &str)> = if members.is_empty() {
        vec![(&*place.label, &*place.database)]
    } else {
        members
            .iter()
            .map(|m| (&*m.saved.name, &*m.saved.database))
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

/// How much would be understood with every waiting proposal kept.
pub fn if_kept(ready: &Ready) -> u8 {
    let Some(catalog) = ready.catalog.as_ref() else {
        return ready.understanding.percent;
    };
    let empty = Facts::default();
    let kept: BTreeMap<&Name, Facts> = ready
        .proposals
        .iter()
        .map(|(name, (proposed, _))| (name, merged(ready.facts(name).unwrap_or(&empty), proposed)))
        .collect();
    let left = ready.left_out();
    atlas::understanding(
        catalog,
        |n| kept.get(n).or_else(|| ready.facts.get(n)),
        &ready.database,
        &ready.ledger,
        &left,
    )
    .percent
}

/// The key a person's "no" to a suggestion is kept under, so it isn't
/// suggested again.
pub fn dropped(field: &Field) -> String {
    format!("dropped:{}", field.key())
}

/// The key a proposed fact's mark and checks wait under until kept.
pub fn proposed(field: &Field) -> String {
    format!("proposed:{}", field.key())
}

/// Each field of each change waiting, with its mark and newest check.
fn proposed_items(
    facts: &BTreeMap<Name, Facts>,
    proposals: &BTreeMap<Name, (Facts, Proposal)>,
    ledger: &Ledger,
) -> Vec<Item> {
    let mut items = Vec::new();
    let empty = Facts::default();
    for (table, (proposal, _)) in proposals {
        let kept = facts.get(table).unwrap_or(&empty);
        for change in facts::changes(kept, proposal) {
            let key = proposed(&change.field);
            let mark = ledger.mark(table, &key);
            let check = ledger
                .checks(table, &key)
                .iter()
                .max_by_key(|c| c.at)
                .cloned();
            items.push(Item::Proposed {
                table: table.clone(),
                source: mark.map_or(Source::Drafted, |m| m.source),
                by: mark.and_then(|m| m.by.clone()),
                evidence: mark.map_or_default(|m| m.evidence.clone()),
                check,
                change,
            });
        }
    }
    items
}

/// Kept facts whose newest check failed, and facts on columns gone.
fn kept_items(catalog: &Catalog, facts: &BTreeMap<Name, Facts>, ledger: &Ledger) -> Vec<Item> {
    let mut items = Vec::new();
    for (table, kept) in facts {
        for (field, words) in facts::fields(kept) {
            let checks = ledger.checks(table, &field.key());
            if let Some(check) = checks.iter().max_by_key(|c| c.at).filter(|c| !c.ok) {
                items.push(Item::Failed {
                    table: table.clone(),
                    field,
                    words,
                    check: check.clone(),
                });
            }
        }
        if let Some(t) = catalog.get(table) {
            for column in kept.gone_columns(t) {
                items.push(Item::Gone {
                    table: table.clone(),
                    column,
                });
            }
        }
    }
    items
}

/// Everything waiting for review: proposals a field at a time, then
/// failed checks, facts about gone columns, and what names, keys and the
/// person's queries suggest.
fn review(
    catalog: &Catalog,
    facts: &BTreeMap<Name, Facts>,
    proposals: &BTreeMap<Name, (Facts, Proposal)>,
    ledger: &Ledger,
    learned: &Learned,
) -> Vec<Item> {
    let empty = Facts::default();
    let mut items = proposed_items(facts, proposals, ledger);
    items.extend(kept_items(catalog, facts, ledger));
    let waiting = |table: &Name, field: &Field| {
        proposals
            .get(table)
            .is_some_and(|(p, _)| facts::fields(p).iter().any(|(f, _)| f == field))
    };
    let mut suggest = |table: &Name, add: &Facts, source: Source, evidence: Vec<Box<str>>| {
        let kept = facts.get(table).unwrap_or(&empty);
        let fresh = facts::changes(kept, &merged(kept, add));
        for change in fresh {
            let field = change.field;
            if ledger.mark(table, &dropped(&field)).is_some() || waiting(table, &field) {
                continue;
            }
            let one = only(add, &field);
            items.push(Item::Suggested {
                table: table.clone(),
                words: change.after.unwrap_or_default(),
                facts: one,
                field,
                source,
                evidence: evidence.clone(),
            });
        }
    };
    for join in &learned.joins {
        let add = Facts {
            joins: vec![Join {
                column: join.column.clone(),
                to: join.to.clone(),
                to_column: join.to_column.clone(),
                note: None,
            }],
            ..Facts::default()
        };
        let said = format!("Joined this way in {} of your queries", join.times);
        suggest(&join.table, &add, Source::Learned, vec![said.into()]);
    }
    for filter in &learned.filters {
        let why = format!("Left out in {} of your {} queries", filter.times, filter.of);
        let Some(line) = Line::cut(&why) else {
            continue;
        };
        let add = Facts {
            leave_out: vec![Filter {
                keep: filter.keep.clone(),
                why: line,
            }],
            ..Facts::default()
        };
        suggest(&filter.table, &add, Source::Learned, vec![why.into()]);
    }
    for table in catalog.tables() {
        let inferred = infer(table, catalog, facts.get(&table.name));
        if !inferred.is_empty() {
            suggest(
                &table.name,
                &inferred,
                Source::Inferred,
                vec!["Worked out on this Mac from the column's name, type, key or comment".into()],
            );
        }
    }
    items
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

/// Marks each of the database's terms not marked yet as told by the
/// person: the Glossary's Came from. Called with every write of the
/// database's facts.
pub fn note_terms(
    store: &mut Store,
    scope: Scope<'_>,
    facts: &DatabaseFacts,
    at: SystemTime,
) -> Result<(), Error> {
    let ledger = store.ledger(scope)?;
    let database = Ledger::database();
    let marks: Vec<(String, Mark)> = facts
        .terms
        .iter()
        .map(|t| format!("term:{}", t.name))
        .filter(|key| ledger.mark(&database, key).is_none())
        .map(|key| (key, Mark::new(Source::Told, at).by("you")))
        .collect();
    store.mark_facts(scope, &database, &marks)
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
    use sequelizer_context::facts::ColumnFacts;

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
    fn a_proposal_waits_a_field_at_a_time_and_a_dropped_suggestion_is_not_suggested_again() {
        let table = orders();
        let catalog = Catalog::default();
        let facts = BTreeMap::new();
        let proposals = BTreeMap::from([(
            table.clone(),
            (
                proposal(),
                Proposal {
                    base: None,
                    text: proposal().to_yaml().into(),
                    why: "Drafted".into(),
                    at: SystemTime::now(),
                },
            ),
        )]);
        let items = review(
            &catalog,
            &facts,
            &proposals,
            &Ledger::default(),
            &Learned::default(),
        );
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|i| matches!(
            i,
            Item::Proposed {
                source: Source::Drafted,
                ..
            }
        )));

        // A learned join, once dropped, is not offered again.
        let learned = Learned {
            joins: vec![sequelizer_sql::LearnedJoin {
                table: table.clone(),
                column: "customer_id".into(),
                to: Name::new("shop", "customers"),
                to_column: "id".into(),
                times: 4,
            }],
            ..Learned::default()
        };
        let offered = review(
            &catalog,
            &facts,
            &BTreeMap::new(),
            &Ledger::default(),
            &learned,
        );
        assert_eq!(offered.len(), 1);
        let Item::Suggested { field, .. } = &offered[0] else {
            panic!("a suggestion: {offered:?}");
        };
        let mut store = Store::open_in_memory().unwrap();
        let no = Mark::new(Source::Told, SystemTime::now()).by("you");
        store
            .mark_facts(scope(), &table, &[(dropped(field), no)])
            .unwrap();
        let ledger = store.ledger(scope()).unwrap();
        assert_eq!(
            review(&catalog, &facts, &BTreeMap::new(), &ledger, &learned),
            []
        );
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
        note_terms(&mut store, scope(), &about, first).unwrap();
        note_terms(&mut store, scope(), &about, SystemTime::now()).unwrap();
        let ledger = store.ledger(scope()).unwrap();
        let mark = ledger.mark(&Ledger::database(), "term:sales").unwrap();
        assert_eq!((mark.source, mark.at), (Source::Told, first));
    }
}
