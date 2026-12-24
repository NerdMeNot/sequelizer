//! ⌘P, "go to anything": one box that searches every schema's objects,
//! every table's columns and every view's definition, and opens what is
//! picked. With nothing typed it lists the pinned and the recently opened.
//!
//! ⌘K is the same box for doing things: the window's commands with their
//! keys, statements run lately (searched in history as typing pauses),
//! objects, and asking the assistant once there is one.
//!
//! Objects and columns are the explorer's: its listing and the editor's
//! catalog, both read once per connection, matched here as you type with
//! no round trip. Only view definitions are asked of the server, once
//! typing pauses, at most twenty.

use std::ops::Range;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    Action, AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    IntoElement, KeyBinding, ParentElement, Render, ScrollHandle, SharedString, Styled, StyledText,
    Subscription, Task, Window, actions, div, prelude::*, px, rgb,
};
use sequelizer_context::Catalog;
use sequelizer_engine::search::{self, Hit};
use sequelizer_engine::{Listing, ObjectKind};
use sequelizer_store::{HistoryEntry, Pin, SavedConnection, Scope};

use super::explorer::{Explorer, letter, mark};
use super::saved::{SavedList, first_line};
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::shortcuts;
use crate::theme::size::{ICON_SMALL, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::{icon, keys_chip, popover_shadow};
use crate::units;

actions!(finder, [Up, Down, Pick, PickBeside, Close]);

const CONTEXT: &str = "Finder";

/// The finder's keys. Bound after the text field's own, so Up, Down and
/// Return act on the results while typing.
pub fn bind_keys(cx: &mut App) {
    let typing = Some("Finder > TextField");
    let list = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", Up, typing),
        KeyBinding::new("down", Down, typing),
        KeyBinding::new("enter", Pick, typing),
        KeyBinding::new("cmd-enter", PickBeside, typing),
        KeyBinding::new("escape", Close, typing),
        KeyBinding::new("escape", Close, list),
    ]);
}

/// Objects of one kind listed before "and N more".
const PER_KIND: usize = 6;
/// Columns listed.
const COLUMNS: usize = 8;
/// Objects scored before grouping.
const SEARCHED: usize = 200;
/// Typing must pause this long before view definitions are searched.
const PAUSE: Duration = Duration::from_millis(250);
/// View definitions are searched for at least this many characters.
const MENTION_FROM: usize = 3;
const ROW: f32 = 26.;
/// Statements from history ⌘K lists.
const RECALLED: usize = 5;
/// Objects ⌘K lists: it is for doing, ⌘P for finding.
const OBJECTS: usize = 5;
/// Saved SQL listed in ⌘P at most.
const SAVED: usize = 5;
/// Saved connections ⌘P lists at most.
const PLACES: usize = 4;
/// Open tabs ⌘O lists at most.
const TABS: usize = 4;
/// Tables on each other environment ⌘P lists at most.
const ELSEWHERE: u32 = 3;
/// Tables on other environments are searched for at least this many
/// characters.
const ELSEWHERE_FROM: usize = 2;
/// Commands ⌘K lists with nothing typed, so the statements run lately
/// show without scrolling; typing finds the rest.
const FIRST_COMMANDS: usize = 6;

/// What the box is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    /// ⌘P: go to an object.
    Go,
    /// ⌘K: run a command, recall a statement, or open an object.
    Commands,
}

/// One of ⌘K's commands: its name, what it does, and its keys.
struct Command {
    label: &'static str,
    action: Box<dyn Action>,
    keys: Option<SharedString>,
}

/// What the finder asks of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FinderEvent {
    /// Open this object: in the preview tab, or a tab of its own beside.
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
        beside: bool,
    },
    /// The text changed: search view definitions once it pauses.
    Typed,
    /// Do ⌘K's command at this index of [`Finder::command`].
    Command(usize),
    /// Open this saved SQL.
    OpenSaved(i64),
    /// Open this statement from history in a new tab.
    Recall(Box<str>),
    /// Ask the assistant this (or open it, when nothing was typed).
    Ask(Box<str>),
    /// Open (or bring forward) this saved connection's window.
    GoTo(i64),
    /// Show tab `number` in the window `window` (by its id).
    GoToTab {
        window: u64,
        number: u32,
    },
    /// Open this table in that saved connection's window.
    GoToTable {
        id: i64,
        schema: Box<str>,
        name: Box<str>,
    },
    Closed,
}

/// A saved connection ⌘P can go to.
#[derive(Debug)]
pub(super) struct Place {
    pub(super) saved: SavedConnection,
    /// It has a window open.
    pub(super) window: bool,
    /// It is this window's.
    pub(super) here: bool,
}

/// A query tab open in some window, that ⌘O can show.
#[derive(Debug)]
pub(super) struct OpenTab {
    /// Its window, by the window's id.
    pub(super) window: u64,
    /// It is in this window.
    pub(super) here: bool,
    pub(super) number: u32,
    pub(super) title: SharedString,
    /// Its SQL's first line that isn't a comment.
    pub(super) line: SharedString,
    /// Its SQL, lowercased and cut to its first 4 KB, to look in.
    pub(super) text: Box<str>,
    /// Whose window: its environment ("staging"), or its connection.
    pub(super) place: SharedString,
}

/// Tables on this database's other environments whose names hold what
/// was typed: by place, from their cached catalogs.
#[derive(Debug, Default)]
struct Elsewhere {
    query: String,
    found: Vec<(usize, Box<str>, Box<str>)>,
}

/// One line of the results.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Line {
    Caption(SharedString),
    Note(SharedString),
    /// An object, by its index in the listing.
    Object(usize),
    /// A column, by its table's index in the catalog and its own.
    Column {
        table: usize,
        column: usize,
    },
    /// One of ⌘K's commands, by its index.
    Command(usize),
    /// A statement from history, by its index in what was recalled.
    Recall(usize),
    /// Ask the assistant what was typed.
    Ask,
    /// Saved SQL, by its index in the Saved list.
    Saved(usize),
    /// A saved connection, by its index in the places.
    Place(usize),
    /// A table on another environment, by its index in what was found.
    Elsewhere(usize),
    /// A query tab open in some window, by its index in the open tabs.
    Tab(usize),
}

impl Line {
    const fn pickable(&self) -> bool {
        matches!(
            self,
            Self::Object(_)
                | Self::Column { .. }
                | Self::Command(_)
                | Self::Recall(_)
                | Self::Saved(_)
                | Self::Place(_)
                | Self::Elsewhere(_)
                | Self::Tab(_)
                | Self::Ask
        )
    }
}

/// Statements from history that hold what was typed.
#[derive(Debug, Default)]
struct Recalled {
    query: String,
    entries: Vec<HistoryEntry>,
}

/// Views whose definitions mention `query`, as listing indices.
#[derive(Debug, Default)]
struct Mentions {
    query: String,
    found: Vec<usize>,
}

pub(super) struct Finder {
    appearance: Appearance,
    mode: Mode,
    /// ⌘K's commands, with their keys read when it opens.
    commands: Vec<Command>,
    /// AI is on here: its commands and asking are offered.
    asks: bool,
    recalled: Recalled,
    /// The pending search of history; replacing it drops it.
    recalling: Option<Task<()>>,
    focus: FocusHandle,
    field: Entity<TextField>,
    explorer: Entity<Explorer>,
    /// Saved SQL, searched by name; set once the shell has made the list.
    saved: Option<Entity<SavedList>>,
    lines: Vec<Line>,
    selected: Option<usize>,
    mentions: Mentions,
    /// The pending search of view definitions; replacing it drops it.
    searching: Option<Task<()>>,
    /// Every saved connection, read as ⌘P opens.
    places: Vec<Place>,
    /// The query tabs open in every window, read as ⌘O opens.
    tabs: Vec<OpenTab>,
    elsewhere: Elsewhere,
    /// The pending search of other environments; replacing it drops it.
    looking: Option<Task<()>>,
    scroll: ScrollHandle,
    _field_events: Subscription,
}

impl EventEmitter<FinderEvent> for Finder {}

impl Focusable for Finder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Finder {
    pub(super) fn new(
        explorer: Entity<Explorer>,
        appearance: Appearance,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut field =
                TextField::new("", cx).with_placeholder("Go to a table, view, function, column…");
            field.set_appearance(appearance, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |finder, _, event, _, cx| match event {
            FieldEvent::Changed => {
                finder.refresh(cx);
                cx.emit(FinderEvent::Typed);
            }
            FieldEvent::Submit => finder.pick(false, cx),
        });
        Self {
            appearance,
            mode: Mode::Go,
            commands: Vec::new(),
            asks: false,
            recalled: Recalled::default(),
            recalling: None,
            focus: cx.focus_handle(),
            field,
            explorer,
            saved: None,
            lines: Vec::new(),
            selected: None,
            mentions: Mentions::default(),
            searching: None,
            places: Vec::new(),
            tabs: Vec::new(),
            elsewhere: Elsewhere::default(),
            looking: None,
            scroll: ScrollHandle::new(),
            _field_events: events,
        }
    }

    /// Opened again for `mode`, with `text` typed.
    pub(super) fn open(
        &mut self,
        text: &str,
        mode: Mode,
        asks: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        self.asks = asks;
        self.mentions = Mentions::default();
        self.searching = None;
        self.elsewhere = Elsewhere::default();
        self.looking = None;
        self.recalling = None;
        self.recalled = Recalled::default();
        self.commands = match mode {
            Mode::Go => Vec::new(),
            Mode::Commands => shortcuts::commands()
                .into_iter()
                .filter(|(_, action)| self.asks || !shortcuts::is_ai(action.as_ref()))
                .map(|(label, action)| {
                    let keys = shortcuts::chords(action.as_ref(), cx)
                        .into_iter()
                        .next()
                        .map(SharedString::from);
                    Command {
                        label,
                        action,
                        keys,
                    }
                })
                .collect(),
        };
        let placeholder = match mode {
            Mode::Go => "Go to a table, view, column, or another connection…",
            Mode::Commands => "Run a command, find a statement you ran, open an object…",
        };
        self.field.update(cx, |field, cx| {
            field.set_placeholder(placeholder);
            field.set_text(text, cx);
        });
        self.refresh(cx);
        self.field.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Every saved connection, to go to; read as ⌘P opens.
    pub(super) fn set_places(&mut self, places: Vec<Place>, cx: &mut Context<Self>) {
        self.places = places;
        // What was typed before they were read is looked for now.
        self.search_elsewhere(cx);
        self.refresh(cx);
    }

    /// The query tabs open in every window, to show; read as ⌘O opens.
    pub(super) fn set_tabs(&mut self, tabs: Vec<OpenTab>, cx: &mut Context<Self>) {
        self.tabs = tabs;
        self.refresh(cx);
        self.dev_pick_tab(cx);
    }

    /// `SEQUELIZER_DEV_FIND_TAB=<n>`: picks the nth open tab listed (from
    /// 1). For development, never in normal use.
    fn dev_pick_tab(&mut self, cx: &mut Context<Self>) {
        let Some(n) = std::env::var("SEQUELIZER_DEV_FIND_TAB")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        let at = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| matches!(line, Line::Tab(_)))
            .nth(n.saturating_sub(1))
            .map(|(at, _)| at);
        if let Some(at) = at {
            self.pick_line(at, cx);
        }
    }

    /// The saved connection `id`, if ⌘P read it.
    pub(super) fn place(&self, id: i64) -> Option<&SavedConnection> {
        self.places
            .iter()
            .map(|p| &p.saved)
            .find(|saved| saved.id == id)
    }

    /// Looks for what is typed among the tables cached for this
    /// database's other environments, once typing pauses. Nothing
    /// connects: the store has their catalogs from when they were open.
    pub(super) fn search_elsewhere(&mut self, cx: &Context<Self>) {
        if self.mode != Mode::Go {
            return;
        }
        let query = self.query(cx);
        let (scope, name) = search::split(&query);
        let here = self
            .places
            .iter()
            .find(|p| p.here)
            .map(|p| p.saved.group.id);
        if scope.is_some() || name.chars().count() < ELSEWHERE_FROM || here.is_none() {
            self.looking = None;
            return;
        }
        // The store job's own copies: where to look, and for what.
        let others: Vec<(usize, Box<str>, Box<str>)> = self
            .places
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.here && Some(p.saved.group.id) == here)
            .map(|(at, p)| (at, p.saved.name.clone(), p.saved.database.clone()))
            .collect();
        let needle: Box<str> = name.into();
        let timer = cx.background_executor().timer(PAUSE);
        let asked = cx.global::<Local>().ask(move |store| {
            others
                .iter()
                .flat_map(|(at, connection, database)| {
                    let scope = Scope {
                        connection,
                        database,
                    };
                    // A catalog that can't be read finds nothing there.
                    store
                        .cached_tables_named(scope, &needle, ELSEWHERE)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(schema, table)| (*at, schema, table))
                })
                .collect::<Vec<_>>()
        });
        self.looking = Some(cx.spawn(async move |finder, cx| {
            timer.await;
            let Some(found) = asked.await else {
                return;
            };
            finder
                .update(cx, |finder, cx| {
                    finder.elsewhere = Elsewhere { query, found };
                    finder.refresh(cx);
                    finder.dev_pick_elsewhere(cx);
                })
                .ok();
        }));
    }

    /// `SEQUELIZER_DEV_FIND_ELSEWHERE=<n>`: picks the nth table found on
    /// another environment (from 1) once found. For development, never in
    /// normal use.
    fn dev_pick_elsewhere(&mut self, cx: &mut Context<Self>) {
        let Some(n) = std::env::var("SEQUELIZER_DEV_FIND_ELSEWHERE")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        let at = self
            .lines
            .iter()
            .position(|line| *line == Line::Elsewhere(n.saturating_sub(1)));
        if let Some(at) = at {
            self.pick_line(at, cx);
        }
    }

    /// Searches this saved SQL too.
    pub(super) fn search_saved(&mut self, list: Entity<SavedList>) {
        self.saved = Some(list);
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.field
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    fn query(&self, cx: &App) -> String {
        // The finder's own copy: the field changes as the person types.
        self.field.read(cx).text().trim().to_owned()
    }

    /// The results for what is typed now.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let explorer = self.explorer.read(cx);
        let lines = match self.mode {
            Mode::Go => {
                let mentions = if self.mentions.query == query {
                    &self.mentions.found[..]
                } else {
                    &[]
                };
                let here = results(
                    explorer.listing(),
                    explorer.catalog(),
                    explorer.pins(),
                    explorer.recent(),
                    &query,
                    mentions,
                );
                let saved = self.saved.as_ref().map_or_else(Vec::new, |saved| {
                    let names: Vec<&str> =
                        saved.read(cx).entries().iter().map(|s| &*s.name).collect();
                    saved_lines(&names, &query)
                });
                let elsewhere = if self.elsewhere.query == query {
                    elsewhere_lines(self.elsewhere.found.len())
                } else {
                    Vec::new()
                };
                let more: Vec<Line> = saved
                    .into_iter()
                    .chain(place_lines(&self.places, &query))
                    .chain(elsewhere)
                    .chain(tab_lines(&self.tabs, &query))
                    .collect();
                // "Nothing matches" is said only when nothing does.
                let here = if here.iter().any(Line::pickable) || more.is_empty() {
                    here
                } else {
                    Vec::new()
                };
                here.into_iter().chain(more).collect()
            }
            Mode::Commands => {
                let labels: Vec<&str> = self.commands.iter().map(|c| c.label).collect();
                let recalled = if self.recalled.query == query {
                    self.recalled.entries.len()
                } else {
                    0
                };
                command_lines(&labels, recalled, explorer.listing(), &query, self.asks)
            }
        };
        self.selected = lines.iter().position(Line::pickable);
        self.lines = lines;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    /// The command at `index` of ⌘K's list.
    pub(super) fn command(&self, index: usize) -> Option<&dyn Action> {
        self.commands.get(index).map(|c| c.action.as_ref())
    }

    /// Looks in this connection's history for statements holding what is
    /// typed (the newest, with nothing typed), once typing pauses.
    pub(super) fn recall(&mut self, scope: Scope<'_>, cx: &Context<Self>) {
        if self.mode != Mode::Commands {
            return;
        }
        let query = self.query(cx);
        // Copied into the job: the store's thread outlives this call.
        let (connection, database): (Box<str>, Box<str>) =
            (scope.connection.into(), scope.database.into());
        let search = query.clone();
        let timer = cx.background_executor().timer(if query.is_empty() {
            Duration::ZERO
        } else {
            PAUSE
        });
        let local = cx.global::<Local>();
        let asked = local.ask(move |store| {
            let scope = Scope {
                connection: &connection,
                database: &database,
            };
            // More than are listed: the same statement often ran again.
            let limit = u32::try_from(RECALLED * 4).unwrap_or(u32::MAX);
            // History is a convenience: one that can't be read lists nothing.
            store
                .history(scope, (!search.is_empty()).then_some(&*search), limit)
                .unwrap_or_default()
        });
        self.recalling = Some(cx.spawn(async move |finder, cx| {
            timer.await;
            let Some(entries) = asked.await else {
                return;
            };
            finder
                .update(cx, |finder, cx| {
                    finder.recalled = Recalled {
                        query,
                        entries: distinct(entries, RECALLED),
                    };
                    finder.refresh(cx);
                })
                .ok();
        }));
    }

    /// Searches view definitions for what is typed, once typing pauses.
    pub(super) fn search_mentions(&mut self, connection: &Connection, cx: &Context<Self>) {
        if self.mode != Mode::Go {
            return;
        }
        let query = self.query(cx);
        let (scope, _) = search::split(&query);
        if scope.is_some() || query.chars().count() < MENTION_FROM {
            self.searching = None;
            return;
        }
        // A handle to the connection's task, kept for after the pause.
        let connection = connection.clone();
        let timer = cx.background_executor().timer(PAUSE);
        self.searching = Some(cx.spawn(async move |finder, cx| {
            timer.await;
            let Ok(found) = connection.views_mentioning(&query).await else {
                // Names and columns are still found; definitions just aren't.
                return;
            };
            finder
                .update(cx, |finder, cx| {
                    let listing = finder.explorer.read(cx).listing();
                    let found = found
                        .iter()
                        .filter_map(|(schema, name, kind)| listing.position(schema, name, *kind))
                        .collect();
                    finder.mentions = Mentions { query, found };
                    finder.refresh(cx);
                })
                .ok();
        }));
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let pickable: Vec<usize> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.pickable())
            .map(|(index, _)| index)
            .collect();
        let now = self
            .selected
            .and_then(|s| pickable.iter().position(|p| *p == s));
        let next = match (now, forward) {
            (None, _) => pickable.first(),
            (Some(at), true) => pickable.get(at + 1).or_else(|| pickable.last()),
            (Some(at), false) => pickable.get(at.saturating_sub(1)),
        };
        if let Some(next) = next {
            self.selected = Some(*next);
            self.scroll.scroll_to_item(*next);
            cx.notify();
        }
    }

    /// Opens the selected line, or does it.
    fn pick(&self, beside: bool, cx: &mut Context<Self>) {
        let Some(line) = self.selected.and_then(|s| self.lines.get(s)) else {
            return;
        };
        match line {
            Line::Command(index) => return cx.emit(FinderEvent::Command(*index)),
            Line::Ask => return cx.emit(FinderEvent::Ask(self.query(cx).into())),
            Line::Recall(index) => {
                if let Some(entry) = self.recalled.entries.get(*index) {
                    // The tab's own copy of the statement.
                    cx.emit(FinderEvent::Recall(entry.sql.clone()));
                }
                return;
            }
            Line::Saved(index) => {
                let id = self
                    .saved
                    .as_ref()
                    .and_then(|list| Some(list.read(cx).entries().get(*index)?.id));
                if let Some(id) = id {
                    cx.emit(FinderEvent::OpenSaved(id));
                }
                return;
            }
            Line::Place(index) => {
                if let Some(place) = self.places.get(*index) {
                    cx.emit(FinderEvent::GoTo(place.saved.id));
                }
                return;
            }
            Line::Tab(index) => {
                if let Some(tab) = self.tabs.get(*index) {
                    cx.emit(FinderEvent::GoToTab {
                        window: tab.window,
                        number: tab.number,
                    });
                }
                return;
            }
            Line::Elsewhere(index) => {
                let found = self
                    .elsewhere
                    .found
                    .get(*index)
                    .and_then(|(at, schema, name)| {
                        // The other window's own copies of the names.
                        Some((self.places.get(*at)?.saved.id, schema.clone(), name.clone()))
                    });
                if let Some((id, schema, name)) = found {
                    cx.emit(FinderEvent::GoToTable { id, schema, name });
                }
                return;
            }
            _ => {}
        }
        let explorer = self.explorer.read(cx);
        let Some((schema, name, kind)) = target(explorer.listing(), explorer.catalog(), line)
        else {
            return;
        };
        cx.emit(FinderEvent::Open {
            schema: schema.into(),
            name: name.into(),
            kind,
            beside,
        });
    }

    fn pick_line(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.pick(false, cx);
    }

    // ---- Drawing ----

    fn line(
        &self,
        index: usize,
        line: &Line,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let explorer = self.explorer.read(cx);
        let (listing, catalog) = (explorer.listing(), explorer.catalog());
        match line {
            Line::Caption(text) => div()
                .h(px(ROW))
                .px(px(S3))
                .pt(px(S2))
                .flex()
                .items_center()
                .caption()
                .semibold()
                .text_color(rgb(palette.muted))
                .child(text.clone())
                .into_any_element(),
            Line::Note(text) => div()
                .px(px(S3))
                .py(px(S2))
                .body()
                .text_color(rgb(palette.muted))
                .child(text.clone())
                .into_any_element(),
            Line::Object(at) => {
                let Some(object) = listing.objects().get(*at) else {
                    return div().into_any_element();
                };
                let schema = listing.schema_at(object.schema).map_or("", |s| &*s.name);
                let detail = match (object.rows, &object.detail) {
                    (Some(rows), _) => units::approx_rows(rows),
                    (None, Some(detail)) => detail.to_string(),
                    (None, None) => String::new(),
                };
                let (text, color) = mark(object.kind, palette);
                let (_, name_query) = search::split(query);
                self.row(
                    index,
                    letter(text, color),
                    &[schema],
                    &object.name,
                    name_query,
                    detail,
                    palette,
                    cx,
                )
            }
            Line::Command(_) | Line::Recall(_) | Line::Ask => {
                self.command_line(index, line, query, palette, cx)
            }
            Line::Saved(at) => {
                let Some(saved) = self
                    .saved
                    .as_ref()
                    .and_then(|list| list.read(cx).entries().get(*at))
                else {
                    return div().into_any_element();
                };
                let found = search::matched(&saved.name, query);
                self.plain_row(index, &saved.name, &found, false, palette, cx)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .small()
                            .mono()
                            .text_color(rgb(palette.muted))
                            .child(first_line(&saved.sql)),
                    )
                    .into_any_element()
            }
            Line::Place(at) => self.place_line(index, *at, query, palette, cx),
            Line::Elsewhere(at) => self.elsewhere_line(index, *at, query, palette, cx),
            Line::Tab(at) => self.tab_line(index, *at, query, palette, cx),
            Line::Column { table, column } => {
                let Some((found, column)) = catalog.and_then(|c| {
                    let table = c.tables().get(*table)?;
                    Some((table, table.columns.get(*column)?))
                }) else {
                    return div().into_any_element();
                };
                let (_, name_query) = search::split(query);
                self.row(
                    index,
                    letter("c", palette.muted),
                    &[&found.name.schema, &found.name.table],
                    &column.name,
                    name_query,
                    column.type_name.to_string(),
                    palette,
                    cx,
                )
            }
        }
    }

    /// A saved connection: its name, environment, and what picking does.
    fn place_line(
        &self,
        index: usize,
        at: usize,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(place) = self.places.get(at) else {
            return div().into_any_element();
        };
        let saved = &place.saved;
        let found = search::matched(&saved.name, query);
        let does = match (place.here, place.window) {
            (true, _) => "this window",
            (false, true) => "shows its window",
            (false, false) => "opens a window",
        };
        self.plain_row(index, &saved.name, &found, false, palette, cx)
            .child(
                div()
                    .flex_none()
                    .small()
                    .text_color(rgb(palette.hue(saved.environment.hue)))
                    .child(saved.environment.name.to_string()),
            )
            .child(
                div()
                    .flex_none()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(does),
            )
            .into_any_element()
    }

    /// An open query tab: its title, its first line, and where it is.
    fn tab_line(
        &self,
        index: usize,
        at: usize,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(tab) = self.tabs.get(at) else {
            return div().into_any_element();
        };
        let found = search::matched(&tab.title, query);
        let place = if tab.here {
            "this window".to_owned()
        } else {
            format!("in {}'s window", tab.place)
        };
        self.plain_row(index, &tab.title, &found, false, palette, cx)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .small()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(tab.line.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(place),
            )
            .into_any_element()
    }

    /// A table on another environment, and whose window it opens in.
    fn elsewhere_line(
        &self,
        index: usize,
        at: usize,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some((place, schema, table)) = self
            .elsewhere
            .found
            .get(at)
            .and_then(|(p, s, t)| Some((self.places.get(*p)?, s, t)))
        else {
            return div().into_any_element();
        };
        let environment = &place.saved.environment.name;
        let (text, _) = mark(ObjectKind::Table, palette);
        let (_, name_query) = search::split(query);
        self.row(
            index,
            letter(text, palette.hue(place.saved.environment.hue)),
            &[environment, schema],
            table,
            name_query,
            format!("in {environment}'s window"),
            palette,
            cx,
        )
    }

    /// One of ⌘K's own lines: a command, a statement from history, or
    /// asking the assistant.
    fn command_line(
        &self,
        index: usize,
        line: &Line,
        query: &str,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        match line {
            Line::Command(at) => {
                let Some(command) = self.commands.get(*at) else {
                    return div().into_any_element();
                };
                let found = search::matched(command.label, query);
                self.plain_row(index, command.label, &found, false, palette, cx)
                    .children(
                        command
                            .keys
                            .clone()
                            .map(|keys| keys_chip(keys, palette, false)),
                    )
                    .into_any_element()
            }
            Line::Recall(at) => {
                let Some(entry) = self.recalled.entries.get(*at) else {
                    return div().into_any_element();
                };
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let ran = u64::try_from(entry.ran_at).unwrap_or(0);
                self.plain_row(index, &one_line(&entry.sql), &[], true, palette, cx)
                    .child(
                        div()
                            .flex_none()
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child(units::ago(now, ran)),
                    )
                    .into_any_element()
            }
            Line::Ask => {
                let text = if query.is_empty() {
                    "Ask the assistant".to_owned()
                } else {
                    format!("Ask the assistant: “{query}”")
                };
                self.plain_row(index, &text, &[], false, palette, cx)
                    .child(icon(Icon::Sparkle, ICON_SMALL, palette.accent))
                    .into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    /// A pickable line of ⌘K's: its text, in code type for a statement,
    /// with what matched picked out. The caller adds what goes on the
    /// right.
    fn plain_row(
        &self,
        index: usize,
        text: &str,
        found: &[Range<usize>],
        code: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let accent = HighlightStyle {
            color: Some(rgb(palette.accent).into()),
            ..HighlightStyle::default()
        };
        let highlights: Vec<(Range<usize>, HighlightStyle)> =
            found.iter().map(|range| (range.clone(), accent)).collect();
        let selected = self.selected == Some(index);
        div()
            .id(("finder-line", index))
            .debug_selector(move || format!("finder-{index}"))
            .h(px(ROW))
            .mx(px(S1))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.chip)))
            .hover(|d| d.bg(rgb(palette.hover)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(code, Type::mono)
                    .text_color(rgb(palette.work_text))
                    // Drawn text owns its string.
                    .child(StyledText::new(text.to_owned()).with_highlights(highlights)),
            )
            .on_click(cx.listener(move |finder, _, _, cx| finder.pick_line(index, cx)))
    }

    /// A pickable line: its mark, where it is (faded) and its name with
    /// what matched picked out, and a fact on the right.
    #[expect(clippy::too_many_arguments, reason = "one line's parts")]
    fn row(
        &self,
        index: usize,
        mark: gpui::Div,
        places: &[&str],
        name: &str,
        query: &str,
        detail: String,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let prefix = places.iter().fold(String::new(), |mut prefix, place| {
            prefix.push_str(place);
            prefix.push('.');
            prefix
        });
        let text = format!("{prefix}{name}");
        let faded = HighlightStyle {
            color: Some(rgb(palette.muted).into()),
            ..HighlightStyle::default()
        };
        let found = HighlightStyle {
            color: Some(rgb(palette.accent).into()),
            underline: None,
            ..HighlightStyle::default()
        };
        let highlights: Vec<(Range<usize>, HighlightStyle)> = (!prefix.is_empty())
            .then_some((0..prefix.len(), faded))
            .into_iter()
            .chain(
                search::matched(name, query)
                    .into_iter()
                    .map(|range| (range.start + prefix.len()..range.end + prefix.len(), found)),
            )
            .collect();
        let selected = self.selected == Some(index);
        div()
            .id(("finder-line", index))
            .debug_selector(move || format!("finder-{index}"))
            .h(px(ROW))
            .mx(px(S1))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(S2))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.chip)))
            .hover(|d| d.bg(rgb(palette.hover)))
            .child(mark)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .text_color(rgb(palette.work_text))
                    .child(StyledText::new(text).with_highlights(highlights)),
            )
            .child(
                div()
                    .flex_none()
                    .mono()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(detail),
            )
            .on_click(cx.listener(move |finder, _, _, cx| finder.pick_line(index, cx)))
            .into_any_element()
    }
}

impl Render for Finder {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let query = self.query(cx);
        let lines: Vec<AnyElement> = self
            .lines
            .iter()
            .enumerate()
            .map(|(index, line)| self.line(index, line, &query, palette, cx))
            .collect();
        div()
            .id("finder")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|finder, _: &Up, _, cx| finder.step(false, cx)))
            .on_action(cx.listener(|finder, _: &Down, _, cx| finder.step(true, cx)))
            .on_action(cx.listener(|finder, _: &Pick, _, cx| finder.pick(false, cx)))
            .on_action(cx.listener(|finder, _: &PickBeside, _, cx| finder.pick(true, cx)))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(FinderEvent::Closed)))
            .occlude()
            .w(px(600.))
            .max_h(px(460.))
            .flex()
            .flex_col()
            .rounded(px(RADIUS_LARGE))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .child(
                div()
                    .p(px(S3))
                    .border_b_1()
                    .border_color(rgb(palette.border))
                    .child(self.field.clone()),
            )
            .child(
                div()
                    .id("finder-lines")
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py(px(S1))
                    .children(lines),
            )
            .child(
                div()
                    .px(px(S4))
                    .py(px(S2))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child(match self.mode {
                        Mode::Go => "↵ opens · ⌘↵ opens beside · schema.name narrows · esc closes",
                        Mode::Commands => "↵ does it · a statement opens in a new tab · esc closes",
                    }),
            )
    }
}

// ---- What the results are ----

/// The schema, name and kind a line opens. A column opens its table.
fn target<'a>(
    listing: &'a Listing,
    catalog: Option<&'a Catalog>,
    line: &Line,
) -> Option<(&'a str, &'a str, ObjectKind)> {
    match line {
        Line::Object(at) => {
            let object = listing.objects().get(*at)?;
            let schema = listing.schema_at(object.schema)?;
            Some((&schema.name, &object.name, object.kind))
        }
        Line::Column { table, .. } => {
            let table = catalog?.tables().get(*table)?;
            Some((&table.name.schema, &table.name.table, ObjectKind::Table))
        }
        Line::Caption(_)
        | Line::Note(_)
        | Line::Command(_)
        | Line::Recall(_)
        | Line::Ask
        | Line::Saved(_)
        | Line::Place(_)
        | Line::Elsewhere(_)
        | Line::Tab(_) => None,
    }
}

/// ⌘K's lines for `query`: matching commands (the most used, with
/// nothing typed), the `recalled` statements from history, a few
/// matching objects, then asking the assistant, where AI is on (`asks`).
fn command_lines(
    labels: &[&str],
    recalled: usize,
    listing: &Listing,
    query: &str,
    asks: bool,
) -> Vec<Line> {
    let mut commands: Vec<(u32, usize)> = labels
        .iter()
        .enumerate()
        .filter_map(|(at, label)| {
            if query.is_empty() {
                Some((0, at))
            } else {
                search::score(label, query).map(|score| (score, at))
            }
        })
        .collect();
    // Stable: equal matches keep the list's order, most used first.
    commands.sort_by_key(|(score, _)| *score);
    let objects: Vec<usize> = if query.is_empty() {
        Vec::new()
    } else {
        listing
            .search(query, OBJECTS)
            .into_iter()
            .map(|hit| hit.at)
            .collect()
    };
    let hidden = if query.is_empty() {
        commands.len().saturating_sub(FIRST_COMMANDS)
    } else {
        0
    };
    let mut lines = Vec::new();
    if !commands.is_empty() {
        lines.push(Line::Caption("Commands".into()));
        lines.extend(
            commands
                .iter()
                .take(commands.len() - hidden)
                .map(|(_, at)| Line::Command(*at)),
        );
        if hidden > 0 {
            lines.push(Line::Note(
                format!(
                    "Type to find {}",
                    units::count(
                        u64::try_from(hidden).unwrap_or(u64::MAX),
                        "more command",
                        "more commands"
                    )
                )
                .into(),
            ));
        }
    }
    if recalled > 0 {
        lines.push(Line::Caption(
            if query.is_empty() {
                "Ran lately"
            } else {
                "Ran before"
            }
            .into(),
        ));
        lines.extend((0..recalled).map(Line::Recall));
    }
    if !objects.is_empty() {
        lines.push(Line::Caption("Objects".into()));
        lines.extend(objects.into_iter().map(Line::Object));
    }
    if asks {
        lines.push(Line::Caption("Assistant".into()));
        lines.push(Line::Ask);
    }
    lines
}

/// The first `count` entries with different statements, newest first.
fn distinct(entries: Vec<HistoryEntry>, count: usize) -> Vec<HistoryEntry> {
    entries.into_iter().fold(Vec::new(), |mut kept, entry| {
        if kept.len() < count && !kept.iter().any(|k: &HistoryEntry| k.sql == entry.sql) {
            kept.push(entry);
        }
        kept
    })
}

/// A statement on one line: its runs of space, line breaks included, as
/// one space.
fn one_line(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The lines for `query`: with nothing typed, the pinned and recent;
/// otherwise matches grouped by kind, the group with the best match
/// first, then columns, then views whose definitions mention it.
/// Saved SQL whose name matches what is typed, best first, after the
/// objects: a few, since ⌘P is mostly for objects.
fn saved_lines(names: &[&str], query: &str) -> Vec<Line> {
    let mut found: Vec<(u32, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(at, name)| Some((search::score(name, query)?, at)))
        .collect();
    if found.is_empty() {
        return Vec::new();
    }
    found.sort_by_key(|(score, at)| (*score, *at));
    std::iter::once(Line::Caption("Saved SQL".into()))
        .chain(found.into_iter().take(SAVED).map(|(_, at)| Line::Saved(at)))
        .collect()
}

/// Saved connections whose name or environment matches what is typed,
/// best first: going to another database is one of ⌘P's places.
fn place_lines(places: &[Place], query: &str) -> Vec<Line> {
    let mut found: Vec<(u32, usize)> = places
        .iter()
        .enumerate()
        .filter_map(|(at, p)| {
            let score = search::score(&p.saved.name, query)
                .or_else(|| search::score(&p.saved.environment.name, query).map(|s| s + 4))?;
            Some((score, at))
        })
        .collect();
    if found.is_empty() {
        return Vec::new();
    }
    found.sort_by_key(|(score, at)| (*score, *at));
    std::iter::once(Line::Caption("Connections".into()))
        .chain(
            found
                .into_iter()
                .take(PLACES)
                .map(|(_, at)| Line::Place(at)),
        )
        .collect()
}

/// Open query tabs whose title or first line matches what is typed, best
/// first: tabs in this window, then the others'.
fn tab_lines(tabs: &[OpenTab], query: &str) -> Vec<Line> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u32, bool, usize)> = tabs
        .iter()
        .enumerate()
        .filter_map(|(at, tab)| {
            let lower = query.to_lowercase();
            let score = search::score(&tab.title, query)
                .or_else(|| search::score(&tab.line, query).map(|s| s + 4))
                .or_else(|| tab.text.contains(lower.as_str()).then_some(u32::MAX))?;
            Some((score, !tab.here, at))
        })
        .collect();
    if found.is_empty() {
        return Vec::new();
    }
    found.sort_unstable();
    std::iter::once(Line::Caption("Open tabs".into()))
        .chain(found.into_iter().take(TABS).map(|(.., at)| Line::Tab(at)))
        .collect()
}

/// The tables found on other environments, `count` of them.
fn elsewhere_lines(count: usize) -> Vec<Line> {
    if count == 0 {
        return Vec::new();
    }
    std::iter::once(Line::Caption("On other environments".into()))
        .chain((0..count).map(Line::Elsewhere))
        .collect()
}

fn results(
    listing: &Listing,
    catalog: Option<&Catalog>,
    pins: &[Pin],
    recent: &[Pin],
    query: &str,
    mentions: &[usize],
) -> Vec<Line> {
    if query.is_empty() {
        return starting(listing, pins, recent);
    }
    let hits = listing.search(query, SEARCHED);
    // Groups of objects by kind, in the order their best match comes.
    let mut groups: Vec<(u32, ObjectKind, Vec<Hit>)> = Vec::new();
    for hit in hits {
        let Some(kind) = listing.objects().get(hit.at).map(|o| o.kind) else {
            continue;
        };
        match groups.iter_mut().find(|(_, k, _)| *k == kind) {
            Some((_, _, list)) => list.push(hit),
            None => groups.push((hit.score, kind, vec![hit])),
        }
    }
    let columns = columns(catalog, query);
    let column_best = columns.first().map(|(score, _, _)| *score);
    let mut lines = Vec::new();
    let mut columns_shown = false;
    let push_columns = |lines: &mut Vec<Line>| {
        lines.push(Line::Caption("Columns".into()));
        lines.extend(columns.iter().map(|(_, table, column)| Line::Column {
            table: *table,
            column: *column,
        }));
    };
    for (best, kind, list) in &groups {
        if !columns_shown && column_best.is_some_and(|c| c < *best) {
            push_columns(&mut lines);
            columns_shown = true;
        }
        let more = list.len().saturating_sub(PER_KIND);
        lines.push(Line::Caption(kind.plural().into()));
        lines.extend(list.iter().take(PER_KIND).map(|hit| Line::Object(hit.at)));
        if more > 0 {
            lines.push(Line::Note(
                format!(
                    "and {} more: type more of the name",
                    units::grouped(u64::try_from(more).unwrap_or(u64::MAX))
                )
                .into(),
            ));
        }
    }
    if !columns_shown && !columns.is_empty() {
        push_columns(&mut lines);
    }
    let shown: Vec<usize> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Object(at) => Some(*at),
            _ => None,
        })
        .collect();
    let mentioned: Vec<Line> = mentions
        .iter()
        .filter(|at| !shown.contains(at))
        .map(|at| Line::Object(*at))
        .collect();
    if !mentioned.is_empty() {
        lines.push(Line::Caption(
            format!("Views that mention “{query}”").into(),
        ));
        lines.extend(mentioned);
    }
    if lines.is_empty() {
        lines.push(Line::Caption(format!("Nothing matches “{query}”").into()));
        match listing.closest(search::split(query).1) {
            Some(at) => {
                lines.push(Line::Note("The closest name:".into()));
                lines.push(Line::Object(at));
            }
            None => lines.push(Line::Note(
                "Every schema, column and view definition was searched.".into(),
            )),
        }
    }
    lines
}

/// Columns whose names hold what was typed (letters in order are too
/// loose among thousands of columns), best first: score, table index,
/// column index. A dotted query narrows by table (or schema.table).
fn columns(catalog: Option<&Catalog>, query: &str) -> Vec<(u32, usize, usize)> {
    let Some(catalog) = catalog else {
        return Vec::new();
    };
    let (scope, name) = search::split(query);
    if name.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<(u32, usize, usize, usize)> = catalog
        .tables()
        .iter()
        .enumerate()
        .filter(|(_, table)| {
            scope.is_none_or(|scope| {
                search::contains(&table.name.table, scope)
                    || search::split(scope).0.is_some_and(|schema| {
                        search::contains(&table.name.schema, schema)
                            && search::contains(&table.name.table, search::split(scope).1)
                    })
            })
        })
        .flat_map(|(t, table)| {
            table
                .columns
                .iter()
                .enumerate()
                .filter_map(move |(c, column)| {
                    let how_well = search::score(&column.name, name).filter(|s| *s <= 3)?;
                    Some((how_well, column.name.len(), t, c))
                })
        })
        .collect();
    found.sort_unstable();
    found.truncate(COLUMNS);
    found
        .into_iter()
        .map(|(score, _, t, c)| (score, t, c))
        .collect()
}

/// With nothing typed: what is pinned, then what was opened lately.
fn starting(listing: &Listing, pins: &[Pin], recent: &[Pin]) -> Vec<Line> {
    let pinned: Vec<usize> = pins
        .iter()
        .filter_map(|pin| listing.position(&pin.schema, &pin.name, pin.kind))
        .collect();
    let lately: Vec<usize> = recent
        .iter()
        .filter_map(|r| listing.position(&r.schema, &r.name, r.kind))
        .filter(|at| !pinned.contains(at))
        .collect();
    let mut lines = Vec::new();
    if !pinned.is_empty() {
        lines.push(Line::Caption("Pinned".into()));
        lines.extend(pinned.into_iter().map(Line::Object));
    }
    if !lately.is_empty() {
        lines.push(Line::Caption("Opened lately".into()));
        lines.extend(lately.into_iter().map(Line::Object));
    }
    if lines.is_empty() {
        lines.push(Line::Note(
            "Type a name. Every schema is searched, with its columns and view definitions.".into(),
        ));
    }
    lines
}

#[cfg(test)]
#[path = "finder_tests.rs"]
mod tests;
