//! Dashboards: questions side by side. The list beside the rail, one
//! dashboard with its filters over it, and changing one by moving its
//! tiles about. This view holds the section's whole state. A dashboard is
//! a plain value ([`Board`]): each change makes a new one, so Undo and
//! Discard only go back to one there was. Nothing is read until a person
//! opens a dashboard or refreshes it, and then only the tiles whose SQL
//! isn't answered yet, through the session Questions reads with.

mod adding;
mod dev;
mod drill;
mod edit;
pub(super) mod errand;
mod grid;
pub(super) mod hears;
mod list;
mod made;
mod page;
mod present;
pub(super) mod put;
mod reshape;
mod side;
mod tabs;
pub(super) mod tile;
mod views;
pub(super) mod window;

use std::rc::Rc;
use std::time::{Duration, Instant};

use super::uses::opened;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    ParentElement, Pixels, Point, Render, ScrollHandle, SharedString, Styled, Subscription, Task,
    Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_engine::chart::Look;
use sequelizer_engine::dashboard::{Board, Shown, Tile};
use sequelizer_engine::question::{Accepts, Asks, Step};
use sequelizer_store::{Dashboard, KeptAs, Question, Scope};

use self::adding::Adding;
use self::edit::Edit;
use self::errand::MadeFor;
use self::hears::{Heard, heard};
use self::present::Full;
use self::reshape::TileChange;
use super::assistant::about::{About, OnBoard, Onto, Origin};
use super::questions::column::Within;
use super::questions::drill::{Closer, Offers};
use super::questions::reader::{MOST, OFFLINE, Reader};
use super::questions::sheet::{Missing, Sheet, Value, Values, value_said};
use super::questions::{Answered, Questions, absent, answer_of, today};
use super::reshape::ReshapeBox;
use super::value::ValuePicker;
use crate::ai_switch;
use crate::assets::Icon;
use crate::charts::{Drawn, Listed};
use crate::editor::Source;
use crate::field::{FieldEvent, TextField};
use crate::local::{Local, Newest};
use crate::theme::size::{LIST, TOOLBAR};
use crate::theme::ty::Type as _;
use crate::theme::{self};

actions!(
    dashboards,
    [
        Close, Undo, TakeOff, MoveLeft, MoveRight, MoveUp, MoveDown, Narrower, Wider, Shorter,
        Taller
    ]
);

const CONTEXT: &str = "Dashboards";
/// The tiles have the keyboard, not a box being typed in.
const TILES: &str = "DashboardTiles";
/// How many dashboards left behind keep their answers.
const SEEN: usize = 3;

pub fn bind_keys(cx: &mut App) {
    let tiles = Some(TILES);
    cx.bind_keys([
        KeyBinding::new("escape", Close, Some("Dashboards > TextField")),
        KeyBinding::new("escape", Close, Some(CONTEXT)),
        KeyBinding::new("cmd-z", Undo, tiles),
        KeyBinding::new("backspace", TakeOff, tiles),
        KeyBinding::new("delete", TakeOff, tiles),
        KeyBinding::new("left", MoveLeft, tiles),
        KeyBinding::new("right", MoveRight, tiles),
        KeyBinding::new("up", MoveUp, tiles),
        KeyBinding::new("down", MoveDown, tiles),
        KeyBinding::new("shift-left", Narrower, tiles),
        KeyBinding::new("shift-right", Wider, tiles),
        KeyBinding::new("shift-up", Shorter, tiles),
        KeyBinding::new("shift-down", Taller, tiles),
    ]);
}

/// What the window does for Dashboards.
pub(super) enum DashboardsEvent {
    /// The dashboards were read again.
    Listed,
    /// Something was kept or deleted: the other windows read it again.
    Kept,
    /// This SQL in a query tab, called so.
    OpenQuery {
        sql: String,
        title: SharedString,
        /// How long its answer took, where the tile shows one.
        took: Option<Duration>,
    },
    /// A new conversation about this tile.
    Ask(Option<Box<About>>),
    /// A question's own page; `true` to change it there.
    Question(i64, bool),
    /// An empty query tab, to write one in for this dashboard.
    Write(MadeFor),
    /// A new conversation, to ask for one for this dashboard.
    AskFor(MadeFor),
    /// The one being made was kept as this one, or left.
    NewOneIs(Option<i64>),
    /// A tile's answer looked into, in Questions, with the way back here.
    Look(Box<LookedInto>),
}

/// A tile's answer looked into.
pub(super) struct LookedInto {
    closer: Closer,
    /// What was pressed, to be told apart by a column picked next.
    within: Option<Within>,
    /// The dashboard to go back to, and its name.
    board: (i64, SharedString),
}

/// A tile's answer, as it was read.
struct Read {
    listed: Rc<Listed>,
    /// There was more than is kept.
    more: bool,
    took: Duration,
    /// The period before's values, where they were asked for.
    before: Option<Vec<Option<f64>>>,
    look: Look,
    drawn: Drawn,
}

/// What stands on a tile.
#[derive(Default)]
enum Answer {
    #[default]
    Nothing,
    /// This filter needs a value first.
    Needs(SharedString),
    Failed(SharedString),
    Read(Box<Read>),
}

/// The SQL a tile stands for: its answer's, and the period before's.
type Asked = (String, Option<String>);

struct TileAnswer {
    tile: u32,
    /// What was answered; none to have it read again.
    asked: Option<Asked>,
    at: Instant,
    answer: Answer,
    /// The shorter stretch of time it is gathered by than its question is,
    /// the page being held to one that would leave a mark or two.
    closer: Option<Step>,
}

impl TileAnswer {
    /// Whether it waits for the window to be connected.
    fn is_offline(&self) -> bool {
        matches!(&self.answer, Answer::Failed(why) if *why == OFFLINE)
    }
}

/// The small panel open over the page.
enum Pop {
    /// What a filter holds.
    Value(Picking),
    /// What can be done with this tile.
    Menu(u32),
    /// Which filter to add, and what is typed to find it by.
    Add {
        find: Entity<TextField>,
        _events: Subscription,
    },
    /// What the filter shown fills in on this tile.
    Fills(u32),
    /// The stretch of time to gather every answer by.
    By,
    /// Its saved views, and the name being given to what its filters hold.
    Views {
        name: Option<(Entity<TextField>, Subscription)>,
    },
    /// What can be done with the dashboard.
    More,
    /// What can be done with this page of it.
    Tab(u32),
    /// What can be done with what was pressed on this tile, where it was.
    Offers(u32, Point<Pixels>, Offers),
    /// The box this tile is changed in, in words.
    Reshape {
        tile: u32,
        words: Entity<ReshapeBox>,
        _events: Subscription,
    },
}

/// What a filter holds, being picked.
struct Picking {
    /// The tile whose own filter it is; none for the dashboard's.
    tile: Option<u32>,
    blank: Box<str>,
    picker: Entity<ValuePicker>,
    _events: Subscription,
}

/// A new dashboard, before there is one.
enum Making {
    No,
    /// "New dashboard" is pressed: what to start from is being picked.
    Picking,
    /// Its table is being looked at.
    Reading {
        _task: Task<()>,
    },
}

impl Making {
    const fn is_reading(&self) -> bool {
        matches!(self, Self::Reading { .. })
    }
}

/// The dashboard on its page.
struct Open {
    /// None for one not kept yet.
    id: Option<i64>,
    board: Board,
    /// The page of it that was asked for; `tab` is the one shown.
    page: u32,
    /// What its filters hold just now.
    values: Values,
    /// The stretch of time every answer over time is gathered by, for now.
    by: Option<Step>,
    /// Read again every so many minutes, while it is looked at.
    every: Option<(u32, Task<()>)>,
    edit: Option<Box<Edit>>,
    /// The questions to put on it, listed beside it.
    adding: Option<Adding>,
    /// The tile put on or looked for just now, ringed for a moment.
    landed: Option<(u32, Task<()>)>,
    /// How many times it is being kept: meanwhile the store's own is older.
    saving: usize,
    answers: Vec<TileAnswer>,
    /// The tiles changed in words, for now.
    changed: Vec<TileChange>,
    /// Being read now; what was shown stays until it comes.
    reading: Option<Task<()>>,
    /// The tiles whose answers are awaited.
    awaited: Vec<u32>,
    pop: Option<Pop>,
    /// Said under the page's head: what couldn't be done.
    trouble: Option<SharedString>,
}

pub(super) struct Dashboards {
    focus: FocusHandle,
    /// Where they are kept, and the saved connection the window is on.
    place: Option<(Box<str>, Box<str>)>,
    connection: Option<i64>,
    list: Vec<Dashboard>,
    loaded: bool,
    newest: Newest,
    /// Sequelizer's own file couldn't be opened: nothing can be kept.
    unavailable: bool,
    search: Entity<TextField>,
    list_open: bool,
    /// Room over the page for the window's bar, which says where it was
    /// opened from: set as the window is drawn.
    room: f32,
    open: Option<Open>,
    /// Those left behind, the newest last, with their answers.
    seen: Vec<Open>,
    /// What the questions on them ask, as read from the store.
    asks: Vec<(i64, Asks)>,
    questions: Entity<Questions>,
    reader: Entity<Reader>,
    source: Source,
    scroll: ScrollHandle,
    /// When it was drawn, since it was last read by itself: somebody may
    /// be looking.
    drawn: Option<Instant>,
    /// One being made from a table.
    making: Making,
    full: Full,
    /// `SEQUELIZER_DEV_DASHBOARD`'s steps still to take, the next last.
    dev: Vec<String>,
    _search_events: Subscription,
}

impl EventEmitter<DashboardsEvent> for Dashboards {}

impl Focusable for Dashboards {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Dashboards {
    /// Whether there is something to show yet.
    pub(super) const fn is_read(&self) -> bool {
        self.loaded
    }

    pub(super) fn new(
        questions: Entity<Questions>,
        reader: Entity<Reader>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Search dashboards")
        });
        let events = cx.subscribe(&search, |view, _, event: &FieldEvent, cx| {
            if let FieldEvent::Submit = event
                && let Some(id) = view.found(cx).first().map(|d| d.id)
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
            unavailable: false,
            search,
            list_open: true,
            room: 0.,
            open: None,
            seen: Vec::new(),
            asks: Vec::new(),
            questions,
            reader,
            source: Source::default(),
            scroll: ScrollHandle::new(),
            drawn: None,
            making: Making::No,
            full: Full::No,
            dev: dev::steps(),
            _search_events: events,
        }
    }

    // ---- What the window tells it ----

    /// The window is on this database: its dashboards are read, unless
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
        self.open = None;
        self.seen.clear();
        self.ask_store(|_, _| Ok(()), |_, _, _| {}, cx);
    }

    /// The window connected, having opened without: the tiles that
    /// couldn't be read are.
    pub(super) fn connected(&mut self, cx: &mut Context<Self>) {
        for open in self.open.iter_mut().chain(&mut self.seen) {
            for tile in &mut open.answers {
                if tile.is_offline() {
                    tile.asked = None;
                }
            }
        }
        self.read(cx);
    }

    pub(super) fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = source;
        cx.notify();
    }

    /// Leaves room over the page for the window's bar, or takes it back.
    pub(super) const fn leave_room(&mut self, barred: bool) {
        self.room = if barred { TOOLBAR } else { 0. };
    }

    /// ⌘B hides or shows the list beside the rail.
    pub(super) fn set_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        cx.notify();
    }

    /// The questions were read again: one deleted took its tiles along,
    /// and one changed is drawn, and asks, as it does now.
    pub(super) fn questions_listed(&self, cx: &Context<Self>) {
        self.ask_store(
            |_, _| Ok(()),
            |view, _, cx| {
                view.redraw(cx);
                cx.notify();
            },
            cx,
        );
    }

    fn ai_on(&self, cx: &App) -> bool {
        ai_switch::on(self.connection, cx)
    }

    /// The board on its page, and each tile's rows once nothing is being
    /// read.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn reads(&self) -> Option<(&Board, Vec<(u32, usize)>)> {
        let open = self.open.as_ref().filter(|open| open.reading.is_none())?;
        let rows = open.answers.iter().filter_map(|answer| {
            let Answer::Read(read) = &answer.answer else {
                return None;
            };
            Some((answer.tile, read.listed.rows.len()))
        });
        Some((&open.board, rows.collect()))
    }

    /// Whether what every tile's question asks was read: until then none
    /// of its filters are known.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn knows_its_questions(&self) -> bool {
        let questions = self.open.as_ref().map(|open| open.board.questions());
        questions.is_some_and(|all| all.iter().all(|id| self.asks_of(*id).is_some()))
    }

    /// What each tile shows, for a test to say what went wrong.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn told(&self) -> String {
        let Some(open) = self.open.as_ref() else {
            return "none open".to_owned();
        };
        let tiles = open.answers.iter().map(|answer| {
            let shows = match &answer.answer {
                Answer::Read(read) => format!("{} rows", read.listed.rows.len()),
                Answer::Failed(why) => format!("failed: {why}"),
                Answer::Needs(what) => format!("needs {what}"),
                Answer::Nothing => "nothing".to_owned(),
            };
            format!("tile {}: {shows}, for {:?}", answer.tile, answer.asked)
        });
        let tiles: Vec<String> = tiles.collect();
        format!(
            "reading {}, waited for {:?}, filters {:?}, {}",
            open.reading.is_some(),
            open.awaited,
            open.board.filters,
            tiles.join("; ")
        )
    }

    /// When tile `id` was answered last.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn when_read(&self, id: u32) -> Option<Instant> {
        Some(self.open.as_ref()?.answer(id)?.at)
    }

    // ---- What is kept ----

    /// Every dashboard of this database, by name.
    pub(super) fn all(&self) -> &[Dashboard] {
        &self.list
    }

    /// The dashboards question `id` is on.
    pub(super) fn with_question(&self, id: i64) -> impl Iterator<Item = &Dashboard> {
        self.list.iter().filter(move |dashboard| {
            let mut shown = dashboard.board.tiles.iter().filter_map(|tile| tile.shown());
            shown.any(|shown| shown.question == id)
        })
    }

    /// Another window kept a dashboard, or deleted one.
    pub(super) fn read_again(&self, cx: &Context<Self>) {
        self.ask_store(
            |_, _| Ok(()),
            |view, _, cx| {
                view.redraw(cx);
                view.read_new(cx);
            },
            cx,
        );
    }

    /// [`Self::ask_store`] with a job that changes something, which the
    /// other windows are told of.
    fn keep<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut sequelizer_store::Store, Scope<'_>) -> sequelizer_store::Result<T>
        + Send
        + 'static,
        then: impl FnOnce(&mut Self, Result<T, SharedString>, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) {
        self.ask_store(
            job,
            |view, done, cx| {
                if done.is_ok() {
                    cx.emit(DashboardsEvent::Kept);
                }
                then(view, done, cx);
            },
            cx,
        );
    }

    /// Runs `job` on the store with this database's dashboards in scope,
    /// then reads them and what their questions ask again, and hands on
    /// what the job gave.
    fn ask_store<T: Send + 'static>(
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
        // Those being put on aren't on a kept one yet.
        let also: Vec<i64> = self
            .open
            .as_ref()
            .map_or_default(|open| open.board.questions());
        let asked = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            let done = job(store, scope).map_err(|error| SharedString::from(error.to_string()));
            let list = store.dashboards(scope);
            let read = list.and_then(|list| {
                let mut ids: Vec<i64> = list.iter().flat_map(|d| d.board.questions()).collect();
                ids.extend(also);
                ids.sort_unstable();
                ids.dedup();
                let asks = ids
                    .into_iter()
                    .filter_map(|id| Some((id, store.question_asks(id).transpose()?)))
                    .map(|(id, asks)| Ok((id, asks?)))
                    .collect::<sequelizer_store::Result<Vec<_>>>()?;
                Ok((list, asks))
            });
            (done, read.ok().map(|read| (Instant::now(), read)))
        });
        cx.spawn(async move |view, cx| {
            let answer = asked.await;
            view.update(cx, |view, cx| {
                view.loaded = true;
                view.unavailable = answer.is_none();
                let (done, read) = answer.unwrap_or_else(|| {
                    let reason = "Sequelizer couldn\u{2019}t open its own file on this Mac.";
                    (Err(reason.into()), None)
                });
                if let Some((at, (list, asks))) = read
                    && view.newest.takes(at)
                {
                    view.asks = asks;
                    view.listed(list);
                    cx.emit(DashboardsEvent::Listed);
                }
                then(view, done, cx);
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        })
        .detach();
    }

    /// The list as just read; the dashboards open keep up with it, but for
    /// one being changed.
    fn listed(&mut self, list: Vec<Dashboard>) {
        self.list = list;
        let current = |open: &mut Open| {
            if open.edit.is_some() || open.saving > 0 {
                return true;
            }
            let kept = self.list.iter().find(|d| Some(d.id) == open.id);
            if let Some(kept) = kept.filter(|kept| kept.board != open.board) {
                // The page's own copy, drawn while the list is read again.
                open.board = kept.board.clone();
            }
            kept.is_some()
        };
        self.open = self
            .open
            .take()
            .and_then(|mut open| current(&mut open).then_some(open));
        self.seen.retain_mut(current);
    }

    /// Something couldn't be kept: said on the page.
    fn trouble(&mut self, reason: SharedString) {
        if let Some(open) = &mut self.open {
            open.trouble = Some(reason);
        }
    }

    /// Asks before deleting dashboard `id`.
    fn ask_forget(&self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dashboard) = self.list.iter().find(|d| d.id == id) else {
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete \u{201c}{}\u{201d}?", dashboard.board.name),
            Some("The dashboard is deleted from this Mac. Its questions stay."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |view, cx| {
            if answer.await == Ok(0) {
                view.update(cx, |view, cx| {
                    view.keep(
                        move |store, _| store.forget_dashboard(id),
                        |view, done, _| {
                            if let Err(reason) = done {
                                view.trouble(reason);
                            }
                        },
                        cx,
                    );
                })
                // The window closed meanwhile.
                .ok();
            }
        })
        .detach();
    }

    /// Puts question `question` on dashboard `id`: where it first fits, or
    /// in the place of a tile there, or beside it.
    pub(super) fn put_on(
        &mut self,
        id: i64,
        question: i64,
        by: Option<(u32, Onto)>,
        cx: &mut Context<Self>,
    ) {
        // One being changed takes it as one more change: Done keeps it.
        if self.editing() && self.shown() == Some(id) {
            let Some(open) = &self.open else { return };
            // The one before is Undo's.
            let next = self.with_by(open.board.clone(), open.tab(), question, by, cx);
            self.change(|_| next, None, cx);
            self.questions_listed(cx);
            return;
        }
        if let Some(open) = self.open.as_ref().filter(|open| open.id == Some(id)) {
            // The page's own, which may be newer than the list's.
            let next = self.with_by(open.board.clone(), open.tab(), question, by, cx);
            self.save_shown(next, false, cx);
            return;
        }
        let Some(kept) = self.list.iter().find(|d| d.id == id) else {
            return;
        };
        // On the page a person sees next, where it was opened here.
        let tab = self
            .seen
            .iter()
            .find(|o| o.id == Some(id))
            .map_or(0, |o| o.page);
        // The store's own copy.
        let board = self.with_by(kept.board.clone(), tab, question, by, cx);
        self.keep(
            move |store, _| store.save_dashboard(id, &board),
            |view, done, _| {
                if let Err(reason) = done {
                    view.trouble(reason);
                }
            },
            cx,
        );
    }

    // ---- Moving between pages ----

    /// Shows dashboard `id`: read as it opens, unless it was read already
    /// in this window.
    pub(super) fn show(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.shown() == Some(id) {
            self.read_new(cx);
            return;
        }
        if self.must_finish(cx) {
            return;
        }
        let Some(kept) = self.list.iter().find(|d| d.id == id) else {
            return;
        };
        opened(KeptAs::Dashboard(id), cx);
        let seen = self.seen.iter().position(|open| open.id == Some(id));
        let next = match seen {
            Some(at) => self.seen.remove(at),
            // The page's own copy: the list is read again under it.
            None => Open::new(Some(id), kept.board.clone()),
        };
        if let Some(left) = self.open.replace(next) {
            self.seen.push(left);
            let more = self.seen.len().saturating_sub(SEEN);
            self.seen.drain(..more);
        }
        self.scroll.set_offset(Point::default());
        self.redraw(cx);
        self.read(cx);
        cx.notify();
    }

    /// The kept dashboard on its page.
    pub(super) fn shown(&self) -> Option<i64> {
        self.open.as_ref()?.id
    }

    /// Whether another dashboard waits for the one being changed, which
    /// then says so.
    fn must_finish(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editing() {
            self.trouble(
                "Finish this dashboard first: Done keeps it, Discard doesn\u{2019}t.".into(),
            );
            cx.notify();
        }
        self.editing()
    }

    /// The dashboard being changed that isn't kept, in a line.
    pub(super) fn unfinished(&self) -> Option<String> {
        let open = self.open.as_ref()?;
        let edit = open.edit.as_ref()?;
        (open.id.is_none() || edit.differs(&open.board)).then(|| {
            let name = &open.board.name;
            format!("The changes to the dashboard \u{201c}{name}\u{201d} aren\u{2019}t kept.")
        })
    }

    /// One is being changed: leaving it takes Done or Discard.
    pub(super) fn editing(&self) -> bool {
        self.open.as_ref().is_some_and(|open| open.edit.is_some())
    }

    // ---- Answering ----

    fn asks_of(&self, question: i64) -> Option<&Asks> {
        let found = self.asks.iter().find(|(id, _)| *id == question);
        found.map(|(_, asks)| asks)
    }

    fn question<'a>(&self, id: i64, cx: &'a App) -> Option<&'a Question> {
        self.questions.read(cx).all().iter().find(|q| q.id == id)
    }

    /// How tile `tile` is drawn just now: as it was changed, or as it is.
    fn look_now(&self, open: &Open, tile: u32, shown: &Shown, cx: &App) -> Look {
        open.changed(tile).map_or_else(
            || self.look_of(shown, cx),
            |change| change.sheet.look.clone(), // the drawing keeps its own
        )
    }

    /// Tile `tile` of the dashboard open, as it is asked just now.
    fn sheet_on(&self, open: &Open, tile: u32, cx: &App) -> Option<Sheet> {
        let shown = open.board.tile(tile)?.shown()?;
        let asked = (&open.board, &open.values, open.by);
        self.sheet_of(asked, shown, open.changed(tile), cx)
    }

    /// How a tile is drawn: its own way, or its question's.
    fn look_of(&self, shown: &Shown, cx: &App) -> Look {
        let own = shown.look.as_ref();
        let look = own.or_else(|| Some(&self.question(shown.question, cx)?.look));
        look.cloned().unwrap_or_default() // the drawing keeps its own
    }

    /// The question of a tile with every filter's value in its place.
    fn sheet_of(
        &self,
        (board, values, by): (&Board, &Values, Option<Step>),
        shown: &Shown,
        changed: Option<&TileChange>,
        cx: &App,
    ) -> Option<Sheet> {
        // The sheet's own copy: the values are the tile's.
        let mut sheet = match changed {
            Some(change) => change.sheet.clone(),
            None => Sheet::new(
                self.asks_of(shown.question)?.clone(),
                self.look_of(shown, cx),
            ),
        };
        for (blank, own) in &shown.values {
            let Some(known) = sheet.blank(blank) else {
                continue; // the question lost that filter
            };
            let value = match own.as_slice() {
                [] => Value::Any,
                [one] if known.accepts != Accepts::List => Value::One(one.clone()),
                many => Value::Many(many.to_vec()),
            };
            sheet.set_value(blank, value);
        }
        let mut closer = None;
        for filter in &board.filters {
            let value = values.of(filter);
            // Left empty, each tile keeps to its own.
            if value == Value::Any {
                continue;
            }
            let heard = heard(filter, shown, &sheet.asks, &self.source);
            if by.is_none() && filter.accepts == Accepts::Date && heard.is_some() {
                closer = Some(value.clone()); // the sheet takes the other
            }
            let (name, accepts) = match heard {
                Some(Heard::Blank(blank)) => (blank.name.clone(), blank.accepts),
                Some(Heard::Column(reach)) => {
                    let dialect = self.source.dialect;
                    // One that can't be added isn't heard: the tile says so.
                    sheet.held_to(dialect, reach, filter, value, today());
                    continue;
                }
                None => continue,
            };
            let value = match (value, accepts) {
                (Value::One(one), Accepts::List) => Value::Many(vec![one]),
                (Value::Many(many), Accepts::Text | Accepts::Number) => {
                    many.into_iter().next().map_or(Value::Any, Value::One)
                }
                (value, _) => value,
            };
            sheet.set_value(&name, value);
        }
        if let Some(held) = closer {
            sheet.look_closer(self.source.dialect, &held, today());
        }
        if by.is_some() {
            sheet.by = by;
            // One that isn't over time is as it is.
            if sheet.narrowed(self.source.dialect).is_err() {
                sheet.by = None;
            }
        }
        Some(sheet)
    }

    /// What a tile asks just now.
    fn asked_by(&self, open: &Open, tile: u32, cx: &App) -> Option<Result<Asked, Missing>> {
        let sheet = self.sheet_on(open, tile, cx)?;
        let source = &self.source;
        let path: Vec<&str> = source.search_path.iter().map(|s| &**s).collect();
        Some(sheet.sql(source.dialect, today()).map(|sql| {
            let before = sheet
                .look
                .before
                .then(|| sheet.before(source.dialect, &source.catalog, &path, today()))
                .flatten();
            (sql, before)
        }))
    }

    /// The questions on every dashboard: which, the tile, and its name.
    pub(super) fn tiles<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (&'a Dashboard, u32, String)> {
        self.list.iter().flat_map(move |dashboard| {
            let tiles = dashboard.board.tiles.iter();
            tiles
                .filter_map(move |tile| Some((dashboard, tile.id, self.name_of(tile.shown()?, cx))))
        })
    }

    /// Tile `tile` of dashboard `id` for a conversation: as it is on the
    /// page, if it is open, else as it starts.
    pub(super) fn about(&self, id: i64, tile: u32, cx: &App) -> Option<About> {
        let kept = self.list.iter().find(|d| d.id == id);
        let starts = Values::default();
        let open = self.open.as_ref().filter(|open| open.id == Some(id));
        let (board, values, by) = match open {
            Some(open) => (&open.board, &open.values, open.by),
            None => (&kept?.board, &starts, None),
        };
        let shown = board.tile(tile)?.shown()?;
        let changed = open.and_then(|open| open.changed(tile));
        let sheet = self.sheet_of((board, values, by), shown, changed, cx)?;
        let since = sheet
            .asks
            .blanks
            .iter()
            .filter(|blank| blank.accepts == Accepts::Date)
            .find_map(|blank| {
                let value = sheet.value(blank);
                let said = value_said(blank, &value, today());
                (!value.all().is_empty()).then(|| format!("{} {said}", blank.called.to_lowercase()))
            });
        // A filter that still needs a value leaves its name in the SQL.
        let sql = sheet
            .sql(self.source.dialect, today())
            .unwrap_or_else(|_| sheet.asks.sql.to_string());
        let origin = Origin::Tile(OnBoard {
            board: id,
            tile,
            on: board.name.to_string().into(),
            since: since.map(Into::into),
        });
        About::new(self.name_of(shown, cx), origin, &sql)
    }

    /// Reads what was put on the open dashboard from elsewhere; what was
    /// answered stays as it was read.
    pub(super) fn read_new(&mut self, cx: &mut Context<Self>) {
        self.redraw(cx);
        self.read(cx);
    }

    /// Refresh: every tile is read again.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            for answer in &mut open.answers {
                answer.asked = None;
            }
        }
        self.read(cx);
    }

    /// Reads the tiles of the page shown whose answers aren't to what they
    /// ask now, one after another; what is shown stays until each comes. Tiles asking
    /// the same are read once.
    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let mut wanted: Vec<(Asked, Vec<u32>)> = Vec::new();
        let mut unasked = Vec::new();
        let mut tiles: Vec<&Tile> = open.board.on(open.tab()).collect();
        // Those looked at first come first.
        tiles.sort_by_key(|tile| (tile.spot.y, tile.spot.x));
        for tile in tiles {
            let Some(asked) = self.asked_by(open, tile.id, cx) else {
                continue;
            };
            match asked {
                Ok(asked) => {
                    if open
                        .answer(tile.id)
                        .is_some_and(|a| a.asked.as_ref() == Some(&asked))
                    {
                        continue;
                    }
                    match wanted.iter_mut().find(|(same, _)| *same == asked) {
                        Some((_, tiles)) => tiles.push(tile.id),
                        None => wanted.push((asked, vec![tile.id])),
                    }
                }
                Err(Missing::Nothing) => unasked.push((tile.id, Answer::Nothing)),
                Err(Missing::Value(called)) => unasked.push((tile.id, Answer::Needs(called))),
                Err(Missing::Wrong(why)) => unasked.push((tile.id, Answer::Failed(why))),
            }
        }
        let reader = self.reader.downgrade();
        let Some(open) = &mut self.open else {
            return;
        };
        for (tile, answer) in unasked {
            open.answered(tile, None, answer);
        }
        // The last filter picked is the one that counts: what is being read
        // now was asked for before it.
        let superseded = open.reading.take().is_some();
        if superseded {
            self.reader.update(cx, |reader, cx| reader.stop(cx));
        }
        if wanted.is_empty() {
            open.awaited.clear();
            cx.notify();
            return;
        }
        let id = open.id;
        let (connection, source) = (self.connection, self.source.clone());
        open.awaited = wanted
            .iter()
            .flat_map(|(_, tiles)| tiles)
            .copied()
            .collect();
        open.reading = Some(cx.spawn(async move |view, cx| {
            for (asked, tiles) in wanted {
                let read = match answer_of(&reader, &asked.0, asked.1.as_deref(), MOST, cx).await {
                    Ok(read) => Ok(read),
                    Err(reason) => {
                        // Each look is the store's own; the catalog is shared.
                        let at = (connection, source.clone());
                        let absent = absent::look(at.0, at.1, &asked.0, &reason, cx).await;
                        Err(absent.map_or(reason, |absent| absent.said()))
                    }
                };
                let on = view.update(cx, |view, cx| {
                    view.tiles_read(id, &asked, &tiles, read, cx);
                });
                if on.is_err() {
                    // The window closed meanwhile.
                    return;
                }
            }
            view.update(cx, |view, cx| {
                if let Some(open) = view.opened(id) {
                    open.reading = None;
                }
                cx.notify();
            })
            // The window closed meanwhile.
            .ok();
        }));
        cx.notify();
    }

    /// The dashboard `id`, on the page or left behind while it was read.
    fn opened(&mut self, id: Option<i64>) -> Option<&mut Open> {
        let mut all = self.open.iter_mut().chain(&mut self.seen);
        all.find(|open| open.id == id)
    }

    fn tiles_read(
        &mut self,
        id: Option<i64>,
        asked: &Asked,
        tiles: &[u32],
        read: Result<Answered, SharedString>,
        cx: &mut Context<Self>,
    ) {
        let read = read.map(|read| (Rc::new(read.listed), (read.more, read.took), read.before));
        // Each tile draws the same rows its own way.
        let looks: Vec<(u32, i64, Look)> = {
            let Some(open) = self.opened(id) else {
                return;
            };
            let shown: Vec<(u32, Shown)> = tiles
                .iter()
                .filter_map(|tile| Some((*tile, open.board.tile(*tile)?.shown()?.clone())))
                .collect();
            shown
                .into_iter()
                .map(|(tile, shown)| {
                    let look = self.opened_as(id, tile, &shown, cx);
                    (tile, shown.question, look)
                })
                .collect()
        };
        for (tile, question, look) in looks {
            let answer = match &read {
                Ok((listed, how, before)) => {
                    let look = self.suited(id, tile, look, listed);
                    cx.global::<Local>().send(move |store| {
                        // Only the list's "Ran" goes without it.
                        store.note_question_ran(question).ok();
                    });
                    // The drawing's own copy of the period before.
                    Answer::Read(Box::new(Read::of(
                        Rc::clone(listed),
                        *how,
                        before.clone(),
                        look,
                    )))
                }
                Err(reason) => Answer::Failed(reason.clone()), // a cheap shared string
            };
            let closer = self.closer_of(id, tile, cx);
            if let Some(open) = self.opened(id) {
                open.awaited.retain(|awaited| *awaited != tile);
                // The answer's own copy: it is what it was read for.
                open.answered(tile, Some(asked.clone()), answer);
                if let Some(answer) = open.answers.iter_mut().find(|a| a.tile == tile) {
                    answer.closer = closer;
                }
            }
        }
        cx.notify();
    }

    /// The stretch of time a tile is gathered by for as long as the page's
    /// day filter is short.
    fn closer_of(&self, id: Option<i64>, tile: u32, cx: &App) -> Option<Step> {
        let mut all = self.open.iter().chain(&self.seen);
        let open = all.find(|open| open.id == id && open.by.is_none())?;
        let shown = open.board.tile(tile)?.shown()?;
        let asked = (&open.board, &open.values, None);
        self.sheet_of(asked, shown, open.changed(tile), cx)?.by
    }

    /// Every filter goes back to where the dashboard starts.
    fn reset(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.values = Values::default();
            open.by = None;
        }
        self.read(cx);
        cx.notify();
    }

    /// Reads tile `tile` again, which couldn't be read.
    fn read_tile(&mut self, tile: u32, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open {
            open.answers.retain(|answer| answer.tile != tile);
        }
        self.read(cx);
    }

    /// Draws again what is drawn another way than its tile says now.
    fn redraw(&mut self, cx: &App) {
        let Some(open) = &self.open else {
            return;
        };
        let looks: Vec<(u32, Look)> = open
            .board
            .tiles
            .iter()
            .filter_map(|tile| Some((tile.id, self.look_now(open, tile.id, tile.shown()?, cx))))
            .collect();
        let Some(open) = &mut self.open else {
            return;
        };
        for (tile, look) in looks {
            let answer = open.answers.iter_mut().find(|answer| answer.tile == tile);
            if let Some(Answer::Read(read)) = answer.map(|answer| &mut answer.answer)
                && read.look != look
            {
                let before = read.before.take();
                **read = Read::of(
                    Rc::clone(&read.listed),
                    (read.more, read.took),
                    before,
                    look,
                );
            }
        }
    }
}

impl Read {
    /// `more` with how long it took.
    fn of(
        listed: Rc<Listed>,
        (more, took): (bool, Duration),
        before: Option<Vec<Option<f64>>>,
        look: Look,
    ) -> Self {
        // Drawn again when the look changes.
        let behind = before.clone().filter(|_| look.before);
        let drawn = Drawn::of(&listed, &look, behind);
        Self {
            listed,
            more,
            took,
            before,
            look,
            drawn,
        }
    }
}

impl Open {
    /// Whether a filter holds something else than it starts at.
    fn is_filtered(&self) -> bool {
        let starts = Values::default();
        let mut filters = self.board.filters.iter();
        self.by.is_some() || filters.any(|f| self.values.of(f) != starts.of(f))
    }

    fn new(id: Option<i64>, board: Board) -> Self {
        Self {
            id,
            board,
            page: 0,
            values: Values::default(),
            by: None,
            every: None,
            edit: None,
            adding: None,
            landed: None,
            saving: 0,
            answers: Vec::new(),
            changed: Vec::new(),
            reading: None,
            awaited: Vec::new(),
            pop: None,
            trouble: None,
        }
    }

    /// The page of it that is shown.
    fn tab(&self) -> u32 {
        self.board.page(self.page)
    }

    /// When the page shown was read: its oldest answer's time.
    fn read_at(&self) -> Option<Instant> {
        self.board
            .on(self.tab())
            .filter_map(|tile| self.answer(tile.id))
            .filter(|tile| !tile.is_offline() && !matches!(tile.answer, Answer::Nothing))
            .map(|tile| tile.at)
            .min()
    }

    /// The filter whose reach is being changed.
    fn filter_shown(&self) -> Option<&sequelizer_engine::question::Blank> {
        match &self.edit.as_ref()?.side {
            side::Side::Filters(form) => self.board.filters.get(form.at),
            _ => None,
        }
    }

    fn answer(&self, tile: u32) -> Option<&TileAnswer> {
        self.answers.iter().find(|answer| answer.tile == tile)
    }

    fn answered(&mut self, tile: u32, asked: Option<Asked>, answer: Answer) {
        let new = TileAnswer {
            tile,
            asked,
            at: Instant::now(),
            answer,
            closer: None,
        };
        match self.answers.iter_mut().find(|known| known.tile == tile) {
            Some(known) => *known = new,
            None => self.answers.push(new),
        }
    }
}

impl Render for Dashboards {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dev_step(window, cx);
        self.let_go(cx);
        self.drawn = Some(Instant::now());
        self.settle_full(window, cx);
        let palette = theme::palette(cx);
        let page = match &self.open {
            Some(open) => self.dashboard_page(open, window, palette, cx),
            None => self.no_page(palette, cx),
        };
        let beside = (self.list_open && !self.is_full())
            .then(|| self.beside(window, palette, cx))
            .flatten();
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|view, _: &Close, window, cx| view.close(window, cx)))
            .relative()
            .size_full()
            .flex()
            .body()
            .children(beside.map(|list| {
                div()
                    .w(px(LIST))
                    .flex_none()
                    .h_full()
                    .bg(rgb(palette.tree))
                    .border_r_1()
                    .border_color(rgb(palette.line))
                    .child(list)
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(rgb(palette.page))
                    .text_color(rgb(palette.work_text))
                    .pt(px(self.room))
                    .child(page),
            )
    }
}
