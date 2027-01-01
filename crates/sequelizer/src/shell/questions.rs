//! Questions: queries worth keeping. The list beside the rail and its
//! pages: every question, one folder's, one question with its filters and
//! its answer drawn, and making one by picking a table or in SQL. This
//! view holds the section's whole state; what a question asks and holds
//! just now is its [`Sheet`], and answers are read through the section's
//! own read-only session ([`reader`]).

pub(super) mod absent;
mod blank;
mod build;
mod cards;
pub(super) mod closer;
pub(super) mod column;
mod dev;
pub(super) mod drill;
pub(super) mod list;
pub(super) mod look;
mod page;
mod pick;
pub(super) mod reader;
pub(super) mod save;
pub(super) mod sheet;
pub(super) mod versions;
pub(super) mod window;
mod write;

use std::rc::Rc;
use std::time::{Duration, Instant};

use sequelizer_sql::behind::Behind;
use sequelizer_sql::blanks::{self, Filled};

use super::uses::opened;
use super::why::WhyView;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, Styled, Subscription, Task, WeakEntity, Window, actions,
    div, prelude::*, px, rgb,
};
use sequelizer_context::Table;
use sequelizer_context::ask::period::Day;
use sequelizer_engine::chart::{Chart, Look, Rows};
use sequelizer_engine::question::{Asks, Built, CameFrom, Step};
use sequelizer_engine::result::Cell;
use sequelizer_sql::begin::{Begin, begin};
use sequelizer_sql::put_back;
use sequelizer_store::{KeptAs, NewQuestion, Question, SavedConnection, Scope, Version};

use self::absent::Absent;
use self::drill::{Asking, Looked};
use self::reader::{MOST, OFFLINE, Reader};
use self::sheet::{Missing, Sheet};
use super::assistant::Assistant;
use super::assistant::about::{About, Origin};
use super::dashboards::Dashboards;
use super::dashboards::errand::MadeFor;
use super::dashboards::window::Place;
use super::meaning::Meaning;
use super::reshape::Changed;
use crate::ai_switch;
use crate::assets::Icon;
use crate::charts::{Drawn, Listed};
use crate::editor::{Source, SqlEditor};
use crate::field::{FieldEvent, TextField};
use crate::local::{Local, Newest};
use crate::theme::size::{LIST, RAIL, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::theme::{self};

actions!(questions, [Close]);

const CONTEXT: &str = "Questions";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("Questions > TextField")),
        KeyBinding::new("escape", Close, Some(CONTEXT)),
    ]);
}

/// What the window does for Questions.
pub(super) enum QuestionsEvent {
    /// This SQL in a query tab, called so.
    OpenQuery {
        sql: String,
        title: SharedString,
        /// The question it is, and where its filters are, where that is
        /// all it is.
        question: Option<(i64, Rc<[Filled]>)>,
        /// How long its answer took, where that was being looked at.
        took: Option<Duration>,
    },
    /// A new conversation, about this question where there is one.
    Ask(Option<Box<About>>),
    /// The conversation a question came from.
    Thread(i64),
    /// Name this and keep it.
    Save(Box<NewQuestion>),
    /// Rename or move this one.
    Tell(Box<Question>),
    /// Put question `0` on dashboard `1`, or on a new one.
    Put(i64, Option<i64>),
    /// The same, on the dashboard the person came from, and back there.
    PutThere(i64, MadeFor),
    /// Show this dashboard.
    Dashboard(i64),
    /// Show question `0` in this connection's window.
    Elsewhere(i64, Box<SavedConnection>),
    /// The list was read again.
    Listed,
    /// What was saved from another section is question `0` now, in this
    /// folder: where it was saved says so.
    Kept(i64, Box<str>, KeptFrom),
}

/// SQL for a question to ask from here on.
#[derive(Clone)]
pub(super) struct Taken {
    pub sql: Box<str>,
    /// Where its filters were filled in; worked out where nobody knows.
    pub places: Option<Rc<[Filled]>>,
    /// The person knows it loses a filter.
    pub sure: bool,
}

pub(super) enum Replaced {
    /// It asks it now, its filters filled in here.
    Done(Box<[Filled]>),
    /// Nothing is changed: it would lose these filters, by what they are
    /// called.
    Loses(String),
}

/// Where "Save as question" was pressed.
#[derive(Clone)]
pub(super) enum KeptFrom {
    /// Here: the question is shown once it is kept.
    Questions,
    /// The query tab of this number, and where the filters it was kept
    /// with are in its SQL.
    Query(u32, Rc<[Filled]>),
    /// A table's Data.
    Table(WeakEntity<super::table::TableView>),
    /// The answer of the turn with this id.
    Answer(u64),
    /// The same, on its way onto a dashboard.
    Put { turn: u64, on: Place },
    /// The query tab of this number, the same.
    PutQuery { number: u32, on: Place },
}

/// Which questions are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shelf {
    All,
    Starred,
    Folder(Box<str>),
}

/// Making a question starts with how, then with which table.
enum Choosing {
    How,
    Table {
        find: Entity<TextField>,
        _events: Subscription,
    },
}

/// An answer, as it was read.
struct Read {
    listed: Rc<Listed>,
    /// There was more than is kept.
    more: bool,
    took: Duration,
    at: Instant,
    /// The period before's values, where they were asked for.
    before: Option<Vec<Option<f64>>>,
    drawn: Drawn,
    /// The stretch of time its rows are gathered by, and whether it could
    /// be by the hour too.
    gathered: Option<(Step, bool)>,
}

/// Where an answer looked into goes back to.
enum Back {
    /// The question, or the answer before, it was looked into on.
    Answer(Box<Open>),
    /// The dashboard, by its name.
    Board(i64, SharedString),
}

/// What stands where the answer goes.
#[derive(Default)]
enum Answer {
    #[default]
    Nothing,
    /// This filter needs a value first.
    Needs(SharedString),
    Failed(SharedString),
    /// What it reads isn't on this environment.
    Absent(Box<Absent>),
    Read(Box<Read>),
}

/// How a question is on its page.
enum Mode {
    /// Asked: its filters and its answer.
    Asked,
    /// Changed by picking.
    Building,
    /// Changed in SQL.
    Writing {
        editor: Entity<SqlEditor>,
        _events: Subscription,
    },
}

/// What the side of a question's page shows.
enum Side {
    /// Its filters, where it came from, its versions.
    Facts,
    /// How it is drawn.
    Look(look::LookForm),
    /// One of its filters, being changed.
    Blank(blank::BlankForm),
}

/// The question on its page.
struct Open {
    /// As it is kept; none for one being made.
    kept: Option<Question>,
    /// What an answer looked into is called, and the way back from it.
    closer: Option<(SharedString, Back)>,
    sheet: Sheet,
    /// The most rows its answer keeps.
    most: u32,
    /// What it asked before it was being changed.
    was: Option<Asks>,
    /// To be changed as soon as what it asks is read.
    edit_next: bool,
    /// Its versions are shown as soon as they are read.
    to_versions: bool,
    /// A person chose how it is drawn; until then its rows do.
    look_chosen: bool,
    mode: Mode,
    side: Side,
    /// The small panel open over the page.
    pop: Option<pick::Pop>,
    answer: Answer,
    /// Being read now; what was shown stays until it comes.
    reading: Option<Task<()>>,
    versions: Vec<Version>,
    /// The versions are shown, this one beside today's.
    beside: Option<u32>,
    /// Said under the page's head: what couldn't be done.
    trouble: Option<SharedString>,
    /// Why a figure of the answer changed, while that is looked into.
    why: Option<(Entity<WhyView>, Subscription)>,
    /// It was changed in words, for now.
    changed: Option<Changed>,
}

/// A question that asks what Optimise found slow, and how it would ask it
/// sooner.
#[derive(Debug, Clone)]
pub(super) struct Faster {
    pub id: i64,
    pub name: Box<str>,
    /// What it asks now: changed meanwhile, it is left as it is.
    was: Box<str>,
    pub sql: Box<str>,
}

pub(super) struct Questions {
    focus: FocusHandle,
    /// Where they are kept, and the saved connection the window is on.
    place: Option<(Box<str>, Box<str>)>,
    connection: Option<i64>,
    list: Vec<Question>,
    /// It has been read.
    loaded: bool,
    newest: Newest,
    /// Asked for before the list was read: shown once it is.
    to_show: Option<i64>,
    /// Sequelizer's own file couldn't be opened: nothing can be kept.
    unavailable: bool,
    /// `SEQUELIZER_DEV_QUESTION`'s steps still to take, the next last.
    dev: Vec<String>,
    search: Entity<TextField>,
    shelf: Shelf,
    /// The list beside the rail is shown.
    list_open: bool,
    /// Room over the page for the window's bar, which says where it was
    /// opened from: set as the window is drawn.
    room: f32,
    /// The dashboard the person came from: set as the window is drawn.
    from: Option<MadeFor>,
    choosing: Option<Choosing>,
    open: Option<Box<Open>>,
    reader: Entity<Reader>,
    source: Source,
    meaning: Option<WeakEntity<Meaning>>,
    /// Who changes an answer in words.
    assistant: WeakEntity<Assistant>,
    /// Where a question is shown beside others.
    dashboards: Option<WeakEntity<Dashboards>>,
    /// The conversations' names, for where a question came from.
    threads: Vec<(i64, SharedString)>,
    /// What stands on the questions' cards, and the one being read.
    previews: Vec<(i64, cards::Preview)>,
    previewing: Option<cards::Reading>,
    _search_events: Subscription,
}

impl EventEmitter<QuestionsEvent> for Questions {}

impl Focusable for Questions {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Today, as this Mac's calendar has it.
pub(super) fn today() -> Day {
    crate::units::today()
}

impl Questions {
    /// Whether there is something to show yet.
    pub(super) const fn is_read(&self) -> bool {
        self.loaded
    }

    pub(super) fn new(
        reader: Entity<Reader>,
        assistant: WeakEntity<Assistant>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search questions")
        });
        let events = cx.subscribe(&search, |view, _, event: &FieldEvent, cx| {
            // Searching looks among them all, not in the question open.
            if view.open.as_ref().is_some_and(|open| !open.changing()) {
                view.open = None;
            }
            if let FieldEvent::Submit = event
                && let Some(id) = view.found(cx).first().map(|q| q.id)
            {
                view.show(id, cx);
            }
            cx.notify();
        });
        Self {
            focus: cx.focus_handle(),
            place: None,
            connection: None,
            list: Vec::new(),
            loaded: false,
            newest: Newest::default(),
            to_show: None,
            unavailable: false,
            dev: dev::steps(),
            search,
            shelf: Shelf::All,
            list_open: true,
            room: 0.,
            from: None,
            choosing: None,
            open: None,
            reader,
            source: Source::default(),
            meaning: None,
            assistant,
            dashboards: None,
            threads: Vec::new(),
            previews: Vec::new(),
            previewing: None,
            _search_events: events,
        }
    }

    // ---- What the window tells it ----

    /// The window is on this database: its questions are read, unless
    /// they are these already. `elsewhere`, the connection goes to another
    /// server than it did: what was read there goes.
    pub(super) fn set_place(
        &mut self,
        place: (Box<str>, Box<str>),
        connection: Option<i64>,
        elsewhere: bool,
        cx: &Context<Self>,
    ) {
        self.connection = connection;
        if !elsewhere && self.place.as_ref() == Some(&place) {
            return;
        }
        self.place = Some(place);
        self.previews.clear();
        self.previewing = None;
        self.open = None;
        self.choosing = None;
        self.shelf = Shelf::All;
        self.load(cx);
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn waits_for_connection(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| matches!(&open.answer, Answer::Failed(why) if *why == OFFLINE))
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn is_answered(&self) -> bool {
        let open = self.open.as_ref();
        open.is_some_and(|open| matches!(open.answer, Answer::Read(_)))
    }

    /// The window connected, having opened without: the question open is
    /// asked now, if it couldn't be.
    pub(super) fn connected(&mut self, cx: &mut Context<Self>) {
        self.previews.retain(|(_, preview)| !preview.is_offline());
        let waits = |open: &Open| matches!(&open.answer, Answer::Failed(why) if *why == OFFLINE);
        if self.open.as_deref().is_some_and(waits) {
            self.run(cx);
        }
    }

    pub(super) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if let Some(Mode::Writing { editor, .. }) = self.open.as_ref().map(|open| &open.mode) {
            // The editor holds a source of its own; the catalog is shared.
            let source = source.clone();
            editor.update(cx, |editor, cx| editor.set_source(source, cx));
        }
        self.source = source;
        cx.notify();
    }

    /// What is known of the database, once it is read.
    pub(super) fn meaning(&self) -> Option<Entity<Meaning>> {
        self.meaning.as_ref()?.upgrade()
    }

    pub(super) fn set_meaning(&mut self, meaning: Option<WeakEntity<Meaning>>) {
        self.meaning = meaning;
    }

    /// Who changes an answer in words, for a dashboard's tile too.
    pub(super) fn assistant(&self) -> WeakEntity<Assistant> {
        // A weak handle is a cheap reference.
        self.assistant.clone()
    }

    /// Has question `id` ask `asks`, drawn as `look`, from here on.
    pub(super) fn keep_changed(
        &self,
        id: i64,
        (asks, look): (Asks, Look),
        then: impl FnOnce(&mut Self, Result<(), SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        self.keep(
            move |store, _| {
                store.change_question(id, &asks)?;
                store.look_question(id, &look)
            },
            move |view, done, cx| {
                view.forget_preview(id);
                then(view, done, cx);
            },
            cx,
        );
    }

    pub(super) fn set_dashboards(&mut self, dashboards: WeakEntity<Dashboards>) {
        self.dashboards = Some(dashboards);
    }

    pub(super) fn set_threads(
        &mut self,
        threads: Vec<(i64, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        self.threads = threads;
        cx.notify();
    }

    /// Leaves room over the page for the window's bar, or takes it back.
    pub(super) const fn leave_room(&mut self, barred: bool) {
        self.room = if barred { TOOLBAR } else { 0. };
    }

    /// The dashboard the person came from, if they did.
    pub(super) const fn comes_from(&mut self, dashboard: Option<MadeFor>) {
        self.from = dashboard;
    }

    /// ⌘B hides or shows the list beside the rail.
    pub(super) fn set_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        cx.notify();
    }

    fn ai_on(&self, cx: &App) -> bool {
        ai_switch::on(self.connection, cx)
    }

    /// The tables worth beginning with, the busiest first, and what is
    /// worth looking at in each: decided from their columns, nothing read.
    pub(super) fn begins(&self, most: usize, cx: &App) -> Vec<Begin> {
        self.begins_of(most, |_| true, cx)
    }

    /// The same, of the tables `sql` reads.
    pub(super) fn begins_about(&self, sql: &str, cx: &App) -> Vec<Begin> {
        let dialect = self.source.dialect;
        let path = [dialect.home_schema()];
        let read = blanks::reads(dialect, sql, &self.source.catalog, &path);
        let among = |table: &Table| read.iter().any(|read| read.table.name == table.name);
        self.begins_of(1, among, cx)
    }

    fn begins_of(&self, most: usize, among: impl Fn(&Table) -> bool, cx: &App) -> Vec<Begin> {
        let meaning = self.meaning.as_ref().and_then(WeakEntity::upgrade);
        let known = meaning.as_ref().map(|meaning| meaning.read(cx));
        let catalog = &self.source.catalog;
        let mut tables: Vec<_> = catalog.tables().iter().collect();
        tables.sort_by_key(|table| std::cmp::Reverse((table.uses, table.row_estimate)));
        tables
            .into_iter()
            .filter(|table| table.row_estimate != Some(0) && among(table))
            .filter_map(|table| {
                let facts = known.and_then(|known| known.facts_of(&table.name));
                if facts.is_some_and(|facts| facts.deprecated.is_some()) {
                    return None;
                }
                begin(table, catalog, facts)
            })
            .take(most)
            .collect()
    }

    // ---- What is kept ----

    /// Every question of this database, by name.
    pub(super) fn all(&self) -> &[Question] {
        &self.list
    }

    /// Question `id` for a conversation, its filters as they start: read
    /// from the store.
    pub(super) fn about(
        &self,
        id: i64,
        cx: &App,
    ) -> Option<impl Future<Output = Option<About>> + use<>> {
        let question = self.list.iter().find(|q| q.id == id)?;
        // The job's own copies.
        let (name, look) = (question.name.to_string(), question.look.clone());
        let dialect = self.source.dialect;
        let asking = cx
            .global::<Local>()
            .ask(move |store| store.question_asks(id).ok().flatten());
        Some(async move {
            let sheet = Sheet::new(asking.await.flatten()?, look);
            // A filter that still needs a value leaves its name in the SQL.
            let sql = sheet
                .sql(dialect, today())
                .unwrap_or_else(|_| sheet.asks.sql.to_string());
            About::new(name, Origin::Question(id), &sql)
        })
    }

    /// The kept question on its page.
    pub(super) fn shown(&self) -> Option<i64> {
        self.open.as_ref()?.kept.as_ref().map(|kept| kept.id)
    }

    /// Why the question on its page couldn't be answered.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn failed(&self) -> Option<&SharedString> {
        match &self.open.as_ref()?.answer {
            Answer::Failed(why) => Some(why),
            _ => None,
        }
    }

    /// How the answer on its page is drawn, and its rows, once nothing more
    /// is being read.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn reads(&self) -> Option<(Chart, Vec<Vec<String>>)> {
        let open = self.open.as_ref().filter(|open| open.reading.is_none())?;
        let Answer::Read(read) = &open.answer else {
            return None;
        };
        let cells = |row: &sequelizer_engine::chart::Row| {
            row.iter()
                .map(|cell| cell.as_deref().unwrap_or("NULL").to_owned())
                .collect()
        };
        let rows = read.listed.rows.iter().map(cells).collect();
        Some((read.drawn.chart(), rows))
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn versions_kept(&self) -> usize {
        self.open.as_ref().map_or(0, |open| open.versions.len())
    }

    /// Each folder with how many questions are in it, by name.
    pub(super) fn folders(&self) -> Vec<(Box<str>, usize)> {
        let mut folders: Vec<(Box<str>, usize)> = Vec::new();
        for question in self.list.iter().filter(|q| !q.folder.is_empty()) {
            match folders
                .iter_mut()
                .find(|(name, _)| *name == question.folder)
            {
                Some((_, count)) => *count += 1,
                None => folders.push((question.folder.clone(), 1)), // the list's own copy
            }
        }
        folders.sort_by_key(|(name, _)| name.to_lowercase());
        folders
    }

    /// Runs `job` on the store with this database's questions in scope,
    /// then reads the list again and hands on what the job gave.
    fn keep<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut sequelizer_store::Store, Scope<'_>) -> sequelizer_store::Result<T>
        + Send
        + 'static,
        then: impl FnOnce(&mut Self, Result<T, SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        // Copied into the job: the store's thread outlives this call.
        let Some((connection, database)) = self.place.clone() else {
            return;
        };
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            let done = job(store, scope).map_err(|error| SharedString::from(error.to_string()));
            let list = store.questions(scope).ok();
            (done, list.map(|list| (Instant::now(), list)))
        });
        cx.spawn(async move |view, cx| {
            let answer = asked.await;
            view.update(cx, |view, cx| {
                view.loaded = true;
                view.unavailable = answer.is_none();
                let (done, list) = answer.unwrap_or_else(|| {
                    let reason = "Sequelizer couldn\u{2019}t open its own file on this Mac.";
                    (Err(reason.into()), None)
                });
                if let Some((at, list)) = list
                    && view.newest.takes(at)
                {
                    view.listed(list);
                }
                then(view, done, cx);
                if let Some(id) = view.to_show.take() {
                    view.show(id, cx);
                }
                cx.emit(QuestionsEvent::Listed);
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
    }

    /// The list as just read; the question open keeps up with it.
    fn listed(&mut self, list: Vec<Question>) {
        self.list = list;
        if let Some(open) = &mut self.open
            && let Some(kept) = &open.kept
        {
            let now = self.list.iter().find(|q| q.id == kept.id);
            // The page's own copy, drawn while the list is read again.
            open.kept = now.cloned();
            if open.kept.is_none() {
                self.open = None;
            }
        }
        if let Shelf::Folder(name) = &self.shelf
            && !self.list.iter().any(|q| q.folder == *name)
        {
            self.shelf = Shelf::All;
        }
    }

    pub(super) fn load(&self, cx: &Context<Self>) {
        self.keep(|_, _| Ok(()), |_, _, _| {}, cx);
    }

    /// Something couldn't be kept: said on the page.
    pub(super) fn trouble(&mut self, reason: SharedString) {
        if let Some(open) = &mut self.open {
            open.trouble = Some(reason);
        }
    }

    /// Keeps a new question, then hands on its id.
    pub(super) fn save_new(
        &self,
        new: NewQuestion,
        then: impl FnOnce(&mut Self, Result<i64, SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        self.keep(
            move |store, scope| store.save_question(scope, &new),
            then,
            cx,
        );
    }

    /// Renames question `id`, says what it answers, or moves it.
    pub(super) fn tell(
        &self,
        id: i64,
        (name, answers, folder): (Box<str>, Box<str>, Box<str>),
        cx: &Context<Self>,
    ) {
        self.keep(
            move |store, _| store.tell_question(id, &name, &answers, &folder),
            |view, done, _| {
                if let Err(reason) = done {
                    view.trouble(reason);
                }
            },
            cx,
        );
    }

    fn star(&self, id: i64, starred: bool, cx: &Context<Self>) {
        self.keep(
            move |store, _| store.star_question(id, starred),
            |view, done, _| {
                if let Err(reason) = done {
                    view.trouble(reason);
                }
            },
            cx,
        );
    }

    /// Asks before deleting question `id`: its versions go with it.
    fn ask_forget(&self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.list.iter().find(|q| q.id == id) else {
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete \u{201c}{}\u{201d}?", question.name),
            Some("The question and its versions are deleted from this Mac."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                view.update(cx, |view, cx| {
                    view.keep(move |store, _| store.forget_question(id), |_, _, _| {}, cx);
                })
                // The window closed meanwhile.
                .ok();
            }
        })
        .detach();
    }

    // ---- Moving between pages ----

    fn show_shelf(&mut self, to: Shelf, cx: &mut Context<Self>) {
        self.shelf = to;
        self.open = None;
        self.search.update(cx, |field, cx| field.set_text("", cx));
        cx.notify();
    }

    /// Shows question `to` as it was left, or the shelf it is on. One being
    /// changed stays: leaving it takes its Cancel.
    pub(super) fn go_to(&mut self, to: Option<i64>, cx: &mut Context<Self>) {
        if self.shown() == to {
            return;
        }
        if self.open.as_ref().is_some_and(|open| open.changing()) {
            return;
        }
        if let Some(id) = to {
            self.show(id, cx);
        } else {
            self.open = None;
            cx.notify();
        }
    }

    /// Whether the one on the page is made or changed and isn't saved: it
    /// says so there, and stays.
    pub(super) fn must_finish(&mut self, cx: &mut Context<Self>) -> bool {
        let waits = self.unfinished().is_some();
        if waits {
            self.trouble(
                "Finish this question first: Save keeps it, Cancel doesn\u{2019}t.".into(),
            );
            cx.notify();
        }
        waits
    }

    /// The question being made or changed that isn't saved, in a line.
    pub(super) fn unfinished(&self) -> Option<String> {
        let open = self.open.as_ref().filter(|open| open.changing())?;
        let newest = open.versions.first().map(|newest| &newest.asks);
        let was = newest.filter(|_| open.kept.is_some());
        let is_same = was.map_or_else(
            || open.sheet.asks.sql.trim().is_empty(),
            |was| *was == open.sheet.asks,
        );
        (!is_same).then(|| {
            format!(
                "The question \u{201c}{}\u{201d} isn\u{2019}t saved.",
                open.name()
            )
        })
    }

    /// Shows question `id` and answers it.
    pub(super) fn show(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(question) = self.list.iter().find(|q| q.id == id) else {
            self.to_show = (!self.loaded).then_some(id);
            return;
        };
        opened(KeptAs::Question(id), cx);
        // The page's own copy: the list is read again under it.
        let look = question.look.clone();
        let open = Open {
            kept: Some(question.clone()),
            look_chosen: true,
            ..Open::new(Sheet::new(Asks::default(), look), Mode::Asked)
        };
        self.open = Some(Box::new(open));
        self.choosing = None;
        self.read_versions(id, true, cx);
        cx.notify();
    }

    /// Reads question `id`'s versions, the newest what it asks; `run`
    /// answers it then.
    fn read_versions(&self, id: i64, run: bool, cx: &Context<Self>) {
        self.keep(
            move |store, _| store.question_versions(id),
            move |view, versions, cx| {
                let Some(open) = view.open.as_mut().filter(|open| open.is(id)) else {
                    return;
                };
                match versions {
                    Ok(versions) => {
                        if let Some(newest) = versions.first().filter(|_| !open.changing()) {
                            // The page's own copy: versions stay as kept.
                            open.sheet.asks = newest.asks.clone();
                            open.changed = None;
                        }
                        open.versions = versions;
                        let to_versions = std::mem::take(&mut open.to_versions);
                        if run {
                            view.run(cx);
                        }
                        if to_versions {
                            view.open_versions(cx);
                        }
                    }
                    Err(reason) => open.trouble = Some(reason),
                }
            },
            cx,
        );
    }

    /// The question that asks what the server knows as `sent`, and
    /// `written`, another way of saying it, as that question would. One
    /// with a filter that may be left empty isn't offered: what it does
    /// then depends on how the query is written.
    pub(super) fn asking(
        &self,
        sent: Box<str>,
        written: Box<str>,
        then: impl FnOnce(Faster, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        let dialect = self.source.dialect;
        self.keep(
            move |store, scope| {
                for question in store.questions(scope)? {
                    let Some(asks) = store.question_asks(question.id)? else {
                        continue;
                    };
                    if asks.blanks.iter().any(|blank| blank.may_be_empty) {
                        continue;
                    }
                    if let Some(sql) = put_back(dialect, &asks.sql, &sent, &written) {
                        return Ok(Some(Faster {
                            id: question.id,
                            name: question.name,
                            was: asks.sql,
                            sql: sql.into(),
                        }));
                    }
                }
                Ok(None)
            },
            move |_, found, cx| {
                // Unread, nothing is offered.
                if let Some(faster) = found.ok().flatten() {
                    then(faster, cx);
                }
            },
            cx,
        );
    }

    /// Has a question ask its faster version, and shows its versions.
    pub(super) fn use_faster(&self, faster: Faster, said: String, cx: &Context<Self>) {
        let id = faster.id;
        self.keep(
            move |store, _| store.rewrite_question(id, &faster.was, &faster.sql, &said),
            move |view, done, cx| {
                view.show(id, cx);
                match done {
                    Ok(true) => {
                        if let Some(open) = &mut view.open {
                            open.to_versions = true;
                        }
                    }
                    Ok(false) => {
                        view.trouble(
                            "The question was changed meanwhile, so it was left as it is.".into(),
                        );
                    }
                    Err(reason) => view.trouble(reason),
                }
            },
            cx,
        );
    }

    /// Has question `id` ask what was `taken`, as a new version, its
    /// filters put back in it. `None` where it couldn't, which its page says.
    pub(super) fn replace_sql(
        &self,
        id: i64,
        taken: Taken,
        cx: &Context<Self>,
    ) -> impl Future<Output = Option<Replaced>> + use<> {
        let (tell, told) = tokio::sync::oneshot::channel();
        let source = self.source.clone(); // the store's thread outlives this
        let Taken { sql, places, sure } = taken;
        // Its own copy: `Rc` stays on this thread.
        let places: Option<Box<[Filled]>> = places.map(|places| (*places).into());
        let now = today();
        self.keep(
            move |store, _| {
                let Some(asks) = store.question_asks(id)? else {
                    return Ok(None);
                };
                let (asks, places, lost) = sheet::asking_instead(asks, &sql, places, &source, now);
                if !sure && !lost.is_empty() {
                    return Ok(Some(Replaced::Loses(lost.join(" and "))));
                }
                store.change_question(id, &asks)?;
                Ok(Some(Replaced::Done(places)))
            },
            move |view, done, cx| {
                let done = match done {
                    Ok(done) => done,
                    Err(reason) => {
                        view.trouble(reason);
                        None
                    }
                };
                if matches!(done, Some(Replaced::Done(_))) {
                    view.forget_preview(id);
                    if view
                        .open
                        .as_ref()
                        .is_some_and(|open| open.is(id) && !open.changing())
                    {
                        view.read_versions(id, true, cx);
                    }
                }
                // The window closed meanwhile.
                tell.send(done).ok();
            },
            cx,
        );
        async move { told.await.ok().flatten() }
    }

    /// The SQL of the version in use, on the page of question `id`.
    pub(super) fn in_use(&self, id: i64) -> Option<&str> {
        let open = self.open.as_ref().filter(|open| open.is(id))?;
        Some(&open.versions.first()?.asks.sql)
    }

    /// Closes the innermost thing open: a panel, a form, the page.
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.choosing.take().is_some() {
            cx.notify();
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        if open.pop.take().is_some() || open.beside.take().is_some() {
            cx.notify();
            return;
        }
        if matches!(open.side, Side::Facts) {
            // Leaving a question being changed takes its Cancel.
            if open.closer.is_some() {
                self.back(cx);
            } else if !open.changing() {
                self.open = None;
            }
        } else {
            open.side = Side::Facts;
        }
        cx.notify();
    }

    // ---- Answering ----

    /// Answers the question open as it stands, in the background; what is
    /// shown stays until the answer comes.
    fn run(&mut self, cx: &mut Context<Self>) {
        let dialect = self.source.dialect;
        // The catalog is shared: a cheap copy of the pointer.
        let source = self.source.clone();
        let Some(open) = &mut self.open else {
            return;
        };
        open.trouble = None;
        open.why = None;
        let sql = match open.sheet.sql(dialect, today()) {
            Ok(sql) => sql,
            Err(missing) => {
                open.reading = None;
                open.answer = match missing {
                    Missing::Nothing => Answer::Nothing,
                    Missing::Value(called) => Answer::Needs(called),
                    Missing::Wrong(why) => Answer::Failed(why),
                };
                cx.notify();
                return;
            }
        };
        let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
        let before = open
            .sheet
            .look
            .before
            .then(|| open.sheet.before(dialect, &source.catalog, &path, today()))
            .flatten();
        let reader = self.reader.downgrade();
        let kept = open.kept.as_ref().map(|q| q.id);
        let most = open.most;
        let connection = self.connection;
        if open.reading.is_some() {
            self.reader.update(cx, |reader, cx| reader.stop(cx));
        }
        open.reading = Some(cx.spawn(async move |view, cx| {
            let answer = match answer_of(&reader, &sql, before.as_deref(), most, cx).await {
                Ok(read) => Ok(read),
                Err(reason) => {
                    let absent = absent::look(connection, source, &sql, &reason, cx).await;
                    Err(absent.map_or(Answer::Failed(reason), |absent| {
                        Answer::Absent(Box::new(absent))
                    }))
                }
            };
            view.update(cx, |view, cx| {
                view.answered(kept, answer, cx);
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    fn answered(
        &mut self,
        kept: Option<i64>,
        read: Result<Answered, Answer>,
        cx: &mut Context<Self>,
    ) {
        let source = &self.source;
        let Some(open) = &mut self.open else {
            return;
        };
        open.reading = None;
        open.answer = match read {
            Err(instead) => instead,
            Ok(Answered {
                listed,
                more,
                before,
                took,
            }) => {
                let rows = Rows::new(&listed.columns, &listed.rows);
                // Changed in words, its rows may not suit the chart it had.
                let suits = open.changed.is_none() || rows.fits(open.sheet.look.chart);
                if !open.look_chosen || !suits {
                    open.sheet.look = Look::of(rows.pick());
                }
                let drawn = Drawn::of(
                    &listed,
                    &open.sheet.look,
                    before.clone(), // drawn again when the look changes
                );
                let gathered = Looked {
                    known: &|_| None,
                    earlier: None,
                    to: Asking {
                        name: "",
                        sheet: &open.sheet,
                        source,
                    },
                    listed: &listed,
                    drawn: &drawn,
                }
                .gathered();
                Answer::Read(Box::new(Read {
                    gathered,
                    listed: Rc::new(listed),
                    more,
                    took,
                    at: Instant::now(),
                    before,
                    drawn,
                }))
            }
        };
        if let Some(id) = kept.filter(|_| matches!(open.answer, Answer::Read(_))) {
            self.keep(
                move |store, _| store.note_question_ran(id),
                |_, _, _| {},
                cx,
            );
        }
        cx.notify();
    }

    /// Changes how the question open is drawn, from the rows here; kept
    /// at once on one that is kept and only being asked.
    fn redraw(&mut self, look: Look, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let looks_back = look.before && !open.sheet.look.before;
        open.sheet.look = look;
        open.look_chosen = true;
        if let Answer::Read(read) = &mut open.answer {
            let before = read.before.as_ref().filter(|_| open.sheet.look.before);
            read.drawn = Drawn::of(
                &read.listed,
                &open.sheet.look,
                before.cloned(), // kept for when it is drawn otherwise
            );
        }
        if let Some(kept) = open
            .kept
            .as_ref()
            // Changed for now, it is kept with what it asks, or not at all.
            .filter(|_| !open.changing() && open.changed.is_none())
        {
            // The store's own copy.
            let (id, look) = (kept.id, open.sheet.look.clone());
            self.forget_preview(id);
            self.keep(
                move |store, _| store.look_question(id, &look),
                |view, done, _| {
                    if let Err(reason) = done {
                        view.trouble(reason);
                    }
                },
                cx,
            );
        }
        if looks_back {
            self.run(cx);
        }
        cx.notify();
    }

    // ---- Keeping what was changed ----

    /// Save, over a question being made or changed: a new one is named
    /// first; a kept one gains a version.
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.sheet.asks.sql.trim().is_empty() {
            return;
        }
        let Some(kept) = &open.kept else {
            let name = open.sheet.asks.built.as_ref();
            let name = name.map_or_else(String::new, Built::suggests);
            let folder = match &self.shelf {
                Shelf::Folder(folder) => folder.clone(), // the draft's own copy
                Shelf::All | Shelf::Starred => Box::default(),
            };
            let new = NewQuestion {
                folder,
                ..open.new_question(name, CameFrom::Questions)
            };
            cx.emit(QuestionsEvent::Save(Box::new(new)));
            return;
        };
        // The store's own copies.
        let (id, asks, look) = (kept.id, open.sheet.asks.clone(), open.sheet.look.clone());
        self.keep(
            move |store, _| {
                store.change_question(id, &asks)?;
                store.look_question(id, &look)
            },
            move |view, done, cx| match done {
                Ok(()) => {
                    view.forget_preview(id);
                    if let Some(open) = view.open.as_mut().filter(|open| open.is(id)) {
                        open.mode = Mode::Asked;
                        open.side = Side::Facts;
                        open.was = None;
                        open.changed = None;
                    }
                    view.read_versions(id, false, cx);
                }
                Err(reason) => view.trouble(reason),
            },
            cx,
        );
    }

    /// Cancel: a new one is left, a kept one is as it was.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        match (open.kept.as_ref(), open.was.take()) {
            (Some(kept), Some(was)) => {
                // Drawn again as it is kept.
                open.sheet = Sheet::new(was, kept.look.clone());
                open.mode = Mode::Asked;
                open.side = Side::Facts;
                open.pop = None;
                self.run(cx);
            }
            _ => self.open = None,
        }
        cx.notify();
    }

    /// Edit, pressed elsewhere: once what it asks is read.
    pub(super) fn edit_once_read(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.edit_next = true;
        }
        cx.notify();
    }

    fn edit_if_asked(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && open.edit_next
            && !open.is_unread()
        {
            open.edit_next = false;
            cx.defer_in(window, Self::edit);
        }
    }

    /// Edit: by picking where it was built so, in SQL otherwise.
    fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.was = Some(match open.changed.take() {
            Some(changed) => changed.before.asks,
            None => open.sheet.asks.clone(), // what Cancel goes back to
        });
        open.sheet.extras.clear();
        open.pop = None;
        open.side = Side::Facts;
        if open.sheet.asks.built.is_some() {
            open.mode = Mode::Building;
            self.run(cx);
        } else {
            self.start_writing(window, cx);
        }
        cx.notify();
    }
}

impl Open {
    fn new(sheet: Sheet, mode: Mode) -> Self {
        Self {
            kept: None,
            closer: None,
            sheet,
            most: MOST,
            was: None,
            edit_next: false,
            to_versions: false,
            look_chosen: false,
            mode,
            side: Side::Facts,
            pop: None,
            answer: Answer::Nothing,
            reading: None,
            versions: Vec::new(),
            beside: None,
            trouble: None,
            why: None,
            changed: None,
        }
    }

    /// What it is called: its own name, or what an answer looked into is.
    fn name(&self) -> &str {
        let closer = || self.closer.as_ref().map(|(name, _)| &**name);
        let kept = self.kept.as_ref().map(|kept| &*kept.name);
        kept.or_else(closer).unwrap_or("Question")
    }

    fn is(&self, id: i64) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.id == id)
    }

    /// Asked, and neither answered nor being read: its versions are
    /// still to come.
    const fn is_unread(&self) -> bool {
        self.kept.is_some() && self.versions.is_empty()
    }

    /// Being made or changed: leaving it takes Save or Cancel.
    const fn changing(&self) -> bool {
        !matches!(self.mode, Mode::Asked)
    }

    /// Its answer is a table on its own page, which fills it.
    fn lists_rows(&self) -> bool {
        matches!(self.mode, Mode::Asked)
            && matches!(&self.answer, Answer::Read(read)
                if matches!(read.drawn.chart(), Chart::Table | Chart::Pivot) && !read.listed.rows.is_empty())
    }

    /// What is open as a question to keep.
    fn new_question(&self, name: String, came: CameFrom) -> NewQuestion {
        NewQuestion {
            name: name.into(),
            came,
            // The draft's own copies: the page stays as it is if it isn't
            // kept after all.
            look: self.sheet.look.clone(),
            asks: self.sheet.asks.clone(),
            ..NewQuestion::default()
        }
    }
}

/// An answer as the reader gave it, ready to be drawn.
pub(super) struct Answered {
    pub listed: Listed,
    /// There was more than is kept.
    pub more: bool,
    /// The period before's values, where they were asked for.
    pub before: Option<Vec<Option<f64>>>,
    pub took: Duration,
}

/// `sql`'s answer, with the first measure of `before`'s: the period
/// before, which an answer does without where it can't be read.
pub(super) async fn answer_of(
    reader: &WeakEntity<Reader>,
    sql: &str,
    before: Option<&str>,
    most: u32,
    cx: &mut gpui::AsyncApp,
) -> Result<Answered, SharedString> {
    let started = Instant::now();
    let read = Reader::read(reader, sql, most, cx).await?;
    let took = started.elapsed();
    let before = match before {
        Some(sql) => Reader::read(reader, sql, most, cx).await.ok(),
        None => None,
    };
    let mut listed = listed(&read);
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    let more = listed.rows.len() > most;
    listed.rows.truncate(most);
    // The window closed meanwhile: nothing is drawn.
    let dialect = reader.read_with(cx, |reader, _| reader.dialect()).ok();
    let behind = dialect
        .flatten()
        .and_then(|dialect| Behind::of(dialect, sql));
    Ok(Answered {
        listed: listed.made(behind.map(|behind| behind.made()), more),
        more,
        before: before.map(|read| values_of(&self::listed(&read))),
        took,
    })
}

/// A page read, as rows a chart reads.
fn listed(
    (columns, page): &(
        Box<[sequelizer_engine::result::ResultColumn]>,
        sequelizer_engine::result::Page,
    ),
) -> Listed {
    let rows = (0..page.rows())
        .map(|row| {
            (0..columns.len())
                .map(|column| match page.cell(row, column) {
                    Some(Cell::Text { text, .. }) => Some(Box::from(text)),
                    Some(Cell::Null) | None => None,
                })
                .collect()
        })
        .collect();
    // The page is dropped here; its columns' names are kept.
    Listed::new(columns.iter().map(|c| c.name.clone()).collect(), rows)
}

/// The first measure of the period before, in its order.
fn values_of(listed: &Listed) -> Vec<Option<f64>> {
    use sequelizer_engine::chart::Plot;
    match Rows::new(&listed.columns, &listed.rows).plot(Chart::Columns) {
        Plot::Along { series, .. } => series.into_iter().next().map(|s| s.values),
        _ => None,
    }
    .unwrap_or_default()
}

impl Render for Questions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dev_step(window, cx);
        self.edit_if_asked(window, cx);
        let palette = theme::palette(cx);
        let page = if let Some(open) = &self.open {
            match open.beside {
                Some(number) => Self::versions_page(open, number, self.source.dialect, palette, cx),
                None => self.question_page(open, window, palette, cx),
            }
        } else {
            let beside = RAIL + if self.list_open { LIST } else { 0. };
            let width = f32::from(window.viewport_size().width) - beside;
            self.shelf_page(width, palette, cx)
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &Close, _, cx| view.close(cx)))
            .relative()
            .size_full()
            .flex()
            .body()
            .when(self.list_open, |d| {
                d.child(
                    div()
                        .debug_selector(|| "questions-list".to_owned())
                        .w(px(LIST))
                        .flex_none()
                        .h_full()
                        .bg(rgb(palette.tree))
                        .border_r_1()
                        .border_color(rgb(palette.line))
                        .child(self.shelves(palette, cx)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgb(palette.work))
                    .text_color(rgb(palette.work_text))
                    .pt(px(self.room))
                    .child(page),
            )
            .children(
                self.choosing
                    .as_ref()
                    .map(|choosing| self.choose(choosing, palette, cx)),
            )
    }
}
