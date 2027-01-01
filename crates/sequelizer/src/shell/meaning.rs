//! Meaning (the boards' "Ask once. AI describes the whole database"): on
//! the database's own page, the AI writes down what each table, column
//! and code is, in one go. It is asked once (which schemas, a few values
//! or names only), goes on while the person works, and each table is kept
//! and used by answers as soon as it is written: there is no queue to
//! review. What a person said is never written over, what the data refutes
//! isn't kept (`sequelizer-context`'s `meaning`), and the few things only
//! a person would know are asked at the end, a press each. Told what is
//! wrong or missing in the person's own words, it works that in, but
//! for what the rows speak against, which waits for the person (`against`).
//!
//! One set for the database, shared by all its environments, in
//! Sequelizer's own file (`data`); only a run's samples and checks read
//! the database, through the AI's read-only session, audited (`run`).

mod against;
mod asked;
mod asking;
mod converse;
mod data;
pub(super) mod differs;
pub(super) mod fit;
mod fitting;
pub(in crate::shell) mod kept;
pub(super) mod outside;
mod page;
mod past;
pub(super) mod renamed;
mod review;
mod run;
mod steps;
pub(super) mod table;
pub(super) mod telling;
pub(super) mod waiting;
mod word;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui::{
    Context, Entity, EventEmitter, SharedString, Subscription, Task, WeakEntity, prelude::*,
};
use sequelizer_context::atlas::Ledger;
use sequelizer_context::facts::{Facts, Line};
use sequelizer_context::fits::{self, Choice, Stats, UnknownCode, unknown_codes};
use sequelizer_context::{Catalog, Name, Table};
use sequelizer_store::{Error, KeptAs, Store};

pub(super) use self::against::{mine_label, says_otherwise};
pub(super) use self::asking::Asking;
use self::asking::AskingEvent;
use self::converse::Waiting;
pub(super) use self::converse::{Finished, Progress, nothing_described};
use self::data::Known;
pub(super) use self::page::{MARK, standing};
use self::past::Past;
use self::review::Reviewing;
use self::run::Run;
pub(super) use self::telling::Telling;
use super::assistant::Assistant;
use super::assistant::unset::Unset;
use super::uses::Uses;
use crate::ai_switch;
use crate::local::Local;
use kept::Place;

/// What Meaning asks of the window.
pub(super) enum MeaningEvent {
    /// What is known changed: answers read it again.
    Changed,
    /// What is known was read, the first time or again.
    Read,
    /// What this schema holds: its page.
    About(Box<str>),
    /// This table's Meaning.
    Open(Name),
    /// A question, a dashboard or a conversation: where it lives.
    OpenKept(KeptAs),
    /// Ask the server's statistics about these columns, to compare what
    /// is known with this environment: [`Meaning::compared`].
    Compare(Vec<(Name, Vec<Box<str>>)>),
}

/// What the page draws of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    /// Nothing is described: only the offer.
    Nothing,
    /// Asked once: what to describe, and from what.
    Setup,
    Running,
    Described,
    /// What the AI would change, to keep or leave.
    Review,
    /// Every change to what is known.
    History,
    /// What this environment speaks against.
    Fitting,
    /// The person's questions, asked again.
    Asked,
}

impl Stage {
    /// Whether it takes the page's whole room.
    pub(super) const fn is_whole(self) -> bool {
        matches!(
            self,
            Self::Setup
                | Self::Running
                | Self::Review
                | Self::History
                | Self::Fitting
                | Self::Asked
        )
    }
}

/// What the person picked on the setup.
#[derive(Debug, Default)]
struct Setup {
    /// Schemas whose tick was changed from what it started as.
    turned: BTreeSet<Box<str>>,
    /// A few values too, or names only; `None` is values where allowed.
    values: Option<bool>,
}

impl Setup {
    /// Whether `schema` is described.
    fn ticks(&self, schema: &data::Schema) -> bool {
        schema.aside.is_none() != self.turned.contains(&schema.name)
    }
}

pub(super) struct Meaning {
    place: Place,
    /// The window's assistant: it reads and writes through it.
    assistant: WeakEntity<Assistant>,
    /// This window's catalog, once read.
    catalog: Option<Arc<Catalog>>,
    known: Option<Known>,
    failed: Option<SharedString>,
    /// Why what is known couldn't be read, until it is: apart from `failed`,
    /// which a read that goes well says nothing of.
    unread: Option<SharedString>,
    reading: Option<Task<()>>,
    setup: Option<Setup>,
    run: Option<Run>,
    /// How many runs there were: the newest's id.
    runs: u64,
    /// Tables the last run couldn't describe, and why the first wasn't.
    missed: Option<SharedString>,
    past: Option<Past>,
    /// The changes to check, while open.
    reviewing: Option<Reviewing>,
    /// A description just ended: they are opened once read, if any wait.
    review_next: bool,
    /// What keeping or leaving one came to.
    settled: Option<review::Done>,
    /// What is kept that reads each table: the window's.
    uses: Entity<Uses>,
    /// How this environment differs, while open.
    fitting: Option<fitting::Fitting>,
    /// The person's questions asked again, while open.
    asked: Option<asked::Asked>,
    /// Conversations that asked for a description.
    waiting: Waiting,
    /// The server was asked for its statistics, and hasn't said or
    /// couldn't: not asked again until what is known is read afresh.
    comparing: bool,
    /// A person asked for that, and it hasn't answered.
    checking: bool,
    asking: Option<(Entity<Asking>, Subscription)>,
    /// A word being written, over the page.
    word: Option<(Entity<word::Word>, Subscription)>,
    /// The session a word is tried through.
    reader: Option<WeakEntity<super::questions::reader::Reader>>,
    telling: Entity<Telling>,
    /// `SEQUELIZER_DEV_MEANING`, until pressed once.
    dev: Option<String>,
}

impl EventEmitter<MeaningEvent> for Meaning {}

impl Meaning {
    pub(super) fn new(
        place: Place,
        catalog: Option<Arc<Catalog>>,
        (assistant, uses): (WeakEntity<Assistant>, Entity<Uses>),
        cx: &mut Context<Self>,
    ) -> Self {
        let owner = cx.weak_entity();
        let telling = cx.new(|cx| Telling::new(owner, None, cx));
        let mut meaning = Self {
            place,
            assistant,
            catalog,
            known: None,
            failed: None,
            unread: None,
            reading: None,
            setup: None,
            run: None,
            runs: 0,
            missed: None,
            past: None,
            reviewing: None,
            review_next: false,
            settled: None,
            uses,
            fitting: None,
            asked: None,
            waiting: Waiting::default(),
            comparing: false,
            checking: false,
            asking: None,
            word: None,
            reader: None,
            telling,
            dev: crate::switches::var("SEQUELIZER_DEV_MEANING").ok(),
        };
        meaning.load(cx);
        meaning
    }

    /// The window's catalog was read (again).
    pub(super) fn set_catalog(&mut self, catalog: Arc<Catalog>, cx: &mut Context<Self>) {
        self.catalog = Some(catalog);
        self.refresh(cx);
    }

    /// Whether it is about the database `key` names.
    pub(super) fn is_about(&self, place: &Place) -> bool {
        self.place.key == place.key && self.place.label == place.label
    }

    /// Whether what it knows is kept under `key`.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) fn is_kept_under(&self, key: &str) -> bool {
        *self.place.key.0 == *key
    }

    /// The store's key for something of this database's own, `of` one of
    /// its schemas.
    pub(super) fn kept_as(&self, what: &str, of: &str) -> String {
        let key = &self.place.key;
        format!("{what}:{}/{}/{of}", key.0, key.1)
    }

    /// Whether its schemas have names people know, or one only stands for
    /// the database.
    pub(super) fn names_schemas(&self) -> bool {
        !self.place.dialect.is_mysql()
    }

    /// Where it is, once its environment may have changed.
    pub(super) fn set_place(&mut self, place: Place, cx: &Context<Self>) {
        self.place = place;
        self.load(cx);
    }

    pub(super) fn stage(&self) -> Stage {
        if self.run.is_some() {
            Stage::Running
        } else if self.setup.is_some() {
            Stage::Setup
        } else if self.reviewing.is_some() {
            Stage::Review
        } else if self.past.is_some() {
            Stage::History
        } else if self.fitting.is_some() {
            Stage::Fitting
        } else if self.asked.is_some() {
            Stage::Asked
        } else if self.known.as_ref().and_then(Known::described).is_some() {
            Stage::Described
        } else {
            Stage::Nothing
        }
    }

    /// What is known of a table, once anything is.
    pub(super) fn facts_of(&self, name: &Name) -> Option<&Facts> {
        self.known.as_ref()?.facts.get(name)
    }

    /// Whether a model could take in what a person says here.
    pub(super) fn answers(&self, cx: &gpui::App) -> bool {
        self.known.as_ref().is_some_and(|k| k.model.is_some()) && self.ai_on(cx)
    }

    /// What `schema` holds, where anyone said.
    pub(super) fn holds(&self, schema: &str) -> Option<&Line> {
        self.known.as_ref()?.holds.get(schema)?.holds.as_ref()
    }

    /// The tables of `schema`, as the catalog was read last.
    pub(super) fn tables_of(&self, schema: &str) -> Vec<&Table> {
        let catalog = self.known.as_ref().and_then(|known| known.catalog.as_ref());
        catalog
            .into_iter()
            .flat_map(|catalog| catalog.tables())
            .filter(|table| *table.name.schema == *schema)
            .collect()
    }

    /// One table, as the catalog was read last.
    pub(super) fn table(&self, name: &Name) -> Option<&Table> {
        self.known.as_ref()?.catalog.as_ref()?.get(name)
    }

    /// Whether anything is said of any table: here, or in its comments.
    pub(super) fn knows_a_table(&self) -> bool {
        self.known.as_ref().is_some_and(|known| {
            let commented = |table: &Table| table.columns.iter().any(|c| c.comment.is_some());
            let catalog = known.catalog.as_ref();
            !known.facts.is_empty() || catalog.is_some_and(|c| c.tables().iter().any(commented))
        })
    }

    /// Table `name`, what of what is known of it is used on this
    /// environment, and who said each line.
    pub(super) fn used_here(&self, name: &Name) -> Option<(&Table, Cow<'_, Facts>, &Ledger)> {
        let known = self.known.as_ref()?;
        let table = known.catalog.as_ref()?.get(name)?;
        let used = known.facts.get(name).map_or_else(
            || Cow::Owned(Facts::default()),
            |facts| match known.compared.fits.get(name) {
                Some(fit) => {
                    let here = self.environment();
                    Cow::Owned(fits::in_use(facts, &fit.differences, &fit.choices, &here))
                }
                None => Cow::Borrowed(facts),
            },
        );
        Some((table, used, &known.ledger))
    }

    /// Values coded columns hold on this environment that nobody has said
    /// the meaning of, from the statistics read last.
    pub(super) fn unknown_codes(&self) -> Vec<(Name, UnknownCode)> {
        let Some(known) = &self.known else {
            return Vec::new();
        };
        let here = known.compared.here;
        let (Some(catalog), Some(stats)) = (
            known.catalog.as_ref(),
            here.and_then(|here| known.compared.stats.get(&here)),
        ) else {
            return Vec::new();
        };
        known
            .facts
            .iter()
            .filter_map(|(name, facts)| Some((catalog.get(name)?, facts, stats.get(name)?)))
            .flat_map(|(table, facts, stats)| {
                unknown_codes(table, facts, stats)
                    .into_iter()
                    // Each line keeps its own copy of the table's name.
                    .map(|code| (table.name.clone(), code))
            })
            .collect()
    }

    /// The question being asked, drawn over the page.
    pub(super) fn asking(&self) -> Option<&Entity<Asking>> {
        self.asking.as_ref().map(|(asking, _)| asking)
    }

    /// Whether AI is on for this connection.
    fn ai_on(&self, cx: &gpui::App) -> bool {
        ai_switch::on(self.place.connection, cx)
    }

    /// AI was turned off here: a description under way ends, keeping what
    /// is done, and one being set up is put away.
    pub(super) fn turned_off(&mut self, cx: &mut Context<Self>) {
        self.setup = None;
        self.reviewing = None;
        if self.run.is_some() {
            self.end(cx);
        }
        cx.notify();
    }

    /// Where the person says what is wrong or missing, while a model
    /// answers.
    pub(super) fn telling(&self, cx: &gpui::App) -> Option<&Entity<Telling>> {
        (self.answers(cx) && self.stage() == Stage::Described).then_some(&self.telling)
    }

    /// Reads what is known again; what is shown stays until it comes.
    pub(super) fn load(&mut self, cx: &Context<Self>) {
        // The job's own copies: where to read, and the catalog's handle.
        let place = self.place.clone();
        let catalog = self.catalog.as_ref().map(Arc::clone);
        let asking = cx
            .global::<Local>()
            .ask(move |store| data::read(store, &place, catalog));
        self.reading = Some(cx.spawn(async move |meaning, cx| {
            let read = asking.await;
            meaning
                .update(cx, |meaning, cx| {
                    match read {
                        Some(Ok(known)) => {
                            meaning.known = Some(known);
                            meaning.unread = None;
                            if std::mem::take(&mut meaning.review_next) && meaning.waits(cx) > 0 {
                                meaning.open_review(cx);
                            }
                            meaning.work_out_fitting();
                            cx.emit(MeaningEvent::Read);
                            meaning.compare(cx);
                            meaning.tell_waiting(cx);
                        }
                        Some(Err(error)) => {
                            meaning.unread = Some(error.to_string().into());
                            meaning.let_waiting_go();
                        }
                        None => {
                            meaning.unread = Some(CLOSED.into());
                            meaning.let_waiting_go();
                        }
                    }
                    meaning.dev_press(cx);
                    cx.notify();
                })
                .ok();
        }));
    }

    /// Asks for this environment's statistics when it is time.
    fn compare(&mut self, cx: &mut Context<Self>) {
        let wanted = self.known.as_mut().and_then(|k| k.compared.wanted.take());
        if let Some(asked) = wanted
            && !self.comparing
        {
            self.comparing = true;
            cx.emit(MeaningEvent::Compare(asked));
        }
    }

    /// What the server said of the columns it was asked about; `None`
    /// when it couldn't: what was read before stands.
    pub(super) fn compared(
        &mut self,
        asked: Vec<(Name, Vec<Box<str>>)>,
        found: Option<BTreeMap<Name, Stats>>,
        cx: &mut Context<Self>,
    ) {
        let asked_for = std::mem::take(&mut self.checking);
        self.comparing = false;
        let (Some(found), Some(catalog)) = (found, self.catalog.as_ref().map(Arc::clone)) else {
            if asked_for {
                self.failed = Some("Its statistics couldn't be read just now.".into());
                cx.notify();
            }
            return;
        };
        self.keep(
            move |store, place| match &place.environment {
                Some(here) => {
                    let at = (place.scope(), here.id);
                    fit::keep_stats(store, at, &catalog, &asked, found)
                }
                None => Ok(()),
            },
            |meaning, (), cx| {
                meaning.comparing = false;
                meaning.changed(cx);
            },
            cx,
        );
    }

    /// Refresh: what is known is read again, and the statistics with it
    /// if they couldn't be before.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.comparing = false;
        self.load(cx);
    }

    /// Keeps what a person said of a line that differs here.
    fn choose(&self, name: &Name, line: &str, choice: Choice, cx: &Context<Self>) {
        // The job's own copies.
        let (name, line) = (name.clone(), Box::<str>::from(line));
        let catalog = self.catalog.as_ref().map(Arc::clone);
        self.keep(
            move |store, place| match (&place.environment, &catalog) {
                (Some(here), Some(catalog)) => {
                    let at = (place.scope(), here.id);
                    fit::choose(store, at, catalog, (&name, &line), &choice)
                }
                _ => Ok(()),
            },
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
    }

    /// Runs `job` on the store's thread for this database, then `then`
    /// with what it gave; a failure is said on the page.
    fn keep<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Store, &Place) -> Result<T, Error> + Send + 'static,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        self.kept(
            job,
            move |meaning, kept, cx| match kept {
                Ok(value) => then(meaning, value, cx),
                Err(why) => meaning.failed = Some(why),
            },
            cx,
        );
    }

    /// Why the last thing asked of it wasn't done.
    pub(super) fn failed(&self) -> Option<&SharedString> {
        self.failed.as_ref().or(self.unread.as_ref())
    }

    /// [`Self::keep`], with `then` told why where it couldn't be.
    fn kept<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Store, &Place) -> Result<T, Error> + Send + 'static,
        then: impl FnOnce(&mut Self, Result<T, SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        // The job's own copy of where.
        let place = self.place.clone();
        let keeping = cx.global::<Local>().ask(move |store| job(store, &place));
        cx.spawn(async move |meaning, cx| {
            let kept = keeping.await;
            meaning
                .update(cx, |meaning, cx| {
                    let kept = match kept {
                        Some(kept) => kept.map_err(|error| format!("Not kept: {error}").into()),
                        None => Err(CLOSED.into()),
                    };
                    then(meaning, kept, cx);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Something was kept: read it again, and answers read it too.
    pub(super) fn changed(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
        self.load_past(cx);
        cx.emit(MeaningEvent::Changed);
    }

    /// Describe it: what would be read is said first.
    pub(super) fn set_up(&mut self, cx: &mut Context<Self>) {
        if self.run.is_none() && self.ai_on(cx) {
            self.setup = Some(Setup::default());
            self.failed = None;
            // The rights may have changed since.
            self.load(cx);
            cx.notify();
        }
    }

    /// Set while no model answers, once that is known.
    pub(super) fn unset(&self) -> Option<Unset> {
        let known = self.known.as_ref()?;
        known.model.is_none().then(|| Unset::new(known.keyless))
    }

    fn cancel_setup(&mut self, cx: &mut Context<Self>) {
        self.setup = None;
        cx.notify();
    }

    /// Answer them: the questions, one at a time.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(known) = self.known.as_ref().filter(|k| !k.asks.is_empty()) else {
            return;
        };
        // The dialog's own copies: they go as they are answered.
        let asks = known.asks.clone();
        let asking = cx.new(|cx| Asking::new(asks, cx));
        let events = cx.subscribe(&asking, |meaning, _, event, cx| {
            if matches!(event, AskingEvent::Closed) {
                meaning.asking = None;
                cx.notify();
            }
            meaning.answered(event, cx);
        });
        self.asking = Some((asking, events));
        cx.notify();
    }

    /// Keeps an answer as it is given.
    fn answered(&self, event: &AskingEvent, cx: &Context<Self>) {
        let AskingEvent::Answered(ask, answer) = event else {
            return;
        };
        // The store's job owns them.
        let table = self.catalog.as_ref().and_then(|c| c.get(&ask.table));
        let (ask, answer, table) = (ask.clone(), answer.clone(), table.cloned());
        self.keep(
            move |store, place| data::keep_answer(store, place, &ask, &answer, table.as_ref()),
            |meaning, (), cx| meaning.changed(cx),
            cx,
        );
    }

    /// For development, never in normal use: `SEQUELIZER_DEV_MEANING=
    /// setup|names|start|ask|review|history|differs|asked` shows the setup (with names only picked),
    /// starts it (which calls the answers model: point it at a local
    /// server), shows the first question, the changes to check, History, how this environment differs or your questions asked again;
    /// `schema:<name>` opens that schema's page, `word:<name>`
    /// asks about that word, a new one if nobody uses it; once, after the catalog is
    /// read. Use a scratch `SEQUELIZER_STORE`.
    fn dev_press(&mut self, cx: &mut Context<Self>) {
        if self.catalog.is_none() {
            return;
        }
        let Some(press) = self.dev.take() else {
            return;
        };
        match press.as_str() {
            "setup" => self.setup = Some(Setup::default()),
            "names" => {
                self.setup = Some(Setup {
                    values: Some(false),
                    ..Setup::default()
                });
            }
            "start" => {
                self.setup = Some(Setup::default());
                self.start(cx);
            }
            "ask" => self.ask(cx),
            "history" | "history!" => {
                self.open_past(cx);
                if let Some(past) = &mut self.past {
                    past.dev_unfold = press.ends_with('!');
                }
            }
            "review" => self.open_review(cx),
            "differs" => self.open_fitting(cx),
            "asked" | "asked!" => {
                self.open_asked(cx);
                if let Some(asked) = &mut self.asked {
                    asked.dev_ask = press.ends_with('!');
                }
            }
            press => {
                if let Some(name) = press.strip_prefix("word:") {
                    self.open_word(Some(name), cx);
                } else if let Some(schema) = press.strip_prefix("schema:") {
                    cx.emit(MeaningEvent::About(schema.into()));
                }
            }
        }
    }
}

const CLOSED: &str = "Sequelizer's own file isn't open.";
