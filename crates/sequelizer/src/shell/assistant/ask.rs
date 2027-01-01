//! A question about what the data holds, answered in phases the person can
//! follow: the model reads it beside the tables and what is known, says how
//! it read each part and writes the query; code checks both; the person
//! sees the reading, changes what is wrong, and picks where it asked; the
//! query waits for Run. The rows come back to export or go on from; the
//! model reads them only where the connection's AI privacy sends rows, and
//! holds them against the question before it answers.
//!
//! Questions that aren't for figures (about the schema, SQL, an error, the
//! server) go to the assistant's usual loop instead.

mod flow;
pub(super) mod view;

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{AppContext as _, AsyncApp, Context, Entity, Subscription, WeakEntity};
use sequelizer_ai::{Gateway, Spend, Tool};
use sequelizer_context::ask::{self, Outcome, Reading, Source};
use sequelizer_context::atlas::Mark;
use sequelizer_context::facts::{self, DatabaseFacts, Facts};
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::Running;
use sequelizer_engine::chart::{Chart, Look, Rows};
use sequelizer_sql::behind::Made;
use sequelizer_store::{Actor, Scope, Write};

use super::{Assistant, Place, Rules};
use crate::charts::{Drawn, Listed};
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shell::meaning::kept::{Word, note_terms};
use crate::shell::meaning::waiting;
use crate::shell::questions::drill::Earlier;
use crate::shell::why::WhyView;

pub(super) use flow::{Beside, begin};

/// Where an answer read in phases has got to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    /// The model is reading the question.
    Reading,
    /// A part has several readings: the person picks.
    Choosing,
    /// A part matched nothing: the person says what it means, or leaves it out.
    Missing,
    Writing,
    Checking,
    /// Written and checked: waiting for Run.
    Ready,
    Running,
    /// The rows on its card are read again, as the person.
    Again,
    /// The rows are in; the model says what they answer.
    Summing,
    Done,
    Failed,
}

/// One step of the trail: what was done, how long it took, what it cost.
#[derive(Debug, Clone)]
pub(super) struct Step {
    pub(super) what: Box<str>,
    pub(super) ms: u64,
    pub(super) spend: Spend,
    /// What the model thought on the way, as far as its provider tells it.
    pub(super) thought: Box<str>,
    /// The server refused what was tried: `what` says why.
    pub(super) refused: bool,
    /// The stronger model takes over from here: `what` says why.
    pub(super) handed: bool,
}

/// What the cheaper of two models did, before the other took over.
#[derive(Debug, Clone)]
pub(super) struct First {
    pub(super) names: crate::ai::Names,
    pub(super) spend: Spend,
}

impl Step {
    pub(super) fn done(what: impl Into<Box<str>>, ms: u64) -> Self {
        Self {
            what: what.into(),
            ms,
            spend: Spend::default(),
            thought: Box::default(),
            refused: false,
            handed: false,
        }
    }

    pub(super) fn refused(why: impl Into<Box<str>>, ms: u64) -> Self {
        Self {
            refused: true,
            ..Self::done(why, ms)
        }
    }

    /// A step of the model's: what it thought and cost.
    pub(super) fn thinking(self, thought: &str, spend: Spend) -> Self {
        Self {
            thought: thought.trim().into(),
            spend,
            ..self
        }
    }
}

/// What is said once no query that works could be written.
pub(super) const GAVE_UP: &str = "I couldn't write a query that works for this.";

/// An answer that took this long is slow, and its card leads to Optimise.
pub(super) const SLOW_MS: u64 = 1_000;
/// How many questions before the last a follow-up is told of.
const ASKED: usize = 12;

/// The rows an answer's query returned.
#[derive(Debug, Clone)]
pub(super) struct Ran {
    /// Shared with the versions of the turn.
    pub(super) listed: Rc<Listed>,
    pub(super) more: bool,
    pub(super) withheld: Box<[Box<str>]>,
    pub(super) ms: u64,
    /// What the rows look like, decided once they're in.
    pub(super) shape: ask::shape::Shape,
    /// The rows as the chart that suits them; `None` where they stay a
    /// table, or are a few figures.
    pub(super) drawn: Option<Rc<Drawn>>,
    /// The same figures for the period before, when it was read.
    pub(super) before: Option<Before>,
    /// The person pressed Run.
    pub(super) by_you: bool,
    /// How many of the rows went to the model.
    pub(super) sent: usize,
}

/// A figure's period before: as a chip says it, and each column's value.
#[derive(Debug, Clone)]
pub(super) struct Before {
    pub(super) said: Box<str>,
    pub(super) values: Vec<Option<f64>>,
    /// The query that read it.
    pub(super) sql: Box<str>,
    /// What the answer's own period is called, and how many days each has.
    pub(super) now: Box<str>,
    pub(super) days: (i64, i64),
}

impl Before {
    pub(super) fn earlier(&self) -> Earlier {
        Earlier {
            sql: self.sql.to_string(),
            said: self.said.to_string(),
            now: self.now.to_string(),
            days: Some(self.days),
        }
    }
}

impl Ran {
    /// The rows of an answer that took `ms`, and how they are drawn.
    pub(super) fn of(listed: Listed, ms: u64) -> Self {
        let (columns, rows) = (&listed.columns, &listed.rows);
        let shape = ask::shape::shape(columns, rows);
        let chart = Rows::new(columns, rows).pick();
        // A few figures are said large, each, as no chart of ours does.
        let few = matches!(shape, ask::shape::Shape::Figures(_));
        let drawn = (!few && chart != Chart::Table && !rows.is_empty())
            .then(|| Rc::new(Drawn::of(&listed, &Look::of(chart), None)));
        Self {
            listed: Rc::new(listed),
            more: false,
            withheld: Box::default(),
            ms,
            shape,
            drawn,
            before: None,
            by_you: false,
            sent: 0,
        }
    }

    /// Rows as the AI's session read them, and what their columns are,
    /// where the query says.
    fn read(rows: sequelizer_engine::result::Rows, made: Option<Vec<Made>>, ms: u64) -> Self {
        let listed = Listed::new(rows.columns.into_vec(), rows.rows).made(made, rows.more);
        Self {
            more: rows.more,
            withheld: rows.withheld,
            ..Self::of(listed, ms)
        }
    }

    /// These rows as `look` has them, where one was asked for and they
    /// suit it; else as they are drawn by themselves.
    pub(super) fn drawn_as(self, look: Option<&Look>) -> Self {
        let rows = Rows::new(&self.listed.columns, &self.listed.rows);
        let Some(look) = look.filter(|look| rows.fits(look.chart)) else {
            return self;
        };
        let few = matches!(self.shape, ask::shape::Shape::Figures(_));
        let drawn = match look.chart {
            Chart::Figure if few => None,
            Chart::Table => None,
            _ => Some(Rc::new(Drawn::of(&self.listed, look, None))),
        };
        Self { drawn, ..self }
    }

    /// The charts that can draw these rows, the likeliest first.
    pub(super) fn charts(&self, asked: Option<&Look>) -> Vec<Chart> {
        let rows = Rows::new(&self.listed.columns, &self.listed.rows);
        let goal = asked.is_some_and(|look| look.chart == Chart::Goal);
        let rest = Chart::ALL.into_iter().filter(|chart| rows.fits(*chart));
        let first = self.listed.likely(rows.pick());
        let mut charts: Vec<Chart> = Vec::with_capacity(Chart::ALL.len());
        for chart in first.chain(rest) {
            // The rows are a face of their own; a goal needs its figure.
            let drawn = chart != Chart::Table && (chart != Chart::Goal || goal);
            if drawn && !charts.contains(&chart) {
                charts.push(chart);
            }
        }
        charts
    }

    pub(super) const fn slow(&self) -> bool {
        self.ms >= SLOW_MS
    }

    /// Each figure's change against the period before, in percent: `None`
    /// where either is missing or the one before is zero.
    pub(super) fn changes(&self) -> Vec<Option<f64>> {
        let (ask::shape::Shape::Figures(figures), Some(before)) = (&self.shape, &self.before)
        else {
            return Vec::new();
        };
        figures
            .iter()
            .zip(&before.values)
            .map(|((_, now), then)| {
                let now = now.trim().parse::<f64>().ok()?;
                let then = then.filter(|t| *t != 0.)?;
                Some((now - then) / then.abs() * 100.)
            })
            .collect()
    }
}

/// What an answer's card shows: its drawing, its rows or its query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Face {
    Chart,
    Rows,
    Sql,
}

/// What a word was taken as, without the word: a chip says both,
/// "sales → orders.total".
pub(super) fn taken_as(meaning: &ask::Meaning) -> &str {
    let chip = &*meaning.chip;
    chip.split_once(" → ").map_or(chip, |(_, taken)| taken)
}

/// What is said once a word's meaning is kept.
fn kept_said(words: &str, taken: &str) -> String {
    format!("Remembered for this database: “{words}” is {taken}.")
}

/// What the line about a guessed word says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Guess {
    /// What was taken, for the person to agree with or not.
    #[default]
    Asked,
    /// Why it was taken.
    Why,
}

/// Whether a query went back to the model once its rows were read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Looked {
    NotYet,
    Again,
}

/// What the person's last word on a meaning came to.
#[derive(Debug, Clone)]
pub(super) struct Remembered {
    pub(super) said: gpui::SharedString,
    pub(super) undo: Option<Undo>,
}

/// The term a word was kept as, and what it took the place of.
#[derive(Debug, Clone)]
pub(super) struct Undo {
    name: facts::Line,
    earlier: Option<facts::Term>,
    /// Whose the earlier one was, once the store has said.
    mark: Option<Mark>,
}

/// A turn read in phases.
#[derive(Debug, Clone)]
pub(super) struct Asking {
    pub(super) reading: Reading,
    pub(super) phase: Phase,
    /// The query, values filled in, once written.
    pub(super) sql: Option<Box<str>>,
    /// The query as the model wrote it, values as `:v1`: what a follow-up
    /// is told, as values are never sent.
    pub(super) written: Option<Box<str>>,
    /// About how many rows the query reads, when its plan says.
    pub(super) reads: Option<u64>,
    pub(super) ran: Option<Ran>,
    /// What its card is called, once that is settled apart from its rows.
    pub(super) name: Option<Box<str>>,
    /// What it is about in a few words, as the model has it.
    pub(super) title: Option<Box<str>>,
    /// When its rows were read, in a conversation opened later.
    pub(super) read_at: Option<SystemTime>,
    /// The chart asked for, by the person or the model that wrote the
    /// query; `None` leaves it to the rows.
    pub(super) look: Option<Look>,
    /// Its rows were read again since its words were written, and say
    /// something else.
    pub(super) moved_on: bool,
    /// What was changed on its card, first to last.
    pub(super) turned: Vec<super::changed::Turned>,
    /// How long it took before its query was written another way.
    pub(super) was_ms: Option<u64>,
    /// What the rows answer, in a sentence or two.
    pub(super) summary: String,
    /// What the person may want to ask next, as the model has it.
    pub(super) next: Vec<Box<str>>,
    pub(super) trail: Vec<Step>,
    /// The cheaper model answered before this one, and wasn't sure.
    pub(super) first: Option<First>,
    pub(super) trail_open: bool,
    /// The face of its card shown whole, where that is cut short.
    pub(super) whole: Option<Face>,
    /// The face of its card the person turned to, once they have.
    pub(super) face: Option<Face>,
    /// The months, after "Our year starts in…" was picked.
    pub(super) year_open: bool,
    /// They ask why the stretch that starts then is another than before.
    pub(super) asks_why: Option<ask::period::Day>,
    /// What the team marked as having happened in the time its rows are of.
    pub(super) marked: Vec<String>,
    /// Why a figure of it changed, while that is looked into.
    pub(super) changed: Option<Entity<WhyView>>,
    /// Why nothing was found, where the data showed it.
    pub(super) nothing: Option<Nothing>,
    /// Why it stopped, when it failed.
    pub(super) why: Option<Box<str>>,
    /// The last query the server refused, once it was given up on.
    pub(super) tried: Option<Tried>,
    /// A table's overview, when that was asked for: laid out by code.
    pub(super) overview: Option<Box<Profiled>>,
    /// Parts whose assumed meaning the person pressed to change: what
    /// they pick for one is confirmed.
    pub(super) doubted: Vec<usize>,
    /// What the person settled about the reading: held to whatever the
    /// model reads next.
    pub(super) settled: Vec<ask::Part>,
    /// The words they took out of the question.
    pub(super) without: Vec<Box<str>>,
    /// What they must know to read the answer rightly: "The data ends on
    /// 31 December 2013, so this is December 2013."
    pub(super) note: Option<Box<str>>,
    /// Whether the query was looked at again already: once is enough.
    pub(super) looked: Looked,
    /// What the line about a guessed word says.
    pub(super) guess: Guess,
    pub(super) remembered: Option<Remembered>,
    /// The question it was kept as, and that one's folder.
    pub(super) kept: Option<(i64, Box<str>)>,
    /// The dashboard that question is on, and its name.
    pub(super) board: Option<(i64, gpui::SharedString)>,
}

/// A query the server refused, and its own words: for the person alone,
/// as both may hold a value.
#[derive(Debug, Clone)]
pub(super) struct Tried {
    pub(super) sql: Box<str>,
    pub(super) said: Box<str>,
}

/// Why an answer found nothing, and what could be asked instead.
#[derive(Debug, Clone)]
pub(super) struct Nothing {
    pub(super) why: ask::nothing::Why,
    pub(super) next: Vec<Box<str>>,
    /// The part of the question nothing stands for, when no query was
    /// written for it: the person may mean something else by it.
    pub(super) part: Option<usize>,
}

/// A table's overview as read, and the questions it suggests next.
#[derive(Debug, Clone)]
pub(super) struct Profiled {
    pub(super) overview: ask::overview::Overview,
    pub(super) next: Vec<Box<str>>,
    /// The tables it joins, with the columns that join them.
    pub(super) related: Vec<Box<str>>,
}

impl Asking {
    /// The faces its card has, and the one shown: the drawing first, where
    /// the rows have a shape to draw.
    pub(super) fn faces(&self, ran: &Ran) -> (&'static [Face], Face) {
        let few = matches!(ran.shape, ask::shape::Shape::Figures(_));
        let faces: &[Face] = if few || ran.drawn.is_some() {
            &[Face::Chart, Face::Rows, Face::Sql]
        } else {
            &[Face::Rows, Face::Sql]
        };
        let shown = self
            .face
            .filter(|face| faces.contains(face))
            .or_else(|| faces.first().copied())
            .unwrap_or(Face::Rows);
        (faces, shown)
    }

    pub(super) fn new() -> Self {
        Self {
            reading: Reading::default(),
            phase: Phase::Reading,
            sql: None,
            written: None,
            reads: None,
            ran: None,
            name: None,
            title: None,
            read_at: None,
            look: None,
            moved_on: false,
            turned: Vec::new(),
            was_ms: None,
            summary: String::new(),
            next: Vec::new(),
            trail: Vec::new(),
            first: None,
            trail_open: false,
            whole: None,
            face: None,
            year_open: false,
            asks_why: None,
            marked: Vec::new(),
            changed: None,
            nothing: None,
            why: None,
            tried: None,
            overview: None,
            doubted: Vec::new(),
            settled: Vec::new(),
            without: Vec::new(),
            note: None,
            looked: Looked::NotYet,
            guess: Guess::default(),
            remembered: None,
            kept: None,
            board: None,
        }
    }

    /// "Worked for 4 s": its own time, without the person's.
    pub(super) fn worked(&self) -> String {
        super::steps::worked_for((self.worked_ms() + 500) / 1_000, self.trail.len())
    }

    fn worked_ms(&self) -> u64 {
        self.trail.iter().map(|step| step.ms).sum()
    }

    /// Part `part` is as the person settled it.
    fn settle(&mut self, part: usize) {
        let Some(part) = self.reading.parts.get(part) else {
            return;
        };
        self.settled.retain(|said| !said.same_words(part));
        self.settled.push(part.clone()); // kept beside the reading, which is made again
    }

    /// What it has cost so far.
    pub(super) fn spend(&self) -> Spend {
        self.trail
            .iter()
            .fold(Spend::default(), |sum, step| sum.plus(step.spend))
    }
}

/// What a question is read against, beyond the catalog: the tables'
/// facts (fitted to their columns today) and the database's.
#[derive(Debug, Default)]
pub(super) struct Grounds {
    pub(super) facts: Vec<(Name, Facts)>,
    pub(super) about: Option<DatabaseFacts>,
}

impl Grounds {
    pub(super) fn of(rules: &Rules, catalog: &Catalog) -> Self {
        let (about, known) = super::known(&rules.knowledge);
        let facts = known
            .iter()
            .filter(|k| facts::is_facts(k.text))
            .filter_map(|k| {
                let read = facts::read_table(k.text).ok()?;
                let fitted = catalog
                    .get(k.table)
                    .map_or_else(|| read.clone(), |table| read.fitted(table).0);
                Some((k.table.clone(), fitted))
            })
            .collect();
        let about = about
            .filter(|text| facts::is_facts(text))
            .and_then(|text| facts::read_database(text).ok());
        Self { facts, about }
    }

    /// These, once `about` is what is known of the database.
    fn with_about(&self, about: &DatabaseFacts) -> Self {
        Self {
            facts: self.facts.clone(),
            about: Some(about.clone()), // the caller keeps its own to write
        }
    }

    pub(super) fn ground<'g>(&'g self, catalog: &'g Catalog) -> ask::Ground<'g> {
        ask::Ground {
            catalog,
            facts: &self.facts,
            about: self.about.as_ref(),
            today: today(),
        }
    }
}

pub(in crate::shell) use crate::units::today;

/// Everything the phases after the first need, kept while the newest
/// answer waits for the person. Its parts are shared pointers: a task
/// takes its own copy.
#[derive(Clone)]
pub(super) struct Session {
    pub(super) turn: u64,
    pub(super) question: Box<str>,
    pub(super) gateway: Arc<Gateway>,
    pub(super) vendor: &'static str,
    pub(super) model: Box<str>,
    /// The model that takes over where this one isn't sure.
    pub(super) higher: Option<Box<str>>,
    pub(super) catalog: Arc<Catalog>,
    pub(super) grounds: Arc<Grounds>,
    pub(super) rules: Rules,
    /// What the model may look with while it writes the query.
    pub(super) tools: Arc<[Tool]>,
    /// The environment the query is checked and run on: "staging".
    pub(super) on: Box<str>,
    pub(super) engine: Box<str>,
    pub(super) dialect: sequelizer_engine::Dialect,
    pub(super) label: Box<str>,
    pub(super) database: Box<str>,
    /// What the conversation settled before this question, as the model
    /// is told it: shared by the task's phases.
    pub(super) earlier: Arc<str>,
    /// The values the question before used, which its query names.
    pub(super) known: Arc<[ask::Known]>,
    /// The team's saved queries nearest the question, which it is sent with.
    pub(super) saved: Arc<[ask::Saved]>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("turn", &self.turn)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// The AI may run reads here: the query can be run from the conversation.
    pub(super) fn runs(&self) -> bool {
        self.rules.runs()
    }
}

/// The field where the person says what a word that matched nothing means.
pub(super) struct Meaning {
    pub(super) part: usize,
    pub(super) field: Entity<TextField>,
    _events: Subscription,
}

impl Assistant {
    /// The newest turn's reading, if it is read in phases.
    pub(super) fn asking_mut(&mut self) -> Option<&mut Asking> {
        self.turns.last_mut()?.ask.as_mut()
    }

    /// The grounds again, after the rules or the catalog changed.
    pub(super) fn regrounded(&mut self, cx: &mut Context<Self>) {
        let Some(rules) = &self.rules else {
            return;
        };
        self.grounds = Some(Arc::new(Grounds::of(rules, &self.catalog)));
        self.glance(cx);
    }

    /// What the composer's words mean here, as they are typed.
    pub(super) fn glance(&mut self, cx: &mut Context<Self>) {
        let glimpses = match &self.grounds {
            Some(grounds) => {
                let text = self.composer.read(cx).text();
                ask::glance(text, &grounds.ground(&self.catalog))
            }
            None => Vec::new(),
        };
        if glimpses != self.glimpses {
            self.glimpses = glimpses;
            cx.notify();
        }
    }

    /// The person picked reading `pick` of part `part` of the newest
    /// answer. Once every part has one, the query is written.
    pub(super) fn pick(&mut self, part: usize, pick: usize, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        let year = matches!(
            asking.reading.parts.get(part).map(|p| &p.outcome),
            Some(Outcome::Several(meanings))
                if matches!(meanings.get(pick).map(|m| &m.source), Some(Source::YearStart))
        );
        let term = asking.reading.parts.get(part).and_then(|chosen| {
            let Outcome::Several(meanings) = &chosen.outcome else {
                return None;
            };
            let meaning = meanings.get(pick)?;
            let said = kept_said(&chosen.words, taken_as(meaning));
            Some((ask::as_term(chosen, meaning)?, said))
        });
        if year {
            asking.year_open = true;
        } else {
            asking.reading.choose(part, pick);
            asking.settle(part);
        }
        if let Some((term, said)) = term {
            self.keep_term(term, said, cx);
        }
        self.settle_reading(cx);
    }

    /// "That's right" on the guess made for part `part` of the newest
    /// answer: nothing is asked or run again. A measure is kept as the
    /// team's term; anything else is settled for this conversation.
    pub(super) fn agree(&mut self, part: usize, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        if asking.reading.agree(part).is_none() {
            return;
        }
        asking.settle(part);
        let Some(agreed) = asking.reading.parts.get(part) else {
            return;
        };
        let term = agreed.meaning().and_then(|m| ask::as_term(agreed, m));
        let chip = agreed.meaning().map_or("", taken_as);
        let kept = kept_said(&agreed.words, chip);
        let said = format!("“{}” is {chip}, for this conversation.", agreed.words);
        asking.guess = Guess::default();
        if let Some(term) = term {
            self.keep_term(term, kept, cx);
        } else {
            asking.remembered = Some(Remembered {
                said: said.into(),
                undo: None,
            });
        }
        cx.notify();
    }

    /// Why a meaning was guessed, in place of the guess, or back.
    pub(super) fn show_why(&mut self, cx: &mut Context<Self>) {
        if let Some(asking) = self.asking_mut() {
            asking.guess = match asking.guess {
                Guess::Why => Guess::Asked,
                Guess::Asked => Guess::Why,
            };
            cx.notify();
        }
    }

    /// A measure the person confirmed becomes the team's term, so the next
    /// question that says it is read the same way; kept in the database's
    /// facts, where Database › About shows and changes it, and said so with
    /// the way to take it back.
    fn keep_term(&mut self, term: facts::Term, said: String, cx: &Context<Self>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let mut about = session.grounds.about.clone().unwrap_or_default();
        let at = about.terms.iter().position(|kept| kept.name == term.name);
        let earlier = at.map(|at| about.terms.remove(at));
        let name = term.name.clone(); // Undo finds the term by it
        about.terms.push(term);
        session.grounds = Arc::new(session.grounds.with_about(&about));
        if let Some(asking) = self.asking_mut() {
            asking.remembered = Some(Remembered {
                said: said.into(),
                undo: Some(Undo {
                    name: name.clone(), // the store's job marks it by name
                    earlier,
                    mark: None,
                }),
            });
        }
        self.keep_about(
            &about,
            "You confirmed what a word means",
            Some(Word::Confirmed(name)),
            cx,
        );
    }

    /// Takes back the word kept last: what it meant before, it means again.
    pub(super) fn undo_word(&mut self, cx: &mut Context<Self>) {
        let undo = self
            .asking_mut()
            .and_then(|asking| asking.remembered.as_mut())
            .and_then(|kept| kept.undo.take());
        let (Some(undo), Some(session)) = (undo, self.session.as_mut()) else {
            return;
        };
        let Undo {
            name,
            earlier,
            mark,
        } = undo;
        let mut about = session.grounds.about.clone().unwrap_or_default();
        about.terms.retain(|kept| kept.name != name);
        about.terms.extend(earlier);
        session.grounds = Arc::new(session.grounds.with_about(&about));
        if let Some(asking) = self.asking_mut() {
            asking.remembered = Some(Remembered {
                said: format!("Forgotten: “{name}” is asked about again next time.").into(),
                undo: None,
            });
        }
        self.keep_about(
            &about,
            "You took back what a word means",
            Some(Word::TakenBack(name, mark)),
            cx,
        );
        cx.notify();
    }

    /// The person said when their year starts: the quarter or year is
    /// read again with it, and it is kept as a fact of the database.
    pub(super) fn pick_year(&mut self, month: u8, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let mut about = session.grounds.about.clone().unwrap_or_default();
        about.year_starts = Some(month);
        session.grounds = Arc::new(session.grounds.with_about(&about));
        let grounds = Arc::clone(&session.grounds);
        let catalog = Arc::clone(&session.catalog);
        if let Some(asking) = self.asking_mut() {
            asking.year_open = false;
            let ground = grounds.ground(&catalog);
            let times: Vec<(usize, Box<str>)> = asking
                .reading
                .parts
                .iter()
                .enumerate()
                .filter(|(_, p)| p.role == ask::Role::Time)
                .map(|(at, p)| (at, p.words.clone()))
                .collect();
            for (at, words) in times {
                asking.reading.reword(at, &words, &ground);
                asking.settle(at);
            }
        }
        self.keep_about(&about, "You said when the year starts", None, cx);
        self.settle_reading(cx);
    }

    /// Writes the database's facts, as the person changed them here.
    /// `word` is the one they confirmed or took back.
    fn keep_about(
        &self,
        about: &DatabaseFacts,
        what: &'static str,
        word: Option<Word>,
        cx: &Context<Self>,
    ) {
        let (Some(place), Some(local)) = (&self.place, cx.try_global::<Local>()) else {
            return;
        };
        let (key, database) = place.knowledge.clone();
        // The job's own copy of the facts: its terms are marked too.
        let about = about.clone();
        // The page and its History show it too. A weak handle is a cheap
        // reference.
        let meaning = self.known.as_ref().map(|(meaning, _)| meaning.clone());
        // Kept on its own: the answer goes on whether or not it is written.
        let keeping = local.ask(move |store| {
            let scope = Scope {
                connection: &key,
                database: &database,
            };
            let at = SystemTime::now();
            waiting::write(
                store,
                scope,
                None,
                Write {
                    text: &about.to_yaml(),
                    shape: None,
                    by_ai: false,
                    what,
                    at,
                },
            )
            .ok()?;
            // Where a term came from is Meaning's; the answer needs none of it.
            note_terms(store, scope, &about, word, at).ok().flatten()
        });
        cx.spawn(async move |this, cx| {
            if let Some(mark) = keeping.await.flatten() {
                this.update(cx, |assistant, _| {
                    let kept = assistant.asking_mut().and_then(|a| a.remembered.as_mut());
                    if let Some(undo) = kept.and_then(|kept| kept.undo.as_mut()) {
                        undo.mark = Some(mark);
                    }
                })
                .ok();
            }
            if let Some(meaning) = meaning {
                meaning
                    .update(cx, crate::shell::meaning::Meaning::changed)
                    .ok();
            }
        })
        .detach();
    }

    /// The person said what a word means: the question is read again with it.
    pub(super) fn reword(&mut self, part: usize, words: &str, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        asking.reading.say(part, words);
        asking.settle(part);
        self.meaning = None;
        self.settle_reading(cx);
    }

    /// The person left a part out of the question.
    pub(super) fn leave_out(&mut self, part: usize, cx: &mut Context<Self>) {
        if let Some(asking) = self.asking_mut()
            && part < asking.reading.parts.len()
        {
            let left = asking.reading.parts.remove(part);
            asking.settled.retain(|said| !said.same_words(&left));
            asking.without.push(left.words);
        }
        self.meaning = None;
        self.settle_reading(cx);
    }

    /// After a pick: asks about what is still open, or writes the query.
    fn settle_reading(&mut self, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        let missing = asking
            .reading
            .parts
            .iter()
            .position(|p| p.outcome == Outcome::Missing);
        if missing.is_some() {
            asking.phase = Phase::Missing;
        } else if !asking.reading.settled() || asking.year_open {
            asking.phase = Phase::Choosing;
        } else {
            asking.phase = Phase::Writing;
        }
        let phase = asking.phase;
        match (phase, missing) {
            (Phase::Missing, Some(part)) => self.ask_meaning(part, cx),
            (Phase::Writing, _) => self.go_on(cx),
            _ => {}
        }
        cx.notify();
    }

    /// The person doubts what was assumed for part `part` of the newest
    /// answer: the query and its rows go, and the proposals are offered,
    /// or their own words asked for.
    pub(super) fn doubt(&mut self, part: usize, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        if asking.working() || !asking.reading.doubt(part) {
            return;
        }
        asking.doubted.push(part);
        asking.guess = Guess::default();
        asking.sql = None;
        asking.written = None;
        asking.ran = None;
        asking.nothing = None;
        asking.summary.clear();
        asking.next.clear();
        asking.why = None;
        asking.tried = None;
        asking.note = None;
        asking.looked = Looked::NotYet;
        self.settle_reading(cx);
    }

    /// The person means something else by the word nothing has: their own
    /// words are asked for.
    pub(super) fn mean_other(&mut self, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        let part = asking.nothing.take().and_then(|nothing| nothing.part);
        asking.doubted.extend(part);
        self.settle_reading(cx);
    }

    /// The person said none of a doubted part's readings is it: their own
    /// words are asked for.
    pub(super) fn unsure(&mut self, part: usize, cx: &mut Context<Self>) {
        let Some(asking) = self.asking_mut() else {
            return;
        };
        if asking.working() {
            return;
        }
        asking.reading.unsure(part);
        self.settle_reading(cx);
    }

    /// Opens the field for what a word means, unless it is open for it.
    pub(super) fn ask_meaning(&mut self, part: usize, cx: &mut Context<Self>) {
        if self.meaning.as_ref().is_some_and(|m| m.part == part) {
            return;
        }
        let field = cx.new(|cx| {
            TextField::new("", cx).with_placeholder("What it means here, in a few words")
        });
        let events = cx.subscribe(&field, move |assistant, field, event: &FieldEvent, cx| {
            if *event == FieldEvent::Submit {
                let words = field.read(cx).text().trim().to_owned();
                if !words.is_empty() {
                    assistant.reword(part, &words, cx);
                }
            }
        });
        self.meaning = Some(Meaning {
            part,
            field,
            _events: events,
        });
    }

    /// Writes and checks the newest answer's query, once its reading settled.
    fn go_on(&mut self, cx: &mut Context<Self>) {
        self.on_newest(cx, async |this, session, cx| {
            flow::go_on(this, session, cx).await
        });
    }

    /// How many times the newest query was put right before it was shown.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn put_right(&self) -> usize {
        let asking = self.turns.last().and_then(|turn| turn.ask.as_ref());
        asking.map_or(0, |asking| {
            asking.trail.iter().filter(|step| step.refused).count()
        })
    }

    /// What the newest answer says must be known to read it, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn note(&self) -> Option<String> {
        let asking = self.turns.last()?.ask.as_ref()?;
        asking.note.as_deref().map(str::to_owned)
    }

    /// What each model cost of the newest answer, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn by_each(&self) -> Option<String> {
        self.turns.last()?.ask.as_ref()?.by_each()
    }

    /// What was done for the newest answer, a line a step.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn trail(&self) -> Vec<String> {
        let asking = self.turns.last().and_then(|turn| turn.ask.as_ref());
        asking.map_or_else(Vec::new, |asking| {
            asking.trail.iter().map(|s| s.what.to_string()).collect()
        })
    }

    /// What the person reads of the newest turn: its answer, or why it
    /// stopped without one.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn last_words(&self) -> String {
        self.turns
            .last()
            .map_or_else(String::new, |turn| match &turn.state {
                super::State::Stopped(why) => why.to_string(),
                _ => turn.answer.trim().to_owned(),
            })
    }

    /// The person pressed Run: through the AI's session where it may read,
    /// else as themselves, and the model sees none of the rows.
    pub(in crate::shell) fn run_asked(&mut self, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(Session::runs) {
            self.start_run(Actor::Person, cx);
        } else {
            self.on_newest(cx, async |this, session, cx| {
                flow::run_as_person(this, session, cx).await
            });
        }
    }

    /// Has the model say what the newest answer's rows show: the person
    /// sends them, for this answer alone.
    pub(super) fn explain_rows(&mut self, cx: &mut Context<Self>) {
        self.on_newest(cx, async |this, session, cx| {
            flow::explain(this, session, cx).await
        });
    }

    /// Goes on with the newest answer, one thing at a time. The answer itself
    /// may still be ending: a query that runs without asking starts then.
    fn on_newest(
        &mut self,
        cx: &mut Context<Self>,
        doing: impl AsyncFnOnce(&WeakEntity<Self>, &Session, &mut AsyncApp) -> super::State + 'static,
    ) {
        // The task keeps its own handle on the session (mostly `Arc`s).
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.asking_task.is_some() {
            return;
        }
        self.asking_task = Some(cx.spawn(async move |this, cx| {
            let state = doing(&this, &session, cx).await;
            flow::finish(&this, state, cx);
        }));
        // On from the steps before, without the person's own time.
        let before = Duration::from_millis(self.asking_mut().map_or(0, |a| a.worked_ms()));
        let now = Instant::now();
        let since = now.checked_sub(before).unwrap_or(now);
        self.started = Some((since, Self::tick(cx)));
        cx.notify();
    }

    /// Runs the query waiting; `by` says for the audit log who started it.
    fn start_run(&mut self, by: Actor, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(Session::runs) {
            self.on_newest(cx, async move |this, session, cx| {
                flow::run(this, session, by, cx).await
            });
        }
    }

    /// Runs the newest answer's query where reads run without asking; what
    /// it assumed is still shown over its rows, to change.
    pub(super) fn run_unasked(&mut self, cx: &mut Context<Self>) {
        let unasked = self
            .session
            .as_ref()
            .is_some_and(|session| session.rules.running() == Running::Reads);
        if unasked && self.quiet.is_none() && ready(self) {
            self.start_run(Actor::Ai, cx);
        } else {
            self.end_beside(cx);
        }
    }

    /// `SEQUELIZER_DEV_ASK_RUN=1`: presses Run once a query waits for it.
    /// `SEQUELIZER_DEV_ASK_PICK=<n>|year:<month>`: presses the nth choice of
    /// the first part read several ways, or says when the year starts.
    /// `SEQUELIZER_DEV_ASK_DOUBT=1`: presses the first assumed chip, once.
    /// `SEQUELIZER_DEV_ASK_AGREE=1`: presses That's right on the first guess.
    /// `SEQUELIZER_DEV_ASK_OPEN=steps,rows|sql`: opens the newest answer's
    /// steps, and turns its card; `query` opens the query in a tab, and
    /// `query:<line>` adds that line to it as typed there;
    /// `slow` presses how long it took.
    pub(super) fn dev_run_asked(&mut self, cx: &mut Context<Self>) {
        if let Ok(pick) = crate::switches::var("SEQUELIZER_DEV_ASK_PICK")
            && let Some(asking) = self.asking_mut()
            && asking.phase == Phase::Choosing
            && let Some(part) = asking
                .reading
                .parts
                .iter()
                .position(|p| matches!(p.outcome, Outcome::Several(_)))
        {
            match pick.strip_prefix("year:") {
                Some(month) => self.pick_year(month.parse().unwrap_or(4), cx),
                None => self.pick(
                    part,
                    pick.parse::<usize>().unwrap_or(1).saturating_sub(1),
                    cx,
                ),
            }
            return;
        }
        if crate::switches::var_os("SEQUELIZER_DEV_ASK_DOUBT").is_some()
            && let Some(asking) = self.asking_mut()
            && asking.phase == Phase::Ready
            && asking.doubted.is_empty()
            && let Some(part) = asking
                .reading
                .parts
                .iter()
                .position(|p| matches!(p.outcome, Outcome::Assumed { .. }))
        {
            self.doubt(part, cx);
            // The choices are open now: ASK_PICK may press one.
            self.dev_run_asked(cx);
            return;
        }
        if crate::switches::var_os("SEQUELIZER_DEV_ASK_AGREE").is_some()
            && let Some(asking) = self.asking_mut()
            && let Some((part, ..)) = asking.reading.guessed()
        {
            self.agree(part, cx);
        }
        if crate::switches::var_os("SEQUELIZER_DEV_ASK_RUN").is_some() && ready(self) {
            self.run_asked(cx);
        }
        if let Ok(open) = crate::switches::var("SEQUELIZER_DEV_ASK_OPEN")
            && let Some(asking) = self.asking_mut()
        {
            asking.trail_open = open.contains("steps");
            asking.face = [("rows", Face::Rows), ("sql", Face::Sql)]
                .into_iter()
                .find_map(|(name, face)| open.contains(name).then_some(face));
            let ran = asking.ran.is_some();
            if open == "slow"
                && ran
                && let Some(slow) = super::own::slow(&self.turns, self.turns.len() - 1)
            {
                cx.emit(super::AssistantEvent::Slow(slow));
            }
            if open.starts_with("query") && ran {
                self.open_asked(self.turns.len().saturating_sub(1), cx);
            }
        }
    }

    /// Why the first answer found nothing, and what it offers to ask.
    #[cfg(all(test, feature = "server-tests"))]
    pub(in crate::shell) fn first_nothing(&self) -> Option<(String, Vec<Box<str>>)> {
        let nothing = self.turns.first()?.ask.as_ref()?.nothing.as_ref()?;
        Some((nothing.why.said(), nothing.next.clone()))
    }

    /// A table's name as people read it.
    pub(super) fn name_of(&self, table: &sequelizer_context::Table) -> String {
        self.dialect().called(&table.name.schema, &table.name.table)
    }

    /// The SQL dialect answers are drawn in: the connection's own.
    pub(in crate::shell) fn dialect(&self) -> sequelizer_sql::Dialect {
        self.place
            .as_ref()
            .map_or_else(sequelizer_sql::Dialect::default, |place| {
                place.connection.capabilities().dialect
            })
    }

    /// The query that is part `part` of answer `index`, read when a button
    /// on it is pressed.
    pub(super) fn answer_sql(&self, index: usize, part: usize) -> Option<&str> {
        let turn = self.turns.get(index)?;
        match sequelizer_context::parts(&turn.answer).get(part)? {
            sequelizer_context::Part::Sql(sql) => Some(sql),
            _ => None,
        }
    }

    /// The answer of the turn with this id, to keep as a question: its
    /// query, its name, and how its rows are drawn.
    pub(in crate::shell) fn to_keep(&self, id: u64) -> Option<(&str, String, Look)> {
        let (at, turn) = self.turns.iter().enumerate().find(|(_, t)| t.id == id)?;
        let asking = turn.ask.as_ref()?;
        let ran = asking.ran.as_ref()?;
        let name = view::card_name(&self.turns, at);
        let rows = Rows::new(&ran.listed.columns, &ran.listed.rows);
        // The question's own copy.
        let asked = asking.look.clone().filter(|look| rows.fits(look.chart));
        let look = asked.unwrap_or_else(|| Look::of(rows.pick()));
        Some((asking.sql.as_deref()?, name, look))
    }

    /// The question the answer of the turn with this id was kept as.
    pub(in crate::shell) fn question_of(&self, id: u64) -> Option<i64> {
        let turn = self.turns.iter().find(|turn| turn.id == id)?;
        turn.ask.as_ref()?.kept.as_ref().map(|(id, _)| *id)
    }

    /// The answer of the turn with this id is a question now.
    pub(in crate::shell) fn kept_as(
        &mut self,
        id: u64,
        question: (i64, Box<str>),
        cx: &mut Context<Self>,
    ) {
        let turn = self.turns.iter_mut().find(|turn| turn.id == id);
        if let Some(asking) = turn.and_then(|turn| turn.ask.as_mut()) {
            asking.kept = Some(question);
            cx.notify();
        }
    }

    /// The dashboards as they are now: `on` says which one a question is
    /// on, and an answer kept as that question then leads there.
    pub(in crate::shell) fn dashboards_are(
        &mut self,
        on: impl Fn(i64) -> Option<(i64, gpui::SharedString)>,
        cx: &mut Context<Self>,
    ) {
        for asking in self.turns.iter_mut().filter_map(|t| t.ask.as_mut()) {
            asking.board = asking.kept.as_ref().and_then(|(id, _)| on(*id));
        }
        cx.notify();
    }

    /// The questions as they are now, each with its folder: an answer kept
    /// as one that was moved or deleted since says so.
    pub(in crate::shell) fn questions_are(&mut self, now: &[(i64, Box<str>)]) {
        for asking in self.turns.iter_mut().filter_map(|t| t.ask.as_mut()) {
            if let Some((id, _)) = &asking.kept {
                // The answer's own copy of the folder's name.
                asking.kept = now.iter().find(|(one, _)| one == id).cloned();
            }
        }
    }

    /// Opens a turn's query in a new query tab.
    pub(super) fn open_asked(&self, index: usize, cx: &mut Context<Self>) {
        if let Some(event) = super::own::opened(&self.turns, index) {
            cx.emit(event);
        }
    }

    /// Copies a turn's query, or its rows as tab-separated text, made
    /// only when pressed.
    pub(super) fn copy_asked(&self, index: usize, rows: bool, cx: &gpui::App) {
        let Some(asking) = self.turns.get(index).and_then(|t| t.ask.as_ref()) else {
            return;
        };
        let text = match (&asking.ran, &asking.sql) {
            (Some(ran), _) if rows => std::iter::once(ran.listed.columns.join("\t"))
                .chain(ran.listed.rows.iter().map(|row| {
                    row.iter()
                        .map(|v| v.as_deref().unwrap_or(""))
                        .collect::<Vec<_>>()
                        .join("\t")
                }))
                .collect::<Vec<_>>()
                .join("\n"),
            (_, Some(sql)) => sql.to_string(),
            _ => return,
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    /// Opens or closes a turn's trail.
    pub(super) fn toggle_trail(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(asking) = self.turns.get_mut(index).and_then(|t| t.ask.as_mut()) {
            asking.trail_open = !asking.trail_open;
            cx.notify();
        }
    }

    /// Turns an answer's card to its drawing, its rows or its query.
    pub(super) fn turn_card(&mut self, index: usize, face: Face, cx: &mut Context<Self>) {
        if let Some(asking) = self.turns.get_mut(index).and_then(|t| t.ask.as_mut()) {
            asking.face = Some(face);
            cx.notify();
        }
    }

    /// Draws the answer at `index` as `chart` from here on, kept so.
    pub(in crate::shell) fn draw_as(&mut self, index: usize, chart: Chart, cx: &mut Context<Self>) {
        let Some(asking) = self.turns.get_mut(index).and_then(|t| t.ask.as_mut()) else {
            return;
        };
        let line = asking.look.take().and_then(|look| look.line);
        let look = Look {
            line,
            ..Look::of(chart)
        };
        asking.ran = asking.ran.take().map(|ran| ran.drawn_as(Some(&look)));
        asking.look = Some(look);
        asking.face = None;
        asking.whole = None;
        self.keep_again(index, cx);
        cx.notify();
    }

    /// Shows all of what a turn's card cuts short on `face`, a long query
    /// or ranking, or its first lines again.
    pub(super) fn toggle_whole(&mut self, index: usize, face: Face, cx: &mut Context<Self>) {
        if let Some(asking) = self.turns.get_mut(index).and_then(|t| t.ask.as_mut()) {
            asking.whole = (asking.whole != Some(face)).then_some(face);
            cx.notify();
        }
    }

    /// What the newest question is told of the turn before it, and of the
    /// query it was asked about.
    pub(super) fn carried_before(&self, query_text: bool) -> String {
        let before = self.goes_on_from();
        let mut told = before.map_or_else(String::new, |before| self.asked_before(before));
        if let Some(before) = before {
            told.push_str(&self.carried(before).0);
        }
        if let Some(about) = self.turns.last().and_then(|turn| turn.about.as_ref()) {
            told.push_str(&about.told(query_text));
        }
        told
    }

    /// The questions before turn `index`, oldest first, and the queries of
    /// the latest of them: what "back to the first one" goes back to,
    /// with all it was narrowed to.
    fn asked_before(&self, index: usize) -> String {
        const QUERIES_CHARS: usize = 3_000;
        let known = self.known_before();
        let values: Vec<&str> = known.iter().map(|known| &*known.value).collect();
        let mut room = QUERIES_CHARS;
        let before = self.turns.get(..index).unwrap_or_default();
        let mut asked: Vec<String> = before
            .iter()
            .rev()
            .filter(|turn| !turn.aside)
            .take(ASKED)
            .map(|turn| {
                let query = turn.query_named(&values).filter(|sql| sql.len() <= room);
                // Once one has no room, none before it is sent.
                room = query
                    .as_ref()
                    .map_or(0, |sql| room.saturating_sub(sql.len()));
                let query = query.map_or_else(String::new, |sql| {
                    format!("  Its query:\n```sql\n{}\n```\n", sql.trim())
                });
                format!("- {}\n{query}", turn.asks())
            })
            .collect();
        if asked.is_empty() {
            return String::new();
        }
        asked.push("Asked earlier, oldest first:\n".to_owned());
        asked.reverse();
        asked.concat()
    }

    /// The values the turns before the newest used, each once: those of
    /// the one just before first, in its query's order.
    pub(super) fn known_before(&self) -> Vec<ask::Known> {
        let Some(before) = self.goes_on_from() else {
            return Vec::new();
        };
        let (earlier, last) = self.turns.split_at(before);
        let mut known = last
            .first()
            .and_then(|turn| turn.ask.as_ref())
            .map_or_else(Vec::new, |asking| asking.reading.known());
        let earlier = earlier.iter().rev().filter(|turn| !turn.aside);
        for asking in earlier.take(ASKED).filter_map(|turn| turn.ask.as_ref()) {
            for one in asking.reading.known() {
                if !known.iter().any(|had| had.value == one.value) {
                    known.push(one);
                }
            }
        }
        known
    }

    /// What a follow-up to turn `index` is told, and the line the person
    /// sees over the question box; nothing for a turn still working or
    /// that ended without an answer.
    pub(super) fn carried(&self, index: usize) -> (String, Option<String>) {
        let Some(turn) = self.turns.get(index) else {
            return (String::new(), None);
        };
        // A description isn't a question to go on from.
        if matches!(turn.state, super::State::Working(_)) || turn.described.is_some() {
            return (String::new(), None);
        }
        let carried = |carried: ask::Carried<'_>| (carried.text(), carried.line());
        match &turn.ask {
            Some(asking) => {
                // That it found nothing is what "zero rows, when did…" goes
                // on from.
                let nothing = asking.nothing.as_ref().map(|nothing| nothing.why.told());
                let changed = asking.changes().map(|_| {
                    // Which value was picked may be one from the rows.
                    "The person then changed this answer on its card: its query above is as they \
                     changed it, and no longer as it was read."
                });
                let said = [
                    changed,
                    asking.note.as_deref(),
                    nothing.as_deref(),
                    Some(asking.summary.as_str()),
                ];
                let said: Vec<&str> = said.into_iter().flatten().collect();
                carried(ask::Carried {
                    question: turn.asks(),
                    reading: asking.reading.settled().then_some(&asking.reading),
                    sql: asking.written.as_deref(),
                    said: Some(&said.join(" ")),
                })
            }
            None if turn.answer.trim().is_empty() => (String::new(), None),
            None => {
                let parts = sequelizer_context::parts(&turn.answer);
                let sql = parts.iter().rev().find_map(|part| match part {
                    sequelizer_context::Part::Sql(sql) => Some(*sql),
                    _ => None,
                });
                // The answer's words without its queries and links.
                let words: Vec<&str> = parts
                    .iter()
                    .filter_map(|part| match part {
                        sequelizer_context::Part::Text(text) => Some(*text),
                        _ => None,
                    })
                    .collect();
                let said = words.join(" ");
                carried(ask::Carried {
                    question: turn.asks(),
                    reading: None,
                    sql,
                    said: Some(&said),
                })
            }
        }
    }

    /// Starts reading the newest turn in phases.
    pub(super) fn start_asking(&mut self, session: Session) {
        if let Some(turn) = self.turns.last_mut() {
            turn.ask = Some(Asking::new());
        }
        self.session = Some(session);
        self.meaning = None;
    }
}

/// A place's environment, as "Run this on staging?" says it.
pub(super) fn environment_of(place: &Place) -> Box<str> {
    place
        .environment
        .as_ref()
        .map_or_else(|| place.database.clone(), |e| e.name.clone())
}

/// The state a turn read in phases ends in, for the conversation's foot.
pub(super) const fn waiting(phase: Phase) -> Option<&'static str> {
    match phase {
        Phase::Reading => Some("Reading your question…"),
        Phase::Writing => Some("Writing the query…"),
        Phase::Checking => Some("Checking it…"),
        Phase::Running => Some("Running…"),
        Phase::Summing => Some("Reading the rows…"),
        Phase::Again
        | Phase::Choosing
        | Phase::Missing
        | Phase::Ready
        | Phase::Done
        | Phase::Failed => None,
    }
}

/// Whether the newest answer's query waits for Run: for the ⌘↵ key.
pub(super) fn ready(assistant: &Assistant) -> bool {
    assistant
        .turns
        .last()
        .and_then(|t| t.ask.as_ref())
        .is_some_and(|a| a.phase == Phase::Ready)
        && assistant.session.is_some()
}
