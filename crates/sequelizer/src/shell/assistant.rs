//! The window's assistant, which Converse draws: it reads and explains, and
//! never changes the database.
//!
//! A question goes out with the tables the person added and what it is about
//! (cut to what the connection's privacy allows), the tables it seems to
//! need from the catalog, and the rules. The model may look tables up in
//! the catalog, and, where the connection's AI access and privacy allow,
//! run reads and plans through the AI's own connection: a read-only session
//! with limits, personal columns withheld, every statement in the audit log.
//! Anything that would change data comes back as SQL for the person.
//!
//! The turn loop runs here, on the UI thread, awaiting work it hands to the
//! IO thread (the model's steps, the reads) and to the store (setup, audit,
//! spend). The conversation travels to the IO thread for each step and back.

pub mod about;
mod again;
mod aged;
mod aside;
pub(super) mod ask;
mod changed;
pub(super) mod controls;
pub mod converse;
pub mod describe;
pub mod draft;
pub mod edit;
mod exchanges;
mod keep;
pub mod narrow;
mod noticed;
mod own;
mod quiet;
mod report;
pub mod reshape;
mod settle;
pub(super) use own::{Slow, changed_said};
mod steps;
mod table_card;
mod thinking;
mod thread;
mod tier;
pub(in crate::shell) mod unset;
pub(super) mod view;
pub(in crate::shell) mod writes;

use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::settings::Page;
use gpui::{
    AppContext as _, AsyncApp, Context, Entity, EventEmitter, SharedString, Subscription, Task,
    WeakEntity,
};
use sequelizer_ai::{Call, Cause, Conversation, Gateway, Group, Spend, Tool, Trouble};
use sequelizer_context::fits::{self, Choice};
use sequelizer_context::{Behind, Brief, Budget, Catalog, Known, Name, Reads, ToolSpec};
use sequelizer_engine::monitor::Held;
use sequelizer_engine::result::Limits;
use sequelizer_engine::{
    AiAccess, AiPrivacy, AiScope, Capabilities, Dialect, Marked, Personal, Protection, Running,
};
use sequelizer_sql::blanks;
use sequelizer_store::{
    Actor, Audit, ConnectionAi, Environment, KeyFrom, SavedConnection, Scope, Written,
};

use crate::ai::{self, Answers, Key, MonthLimit};
use crate::ai_reader::AiReader;
use crate::ai_switch;
use crate::db::{Connection, Target};
use crate::field::{FieldEvent, TextField};
use crate::io::Io;
use crate::local::Local;
use crate::textarea::TextArea;
use crate::windows;
use unset::Unset;

use self::about::{About, Onto};
use super::dashboards::errand::MadeFor;
use super::meaning::fit::{self, Fitted, Unasked, fitted};
use super::questions::reader::Reader;

/// The most steps one answer may take: a look or two in the catalog, a
/// few queries, and the answer. More means the model is going in circles.
const MAX_STEPS: usize = 8;

/// The questions (with their steps and answers) sent again with each new
/// one: a long conversation sends its recent part.
const SENT_QUESTIONS: usize = 12;

/// The longest question sent: past it, long SQL belongs in a query tab,
/// which the assistant sees (cut to `LOOKING_AT_CHARS`) in Looking at.
const QUESTION_CHARS: usize = 8_000;

/// What a conversation tells the shell.
pub enum AssistantEvent {
    /// The person asked this: the shell shows Converse, then asks.
    Ask(Box<str>),
    /// Open this SQL in a new tab.
    OpenSql(Box<str>),
    /// Open an answer's query in a tab called `name`, to look into or
    /// change and send back.
    /// `took` is how long its rows took, where they are on its card.
    OpenAnswer {
        name: SharedString,
        sql: Box<str>,
        took: Option<Duration>,
    },
    /// See whether an answer's query could be faster.
    Slow(Slow),
    /// Keep the answer of the turn with this id as a question.
    Keep(u64),
    /// Show dashboard `0`, which an answer kept as question `1` is on.
    Dashboard(i64, i64),
    /// Put the answer of the turn with this id on a dashboard.
    Put(u64),
    /// Show the question an answer was kept as.
    Question(i64),
    /// Show what a question was about, where it is from.
    Open(Rc<About>),
    /// Put the answer of the turn with this id on the dashboard its
    /// conversation is about: in the tile's place, or beside it.
    OnTile(u64, Onto),
    /// Put the answer of the turn with this id where it was asked from: its
    /// question, or its query tab.
    Home(u64),
    /// Go where an answer's link leads: the person pressed its button.
    Go(Going),
    /// Show this wait in Monitor.
    Waits(Rc<Held>),
    /// Open the SQL that ends the session at its head.
    EndWait(Rc<Held>),
    /// Go on asking about this table, a column of it.
    AskTable(Box<str>),
    /// The conversation shown changed: one was reopened or started, or
    /// a turn was kept in it.
    Kept,
    /// Put right what stopped an answer: a key, an address, a model.
    Settle(Page),
    /// Show what is known: the person pressed its button.
    Known(describe::Known),
    /// Ask about a line of this table that differs here: on its Meaning
    /// tab.
    Differs(Name, Box<str>),
}

/// A place an answer's link leads to, checked against this window: owned,
/// to travel in an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Going {
    Query,
    /// The database's own page.
    Database,
    Saved,
    Monitor,
    Optimise,
    Table {
        schema: Box<str>,
        table: Box<str>,
        /// The column it is about, when the link names one.
        column: Option<Box<str>>,
    },
}

/// A question waiting to be asked: what it is about, and the person's own
/// SQL when that is what they sent.
#[derive(Debug)]
struct Queued {
    question: Box<str>,
    about: Option<Rc<About>>,
    own: Option<Rc<own::Own>>,
    aside: bool,
}

/// The connection the window is on, as the assistant needs it.
#[derive(Debug, Clone)]
pub struct Place {
    pub label: Box<str>,
    pub database: Box<str>,
    /// The engine and its version: "PostgreSQL 16.4".
    pub engine: Box<str>,
    pub environment: Option<Environment>,
    /// Where what is known about the database is kept: the store's keys.
    pub knowledge: (Box<str>, Box<str>),
    /// The saved connection, if it is one: its AI settings and Keychain
    /// items are kept under its id.
    pub saved: Option<SavedConnection>,
    /// The window's own session: drafted writes the person approves run
    /// in it, as them.
    pub connection: Connection,
}

impl Place {
    /// Whether `other` is the same database on the same server.
    fn is_about(&self, other: &Self) -> bool {
        self.knowledge == other.knowledge && self.connection.goes_where(&other.connection)
    }

    /// The kind of environment the rules follow. Unknown counts as
    /// protected: the strictest defaults.
    fn protection(&self) -> Protection {
        self.environment
            .as_ref()
            .map_or(Protection::Protected, |e| e.protection)
    }
}

/// What this connection lets the assistant do, and which model answers:
/// read from the store when Converse opens and before each question.
#[derive(Debug, Clone)]
pub(super) struct Rules {
    /// The saved connection they are for: its AI switch.
    connection: Option<i64>,
    /// `vendor/model`, or `None` when no model is set up for answers.
    model: Option<Box<str>>,
    /// A cheaper one beside it, where the person turned that on.
    tiered: Option<ai::Tiered>,
    /// The provider chosen, where its key isn't here: then no model.
    keyless: Option<&'static str>,
    key: KeyFrom,
    address: Option<Box<str>>,
    access: AiAccess,
    privacy: AiPrivacy,
    /// What the AI may read: its reads are refused outside it, and the
    /// model is told only of the tables in it.
    scope: AiScope,
    /// Its reads run without asking, where its access lets it run them.
    unasked: bool,
    /// The month's limit set in Settings and the spend so far, if there
    /// is a limit.
    budget: Option<MonthLimit>,
    /// What people wrote about this database and its tables.
    /// Less the lines that don't fit this environment.
    knowledge: Arc<[Written]>,
    /// Those lines, while nobody has been asked about them.
    differs: Arc<[Unasked]>,
    /// What this server is to be asked before the lines are relied on.
    wanted: Option<fit::Asked>,
}

impl Rules {
    /// Who starts the queries it writes.
    const fn running(&self) -> Running {
        Running::of(self.access, self.unasked)
    }

    /// Whether these let the AI do or read less than `before` did.
    fn tighter_than(&self, before: &Self) -> bool {
        self.access < before.access
            || (before.unasked && !self.unasked)
            || self.scope != before.scope
            || self.tells_less_than(before)
    }

    fn tells_less_than(&self, before: &Self) -> bool {
        self.privacy.sample_rows < before.privacy.sample_rows
            || self.privacy.personal < before.privacy.personal
            || (before.privacy.query_text && !self.privacy.query_text)
    }

    /// Whether what was read under `before` may be more than the one who
    /// answers now may be told: less is sent, or somebody else gets it.
    fn may_not_be_told(&self, before: &Self) -> bool {
        let who = |rules: &Self| rules.model.as_deref().and_then(ai::vendor_of);
        self.tells_less_than(before)
            || self.scope != before.scope
            || who(self) != who(before)
            || self.address != before.address
    }

    /// The AI's session may run reads here. Their rows go to the model
    /// only where `reads` says so; the person sees them either way.
    fn runs(&self) -> bool {
        self.running() > Running::ByYou
    }

    /// What the AI's reads may cost here, if it may run any: reads need
    /// both the access level and rows to be sent.
    fn reads(&self) -> Option<Reads> {
        let limits = Limits::default();
        (self.runs() && self.privacy.sample_rows > 0).then(|| Reads {
            rows: u32::from(self.privacy.sample_rows),
            timeout_secs: limits.statement_timeout.as_secs(),
            withholds_personal: self.privacy.personal != Personal::Sent,
        })
    }
}

/// What the model did on its way to an answer, as Converse shows it.
#[derive(Debug, Clone)]
pub(super) enum Trace {
    /// A table's knowledge that went with the question, and how it went:
    /// its size, or that it is out of date.
    Remembered { table: Box<str>, note: Box<str> },
    /// A look in the catalog.
    Looked { tool: &'static str, what: Box<str> },
    /// A statement it ran (or tried to): the SQL and what happened.
    Ran {
        sql: Box<str>,
        said: Box<str>,
        ok: bool,
        how: How,
    },
    /// A step of the model's own, which chose what to do next or wrote the
    /// answer: its thinking, as far as its provider tells it.
    Thought {
        said: &'static str,
        words: Box<str>,
        ms: u64,
        spend: Spend,
    },
}

/// What the trace says of a timing the person refused: nothing ran.
pub(super) const NOT_ALLOWED: &str = "not allowed by you";

impl Trace {
    /// A statement that reached the database (refused there or not).
    pub(super) fn ran(&self) -> bool {
        matches!(self, Self::Ran { said, .. } if &**said != NOT_ALLOWED)
    }
}

/// How a statement was run for the AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum How {
    /// Its rows read.
    Read,
    /// Planned, not run.
    Plan,
    /// Run to time its plan, once the person allowed it.
    Timed,
}

impl How {
    /// The tool's name, as the model called it.
    pub(super) const fn tool(self) -> &'static str {
        match self {
            Self::Read => "run_query",
            Self::Plan => "explain",
            Self::Timed => "explain_analyze",
        }
    }
}

/// What the person said to running a query to time it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    Once,
    /// This and every later one of its kind in the conversation.
    Thread,
    Deny,
}

/// A read or a timing waiting for the person.
pub(super) struct Pending {
    /// The turn it belongs to.
    pub(super) turn: u64,
    pub(super) sql: Box<str>,
    /// A read, or a run to time it.
    pub(super) how: How,
    decide: tokio::sync::oneshot::Sender<Decision>,
}

#[derive(Debug, Clone)]
pub(super) enum State {
    Working(&'static str),
    Done,
    /// Ended early, and why.
    Stopped(Box<str>),
    Failed {
        trouble: Trouble,
        /// The page of Settings › General that puts it right, if one does.
        settings: Option<Page>,
    },
}

/// Whether the connection's tables are known: the brief is written from
/// them, and a question asked before they are waits for them.
#[derive(Debug, Clone)]
enum Tables {
    Reading,
    Read,
    /// They couldn't be read, and why: the model is told, not left to
    /// think the database empty.
    Unread(Box<str>),
}

/// Which of two models answers, where there are two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// As picked in Settings: the cheaper first, or one of them.
    Usual,
    /// The stronger, which took over.
    Stronger,
}

/// One question and its answer.
#[derive(Debug, Clone)]
pub(super) struct Turn {
    /// Told apart from turns asked after the conversation was cleared, for a
    /// drafted write that finishes after it.
    id: u64,
    question: Box<str>,
    trace: Vec<Trace>,
    answer: String,
    state: State,
    spend: Spend,
    model: Box<str>,
    /// The stronger of two models answers it, as the cheaper wasn't sure
    /// of it or of one before it, or as the person asked.
    by: By,
    /// The drafted writes in the answer that the person acted on, by the
    /// answer part they are.
    writes: Vec<(usize, writes::WriteStage)>,
    /// Reopened from the store: its drafted writes are from another
    /// session, whose trials and approvals weren't kept, so none runs
    /// from here.
    earlier: bool,
    /// The words of the step being answered, as they arrive: joined to
    /// `answer` when the step ends. Never kept.
    streaming: String,
    /// What the model is thinking in the step it is at: its step's once
    /// that ends. Never kept.
    thinking: String,
    /// Read in phases, when it asks for figures.
    ask: Option<ask::Asking>,
    /// When it was asked, and how long its answer took once it ended.
    began: Instant,
    took: Option<u64>,
    /// Its steps shown one by one, or as one line.
    steps_open: bool,
    /// A line it would have used that doesn't fit this environment, said
    /// once, under the first answer it touches.
    differs: Option<Box<Unasked>>,
    /// What the person said of such a line, before this answer was made
    /// again with it.
    settled: Option<settle::Settled>,
    /// Who waits on a table it read, found once it was shown.
    noticed: Option<noticed::Noticed>,
    /// The query, question or tile it is about, when it was asked with
    /// one.
    about: Option<Rc<About>>,
    /// Asked on the side: what is asked after it doesn't go on from it.
    aside: bool,
    /// The person's own SQL, in place of a question.
    own: Option<Rc<own::Own>>,
    /// The description it asked for.
    described: Option<describe::Describing>,
    /// What it said is so, kept before it was answered.
    told: Option<Box<describe::Told>>,
    /// What it said that the rows speak against, not kept.
    against: Option<Box<describe::Against>>,
    /// Its other versions, asked again or another way.
    again: again::Again,
    /// How much of `streaming` is drawn: it catches up with what arrived
    /// a share at a time, a frame at a time, so words flow in rather than
    /// landing in lumps.
    shown: usize,
}

impl Turn {
    /// Draws more of the words that arrived: an eighth of what waits each
    /// frame, at least two bytes, so a long wait drains in about a tenth of
    /// a second and a trickle reads as typing. Whether more is waiting.
    fn reveal(&mut self) -> bool {
        let arrived = self.streaming.len();
        let waiting = arrived.saturating_sub(self.shown);
        if waiting == 0 {
            self.shown = arrived;
            return false;
        }
        let mut to = (self.shown + (waiting / 8).max(2)).min(arrived);
        while !self.streaming.is_char_boundary(to) {
            to += 1;
        }
        self.shown = to;
        self.shown < arrived
    }

    /// The words of the step being answered, as far as they are drawn.
    fn revealed(&self) -> &str {
        self.streaming.get(..self.shown).unwrap_or(&self.streaming)
    }

    /// Whether a line over its answer says what it does, or took: a turn
    /// read in phases and a description say their own.
    fn says_steps(&self) -> bool {
        let working = matches!(self.state, State::Working(_));
        self.ask.is_none() && self.described.is_none() && (working || !self.trace.is_empty())
    }

    /// A step ended with `text`: its thinking and cost join the steps, its
    /// words the answer.
    fn end_step(&mut self, text: &str, last: bool, (started, spend): (Instant, Spend)) {
        self.streaming.clear();
        self.shown = 0;
        self.spend = self.spend.plus(spend);
        self.trace.push(Trace::Thought {
            said: if last {
                "Wrote the answer"
            } else {
                "Thought about what to look up"
            },
            words: std::mem::take(&mut self.thinking).trim().into(),
            ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            spend,
        });
        if !text.trim().is_empty() {
            if !self.answer.is_empty() {
                self.answer.push_str("\n\n");
            }
            self.answer.push_str(text.trim());
        }
        if !last {
            self.state = State::Working("Looking things up…");
        }
    }

    /// Words that arrived for a step that didn't end: they join the
    /// answer, so nothing read is taken away.
    fn keep_streamed(&mut self) {
        let streamed = std::mem::take(&mut self.streaming);
        self.shown = 0;
        if streamed.trim().is_empty() {
            return;
        }
        if !self.answer.is_empty() {
            self.answer.push_str("\n\n");
        }
        self.answer.push_str(streamed.trim());
    }

    fn new(id: u64, question: &str) -> Self {
        Self {
            id,
            question: question.into(),
            trace: Vec::new(),
            answer: String::new(),
            state: State::Working("Reading the settings…"),
            spend: Spend::default(),
            model: Box::default(),
            by: By::Usual,
            writes: Vec::new(),
            earlier: false,
            streaming: String::new(),
            thinking: String::new(),
            own: None,
            ask: None,
            shown: 0,
            began: Instant::now(),
            took: None,
            steps_open: false,
            differs: None,
            settled: None,
            noticed: None,
            about: None,
            aside: false,
            described: None,
            told: None,
            against: None,
            again: again::Again::default(),
        }
    }
}

/// What the person allowed for the rest of this conversation.
#[derive(Debug, Clone, Copy, Default)]
struct Allowed {
    reads: bool,
    timings: bool,
}

pub struct Assistant {
    place: Option<Place>,
    /// The connection's catalog as the model is told it: only the tables
    /// the AI may read. The brief and the catalog tools read it.
    catalog: Arc<Catalog>,
    /// The whole catalog, narrowed into `catalog` by the rules' scope.
    whole: Arc<Catalog>,
    tables: Tables,
    /// A question asked while another was answered, or before the tables
    /// were read: asked as soon as it can be.
    queued: Option<Queued>,
    /// What the next question is about.
    about: Option<Rc<About>>,
    /// The dashboard the conversation was started for, and its name.
    made_for: Option<(MadeFor, SharedString)>,
    /// It is asked on the side.
    aside: bool,
    /// The menu open over an answer that was pressed.
    offered: Option<changed::Open>,
    /// The turn whose question the composer holds, to be asked another way.
    editing: Option<u64>,
    /// The tables the person added to the question, `schema.table` each.
    attached: Vec<Box<str>>,
    rules: Option<Rules>,
    composer: Entity<TextArea>,
    turns: Vec<Turn>,
    /// The conversation so far. `None` while a step has it on the IO thread.
    conversation: Option<Conversation>,
    reader: Option<AiReader>,
    /// The kept thread being read, to be shown: a question waits for it.
    opening: Option<i64>,
    /// A query and the faster one to use in its place, once the
    /// conversation being opened is shown.
    faster: Option<(Box<str>, Box<str>)>,
    /// Kept answers being read again.
    reading_again: Option<Task<()>>,
    /// The window's own read-only session, for what the person runs here.
    own: Option<WeakEntity<Reader>>,
    /// What became of "Keep this for next time?", by turn.
    kept: Vec<(u64, keep::Offer)>,
    answering: Option<Task<()>>,
    /// The turn to answer again once it has ended: what it said was kept
    /// while it was still being written to the thread.
    again_after: Option<u64>,
    /// A drafted write being tried or run: one at a time. Kept when the
    /// conversation is cleared, so the write ends and is audited.
    writing: Option<Task<()>>,
    /// The database's name typed to run a drafted write on production.
    /// When the answer being written was asked, and the task that redraws
    /// its elapsed time each second (only while there is one).
    started: Option<(Instant, Task<()>)>,
    /// A question too long to send, by its length in characters: it
    /// stays in the composer until it is cut down.
    too_long: Option<usize>,
    /// Kept with the subscription that redraws the card as it is typed.
    confirm: Option<(Entity<TextField>, Subscription)>,
    /// Turns asked so far: the next one's id.
    asked: u64,
    /// The thread on disk the turns belong to, once the first is kept.
    thread: Option<i64>,
    /// Reading a thread to show.
    opening_task: Option<Task<()>>,
    /// A timing waiting for the person; dropped, it counts as denied.
    pending: Option<Pending>,
    allowed: Allowed,
    loading: Option<Task<()>>,
    /// What questions are read against: the tables' facts and the database's.
    grounds: Option<Arc<ask::Grounds>>,
    /// What the composer's words mean here, as they are typed.
    glimpses: Vec<sequelizer_context::ask::Glimpse>,
    /// The newest answer read in phases, while it may go on.
    session: Option<ask::Session>,
    /// Writing, checking or running it.
    asking_task: Option<Task<()>>,
    /// The cheaper model's other try at the newest question.
    beside: Option<ask::Beside>,
    /// The conversation goes on with the stronger of two models.
    by: By,
    /// What the model was sent and said of late, for a report.
    exchanges: exchanges::Exchanges,
    /// The field for what a word that matched nothing means.
    meaning: Option<ask::Meaning>,
    /// Set for one out of sight, which only writes queries.
    quiet: Option<quiet::Quiet>,
    /// The window's Meaning, and its run followed.
    known: Option<(WeakEntity<super::meaning::Meaning>, Subscription)>,
    _events: Subscription,
}

impl EventEmitter<AssistantEvent> for Assistant {}

impl Assistant {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let composer =
            cx.new(|cx| TextArea::new("", cx).with_placeholder("Ask about this database…"));
        let events = cx.subscribe(&composer, |assistant, _, event: &FieldEvent, cx| {
            if matches!(event, FieldEvent::Changed) {
                if assistant.too_long.is_some() {
                    assistant.too_long = None;
                    cx.notify();
                }
                assistant.glance(cx);
            }
            if matches!(event, FieldEvent::Submit) {
                assistant.submit(cx);
            }
        });
        Self {
            place: None,
            catalog: Arc::default(),
            whole: Arc::default(),
            tables: Tables::Reading,
            queued: None,
            made_for: None,
            about: None,
            aside: false,
            editing: None,
            attached: Vec::new(),
            rules: None,
            composer,
            turns: Vec::new(),
            conversation: Some(Conversation::new()),
            reader: None,
            opening: None,
            faster: None,
            offered: None,
            reading_again: None,
            own: None,
            kept: Vec::new(),
            answering: None,
            again_after: None,
            writing: None,
            confirm: None,
            too_long: None,
            started: None,
            asked: 0,
            thread: None,
            opening_task: None,
            pending: None,
            allowed: Allowed::default(),
            loading: None,
            grounds: None,
            glimpses: Vec::new(),
            session: None,
            asking_task: None,
            beside: None,
            by: By::Usual,
            exchanges: exchanges::Exchanges::default(),
            meaning: None,
            quiet: None,
            known: None,
            _events: events,
        }
    }

    /// What the person runs here is read through `reader`.
    pub fn read_through(&mut self, reader: &Entity<Reader>) {
        self.own = Some(reader.downgrade());
    }

    /// Set while no model answers questions here.
    fn unset(&self) -> Option<Unset> {
        let rules = self.rules.as_ref()?;
        rules.model.is_none().then(|| Unset::new(rules.keyless))
    }

    /// The window's connection, when it opens, comes back or changes
    /// database: what was asked about another no longer applies.
    pub fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        let before = self.place.replace(place);
        let same = match (&before, &self.place) {
            (Some(before), Some(now)) => before.is_about(now),
            // A conversation read before the window connected stays, and
            // what was asked in it goes once the tables are read.
            _ => true,
        };
        if same && before.is_some() {
            // Back after it was lost: the AI's own session went with it,
            // and the tables known stand until they are read again.
            self.reader = None;
        } else {
            self.catalog = Arc::default();
            self.tables = Tables::Reading;
        }
        if !same {
            self.forget(cx);
        }
        self.dev_reopen(cx);
        self.regrounded(cx);
    }

    /// The same database is another environment now, or another database's:
    /// its tables are as they were read. What was said of one database
    /// isn't carried to another.
    pub fn moved(&mut self, place: Place, cx: &mut Context<Self>) {
        let own = self.place.as_ref().map(|place| &place.knowledge);
        let same = own == Some(&place.knowledge);
        self.place = Some(place);
        if !same {
            self.forget(cx);
        }
        self.regrounded(cx);
    }

    pub fn set_catalog(&mut self, catalog: Arc<Catalog>, cx: &mut Context<Self>) {
        self.whole = catalog;
        self.narrow();
        self.tables = Tables::Read;
        self.regrounded(cx);
        self.ask_queued(cx);
        cx.notify();
    }

    /// Whether the database's tables are still being read.
    pub const fn reads_tables(&self) -> bool {
        matches!(self.tables, Tables::Reading)
    }

    /// As before the tables were read; what they were, to hand back.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn unread_tables(&mut self) -> Arc<Catalog> {
        self.tables = Tables::Reading;
        self.catalog = Arc::default();
        std::mem::take(&mut self.whole)
    }

    /// The tables couldn't be read: questions are answered without them,
    /// and the model is told why.
    pub fn catalog_failed(&mut self, why: &str, cx: &mut Context<Self>) {
        self.tables = Tables::Unread(why.into());
        self.ask_queued(cx);
        cx.notify();
    }

    /// Asks `question` once the answer being written ends: for
    /// development, a follow-up asked unattended.
    pub fn queue(&mut self, question: &str) {
        self.queued = Some(Queued {
            question: question.into(),
            about: None,
            own: None,
            aside: false,
        });
    }

    /// Asks the question that was waiting, if nothing stands in its way now.
    /// The newest turn is answered and kept: what waited for it goes on.
    pub(super) fn ended(&mut self, cx: &mut Context<Self>) {
        self.answering = None;
        // Its rows may be read already, and go on being timed.
        if self.asking_task.is_none() {
            self.started = None;
        }
        if let Some(quiet) = &mut self.quiet {
            quiet.ended();
            return;
        }
        cx.emit(AssistantEvent::Kept);
        self.dev_write(cx);
        self.dev_go(cx);
        self.dev_again(cx);
        if let Some(turn) = self.again_after.take() {
            self.answer_again(turn, cx);
        }
        self.ask_queued(cx);
        cx.notify();
    }

    pub(super) fn ask_queued(&mut self, cx: &mut Context<Self>) {
        if !self.busy()
            && !matches!(self.tables, Tables::Reading)
            && self.opening.is_none()
            && let Some(mut queued) = self.queued.take()
        {
            // `SEQUELIZER_DEV_ASK` writes several as one: the rest wait.
            let rest = crate::switches::var_os("SEQUELIZER_DEV_ASK")
                .and_then(|_| queued.question.split_once("||"))
                .map(|(first, rest)| (Box::from(first), Box::<str>::from(rest)));
            if let Some((first, rest)) = rest {
                queued.question = first;
                self.ask_about(queued, cx);
                self.queue(&rest);
            } else {
                self.ask_about(queued, cx);
            }
        }
    }

    /// Starts a turn for `question` whose answer never comes, as a model
    /// that is slow to reply: for tests of Stop and of questions waiting.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn answer_never(&mut self, question: &str, cx: &mut Context<Self>) {
        self.asked += 1;
        let mut turn = Turn::new(self.asked, question);
        turn.state = State::Working("Thinking…");
        self.turns.push(turn);
        self.answering = Some(cx.spawn(async move |_, _| std::future::pending::<()>().await));
        self.started = Some((Instant::now(), Self::tick(cx)));
        cx.notify();
    }

    /// Has the newest turn still being written, what it says so far kept:
    /// for tests of leaving an answer half way.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn write_never(&mut self, cx: &mut Context<Self>) {
        self.answering = Some(cx.spawn(async move |_, _| std::future::pending::<()>().await));
        cx.notify();
    }

    /// Asks as an answer does whether a read may run, for tests: `None`
    /// while it waits, then whether it may and whether a person was asked.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn may_read(cx: &Context<Self>) -> Rc<std::cell::Cell<Option<(bool, bool)>>> {
        let said = Rc::new(std::cell::Cell::new(None));
        let heard = Rc::clone(&said);
        cx.spawn(async move |this, cx| {
            let may = permitted(&this, "SELECT 1", How::Read, cx).await;
            heard.set(Some((may.is_ok(), !matches!(may, Ok(None)))));
        })
        .detach();
        said
    }

    /// Sets what the AI may do here, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn set_running(&mut self, running: Running) {
        if let Some(rules) = self.rules.as_mut() {
            rules.access = running.access(AiAccess::Read);
            rules.unasked = running == Running::Reads;
        }
    }

    /// Whether the time an answer takes is being counted, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_timed(&self) -> bool {
        self.started.is_some()
    }

    /// What is typed in the question box, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn composed(&self, cx: &gpui::App) -> String {
        self.composer.read(cx).text().to_owned()
    }

    /// Runs the newest answer's query without end, as a slow one: for the
    /// test of a question asked meanwhile.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn run_never(&mut self, cx: &mut Context<Self>) {
        self.asking_task = Some(cx.spawn(async move |_, _| std::future::pending::<()>().await));
        cx.notify();
    }

    /// Shows `answer` as a finished turn's, with the AI allowed `access`
    /// here and no model: for tests of what an answer offers.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn show_answer(&mut self, answer: &str, access: AiAccess, cx: &mut Context<Self>) {
        // A read of the rules still under way would land after these and
        // put back the connection's own (on a busy machine, it did).
        self.loading = None;
        self.rules = Some(Rules {
            tiered: None,
            connection: None,
            model: None,
            keyless: None,
            key: KeyFrom::None,
            address: None,
            access,
            privacy: AiPrivacy::default_for(Protection::Personal),
            scope: AiScope::everything(),
            unasked: false,
            budget: None,
            knowledge: Arc::default(),
            differs: Arc::default(),
            wanted: None,
        });
        self.asked += 1;
        let mut turn = Turn::new(self.asked, "Mark order 1 refunded");
        turn.answer = answer.into();
        turn.state = State::Done;
        self.turns.push(turn);
        cx.notify();
    }

    /// The newest turn's state, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn last_state(&self) -> Option<&State> {
        self.turns.last().map(|turn| &turn.state)
    }

    /// The state of the turn at `index`, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn turn_state(&self, index: usize) -> Option<&State> {
        self.turns.get(index).map(|turn| &turn.state)
    }

    /// How many questions are on screen, for tests.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn asked_count(&self) -> usize {
        self.turns.len()
    }

    /// The question waiting to be asked, if any.
    pub(super) fn queued(&self) -> Option<&str> {
        self.queued.as_ref().map(|queued| &*queued.question)
    }

    /// Whether a question waits for the tables rather than an answer.
    pub(super) const fn reading_tables(&self) -> bool {
        matches!(self.tables, Tables::Reading)
    }

    /// Drops the question that was waiting.
    pub(super) fn unqueue(&mut self, cx: &mut Context<Self>) {
        self.queued = None;
        cx.notify();
    }

    /// Stops the answer being written. What it found so far stays on
    /// screen and in the thread, and what it cost is counted; the next
    /// question starts a new conversation, as the one left may be half a
    /// step.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.end_describing(true, cx) {
            return;
        }
        self.end_beside(cx);
        if self.asking_task.take().is_some() {
            self.started = None;
            if let Some(asking) = self.asking_mut() {
                asking.phase = ask::Phase::Failed;
                asking.why = Some("Stopped.".into());
            }
            self.update_turn(cx, |turn| turn.state = State::Done);
            self.ask_queued(cx);
            return;
        }
        if self.answering.take().is_none() {
            return;
        }
        self.started = None;
        // A timing still waiting counts as denied.
        self.pending = None;
        self.conversation = Some(Conversation::new());
        self.update_turn(cx, |turn| {
            turn.keep_streamed();
            turn.state =
                State::Stopped("Stopped. The next question starts a new conversation.".into());
        });
        // Each step's cost was counted as it ended.
        if let Some(keeping) = self.keep_turn(cx) {
            cx.spawn(async move |_, _| keeping.await).detach();
        }
        cx.emit(AssistantEvent::Kept);
        self.ask_queued(cx);
        cx.notify();
    }

    /// Asks the newest turn's question again, in its place.
    pub(super) fn try_again(&mut self, cx: &mut Context<Self>) {
        self.retry(None, cx);
    }

    /// Questions to start a conversation from: about the tables added to
    /// it, or this database's busiest table and its tables together.
    pub(super) fn first_questions(&self) -> Vec<SharedString> {
        let general = starters(self.attached.first().map(|table| &**table), self.dialect());
        // An overview reads the table: offered only where the AI may.
        let reads = self.rules.as_ref().is_some_and(Rules::runs);
        let busiest = self
            .catalog
            .tables()
            .iter()
            .max_by_key(|table| (table.uses, table.row_estimate))
            .filter(|_| reads && self.attached.is_empty());
        busiest
            .map(|table| format!("Give me an overview of {}", table.name.table).into())
            .into_iter()
            .chain(general)
            .take(3)
            .collect()
    }

    /// The newest turn's `question` as it is read for figures: about the
    /// tables added to it, and those the query it is about reads, by name,
    /// so its words are matched on them.
    pub(super) fn about(&self, question: &str) -> String {
        let query = self.turns.last().and_then(|turn| turn.about.as_ref());
        let read = query.map_or_else(Vec::new, |about| {
            let dialect = self.dialect();
            let path = [dialect.home_schema()];
            blanks::reads(dialect, &about.sql, &self.catalog, &path)
        });
        let mut tables: Vec<String> = self.attached.iter().map(ToString::to_string).collect();
        for table in read.iter().map(|read| read.table.name.to_string()) {
            if !tables.contains(&table) {
                tables.push(table);
            }
        }
        if tables.is_empty() {
            question.to_owned()
        } else {
            format!("{question} (about {})", tables.join(", "))
        }
    }

    /// Ends what is under way, to show another conversation: the answer
    /// being written stops and is kept as far as it came, and a question
    /// still waiting goes back to the question box.
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.about = None;
        self.made_for = None;
        if let Some(waiting) = self.queued.take() {
            // Of a changed query, its SQL: that is what they wrote.
            let words = waiting
                .own
                .as_ref()
                .map_or(&waiting.question, |own| &own.sql);
            self.compose(words, cx);
            self.about = waiting.about;
        }
        self.reading_again = None;
        self.opening = None;
        // One still being read would come over what is here next.
        self.opening_task = None;
        self.faster = None;
        // A description goes on without the conversation.
        self.end_describing(false, cx);
        if self.busy() {
            self.stop(cx);
        }
        self.asking_task = None;
        self.beside = None;
        self.by = By::Usual;
        self.started = None;
        self.session = None;
        self.meaning = None;
        self.editing = None;
        self.pending = None;
        self.allowed = Allowed::default();
    }

    /// Starts a new conversation: the turns go, and so does the AI's
    /// connection, so a changed password is used from the next question.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.leave(cx);
        self.confirm = None;
        self.thread = None;
        self.turns.clear();
        self.exchanges.clear();
        self.conversation = Some(Conversation::new());
        self.reader = None;
        cx.emit(AssistantEvent::Kept);
        cx.notify();
    }

    /// Whether AI is known to be off for this connection.
    fn is_off(&self, cx: &gpui::App) -> bool {
        self.place
            .as_ref()
            .is_some_and(|place| ai_switch::is_off(place.saved.as_ref().map(|s| s.id), cx))
    }

    /// AI was turned off here: what is under way ends and is kept as far
    /// as it came, and the AI's connection closes. The conversation stays
    /// for when it is turned on again.
    pub fn turned_off(&mut self, cx: &mut Context<Self>) {
        self.leave(cx);
        self.reader = None;
        self.rules = None;
        self.loading = None;
        cx.notify();
    }

    /// The person changed what it may do or who answers: what they allowed
    /// before is asked again.
    pub(super) fn rules_changed(&mut self, cx: &Context<Self>) {
        self.allowed = Allowed::default();
        self.refresh(cx);
    }

    /// The rules as they are now. What they don't let a provider see
    /// doesn't stay in the conversation. Returns whether they are tighter
    /// than those before.
    fn take_rules(&mut self, rules: Option<Rules>) -> bool {
        // A quiet one never runs anything, whatever is allowed here.
        let rules = match &self.quiet {
            Some(_) => rules.map(Rules::only_suggest),
            None => rules,
        };
        let before = std::mem::replace(&mut self.rules, rules);
        let (Some(before), Some(now)) = (&before, &self.rules) else {
            return false;
        };
        let (tighter, unseen) = (now.tighter_than(before), now.may_not_be_told(before));
        if unseen && self.conversation.is_some() {
            self.retell();
        }
        tighter
    }

    /// The conversation again from its words alone, as one opened later has
    /// it: no rows that were read for it.
    fn retell(&mut self) {
        let mut conversation = Conversation::new();
        for turn in self.turns.iter().filter(|turn| turn.again.told) {
            conversation.answered(turn.asks(), &turn.kept_answer());
        }
        self.conversation = Some(conversation);
    }

    /// Reads this connection's rules and model, for the footer.
    pub fn refresh(&mut self, cx: &Context<Self>) {
        let Some(place) = &self.place else {
            return;
        };
        let reading = read_rules(place, Arc::clone(&self.whole), cx);
        self.loading = Some(cx.spawn(async move |this, cx| {
            let rules = reading.await;
            this.update(cx, |assistant, cx| {
                // An answer under way was asked by the looser ones.
                if assistant.take_rules(rules) && assistant.busy() {
                    assistant.stop(cx);
                }
                // What waits for Run follows the change too: its own copy.
                if let (Some(session), Some(rules)) = (&mut assistant.session, &assistant.rules) {
                    session.rules = rules.clone();
                }
                assistant.narrow();
                assistant.loading = None;
                assistant.regrounded(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Sends what the composer holds (↵, or its send button): asked, or
    /// kept to ask next. Too long, it stays there to be cut down.
    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        let question: Box<str> = self.composer.read(cx).text().trim().into();
        let chars = question.chars().count();
        if chars > QUESTION_CHARS {
            self.too_long = Some(chars);
            cx.notify();
        } else if !question.is_empty() {
            self.composer.update(cx, |field, cx| field.set_text("", cx));
            if self.editing() {
                self.retry(Some(&question), cx);
            } else {
                self.editing = None;
                cx.emit(AssistantEvent::Ask(question));
            }
        }
    }

    /// Puts `text` in the composer, to be asked by the person.
    pub fn compose(&self, text: &str, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |field, cx| field.set_text(text, cx));
    }

    /// Where typing goes: the composer.
    pub fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        use gpui::Focusable as _;
        self.composer.read(cx).focus_handle(cx)
    }

    /// The tables added to the next question.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn attached(&self) -> &[Box<str>] {
        &self.attached
    }

    /// The window's connection, once it is open.
    pub const fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    /// What the conversation shown began with; `None` before anything was
    /// asked.
    pub(super) fn began_with(&self) -> Option<String> {
        (!self.turns.is_empty()).then(|| self.called(0))
    }

    /// What the turn at `index` is called: what it is about in a few
    /// words, else its question, or for SQL its answer's name.
    fn called(&self, index: usize) -> String {
        match self.turns.get(index) {
            Some(turn) if turn.own.is_none() => {
                let title = turn.ask.as_ref().and_then(|asking| asking.title.as_ref());
                title.unwrap_or(&turn.question).to_string()
            }
            _ => ask::view::card_name(&self.turns, index),
        }
    }

    /// What the server can do, once there is one.
    pub(super) fn can(&self) -> Option<Capabilities> {
        self.place
            .as_ref()
            .map(|place| place.connection.capabilities())
    }

    /// Where a link in an answer leads, when it leads somewhere in this
    /// window: a table only if the catalog has it (one, by that name).
    pub(super) fn going(&self, place: sequelizer_context::Place<'_>) -> Option<Going> {
        use sequelizer_context::Place as To;
        let can = self.can();
        match place {
            To::Query => Some(Going::Query),
            To::Database => Some(Going::Database),
            To::Saved => Some(Going::Saved),
            // One kept from before may name a section this server lacks.
            To::Monitor => can
                .is_none_or(Capabilities::has_monitor)
                .then_some(Going::Monitor),
            To::Optimise => can
                .is_none_or(|can| can.statement_stats)
                .then_some(Going::Optimise),
            To::Table(name) => self.table_going(name).or_else(|| {
                // Not a table: perhaps a column of one.
                let (table, column) = name.rsplit_once('.')?;
                let column = column.trim_matches('"');
                match self.table_going(table)? {
                    Going::Table { schema, table, .. } => {
                        let name = Name::new(&schema, &table);
                        let columns = &self.catalog.get(&name)?.columns;
                        let found = columns
                            .iter()
                            .find(|c| c.name.eq_ignore_ascii_case(column))?;
                        Some(Going::Table {
                            schema,
                            table,
                            // The names travel to the shell in the event.
                            column: Some(found.name.clone()),
                        })
                    }
                    _ => None,
                }
            }),
        }
    }

    /// The one table called `name`, its schema given or not.
    fn table_going(&self, name: &str) -> Option<Going> {
        let (schema, table) = match name.rsplit_once('.') {
            Some((schema, table)) => (Some(schema.trim_matches('"')), table),
            None => (None, name),
        };
        let table = table.trim_matches('"');
        let mut found = self.catalog.readable().filter(|t| {
            t.name.table.eq_ignore_ascii_case(table)
                && schema.is_none_or(|schema| t.name.schema.eq_ignore_ascii_case(schema))
        });
        let one = found.next()?;
        found.next().is_none().then(|| Going::Table {
            // The names travel to the shell in the event.
            schema: Box::clone(&one.name.schema),
            table: Box::clone(&one.name.table),
            column: None,
        })
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(&self.catalog)
    }

    /// Narrows the whole catalog to what the rules let the AI read: the
    /// model is never told of a table its reads would be refused.
    fn narrow(&mut self) {
        self.catalog = match self.rules.as_ref().map(|rules| &rules.scope) {
            Some(scope) if !scope.is_everything() => Arc::new(
                self.whole
                    .within(|name| scope.allows(&name.schema, &name.table)),
            ),
            _ => Arc::clone(&self.whole),
        };
    }

    pub fn busy(&self) -> bool {
        self.answering.is_some() || self.asking_task.is_some()
    }

    /// Records the newest turn's answer, given outside the loop, so a
    /// follow-up knows what was asked and said: once, its answer revised in
    /// place as it grows, and forgotten if it is asked again.
    fn answered(&mut self, answer: &str) {
        let (Some(conversation), Some(turn)) = (&mut self.conversation, self.turns.last_mut())
        else {
            return;
        };
        let mut told = turn.again.told;
        record_answer(conversation, (turn.asks(), &mut told), answer);
        turn.again.told = told;
    }

    /// Asks `question`, or keeps it to ask once the answer being written
    /// ends or the tables are read: the newest question waits, replacing
    /// one that was waiting. `false` only without a connection.
    pub fn ask(&mut self, question: &str, cx: &mut Context<Self>) -> bool {
        let about = self.about.take();
        let question = question.into();
        let aside = std::mem::take(&mut self.aside);
        self.ask_about(
            Queued {
                question,
                about,
                own: None,
                aside,
            },
            cx,
        )
    }

    fn ask_about(&mut self, queued: Queued, cx: &mut Context<Self>) -> bool {
        // Offline, it waits for the connection.
        // A query running counts: what it finds is written to the newest turn.
        if self.place.is_none()
            || self.busy()
            || self.conversation.is_none()
            || self.opening.is_some()
            || matches!(self.tables, Tables::Reading)
        {
            self.queued = Some(queued);
            cx.notify();
            return true;
        }
        // Told from words only now: what waited was sent before the tables
        // it names were read.
        let own = queued.own.or_else(|| self.typed(&queued.question));
        let aside = queued.aside && !self.turns.is_empty();
        if !aside {
            self.leave_asides();
        }
        self.asked += 1;
        self.turns.push(Turn {
            aside,
            by: self.by,
            // SQL is about itself.
            about: queued.about.filter(|_| own.is_none()),
            own,
            ..Turn::new(self.asked, &queued.question)
        });
        self.editing = None;
        self.start(&queued.question, cx);
        true
    }

    /// Answers the newest turn's `question`.
    fn start(&mut self, question: &str, cx: &mut Context<Self>) {
        let Some(place) = &self.place else {
            return;
        };
        let reading = read_rules(place, Arc::clone(&self.whole), cx);
        // Owned by the task, which outlives this call.
        let question: Box<str> = question.into();
        let (place, catalog) = (place.clone(), Arc::clone(&self.whole));
        let own = self.turns.last().and_then(|turn| turn.own.as_ref());
        let told = own.map(|own| own.told());
        let quiet = self.quiet.is_some();
        let describe = match told {
            Some(_) => None,
            None => self.asks_to_describe(&question),
        };
        self.answering = Some(cx.spawn(async move |this, cx| {
            let rules = compared(reading.await, &place, catalog, cx).await;
            if quiet {
                let rules = rules.map(Rules::only_suggest);
                answer(&this, rules, &question, cx).await;
            } else if let Some(told) = told {
                answer(&this, rules, told, cx).await;
            } else if let Some(what) = describe {
                describe::describe(&this, rules, what, &question, cx).await;
            } else {
                let rules = describe::take_in(&this, rules, &question, cx).await;
                if !describe::only_told(&this, cx) {
                    answer(&this, rules, &question, cx).await;
                }
            }
            this.update(cx, Self::note_differs).ok();
            // Kept before the next question can be asked, so its turn
            // joins the same thread.
            let keeping = this
                .update(cx, |assistant, cx| assistant.keep_turn(cx))
                .ok()
                .flatten();
            if let Some(keeping) = keeping {
                keeping.await;
            }
            this.update(cx, Self::ended).ok();
        }));
        self.started = Some((Instant::now(), Self::tick(cx)));
        cx.notify();
    }

    /// Redraws the conversation each second, for the answer's elapsed time; ends
    /// when dropped with the answer.
    fn tick(cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
    }

    /// How long the answer being written has taken, once it is long
    /// enough to be worth saying.
    pub(super) fn elapsed(&self) -> Option<u64> {
        const WORTH_SAYING: u64 = 3;
        let (since, _) = self.started.as_ref()?;
        Some(since.elapsed().as_secs()).filter(|secs| *secs >= WORTH_SAYING)
    }

    /// What goes with the question: the tables added to it, and the query
    /// it is about where the connection sends query text.
    fn looking_at(&self, rules: &Rules) -> Vec<(&'static str, &str)> {
        self.attached
            .iter()
            .map(|table| ("Table", &**table))
            .chain(
                self.about_at(self.turns.len().saturating_sub(1))
                    .filter(|_| rules.privacy.query_text)
                    .map(|about| ("SQL", &*about.sql)),
            )
            .collect()
    }

    /// The timing waiting for the person, if any.
    pub(super) const fn pending(&self) -> Option<&Pending> {
        self.pending.as_ref()
    }

    /// `SEQUELIZER_DEV_TIMING=once|thread|deny`: answers a timing after
    /// three seconds, long enough to capture the question.
    fn dev_decide(cx: &Context<Self>) {
        let decision = match crate::switches::var("SEQUELIZER_DEV_TIMING").as_deref() {
            Ok("once") => Decision::Once,
            Ok("thread") => Decision::Thread,
            Ok("deny") => Decision::Deny,
            _ => return,
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            this.update(cx, |assistant, cx| assistant.decide(decision, cx))
                .ok();
        })
        .detach();
    }

    /// The person's answer to the query waiting for them.
    pub(super) fn decide(&mut self, decision: Decision, cx: &mut Context<Self>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        if decision == Decision::Thread {
            match pending.how {
                How::Timed => self.allowed.timings = true,
                How::Read | How::Plan => self.allowed.reads = true,
            }
        }
        // The answer's task may have gone (the conversation cleared); nothing waits then.
        pending.decide.send(decision).ok();
        cx.notify();
    }

    fn turn_mut(&mut self) -> Option<&mut Turn> {
        self.turns.last_mut()
    }

    fn update_turn(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Turn)) {
        // The list follows the answer while the person is at its end; one
        // who scrolled up to read is left where they are.
        if let Some(turn) = self.turn_mut() {
            change(turn);
        }
        cx.notify();
    }

    /// Says once, under the newest answer, that a line it would have used
    /// doesn't fit here: the first its query touches.
    fn note_differs(&mut self, cx: &mut Context<Self>) {
        let (Some(rules), Some(place)) = (&self.rules, &self.place) else {
            return;
        };
        let Some(turn) = self.turns.last().filter(|turn| turn.differs.is_none()) else {
            return;
        };
        let asked = turn.ask.as_ref().and_then(|ask| ask.sql.as_deref());
        let found = rules.differs.iter().find(|one| {
            [asked, Some(&*turn.answer)]
                .into_iter()
                .flatten()
                .any(|sql| fits::touches(sql, &one.table, &one.difference))
        });
        let (Some(found), Some(here)) = (found, &place.environment) else {
            return;
        };
        // The turn's own copy, and the store's job's.
        let (found, name, key) = (
            found.clone(),
            found.table.clone(),
            found.difference.key.clone(),
        );
        let (label, database) = place.knowledge.clone();
        let here = here.id;
        let catalog = Arc::clone(&self.whole);
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            // Not kept: it is only said again.
            let line = (&name, &*key);
            fit::choose(store, (scope, here), &catalog, line, &Choice::Asked).ok();
        });
        self.update_turn(cx, |turn| turn.differs = Some(Box::new(found)));
    }

    /// Opens or closes a turn's steps.
    pub(super) fn toggle_steps(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(turn) = self.turns.get_mut(index) {
            turn.steps_open = !turn.steps_open;
            cx.notify();
        }
    }

    /// Draws more of the newest answer's arriving words; whether more wait,
    /// so whoever draws it asks for another frame.
    pub(super) fn reveal(&mut self) -> bool {
        self.turns.last_mut().is_some_and(Turn::reveal)
    }
}

/// Tells `conversation` a turn's answer: once, revised in place as it
/// grows. A conversation started afresh since (after a failure) has lost
/// it: it is told again.
fn record_answer(
    conversation: &mut Conversation,
    (question, told): (&str, &mut bool),
    answer: &str,
) {
    if !(*told && conversation.revise_last(answer)) {
        conversation.answered(question, answer);
        *told = true;
    }
}

/// Keeps a list's rows in step with `count` items: a new one is added and
/// the one before it measured again (it loses its buttons); fewer start
/// the list afresh; a newest row that became another (a version asked
/// again, or shown in its place) is measured again.
pub(super) fn sync_rows(
    list: &gpui::ListState,
    count: usize,
    (newest, seen): (Option<u64>, &mut Option<u64>),
) {
    let listed = list.item_count();
    if count > listed {
        let from = listed.saturating_sub(1);
        list.splice(from..listed, count - from);
    } else if count < listed {
        list.reset(count);
    } else if newest != *seen
        && let Some(last) = count.checked_sub(1)
    {
        list.splice(last..count, 1);
    }
    *seen = newest;
}

/// `SEQUELIZER_DEV_AI_ACCESS=<suggest|read|draft-writes>`: the AI access of
/// an unsaved connection (`SEQUELIZER_DEV_PG`), which has no settings to
/// keep it in. Never on production, which is raised only with its name
/// typed, in Settings.
fn dev_access(protection: Protection) -> Option<AiAccess> {
    (protection != Protection::Protected)
        .then(|| crate::switches::var("SEQUELIZER_DEV_AI_ACCESS").ok())
        .flatten()
        .and_then(|key| AiAccess::from_key(&key))
}

/// `SEQUELIZER_DEV_AI_UNASKED=1`: its reads run without asking on a
/// `SEQUELIZER_DEV_PG` connection. Never on production.
fn dev_unasked(protection: Protection) -> bool {
    protection != Protection::Protected
        && crate::switches::var_os("SEQUELIZER_DEV_AI_UNASKED").is_some()
}

/// The trace's lines for the tables' texts that went with a question:
/// each one's size, or that it is out of date.
fn knew(knowledge: &[Known<'_>], used: &[sequelizer_context::Used]) -> Vec<Trace> {
    used.iter()
        .filter_map(|used| {
            let known = knowledge.get(used.at)?;
            let size = crate::units::compact(
                u64::try_from(sequelizer_context::knowledge::tokens(known.text))
                    .unwrap_or(u64::MAX),
            );
            let standing = used
                .changed
                .as_ref()
                .map_or_default(sequelizer_context::knowledge::standing);
            let note = match (&standing.not_here_yet[..], &standing.since[..]) {
                ([], []) if used.cut => format!("{size} tokens, cut to 4 k"),
                ([], []) => format!("{size} tokens"),
                (ahead, []) => format!("ahead of this server: {} not here yet", ahead.join(", ")),
                ([], since) => format!("out of date here: written before {}", since.join(", ")),
                (ahead, since) => format!(
                    "ahead and behind: {} not here yet, written before {}",
                    ahead.join(", "),
                    since.join(", ")
                ),
            };
            Some(Trace::Remembered {
                table: known.table.table.clone(),
                note: note.into(),
            })
        })
        .collect()
}

/// What the model is told is behind a connection.
pub(super) fn behind(can: Capabilities) -> Behind {
    match can.dialect {
        Dialect::DuckDb if can.snapshots => Behind::Lake,
        Dialect::DuckDb => Behind::DuckDbFile,
        Dialect::Sqlite => Behind::SqliteFile,
        Dialect::Postgres => Behind::Server,
        Dialect::MySql => Behind::MySql,
        Dialect::MariaDb => Behind::MariaDb,
    }
}

/// What people wrote, as the brief takes it: the database's own text,
/// and each table's.
pub(super) fn known(written: &[Written]) -> (Option<&str>, Vec<Known<'_>>) {
    let about = written
        .iter()
        .find(|one| one.table.is_none())
        .map(|one| &*one.text);
    let tables = written
        .iter()
        .filter_map(|one| {
            Some(Known {
                table: one.table.as_ref()?,
                text: &one.text,
                shape: one.shape.as_deref(),
            })
        })
        .collect();
    (about, tables)
}

/// How long an answer waits for the server's statistics: behind a long
/// statement of the person's, it goes on without them.
const COMPARE_TIMEOUT: Duration = Duration::from_secs(5);

/// `rules`, once what is known has been compared with this environment:
/// its statistics are asked for first where they weren't read yet, so an
/// answer never uses a line that doesn't fit only because it came early.
async fn compared(
    rules: Option<Rules>,
    place: &Place,
    catalog: Arc<Catalog>,
    cx: &AsyncApp,
) -> Option<Rules> {
    let asked = rules.as_ref().and_then(|rules| rules.wanted.as_deref());
    let (Some(asked), Some(here)) = (asked, &place.environment) else {
        return rules;
    };
    // The connection's task owns the request; the store's, the names.
    let (here, asked) = (here.id, asked.to_vec());
    let reading = place.connection.column_stats(asked.clone());
    let reading = cx.update(|cx| {
        cx.global::<Io>()
            .spawn(async move { tokio::time::timeout(COMPARE_TIMEOUT, reading).await })
    });
    let Ok(Ok(Ok(found))) = reading.await else {
        return rules;
    };
    let (label, database) = place.knowledge.clone();
    let known = Arc::clone(&catalog);
    let keeping = cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            fit::keep_stats(store, (scope, here), &known, &asked, found).ok()
        })
    });
    if keeping.await.flatten().is_none() {
        return rules;
    }
    cx.update(|cx| read_rules(place, catalog, cx)).await
}

/// Reads the rules for `place` from the store: none where AI is off, so
/// nothing is asked of a model there. Every answer, edit, draft and check
/// starts from these.
fn read_rules(
    place: &Place,
    catalog: Arc<Catalog>,
    cx: &gpui::App,
) -> impl Future<Output = Option<Rules>> + use<> {
    let protection = place.protection();
    let saved = place
        .saved
        .as_ref()
        .map(|saved| (saved.id, saved.ai_access));
    // Owned by the store's job.
    let (label, database) = place.knowledge.clone();
    // What fits is only asked of a saved connection's environment.
    let environment = place.saved.as_ref().and_then(|_| place.environment.clone());
    let group = place.saved.as_ref().map(|saved| saved.group.id);
    let connection = place.saved.as_ref().map(|saved| saved.id);
    // Turned off a moment ago, or not kept: off all the same.
    let off = ai_switch::is_off(connection, cx);
    let asking = cx.global::<Local>().ask(move |store| {
        // Unreadable: it may have been turned off, so it is.
        if off || !store.ai_switches().is_ok_and(|s| s.on(connection)) {
            return None;
        }
        let scope = Scope {
            connection: &label,
            database: &database,
        };
        let all = || store.all_knowledge(scope).unwrap_or_default();
        // One that can't be compared is used as it was written.
        let Fitted {
            written: knowledge,
            unasked: differs,
            wanted,
        } = environment
            .as_ref()
            .and_then(|here| fitted(store, scope, (group, here), &catalog, all()).ok())
            .unwrap_or_else(|| Fitted {
                written: all(),
                ..Fitted::default()
            });
        let (model, provider, keyless) = match ai::who_answers(store) {
            Ok(Answers::By(model, provider)) => (Some(model), Some(provider), None),
            Ok(Answers::NoKey(vendor)) => (None, None, Some(vendor)),
            // Unreadable: nobody is asked.
            Ok(Answers::Nobody) | Err(_) => (None, None, None),
        };
        let budget = ai::month_limit(store);
        let tiered = model.as_deref().and_then(|model| ai::tiered(store, model));
        let (access, ai) = match saved {
            // As it is kept now: it may have changed since the window opened.
            Some((id, access)) => (
                store
                    .connections()
                    .ok()
                    .and_then(|all| all.iter().find(|c| c.id == id).map(|c| c.ai_access))
                    .unwrap_or(access),
                store
                    .connection_ai(id, protection)
                    .unwrap_or_else(|_| ConnectionAi::default_for(protection)),
            ),
            None => (
                dev_access(protection).unwrap_or_else(|| AiAccess::default_for(protection)),
                ConnectionAi {
                    unasked: dev_unasked(protection),
                    ..ConnectionAi::default_for(protection)
                },
            ),
        };
        Some(Rules {
            connection,
            model,
            tiered,
            keyless,
            key: provider.as_ref().map_or(KeyFrom::None, |p| p.key_from),
            address: provider.and_then(|p| p.address),
            access,
            privacy: ai.privacy,
            unasked: ai.unasked,
            scope: ai.scope,
            budget,
            knowledge: knowledge.into(),
            differs: differs.into(),
            wanted,
        })
    });
    async move { asking.await.flatten() }
}

/// What a read does with personal columns: `personal`, as AI privacy has
/// it, for those commented `[pii]` and those marked in Sequelizer. The
/// marks are read just before each read, so one made while an answer is
/// written holds for its next read; where they can't be, nothing is read.
async fn withheld(
    this: &WeakEntity<Assistant>,
    personal: Personal,
    cx: &mut AsyncApp,
) -> Result<(Personal, Marked), String> {
    if personal == Personal::Sent {
        return Ok((personal, Marked::default()));
    }
    let asking = this
        .update(cx, |assistant, cx| {
            let place = assistant.place.as_ref()?;
            // Owned by the store's job.
            let (label, database) = place.knowledge.clone();
            let environment = place.saved.as_ref().and_then(|_| place.environment.clone());
            let group = place.saved.as_ref().map(|saved| saved.group.id);
            let catalog = Arc::clone(&assistant.whole);
            Some(cx.global::<Local>().ask(move |store| {
                let scope = Scope {
                    connection: &label,
                    database: &database,
                };
                let here = environment.as_ref().map(|here| (group, here));
                fit::marked(store, scope, here, &catalog)
            }))
        })
        .ok()
        .flatten();
    let marked = match asking {
        Some(asking) => asking.await,
        None => None,
    };
    marked
        .unwrap_or_else(|| Err("the window closed before anything was read".to_owned()))
        .map(|marked| (personal, marked))
}

/// Everything one answer needs from the view, taken once at its start.
struct Asked {
    /// The model that takes over where this one isn't sure.
    higher: Option<Box<str>>,
    preamble: Arc<str>,
    tools: Arc<[Tool]>,
    reads: Option<Reads>,
    catalog: Arc<Catalog>,
    model: Box<str>,
    vendor: &'static str,
    key: KeyFrom,
    address: Option<Box<str>>,
    rules: Rules,
    /// Scope of the audit log entries: the connection and database.
    label: Box<str>,
    database: Box<str>,
}

fn fail(trouble: Trouble, settings: Option<Page>) -> State {
    State::Failed { trouble, settings }
}

fn trouble(said: &str, fix: &str) -> Trouble {
    Trouble::new(said, fix)
}

/// The page of Settings › General that puts `trouble` right, for `model`
/// (`vendor/model`), if one does.
pub(super) fn settings_for(trouble: &Trouble, model: &str) -> Option<Page> {
    let vendor = ai::vendor_of(model);
    match trouble.cause {
        Cause::Key | Cause::Credit => Some(vendor.map_or(Page::General, Page::Provider)),
        Cause::Model | Cause::Slow | Cause::TooLong => Some(Page::Pick),
        Cause::Limit => Some(Page::General),
        // A server's address is set on its provider's page.
        Cause::Unreachable => vendor
            .filter(|vendor| {
                sequelizer_ai::group(vendor) == Group::OnThisMac
                    || sequelizer_ai::needs_address(vendor)
            })
            .map(Page::Provider),
        Cause::Busy | Cause::Down | Cause::Answer | Cause::Other => None,
    }
}

/// A failure in plain words, over the provider's own; `None` where the
/// words said are already the plainest there are.
pub(super) const fn headline(cause: Cause) -> Option<&'static str> {
    match cause {
        Cause::Key => Some("The provider didn't accept the key or sign-in"),
        Cause::Credit => Some("The provider's account is out of credit"),
        Cause::Busy => Some("The provider is busy"),
        Cause::Model => Some("This model isn't available"),
        Cause::Unreachable => Some("The model couldn't be reached"),
        Cause::Down => Some("The provider had a problem"),
        Cause::TooLong => Some("This conversation is too long for the model"),
        Cause::Slow => Some("The model took too long"),
        Cause::Answer => Some("The model answered with an error"),
        Cause::Other | Cause::Limit => None,
    }
}

/// A Settings button's words for `page`.
pub(super) const fn settings_words(page: Page) -> &'static str {
    match page {
        Page::Provider(_) => "Change how it is reached",
        Page::Pick => "Pick a model",
        Page::Connection(_) => "What the AI may do here",
        Page::Environments => "Open Settings › Environments",
        Page::General | Page::Add(_) => "Set up AI",
        Page::Outside | Page::Asked | Page::Shortcuts | Page::Licences => "Open Settings",
    }
}

/// Answers the newest turn: the whole loop.
async fn answer(
    this: &WeakEntity<Assistant>,
    rules: Option<Rules>,
    question: &str,
    cx: &mut AsyncApp,
) {
    let prepared = this.update(cx, |assistant, cx| {
        // The question's own copy goes on with it.
        assistant.take_rules(rules.clone());
        assistant.narrow();
        let prepared = prepare(assistant, rules, question);
        if let Err(state) = &prepared {
            assistant.update_turn(cx, |turn| turn.state = state.clone());
        }
        prepared
    });
    let Ok(Ok(asked)) = prepared else {
        return;
    };
    set_state(this, cx, State::Working("Thinking…"));
    let Some(gateway) = connected(this, &asked, cx).await else {
        return;
    };
    if let Some(ended) = ask::begin(this, &asked, &gateway, question, cx).await {
        // Each phase recorded its own spend as it went.
        this.update(cx, |assistant, cx| {
            assistant.update_turn(cx, |turn| turn.state = ended);
            assistant.refresh(cx);
            assistant.run_unasked(cx);
            assistant.dev_run_asked(cx);
        })
        .ok();
        return;
    }
    // Not a question for figures: a quiet one goes no further.
    if this
        .read_with(cx, |assistant, _| assistant.quiet.is_some())
        .unwrap_or(true)
    {
        set_state(this, cx, State::Done);
        return;
    }
    // The stronger model read it, and goes on with it.
    let (asked, gateway) = match asked.higher_now(this, cx) {
        Some(model) => {
            let asked = Asked { model, ..asked };
            let Some(gateway) = connected(this, &asked, cx).await else {
                return;
            };
            (asked, gateway)
        }
        None => (asked, gateway),
    };
    this.update(cx, |assistant, _| {
        if let Some(conversation) = &mut assistant.conversation {
            conversation.ask(question);
            if let Some(turn) = assistant.turns.last_mut() {
                turn.again.told = true;
            }
        }
    })
    .ok();
    let ended = steps(this, &asked, &gateway, question, cx).await;
    this.update(cx, |assistant, cx| {
        let done = matches!(ended, State::Done);
        assistant.update_turn(cx, |turn| {
            turn.state = ended;
            turn.took = Some(turn.began.elapsed().as_secs());
        });
        if done {
            assistant.dev_keep(cx);
        }
        // The footer's spend, read again now this answer's is counted.
        assistant.refresh(cx);
    })
    .ok();
}

/// The model of `asked`, connected; a turn that can't reach it ends there.
async fn connected(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    cx: &mut AsyncApp,
) -> Option<Arc<Gateway>> {
    let connecting = cx.update(|cx| {
        ai::connect(
            cx.global::<Io>(),
            &asked.model,
            Key::from_kept(asked.key),
            asked.address.clone(),
        )
    });
    match connecting.await {
        Ok(gateway) => Some(gateway),
        Err(trouble) => {
            // Connecting fails on what Settings holds: the key, the model.
            let settings = settings_for(&trouble, &asked.model).or(Some(Page::General));
            set_state(this, cx, fail(trouble, settings));
            None
        }
    }
}

/// Why there are no rules to ask by, and what to do.
const NO_RULES: (&str, &str) = (
    "The AI can't be asked here",
    "It is turned off in Settings › General, or Sequelizer's own file couldn't be read.",
);

/// Checks the rules and gathers what the loop needs. An `Err` is the
/// state the turn ends in.
fn prepare(
    assistant: &mut Assistant,
    rules: Option<Rules>,
    question: &str,
) -> Result<Asked, State> {
    let rules = rules.ok_or_else(|| fail(trouble(NO_RULES.0, NO_RULES.1), None))?;
    let Some((model, higher)) = assistant.answering_by(&rules) else {
        return Err(fail(
            trouble("No model answers questions yet", "Set up AI in Settings."),
            Some(Unset::new(rules.keyless).page()),
        ));
    };
    if let Some(MonthLimit { limit, .. }) = rules.budget.filter(|budget| budget.reached(0.)) {
        return Err(fail(
            trouble(
                &format!("This month's limit of ${limit:.2} is reached"),
                "Raise or remove the limit in Settings › General to ask more this month.",
            ),
            Some(Page::General),
        ));
    }
    let vendor = ai::vendor_of(&model).ok_or_else(|| {
        fail(
            trouble(
                "Unknown provider",
                "Pick another model in Settings › General.",
            ),
            Some(Page::Pick),
        )
    })?;
    if let Some(turn) = assistant.turn_mut() {
        // The turn shows the model; the store records it.
        turn.model.clone_from(&model);
    }
    let place = assistant.place.as_ref().ok_or_else(|| {
        fail(
            trouble("Not connected", "Connect to the database first."),
            None,
        )
    })?;
    let reads = rules.reads();
    let tools = sequelizer_context::tools(reads.is_some())
        .iter()
        .map(|spec: &ToolSpec| Tool::new(spec.name, spec.description, spec.arguments))
        .collect::<Result<Arc<[Tool]>, _>>()
        .map_err(|error| fail(trouble(&error.to_string(), ""), None))?;
    let looking_at = assistant.looking_at(&rules);
    let (about, knowledge) = known(&rules.knowledge);
    let brief = Brief {
        engine: &place.engine,
        database: &place.database,
        on: behind(place.connection.capabilities()),
        environment: place.environment.as_ref().map(|e| &*e.name),
        reads,
        looking_at: &looking_at,
        about,
        knowledge: &knowledge,
        drafts_writes: rules.access == AiAccess::DraftWrites,
        unread: match &assistant.tables {
            Tables::Unread(why) => Some(why),
            Tables::Reading | Tables::Read => None,
        },
    };
    let (preamble, used) = brief.preamble_noticing(&assistant.catalog, question, Budget::default());
    let preamble: Arc<str> = preamble.into();
    let remembered = knew(&knowledge, &used);
    if let Some(conversation) = &mut assistant.conversation {
        conversation.keep_last(SENT_QUESTIONS.saturating_sub(1));
    }
    let asked = Asked {
        higher,
        preamble,
        tools,
        reads,
        catalog: Arc::clone(&assistant.catalog),
        model,
        vendor,
        key: rules.key,
        address: rules.address.clone(),
        label: place.label.clone(),
        database: place.database.clone(),
        rules,
    };
    // What memory said goes first in the trace: it was known before asking.
    if let Some(turn) = assistant.turn_mut() {
        turn.trace.extend(remembered);
    }
    Ok(asked)
}

fn set_state(this: &WeakEntity<Assistant>, cx: &mut AsyncApp, state: State) {
    this.update(cx, |assistant, cx| {
        assistant.update_turn(cx, |turn| turn.state = state);
    })
    .ok();
}

/// Steps until the model answers in words, runs out of steps, or fails.
/// Returns the state the turn ends in.
async fn steps(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    gateway: &Arc<Gateway>,
    question: &str,
    cx: &mut AsyncApp,
) -> State {
    let mut looked: Vec<Call> = Vec::new();
    let (mut last, mut reminded) = (false, false);
    // One more than it may look in, to be reminded that it must answer.
    for step in 1..=MAX_STEPS + 1 {
        let Ok(Some(conversation)) = this.update(cx, |assistant, _| assistant.conversation.take())
        else {
            return State::Stopped("Stopped".into());
        };
        let started = Instant::now();
        let (conversation, stepped) = send_step(this, asked, gateway, conversation, cx).await;
        let stepped = match stepped {
            Ok(stepped) => stepped,
            Err(trouble) => {
                // The question is left without a reply: the next one
                // starts afresh rather than send a broken conversation.
                // What arrived before the failure stays on screen.
                this.update(cx, |assistant, cx| {
                    assistant.conversation = Some(Conversation::new());
                    assistant.update_turn(cx, Turn::keep_streamed);
                })
                .ok();
                let settings = settings_for(&trouble, &asked.model);
                return fail(trouble, settings);
            }
        };
        let (calls, text, spend) = (stepped.calls, stepped.text, stepped.spend);
        let kept = this.update(cx, |assistant, cx| {
            assistant.conversation = conversation;
            assistant.update_turn(cx, |turn| {
                turn.end_step(&text, calls.is_empty(), (started, spend));
            });
        });
        if kept.is_err() {
            return State::Stopped("Closed".into());
        }
        if let Some(stopped) = over_budget(this, asked, calls.is_empty(), cx) {
            return stopped;
        }
        if calls.is_empty() || last {
            let words = !text.trim().is_empty();
            if let Some(ended) = ended(this, (words, stepped.cut, last), cx) {
                return ended;
            }
            if reminded || !calls.is_empty() {
                break;
            }
            reminded = true;
            this.update(cx, |assistant, _| {
                if let Some(conversation) = &mut assistant.conversation {
                    conversation.remind(ANSWER_NOW);
                }
            })
            .ok();
            continue;
        }
        // One that only looks where it looked already is going in circles.
        last = step + 1 == MAX_STEPS
            || calls
                .iter()
                .all(|call| looked.iter().any(|before| call.repeats(before)));
        let mut answers = Vec::with_capacity(calls.len());
        for call in calls {
            let outcome = run_tool(this, asked, &call, question, cx).await;
            looked.push(call.clone()); // the other goes to the conversation
            answers.push((call, outcome));
        }
        this.update(cx, |assistant, _| {
            if let Some(conversation) = &mut assistant.conversation {
                if last {
                    conversation.answer_last(answers, ANSWER_NOW);
                } else {
                    conversation.answer(answers);
                }
            }
        })
        .ok();
    }
    // It was asked for words and gave none: start afresh next time.
    this.update(cx, |assistant, _| {
        assistant.conversation = Some(Conversation::new());
    })
    .ok();
    State::Stopped(NOT_FOUND.into())
}

/// The state a turn ends in after a step without calls: with `words` or
/// none, `cut` short or whole. `None`: it was the `last` look, and the
/// model may be reminded to answer.
fn ended(
    this: &WeakEntity<Assistant>,
    (words, cut, last): (bool, bool, bool),
    cx: &AsyncApp,
) -> Option<State> {
    if last && !words {
        return None;
    }
    let said = this
        .read_with(cx, |assistant, _| {
            assistant
                .turns
                .last()
                .is_some_and(|turn| !turn.answer.trim().is_empty())
        })
        .unwrap_or(true);
    if said && cut {
        return Some(State::Stopped(CUT.into()));
    }
    if said {
        return Some(State::Done);
    }
    Some(fail(
        trouble(
            "The model gave no answer",
            "It replied with nothing to show. Try again, or pick another model.",
        )
        .because(Cause::Answer),
        Some(Page::Pick),
    ))
}

/// Said to the model with what its last look found.
const ANSWER_NOW: &str = "That was the last look: no more tools. Answer the person now, in one to three plain sentences, from what you found. If this database doesn't record what they asked for, say so, naming what isn't recorded and the nearest thing that is, and ask which table or column holds it. Never guess a figure or a rule.";
/// Said to the person where it still gave no answer.
const NOT_FOUND: &str = "It looked and couldn't find where your data records this. If you know the table or column that does, ask again and name it.";

/// Said under an answer that ran into the longest a reply may be.
const CUT: &str =
    "It reached the longest an answer may be, so it stops short. Ask it to go on, or ask for less.";

/// The turn's state if the month's limit is reached with more steps to
/// go: the turn stops there, and the next question starts afresh (the
/// model's calls go unanswered). An answer already given stands.
fn over_budget(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    answered: bool,
    cx: &mut AsyncApp,
) -> Option<State> {
    if answered {
        return None;
    }
    let stopped = limit_reached(this, asked.rules.budget, cx)?;
    this.update(cx, |assistant, _| {
        assistant.conversation = Some(Conversation::new());
    })
    .ok();
    Some(stopped)
}

/// The state an answer stops in once what it cost, on top of the month's
/// spend, reaches the limit.
fn limit_reached(
    this: &WeakEntity<Assistant>,
    budget: Option<MonthLimit>,
    cx: &AsyncApp,
) -> Option<State> {
    let budget = budget?;
    let spent = this
        .read_with(cx, |assistant, _| {
            assistant
                .turns
                .last()
                .and_then(|turn| turn.spend.cost_usd)
                .unwrap_or(0.)
        })
        .unwrap_or(0.);
    if !budget.reached(spent) {
        return None;
    }
    Some(fail(
        trouble(
            &format!(
                "This month's limit of ${:.2} was reached during this answer",
                budget.limit
            ),
            "It stopped before another step. Raise or remove the limit in Settings › General to go on.",
        ),
        Some(Page::General),
    ))
}

/// Sends one step, its words drawn in the turn as they arrive.
async fn send_step(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    gateway: &Arc<Gateway>,
    conversation: Conversation,
    cx: &mut AsyncApp,
) -> (
    Option<Conversation>,
    Result<sequelizer_ai::Stepped, Trouble>,
) {
    let (heard, hearing) = tokio::sync::mpsc::unbounded_channel();
    let listening = thinking::listen(this, hearing, thinking::Words::Answer, cx);
    let asking = exchanges::Asked::new((&asked.preamble, false), &conversation);
    let stepping = cx.update(|cx| {
        ai::step(
            cx,
            gateway,
            (asked.vendor, &asked.model),
            conversation,
            ai::Told::new(Arc::clone(&asked.preamble), Arc::clone(&asked.tools)),
            Some(heard),
        )
    });
    let stepped = stepping.await;
    // The step's sender is gone: the listener ends once it has drawn what
    // is left.
    listening.await;
    asking.answered(this, &stepped.1, cx);
    stepped
}

/// Runs one call: the catalog's tools here, the database's through the
/// AI's connection. The answer goes back to the model; the trace shows it.
async fn run_tool(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    call: &Call,
    question: &str,
    cx: &mut AsyncApp,
) -> Result<String, String> {
    let name = call.name();
    let looked = |tool: &'static str, what: &str| Trace::Looked {
        tool,
        what: what.into(),
    };
    let (trace, outcome) = match name {
        "describe_table" | "find_tables" => match look_up(&asked.catalog, call) {
            Some(found) => found,
            None => return Err(format!("There is no tool called {name}.")),
        },
        "facts" => {
            let table = call.text("table").unwrap_or_default();
            let columns = call.text("columns").unwrap_or_default();
            let (_, knowledge) = known(&asked.rules.knowledge);
            (
                looked("facts", table),
                sequelizer_context::facts_about(&knowledge, table, columns),
            )
        }
        "run_query" | "explain" | "explain_analyze" if asked.reads.is_some() => {
            let Some(sql) = call.text("sql") else {
                return Err("Give the query as `sql`.".to_owned());
            };
            let dialect = this
                .read_with(cx, |assistant, _| assistant.dialect())
                .unwrap_or_default();
            let sql = &*sequelizer_sql::without_home(dialect, sql);
            let how = match name {
                "explain" => How::Plan,
                "explain_analyze" => How::Timed,
                _ => How::Read,
            };
            let approved = permitted(this, sql, how, cx).await?;
            set_state(
                this,
                cx,
                State::Working(match how {
                    How::Plan => "Planning a query…",
                    How::Read => "Running a query…",
                    How::Timed => "Timing a query…",
                }),
            );
            let outcome =
                database_tool(this, asked, sql, how, approved.as_ref(), question, cx).await;
            let said: Box<str> = match (&outcome, &approved) {
                (Ok((said, _)), Some(approved)) => format!("{said} · {}", approved.said).into(),
                (Ok((said, _)), None) => said.as_str().into(),
                (Err(error), _) => error.as_str().into(),
            };
            (
                Trace::Ran {
                    sql: sql.into(),
                    said,
                    ok: outcome.is_ok(),
                    how,
                },
                outcome.map(|(_, text)| text),
            )
        }
        "run_query" | "explain" | "explain_analyze" => (
            looked("refused", name),
            Err(
                "This connection doesn't let you run queries. Write the SQL for the person to run."
                    .to_owned(),
            ),
        ),
        other => (
            looked("unknown", other),
            Err(format!("There is no tool called {other}.")),
        ),
    };
    this.update(cx, |assistant, cx| {
        assistant.update_turn(cx, |turn| turn.trace.push(trace));
    })
    .ok();
    outcome
}

/// A catalog tool's answer, and what the trace shows of it; `None` for a
/// tool that isn't one of the catalog's.
fn look_up(catalog: &Catalog, call: &Call) -> Option<(Trace, Result<String, String>)> {
    let looked = |tool: &'static str, what: &str| Trace::Looked {
        tool,
        what: what.into(),
    };
    match call.name() {
        "describe_table" => {
            let table = call.text("table").unwrap_or_default();
            Some((
                looked("describe_table", table),
                sequelizer_context::describe(catalog, table),
            ))
        }
        "find_tables" => {
            let words = call.text("words").unwrap_or_default();
            Some((
                looked("find_tables", words),
                Ok(sequelizer_context::find(catalog, words)),
            ))
        }
        _ => None,
    }
}

/// A read or a plan through the AI's connection, opened on first use, and
/// its audit entry. Returns a short line for the trace and the text for
/// the model.
async fn database_tool(
    this: &WeakEntity<Assistant>,
    asked: &Asked,
    sql: &str,
    how: How,
    approved: Option<&Approved>,
    question: &str,
    cx: &mut AsyncApp,
) -> Result<(String, String), String> {
    open_reader(this, cx).await?;
    let access = (asked.rules.access, &asked.rules.scope);
    let personal = withheld(this, asked.rules.privacy.personal, cx).await?;
    let rows = asked.reads.map_or(0, |reads| reads.rows);
    let started = Instant::now();
    let result = if how == How::Read {
        let reading = this
            .update(cx, |assistant, _| {
                assistant.reader.as_ref().map(|reader| {
                    reader.read(sql, access, Limits::default().with_rows(rows), personal)
                })
            })
            .ok()
            .flatten();
        match reading {
            Some(reading) => reading.await.map(|read| {
                let shown = format!(
                    "{} row{}{}{}",
                    read.rows.len(),
                    if read.rows.len() == 1 { "" } else { "s" },
                    if read.more { "+" } else { "" },
                    if read.withheld.is_empty() {
                        String::new()
                    } else {
                        format!(" · withheld {}", read.withheld.join(", "))
                    },
                );
                let text = sequelizer_context::result_text(
                    &read.columns,
                    &read.rows,
                    read.more,
                    &read.withheld,
                );
                (shown, text)
            }),
            None => Err(crate::ai_reader::gone()),
        }
    } else {
        let planning = this
            .update(cx, |assistant, _| {
                assistant
                    .reader
                    .as_ref()
                    .map(|reader| reader.plan(sql, access, (how == How::Timed).then_some(personal)))
            })
            .ok()
            .flatten();
        match planning {
            Some(planning) => planning.await.map(|lines| {
                let said = if how == How::Timed {
                    "timed"
                } else {
                    "planned"
                };
                (said.to_owned(), lines.join("\n"))
            }),
            None => Err(crate::ai_reader::gone()),
        }
    };
    // A lost connection is opened again for the next statement, not kept
    // failing every one after it.
    let lost = result.as_ref().err().is_some_and(crate::db::Error::lost);
    if lost {
        this.update(cx, |assistant, _| assistant.reader = None).ok();
    }
    let result = result.map_err(|error| {
        if lost {
            format!(
                "the connection to the database was lost ({error}); the next statement reconnects"
            )
        } else {
            error.to_string()
        }
    });
    let took = started.elapsed();
    let outcome: Box<str> = match &result {
        Ok((said, _)) => format!("ok, {said} in {} ms", took.as_millis()).into(),
        Err(error) => format!("refused or failed: {error}").into(),
    };
    audit_tool(asked, how, sql, approved, question, outcome, cx).await;
    result.map(|(said, text)| (format!("{said} · {} ms", took.as_millis()), text))
}

/// Every statement the AI runs goes to the audit log, with its outcome.
/// A plan is recorded as the EXPLAIN it was.
async fn audit_tool(
    asked: &Asked,
    how: How,
    sql: &str,
    approved: Option<&Approved>,
    question: &str,
    outcome: Box<str>,
    cx: &AsyncApp,
) {
    let audited: Box<str> = match how {
        How::Read => sql.into(),
        How::Plan => format!("EXPLAIN {sql}").into(),
        How::Timed => format!("EXPLAIN ANALYZE {sql}").into(),
    };
    let approved_by: Option<Box<str>> = approved.map(|approved| approved.by.clone());
    let (label, database, question): (Box<str>, Box<str>, Box<str>) =
        (asked.label.clone(), asked.database.clone(), question.into());
    cx.update(|cx| {
        cx.global::<Local>().ask(move |store| {
            store
                .audit(&Audit {
                    scope: Scope {
                        connection: &label,
                        database: &database,
                    },
                    actor: Actor::Ai,
                    surface: sequelizer_engine::Surface::Work,
                    sql: &audited,
                    question: Some(&question),
                    approved_by: approved_by.as_deref(),
                    outcome: &outcome,
                })
                .ok()
        })
    })
    .await;
}

/// The person allowed a timing: who, and how it is said in the trace.
struct Approved {
    by: Box<str>,
    said: &'static str,
}

/// Whether a query may run as things are set now (they may have been
/// changed while this answer is written), asking the person where it
/// must: who allowed it, if anybody was asked.
async fn permitted(
    this: &WeakEntity<Assistant>,
    sql: &str,
    how: How,
    cx: &mut AsyncApp,
) -> Result<Option<Approved>, String> {
    let as_set = |cx: &AsyncApp| {
        this.read_with(cx, |assistant, _| {
            assistant
                .rules
                .as_ref()
                .map_or((false, false), |now| (now.reads().is_some(), now.unasked))
        })
        .unwrap_or_default()
    };
    let off = "The person has just turned reading off here. Give them the SQL to run themselves.";
    let (reads, unasked) = as_set(cx);
    if !reads {
        return Err(off.to_owned());
    }
    if how == How::Plan || (how == How::Read && unasked) {
        return Ok(None);
    }
    if let Some(approved) = wait_for_person(this, sql, how, cx).await {
        // Turned off while it waited: off wins.
        return if as_set(cx).0 {
            Ok(Some(approved))
        } else {
            Err(off.to_owned())
        };
    }
    set_state(this, cx, State::Working("Thinking…"));
    let trace = Trace::Ran {
        sql: sql.into(),
        said: NOT_ALLOWED.into(),
        ok: false,
        how,
    };
    this.update(cx, |assistant, cx| {
        assistant.update_turn(cx, |turn| turn.trace.push(trace));
    })
    .ok();
    Err(if how == How::Timed {
        "The person did not allow running it to time it. Plan it with explain instead, which runs nothing."
    } else {
        "The person did not allow running it. Answer from what you know, or give them the SQL to run themselves."
    }
    .to_owned())
}

/// Asks the person whether the query may run, for its rows or to be
/// timed, unless they allowed that for this conversation already. `None` if they said no, or the
/// question went away (a new thread, the window closed).
async fn wait_for_person(
    this: &WeakEntity<Assistant>,
    sql: &str,
    how: How,
    cx: &mut AsyncApp,
) -> Option<Approved> {
    let (decide, decided) = tokio::sync::oneshot::channel();
    let asked = this
        .update(cx, |assistant, cx| {
            let by: Box<str> = assistant.place.as_ref()?.connection.whoever().into();
            let allowed = match how {
                How::Timed => assistant.allowed.timings,
                How::Read | How::Plan => assistant.allowed.reads,
            };
            if allowed {
                return Some(Err(by));
            }
            let turn = assistant.turns.last()?.id;
            assistant.pending = Some(Pending {
                turn,
                sql: sql.into(),
                how,
                decide,
            });
            assistant.update_turn(cx, |turn| turn.state = State::Working("Waiting for you…"));
            Assistant::dev_decide(cx);
            Some(Ok(by))
        })
        .ok()
        .flatten()?;
    let by = match asked {
        Err(by) => {
            return Some(Approved {
                by,
                said: "allowed for this conversation by you",
            });
        }
        Ok(by) => by,
    };
    match decided.await.unwrap_or(Decision::Deny) {
        Decision::Once => Some(Approved {
            by,
            said: "allowed once by you",
        }),
        Decision::Thread => Some(Approved {
            by,
            said: "allowed for this conversation by you",
        }),
        Decision::Deny => None,
    }
}

/// Opens the AI's connection if it isn't open: as the connection's own
/// login, in a read-only session.
async fn open_reader(this: &WeakEntity<Assistant>, cx: &mut AsyncApp) -> Result<(), String> {
    if this.read_with(cx, Assistant::is_off).unwrap_or(true) {
        return Err("AI is off for this connection".to_owned());
    }
    let needed = this
        .update(cx, |assistant, cx| {
            if assistant.reader.is_some() {
                return None;
            }
            let place = assistant.place.as_ref()?;
            // To where the window is, with the secrets it signed in with.
            let (target, credentials) = place.connection.another();
            Some((windows::prepared(target, cx), credentials))
        })
        .ok()
        .flatten();
    let Some((target, credentials)) = needed else {
        return Ok(());
    };
    let target: Target = target.await;
    let opening = cx.update(|cx| AiReader::open(cx.global::<Io>(), target, credentials));
    let reader = opening
        .await
        .map_err(|error| format!("Couldn't connect: {error}"))?;
    this.update(cx, |assistant, _| assistant.reader = Some(reader))
        .map_err(|_| "Closed".to_owned())
}

/// The questions offered before anything is asked: about the table added
/// to it, else about the database.
fn starters(table: Option<&str>, dialect: Dialect) -> Vec<SharedString> {
    if let Some(table) = table {
        let table = dialect.said(table);
        return vec![
            format!("What is in {table}?").into(),
            format!("Which tables refer to {table}?").into(),
            format!("Show a few typical rows of {table}").into(),
        ];
    }
    vec![
        "What are the biggest tables?".into(),
        "Which tables have no primary key?".into(),
        "How are the main tables related?".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_read_in_phases_is_told_once_and_revised() {
        // Its query, then what its rows said, were each told as another
        // question; asked again, only the first answer was forgotten.
        let mut conversation = Conversation::new();
        conversation.answered("one?", "1");
        let mut told = false;
        record_answer(
            &mut conversation,
            ("sales?", &mut told),
            "```sql\nSELECT 1\n```",
        );
        record_answer(&mut conversation, ("sales?", &mut told), "Sales were 1.");
        assert!(told);
        assert_eq!(conversation.len(), 4);
        // Asked again: the whole of it goes.
        assert!(conversation.forget_last());
        assert_eq!(conversation.len(), 2);
        // A conversation started afresh is told it again.
        let mut fresh = Conversation::new();
        record_answer(&mut fresh, ("sales?", &mut told), "Sales were 1.");
        assert_eq!(fresh.len(), 2);
    }

    #[test]
    fn reads_need_the_access_and_rows() {
        let rules = |access, rows| Rules {
            tiered: None,
            connection: None,
            model: None,
            keyless: None,
            key: KeyFrom::None,
            address: None,
            access,
            privacy: AiPrivacy {
                sample_rows: rows,
                ..AiPrivacy::default_for(Protection::Personal)
            },
            scope: AiScope::everything(),
            unasked: false,
            budget: None,
            knowledge: Arc::default(),
            differs: Arc::default(),
            wanted: None,
        };
        assert!(rules(AiAccess::Read, 50).reads().is_some());
        assert!(rules(AiAccess::DraftWrites, 50).reads().is_some());
        assert!(rules(AiAccess::SuggestOnly, 50).reads().is_none());
        assert!(rules(AiAccess::Read, 0).reads().is_none());
        assert_eq!(rules(AiAccess::Read, 50).reads().map(|r| r.rows), Some(50));
    }

    #[test]
    fn words_that_arrived_stay_when_a_step_doesnt_end() {
        let mut turn = Turn::new(1, "How are orders?");
        turn.answer.push_str("Looked at orders.");
        turn.streaming.push_str("Most are delivered; ");
        turn.keep_streamed();
        assert_eq!(turn.answer, "Looked at orders.\n\nMost are delivered;");
        assert_eq!(turn.streaming, "");
        // Nothing arrived: the answer is as it was.
        turn.keep_streamed();
        assert_eq!(turn.answer, "Looked at orders.\n\nMost are delivered;");
    }

    #[test]
    fn the_month_limit_warns_near_it_and_stops_at_it() {
        let limit = |spent| MonthLimit { limit: 10., spent };
        assert!(!limit(7.).near());
        assert!(limit(8.).near());
        assert!(!limit(10.).near(), "reached is past near");
        assert!(limit(10.).reached(0.));
        // A turn that spends past it mid-way stops.
        assert!(!limit(9.).reached(0.5));
        assert!(limit(9.).reached(1.));
        // A limit of 0 pauses AI.
        assert!(
            MonthLimit {
                limit: 0.,
                spent: 0.
            }
            .reached(0.)
        );
    }

    #[test]
    fn a_failure_links_to_the_page_that_puts_it_right() {
        let of = |cause| Trouble::new("x", "").because(cause);
        assert_eq!(
            settings_for(&of(Cause::Key), "anthropic/claude-x"),
            Some(Page::Provider("anthropic"))
        );
        assert_eq!(
            settings_for(&of(Cause::TooLong), "anthropic/claude-x"),
            Some(Page::Pick)
        );
        // A local server that isn't answering is set up on its page; a
        // cloud one that can't be reached isn't Settings' to fix.
        assert_eq!(
            settings_for(&of(Cause::Unreachable), "ollama/qwen3:8b"),
            Some(Page::Provider("ollama"))
        );
        assert_eq!(
            settings_for(&of(Cause::Unreachable), "anthropic/claude-x"),
            None
        );
        assert_eq!(settings_for(&of(Cause::Busy), "anthropic/claude-x"), None);
        assert!(headline(Cause::Other).is_none());
        assert!(headline(Cause::Key).is_some());
    }

    #[test]
    fn the_questions_to_start_from_are_about_the_table_added() {
        let of = |table| starters(table, Dialect::Postgres);
        assert!(of(Some("sales.orders"))[0].contains("sales.orders"));
        assert_eq!(of(None).len(), 3);
    }
}
