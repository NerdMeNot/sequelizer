//! A statement's result: rows in a grid read a page at a time, or what a
//! statement without rows did, or why it failed.
//!
//! Only the rows and columns on screen are drawn, and only the pages near
//! them are held (see [`cache`]); a million-row result costs what a screen
//! of it costs, plus a bounded cache.

mod cache;
mod editing;
mod element;
mod menu;
mod selection;
mod told;

pub use editing::{Editable, Unchangeable};
pub use menu::{CopyAs, Narrowing};
pub use told::Told;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, ClipboardItem, Context, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollEvent,
    SharedString, Styled, Task, Window, div, point, prelude::*, px, rgb,
};
use sequelizer_engine::edit::Edits;
use sequelizer_engine::result::{Cell, Outcome, ResultColumn};

use crate::assets::Icon;
use crate::db::{Connection, Error, Order, PageAt, TableSource};
use crate::io::Io;
use crate::theme::size::{ICON, RADIUS, S1, S2, S3, S4, TIGHT};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, icon, keys_chip, popover_shadow};
use crate::units;
use cache::{PAGE_ROWS, Pages};
use element::{GridElement, Layout};
use selection::{At, Selection};

gpui::actions!(
    results,
    [
        Copy,
        CopyWithNames,
        SelectAll,
        SelectRows,
        Unselect,
        Up,
        Down,
        Left,
        Right,
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        First,
        Last,
        Peek,
        Beside,
        Find,
        Edit,
        SetNull,
        DeleteRows,
        Review,
    ]
);

const CONTEXT: &str = "ResultGrid";

/// The result's keys: spreadsheet conventions on macOS.
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-shift-c", CopyWithNames, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("shift-space", SelectRows, c),
        KeyBinding::new("escape", Unselect, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("cmd-up", First, c),
        KeyBinding::new("cmd-down", Last, c),
        KeyBinding::new("space", Peek, c),
        KeyBinding::new("alt-space", Beside, c),
        KeyBinding::new("cmd-f", Find, c),
        KeyBinding::new("enter", Edit, c),
        KeyBinding::new("backspace", SetNull, c),
        KeyBinding::new("delete", SetNull, c),
        KeyBinding::new("cmd-backspace", DeleteRows, c),
        KeyBinding::new("cmd-s", Review, c),
    ]);
}

/// What the result area shows.
enum State {
    Empty,
    Running {
        started: Instant,
        _task: Task<()>,
        /// Redraws the elapsed time while the statement runs.
        _tick: Task<()>,
    },
    Rows(Box<Rows>),
    Done {
        rows: Option<u64>,
        took: Duration,
    },
    Failed {
        failure: Box<Failure>,
        took: Duration,
    },
}

/// The server's error, with what it knows and where it is in the editor.
struct Failure {
    message: Box<str>,
    code: Option<Box<str>>,
    hint: Option<Box<str>>,
    at: Option<Placed>,
    /// The table it likely meant.
    meant: Option<Renamed>,
    /// Set when the login may not do it, rather than it being wrong.
    refused: Option<Refused>,
}

/// A wrong name in the editor, and the right one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renamed {
    pub range: Range<usize>,
    /// What the range held as it was run.
    pub wrong: Box<str>,
    pub right: Box<str>,
}

/// Who was refused, and who could do it.
struct Refused {
    login: Box<str>,
    /// Whose the table is, once looked up.
    owner: Option<Box<str>>,
}

impl Failure {
    /// What `error` says; `login` is who ran the statement, `None` for a
    /// table's own rows: its page says itself what may not be read.
    fn new(error: &Error, at: Option<Placed>, login: Option<&str>) -> Self {
        Self {
            message: error.to_string().into(),
            code: error.code(),
            hint: error.hint().map(Into::into),
            at,
            meant: None,
            // Kept with the failure, which outlives the connection.
            refused: login.filter(|_| error.not_allowed()).map(|login| Refused {
                login: login.into(),
                owner: None,
            }),
        }
    }
}

/// Where the editor's statement starts: line and column, counted from 1.
pub type Start = (usize, usize);

/// A point in a statement: its byte offset within it, and its line and
/// column in the editor, counted from 1 with the column in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub offset: usize,
    pub line: usize,
    pub column: usize,
}

/// A reply from either source, as one type.
type Reply<T> = std::pin::Pin<Box<dyn Future<Output = Result<T, Error>> + Send>>;

fn futures_box<T>(reply: impl Future<Output = Result<T, Error>> + Send + 'static) -> Reply<T> {
    Box::pin(reply)
}

/// Places an error `offset` bytes into `sql` in the editor whose statement
/// starts at `start`.
fn place(sql: &str, offset: usize, start: Start) -> Option<Placed> {
    let before = sql.get(..offset)?;
    let (line, column) = match before.rfind('\n') {
        Some(newline) => (
            start.0 + before.matches('\n').count(),
            before.get(newline + 1..)?.chars().count() + 1,
        ),
        None => (start.0, start.1 + before.chars().count()),
    };
    Some(Placed {
        offset,
        line,
        column,
    })
}

/// What the results panel's header says about the result.
pub struct Summary {
    pub text: String,
    pub failed: bool,
    /// Rows are still being read and nobody has counted them: offer to.
    pub countable: bool,
    pub counting: bool,
}

/// Where a result's further pages come from.
enum Source {
    /// The connection's one server cursor: a statement's result.
    Cursor,
    /// A table read by its key: nothing is held on the server between
    /// pages, so it is never released and never idles out.
    Keyset(Keyset),
}

/// A table read by key, and where each page read so far ends.
struct Keyset {
    table: Arc<TableSource>,
    /// Each key column's place among the result's columns.
    key_at: Box<[usize]>,
    /// The catalog's estimate of the table's rows, so the row numbers'
    /// gutter is as wide as it will need to be from the start.
    estimate: u64,
    /// The last row's key of each page read, by page index. Kept when a
    /// page is evicted (a few values a page), so going back costs one page.
    ends: BTreeMap<u64, Box<[Box<str>]>>,
}

/// `table` with the columns its first rows have, for the pages after them:
/// one added to it meanwhile doesn't move the others, and no page needs to
/// look up what they are.
fn read_as(table: &Arc<TableSource>, columns: &[ResultColumn]) -> Arc<TableSource> {
    if table.columns.is_some() {
        return Arc::clone(table);
    }
    // The grid's own columns go on to be drawn.
    let own = columns.len().saturating_sub(table.members.len());
    let own = columns.iter().take(own);
    let columns = own.map(|column| column.name.clone()).collect();
    Arc::new(TableSource {
        columns: Some(columns),
        ..TableSource::clone(table)
    })
}

impl Keyset {
    /// Where page `index` starts: after the nearest page before it whose
    /// end is known, skipping the rows between; from the start otherwise.
    fn at(&self, index: u64, columns: usize) -> PageAt {
        let (start, count) = Pages::request(index);
        // Another order than the key's isn't gone on with from a key.
        let known = self.ends.range(..index).next_back();
        let (after, skip) = match known.filter(|_| self.table.order.is_none()) {
            Some((known, key)) => (
                // The request's own copy: it travels to the connection.
                Some(key.clone()),
                (index - known - 1) * u64::from(PAGE_ROWS),
            ),
            None => (None, start),
        };
        PageAt {
            after,
            skip,
            start,
            count,
            columns,
        }
    }

    /// Notes where page `index` ends, when its last key can be sent back.
    fn ended(&mut self, index: u64, page: &sequelizer_engine::result::Page) {
        if let Some(key) = sequelizer_engine::rows::last_key(page, &self.key_at) {
            self.ends.insert(index, key);
        }
    }
}

/// Why the rows from before are still the ones shown.
fn not_read_again(error: &Error) -> String {
    if error.cancelled() {
        "Cancelled: the rows from before are shown".to_owned()
    } else {
        format!("Not sorted: {error}")
    }
}

/// Where the person was in rows about to be read again with a column more,
/// or one less.
pub struct Place {
    head: Option<At>,
    scroll: Point<Pixels>,
    /// The new column, brought into view.
    column: Option<Box<str>>,
    /// Scrolled to; the row is picked once it is held.
    there: bool,
}

/// An open result being browsed.
struct Rows {
    /// Every row came back with the first page.
    complete: bool,
    source: Source,
    /// Where further pages come from; gone once the window has moved to
    /// another database, so the old connection can close.
    connection: Option<Connection>,
    columns: Box<[ResultColumn]>,
    pages: Pages,
    took: Duration,
    /// The fetch in flight, if any: one at a time keeps the queue short.
    fetching: Option<Task<()>>,
    /// Rows drawn last frame, which decides what to fetch.
    visible: Range<u64>,
    scroll: Point<Pixels>,
    /// Set by the element once it knows the viewport and font.
    metrics: Option<element::Metrics>,
    fetches: u32,
    bench: Option<Bench>,
    /// When the person last scrolled or a page arrived.
    active: Instant,
    /// When the rows in view last changed.
    moved: Instant,
    /// A far jump waiting for scrolling to settle before it fetches.
    settling: Option<Task<()>>,
    /// Ends the cursor's transaction after [`IDLE`] without activity.
    idle: Task<()>,
    /// Why the server's cursor is gone, once it is: the pages held stay.
    released: Option<Released>,
    counting: Option<Task<()>>,
    selection: Option<Selection>,
    /// Where the body and its columns were drawn last frame, for the mouse.
    layout: Option<Layout>,
    /// A drag from a cell is extending the selection.
    dragging: bool,
    /// A scroll bar's thumb is being dragged: which way, and where in the
    /// thumb it was taken.
    thumb_drag: Option<(element::Axis, Pixels)>,
    /// What the last copy did, shown in the header until the selection
    /// changes.
    note: Option<Box<str>>,
    /// Each column's width in characters, from the first rows read.
    rooms: Box<[usize]>,
    /// The table is being read again (its filters changed): these rows
    /// stay, dimmed, until the new ones come.
    reloading: Option<Reload>,
}

/// A read of the same table in flight, over the rows read before.
struct Reload {
    started: Instant,
    _task: Task<()>,
    /// Redraws the elapsed time.
    _tick: Task<()>,
}

impl Rows {
    fn new(
        source: Source,
        connection: Option<Connection>,
        columns: Box<[ResultColumn]>,
        pages: Pages,
        took: Duration,
        idle: Task<()>,
    ) -> Self {
        Self {
            complete: pages.len().is_some(),
            rooms: element::widths(&source, &columns, &pages),
            source,
            connection,
            columns,
            pages,
            took,
            fetching: None,
            visible: 0..0,
            scroll: Point::default(),
            metrics: None,
            fetches: 0,
            bench: std::env::var_os("SEQUELIZER_BENCH_GRID").map(|_| Bench::default()),
            active: Instant::now(),
            moved: Instant::now(),
            settling: None,
            idle,
            released: None,
            counting: None,
            selection: None,
            layout: None,
            dragging: false,
            thumb_drag: None,
            note: None,
            reloading: None,
        }
    }

    fn new_open(
        source: Source,
        connection: Connection,
        columns: Box<[ResultColumn]>,
        pages: Pages,
        took: Duration,
        idle: Task<()>,
    ) -> Self {
        Self::new(source, Some(connection), columns, pages, took, idle)
    }

    /// The rows the scroll covers: every row, once the count is known.
    /// Until then, for a table read by key, its catalog estimate, as any
    /// page can be read from the nearest known key (so the scroll bar
    /// says how long the table is, and its thumb can be dragged there);
    /// for a statement's result, what is held and a page more.
    fn span(&self) -> u64 {
        let extent = self.pages.extent();
        match (&self.source, self.pages.len()) {
            (Source::Keyset(keyset), None) => extent
                .max(keyset.estimate)
                .min(self.pages.past().unwrap_or(u64::MAX))
                .max(self.pages.furthest()),
            _ => extent,
        }
    }

    /// Rows are numbered down the left: the most rows it expects to
    /// number, so the gutter is as wide as it will need to be.
    const fn numbered(&self) -> u64 {
        /// A result still being read: room for this many.
        const UNREAD: u64 = 99_999;
        match &self.source {
            Source::Keyset(keyset) => keyset.estimate,
            Source::Cursor if self.complete => 0,
            Source::Cursor => UNREAD,
        }
    }
}

/// Why a result can no longer read further rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released {
    /// Nobody browsed it for [`IDLE`].
    Idle,
    /// Another statement ran on the same connection, which holds one
    /// cursor at a time.
    AnotherRan,
    /// The next statement of the same run started: the connection holds
    /// one cursor at a time.
    NextStatement,
    /// The window moved to another database: the result's connection is
    /// closed.
    Switched,
    /// The connection dropped: what was read is kept, the rest is gone.
    Lost,
    /// Further rows couldn't be read; the header says why.
    Unread,
}

/// How long the rows in view must stay put before a page far from any
/// held is fetched. Dragging the scroll thumb across a million rows passes
/// thousands of pages; fetching each on the way would cost a round trip
/// (and, on a server cursor, a move through the rows) for nothing.
const SETTLE: Duration = Duration::from_millis(120);

/// How often the running time is redrawn: tenths of a second show.
const TICK: Duration = Duration::from_millis(100);

/// How long an open result may sit unbrowsed before its transaction ends.
/// An open cursor holds a snapshot and `ACCESS SHARE` locks, which would
/// block a colleague's `ALTER TABLE`; a forgotten tab must not do that.
const IDLE: Duration = Duration::from_secs(60);

/// `SEQUELIZER_BENCH_GRID=1`: scroll through the result by itself, time
/// every frame's layout, print the numbers and quit. For the resource
/// baselines, never in normal use.
#[derive(Debug, Default)]
pub struct Bench {
    frame: u32,
    frames: Vec<Duration>,
    jumps: u64,
    /// How long each page fetch took.
    fetch_times: Vec<Duration>,
    /// When the bench asked for the count, and how long it took.
    counted: Option<Instant>,
    count_took: Option<Duration>,
}

/// How many frames the bench draws.
const BENCH_FRAMES: u32 = 900;

/// What the result area tells its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultEvent {
    /// A statement finished: how long it took, the rows it returned or
    /// changed when known, and the server's error with where in the
    /// statement it was found. `paged` when rows came back and are read
    /// a page at a time, so `took` is the first page's.
    Finished {
        took: Duration,
        rows: Option<u64>,
        paged: bool,
        error: Option<(Box<str>, Option<usize>)>,
    },
    /// What [`ResultGrid::summary`] says changed: a page arrived, the rows
    /// were counted, or the cursor was released.
    Changed,
    /// Space on a cell, or a click on a link: show the cell's value whole
    /// (or what it points to) beside it, at `anchor` in the window.
    Peek {
        row: u64,
        column: usize,
        anchor: Point<Pixels>,
    },
    /// Another cell is picked.
    Picked,
    /// ⌥Space: show the picked cell's value beside the rows, or put it
    /// away.
    Beside,
    /// ⌘F: find something in the picked cell's value.
    Find,
    /// The pending edits changed.
    Edited,
    /// A cell or row can't be changed as asked: say why, at `anchor`.
    CannotEdit {
        column: usize,
        why: Unchangeable,
        anchor: Point<Pixels>,
    },
    /// ⌘S: review the pending edits and commit them.
    Review,
    /// A table's column is pressed: its rows in this order.
    Order(Option<Order>),
    /// "Filter by this": the picked cell's value, or this column.
    Narrow(Narrowing),
    /// Reading the table again came to nothing, and the rows from before
    /// are still shown: in the order they were.
    Kept,
    /// Change what this column of a table means.
    Meaning(sequelizer_context::Name, Box<str>),
    /// "Explain this error": ask the assistant about the error shown.
    ExplainError,
    /// "Use another connection": one whose login may do it.
    OtherConnection,
    /// "Fix it": change the statement in place, told this error.
    FixError(Box<str>),
    /// Put this name in place of the one there in the editor.
    UseName(Renamed),
}

impl gpui::EventEmitter<ResultEvent> for ResultGrid {}

pub struct ResultGrid {
    state: State,
    /// The statement whose result this is, for reading it again whole.
    asked: Option<Arc<str>>,
    focus: FocusHandle,
    /// Columns drawn as links (a table's foreign keys), by name: a click
    /// on one peeks at what it points to.
    links: Box<[Box<str>]>,
    /// Whether a failed statement can be fixed where it was written: a
    /// query tab's, not a table's own reads.
    fixable: bool,
    /// Where the person was, for the same rows read another way.
    place: Option<Place>,
    /// `SEQUELIZER_DEV_CELL`'s cell, peeked at once it is drawn.
    dev_peek: Option<(u64, Box<str>)>,
    /// Changes to the table's rows, waiting to be committed.
    edits: Edits,
    /// What the person may change.
    editable: Editable,
    /// The cell being typed into.
    editing: Option<editing::CellEdit>,
    /// Why the last change asked for can't be made, and where to say it.
    explained: Option<(Point<Pixels>, SharedString)>,
    /// `SEQUELIZER_DEV_EDIT`'s edits, made once their rows are drawn.
    dev_edits: Option<String>,
    /// The right-click menu is open, there in the window.
    menu: Option<menu::Menu>,
    /// What is known of each of the result's columns, by its place.
    told: Vec<Option<Told>>,
    /// The column whose card is open under its header.
    telling: Option<usize>,
}

impl Focusable for ResultGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl ResultGrid {
    /// The server's error, when the last statement failed: what the
    /// assistant is asked to explain.
    pub fn error_message(&self) -> Option<&str> {
        match &self.state {
            State::Failed { failure, .. } => Some(&failure.message),
            _ => None,
        }
    }
}

impl ResultGrid {
    pub fn new(cx: &Context<Self>) -> Self {
        Self {
            state: State::Empty,
            asked: None,
            focus: cx.focus_handle(),
            links: Box::new([]),
            fixable: false,
            // SEQUELIZER_DEV_CELL=<row>:<column>: peeks at that cell (row
            // from 1) once drawn, for screenshots. For development, never
            // in normal use.
            dev_peek: crate::switches::var("SEQUELIZER_DEV_CELL")
                .ok()
                .and_then(|v| {
                    let (row, column) = v.split_once(':')?;
                    Some((row.parse::<u64>().ok()?.checked_sub(1)?, column.into()))
                }),
            place: None,
            edits: Edits::default(),
            editable: Editable::default(),
            editing: None,
            explained: None,
            // SEQUELIZER_DEV_EDIT=<row>:<column>=<value>;<row>:-: edits made
            // once drawn, for screenshots. For development, never in normal
            // use.
            dev_edits: crate::switches::var("SEQUELIZER_DEV_EDIT").ok(),
            menu: None,
            told: Vec::new(),
            telling: None,
        }
    }

    /// Where the person is, to go back to once the same rows are read with
    /// `column` too.
    pub fn place(&self, column: Option<Box<str>>) -> Option<Place> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        Some(Place {
            head: rows.selection.map(|s| s.head()),
            scroll: rows.scroll,
            column,
            there: false,
        })
    }

    /// The same columns as now, at the top: for these rows in another order.
    pub fn top(&self) -> Option<Place> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        Some(Place {
            head: None,
            scroll: point(rows.scroll.x, px(0.)),
            column: None,
            there: false,
        })
    }

    /// Goes back to `place` once the rows being read are drawn.
    pub fn go_back_to(&mut self, place: Option<Place>) {
        self.place = place.filter(|_| self.is_running());
    }

    /// Whether it is on its way back to where the person was.
    pub const fn is_going_back(&self) -> bool {
        self.place.is_some()
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            if !self.is_running() {
                self.place = None;
            }
            return;
        };
        let (Some(place), Some(layout), Some(metrics)) =
            (&mut self.place, &rows.layout, rows.metrics)
        else {
            return;
        };
        if rows.reloading.is_some() {
            return;
        }
        if !place.there {
            place.there = true;
            let named = place.column.as_deref();
            let column = rows.columns.iter().rposition(|c| Some(&*c.name) == named);
            // As far down as before, and across to the new column.
            let row = place.head.map_or(0, |head| head.row);
            let across = column.map_or(place.scroll, |column| {
                layout.reveal(At { row, column }, place.scroll, metrics.row_height)
            });
            let scroll = point(across.x, place.scroll.y);
            rows.scroll = metrics.clamp(scroll, rows.span());
            cx.notify();
        }
        let head = place.head;
        let is_here = head.is_none_or(|head| rows.pages.row(head.row).is_some());
        // Somewhere else is picked meanwhile, or there is no such row now.
        let is_over = rows.selection.is_some()
            || head
                .zip(rows.pages.len())
                .is_some_and(|(head, len)| head.row >= len);
        if is_here || is_over {
            // Picking a cell scrolls to it: the new column stays in view.
            let scroll = rows.scroll;
            self.place = None;
            if let Some(head) = head.filter(|_| !is_over) {
                self.select(cx, |_, _| Some(Selection::at(head)));
            }
            if let State::Rows(rows) = &mut self.state {
                rows.scroll = scroll;
            }
            cx.emit(ResultEvent::Changed);
        }
    }

    /// Peeks at `SEQUELIZER_DEV_CELL`'s cell once its row is held and drawn.
    fn dev_peek(&mut self, cx: &mut Context<Self>) {
        self.go_back(cx);
        let Some((row, name)) = &self.dev_peek else {
            return;
        };
        let State::Rows(rows) = &self.state else {
            return;
        };
        let Some(column) = rows.columns.iter().position(|c| c.name == *name) else {
            return;
        };
        if rows.layout.is_none() || rows.pages.row(*row).is_none() {
            return;
        }
        let at = At { row: *row, column };
        self.dev_peek = None;
        self.select(cx, |_, _| Some(Selection::at(at)));
        // SEQUELIZER_DEV_READ=1: reads it beside the rows instead.
        if crate::switches::var_os("SEQUELIZER_DEV_READ").is_some() {
            cx.emit(ResultEvent::Beside);
            return;
        }
        self.peek(cx);
    }

    /// Offers the name a failed statement likely meant.
    pub fn offer_name(&mut self, meant: Renamed, cx: &mut Context<Self>) {
        if let State::Failed { failure, .. } = &mut self.state {
            failure.meant = Some(meant);
            cx.notify();
        }
    }

    /// Whether a failed statement offers "Fix it" and "Explain this error",
    /// which the AI does.
    pub const fn offer_fix(&mut self, offer: bool) {
        self.fixable = offer;
    }

    /// The columns drawn as links, by name.
    pub fn set_links(&mut self, links: Box<[Box<str>]>, cx: &mut Context<Self>) {
        self.links = links;
        cx.notify();
    }

    /// Whether the result's column `column` is drawn as a link.
    fn is_link(&self, column: usize) -> bool {
        match &self.state {
            State::Rows(rows) => rows
                .columns
                .get(column)
                .is_some_and(|c| self.links.contains(&c.name)),
            _ => false,
        }
    }

    /// The result's columns, once there are rows.
    pub fn columns(&self) -> Option<&[ResultColumn]> {
        match &self.state {
            State::Rows(rows) => Some(&rows.columns),
            _ => None,
        }
    }

    /// A held cell: its text (`None` for NULL) and whether it was cut to
    /// fit the page. `None` if the row isn't held.
    pub fn cell(&self, row: u64, column: usize) -> Option<(Option<&str>, bool)> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let (page, within) = rows.pages.row(row)?;
        match page.cell(within, column)? {
            Cell::Null => Some((None, false)),
            Cell::Text { text, cut } => Some((Some(text), cut)),
        }
    }

    /// Shows `page` as every row there is, with no server behind it: a
    /// table's when `table` is given (with its key's places), for tests.
    #[cfg(test)]
    pub fn hold(
        &mut self,
        columns: Box<[ResultColumn]>,
        page: sequelizer_engine::result::Page,
        table: Option<(Arc<TableSource>, Box<[usize]>)>,
        cx: &mut Context<Self>,
    ) {
        let len = u64::try_from(page.rows()).ok();
        let source = match table {
            Some((table, key_at)) => Source::Keyset(Keyset {
                table,
                key_at,
                estimate: len.unwrap_or(0),
                ends: BTreeMap::new(),
            }),
            None => Source::Cursor,
        };
        self.state = State::Rows(Box::new(Rows::new(
            source,
            None,
            columns,
            Pages::new(page, len),
            Duration::ZERO,
            Task::ready(()),
        )));
        cx.notify();
    }

    /// Its rows read again: `page` in the place of those held, for tests.
    #[cfg(test)]
    pub fn hold_page(&mut self, page: sequelizer_engine::result::Page) {
        if let State::Rows(rows) = &mut self.state {
            let len = u64::try_from(page.rows()).ok();
            rows.pages = Pages::new(page, len);
            rows.rooms = element::widths(&rows.source, &rows.columns, &rows.pages);
        }
    }

    /// The table the rows are read from by key, if they are.
    pub fn table(&self) -> Option<&Arc<TableSource>> {
        match &self.state {
            State::Rows(rows) => match &rows.source {
                Source::Keyset(keyset) => Some(&keyset.table),
                Source::Cursor => None,
            },
            _ => None,
        }
    }

    /// The key of a held row of a table read by key, to read it again.
    pub fn row_key(&self, row: u64) -> Option<Box<[Box<str>]>> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let Source::Keyset(keyset) = &rows.source else {
            return None;
        };
        let (page, within) = rows.pages.row(row)?;
        sequelizer_engine::rows::key_of(page, within, &keyset.key_at)
    }

    /// The cell picked: its row and column.
    pub fn picked(&self) -> Option<(u64, usize)> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let head = rows.selection?.head();
        Some((head.row, head.column))
    }

    /// Picks a cell, as a press on it does.
    pub fn pick(&mut self, row: u64, column: usize, cx: &mut Context<Self>) {
        self.select(cx, |_, _| Some(Selection::at(At { row, column })));
    }

    /// Space: peek at the selection's head.
    fn peek(&self, cx: &mut Context<Self>) {
        let State::Rows(rows) = &self.state else {
            return;
        };
        let (Some(selection), Some(layout)) = (rows.selection, rows.layout.as_ref()) else {
            return;
        };
        let head = selection.head();
        cx.emit(ResultEvent::Peek {
            row: head.row,
            column: head.column,
            anchor: layout.below(head, rows.scroll),
        });
    }

    /// A first read is under way, with no rows yet to show.
    pub const fn nothing_yet(&self) -> bool {
        matches!(self.state, State::Running { .. })
    }

    /// A statement runs, or the table is being read again.
    pub fn is_running(&self) -> bool {
        match &self.state {
            State::Running { .. } => true,
            State::Rows(rows) => rows.reloading.is_some(),
            _ => false,
        }
    }

    /// Runs `sql` on `connection`, replacing what was shown.
    pub fn run(
        &mut self,
        connection: &Connection,
        sql: &str,
        start: Start,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        // A statement's rows are not a table's: nothing to edit.
        self.edits.clear();
        self.editing = None;
        self.menu = None;
        // Of the columns before; the new ones are told once they come.
        self.told = Vec::new();
        self.telling = None;
        // Kept to place the server's error in the editor.
        let text: Arc<str> = sql.into();
        self.asked = Some(Arc::clone(&text));
        let running = connection.run(sql, PAGE_ROWS);
        // The handle travels into the task; a clone is a queue reference.
        let connection = connection.clone();
        let task = cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |grid, cx| {
                let took = started.elapsed();
                let finished = match &outcome {
                    Ok(Outcome::Rows(open)) => ResultEvent::Finished {
                        took,
                        rows: open.len,
                        paged: true,
                        error: None,
                    },
                    Ok(Outcome::Done { rows }) => ResultEvent::Finished {
                        took,
                        rows: *rows,
                        paged: false,
                        error: None,
                    },
                    Err(error) => ResultEvent::Finished {
                        took,
                        rows: None,
                        paged: false,
                        error: Some((
                            error.to_string().into(),
                            error
                                .offset(&text)
                                .and_then(|at| place(&text, at, start))
                                .map(|placed| placed.offset),
                        )),
                    },
                };
                grid.state = match outcome {
                    Ok(Outcome::Rows(open)) => State::Rows(Box::new(Rows::new_open(
                        Source::Cursor,
                        connection,
                        open.columns,
                        Pages::new(open.first, open.len),
                        took,
                        Self::watch_idle(IDLE, cx),
                    ))),
                    Ok(Outcome::Done { rows }) => State::Done { rows, took },
                    Err(error) => {
                        if let Some(table) = error.not_allowed_on() {
                            Self::find_owner(connection.owner_of(table), cx);
                        }
                        let at = error.offset(&text).and_then(|at| place(&text, at, start));
                        State::Failed {
                            failure: Box::new(Failure::new(&error, at, Some(connection.user()))),
                            took,
                        }
                    }
                };
                cx.emit(finished);
                cx.notify();
            })
            // The grid closed before the reply: nobody to show it to.
            .ok();
        });
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // The grid closed: nothing left to redraw.
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        self.state = State::Running {
            started,
            _task: task,
            _tick: tick,
        };
        cx.notify();
    }

    /// Says who could do what this login may not, once it is known.
    fn find_owner(
        asked: impl Future<Output = Result<crate::db::Owner, Error>> + 'static,
        cx: &Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            // Couldn't be asked (the transaction failed with it): not said.
            let Ok(found) = asked.await else {
                return;
            };
            this.update(cx, |grid, cx| {
                if let State::Failed { failure, .. } = &mut grid.state
                    && let Some(refused) = &mut failure.refused
                {
                    refused.login = found.acting;
                    refused.owner = found.owner;
                    cx.notify();
                }
            })
            // The grid closed meanwhile.
            .ok();
        })
        .detach();
    }

    /// Shows `table`'s rows, read by its key a page at a time, replacing
    /// what was shown. Nothing stays open on the server between pages.
    pub fn browse(
        &mut self,
        connection: &Connection,
        table: TableSource,
        estimate: u64,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        // Which table, to know a read of the same one again.
        let (table_schema, table_name) = (table.schema.clone(), table.name.clone());
        let table = Arc::new(table);
        let opening = connection.open_table_rows(&table, PAGE_ROWS);
        // The handle travels into the task, then reads each page.
        let connection = connection.clone();
        let task = cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |grid, cx| {
                let took = started.elapsed();
                match opened {
                    Ok(rows) => {
                        let full = rows.first.rows() == PAGE_ROWS as usize;
                        let len = (!full).then(|| u64::try_from(rows.first.rows()).unwrap_or(0));
                        let mut keyset = Keyset {
                            table: read_as(&table, &rows.columns),
                            key_at: rows.key_at,
                            estimate,
                            ends: BTreeMap::new(),
                        };
                        keyset.ended(0, &rows.first);
                        cx.emit(ResultEvent::Finished {
                            took,
                            rows: len,
                            paged: true,
                            error: None,
                        });
                        grid.state = State::Rows(Box::new(Rows::new_open(
                            Source::Keyset(keyset),
                            connection,
                            rows.columns,
                            Pages::new(rows.first, len),
                            took,
                            Task::ready(()),
                        )));
                    }
                    // The rows from before are still shown, and it was
                    // cancelled, or the column can't be put in order (a
                    // JSON one in PostgreSQL): they stay, and say so.
                    Err(error)
                        if (error.cancelled() || grid.reorders(&table))
                            && grid.stop_reloading(&not_read_again(&error)) =>
                    {
                        cx.emit(ResultEvent::Kept);
                        cx.emit(ResultEvent::Changed);
                    }
                    Err(error) => {
                        cx.emit(ResultEvent::Finished {
                            took,
                            rows: None,
                            paged: false,
                            error: Some((error.to_string().into(), None)),
                        });
                        grid.state = State::Failed {
                            failure: Box::new(Failure::new(&error, None, None)),
                            took,
                        };
                    }
                }
                cx.notify();
            })
            // The grid closed before the reply: nobody to show it to.
            .ok();
        });
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                // The grid closed: nothing left to redraw.
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        // The same table read again keeps its rows on screen meanwhile.
        if let State::Rows(rows) = &mut self.state
            && let Source::Keyset(keyset) = &rows.source
            && keyset.table.schema == table_schema
            && keyset.table.name == table_name
        {
            rows.reloading = Some(Reload {
                started,
                _task: task,
                _tick: tick,
            });
            rows.note = None;
        } else {
            self.state = State::Running {
                started,
                _task: task,
                _tick: tick,
            };
        }
        cx.notify();
    }

    /// Gives up the server's cursor because another statement is about to
    /// run on the same connection, which replaces it. The pages held stay
    /// on screen; nothing more is fetched. Nothing is sent: the
    /// next statement closes the cursor itself.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        self.let_go(Released::AnotherRan, cx);
    }

    /// Gives up the server's cursor for the next statement of the same
    /// run, as [`Self::release`] does for another tab's.
    pub fn make_way(&mut self, cx: &mut Context<Self>) {
        self.let_go(Released::NextStatement, cx);
    }

    fn let_go(&mut self, why: Released, cx: &mut Context<Self>) {
        if let State::Rows(rows) = &mut self.state
            && rows.released.is_none()
            && matches!(rows.source, Source::Cursor)
        {
            // A count already queued still answers: it ran on this cursor.
            rows.released = Some(why);
            rows.pages.stop();
            cx.emit(ResultEvent::Changed);
            cx.notify();
        }
    }

    /// The window has moved to another database: whatever is shown stays,
    /// reads no further, and lets go of the old connection (a cursor on it
    /// closes with it).
    pub fn switched(&mut self, cx: &mut Context<Self>) {
        self.let_go_as(Released::Switched, cx);
    }

    /// The connection dropped: the rows read are kept, nothing more is
    /// read from it.
    pub fn lost(&mut self, cx: &mut Context<Self>) {
        self.let_go_as(Released::Lost, cx);
    }

    fn let_go_as(&mut self, why: Released, cx: &mut Context<Self>) {
        if let State::Rows(rows) = &mut self.state {
            if rows.released.is_none() {
                rows.released = Some(why);
            }
            rows.pages.stop();
            rows.connection = None;
            rows.fetching = None;
            rows.counting = None;
            cx.emit(ResultEvent::Changed);
            cx.notify();
        }
    }

    /// Closes the server's cursor if this result still holds it: its tab is
    /// closing, and an open cursor would hold its snapshot and locks until
    /// the next statement. Only the cursor's owner may call this: the
    /// connection has one cursor, whoever opened it.
    pub fn close(&mut self, cx: &Context<Self>) {
        if let State::Rows(rows) = &mut self.state
            && rows.released.is_none()
            && matches!(rows.source, Source::Cursor)
        {
            rows.released = Some(Released::Idle);
            rows.pages.stop();
            let Some(connection) = rows.connection.as_ref() else {
                return;
            };
            // Failing to close is reported by the connection's next statement.
            let closing = connection.close_rows();
            cx.background_spawn(async move {
                closing.await.ok();
            })
            .detach();
        }
    }

    /// The order the table's rows shown are in, where it isn't their key's.
    pub fn order(&self) -> Option<&Order> {
        self.table()?.order.as_ref()
    }

    /// Whether `table` is asked for in another order than its rows shown.
    fn reorders(&self, table: &TableSource) -> bool {
        table.order.is_some() && table.order.as_ref() != self.order()
    }

    /// Ends a read of the table again, keeping the rows from before with
    /// `note`. False when there was none.
    fn stop_reloading(&mut self, note: &str) -> bool {
        let State::Rows(rows) = &mut self.state else {
            return false;
        };
        if rows.reloading.take().is_none() {
            return false;
        }
        rows.note = Some(note.into());
        true
    }

    /// When the table being read again started, if it is.
    fn reloading_since(&self) -> Option<Instant> {
        match &self.state {
            State::Rows(rows) => rows.reloading.as_ref().map(|r| r.started),
            _ => None,
        }
    }

    /// Stops the running statement.
    pub fn cancel(&self, connection: &Connection, cx: &App) {
        if self.is_running() {
            // The reply comes back as the statement's own error (57014).
            drop(connection.cancel(cx.global::<Io>()));
        }
    }

    /// Asks for the next missing page near `visible`, if none is in flight.
    fn fetch_more(&mut self, cx: &Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if rows.fetching.is_some() || rows.released.is_some() {
            return;
        }
        let Some(connection) = rows.connection.as_ref() else {
            return;
        };
        let Some(index) = rows.pages.next(&rows.visible) else {
            return;
        };
        // A far jump waits until the view stops moving; scrolling page by
        // page doesn't.
        let still = rows.moved.elapsed();
        if still < SETTLE && !rows.pages.is_near(index) {
            if rows.settling.is_none() {
                rows.settling = Some(Self::settle(SETTLE.saturating_sub(still), cx));
            }
            return;
        }
        rows.pages.begin(index);
        rows.fetches += 1;
        let fetch = match &rows.source {
            Source::Cursor => {
                let (start, count) = Pages::request(index);
                futures_box(connection.fetch(start, count, rows.columns.len()))
            }
            Source::Keyset(keyset) => futures_box(
                connection.table_page(&keyset.table, keyset.at(index, rows.columns.len())),
            ),
        };
        let asked = Instant::now();
        rows.fetching = Some(cx.spawn(async move |this, cx| {
            let page = fetch.await;
            this.update(cx, |grid, cx| {
                if let State::Rows(rows) = &mut grid.state {
                    rows.fetching = None;
                    rows.active = Instant::now();
                    if let Some(bench) = rows.bench.as_mut() {
                        bench.fetch_times.push(asked.elapsed());
                    }
                    match page {
                        Ok(page) => {
                            if let Source::Keyset(keyset) = &mut rows.source {
                                keyset.ended(index, &page);
                            }
                            rows.pages.insert(index, page, &rows.visible);
                        }
                        // Those read before stay, and what was typed in them.
                        Err(error) => {
                            rows.pages.failed(index);
                            rows.pages.stop();
                            rows.released = Some(Released::Unread);
                            rows.note = Some(format!("Not read further: {error}").into());
                        }
                    }
                }
                grid.fetch_more(cx);
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Fetches once the view has been still for [`SETTLE`]; moved again
    /// meanwhile, waits for the rest of it.
    fn settle(wait: Duration, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |grid, cx| {
                let State::Rows(rows) = &mut grid.state else {
                    return;
                };
                rows.settling = None;
                grid.fetch_more(cx);
            })
            // The grid closed meanwhile: nothing to fetch for.
            .ok();
        })
    }

    /// Called by the element each frame with the rows it drew.
    fn seen(&mut self, visible: Range<u64>, metrics: element::Metrics, cx: &Context<Self>) {
        if let State::Rows(rows) = &mut self.state {
            let moved = rows.visible != visible;
            if moved {
                rows.active = Instant::now();
                rows.moved = rows.active;
            }
            rows.visible = visible;
            rows.metrics = Some(metrics);
            if moved {
                self.fetch_more(cx);
            }
        }
    }

    /// Fires after `wait`; ends the result's transaction if nothing has
    /// happened since, otherwise waits out the rest.
    fn watch_idle(wait: Duration, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |grid, cx| {
                let State::Rows(rows) = &mut grid.state else {
                    return;
                };
                // The cursor open now is another tab's.
                if rows.released.is_some() {
                    return;
                }
                let quiet = rows.active.elapsed();
                if quiet < IDLE {
                    rows.idle = Self::watch_idle(IDLE.saturating_sub(quiet), cx);
                    return;
                }
                let Some(connection) = rows.connection.as_ref() else {
                    return;
                };
                rows.released = Some(Released::Idle);
                rows.pages.stop();
                // The pages held stay on screen; failing to close is
                // reported by the connection's next statement.
                let closing = connection.close_rows();
                cx.spawn(async move |_, _| {
                    closing.await.ok();
                })
                .detach();
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        })
    }

    /// Counts the result's rows: the server runs the query to its end.
    /// Counts the rows of a result still being read, on the server.
    pub fn count(&mut self, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if rows.counting.is_some() || rows.released.is_some() || rows.pages.len().is_some() {
            return;
        }
        let Some(connection) = rows.connection.as_ref() else {
            return;
        };
        let counting = match &rows.source {
            Source::Cursor => futures_box(connection.count()),
            Source::Keyset(keyset) => futures_box(connection.count_table(&keyset.table)),
        };
        rows.counting = Some(cx.spawn(async move |this, cx| {
            let counted = counting.await;
            this.update(cx, |grid, cx| {
                if let State::Rows(rows) = &mut grid.state {
                    rows.counting = None;
                    rows.active = Instant::now();
                    if let Ok(len) = counted {
                        rows.pages.set_len(len);
                    }
                    if let Some(bench) = rows.bench.as_mut() {
                        bench.count_took = bench.counted.map(|at| at.elapsed());
                    }
                }
                cx.emit(ResultEvent::Changed);
                cx.notify();
            })
            .ok();
        }));
        cx.emit(ResultEvent::Changed);
        cx.notify();
    }

    /// Replaces the selection with what `change` makes of it, keeps its
    /// head in view, and clears the last copy's note.
    fn select(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(Option<Selection>, selection::Bounds) -> Option<Selection>,
    ) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let bounds = selection::Bounds {
            rows: rows.span(),
            columns: rows.columns.len(),
        };
        if bounds.rows == 0 || bounds.columns == 0 {
            return;
        }
        let head = rows.selection.map(|s| s.head());
        rows.selection = change(rows.selection, bounds);
        if rows.selection.map(|s| s.head()) != head {
            cx.emit(ResultEvent::Picked);
        }
        rows.active = Instant::now();
        self.explained = None;
        if rows.note.take().is_some() {
            cx.emit(ResultEvent::Changed);
        }
        if let (Some(selection), Some(metrics), Some(layout)) =
            (rows.selection, rows.metrics, rows.layout.as_ref())
        {
            rows.scroll = metrics.clamp(
                layout.reveal(selection.head(), rows.scroll, metrics.row_height),
                rows.span(),
            );
        }
        cx.notify();
    }

    /// An arrow: moves the selection, or with shift grows it. With nothing
    /// selected, the first cell is.
    pub fn step(&mut self, rows: i64, columns: i64, grow: bool, cx: &mut Context<Self>) {
        self.select(cx, |selection, bounds| {
            Some(match selection {
                None => Selection::at(At { row: 0, column: 0 }),
                Some(s) if grow => s.grown(rows, columns, bounds),
                Some(s) => s.moved(rows, columns, bounds),
            })
        });
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.thumb_down(event, cx) || self.header_down(event, cx) {
            return;
        }
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(cell) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.hit(event.position, rows.scroll, rows.span()))
        else {
            return;
        };
        rows.dragging = true;
        let extend = event.modifiers.shift;
        if event.click_count == 2 && !extend {
            self.begin_edit(window, cx);
            return;
        }
        self.select(cx, |selection, _| match selection {
            Some(s) if extend => Some(s.extended_to(cell)),
            _ => Some(Selection::at(cell)),
        });
        // A click on a link (not a shift-click) also peeks at it.
        if !extend
            && self.is_link(cell.column)
            && self
                .cell(cell.row, cell.column)
                .is_some_and(|(v, _)| v.is_some())
        {
            self.peek(cx);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.thumb_moved(event, cx) {
            return;
        }
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        if !rows.dragging || event.pressed_button != Some(MouseButton::Left) {
            rows.dragging = false;
            return;
        }
        let Some(cell) = rows
            .layout
            .as_ref()
            .and_then(|layout| layout.hit(event.position, rows.scroll, rows.span()))
        else {
            return;
        };
        if rows.selection.is_some_and(|s| s.head() != cell) {
            self.select(cx, |selection, _| selection.map(|s| s.extended_to(cell)));
        }
    }

    /// A press on a scroll bar: on the thumb, takes it to drag; beside
    /// it, moves the thumb's middle there. Whether it was on a bar.
    fn thumb_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let State::Rows(rows) = &mut self.state else {
            return false;
        };
        let Some(bar) = rows.layout.as_ref().and_then(|l| l.bar_hit(event.position)) else {
            return false;
        };
        let at = bar.along(event.position);
        let grab = if bar.thumb.contains(&event.position) {
            at - bar.thumb_start()
        } else {
            let half = match bar.axis {
                element::Axis::Down => bar.thumb.size.height,
                element::Axis::Across => bar.thumb.size.width,
            } / 2.;
            Self::scroll_bar_to(rows, bar, at - half);
            half
        };
        rows.thumb_drag = Some((bar.axis, grab));
        rows.active = Instant::now();
        cx.notify();
        true
    }

    /// The thumb dragged: the scroll follows it. Whether one was.
    fn thumb_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) -> bool {
        let State::Rows(rows) = &mut self.state else {
            return false;
        };
        let Some((axis, grab)) = rows.thumb_drag else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            rows.thumb_drag = None;
            return false;
        }
        if let Some(bar) = rows.layout.as_ref().and_then(|l| l.bar(axis)) {
            Self::scroll_bar_to(rows, bar, bar.along(event.position) - grab);
            rows.active = Instant::now();
            cx.notify();
        }
        true
    }

    /// Scrolls so `bar`'s thumb starts at `at`.
    fn scroll_bar_to(rows: &mut Rows, bar: element::Bar, at: Pixels) {
        let to = bar.scroll_at(at);
        rows.scroll = match bar.axis {
            element::Axis::Down => point(rows.scroll.x, to),
            element::Axis::Across => point(to, rows.scroll.y),
        };
    }

    /// Copies the selected cells as tab-separated lines, which spreadsheets
    /// and editors paste as rows and columns. Every selected row must be
    /// held: a row not read yet is not guessed at.
    fn copy(&mut self, names: bool, cx: &mut Context<Self>) {
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(selection) = rows.selection else {
            return;
        };
        let note = match copied(rows, selection, names) {
            Ok((text, cut)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                let what = if selection.is_one_cell() {
                    "Copied the value".to_owned()
                } else {
                    format!(
                        "Copied {}",
                        units::count(selection.row_count(), "row", "rows")
                    )
                };
                match cut {
                    0 => what,
                    n => format!(
                        "{what}; {} over {} KB cut",
                        units::count(n, "value", "values"),
                        sequelizer_engine::result::CELL_LIMIT / 1024
                    ),
                }
            }
            Err(missing) => format!(
                "Not copied: {} not read yet. Select fewer, or scroll through them first",
                units::count(missing, "selected row is", "selected rows are")
            ),
        };
        rows.note = Some(note.into());
        cx.emit(ResultEvent::Changed);
        cx.notify();
    }

    /// Every row, when all of them are here with no value cut: what can be
    /// taken out of the app without asking the server again.
    pub fn held_whole(&self) -> Option<Vec<Vec<Option<&str>>>> {
        let State::Rows(rows) = &self.state else {
            return None;
        };
        let len = rows.pages.len().filter(|_| rows.complete)?;
        (0..len)
            .map(|row| {
                (0..rows.columns.len())
                    .map(|column| match self.cell(row, column)? {
                        (_, true) => None,
                        (value, false) => Some(value),
                    })
                    .collect()
            })
            .collect()
    }

    /// The rows held from the first on, at most `most`: what a chart draws
    /// without asking the server again.
    pub fn leading(&self, most: u64) -> Vec<Box<[Option<Box<str>>]>> {
        let columns = self.columns().map_or(0, <[ResultColumn]>::len);
        (0..most)
            .map_while(|row| {
                (0..columns)
                    // The chart's own copy: pages come and go as one scrolls.
                    .map(|column| Some(self.cell(row, column)?.0.map(Box::from)))
                    .collect()
            })
            .collect()
    }

    /// How wide the rows are when none of them is cut.
    pub fn width(&self) -> Option<f32> {
        match &self.state {
            State::Rows(rows) => Some(element::whole_width(rows)),
            _ => None,
        }
    }

    /// The statement whose result this is.
    pub fn asked(&self) -> Option<&str> {
        self.asked.as_deref()
    }

    /// How many rows the result has, once that is known.
    pub fn row_count(&self) -> Option<u64> {
        match &self.state {
            State::Rows(rows) => rows.pages.len(),
            _ => None,
        }
    }

    /// Whose the table is that a refused statement was about.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn owner(&self) -> Option<&str> {
        match &self.state {
            State::Failed { failure, .. } => failure.refused.as_ref()?.owner.as_deref(),
            _ => None,
        }
    }

    /// Whether nothing has run here yet.
    pub const fn is_empty(&self) -> bool {
        matches!(self.state, State::Empty)
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The field over a cell would stay behind as the rows move.
        self.finish_edit(true, window, cx);
        let State::Rows(rows) = &mut self.state else {
            return;
        };
        let Some(metrics) = rows.metrics else {
            return;
        };
        let delta = crate::sideways::one_way(event, metrics.row_height, cx);
        rows.scroll = metrics.clamp(
            point(rows.scroll.x - delta.x, rows.scroll.y - delta.y),
            rows.span(),
        );
        cx.notify();
    }
}

impl ResultGrid {
    /// What the panel's header says about the result, once there is one.
    pub fn summary(&self) -> Option<Summary> {
        let quiet = |text: String| Summary {
            text,
            failed: false,
            countable: false,
            counting: false,
        };
        match &self.state {
            State::Empty | State::Running { .. } => None,
            State::Done { rows, took } => Some(quiet(match rows {
                Some(n) => format!(
                    "{} · {}",
                    units::count(*n, "row affected", "rows affected"),
                    units::duration(*took)
                ),
                None => format!("done in {}", units::duration(*took)),
            })),
            State::Failed { took, .. } => Some(Summary {
                failed: true,
                ..quiet(format!("failed after {}", units::duration(*took)))
            }),
            State::Rows(rows) if rows.note.is_some() => {
                Some(quiet(rows.note.as_deref().unwrap_or_default().to_owned()))
            }
            State::Rows(rows) => {
                let took = units::duration(rows.took);
                let text = match (rows.pages.len(), &rows.counting) {
                    (Some(n), _) if rows.complete => {
                        format!("{} · {took}", units::count(n, "row", "rows"))
                    }
                    (Some(n), _) => {
                        format!("{} · first page in {took}", units::count(n, "row", "rows"))
                    }
                    (None, Some(_)) => format!("counting… · first page in {took}"),
                    (None, None) => format!(
                        "{}+ rows · first page in {took}",
                        units::grouped(rows.pages.furthest())
                    ),
                };
                let text = match rows.released {
                    None => text,
                    Some(Released::Idle) => {
                        format!("{text} · released after a minute idle: run again to read further")
                    }
                    Some(Released::AnotherRan) => {
                        format!("{text} · released when another tab ran: run again to read further")
                    }
                    Some(Released::NextStatement) => format!(
                        "{text} · released when the next statement ran: run this one alone to read further"
                    ),
                    Some(Released::Switched) => {
                        format!("{text} · released when the database changed")
                    }
                    Some(Released::Unread) => {
                        format!("{text} · the rest couldn\u{2019}t be read: run again to try")
                    }
                    Some(Released::Lost) => format!(
                        "{text} · kept from before the connection dropped: run again to read further"
                    ),
                };
                Some(Summary {
                    countable: rows.pages.len().is_none()
                        && rows.counting.is_none()
                        && rows.released.is_none(),
                    counting: rows.counting.is_some(),
                    ..quiet(text)
                })
            }
        }
    }
}

impl ResultGrid {
    /// What the keys do while there are rows.
    fn actions(base: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        base.key_context(CONTEXT)
            .on_action(cx.listener(|grid, _: &Copy, _, cx| grid.copy(false, cx)))
            .on_action(cx.listener(|grid, _: &Peek, _, cx| grid.peek(cx)))
            .on_action(cx.listener(|_, _: &Beside, _, cx| cx.emit(ResultEvent::Beside)))
            .on_action(cx.listener(|_, _: &Find, _, cx| cx.emit(ResultEvent::Find)))
            .on_action(cx.listener(|grid, _: &Edit, window, cx| grid.begin_edit(window, cx)))
            .on_action(cx.listener(|grid, _: &SetNull, _, cx| grid.set_null(cx)))
            .on_action(cx.listener(|grid, _: &DeleteRows, _, cx| grid.toggle_delete(cx)))
            .on_action(cx.listener(|_, _: &Review, _, cx| cx.emit(ResultEvent::Review)))
            .on_action(cx.listener(|grid, _: &CopyWithNames, _, cx| grid.copy(true, cx)))
            .on_action(cx.listener(|grid, _: &SelectAll, _, cx| {
                grid.select(cx, |_, bounds| Some(Selection::all(bounds)));
            }))
            .on_action(cx.listener(|grid, _: &SelectRows, _, cx| {
                grid.select(cx, |s, _| s.map(Selection::whole_rows));
            }))
            .on_action(cx.listener(|grid, _: &Unselect, window, cx| {
                // Esc drops what is being typed, else stops a read of
                // the table again, else unselects.
                if grid.menu.take().is_some() || grid.telling.take().is_some() {
                    cx.notify();
                } else if grid.editing.is_some() {
                    grid.finish_edit(false, window, cx);
                } else if grid.reloading_since().is_some() {
                    window.dispatch_action(Box::new(crate::Cancel), cx);
                } else {
                    grid.select(cx, |_, _| None);
                }
            }))
            .on_action(cx.listener(|grid, _: &Up, _, cx| grid.step(-1, 0, false, cx)))
            .on_action(cx.listener(|grid, _: &Down, _, cx| grid.step(1, 0, false, cx)))
            .on_action(cx.listener(|grid, _: &Left, _, cx| grid.step(0, -1, false, cx)))
            .on_action(cx.listener(|grid, _: &Right, _, cx| grid.step(0, 1, false, cx)))
            .on_action(cx.listener(|grid, _: &SelectUp, _, cx| grid.step(-1, 0, true, cx)))
            .on_action(cx.listener(|grid, _: &SelectDown, _, cx| grid.step(1, 0, true, cx)))
            .on_action(cx.listener(|grid, _: &SelectLeft, _, cx| grid.step(0, -1, true, cx)))
            .on_action(cx.listener(|grid, _: &SelectRight, _, cx| grid.step(0, 1, true, cx)))
            .on_action(cx.listener(|grid, _: &First, _, cx| grid.step(i64::MIN, 0, false, cx)))
            .on_action(cx.listener(|grid, _: &Last, _, cx| grid.step(i64::MAX, 0, false, cx)))
    }
}

impl Render for ResultGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .body();
        match &self.state {
            // Nothing has run: the surface waits, as the boards draw it.
            State::Empty => base,
            State::Running { started, .. } => base.child(
                notice()
                    .child(
                        div()
                            .flex()
                            .gap(px(TIGHT))
                            .tabular()
                            .child(div().semibold().child("Running"))
                            .child(div().text_color(rgb(palette.muted)).child("·"))
                            .child(div().semibold().child(seconds(started.elapsed()))),
                    )
                    .child(
                        div()
                            .id("cancel")
                            .flex()
                            .items_center()
                            .gap(px(TIGHT))
                            .cursor_pointer()
                            .text_color(rgb(palette.accent))
                            .child("Cancel")
                            .child(keys_chip("⌘.", palette, false))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::Cancel), cx);
                            }),
                    ),
            ),
            State::Done { rows, .. } => {
                base.child(notice().child(icon(Icon::Check, ICON, palette.ok)).child(
                    div().semibold().child(match rows {
                        Some(n) => units::count(*n, "row affected", "rows affected"),
                        None => "Done".to_owned(),
                    }),
                ))
            }
            State::Failed { failure, .. } => base.child(match &failure.refused {
                Some(refused) => not_allowed(failure, refused, palette, cx).into_any_element(),
                None => failed(failure, self.fixable, palette, cx).into_any_element(),
            }),
            State::Rows(_) => Self::actions(base, cx)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .on_scroll(cx.listener(Self::scroll_wheel))
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                        .on_mouse_down(MouseButton::Right, cx.listener(Self::open_menu))
                        .on_mouse_move(cx.listener(Self::mouse_move))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|grid, _, _, _| {
                                if let State::Rows(rows) = &mut grid.state {
                                    rows.dragging = false;
                                    rows.thumb_drag = None;
                                }
                            }),
                        )
                        .child(GridElement::new(cx.entity())),
                )
                .relative()
                .children(
                    self.reloading_since()
                        .map(|started| reload_note(started, palette)),
                )
                .children(self.edit_overlays(palette))
                .children(self.menu_overlay(palette, cx))
                .children(self.told_card(palette, cx)),
        }
    }
}

/// The selection as tab-separated lines, NULL as an empty field, and how
/// many values were cut; or how many selected rows are not held.
fn copied(rows: &Rows, selection: Selection, names: bool) -> Result<(String, u64), u64> {
    let columns = selection.columns(rows.columns.len());
    let missing = selection
        .rows()
        .filter(|row| rows.pages.row(*row).is_none())
        .count();
    if missing > 0 {
        return Err(u64::try_from(missing).unwrap_or(u64::MAX));
    }
    let mut text = String::new();
    let mut cut = 0;
    if names {
        let line: Vec<_> = columns
            .clone()
            .filter_map(|c| rows.columns.get(c))
            .map(|c| selection::field(&c.name))
            .collect();
        text.push_str(&line.join("\t"));
        text.push('\n');
    }
    for row in selection.rows() {
        let Some((page, within)) = rows.pages.row(row) else {
            continue;
        };
        for (i, column) in columns.clone().enumerate() {
            if i > 0 {
                text.push('\t');
            }
            if let Some(Cell::Text {
                text: value,
                cut: was_cut,
            }) = page.cell(within, column)
            {
                cut += u64::from(was_cut);
                text.push_str(&selection::field(value));
            }
        }
        text.push('\n');
    }
    if selection.is_one_cell() && !names {
        // One value pastes as itself, not as a line.
        text.pop();
    }
    Ok((text, cut))
}

/// The login may not do it: who it is, who could, and the two ways on.
fn not_allowed(
    failure: &Failure,
    refused: &Refused,
    palette: &Palette,
    cx: &Context<ResultGrid>,
) -> impl IntoElement {
    let owner = refused.owner.as_deref();
    let whose = owner.map_or_else(String::new, |owner| format!(" The owner is {owner}."));
    let copy = owner.map_or_else(
        || "Copy it for someone who can".to_owned(),
        |owner| format!("Copy it for {owner}"),
    );
    div()
        .debug_selector(|| "not-allowed".to_owned())
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(icon(Icon::Alert, ICON, palette.danger))
                .child(
                    div()
                        .semibold()
                        .text_color(rgb(palette.danger))
                        .child(format!("Not allowed: {}", failure.message)),
                ),
        )
        .child(div().text_color(rgb(palette.muted)).child(format!(
            "You are {}.{whose} The statement changed nothing.",
            refused.login
        )))
        .child(
            div()
                .flex()
                .gap(px(S2))
                .pt(px(S1))
                .child(
                    Button::new("copy-refused", copy)
                        .kind(Kind::Secondary)
                        .icon(Icon::Copy)
                        .render(palette)
                        .debug_selector(|| "copy-refused".to_owned())
                        .on_click(cx.listener(|grid, _, _, cx| {
                            if let Some(sql) = grid.asked() {
                                cx.write_to_clipboard(ClipboardItem::new_string(sql.to_owned()));
                            }
                        })),
                )
                .child(
                    Button::new("other-connection", "Use another connection")
                        .kind(Kind::Quiet)
                        .render(palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ResultEvent::OtherConnection))),
                ),
        )
}

/// The server's error as the boards set it: what and where in red, the
/// server's hint in its own words, then where it is marked.
fn failed(
    failure: &Failure,
    fixable: bool,
    palette: &Palette,
    cx: &Context<ResultGrid>,
) -> impl IntoElement {
    // What the edit is asked: the error, as the server put it.
    let fix: Box<str> = match &failure.hint {
        Some(hint) => format!("Fix this error: {} (hint: {hint})", failure.message),
        None => format!("Fix this error: {}", failure.message),
    }
    .into();
    let code = failure
        .code
        .as_ref()
        .map_or_default(|code| format!(" ({code})"));
    let place = failure
        .at
        .map_or_default(|at| format!(" · line {}, column {}", at.line, at.column));
    let headline = format!("ERROR: {}{code}{place}", failure.message);
    div()
        .p(px(S4))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .semibold()
                .text_color(rgb(palette.danger))
                .child(headline),
        )
        .children(failure.hint.as_ref().map(|hint| {
            div()
                .mono()
                // Shown text is owned by the element.
                .child(SharedString::from(format!("HINT: {hint}")))
        }))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(if failure.at.is_some() {
                    "The statement changed nothing. Its error is underlined in the editor."
                } else {
                    "The statement changed nothing."
                }),
        )
        .children(failure.meant.as_ref().map(|meant| {
            div().flex().child(
                Button::new("use-name", format!("Change it to {}", meant.right))
                    .small()
                    .render(palette)
                    .debug_selector(|| "use-name".to_owned())
                    .on_click(cx.listener(|grid, _, _, cx| {
                        // Pressed once: the name is right after.
                        if let State::Failed { failure, .. } = &mut grid.state
                            && let Some(meant) = failure.meant.take()
                        {
                            cx.emit(ResultEvent::UseName(meant));
                            cx.notify();
                        }
                    })),
            )
        }))
        .children(fixable.then(|| {
            div()
                .flex()
                .gap(px(S2))
                .child(
                    Button::new("fix-error", "Fix it")
                        .icon(Icon::Sparkle)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            // The event owns its words.
                            cx.emit(ResultEvent::FixError(fix.clone()));
                        })),
                )
                .child(
                    Button::new("explain-error", "Explain this error")
                        .kind(Kind::Quiet)
                        .small()
                        .render(palette)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ResultEvent::ExplainError))),
                )
        }))
}

/// A line of state over the empty result area.
fn notice() -> gpui::Div {
    div().p(px(S4)).flex().items_center().gap(px(S3))
}

/// Over the rows from before while the table is read again: how long
/// it has taken, and how to stop it.
fn reload_note(started: Instant, palette: &Palette) -> gpui::Div {
    div()
        .absolute()
        .top(px(S2))
        .right(px(S3))
        .px(px(S3))
        .py(px(S1))
        .flex()
        .items_center()
        .gap(px(TIGHT))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .shadow(popover_shadow(palette))
        .tabular()
        .child(
            div()
                .text_color(rgb(palette.muted))
                .child(format!("Loading… {}", seconds(started.elapsed()))),
        )
        .child(
            div()
                .id("reload-cancel")
                .debug_selector(|| "reload-cancel".to_owned())
                .flex()
                .items_center()
                .gap(px(TIGHT))
                .cursor_pointer()
                .text_color(rgb(palette.accent))
                .child("Cancel")
                .child(keys_chip("esc", palette, false))
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(crate::Cancel), cx);
                }),
        )
}

/// A running time in seconds with one decimal: it changes ten times a
/// second, so whole milliseconds would only blur.
fn seconds(took: Duration) -> String {
    let tenths = took.as_millis() / 100;
    format!("{}.{} s", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::{Placed, place, seconds};

    /// Scrolled so far that the first rows are let go, the columns stay
    /// as wide as they were.
    #[test]
    fn columns_stay_as_wide_once_the_first_rows_are_let_go() {
        use sequelizer_engine::result::{Page, ResultColumn};

        let page = |start: u64, text: &str| {
            Page::from_cells(start, 1, std::iter::repeat_n(Some(text), 256)).unwrap()
        };
        let first = page(0, "Twenty Three Letters Is");
        let budget = first.weight();
        let column = ResultColumn {
            name: "n".into(),
            type_name: "text".into(),
            numeric: false,
            from: None,
        };
        let mut rows = super::Rows::new(
            super::Source::Cursor,
            None,
            Box::new([column]),
            super::Pages::with_budget(first, Some(100_000), budget),
            std::time::Duration::ZERO,
            gpui::Task::ready(()),
        );
        let wide = super::element::whole_width(&rows);
        rows.pages.insert(100, page(25_600, "x"), &(25_600..25_640));
        assert!(rows.pages.row(0).is_none(), "the first rows were let go");
        assert_eq!(super::element::whole_width(&rows).to_bits(), wide.to_bits());
    }

    /// A page ends where its last row's key is: the next page starts
    /// after it, and a jump further on starts from the nearest page read
    /// before it, skipping only the rows between.
    #[test]
    fn a_page_starts_after_the_nearest_page_read_before_it() {
        use std::collections::BTreeMap;
        use std::sync::Arc;

        use crate::db::{RowKey, TableSource};
        use sequelizer_pg::keyset::KeyColumn;

        let mut keyset = super::Keyset {
            table: Arc::new(TableSource {
                dialect: sequelizer_engine::Dialect::Postgres,
                schema: "shop".into(),
                name: "orders".into(),
                key: RowKey {
                    columns: vec![KeyColumn {
                        name: "id".into(),
                        type_name: "bigint".into(),
                    }],
                },
                filters: Box::new([]),
                columns: None,
                members: Box::default(),
                order: None,
            }),
            key_at: Box::new([0]),
            estimate: 10_000,
            ends: BTreeMap::new(),
        };
        let at = |keyset: &super::Keyset, index| {
            let at = keyset.at(index, 2);
            (
                at.after.map(|key| key.join(",")),
                at.skip,
                at.start,
                at.count,
            )
        };
        // Nothing read yet: from the top, skipping the pages before.
        assert_eq!(at(&keyset, 0), (None, 0, 0, 256));
        assert_eq!(at(&keyset, 5), (None, 1_280, 1_280, 256));

        let last = |id: &str| {
            sequelizer_engine::result::Page::from_cells(0, 2, [Some(id), Some("x")]).unwrap()
        };
        keyset.ended(0, &last("256"));
        assert_eq!(at(&keyset, 1), (Some("256".to_owned()), 0, 256, 256));
        assert_eq!(at(&keyset, 4), (Some("256".to_owned()), 768, 1_024, 256));
        keyset.ended(3, &last("1024"));
        assert_eq!(at(&keyset, 4), (Some("1024".to_owned()), 0, 1_024, 256));
        assert_eq!(at(&keyset, 2), (Some("256".to_owned()), 256, 512, 256));
        // A page whose last key can't be sent back isn't a place to start.
        keyset.ended(
            1,
            &sequelizer_engine::result::Page::from_cells(0, 2, [None, Some("x")]).unwrap(),
        );
        assert_eq!(at(&keyset, 2), (Some("256".to_owned()), 256, 512, 256));
    }

    #[test]
    fn an_error_is_placed_by_bytes_on_the_editors_lines() {
        // The statement starts on line 3, column 5 of the editor.
        let sql = "SELECT 'café',\n  nope";
        let at = sql.find("nope").unwrap();
        assert_eq!(
            place(sql, at, (3, 5)),
            Some(Placed {
                offset: at,
                line: 4,
                column: 3,
            })
        );
        // On the statement's first line the column counts from its start.
        let first = "SELECT é, nope";
        let at = first.find("nope").unwrap();
        assert_eq!(
            place(first, at, (3, 5)).map(|p| (p.offset, p.line, p.column)),
            Some((at, 3, 15))
        );
        // A position past the text, or inside a letter, is nowhere.
        assert_eq!(place("SELECT", 99, (1, 1)), None);
        assert_eq!(place("é", 1, (1, 1)), None);
    }

    #[test]
    fn the_running_time_shows_tenths() {
        assert_eq!(seconds(std::time::Duration::from_millis(2_149)), "2.1 s");
        assert_eq!(seconds(std::time::Duration::from_millis(80)), "0.0 s");
    }
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
mod server_tests {
    //! The grid on a real server: `SEQUELIZER_PG_PORT=5517 cargo test -p
    //! sequelizer --features server-tests`.

    use std::time::{Duration, Instant};

    use gpui::{AppContext as _, Entity, TestAppContext};
    use sequelizer_engine::result::{Cell, Outcome};

    use super::{ResultGrid, State};
    use crate::db::server_tests::{target, wait};
    use crate::db::{Connection, Credentials, Password};
    use crate::io::Io;

    fn open(io: &Io) -> Connection {
        wait(Connection::open(
            io,
            target(),
            Credentials::password(Password::Given("sqz".into())),
        ))
        .unwrap()
    }

    /// Lets the grid's tasks run until `done` says so, for up to ten seconds.
    fn until(grid: &Entity<ResultGrid>, cx: &TestAppContext, done: impl Fn(&ResultGrid) -> bool) {
        let started = Instant::now();
        while !grid.read_with(cx, |grid, _| done(grid)) {
            assert!(started.elapsed() < Duration::from_secs(10), "timed out");
            // The test executor's clock moves only when told: a far page
            // waits for scrolling to settle on a timer.
            cx.executor().advance_clock(Duration::from_millis(20));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn cell(grid: &ResultGrid, row: u64) -> Option<String> {
        let State::Rows(rows) = &grid.state else {
            return None;
        };
        let (page, at) = rows.pages.row(row)?;
        match page.cell(at, 0)? {
            Cell::Text { text, .. } => Some(text.to_owned()),
            Cell::Null => None,
        }
    }

    fn backends(watcher: &Connection) -> String {
        let Outcome::Rows(open) = wait(watcher.run(
            "SELECT count(*) FROM pg_stat_activity WHERE application_name = 'sqz_grid_test'",
            1,
        ))
        .unwrap() else {
            panic!("no count");
        };
        let count = match open.first.cell(0, 0) {
            Some(Cell::Text { text, .. }) => text.to_owned(),
            other => panic!("{other:?}"),
        };
        wait(watcher.close_rows()).unwrap();
        count
    }

    /// Data pages through a table by its key, far ahead and back, counts
    /// it, and when the window moves to another database lets go of the
    /// connection, which then closes.
    #[gpui::test]
    fn a_table_is_browsed_by_key_and_let_go_when_the_database_changes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let io = Io::start().unwrap();
        let connection = open(&io);
        let watcher = open(&io);
        wait(connection.run(
            "SET application_name = 'sqz_grid_test'; \
             DROP TABLE IF EXISTS sqz_grid_keys; \
             CREATE TABLE sqz_grid_keys (id int PRIMARY KEY, n int); \
             INSERT INTO sqz_grid_keys SELECT g, g FROM generate_series(1, 3000) g",
            1,
        ))
        .unwrap();
        let read = wait(connection.table("public", "sqz_grid_keys"))
            .unwrap()
            .unwrap();
        let grid = cx.new(|cx| ResultGrid::new(cx));
        grid.update(cx, |grid, cx| {
            grid.browse(&connection, read.source().unwrap(), 3_000, cx);
        });
        until(&grid, cx, |grid| matches!(grid.state, State::Rows(_)));
        assert_eq!(
            grid.read_with(cx, |grid, _| cell(grid, 0)),
            Some("1".to_owned())
        );

        // Scrolled far ahead: the page there is read, skipping the rest.
        for (from, id) in [(2_000, "2001"), (300, "301")] {
            grid.update(cx, |grid, cx| {
                if let State::Rows(rows) = &mut grid.state {
                    rows.visible = from..from + 20;
                }
                grid.fetch_more(cx);
            });
            until(&grid, cx, |grid| cell(grid, from).is_some());
            assert_eq!(
                grid.read_with(cx, |grid, _| cell(grid, from)),
                Some(id.to_owned())
            );
        }

        grid.update(cx, ResultGrid::count);
        until(&grid, cx, |grid| {
            grid.summary()
                .is_some_and(|s| s.text.starts_with("3,000 rows"))
        });

        assert_eq!(backends(&watcher), "1");
        grid.update(cx, ResultGrid::switched);
        let summary = grid.read_with(cx, |grid, _| grid.summary().unwrap().text);
        assert!(
            summary.ends_with("released when the database changed"),
            "{summary}"
        );
        wait(watcher.run("DROP TABLE sqz_grid_keys", 1)).unwrap();
        drop(connection);
        // The grid held the last handle: the connection closes.
        let started = Instant::now();
        while backends(&watcher) != "0" {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "still connected"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The connection has one cursor: a result whose own is gone must not
    /// close the one another tab reads from, once it has been quiet a while.
    #[gpui::test]
    fn a_result_let_go_never_closes_anothers_cursor(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let io = Io::start().unwrap();
        let connection = open(&io);
        let many = "SELECT g FROM generate_series(1, 100000) g";
        let first = cx.new(|cx| ResultGrid::new(cx));
        let second = cx.new(|cx| ResultGrid::new(cx));
        first.update(cx, |grid, cx| grid.run(&connection, many, (1, 1), cx));
        until(&first, cx, |grid| matches!(grid.state, State::Rows(_)));
        first.update(cx, ResultGrid::release);
        second.update(cx, |grid, cx| grid.run(&connection, many, (1, 1), cx));
        until(&second, cx, |grid| matches!(grid.state, State::Rows(_)));
        first.update(cx, |grid, _| {
            if let State::Rows(rows) = &mut grid.state {
                rows.active = Instant::now().checked_sub(super::IDLE).unwrap();
            }
        });
        cx.executor().advance_clock(super::IDLE);
        cx.run_until_parked();
        let page = wait(connection.fetch(50_000, 1, 1)).unwrap();
        assert_eq!(page.rows(), 1, "the second still reads");
    }

    /// Read again through a filter, the rows from before stay (dimmed)
    /// while the new read runs; cancelled, they stay for good and say so,
    /// and the connection reads on as before.
    #[gpui::test]
    fn a_table_read_again_keeps_its_rows_until_the_new_ones_come(cx: &mut TestAppContext) {
        use crate::db::TableSource;
        use sequelizer_engine::filter::{Filter, Test};

        cx.executor().allow_parking();
        // The app's one runtime, where a cancel is sent from.
        cx.update(|cx| cx.set_global(Io::start().unwrap()));
        let connection = cx.read(|cx| open(cx.global::<Io>()));
        wait(connection.run(
            "DROP TABLE IF EXISTS sqz_grid_reload; \
             CREATE TABLE sqz_grid_reload (id int PRIMARY KEY, note text); \
             INSERT INTO sqz_grid_reload \
               SELECT g, md5(g::text) FROM generate_series(1, 400000) g",
            1,
        ))
        .unwrap();
        let read = wait(connection.table("public", "sqz_grid_reload"))
            .unwrap()
            .unwrap();
        let grid = cx.new(|cx| ResultGrid::new(cx));
        grid.update(cx, |grid, cx| {
            grid.browse(&connection, read.source().unwrap(), 400_000, cx);
        });
        until(&grid, cx, |grid| matches!(grid.state, State::Rows(_)));

        // A filter no row passes, on an unindexed column: a slow read.
        let slow = TableSource {
            filters: Box::new([Filter {
                column: "note".into(),
                type_name: "text".into(),
                test: Test::Contains("no such text anywhere".into()),
            }]),
            ..read.source().unwrap()
        };
        // On a busy Mac the cancel may come after the read has ended, which
        // says nothing of it: then from the start again.
        let cancelled = (0..10).any(|_| {
            grid.update(cx, |grid, cx| {
                grid.browse(&connection, read.source().unwrap(), 400_000, cx);
            });
            until(&grid, cx, |grid| {
                !grid.is_running() && cell(grid, 0).is_some()
            });
            let slow = slow.clone();
            grid.update(cx, |grid, cx| grid.browse(&connection, slow, 400_000, cx));
            grid.read_with(cx, |grid, _| {
                assert!(grid.is_running(), "reading again");
                assert_eq!(cell(grid, 0), Some("1".to_owned()), "the old rows stay");
            });
            grid.read_with(cx, |grid, cx| grid.cancel(&connection, cx));
            until(&grid, cx, |grid| !grid.is_running());
            let summary = grid.read_with(cx, |grid, _| grid.summary().unwrap().text);
            summary == "Cancelled: the rows from before are shown"
        });
        assert!(cancelled, "a cancel in time is said");
        assert_eq!(
            grid.read_with(cx, |grid, _| cell(grid, 0)),
            Some("1".to_owned())
        );

        // Read again to the end: the new rows replace the old.
        let narrow = TableSource {
            filters: Box::new([Filter {
                column: "id".into(),
                type_name: "integer".into(),
                test: Test::Above("399998".into()),
            }]),
            ..read.source().unwrap()
        };
        grid.update(cx, |grid, cx| grid.browse(&connection, narrow, 2, cx));
        until(&grid, cx, |grid| !grid.is_running());
        assert_eq!(
            grid.read_with(cx, |grid, _| cell(grid, 0)),
            Some("399999".to_owned())
        );
        wait(connection.run("DROP TABLE sqz_grid_reload", 1)).unwrap();
    }

    /// Edits made over a table's rows are written from the table's read
    /// and committed through the connection; a stale one is refused and
    /// changes nothing.
    #[gpui::test]
    fn edits_commit_through_the_connection(cx: &TestAppContext) {
        use sequelizer_engine::edit::{Edits, Refusal};

        use crate::db::{Applied, RowValue};

        cx.executor().allow_parking();
        let io = Io::start().unwrap();
        let connection = open(&io);
        wait(connection.run(
            "DROP TABLE IF EXISTS sqz_grid_edit; \
             CREATE TABLE sqz_grid_edit (id int PRIMARY KEY, note text); \
             INSERT INTO sqz_grid_edit VALUES (1, 'a'), (2, 'b')",
            1,
        ))
        .unwrap();
        let read = wait(connection.table("public", "sqz_grid_edit"))
            .unwrap()
            .unwrap();
        let mut edits = Edits::default();
        edits.set(&["1"], "note", Some("a"), Some("it's new"));
        edits.toggle_delete(&["2"]);
        let statements = read.statements(&edits).unwrap().unwrap();
        assert_eq!(
            wait(connection.apply_edits(statements)).unwrap(),
            Applied::Done { rows: 2 }
        );
        let table = std::sync::Arc::new(read.source().unwrap());
        let note = |id: &str| wait(connection.row_value(&table, Box::new([id.into()]), "note"));
        assert_eq!(note("1").unwrap(), RowValue::Text("it's new".to_owned()));
        assert_eq!(note("2").unwrap(), RowValue::Gone);

        // Edited from the value before the commit: someone changed it.
        let statements = read.statements(&edits).unwrap().unwrap();
        assert_eq!(
            wait(connection.apply_edits(statements)).unwrap(),
            Applied::Refused(Refusal::Stale { statement: 0 })
        );
        wait(connection.run("DROP TABLE sqz_grid_edit", 1)).unwrap();
        cx.run_until_parked();
    }
}
