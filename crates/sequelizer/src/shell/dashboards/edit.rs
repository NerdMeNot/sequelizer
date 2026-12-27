//! Changing a dashboard: each change is a new board over the one before,
//! kept only on Done. Tiles are dragged, stretched by a corner, or moved
//! with the arrows; nothing is read while they move.

use gpui::{
    App, Context, DragMoveEvent, Entity, Focusable as _, Pixels, Point, Subscription, Window,
    prelude::*, px,
};
use sequelizer_engine::chart::{Chart, Look, line_typed};
use sequelizer_engine::dashboard::grid::{self, Placed, Spot, Way};
use sequelizer_engine::dashboard::{Board, Fed, Shown, Shows, Tile, least};
use sequelizer_engine::filter::Family;
use sequelizer_engine::question::{Accepts, Blank};

use super::hears::{Could, could_be_on, filter_on, heard, read_by, time_of};
use super::side::Side;
use super::{Dashboards, DashboardsEvent, Open, Picking, Pop, TILES};
use crate::field::{FieldEvent, TextField};
use crate::shell::assistant::about::Onto;
use crate::shell::questions::sheet::Value;
use crate::shell::value::listing::{Listing, Other};
use crate::shell::value::{ValuePicked, ValuePicker};
use crate::units::index_of;

/// A row's height, and the space between tiles.
pub(super) const ROW: f32 = 48.;
pub(super) const GAP: f32 = 12.;
/// How near the page's edge a held tile scrolls it, and how far each time.
const EDGE: f32 = 24.;
const SCROLL: f32 = 10.;
/// The most changes Undo goes back through.
const PAST: usize = 100;

/// A box being typed in: its letters are one change, not one each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Typing {
    Board,
    Tab(u32),
    Tile(u32),
    Line(u32),
    Called(usize),
    Starts(usize),
}

/// Whose name is being typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Named {
    Board,
    Tab(u32),
}

/// What is held to be moved about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum What {
    Tile(u32),
    /// By its corner, to stretch it.
    Corner(u32),
    /// A question, or words, not on the dashboard yet.
    Question(i64),
    Heading,
    Text,
}

/// A tile held, where it is over the page, and the board if let go there.
pub(super) struct Held {
    pub what: What,
    /// Where in the tile it is held.
    grip: Point<Pixels>,
    /// The tile's top left, in the board's own measure.
    pub at: Point<Pixels>,
    /// A column's width, the space after it included.
    pub column: f32,
    /// The board if it were let go now, and the tile held on it.
    pub next: Option<(Board, u32)>,
}

pub(super) struct Edit {
    /// As it was kept: what Discard goes back to.
    was: Board,
    pub past: Vec<Board>,
    typing: Option<Typing>,
    pub picked: Option<u32>,
    pub held: Option<Held>,
    pub side: Side,
    /// Its name, or a page's, being typed.
    pub naming: Option<(Named, Entity<TextField>, Subscription)>,
    /// The questions made for it, gone with it or once taken off.
    made: Vec<i64>,
}

/// How Done went.
enum Done {
    Kept(i64),
    /// Another window kept it meanwhile, like this.
    Changed(Board),
}

const CHANGED: &str = "This dashboard was changed in another window since you began. Done keeps yours over it; Discard shows theirs.";

impl Edit {
    /// Whether `board` isn't as it was kept.
    pub fn differs(&self, board: &Board) -> bool {
        self.was != *board
    }

    fn of(board: Board) -> Self {
        Self {
            was: board,
            past: Vec::new(),
            typing: None,
            picked: None,
            held: None,
            side: Side::None,
            naming: None,
            made: Vec::new(),
        }
    }
}

impl Dashboards {
    // ---- Starting and ending ----

    pub(super) fn edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        if open.edit.is_none() {
            open.edit = Some(Box::new(Edit::of(open.board.clone()))); // what Discard goes back to
        }
        open.pop = None;
        // Changing the dashboard is of what is kept.
        let had = !std::mem::take(&mut open.changed).is_empty();
        self.focus.focus(window, cx);
        if had {
            self.redraw(cx);
            self.read(cx);
        }
        cx.notify();
    }

    /// One made from a table is open to be changed, over the questions
    /// `made` for it, and its answers are read.
    pub(super) fn edit_made(&mut self, made: Vec<i64>, cx: &Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let edit = Edit {
            made,
            ..Edit::of(open.board.clone()) // what Undo goes back to
        };
        open.edit = Some(Box::new(edit));
        // What they ask is read with the dashboards'.
        self.ask_store(
            |_, _| Ok(()),
            |view, _, cx| {
                view.redraw(cx);
                view.read(cx);
            },
            cx,
        );
    }

    /// "+": an empty one, its name ready to be typed; `question` is on it
    /// from the start.
    pub(in crate::shell) fn start_new(
        &mut self,
        question: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.must_finish(cx) {
            return;
        }
        let empty = Board::named("New dashboard");
        let left = self.open.replace(Open::new(None, empty));
        // One never kept has nothing to come back to.
        self.seen.extend(left.filter(|left| left.id.is_some()));
        self.edit(window, cx);
        self.open_adding(window, cx);
        if let Some(question) = question {
            self.add(What::Question(question), window, cx);
        }
        self.name_it(window, cx);
    }

    /// The name, to be typed over.
    pub(super) fn name_it(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let fresh = open.id.is_none();
        let Some(edit) = &mut open.edit else {
            return;
        };
        let name = if fresh { "" } else { &*open.board.name };
        let field = cx.new(|cx| TextField::new(name, cx).with_placeholder("New dashboard"));
        let events = cx.subscribe_in(
            &field,
            window,
            |view, field, event, window, cx| match event {
                FieldEvent::Changed => {
                    let typed = field.read(cx).text().trim().to_owned();
                    let name = if typed.is_empty() {
                        "New dashboard"
                    } else {
                        &typed
                    };
                    view.change(
                        |board| Board {
                            name: name.into(),
                            ..board
                        },
                        Some(Typing::Board),
                        cx,
                    );
                }
                FieldEvent::Submit => {
                    if let Some(edit) = view.edit_mut() {
                        edit.naming = None;
                    }
                    view.focus.focus(window, cx);
                    cx.notify();
                }
            },
        );
        field.read(cx).focus_handle(cx).focus(window, cx);
        edit.naming = Some((Named::Board, field, events));
        cx.notify();
    }

    /// Done: it is kept as it stands, and what isn't answered yet is read.
    pub(super) fn done(&self, cx: &Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let board = open.board.clone(); // the store's own copy
        let was = open.edit.as_ref().map(|edit| edit.was.clone()); // the same
        let id = open.id;
        self.keep(
            move |store, scope| {
                let Some(id) = id else {
                    return Ok(Done::Kept(store.add_dashboard(scope, &board)?));
                };
                // The store does one thing at a time: nothing comes between
                // this look and what is kept over it.
                let kept = store.dashboards(scope)?.into_iter().find(|d| d.id == id);
                if let (Some(kept), Some(was)) = (kept, was)
                    && kept.board != was
                    && kept.board != board
                {
                    return Ok(Done::Changed(kept.board));
                }
                store.save_dashboard(id, &board)?;
                Ok(Done::Kept(id))
            },
            move |view, done, cx| match done {
                Ok(Done::Changed(theirs)) => {
                    // Asked for again, it is kept over theirs; Discard goes
                    // back to theirs.
                    let open = view.open.as_mut().filter(|open| open.id == id);
                    if let Some(edit) = open.and_then(|open| open.edit.as_mut()) {
                        edit.was = theirs;
                        view.trouble(CHANGED.into());
                    }
                }
                Ok(Done::Kept(kept)) => {
                    if let Some(open) = view.open.as_mut().filter(|open| open.id == id) {
                        open.id = Some(kept);
                        let made = open.edit.take().map_or_default(|edit| edit.made);
                        // The page's own copy outlives this borrow.
                        let board = open.board.clone();
                        open.pop = None;
                        open.adding = None;
                        open.trouble = None;
                        if id.is_none() {
                            cx.emit(DashboardsEvent::NewOneIs(Some(kept)));
                        }
                        view.forget_made(made, &board, cx);
                    }
                    // One deleted meanwhile is gone, not brought back.
                    let list = std::mem::take(&mut view.list);
                    view.listed(list);
                    view.read(cx);
                }
                Err(reason) => view.trouble(reason),
            },
            cx,
        );
    }

    /// Discard: it is as it was kept; a new one is left.
    pub(super) fn discard(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(edit) = open.edit.take() else {
            return;
        };
        open.pop = None;
        open.adding = None;
        open.trouble = None;
        if open.id.is_none() {
            self.open = None;
            cx.emit(DashboardsEvent::NewOneIs(None));
            self.forget_made(edit.made, &Board::default(), cx);
        } else {
            open.board = edit.was;
            self.redraw(cx);
            self.read(cx);
        }
        cx.notify();
    }

    /// Esc: the innermost thing open, a tile held first.
    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        cx.notify();
        if open.pop.take().is_some() {
            return;
        }
        let Some(edit) = &mut open.edit else {
            if !self.close_adding(window, cx) {
                self.leave_full(window);
            }
            return;
        };
        if edit.held.take().is_some() {
            cx.stop_active_drag(window);
        } else if edit.naming.take().is_some() {
            self.focus.focus(window, cx);
        } else if edit.side.is_open() {
            edit.side = Side::None;
            self.focus.focus(window, cx);
        } else if edit.picked.take().is_none() {
            self.close_adding(window, cx);
        }
    }

    // ---- Changing it ----

    pub(super) fn edit_mut(&mut self) -> Option<&mut Edit> {
        self.open.as_mut()?.edit.as_deref_mut()
    }

    /// The board as `change` makes it, with the one before for Undo;
    /// letters typed in one box are one change.
    pub(super) fn change(
        &mut self,
        change: impl FnOnce(Board) -> Board,
        typing: Option<Typing>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(edit) = &mut open.edit else {
            return;
        };
        let next = change(open.board.clone()); // the one before stays for Undo
        if next == open.board {
            return;
        }
        let before = std::mem::replace(&mut open.board, next);
        if typing.is_none() || edit.typing != typing {
            edit.past.push(before);
            let more = edit.past.len().saturating_sub(PAST);
            edit.past.drain(..more);
        }
        edit.typing = typing;
        cx.notify();
    }

    pub(super) fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editing() {
            self.unput(cx);
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(edit) = &mut open.edit else {
            return;
        };
        let Some(before) = edit.past.pop() else {
            return;
        };
        open.board = before;
        open.pop = None;
        edit.typing = None;
        // Its boxes hold what was undone.
        edit.side = Side::None;
        edit.naming = None;
        let there = |id: &u32| open.board.tile(*id).is_some();
        edit.picked = edit.picked.filter(there);
        self.focus.focus(window, cx);
        self.redraw(cx);
        self.read(cx);
        cx.notify();
    }

    /// `board` with question `id` on page `tab`, drawn as it is.
    fn with(&self, board: Board, tab: u32, id: i64, cx: &App) -> Board {
        let chart = self.question(id, cx).map_or_default(|q| q.look.chart);
        board.with(tab, Shows::Question(Box::new(Shown::of(id))), chart)
    }

    /// The same, by a tile that is there.
    pub(super) fn with_by(
        &self,
        board: Board,
        tab: u32,
        id: i64,
        by: Option<(u32, Onto)>,
        cx: &App,
    ) -> Board {
        let chart = self.question(id, cx).map_or_default(|q| q.look.chart);
        match by {
            Some((tile, Onto::Instead)) => board.instead(tile, id, chart),
            Some((tile, Onto::Beside)) => board.beside(tile, id, chart),
            None => self.with(board, tab, id, cx),
        }
    }

    fn with_new(&self, board: Board, tab: u32, what: What, cx: &App) -> Board {
        match what {
            What::Question(id) => self.with(board, tab, id, cx),
            What::Heading => board.with(tab, Shows::Heading("Heading".into()), Chart::Table),
            What::Text => board.with(tab, Shows::Text("Text".into()), Chart::Table),
            What::Tile(_) | What::Corner(_) => board,
        }
    }

    /// Puts something new on it, where it first fits; a question already
    /// there is only shown.
    pub(super) fn add(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if let What::Question(id) = what
            && let Some(tile) = open.board.tile_of(id)
        {
            self.pick(Some(tile), cx);
            self.show_landed(tile, cx);
            return;
        }
        // The one before stays for Undo.
        let next = self.with_new(open.board.clone(), open.tab(), what, cx);
        self.put(next, what, window, cx);
    }

    /// A new tile is on the board: its question is read, its words are
    /// ready to be typed.
    fn put(&mut self, next: Board, what: What, window: &mut Window, cx: &mut Context<Self>) {
        let new = next.tiles.iter().map(|tile| tile.id).max();
        self.change(|_| next, None, cx);
        self.pick(new, cx);
        if let Some(new) = new {
            self.show_landed(new, cx);
        }
        match what {
            What::Question(_) => {
                // What it asks is read with the dashboards'.
                self.keep(
                    |_, _| Ok(()),
                    |view, _, cx| {
                        view.redraw(cx);
                        view.read(cx);
                    },
                    cx,
                );
            }
            What::Heading | What::Text => {
                if let Some(new) = new {
                    self.open_tile(new, window, cx);
                }
            }
            What::Tile(_) | What::Corner(_) => {}
        }
    }

    /// Picks a tile, on whichever page it is.
    pub(super) fn pick(&mut self, tile: Option<u32>, cx: &mut Context<Self>) {
        let on = |open: &Open| Some(open.board.tile(tile?)?.tab);
        if let Some(tab) = self.open.as_ref().and_then(on) {
            self.show_tab(tab, cx);
        }
        if let Some(edit) = self.edit_mut() {
            edit.picked = tile;
            // The side is the tile's that was picked.
            if edit.side.tile().is_some_and(|of| Some(of) != tile) {
                edit.side = Side::None;
            }
        }
        cx.notify();
    }

    /// Takes tile `id` off: at once while changing the dashboard, and
    /// kept at once from its menu otherwise.
    pub(super) fn take_off(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.editing() {
            self.change(|board| board.without(id), None, cx);
            self.pick(None, cx);
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let without = open.board.clone().without(id); // the page's next one
        self.save_shown(without, false, cx);
    }

    /// The least tile `id` takes, by what it shows.
    fn least_of(&self, board: &Board, id: u32, cx: &App) -> (u16, u16) {
        board.tile(id).map_or((2, 1), |tile| {
            let chart = tile
                .shown()
                .map_or_default(|shown| self.look_of(shown, cx).chart);
            least(&tile.shows, chart)
        })
    }

    /// The arrows: a step that way, or past the neighbour above or below.
    pub(super) fn step(&mut self, way: Way, cx: &mut Context<Self>) {
        self.rearrange(cx, |placed, id, _| grid::stepped(placed, id, way));
    }

    /// The arrows with shift: wider, narrower, taller, shorter.
    pub(super) fn stretch(&mut self, way: Way, cx: &mut Context<Self>) {
        self.rearrange(cx, |placed, id, least| {
            let (_, spot) = placed.iter().find(|(known, _)| *known == id)?;
            Some(grid::stretched(*spot, way, least))
        });
    }

    fn rearrange(
        &mut self,
        cx: &mut Context<Self>,
        to: impl FnOnce(&[Placed], u32, (u16, u16)) -> Option<Spot>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(id) = open.edit.as_ref().and_then(|edit| edit.picked) else {
            return;
        };
        let placed = open.board.placed(open.tab());
        let least = self.least_of(&open.board, id, cx);
        if let Some(spot) = to(&placed, id, least) {
            let next = grid::place(&placed, id, spot);
            self.change(|board| board.arranged(&next), None, cx);
        }
    }

    // ---- Dragging ----

    /// Something is taken hold of, `grip` from its top left.
    pub(super) fn hold(&mut self, what: What, grip: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_mut() else {
            return;
        };
        edit.held = Some(Held {
            what,
            grip,
            at: Point::default(),
            column: 0.,
            next: None,
        });
        if let What::Tile(id) | What::Corner(id) = what {
            self.pick(Some(id), cx);
        }
        cx.notify();
    }

    /// The thing held moved: the board makes room where it is.
    pub(super) fn held_over(&mut self, event: &DragMoveEvent<What>, cx: &mut Context<Self>) {
        let pointer = event.event.position;
        self.scroll_along(pointer);
        let Some(open) = &self.open else {
            return;
        };
        let Some(held) = open.edit.as_ref().and_then(|edit| edit.held.as_ref()) else {
            return;
        };
        let what = held.what;
        let tab = open.tab();
        let over = pointer - event.bounds.origin;
        let at = over - held.grip;
        // The board is one gap wider than its last column.
        let column = (f32::from(event.bounds.size.width) / f32::from(grid::COLUMNS)).max(1.);
        let step = |value: Pixels, unit: f32| {
            u16::try_from(index_of(f32::from(value) / unit + 0.5, 4_000)).unwrap_or(0)
        };
        let next = match what {
            What::Tile(id) => open.board.tile(id).map(|tile| {
                let spot = Spot {
                    x: step(at.x, column).min(grid::COLUMNS.saturating_sub(tile.spot.w)),
                    y: step(at.y, ROW + GAP),
                    ..tile.spot
                };
                (id, spot, open.board.clone())
            }),
            What::Corner(id) => open.board.tile(id).map(|tile| {
                let (w, h) = self.least_of(&open.board, id, cx);
                let Spot { x, y, .. } = tile.spot;
                let spot = Spot {
                    w: step(over.x, column)
                        .saturating_sub(x)
                        .max(w)
                        .min(grid::COLUMNS.saturating_sub(x)),
                    h: step(over.y, ROW + GAP).saturating_sub(y).max(h),
                    ..tile.spot
                };
                (id, spot, open.board.clone())
            }),
            // Not over the board yet, which its list is beside.
            What::Question(_) | What::Heading | What::Text
                if over.x < px(0.) || over.x > event.bounds.size.width =>
            {
                None
            }
            What::Question(_) | What::Heading | What::Text => {
                let id = open.board.next_id();
                let board = self.with_new(open.board.clone(), tab, what, cx);
                let spot = board.tile(id).map(|tile| Spot {
                    x: step(at.x, column).min(grid::COLUMNS.saturating_sub(tile.spot.w)),
                    y: step(at.y, ROW + GAP),
                    ..tile.spot
                });
                spot.map(|spot| (id, spot, board))
            }
        };
        let next = next.map(|(id, spot, board)| {
            let placed = grid::place(&board.placed(tab), id, spot);
            (board.arranged(&placed), id)
        });
        if let Some(held) = self.edit_mut().and_then(|edit| edit.held.as_mut()) {
            held.at = at;
            held.column = column;
            held.next = next;
        }
        cx.notify();
    }

    /// Near the top or the bottom, the page scrolls under what is held.
    fn scroll_along(&self, pointer: Point<Pixels>) {
        let page = self.scroll.bounds();
        let by = if pointer.y > page.bottom() - px(EDGE) {
            -SCROLL
        } else if pointer.y < page.top() + px(EDGE) {
            SCROLL
        } else {
            return;
        };
        let now = self.scroll.offset();
        let y = (now.y + px(by)).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(Point { y, ..now });
    }

    /// Let go: the board is as it was shown.
    pub(super) fn dropped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.edit_mut().and_then(|edit| edit.held.take());
        let Some(Held { what, next, .. }) = held else {
            return;
        };
        if let Some((next, _)) = next {
            match what {
                What::Tile(_) | What::Corner(_) => self.change(|_| next, None, cx),
                What::Question(_) | What::Heading | What::Text => self.put(next, what, window, cx),
            }
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Let go outside the page: it is as it was.
    pub(super) fn let_go(&mut self, cx: &App) {
        if !cx.has_active_drag()
            && let Some(edit) = self.edit_mut()
        {
            edit.held = None;
        }
    }

    // ---- Filters' values ----

    /// Opens the panel for a filter: the dashboard's, or tile `tile`'s own.
    pub(super) fn pick_value(
        &mut self,
        tile: Option<u32>,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let found = match tile {
            None => {
                let filter = open.board.filters.iter().find(|f| *f.name == *name);
                filter.map(|filter| (filter.clone(), open.values.of(filter)))
            }
            Some(id) => open
                .board
                .tile(id)
                .and_then(|tile| self.sheet_on(open, tile.id, cx))
                .and_then(|sheet| {
                    let blank = sheet.blank(name)?;
                    Some((blank.clone(), sheet.value(blank)))
                }),
        };
        // The panel outlives a change to the filter.
        let Some((blank, value)) = found else {
            return;
        };
        let connection = self.reader.read(cx).window().cloned();
        let listing = self.listing(open, &blank, cx);
        let at = (&*self.source.catalog, connection.as_ref());
        let picker = cx.new(|cx| {
            let picker = ValuePicker::new(blank, &value, at, listing, window, cx);
            // What a tile keeps for itself is only ever picked.
            if tile.is_none() {
                picker.may_leave_out()
            } else {
                picker
            }
        });
        let events = cx.subscribe(&picker, |view, _, ValuePicked(value), cx| {
            view.value_picked(value, cx);
        });
        if let Some(open) = &mut self.open {
            open.pop = Some(Pop::Value(Picking {
                tile,
                blank: name.into(),
                picker,
                _events: events,
            }));
        }
        cx.notify();
    }

    /// The list of `blank`'s values, counted in the rows the page's tiles
    /// read, as its other filters are.
    fn listing(&self, open: &Open, blank: &Blank, cx: &Context<Self>) -> Option<Listing> {
        let shown = || open.board.on(open.tab()).filter_map(Tile::shown);
        let reads: Vec<_> = shown()
            .filter_map(|shown| Some(read_by(self.asks_of(shown.question)?, &self.source)))
            .collect();
        let others = open.board.filters.iter();
        let others: Vec<Other<'_>> = others
            .filter(|other| other.name != blank.name)
            .map(|other| Other {
                filter: other,
                value: open.values.of(other),
                times: shown()
                    .filter_map(|shown| match shown.told(&other.name)?? {
                        Fed::Column(column) => Some(&**column),
                        Fed::Until(_) | Fed::Blank(_) => None,
                    })
                    .collect(),
            })
            .collect();
        let reader = &self.reader;
        let gently = !reader.read(cx).is_unprotected();
        Listing::new(
            blank,
            &reads,
            &others,
            &self.source,
            (reader.downgrade(), gently),
        )
    }

    /// The filter holds this now; only the tiles it reaches are read.
    fn value_picked(&mut self, value: &Value, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(Pop::Value(picking)) = open.pop.take() else {
            return;
        };
        match picking.tile {
            // The page's own copy.
            None => open.values.set(&picking.blank, value.clone()),
            Some(tile) => {
                let (blank, values) = (picking.blank, value.all().to_vec());
                self.change(
                    |board| {
                        board.changing(tile, |mut shown| {
                            shown.values.retain(|(known, _)| *known != blank);
                            shown.values.push((blank, values));
                            shown
                        })
                    },
                    None,
                    cx,
                );
            }
        }
        self.read(cx);
        cx.notify();
    }

    /// The line on a tile, as typed; half typed, it stays as it was.
    pub(super) fn line_typed(&mut self, tile: u32, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        let line = if text.is_empty() {
            None
        } else {
            let Some(line) = line_typed(text) else {
                return;
            };
            Some(line)
        };
        self.change_look(
            tile,
            |look| Look { line, ..look },
            Some(Typing::Line(tile)),
            cx,
        );
    }

    /// Draws tile `tile` another way, here only.
    pub(super) fn change_look(
        &mut self,
        tile: u32,
        change: impl FnOnce(Look) -> Look,
        typing: Option<Typing>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(shown) = open.board.tile(tile).and_then(|tile| tile.shown()) else {
            return;
        };
        let look = change(self.look_of(shown, cx));
        let floor = |board: Board| {
            // A chart may need more room than a figure had.
            let Some(tile) = board.tile(tile) else {
                return board;
            };
            let spot = tile.spot.within(least(&tile.shows, look.chart));
            let (id, placed) = (tile.id, board.placed(tile.tab));
            board.arranged(&grid::place(&placed, id, spot))
        };
        let kept = look.clone(); // the board's own; the floor reads it too
        self.change(
            |board| {
                floor(board.changing(tile, |shown| Shown {
                    look: Some(kept),
                    ..shown
                }))
            },
            typing,
            cx,
        );
        self.redraw(cx);
        cx.notify();
    }

    /// Which tiles listen to filter `name`, of those that ask something.
    pub(super) fn listening(&self, open: &Open, name: &str) -> (usize, usize) {
        let Some(filter) = open.board.filters.iter().find(|f| *f.name == *name) else {
            return (0, 0);
        };
        let shown = || open.board.tiles.iter().filter_map(|tile| tile.shown());
        let listens = |shown: &&Shown| {
            let asks = self.asks_of(shown.question);
            asks.is_some_and(|asks| heard(filter, shown, asks, &self.source).is_some())
        };
        (shown().filter(listens).count(), shown().count())
    }

    /// The blanks the tiles' questions have that no filter of the
    /// dashboard is yet, each with on how many tiles it is.
    pub(super) fn could_filter(&self, open: &Open) -> Vec<(&Blank, usize)> {
        let mut found: Vec<(&Blank, usize)> = Vec::new();
        let shown = open.board.tiles.iter().filter_map(|tile| tile.shown());
        for asks in shown.filter_map(|shown| self.asks_of(shown.question)) {
            for blank in asks.blanks.iter().filter(|blank| blank.changes) {
                if open.board.filters.iter().any(|f| f.name == blank.name) {
                    continue;
                }
                match found.iter_mut().find(|(known, _)| known.name == blank.name) {
                    Some((_, tiles)) => *tiles += 1,
                    None => found.push((blank, 1)),
                }
            }
        }
        found.sort_by_key(|(_, tiles)| std::cmp::Reverse(*tiles));
        found
    }

    /// Adds a filter: one its tiles have, or a new one of a kind.
    pub(super) fn add_filter(
        &mut self,
        name: Option<&str>,
        accepts: Accepts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        let Some(open) = &self.open else {
            return;
        };
        let known = name.and_then(|name| {
            let found = self.could_filter(open).into_iter();
            found
                .map(|(blank, _)| blank)
                .find(|blank| *blank.name == *name)
        });
        let filter = known.map_or_else(
            || {
                let base = match accepts {
                    Accepts::Date => "since",
                    Accepts::List => "choice",
                    Accepts::Text | Accepts::Number => "value",
                };
                let taken = |tried: &str| open.board.filters.iter().any(|f| *f.name == *tried);
                Blank {
                    accepts,
                    may_be_empty: true,
                    ..Blank::named(&sequelizer_sql::blanks::numbered(base, taken))
                }
            },
            |blank| Blank {
                may_be_empty: true,
                changes: true,
                ..blank.clone() // the dashboard's own
            },
        );
        // A new day is each answer's own: the times it is gathered by.
        let days = if known_to_none(name, accepts) {
            let tiles = open.board.tiles.iter();
            let day = |tile: &Tile| {
                let asks = self.asks_of(tile.shown()?.question)?;
                Some((tile.id, time_of(asks, &self.source)?))
            };
            tiles.filter_map(day).collect()
        } else {
            Vec::new()
        };
        self.with_filter(filter, days, window, cx);
    }

    /// Adds a filter on a column the tiles read; each tile that has it, or
    /// a key it shares, hears it.
    pub(super) fn add_filter_on(
        &mut self,
        source: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else {
            return;
        };
        open.pop = None;
        let Some(open) = &self.open else {
            return;
        };
        let could = self.could_filter_on(open);
        let Some(could) = could.iter().find(|could| *could.source == *source) else {
            return;
        };
        let taken = |tried: &str| open.board.filters.iter().any(|f| *f.name == *tried);
        let filter = filter_on(could);
        let name = sequelizer_sql::blanks::numbered(&filter.name, taken);
        let filter = Blank {
            name: name.into(),
            ..filter
        };
        let days = if could.family == Family::Time {
            let reads = |tile: &&Tile| {
                let asks = tile.shown().and_then(|shown| self.asks_of(shown.question));
                asks.is_some_and(|asks| {
                    let reads = read_by(asks, &self.source);
                    let catalog = &self.source.catalog;
                    super::hears::reach(&reads, catalog, source, false).is_some()
                })
            };
            let tiles = open.board.tiles.iter().filter(reads);
            tiles.map(|tile| (tile.id, source.into())).collect()
        } else {
            Vec::new()
        };
        self.with_filter(filter, days, window, cx);
    }

    /// The columns a new filter could be on.
    pub(super) fn could_filter_on(&self, open: &Open) -> Vec<Could> {
        let shown = open.board.tiles.iter().filter_map(|tile| tile.shown());
        let asks = shown.filter_map(|shown| self.asks_of(shown.question));
        let tiles: Vec<_> = asks.map(|asks| read_by(asks, &self.source)).collect();
        could_be_on(&tiles, &self.source.catalog)
    }

    /// The board with `filter` more, held to these columns on these tiles.
    fn with_filter(
        &mut self,
        filter: Blank,
        columns: Vec<(u32, Box<str>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let at = open.board.filters.len();
        self.change(
            |board| {
                let mut board = columns.into_iter().fold(board, |board, (tile, column)| {
                    board.changing(tile, |shown| {
                        shown.filling(&filter.name, Some(Fed::Column(column)))
                    })
                });
                board.filters.push(filter);
                board
            },
            None,
            cx,
        );
        self.open_filter(at, window, cx);
        self.read(cx);
    }

    /// "Add": the filters there could be, with a box to find one.
    pub(super) fn open_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let find = cx.new(|cx| {
            TextField::new("", cx)
                .frameless()
                .with_placeholder("Find a filter or a column")
        });
        let events = cx.subscribe(&find, |_, _, _: &FieldEvent, cx| cx.notify());
        find.read(cx).focus_handle(cx).focus(window, cx);
        if let Some(open) = &mut self.open {
            open.pop = Some(Pop::Add {
                find,
                _events: events,
            });
        }
        cx.notify();
    }

    /// The tiles have the keyboard: their key context.
    pub(super) fn tiles_context() -> &'static str {
        TILES
    }
}

/// Whether a filter asked for is a new date, not one the tiles have.
const fn known_to_none(name: Option<&str>, accepts: Accepts) -> bool {
    name.is_none() && matches!(accepts, Accepts::Date)
}
