//! What Meaning shows and keeps, each one job on the store's thread:
//! what is known about the database, what the person's own queries teach
//! a description, and every write with where it came from.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::SystemTime;

use sequelizer_context::against::{self, Objection};
use sequelizer_context::atlas::{Check, Ledger, Mark, Source};
use sequelizer_context::facts::{
    self, Ask, DatabaseFacts, Facts, Field, Reply, SchemaFacts, Watch, Whole,
};
use sequelizer_context::fits::{self, Choice};
use sequelizer_context::history::{self, Known as Text, LineChange};
use sequelizer_context::meaning::{self, ColumnEdit, ColumnLine};
use sequelizer_context::renamed::{self as rename, Names};
use sequelizer_context::{Catalog, Name, Table, knowledge};
use sequelizer_engine::{AiAccess, AiScope, Protection};
use sequelizer_store::{Actor, Audit, ConnectionAi, Error, Scope, Store, Write};

use super::fit::{self, Compared, keep_here};
use super::renamed::{self, Renames};
use super::steps::{ANSWERED, EDITED, REMOVED, SAID};
use super::waiting::{self, Proposing, Waiting};
use crate::ai::{self, Answers};
use crate::shell::meaning::kept::{Place, learned, members, sorted};

/// What History says of a description.
pub(super) const BY_AI: &str = "Described by AI";

/// Rows a table's sample holds at most, for the estimate.
const SAMPLE: u16 = 20;
/// Tokens a description writes: about this many a column, and a table.
const PER_COLUMN: u64 = 25;
const PER_TABLE: u64 = 60;

/// One schema, as the setup lists it.
pub(super) struct Schema {
    pub name: Box<str>,
    pub tables: Vec<Name>,
    /// Why it is left out unless ticked.
    pub aside: Option<&'static str>,
    /// About how many tokens it takes from names alone, and what a few
    /// values add.
    pub tokens: u64,
    pub values: u64,
}

/// What is known about the database.
pub(super) struct Known {
    /// `None` until the window has read it once.
    pub catalog: Option<Arc<Catalog>>,
    pub schemas: Vec<Schema>,
    pub facts: BTreeMap<Name, Facts>,
    /// Notes on tables from before facts existed, as they were written.
    pub prose: BTreeMap<Name, Box<str>>,
    pub holds: BTreeMap<Box<str>, SchemaFacts>,
    pub database: DatabaseFacts,
    pub ledger: Ledger,
    /// What only a person would know, not answered yet.
    pub asks: Vec<Ask>,
    /// Changes that wait for a person, the database's own first.
    pub waiting: Vec<Waiting>,
    /// Whether anything was ever written: History has something to show.
    pub past: bool,
    /// The model answers use, as `vendor/model`.
    pub model: Option<Box<str>>,
    /// The provider chosen, where its key isn't here: then no model.
    pub keyless: Option<&'static str>,
    /// How it fits this environment.
    pub compared: Compared,
    /// Columns that look renamed, and those that were.
    pub renames: Renames,
    /// The environments that share it, in pipeline order.
    pub environments: Vec<Box<str>>,
    /// Whether a few values may be read and sent here, or why not.
    pub values: Result<(), &'static str>,
}

/// How much is described, and since when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Described {
    pub tables: usize,
    pub columns: usize,
    pub of: usize,
    /// When the AI last wrote something; `None` when only people did.
    pub by_ai: Option<SystemTime>,
}

impl Known {
    /// What is known of a table, as the model is given it to work from:
    /// its facts, or the notes written before facts existed.
    pub fn current(&self, name: &Name) -> Option<Box<str>> {
        let facts = self.facts.get(name).map(|facts| facts.to_yaml().into());
        facts.or_else(|| self.prose.get(name).cloned())
    }

    /// How many lines wait for a person.
    pub fn waits(&self) -> usize {
        self.waiting.iter().map(|text| text.lines.len()).sum()
    }

    /// `None` while nothing is described.
    pub fn described(&self) -> Option<Described> {
        let catalog = self.catalog.as_ref()?;
        let counted = self
            .facts
            .iter()
            .filter(|(_, facts)| !facts.is_empty())
            .filter_map(|(name, facts)| Some((catalog.get(name)?, facts)))
            .fold((0, 0, 0), |(tables, columns, of), (table, facts)| {
                let said = table
                    .columns
                    .iter()
                    .filter(|c| facts.column(&c.name).is_some_and(|c| !c.is_empty()))
                    .count();
                (tables + 1, columns + said, of + table.columns.len())
            });
        let (tables, columns, of) = counted;
        (tables > 0 || !self.database.about.is_empty()).then(|| Described {
            tables,
            columns,
            of,
            by_ai: self
                .ledger
                .marks()
                .filter(|(_, key, mark)| {
                    mark.source == Source::Drafted && !key.starts_with("proposed:")
                })
                .map(|(_, _, mark)| mark.at)
                .max(),
        })
    }
}

/// The setting that keeps the last description's questions.
fn asks_key(place: &Place) -> String {
    format!("meaning.asks:{}/{}", place.key.0, place.key.1)
}

/// The facts kept in `text`; none in a text that isn't facts.
fn facts_in(text: Option<&str>) -> Facts {
    text.and_then(|text| facts::read_table(text).ok())
        .unwrap_or_default()
}

pub(super) fn read(
    store: &Store,
    place: &Place,
    catalog: Option<Arc<Catalog>>,
) -> Result<Known, Error> {
    let scope = place.scope();
    let written = store.all_knowledge(scope)?;
    let (facts, holds, database) = sorted(&written);
    let ledger = store.ledger(scope)?;
    let (facts, ledger, names) = match &catalog {
        Some(catalog) => fit::under_names(facts, ledger, catalog),
        None => (facts, ledger, Names::default()),
    };
    let waiting = waiting::read(store, scope, &written, &names)?;
    let prose = written
        .into_iter()
        .filter(|w| !w.text.trim().is_empty() && !facts::is_facts(&w.text))
        .filter_map(|w| Some((w.table?, w.text)))
        .filter(|(name, _)| !name.table.is_empty())
        .collect();
    let (access, ai) = rights(store, place)?;
    let (model, keyless) = match ai::who_answers(store)? {
        Answers::By(model, _) => (Some(model), None),
        Answers::NoKey(vendor) => (None, Some(vendor)),
        Answers::Nobody => (None, None),
    };
    let asks = match (&catalog, store.setting(&asks_key(place))?) {
        (Some(catalog), Some(text)) => facts::read_whole(&text, catalog)
            .unwrap_or_default()
            .asks
            .into_iter()
            .filter(|ask| ledger.mark(&ask.table, &ask.key()).is_none())
            .collect(),
        _ => Vec::new(),
    };
    let compared = fit::read(store, place, catalog.as_ref(), &facts, (&ledger, &names))?;
    let renames = match &catalog {
        Some(catalog) => renamed::read(store, place, catalog, &facts, &ledger)?,
        None => Renames::default(),
    };
    let schemas = catalog
        .as_deref()
        .map_or_else(Vec::new, |catalog| schemas(catalog, &facts, &ai.scope));
    Ok(Known {
        catalog,
        schemas,
        facts,
        prose,
        holds,
        database,
        ledger,
        asks,
        waiting,
        past: !store.knowledge_history(scope, 1)?.is_empty(),
        model,
        keyless,
        compared,
        renames,
        environments: environments(store, place)?,
        values: if access == AiAccess::SuggestOnly {
            Err("The AI may not read rows here")
        } else if ai.privacy.sample_rows == 0 {
            Err("Set to send no rows from here")
        } else {
            Ok(())
        },
    })
}

/// The names of the environments the database is on, in pipeline order.
fn environments(store: &Store, place: &Place) -> Result<Vec<Box<str>>, Error> {
    let Some((group, _)) = place.group else {
        return Ok(Vec::new());
    };
    let on: Vec<i64> = store
        .connections()?
        .iter()
        .filter(|c| c.group.id == group)
        .map(|c| c.environment.id)
        .collect();
    let all = store.environments()?.into_iter();
    Ok(all.filter(|e| on.contains(&e.id)).map(|e| e.name).collect())
}

/// How far the AI may go on this window's connection, as kept now.
fn rights(store: &Store, place: &Place) -> Result<(AiAccess, ConnectionAi), Error> {
    let protection = place
        .environment
        .as_ref()
        .map_or(Protection::Protected, |e| e.protection);
    match place.group {
        Some((_, me)) => {
            let access = store
                .connections()?
                .iter()
                .find(|c| c.id == me)
                .map_or(AiAccess::SuggestOnly, |c| c.ai_access);
            Ok((access, store.connection_ai(me, protection)?))
        }
        None => Ok((
            AiAccess::default_for(protection),
            ConnectionAi::default_for(protection),
        )),
    }
}

/// The schemas the AI may be told of, each with its tables.
fn schemas(catalog: &Catalog, facts: &BTreeMap<Name, Facts>, scope: &AiScope) -> Vec<Schema> {
    let mut by_name: BTreeMap<&str, Schema> = BTreeMap::new();
    let allowed = catalog
        .tables()
        .iter()
        .filter(|t| scope.allows(&t.name.schema, &t.name.table));
    for table in allowed {
        let name = &*table.name.schema;
        let schema = by_name.entry(name).or_insert_with(|| Schema {
            name: name.into(),
            tables: Vec::new(),
            aside: meaning::set_aside(name),
            tokens: 0,
            values: 0,
        });
        let current = facts.get(&table.name).map_or_default(Facts::to_yaml);
        let columns = u64::try_from(table.columns.len()).unwrap_or(u64::MAX);
        let read = estimate(table, &current, None);
        schema.values += estimate(table, &current, Some(SAMPLE)).saturating_sub(read);
        schema.tokens += read + columns.saturating_mul(PER_COLUMN) + PER_TABLE;
        schema.tables.push(table.name.clone());
    }
    let mut all: Vec<Schema> = by_name.into_values().collect();
    // Every schema set aside would leave nothing to describe.
    if all.iter().all(|s| s.aside.is_some()) {
        for schema in &mut all {
            schema.aside = None;
        }
    }
    all
}

/// How the person's own queries read each table, a line each, and how
/// many queries there were. What a filter compares with is data: only
/// said when `values` may be sent.
pub(super) fn queries(
    store: &Store,
    place: &Place,
    catalog: &Catalog,
    values: bool,
) -> Result<(BTreeMap<Name, String>, usize), Error> {
    let (_, ai) = rights(store, place)?;
    if !ai.privacy.query_text {
        return Ok((BTreeMap::new(), 0));
    }
    let members = members(store, place)?;
    let (learned, statements) = learned(store, place, &members, catalog)?;
    let mut lines: BTreeMap<Name, String> = BTreeMap::new();
    let joins = learned.joins.into_iter().map(|join| {
        let line = format!(
            "- {} joins {}.{}, in {} queries\n",
            join.column, join.to, join.to_column, join.times
        );
        (join.table, line)
    });
    let filters = learned
        .filters
        .into_iter()
        .filter(|_| values)
        .map(|filter| {
            let line = format!(
                "- keep only rows where {}, in {} of {} queries\n",
                filter.keep, filter.times, filter.of
            );
            (filter.table, line)
        });
    for (table, line) in joins.chain(filters) {
        lines.entry(table).or_default().push_str(&line);
    }
    Ok((lines, statements))
}

/// One table's description, ready to keep.
pub(super) struct Written {
    pub table: Table,
    pub draft: Facts,
    /// Facts the data bore out, and what was seen.
    pub held: Vec<(Field, String)>,
    /// What it was written from: "The catalog and 20 rows on Staging".
    pub from: Box<str>,
    pub model: Option<Box<str>>,
    pub environment: Box<str>,
}

/// Keeps what a table's description adds at once, and leaves what it would
/// change waiting: its lines as they now stand.
pub(super) fn keep_table(
    store: &mut Store,
    place: &Place,
    written: &Written,
) -> Result<Vec<ColumnLine>, Error> {
    let scope = place.scope();
    let table = &written.table;
    let name = &table.name;
    let kept = store.knowledge(scope, Some(name))?;
    let kept = facts_in(kept.as_ref().map(|k| &*k.text));
    let names = Names::of_table(&kept, table);
    let before = names.facts(name, &kept);
    let ledger = names.ledger(&store.ledger(scope)?);
    let wanted = meaning::described(table, &before, &written.draft, &ledger);
    let (was, wanted) = (Text::Table(before), Text::Table(wanted));
    let after = waiting::only_added(&was, &wanted);
    let changes = !history::between(&was, &after).is_empty();
    let waits = history::between(&after, &wanted);
    let (after, wanted) = (waiting::facts_of(after), waiting::facts_of(wanted));
    if changes {
        keep_here(
            store,
            place,
            name,
            Some(&knowledge::shape(table)),
            &after,
            (BY_AI, true),
        )?;
    }
    let at = SystemTime::now();
    let here = place.environment.as_ref().map(|e| e.id);
    let mark = || mark(written.model.as_deref(), &written.from, at).on(here);
    let kept_key = |key: &str| names.kept_key(name, key);
    let held = |keys: &BTreeSet<String>| -> Vec<(String, Check)> {
        let ours = written.held.iter().filter(|(f, _)| keys.contains(&f.key()));
        ours.map(|(field, note)| {
            let check = Check {
                environment: written.environment.clone(),
                at,
                ok: true,
                note: note.as_str().into(),
            };
            (kept_key(&field.key()), check)
        })
        .collect()
    };
    let proposed: BTreeSet<String> = waits.into_iter().map(|line| line.key).collect();
    // Everything of the AI's that stands was written again now; a
    // person's wasn't.
    let ledger = names.ledger(&store.ledger(scope)?);
    let ours: BTreeSet<String> = facts::fields(&after)
        .into_iter()
        .map(|(field, _)| field.key())
        .filter(|key| !proposed.contains(key))
        .filter(|key| {
            ledger
                .mark(name, key)
                .is_some_and(|mark| mark.source == Source::Drafted)
        })
        .collect();
    // What an older description's checks said no longer counts.
    let keys: Vec<String> = ours.iter().map(|key| kept_key(key)).collect();
    store.forget_marks(scope, name, &keys)?;
    let marks: Vec<(String, Mark)> = keys.into_iter().map(|key| (key, mark())).collect();
    store.mark_facts(scope, name, &marks)?;
    store.check_facts(scope, name, &held(&ours))?;
    let now = store.knowledge(scope, Some(name))?;
    let now = facts_in(now.as_ref().map(|k| &*k.text));
    waiting::propose(
        store,
        scope,
        Some(name),
        Proposing {
            to: Text::Table(rename::kept(&now, &wanted)),
            marks: proposed.iter().map(|key| (kept_key(key), mark())).collect(),
            checks: held(&proposed),
            // The text's own copy of what it was worked out from.
            why: written.from.clone(),
        },
    )?;
    let ledger = names.ledger(&store.ledger(scope)?);
    Ok(meaning::lines(table, &after, &ledger))
}

fn mark(model: Option<&str>, from: &str, at: SystemTime) -> Mark {
    let mark = Mark::new(Source::Drafted, at).with_evidence(vec![from.into()]);
    match model {
        Some(model) => mark.by(model),
        None => mark,
    }
}

/// Who says what a whole-database answer holds.
pub(super) enum Says {
    /// The AI (its model), with the answer's text, for its questions.
    Ai(Option<Box<str>>, String),
    /// A person, in these words.
    Person(Box<str>),
}

impl Says {
    const fn told(&self) -> bool {
        matches!(self, Self::Person(_))
    }

    /// What the history says of the change.
    fn what(&self) -> String {
        match self {
            Self::Ai(..) => BY_AI.to_owned(),
            Self::Person(words) => format!("{SAID}{words}"),
        }
    }

    fn mark(&self, at: SystemTime) -> Mark {
        match self {
            Self::Ai(model, _) => mark(model.as_deref(), "Its tables, as described", at),
            Self::Person(_) => Mark::new(Source::Told, at).by("you"),
        }
    }
}

/// Keeps what was said of the whole database. Says whether anything
/// changed.
pub(super) fn keep_whole(
    store: &mut Store,
    place: &Place,
    whole: &Whole,
    says: &Says,
) -> Result<bool, Error> {
    let scope = place.scope();
    let ledger = store.ledger(scope)?;
    let database = keep_database(store, scope, whole, says, &ledger)?;
    let schemas = keep_schemas(store, scope, whole, says, &ledger)?;
    if let Says::Ai(_, text) = says {
        store.set_setting(&asks_key(place), text)?;
    }
    Ok(database || schemas)
}

/// What the database is and the words people use for it.
fn keep_database(
    store: &mut Store,
    scope: Scope<'_>,
    whole: &Whole,
    says: &Says,
    ledger: &Ledger,
) -> Result<bool, Error> {
    let (before, after) = database_said(store, scope, whole, says, ledger)?;
    keep_text(store, scope, None, (before, after), says)
}

fn database_said(
    store: &Store,
    scope: Scope<'_>,
    whole: &Whole,
    says: &Says,
    ledger: &Ledger,
) -> Result<(Text, Text), Error> {
    let before = store
        .knowledge(scope, None)?
        .and_then(|k| facts::read_database(&k.text).ok())
        .unwrap_or_default();
    let after = meaning::whole_kept(&before, whole, ledger, says.told());
    Ok((Text::Database(before), Text::Database(after)))
}

/// What each schema holds.
fn keep_schemas(
    store: &mut Store,
    scope: Scope<'_>,
    whole: &Whole,
    says: &Says,
    ledger: &Ledger,
) -> Result<bool, Error> {
    let mut changed = false;
    for (name, before, after) in schemas_said(store, scope, whole, says, ledger)? {
        changed |= keep_text(store, scope, Some(&name), (before, after), says)?;
    }
    Ok(changed)
}

/// Each schema `whole` says something new of: before, and after.
fn schemas_said(
    store: &Store,
    scope: Scope<'_>,
    whole: &Whole,
    says: &Says,
    ledger: &Ledger,
) -> Result<Vec<(Name, Text, Text)>, Error> {
    let mut said = Vec::new();
    for (schema, holds) in &whole.schemas {
        let name = Name::new(schema, "");
        let kept = store
            .knowledge(scope, Some(&name))?
            .and_then(|k| facts::read_schema(&k.text).ok())
            .unwrap_or_default();
        let by_ai = ledger
            .mark(&name, HOLDS)
            .is_some_and(|m| m.source == Source::Drafted);
        let theirs = kept.holds.is_some() && !by_ai;
        if theirs && !says.told() {
            continue;
        }
        let after = SchemaFacts {
            holds: Some(holds.clone()),
            // The text put together owns its notes.
            ..kept.clone()
        };
        said.push((name, Text::Schema(kept), Text::Schema(after)));
    }
    Ok(said)
}

/// Keeps the database's text or a schema's as it was said: a person's
/// words whole, the AI's only where they add to it, the rest waiting.
/// Says whether the text changed.
fn keep_text(
    store: &mut Store,
    scope: Scope<'_>,
    about: Option<&Name>,
    (before, wanted): (Text, Text),
    says: &Says,
) -> Result<bool, Error> {
    let at = SystemTime::now();
    let added = (!says.told()).then(|| waiting::only_added(&before, &wanted));
    let after = added.as_ref().unwrap_or(&wanted);
    let marks = |lines: Vec<LineChange>| -> Vec<(String, Mark)> {
        let said = lines.into_iter().filter(|line| line.after.is_some());
        said.map(|line| (line.key, says.mark(at))).collect()
    };
    let lines = history::between(&before, after);
    let changed = !lines.is_empty();
    if changed {
        waiting::write(
            store,
            scope,
            about,
            Write {
                text: &after.to_text(),
                shape: None,
                by_ai: !says.told(),
                what: &says.what(),
                at,
            },
        )?;
        let database = Ledger::database();
        store.mark_facts(scope, about.unwrap_or(&database), &marks(lines))?;
    }
    if let Some(added) = &added {
        let marks = marks(history::between(added, &wanted));
        waiting::propose(
            store,
            scope,
            about,
            Proposing {
                to: wanted,
                marks,
                checks: Vec::new(),
                why: "What its tables hold".into(),
            },
        )?;
    }
    Ok(changed)
}

/// What a person's words would change of the database's own text and its
/// schemas', were they kept.
pub(super) fn whole_changes(
    store: &Store,
    place: &Place,
    whole: &Whole,
    says: &Says,
) -> Result<Vec<(Option<Name>, LineChange)>, Error> {
    let scope = place.scope();
    let ledger = store.ledger(scope)?;
    let (before, after) = database_said(store, scope, whole, says, &ledger)?;
    let database = history::between(&before, &after).into_iter();
    let mut lines: Vec<_> = database.map(|line| (None, line)).collect();
    for (name, before, after) in schemas_said(store, scope, whole, says, &ledger)? {
        let schema = history::between(&before, &after).into_iter();
        // Each line says where it is.
        lines.extend(schema.map(|line| (Some(name.clone()), line)));
    }
    Ok(lines)
}

/// The key of what a schema holds, with the schema's marks.
pub(super) const HOLDS: &str = "holds";

/// A table's facts now, and with a person's words worked in, under the
/// names here.
pub(super) fn reworded(
    store: &Store,
    place: &Place,
    table: &Table,
    draft: &Facts,
) -> Result<(Facts, Facts), Error> {
    let kept = store.knowledge(place.scope(), Some(&table.name))?;
    let before = rename::here(&facts_in(kept.as_ref().map(|k| &*k.text)), table);
    let after = meaning::reworded(&before, draft);
    Ok((before, after))
}

/// Keeps a table's facts with a person's words worked in, as theirs, but
/// for the fields `held` back. Says whether anything changed.
pub(super) fn keep_reworded(
    store: &mut Store,
    place: &Place,
    table: &Table,
    draft: &Facts,
    (words, held): (&str, &[Field]),
) -> Result<bool, Error> {
    let (before, after) = reworded(store, place, table, draft)?;
    let after = against::kept(&before, &after, held);
    if facts::changes(&before, &after).is_empty() {
        return Ok(false);
    }
    keep_here(
        store,
        place,
        &table.name,
        Some(&knowledge::shape(table)),
        &after,
        (&format!("{SAID}{words}"), false),
    )?;
    Ok(true)
}

/// A person's answer to a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) enum Answer {
    /// The choice at this place.
    Chose(usize),
    Said(Box<str>),
    DontKnow,
}

/// Keeps an answer as the person's, and that it was asked.
pub(super) fn keep_answer(
    store: &mut Store,
    place: &Place,
    ask: &Ask,
    answer: &Answer,
    table: Option<&Table>,
) -> Result<(), Error> {
    let scope = place.scope();
    let reply = match answer {
        Answer::Chose(at) => ask.choices.get(*at).map(Reply::Chose),
        Answer::Said(words) => Some(Reply::Said(words)),
        Answer::DontKnow => None,
    };
    if let Some(reply) = reply {
        let kept = store.knowledge(scope, Some(&ask.table))?;
        let kept = facts_in(kept.as_ref().map(|k| &*k.text));
        let before = table.map_or_else(|| kept.clone(), |table| rename::here(&kept, table));
        let shape = table.map(knowledge::shape);
        let after = ask.answered(&before, reply);
        if !facts::changes(&before, &after).is_empty() {
            let what = format!("{ANSWERED}{}", ask.ask);
            keep_here(
                store,
                place,
                &ask.table,
                shape.as_deref(),
                &after,
                (&what, false),
            )?;
        }
    }
    let asked = Mark::new(Source::Told, SystemTime::now()).by("you");
    store.mark_facts(scope, &ask.table, &[(ask.key(), asked)])
}

/// Keeps a word as the person wrote it, in place of the one called `was`;
/// without a `term`, that one goes.
pub(super) fn keep_word(
    store: &mut Store,
    place: &Place,
    was: Option<&str>,
    term: Option<facts::Term>,
) -> Result<(), Error> {
    let scope = place.scope();
    let at = SystemTime::now();
    let mut database = store
        .knowledge(scope, None)?
        .and_then(|k| facts::read_database(&k.text).ok())
        .unwrap_or_default();
    let terms = &mut database.terms;
    let old = was.and_then(|was| terms.iter().position(|t| t.name.as_str() == was));
    let what = match (&term, was) {
        (Some(term), _) if old.is_some() => format!("{EDITED}what {} means", term.name),
        (Some(term), _) => format!("{SAID}what {} means", term.name),
        (None, was) => format!("{REMOVED}the word {}", was.unwrap_or_default()),
    };
    let mark = term.as_ref().map(|term| {
        let told = Mark::new(Source::Told, at).by("you");
        (meaning::term_key(term), told)
    });
    match (old, term) {
        (Some(old), Some(term)) => {
            if let Some(kept) = terms.get_mut(old) {
                *kept = term;
            }
        }
        (Some(old), None) => {
            terms.remove(old);
        }
        (None, Some(term)) => terms.push(term),
        (None, None) => return Ok(()),
    }
    waiting::write(
        store,
        scope,
        None,
        Write {
            text: &database.to_yaml(),
            shape: None,
            by_ai: false,
            what: &what,
            at,
        },
    )?;
    let marks: Vec<_> = mark.into_iter().collect();
    store.mark_facts(scope, &Ledger::database(), &marks)
}

/// Keeps what the rows speak against, as the person said it: in its
/// place for this environment alone, or as any line of theirs.
pub(super) fn keep_mine(
    store: &mut Store,
    place: &Place,
    catalog: &Catalog,
    (objections, what): (&[Objection], &str),
    here_only: bool,
) -> Result<(), Error> {
    for objection in objections {
        let name = &objection.table;
        if let Some(here) = place.environment.as_ref().filter(|_| here_only) {
            // The choice owns what was said.
            let mine = Choice::Here(Box::new(objection.mine.clone()));
            let at = (place.scope(), here.id);
            fit::choose(store, at, catalog, (name, &objection.key), &mine)?;
            continue;
        }
        let kept = store.knowledge(place.scope(), Some(name))?;
        let kept = facts_in(kept.as_ref().map(|k| &*k.text));
        let table = catalog.get(name);
        let before = table.map_or_else(|| kept.clone(), |table| rename::here(&kept, table));
        let after = fits::instead(&before, &objection.key, &objection.mine);
        let shape = table.map(knowledge::shape);
        keep_here(store, place, name, shape.as_deref(), &after, (what, false))?;
    }
    Ok(())
}

/// A table's facts now, and with a column's line as a person edited it;
/// or what is wrong with it. Notes from before facts existed stay, as
/// warnings.
pub(super) fn edited(
    store: &Store,
    place: &Place,
    catalog: &Catalog,
    name: &Name,
    column: &str,
    edit: &ColumnEdit,
) -> Result<Result<(Facts, Facts), String>, Error> {
    let Some(table) = catalog.get(name) else {
        return Ok(Err(format!("{name} isn't in the list read last")));
    };
    let kept = store.knowledge(place.scope(), Some(name))?;
    let text = kept.as_ref().map_or("", |k| &*k.text);
    let before = if facts::is_facts(text) {
        rename::here(&facts_in(Some(text)), table)
    } else {
        text.lines()
            .filter_map(|line| Watch::from_words(line, table))
            .fold(Facts::default(), |facts, watch| facts.with_watch(watch))
    };
    let marked = before.column(column).is_some_and(|c| c.personal);
    let after = edit.kept(table, &before, column, catalog);
    Ok(after.map(|after| {
        // Unmarked for this environment alone, it stays marked for all.
        let after = if marked && place.alone().is_some() {
            after.marked_personal(column)
        } else {
            after
        };
        (before, after)
    }))
}

/// Keeps a column's line as a person edited it, but for the fields
/// `held` back; what it means and points to for this environment `alone`,
/// where that is asked. Says what is wrong with it when it can't be.
pub(super) fn keep_edit(
    store: &mut Store,
    place: &Place,
    catalog: &Catalog,
    (name, column): (&Name, &str),
    (edit, alone): (&ColumnEdit, bool),
    held: &[Field],
) -> Result<Result<(), String>, Error> {
    let (before, after) = match edited(store, place, catalog, name, column, edit)? {
        Ok(both) => both,
        Err(wrong) => return Ok(Err(wrong)),
    };
    let after = against::kept(&before, &after, held);
    keep_personal(
        store,
        place,
        catalog,
        (name, column),
        (&before, edit.personal),
    )?;
    let after = match place.alone() {
        Some(here) => {
            let at = (place.scope(), here.id);
            // What was said for here before gives way to this, unless this
            // is still being asked about.
            for key in fits::own_keys(column) {
                let asked = held.iter().any(|field| match field {
                    Field::Means(_) => key.starts_with("means:"),
                    Field::Join(..) => key.starts_with("joins:"),
                    _ => false,
                });
                if !asked {
                    fit::unchoose(store, at, catalog, (name, &key))?;
                }
            }
            if alone {
                for (key, said) in fits::only_here(&before, &after, column) {
                    let said = Choice::Here(Box::new(said));
                    fit::choose(store, at, catalog, (name, &key), &said)?;
                }
                // Marked personal, it is on every environment.
                let marked = after.column(column).is_some_and(|c| c.personal);
                if marked {
                    before.clone().marked_personal(column)
                } else {
                    before.clone()
                }
            } else {
                after
            }
        }
        None => after,
    };
    if !facts::changes(&before, &after).is_empty() {
        let shape = catalog.get(name).map(knowledge::shape);
        let what = format!("{EDITED}{column}");
        keep_here(store, place, name, shape.as_deref(), &after, (&what, false))?;
    }
    Ok(Ok(()))
}

/// Keeps whether `column`, marked personal for every environment, is on
/// this one. Letting the AI read it is noted in the audit log.
fn keep_personal(
    store: &Store,
    place: &Place,
    catalog: &Catalog,
    (name, column): (&Name, &str),
    (before, personal): (&Facts, Option<bool>),
) -> Result<(), Error> {
    let marked = before.column(column).is_some_and(|c| c.personal);
    // Neither marked nor unmarked by this edit, nothing changes.
    let (Some(here), Some(personal)) = (place.alone().filter(|_| marked), personal) else {
        return Ok(());
    };
    let (at, key) = ((place.scope(), here.id), fits::personal_key(column));
    if personal {
        return fit::unchoose(store, at, catalog, (name, &key));
    }
    fit::choose(store, at, catalog, (name, &key), &Choice::NotPersonal)?;
    store.audit(&Audit {
        scope: Scope {
            connection: &place.label,
            database: &place.database,
        },
        actor: Actor::Person,
        surface: sequelizer_engine::Surface::Work,
        sql: &format!("{name}.{column} isn't personal on {}", here.name),
        question: None,
        approved_by: None,
        outcome: "ok",
    })?;
    Ok(())
}

/// Lets go of what is known of `column`, which the table doesn't have.
pub(super) fn drop_column(
    store: &mut Store,
    place: &Place,
    name: &Name,
    column: &str,
) -> Result<(), Error> {
    let Some(kept) = store.knowledge(place.scope(), Some(name))? else {
        return Ok(());
    };
    let before = facts_in(Some(&kept.text));
    let after = before.without_column(column);
    let what = format!("{REMOVED}{column}");
    keep_here(
        store,
        place,
        name,
        kept.shape.as_deref(),
        &after,
        (&what, false),
    )
}

/// About how many tokens a draft sends: the preamble, and the rows at a
/// guessed eight tokens a value.
fn estimate(table: &Table, current: &str, rows: Option<u16>) -> u64 {
    let preamble = knowledge::draft_preamble(&knowledge::DraftFrom {
        table,
        current: Some(current),
        samples: None,
        environment: None,
        note: None,
        every_column: false,
        queries: None,
    });
    let base = u64::try_from(knowledge::tokens(&preamble)).unwrap_or(u64::MAX);
    let values = rows.map_or(0, |rows| {
        u64::from(rows) * u64::try_from(table.columns.len()).unwrap_or(u64::MAX) * 8
    });
    base.saturating_add(values)
}
