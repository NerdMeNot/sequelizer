//! A description being written: the tables, most used first, three at a
//! time once the first is in, each kept as soon as it is written and
//! checked; then the whole database in one more answer. It belongs to the
//! window, not the page: it goes on with the tab closed. Stopping keeps
//! what is done.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{AsyncApp, Context, SharedString, Task, WeakEntity};
use sequelizer_ai::{Cause, Trouble};
use sequelizer_context::against::{looks, refutes};
use sequelizer_context::atlas::probes;
use sequelizer_context::facts::{self, Ask, Facts, Field, WholeFrom};
use sequelizer_context::meaning::{ColumnLine, settle};
use sequelizer_context::{Catalog, Name, Table, atlas};
use sequelizer_store::{Error, Store};

use super::data::{self, Says, Written};
use super::kept::Place;
use super::{CLOSED, Known, Meaning};
use crate::local::Local;
use crate::shell::assistant::Assistant;
use crate::shell::assistant::draft::{self, DraftAsk};

/// Tables written at once: enough to be quick, few enough that a
/// provider's limits and the server's reads aren't noticed.
const AT_ONCE: usize = 3;
/// With nothing written after this many failures, it stops by itself.
const GIVES_UP: usize = 2;

/// Where a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Reading the person's own queries.
    Queries,
    /// Tables being written and checked.
    Tables,
    /// The whole database, and what only a person would know.
    Whole,
}

pub(super) struct Run {
    /// Tells a stopped run's writers from this one's.
    id: u64,
    pub step: Step,
    /// Whether the database as a whole is described after its tables.
    whole: bool,
    pub catalog: Arc<Catalog>,
    /// Most used first; those before `next` were taken.
    pub tables: Vec<Name>,
    next: usize,
    pub writing: Vec<Name>,
    pub done: usize,
    /// Lines written and kept.
    pub lines: usize,
    missed: Vec<(Name, Trouble)>,
    pub tokens: u64,
    /// Personal columns skipped, and lines the data bore out.
    pub withheld: usize,
    pub held: usize,
    pub values: bool,
    /// How many of the person's queries were read, once they were.
    pub statements: Option<usize>,
    queries: BTreeMap<Name, String>,
    unexplained: Vec<String>,
    /// The table just written.
    pub last: Option<(Name, Vec<ColumnLine>)>,
    /// Held so closing the window ends them.
    workers: Vec<Task<()>>,
}

impl Run {
    /// Tables written, or tried.
    pub const fn tried(&self) -> usize {
        self.done + self.missed.len()
    }

    /// How far it is, 0 to 1.
    pub fn share(&self) -> f32 {
        let of = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        crate::units::fraction(of(self.tried()), of(self.tables.len()))
    }

    /// What wasn't described, in a line.
    fn missed_words(&self) -> Option<SharedString> {
        let (first, trouble) = self.missed.first()?;
        Some(match self.missed.len() {
            1 => format!(
                "{first} wasn't described: {}. {}",
                trouble.said, trouble.fix
            )
            .into(),
            n => format!(
                "{n} tables weren't described. {first}: {}. {}",
                trouble.said, trouble.fix
            )
            .into(),
        })
    }
}

/// One table to write.
struct Job {
    table: Table,
    ask: DraftAsk,
    /// How the run was set up, for what the lines say they came from.
    values: bool,
    environment: Box<str>,
    model: Option<Box<str>>,
}

/// What came of one table.
struct Done {
    lines: Vec<ColumnLine>,
    tokens: u64,
    withheld: usize,
    held: usize,
    unexplained: Vec<String>,
}

impl Meaning {
    /// The tables the setup would describe.
    pub(super) fn chosen(&self) -> Vec<Name> {
        let (Some(known), Some(setup)) = (&self.known, &self.setup) else {
            return Vec::new();
        };
        known
            .schemas
            .iter()
            .filter(|schema| setup.ticks(schema))
            .flat_map(|schema| schema.tables.iter().cloned())
            .collect()
    }

    /// Whether a few values are read and sent, as set up.
    pub(super) fn sends_values(&self) -> bool {
        let allowed = self.known.as_ref().is_some_and(|k| k.values.is_ok());
        let picked = self.setup.as_ref().and_then(|s| s.values).unwrap_or(true);
        allowed && picked
    }

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        let (tables, values) = (self.chosen(), self.sends_values());
        self.begin(tables, values, true, cx);
    }

    /// Describes only `tables`, those that are new or changed; a few
    /// values go where they may.
    pub(in crate::shell) fn describe_new(&mut self, tables: Vec<Name>, cx: &mut Context<Self>) {
        if self.can_describe(cx) {
            let values = self.known.as_ref().is_some_and(|k| k.values.is_ok());
            self.begin(tables, values, false, cx);
        }
    }

    /// Whether a description could start now: AI is on, a model answers,
    /// and none is being written.
    pub(in crate::shell) fn can_describe(&self, cx: &gpui::App) -> bool {
        let answers = self.known.as_ref().is_some_and(|k| k.model.is_some());
        answers && self.run.is_none() && self.catalog.is_some() && self.ai_on(cx)
    }

    /// Starts writing `tables`, then the database as a `whole` or not.
    fn begin(&mut self, mut tables: Vec<Name>, values: bool, whole: bool, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog.as_ref().map(Arc::clone) else {
            return;
        };
        if tables.is_empty() || self.known.as_ref().is_none_or(|k| k.model.is_none()) {
            return;
        }
        // What people read most is worth having first.
        tables.sort_by_key(|name| {
            let weight = catalog.get(name).map(|t| (t.uses, t.row_estimate));
            std::cmp::Reverse(weight)
        });
        self.setup = None;
        self.missed = None;
        self.failed = None;
        self.runs += 1;
        self.run = Some(Run {
            id: self.runs,
            step: Step::Queries,
            whole,
            catalog: Arc::clone(&catalog),
            tables,
            next: 0,
            writing: Vec::new(),
            done: 0,
            lines: 0,
            missed: Vec::new(),
            tokens: 0,
            withheld: 0,
            held: 0,
            values,
            statements: None,
            queries: BTreeMap::new(),
            unexplained: Vec::new(),
            last: None,
            workers: Vec::new(),
        });
        self.step_on(
            move |store, place| data::queries(store, place, &catalog, values),
            |meaning, (queries, statements), cx| {
                if let Some(run) = &mut meaning.run {
                    run.queries = queries;
                    run.statements = Some(statements);
                    run.step = Step::Tables;
                }
                meaning.hire(cx);
            },
            cx,
        );
        cx.notify();
    }

    /// Runs `job` on the store's thread for the run under way, then `then`,
    /// unless that run is over. Where it fails the run ends, and says so:
    /// left standing, it would keep any other from starting.
    pub(in crate::shell) fn step_on<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Store, &Place) -> Result<T, Error> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        let Some(id) = self.run.as_ref().map(|run| run.id) else {
            return;
        };
        self.kept(
            job,
            move |meaning, kept, cx| {
                if meaning.run.as_ref().is_none_or(|run| run.id != id) {
                    return;
                }
                match kept {
                    Ok(value) => then(meaning, value, cx),
                    Err(why) => {
                        meaning.end(cx);
                        meaning.failed = Some(why);
                    }
                }
            },
            cx,
        );
    }

    /// Ends the run, keeping what is done: every table is in, or Stop was
    /// pressed. What is still being written is let go when it comes.
    pub(super) fn end(&mut self, cx: &mut Context<Self>) {
        if let Some(run) = self.run.take() {
            self.missed = run.missed_words();
            // Started on the page: what it would change is what comes next.
            self.review_next = run.whole && !self.waiting.is_told();
            self.note_ended(&run);
            for worker in run.workers {
                // On purpose: a read under way still reaches the audit log,
                // and the writer ends by itself, its run being gone.
                worker.detach();
            }
        }
        self.changed(cx);
        cx.notify();
    }

    /// Starts writers: one, so the AI's connection is opened once, then
    /// the rest.
    fn hire(&mut self, cx: &Context<Self>) {
        let Some(run) = &mut self.run else {
            return;
        };
        let id = run.id;
        let wanted = if run.done == 0 { 1 } else { AT_ONCE };
        while run.workers.len() < wanted {
            run.workers.push(cx.spawn(async move |meaning, cx| {
                while let Some((job, assistant)) = meaning
                    .update(cx, |m, cx| m.next_job(id, cx))
                    .ok()
                    .flatten()
                {
                    let name = job.table.name.clone();
                    let done = describe(&assistant, &meaning, job, Some(id), cx).await;
                    if meaning
                        .update(cx, |m, cx| m.wrote(id, &name, done, cx))
                        .is_err()
                    {
                        return;
                    }
                }
            }));
        }
    }

    fn next_job(
        &mut self,
        id: u64,
        cx: &mut Context<Self>,
    ) -> Option<(Job, WeakEntity<Assistant>)> {
        let run = self.run.as_mut().filter(|run| run.id == id)?;
        let table = loop {
            let name = run.tables.get(run.next)?;
            run.next += 1;
            // Copied out: the catalog may be read again meanwhile.
            if let Some(table) = run.catalog.get(name) {
                break table.clone();
            }
        };
        run.writing.push(table.name.clone());
        let queries = run.queries.get(&table.name).cloned().unwrap_or_default();
        let values = run.values;
        cx.notify();
        // A weak handle is a cheap reference.
        Some((self.job(table, queries, values), self.assistant.clone()))
    }

    /// One table to write, with what is known of it now.
    fn job(&self, table: Table, queries: String, values: bool) -> Job {
        let known = self.known.as_ref();
        Job {
            ask: DraftAsk {
                current: known.and_then(|k| k.current(&table.name)),
                // The model's own copy: the job checks against the other.
                table: table.clone(),
                values,
                note: None,
                whole_table: Some(queries.into()),
            },
            table,
            values,
            environment: self.environment(),
            model: known.and_then(|k| k.model.clone()),
        }
    }

    /// Describes one table, as a run does each: for its Meaning tab, or
    /// a conversation. The tokens it took.
    pub(in crate::shell) fn describe_one(
        &self,
        name: &Name,
        cx: &Context<Self>,
    ) -> Task<Result<u64, Trouble>> {
        let values = self.known.as_ref().is_some_and(|k| k.values.is_ok());
        // The task's own copies.
        let found = self
            .catalog
            .as_ref()
            .and_then(|catalog| Some((Arc::clone(catalog), catalog.get(name)?.clone())));
        let Some((catalog, table)) = found else {
            return Task::ready(Err(Trouble::new(
                "This table isn't in the list read last",
                "Refresh the explorer and try again.",
            )));
        };
        let place = self.place.clone();
        let reading = cx
            .global::<Local>()
            .ask(move |store| data::queries(store, &place, &catalog, values));
        // A weak handle is a cheap reference.
        let assistant = self.assistant.clone();
        cx.spawn(async move |meaning, cx| {
            // Without the queries the table is still described.
            let queries = reading.await.and_then(Result::ok);
            let queries = queries.and_then(|(mut lines, _)| lines.remove(&table.name));
            let job = meaning
                .read_with(cx, |m, _| m.job(table, queries.unwrap_or_default(), values))
                .map_err(|_| Trouble::new(CLOSED, ""))?;
            let done = describe(&assistant, &meaning, job, None, cx).await?;
            meaning.update(cx, Self::changed).ok();
            Ok(done.tokens)
        })
    }

    /// The environment's name, where something can be said of it alone.
    pub(super) fn alone(&self) -> Option<Box<str>> {
        self.place.alone().map(|here| here.name.clone())
    }

    /// A job's own copy of where the facts are kept.
    pub(super) fn place(&self) -> Place {
        self.place.clone()
    }

    /// The database's name, typed to let the AI do more on a protected
    /// environment.
    pub(super) fn database_name(&self) -> SharedString {
        self.place.database.to_string().into()
    }

    pub(super) fn is_protected(&self) -> bool {
        self.place
            .environment
            .as_ref()
            .is_some_and(sequelizer_store::Environment::is_protected)
    }

    pub(super) fn environment(&self) -> Box<str> {
        self.place
            .environment
            .as_ref()
            .map_or_else(|| "this connection".into(), |e| e.name.clone())
    }

    /// A table came back, kept or not.
    fn wrote(&mut self, id: u64, name: &Name, done: Result<Done, Trouble>, cx: &mut Context<Self>) {
        let Some(run) = self.run.as_mut().filter(|run| run.id == id) else {
            return;
        };
        run.writing.retain(|writing| writing != name);
        match done {
            Ok(done) => {
                run.done += 1;
                run.lines += done.lines.len();
                run.tokens += done.tokens;
                run.withheld += done.withheld;
                run.held += done.held;
                run.unexplained.extend(done.unexplained);
                run.last = Some((name.clone(), done.lines));
            }
            Err(trouble) => run.missed.push((name.clone(), trouble)),
        }
        // No model, no key, or the month's limit: no use going on.
        let keyless = run
            .missed
            .first()
            .is_some_and(|(_, trouble)| trouble.cause == Cause::Key);
        let hopeless = run.done == 0 && (keyless || run.missed.len() >= GIVES_UP);
        let written = run.next >= run.tables.len() && run.writing.is_empty();
        let nothing_after = run.done == 0 || !run.whole;
        if hopeless || (written && nothing_after) {
            self.end(cx);
        } else if written {
            self.whole(cx);
        } else {
            self.hire(cx);
        }
        cx.notify();
    }

    /// Every table is in: the database as a whole, read afresh first so
    /// it is told what was kept.
    fn whole(&mut self, cx: &Context<Self>) {
        let Some(run) = &mut self.run else {
            return;
        };
        if run.step == Step::Whole {
            return;
        }
        run.step = Step::Whole;
        let catalog = Arc::clone(&run.catalog);
        self.step_on(
            move |store, place| data::read(store, place, Some(catalog)),
            |meaning, known, cx| {
                meaning.known = Some(known);
                meaning.ask_whole(cx);
            },
            cx,
        );
    }

    fn ask_whole(&mut self, cx: &Context<Self>) {
        let (Some(run), Some(known)) = (&self.run, &self.known) else {
            return;
        };
        let preamble = preamble(&self.place.database, known, &run.unexplained, None);
        let catalog = Arc::clone(&run.catalog);
        let model = known.model.clone();
        // A weak handle is a cheap reference.
        let assistant = self.assistant.clone();
        let id = run.id;
        let task = cx.spawn(async move |meaning, cx| {
            let question = "Describe the whole database now, as YAML in the shape given, and \
                            nothing else.";
            let answer = draft::write(&assistant, preamble, question, cx).await;
            meaning
                .update(cx, |meaning, cx| {
                    if meaning.run.as_ref().is_none_or(|run| run.id != id) {
                        return;
                    }
                    let read = answer.and_then(|(text, _)| {
                        facts::read_whole(&text, &catalog)
                            .map(|whole| (whole, text))
                            .map_err(|error| Trouble::new("The model's answer couldn't be read", error.to_string()))
                    });
                    match read {
                        Ok((whole, text)) => meaning.step_on(
                            move |store, place| {
                                data::keep_whole(store, place, &whole, &Says::Ai(model, text))
                            },
                            |meaning, _, cx| meaning.end(cx),
                            cx,
                        ),
                        // The tables are kept: only this is missing.
                        Err(trouble) => {
                            meaning.end(cx);
                            meaning.missed = Some(
                                format!(
                                    "The tables are described, but not the database as a whole: {}. {}",
                                    trouble.said, trouble.fix
                                )
                                .into(),
                            );
                        }
                    }
                })
                .ok();
        });
        if let Some(run) = &mut self.run {
            run.workers.push(task);
        }
    }
}

/// What the model is told of the whole database.
pub(super) fn preamble(
    database: &str,
    known: &Known,
    unexplained: &[String],
    note: Option<&str>,
) -> String {
    let empty = Facts::default();
    let catalog = known.catalog.as_deref();
    // Only what the AI may be told of here.
    let tables: Vec<(&Table, &Facts)> = known
        .schemas
        .iter()
        .flat_map(|schema| &schema.tables)
        .filter_map(|name| Some((catalog?.get(name)?, name)))
        .map(|(table, name)| (table, known.facts.get(name).unwrap_or(&empty)))
        .filter(|(_, facts)| note.is_some() || !facts.is_empty())
        .collect();
    let answered: Vec<&str> = known
        .ledger
        .marks()
        .filter_map(|(_, key, _)| key.strip_prefix(Ask::KEY))
        .collect();
    facts::whole_preamble(&WholeFrom {
        database,
        tables: &tables,
        current: &known.database,
        unexplained,
        answered: &answered,
        note,
    })
}

/// `facts` without the rules on which rows count that would leave out most
/// of them: that is a definition someone may ask for, not rows to ignore.
async fn counted(
    assistant: &WeakEntity<Assistant>,
    table: &Table,
    facts: Facts,
    cx: &mut AsyncApp,
) -> Facts {
    let nothing = Facts::default();
    let rules = looks(table, &nothing, &facts)
        .into_iter()
        .filter(|look| matches!(look.field, Field::LeaveOut(_)));
    let mut kept = facts;
    for look in rules {
        if let Some(seen) = draft::check(assistant, &table.name, &look.probe, cx).await
            && !refutes(&look, &nothing, &kept, &seen).is_empty()
        {
            kept = atlas::without(&kept, &look.field);
        }
    }
    kept
}

/// Writes one table, checks what it can against the data, and keeps it,
/// unless the `run` it was for has stopped.
async fn describe(
    assistant: &WeakEntity<Assistant>,
    meaning: &WeakEntity<Meaning>,
    job: Job,
    run: Option<u64>,
    cx: &mut AsyncApp,
) -> Result<Done, Trouble> {
    let drafted = draft::describe(assistant, job.ask, cx).await?;
    let name = &job.table.name;
    let mut facts = drafted.facts;
    let mut held = Vec::new();
    let mut unexplained = Vec::new();
    let planned = if job.values {
        probes(&facts)
    } else {
        Vec::new()
    };
    for check in planned {
        // A check that can't run (a timeout, a withheld column) leaves
        // its facts unchecked.
        let Some(seen) = draft::check(assistant, name, &check.probe, cx).await else {
            continue;
        };
        let settled = settle(name, &facts, &check, &seen);
        held.extend(settled.held);
        unexplained.extend(settled.unexplained);
        facts = settled
            .refuted
            .iter()
            .fold(facts, |facts, field| atlas::without(&facts, field));
    }
    if job.values {
        facts = counted(assistant, &job.table, facts, cx).await;
    }
    let count = held.len();
    let written = Written {
        table: job.table,
        draft: facts,
        held,
        from: if job.values {
            format!("Its columns and a few rows on {}", job.environment).into()
        } else {
            "Its names, types, keys and comments".into()
        },
        model: job.model,
        environment: job.environment,
    };
    let keeping = meaning
        .read_with(cx, |meaning, cx| {
            // Stopped meanwhile: let go.
            if run.is_some() && meaning.run.as_ref().map(|now| now.id) != run {
                return None;
            }
            // The job's own copy of where.
            let place = meaning.place.clone();
            Some(
                cx.global::<Local>()
                    .ask(move |store| data::keep_table(store, &place, &written)),
            )
        })
        .ok()
        .flatten()
        .ok_or_else(|| Trouble::new("Stopped", ""))?;
    let lines = keeping
        .await
        .ok_or_else(|| Trouble::new(CLOSED, ""))?
        .map_err(|error| Trouble::new("Not kept", error.to_string()))?;
    Ok(Done {
        lines,
        tokens: drafted.tokens,
        withheld: drafted.withheld,
        held: count,
        unexplained,
    })
}
