//! The explorer: the list beside the rail. A scope bar (database, schema),
//! a filter, a tab per kind of object with its count, then one flat list:
//! what is pinned, then every object of the kind in the schema, with a
//! size bar on a log scale and the catalog's row estimate.
//!
//! The listing is read in one catalog query when the connection opens
//! (`Connection::objects`); filtering, counting and switching kind or
//! schema are local and instant. Clicking an object always opens it; Peek
//! and Insert are second, visible actions on the row (boards Nav,
//! `ExplorerStates`, `ExplorerRules`).

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, actions, div, prelude::*, px,
    rgb, uniform_list,
};
use sequelizer_context::{Catalog, Column, Name};
use sequelizer_engine::{Capabilities, Care, Container, Listing, Object, ObjectKind, Surface};
use sequelizer_store::{Pin, Scope};

use crate::assets::Icon;
use crate::db::Connection;
use crate::editor::DraggedText;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{ICON_SMALL, LIST, RADIUS, RADIUS_SMALL, S1, S2, S3, TABS};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{icon, popover_shadow, tip};
use crate::units;

actions!(
    explorer,
    [
        SelectPrevious,
        SelectNext,
        OpenSelected,
        PeekSelected,
        Dismiss
    ]
);

const CONTEXT: &str = "Explorer";

/// The explorer's keys, in the list and in its filter. Bound after the
/// text field's own, so Up and Down move the selection while typing.
pub fn bind_keys(cx: &mut App) {
    let list = Some(CONTEXT);
    let typing = Some("Explorer > TextField");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevious, list),
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("enter", OpenSelected, list),
        KeyBinding::new("space", PeekSelected, list),
        KeyBinding::new("escape", Dismiss, list),
        KeyBinding::new("up", SelectPrevious, typing),
        KeyBinding::new("down", SelectNext, typing),
        KeyBinding::new("escape", Dismiss, typing),
    ]);
}

/// One line of the list.
const ROW: f32 = 22.;
/// The longest size bar.
const BAR: f32 = 36.;
/// Past this many lines the list draws only those in view.
const VIRTUAL_FROM: usize = 300;
/// Matches listed under "Elsewhere" while filtering.
const ELSEWHERE: usize = 30;
/// Kinds with a tab of their own; the rest are under More.
const TABBED: [ObjectKind; 3] = [ObjectKind::Table, ObjectKind::View, ObjectKind::Function];
/// Columns a peek shows before "+ N more".
const PEEK_COLUMNS: usize = 8;

/// What the explorer asks of the window.
pub enum ExplorerEvent {
    /// Open this object: in the preview tab, or a tab of its own when
    /// `keep` (a double click) or `beside` (Cmd-click).
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
        keep: bool,
        beside: bool,
    },
    /// Type this name into the script, where the cursor is.
    Insert(Box<str>),
    /// Connect to another database on the same server.
    Database(Box<str>),
    /// Show this database's Overview.
    Overview,
    /// Show the Atlas, on Areas & schemas with this schema's form open
    /// when one is named.
    Known(Option<Box<str>>),
    /// The title bar's connection menu, opened (`SEQUELIZER_DEV_MENU=places`).
    Places,
    /// Show the database's environments (only from
    /// `SEQUELIZER_DEV_DATABASE`; the title bar's switcher offers it):
    /// the Atlas instead when true.
    Environments(bool),
    /// Show Admin (only from `SEQUELIZER_DEV_ADMIN`: the list offers no
    /// Admin action).
    Admin,
    /// `SEQUELIZER_DEV_FIND`: open ⌘P with this typed, for screenshots.
    Find(Box<str>),
}

/// Where the listing is.
enum State {
    /// No connection open in the window.
    Idle,
    Reading(#[expect(dead_code, reason = "held so the read is not dropped")] Task<()>),
    Ready,
    Failed(Box<str>),
}

/// One line of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Caption(SharedString),
    /// An object, by its index in the listing.
    Object {
        at: usize,
        place: Place,
    },
    /// "Closest: billing.invoices", when nothing matched.
    Closest(usize),
    /// A sentence: an empty schema's owner, a failed read.
    Note(SharedString),
    /// One of the database's own objects (an event trigger), by its index
    /// among those of the kind being looked at.
    InDatabase(usize),
}

/// Where an object line sits, which decides how its name reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Pinned,
    Here,
    Elsewhere,
}

/// An open menu under the scope bar or the kind tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Database,
    Schema,
    Kinds,
}

pub struct Explorer {
    appearance: Appearance,
    focus: FocusHandle,
    filter: Entity<TextField>,
    _filter_events: Subscription,
    state: State,
    listing: Listing,
    /// Columns and comments, for peeking: completion's catalog, shared.
    catalog: Option<Arc<Catalog>>,
    /// The kinds the engine has inside a schema, in its order.
    kinds: Vec<ObjectKind>,
    /// The Work kinds that belong to the database itself (event triggers).
    database_kinds: Vec<ObjectKind>,
    /// The Admin kinds the engine has, named under More so people know
    /// where they went.
    admin_kinds: Vec<ObjectKind>,
    kind: ObjectKind,
    schema: Option<u32>,
    database: Box<str>,
    databases: Vec<Box<str>>,
    /// Whose pins these are: the connection's name.
    connection: Box<str>,
    pins: Vec<Pin>,
    /// Objects opened lately in this database, newest first (for ⌘P).
    recent: Vec<Pin>,
    lines: Vec<Line>,
    /// Index into `lines`; always an object line.
    selected: Option<usize>,
    peek: bool,
    /// The columns of the object last peeked at, when the catalog has
    /// none for it (a view, a materialized view, a foreign table).
    peeked: Peeked,
    /// The connection the listing came from, for reading those columns.
    source: Option<Connection>,
    menu: Option<Menu>,
}

/// A peeked object's columns, read on demand; `at` is its index in the
/// listing.
enum Peeked {
    Nothing,
    Reading { at: usize, _task: Task<()> },
    Read { at: usize, columns: Box<[Column]> },
    Failed { at: usize },
}

impl Peeked {
    const fn at(&self) -> Option<usize> {
        match self {
            Self::Nothing => None,
            Self::Reading { at, .. } | Self::Read { at, .. } | Self::Failed { at } => Some(*at),
        }
    }
}

impl EventEmitter<ExplorerEvent> for Explorer {}

impl Focusable for Explorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl Explorer {
    pub fn new(appearance: Appearance, window: &Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| {
            let mut field = TextField::new("", cx).with_placeholder("Filter");
            field.set_appearance(appearance, cx);
            field
        });
        let filter_events =
            cx.subscribe_in(&filter, window, |explorer, _, event, _, cx| match event {
                FieldEvent::Changed => explorer.rebuild(cx),
                FieldEvent::Submit => explorer.open_selected(false, false, cx),
            });
        Self {
            appearance,
            focus: cx.focus_handle(),
            filter,
            _filter_events: filter_events,
            state: State::Idle,
            listing: Listing::default(),
            catalog: None,
            kinds: vec![ObjectKind::Table],
            database_kinds: Vec::new(),
            admin_kinds: Vec::new(),
            kind: ObjectKind::Table,
            schema: None,
            database: Box::default(),
            databases: Vec::new(),
            connection: Box::default(),
            pins: Vec::new(),
            recent: Vec::new(),
            lines: Vec::new(),
            selected: None,
            peek: false,
            peeked: Peeked::Nothing,
            source: None,
            menu: None,
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.filter
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Reads what `connection` holds, and this database's pins.
    pub fn load(&mut self, connection: &Connection, label: &str, cx: &mut Context<Self>) {
        let capabilities = connection.capabilities();
        self.kinds = schema_kinds(capabilities);
        self.database_kinds = capabilities
            .work_kinds()
            .filter(|kind| kind.container() == Container::Database)
            .collect();
        self.admin_kinds = capabilities
            .object_kinds
            .iter()
            .copied()
            .filter(|kind| kind.surface() == Surface::Admin)
            .collect();
        if !self.kinds.contains(&self.kind) && !self.database_kinds.contains(&self.kind) {
            self.kind = self.kinds.first().copied().unwrap_or(ObjectKind::Table);
        }
        self.database = connection.database().into();
        self.connection = label.into();
        self.catalog = None;
        self.menu = None;
        self.peek = false;
        self.peeked = Peeked::Nothing;
        // A handle on the connection's task, for peeking later.
        self.source = Some(connection.clone());
        let objects = connection.objects();
        let databases = connection.databases();
        // Copied into the job: the store's thread outlives this call.
        let (owner, database) = (self.connection.clone(), self.database.clone());
        let pins = cx.global::<Local>().ask(move |store| {
            let scope = Scope {
                connection: &owner,
                database: &database,
            };
            // Pins or recents that can't be read leave the lists without them.
            (
                store.pins(scope).unwrap_or_default(),
                store.recent_objects(scope).unwrap_or_default(),
            )
        });
        let reading = cx.spawn(async move |this, cx| {
            let listed = objects.await;
            // The scope bar shows only this database when the list fails.
            let databases = databases.await.unwrap_or_default();
            let (pins, recent) = pins.await.unwrap_or_default();
            this.update(cx, |explorer, cx| {
                explorer.databases = databases;
                explorer.pins = pins;
                explorer.recent = recent;
                match listed {
                    Ok(listing) => {
                        explorer.listing = listing;
                        explorer.schema = default_schema(&explorer.listing);
                        explorer.state = State::Ready;
                    }
                    Err(error) => explorer.state = State::Failed(error.to_string().into()),
                }
                explorer.rebuild(cx);
                if matches!(explorer.state, State::Ready) {
                    explorer.dev_switches(cx);
                }
            })
            .ok();
        });
        self.state = State::Reading(reading);
        self.rebuild(cx);
    }

    /// Whether the listing has been read: tests wait for it before using
    /// the menus, which the listing's arrival redraws.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) const fn is_listed(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    /// The window's connection closed or failed: nothing to list.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.state = State::Idle;
        self.listing = Listing::default();
        self.peeked = Peeked::Nothing;
        self.source = None;
        self.rebuild(cx);
    }

    /// Every schema's objects, as read on connect.
    pub(super) const fn listing(&self) -> &Listing {
        &self.listing
    }

    /// Columns and comments, once the editor's catalog is read.
    pub(super) fn catalog(&self) -> Option<&Catalog> {
        self.catalog.as_deref()
    }

    /// The same, shared: the Atlas holds it too.
    pub(super) fn shared_catalog(&self) -> Option<Arc<Catalog>> {
        self.catalog.as_ref().map(Arc::clone)
    }

    /// This database's pins.
    pub(super) fn pins(&self) -> &[Pin] {
        &self.pins
    }

    /// Objects opened lately in this database, newest first.
    pub(super) fn recent(&self) -> &[Pin] {
        &self.recent
    }

    /// Notes that the window opened an object: first among the recent,
    /// here and in Sequelizer's own file.
    pub(super) fn opened(&mut self, schema: &str, name: &str, kind: ObjectKind, cx: &App) {
        let object = Pin {
            schema: schema.into(),
            name: name.into(),
            kind,
        };
        self.recent.retain(|r| *r != object);
        // The store's own copy: its thread outlives this call.
        let stored = object.clone();
        self.recent.insert(0, object);
        self.recent
            .truncate(usize::try_from(sequelizer_store::RECENT_OBJECTS).unwrap_or(8));
        if self.connection.is_empty() {
            return;
        }
        // Copied into the job: the store's thread outlives this call.
        let (owner, database) = (self.connection.clone(), self.database.clone());
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &owner,
                database: &database,
            };
            // A recent object that wasn't stored is only missing next time.
            store
                .object_opened(scope, &stored.schema, &stored.name, stored.kind)
                .ok();
        });
    }

    /// A listing and pins made up by a test, as if read.
    #[cfg(test)]
    pub(super) fn show(&mut self, listing: Listing, pins: Vec<Pin>, cx: &mut Context<Self>) {
        self.listing = listing;
        self.pins = pins;
        self.rebuild(cx);
    }

    pub fn set_catalog(&mut self, catalog: Arc<Catalog>, cx: &mut Context<Self>) {
        self.catalog = Some(catalog);
        cx.notify();
    }

    /// `SEQUELIZER_DEV_SCHEMA`, `SEQUELIZER_DEV_KIND` (a stored kind word),
    /// `SEQUELIZER_DEV_FILTER` and `SEQUELIZER_DEV_PEEK=1`: the explorer in
    /// a given state once the listing is read, for screenshots.
    fn dev_switches(&mut self, cx: &mut Context<Self>) {
        if let Some(schema) = std::env::var("SEQUELIZER_DEV_SCHEMA")
            .ok()
            .and_then(|name| self.listing.schema(&name))
        {
            self.schema = Some(schema);
        }
        if let Some(kind) = std::env::var("SEQUELIZER_DEV_KIND")
            .ok()
            .and_then(|key| ObjectKind::from_key(&key))
        {
            self.kind = kind;
        }
        if let Ok(text) = std::env::var("SEQUELIZER_DEV_FILTER") {
            self.filter
                .update(cx, |field, cx| field.set_text(&text, cx));
        }
        self.rebuild(cx);
        self.peek = std::env::var_os("SEQUELIZER_DEV_PEEK").is_some();
        if self.peek && self.selected.is_none() {
            // Peeking needs something selected: the first object.
            self.step(true, cx);
        }
        self.read_peek(cx);
        // SEQUELIZER_DEV_OVERVIEW=1: the database's Overview.
        if std::env::var_os("SEQUELIZER_DEV_OVERVIEW").is_some() {
            cx.emit(ExplorerEvent::Overview);
        }
        // SEQUELIZER_DEV_DATABASE=1: the database's Environments
        // (`knowledge`: the Atlas; `schema:<name>`: that schema's form there).
        if let Ok(page) = std::env::var("SEQUELIZER_DEV_DATABASE") {
            match page.strip_prefix("schema:") {
                Some(schema) => cx.emit(ExplorerEvent::Known(Some(schema.into()))),
                None => cx.emit(ExplorerEvent::Environments(page == "knowledge")),
            }
        }
        // SEQUELIZER_DEV_ATLAS=<page>: the Atlas on that page.
        if std::env::var_os("SEQUELIZER_DEV_ATLAS").is_some() {
            cx.emit(ExplorerEvent::Known(None));
        }
        // SEQUELIZER_DEV_ADMIN=1: Admin's Sessions and locks.
        if std::env::var_os("SEQUELIZER_DEV_ADMIN").is_some() {
            cx.emit(ExplorerEvent::Admin);
        }
        // SEQUELIZER_DEV_FIND=<text>: ⌘P with that typed.
        if let Ok(text) = std::env::var("SEQUELIZER_DEV_FIND") {
            cx.emit(ExplorerEvent::Find(text.into()));
        }
        // SEQUELIZER_DEV_CLICK=<name>: that object of the kind, in the
        // schema, clicked once.
        if let Ok(name) = std::env::var("SEQUELIZER_DEV_CLICK") {
            self.rebuild(cx);
            if let Some(line) = self.lines.iter().position(|line| {
                matches!(line, Line::Object { at, .. }
                    if self.listing.objects().get(*at).is_some_and(|o| *o.name == *name))
            }) {
                self.selected = Some(line);
                self.open(line, false, false, cx);
            }
        }
        self.menu = match std::env::var("SEQUELIZER_DEV_MENU").as_deref() {
            Ok("database") => Some(Menu::Database),
            Ok("schema") => Some(Menu::Schema),
            Ok("kinds") => Some(Menu::Kinds),
            Ok("places") => {
                cx.emit(ExplorerEvent::Places);
                None
            }
            _ => None,
        };
    }

    // ---- The list ----

    /// Works out the lines from the listing, the scope, the kind, the
    /// filter and the pins. Called whenever one of them changes.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).text().trim();
        let schema_name = self
            .schema
            .and_then(|s| self.listing.schema_at(s))
            .map_or("", |s| &*s.name);
        let placeholder = format!("Filter {schema_name}");
        self.lines = match (&self.state, self.schema) {
            (State::Ready, _) if self.kind.container() == Container::Database => {
                database_lines(&self.listing, &self.database, self.kind, query)
            }
            (State::Ready, Some(schema)) => {
                lines(&self.listing, &self.pins, schema, self.kind, query)
            }
            (State::Ready, None) => vec![Line::Note(
                "This login can use no schema in this database.".into(),
            )],
            _ => Vec::new(),
        };
        // While filtering, Enter opens the best match.
        self.selected = if query.is_empty() {
            None
        } else {
            self.lines
                .iter()
                .position(|line| matches!(line, Line::Object { .. } | Line::Closest(_)))
        };
        self.filter
            .update(cx, |field, _| field.set_placeholder(placeholder));
        cx.notify();
    }

    /// How many of a kind there are where the explorer is looking: in the
    /// schema, or in the database for the database's own kinds.
    fn count(&self, kind: ObjectKind) -> usize {
        if kind.container() == Container::Database {
            return self.listing.in_database(kind).len();
        }
        self.schema
            .map_or(0, |schema| self.listing.span(schema, kind).len())
    }

    fn object_at(&self, line: usize) -> Option<(usize, &Object)> {
        match self.lines.get(line)? {
            Line::Object { at, .. } | Line::Closest(at) => {
                Some((*at, self.listing.objects().get(*at)?))
            }
            _ => None,
        }
    }

    fn select(&mut self, line: usize, cx: &mut Context<Self>) {
        if self.object_at(line).is_some() {
            self.selected = Some(line);
            self.read_peek(cx);
            cx.notify();
        }
    }

    /// While peeking at a view or another kind the completion catalog has
    /// no columns for: reads its columns, once per object peeked.
    fn read_peek(&mut self, cx: &Context<Self>) {
        if !self.peek {
            return;
        }
        let Some((at, object)) = self.selected.and_then(|line| self.object_at(line)) else {
            return;
        };
        if object.kind == ObjectKind::Table
            || !object.kind.has_rows()
            || self.peeked.at() == Some(at)
        {
            return;
        }
        let (Some(source), Some(schema)) = (&self.source, self.listing.schema_at(object.schema))
        else {
            return;
        };
        let reading = source.columns(&schema.name, &object.name);
        let task = cx.spawn(async move |this, cx| {
            let read = reading.await;
            this.update(cx, |explorer, cx| {
                // Another object peeked meanwhile has its own reading.
                if explorer.peeked.at() == Some(at) {
                    explorer.peeked = match read {
                        Ok(columns) => Peeked::Read {
                            at,
                            columns: columns.into_boxed_slice(),
                        },
                        Err(_) => Peeked::Failed { at },
                    };
                    cx.notify();
                }
            })
            .ok();
        });
        self.peeked = Peeked::Reading { at, _task: task };
    }

    /// Moves the selection to the next object line up or down.
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let objects = |line: &&Line| matches!(line, Line::Object { .. } | Line::Closest(_));
        let next = match (self.selected, down) {
            (None, _) => self.lines.iter().position(|l| objects(&l)),
            (Some(at), true) => self
                .lines
                .iter()
                .enumerate()
                .skip(at + 1)
                .find(|(_, l)| objects(l))
                .map(|(i, _)| i),
            (Some(at), false) => self
                .lines
                .get(..at)
                .unwrap_or_default()
                .iter()
                .rposition(|l| objects(&l)),
        };
        if let Some(line) = next {
            self.select(line, cx);
        }
    }

    fn open_selected(&mut self, keep: bool, beside: bool, cx: &mut Context<Self>) {
        if let Some(line) = self.selected {
            self.open(line, keep, beside, cx);
        }
    }

    /// Opens the object on `line`. "Closest" first moves the scope to it,
    /// so the list shows where it lives.
    fn open(&mut self, line: usize, keep: bool, beside: bool, cx: &mut Context<Self>) {
        let closest = matches!(self.lines.get(line), Some(Line::Closest(_)));
        let Some((at, object)) = self.object_at(line) else {
            return;
        };
        let Some(schema) = self.listing.schema_at(object.schema) else {
            return;
        };
        // Owned by the event, which outlives this borrow of the listing.
        let event = ExplorerEvent::Open {
            schema: schema.name.clone(),
            name: object.name.clone(),
            kind: object.kind,
            keep,
            beside,
        };
        let (schema_index, kind) = (object.schema, object.kind);
        cx.emit(event);
        if closest {
            self.schema = Some(schema_index);
            self.kind = kind;
            self.filter.update(cx, |field, cx| field.set_text("", cx));
            self.rebuild(cx);
            self.selected = self
                .lines
                .iter()
                .position(|l| matches!(l, Line::Object { at: a, .. } if *a == at));
        }
        self.peek = false;
        cx.notify();
    }

    fn insert(&self, line: usize, cx: &mut Context<Self>) {
        if let Some((_, object)) = self.object_at(line)
            && let Some(schema) = self.listing.schema_at(object.schema)
        {
            cx.emit(ExplorerEvent::Insert(
                qualified(&schema.name, &object.name).into(),
            ));
        }
    }

    fn toggle_pin(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some((_, object)) = self.object_at(line) else {
            return;
        };
        let Some(schema) = self.listing.schema_at(object.schema) else {
            return;
        };
        let pin = Pin {
            schema: schema.name.clone(),
            name: object.name.clone(),
            kind: object.kind,
        };
        let pinned = self.pins.contains(&pin);
        // Copied into the job: the store's thread outlives this call.
        let (owner, database, stored) =
            (self.connection.clone(), self.database.clone(), pin.clone());
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &owner,
                database: &database,
            };
            let done = if pinned {
                store
                    .unpin(scope, &stored.schema, &stored.name, stored.kind)
                    .map(|_| ())
            } else {
                store.pin(scope, &stored.schema, &stored.name, stored.kind)
            };
            // A pin that wasn't stored is still shown until the window closes.
            done.ok();
        });
        if pinned {
            self.pins.retain(|p| *p != pin);
        } else {
            self.pins.push(pin);
        }
        self.rebuild(cx);
    }

    fn pick_schema(&mut self, schema: u32, cx: &mut Context<Self>) {
        self.schema = Some(schema);
        self.menu = None;
        self.selected = None;
        self.rebuild(cx);
    }

    fn pick_kind(&mut self, kind: ObjectKind, cx: &mut Context<Self>) {
        self.kind = kind;
        self.menu = None;
        self.selected = None;
        self.rebuild(cx);
    }

    fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = (self.menu != Some(menu)).then_some(menu);
        cx.notify();
    }

    // ---- Actions ----

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn open_action(&mut self, _: &OpenSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.open_selected(false, false, cx);
    }

    fn peek_action(&mut self, _: &PeekSelected, _: &mut Window, cx: &mut Context<Self>) {
        self.peek = !self.peek && self.selected.is_some();
        self.read_peek(cx);
        cx.notify();
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        if self.peek || self.menu.is_some() {
            self.peek = false;
            self.menu = None;
            cx.notify();
        } else if !self.filter.read(cx).text().is_empty() {
            self.filter.update(cx, |field, cx| field.set_text("", cx));
            self.rebuild(cx);
        }
    }
}

/// The kinds listed inside a schema, in the engine's order.
fn schema_kinds(capabilities: Capabilities) -> Vec<ObjectKind> {
    capabilities
        .work_kinds()
        .filter(|kind| kind.container() == Container::Schema)
        .collect()
}

/// `public` when there is one, else the first schema.
fn default_schema(listing: &Listing) -> Option<u32> {
    listing
        .schema("public")
        .or_else(|| (!listing.schemas().is_empty()).then_some(0))
}

/// A name as it is typed into SQL: quoted only when it must be. A
/// function goes in without its argument types, ready for its call.
fn qualified(schema: &str, name: &str) -> String {
    let bare = name.split_once('(').map_or(name, |(bare, _)| bare);
    let quote = |part: &str| {
        let plain = part
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if plain {
            part.to_owned()
        } else {
            format!("\"{}\"", part.replace('"', "\"\""))
        }
    };
    format!("{}.{}", quote(schema), quote(bare))
}

/// The list's lines: pins, then the kind's objects in the schema; or,
/// while filtering, matches here, then elsewhere, or the closest name.
fn lines(listing: &Listing, pins: &[Pin], schema: u32, kind: ObjectKind, query: &str) -> Vec<Line> {
    let schema_name = listing.schema_at(schema).map_or("", |s| &*s.name);
    let plural = kind.plural().to_lowercase();
    let span = listing.span(schema, kind);
    if query.is_empty() {
        let pinned: Vec<Line> = pins
            .iter()
            .filter_map(|pin| listing.position(&pin.schema, &pin.name, pin.kind))
            .map(|at| Line::Object {
                at,
                place: Place::Pinned,
            })
            .collect();
        let heading = (!pinned.is_empty()).then(|| Line::Caption("Pinned".into()));
        let body = if span.is_empty() {
            let note = listing.schema_at(schema).map(|s| {
                let create = if s.can_create {
                    format!("You can CREATE in {schema_name}; it is owned by {}.", s.owner)
                } else {
                    format!(
                        "Owned by {}. This login cannot create here: ask the owner for CREATE on {schema_name}.",
                        s.owner
                    )
                };
                Line::Note(create.into())
            });
            vec![Line::Caption(
                format!("{schema_name} has no {plural} yet").into(),
            )]
            .into_iter()
            .chain(note)
            .collect::<Vec<_>>()
        } else {
            let count = span.len();
            let words = if count == 1 {
                format!("1 {} in {schema_name}", kind.singular())
            } else {
                format!("All {} {plural} in {schema_name}", grouped(count))
            };
            std::iter::once(Line::Caption(words.into()))
                .chain(span.map(|at| Line::Object {
                    at,
                    place: Place::Here,
                }))
                .collect()
        };
        return heading.into_iter().chain(pinned).chain(body).collect();
    }
    let found = listing.find(query, schema, kind, ELSEWHERE);
    let here = if found.here.is_empty() {
        let missing = Line::Caption(
            format!("No {} in {schema_name} matches “{query}”", kind.singular()).into(),
        );
        let closest = found
            .elsewhere
            .is_empty()
            .then(|| listing.closest(query))
            .flatten()
            .map(Line::Closest);
        std::iter::once(missing).chain(closest).collect::<Vec<_>>()
    } else {
        std::iter::once(Line::Caption(
            format!(
                "{} of {} {plural} in {schema_name}",
                grouped(found.here.len()),
                grouped(span.len())
            )
            .into(),
        ))
        .chain(found.here.iter().map(|at| Line::Object {
            at: *at,
            place: Place::Here,
        }))
        .collect()
    };
    let elsewhere = (!found.elsewhere.is_empty())
        .then(|| Line::Caption("Elsewhere in this database".into()))
        .into_iter()
        .chain(found.elsewhere.iter().map(|at| Line::Object {
            at: *at,
            place: Place::Elsewhere,
        }));
    here.into_iter().chain(elsewhere).collect()
}

/// A count with thousands separated.
fn grouped(n: usize) -> String {
    units::grouped(u64::try_from(n).unwrap_or(u64::MAX))
}

/// A kind's mark: its letter and colour.
pub(super) fn mark(kind: ObjectKind, palette: &Palette) -> (&'static str, u32) {
    let kinds = &palette.kinds;
    match kind {
        ObjectKind::Table => ("T", kinds.table),
        ObjectKind::View => ("V", kinds.view),
        ObjectKind::MaterializedView => ("M", kinds.view),
        ObjectKind::Function => ("ƒ", kinds.function),
        ObjectKind::Aggregate => ("Σ", kinds.function),
        // An event trigger runs a function when DDL happens.
        ObjectKind::EventTrigger => ("E", kinds.function),
        ObjectKind::Sequence => ("#", kinds.sequence),
        ObjectKind::Type => ("t", kinds.type_),
        _ => ("F", kinds.foreign),
    }
}

/// A small square with a white letter on it.
pub(super) fn letter(text: &'static str, color: u32) -> gpui::Div {
    div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(rgb(color))
        .micro()
        .semibold()
        .text_color(rgb(0x00FF_FFFF))
        .child(text)
}

/// What the row says about a table that wants care, for its tooltip.
fn care_words(care: Care) -> String {
    match care {
        Care::Bloat { dead_percent } => {
            format!("{dead_percent}% of its rows are dead. Vacuuming is on Admin › Maintenance.")
        }
        Care::Wraparound => "Past autovacuum_freeze_max_age: it needs a freezing vacuum. \
             See Admin › Maintenance."
            .to_owned(),
    }
}

impl Explorer {
    fn draw_lines(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let palette = self.appearance.palette();
        let most = self.schema.map_or(0, |schema| {
            self.listing
                .of(schema, self.kind)
                .iter()
                .filter_map(|o| o.rows)
                .max()
                .unwrap_or(0)
        });
        self.lines
            .get(range.clone())
            .unwrap_or_default()
            .iter()
            .zip(range)
            .map(|(line, index)| match line {
                Line::Caption(text) => div()
                    .h(px(ROW))
                    .flex()
                    .items_end()
                    .pb(px(3.))
                    .px(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .truncate()
                    .child(text.to_uppercase())
                    .into_any_element(),
                Line::Note(text) => div()
                    .px(px(S2))
                    .py(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    // A cheap reference to the text.
                    .child(text.clone())
                    .into_any_element(),
                Line::Closest(at) => self.closest_line(*at, index, palette, cx),
                Line::InDatabase(at) => self.database_object_line(*at, palette),
                Line::Object { at, place } => {
                    self.object_line(*at, *place, index, most, palette, cx)
                }
            })
            .collect()
    }

    /// A row for one of the database's own objects: its mark, name and
    /// what it fires on. It opens nothing yet.
    fn database_object_line(&self, at: usize, palette: &Palette) -> AnyElement {
        let Some(object) = self.listing.in_database(self.kind).get(at) else {
            return div().into_any_element();
        };
        let (letter_text, color) = mark(object.kind, palette);
        div()
            .h(px(ROW))
            .pl(px(S2))
            .pr(px(S1))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(letter(letter_text, color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .mono()
                    .text_color(rgb(palette.tree_text))
                    .child(SharedString::from(object.name.to_string())),
            )
            .children(object.detail.as_deref().map(|detail| {
                div()
                    .flex_none()
                    .mono()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(SharedString::from(detail.to_owned()))
            }))
            .into_any_element()
    }

    fn closest_line(
        &self,
        at: usize,
        index: usize,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(object) = self.listing.objects().get(at) else {
            return div().into_any_element();
        };
        let schema = self
            .listing
            .schema_at(object.schema)
            .map_or("", |s| &*s.name);
        let selected = self.selected == Some(index);
        div()
            .id(("closest", index))
            .h(px(ROW))
            .px(px(S2))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.chip)))
            .mono()
            .text_color(rgb(palette.accent))
            .child("Closest:")
            .child(format!("{schema}.{}", object.name))
            .on_click(cx.listener(move |explorer, event: &ClickEvent, _, cx| {
                explorer.open(
                    index,
                    event.click_count() > 1,
                    event.modifiers().platform,
                    cx,
                );
            }))
            .into_any_element()
    }

    fn object_line(
        &self,
        at: usize,
        place: Place,
        index: usize,
        most: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(object) = self.listing.objects().get(at) else {
            return div().into_any_element();
        };
        let selected = self.selected == Some(index);
        let (letter_text, color) = mark(object.kind, palette);
        let schema = self
            .listing
            .schema_at(object.schema)
            .map_or("", |s| &*s.name);
        // Another schema's object says where it lives.
        let prefix = (self.schema != Some(object.schema)).then(|| format!("{schema}."));
        let empty = object.rows == Some(0);
        let name_ink = if selected {
            palette.chip_text
        } else if empty {
            palette.muted
        } else {
            palette.tree_text
        };
        let right = self.size_column(object, place, index, most, selected, palette);
        let group = SharedString::new_static("explorer-row");
        let hover = palette.hover_side;
        // What dragging the row into the editor types: what Insert would.
        let dragged = DraggedText {
            text: qualified(schema, &object.name).into(),
            appearance: self.appearance,
        };
        div()
            .id(("object", index))
            // The chip that follows the pointer is the drag's own copy.
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .group(group.clone())
            .relative()
            .w_full()
            .h(px(ROW))
            .pl(px(S2))
            .pr(px(S1))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.chip)))
            .when(!selected, |d| d.hover(move |s| s.bg(rgb(hover))))
            .child(letter(letter_text, color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .mono()
                    .text_color(rgb(name_ink))
                    .when(selected, crate::theme::ty::Type::semibold)
                    .children(
                        prefix.map(|p| div().flex_none().text_color(rgb(palette.muted)).child(p)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(object.name.to_string())),
                    ),
            )
            .child(right)
            .child(Self::row_actions(index, selected, group, palette, cx))
            .on_click(
                cx.listener(move |explorer, event: &ClickEvent, window, cx| {
                    explorer.focus.focus(window, cx);
                    explorer.select(index, cx);
                    explorer.open(
                        index,
                        event.click_count() > 1,
                        event.modifiers().platform,
                        cx,
                    );
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |explorer, _, _, cx| {
                    explorer.select(index, cx);
                    explorer.toggle_pin(index, cx);
                }),
            )
            .into_any_element()
    }

    /// Insert and Peek, over the size column while the pointer is on the
    /// row, so they take no room from the name.
    fn row_actions(
        index: usize,
        selected: bool,
        group: SharedString,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(S1))
            .pl(px(S1))
            .flex()
            .items_center()
            .gap(px(S1))
            .bg(rgb(if selected {
                palette.chip
            } else {
                palette.hover_side
            }))
            .invisible()
            .group_hover(group, Styled::visible)
            .child(
                row_action(("insert", index), "Insert", palette).on_click(cx.listener(
                    move |explorer, _, _, cx| {
                        cx.stop_propagation();
                        explorer.insert(index, cx);
                    },
                )),
            )
            .child(
                row_action(("peek", index), "Peek", palette).on_click(cx.listener(
                    move |explorer, _, _, cx| {
                        cx.stop_propagation();
                        explorer.selected = Some(index);
                        explorer.peek = true;
                        explorer.read_peek(cx);
                        cx.notify();
                    },
                )),
            )
    }

    /// The right of a row: size bar and estimate, a function's result
    /// type, or, for a match of another kind, what it is.
    fn size_column(
        &self,
        object: &Object,
        place: Place,
        index: usize,
        most: u64,
        selected: bool,
        palette: &Palette,
    ) -> AnyElement {
        if place == Place::Elsewhere && object.kind != self.kind {
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(object.kind.singular())
                .into_any_element()
        } else if let Some(rows) = object.rows {
            let share = units::bar_share(rows, most.max(rows));
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .h(px(4.))
                        .w(px(BAR * share))
                        .rounded(px(2.))
                        .bg(rgb(if selected {
                            palette.accent
                        } else {
                            palette.strong
                        })),
                )
                .when_some(object.care, |d, care| {
                    d.child(
                        div()
                            .id(("care", index))
                            .small()
                            .text_color(rgb(palette.warning))
                            .child("▲")
                            .tooltip(tip(care_words(care), None, self.appearance)),
                    )
                })
                .child(
                    div()
                        .min_w(px(38.))
                        .flex()
                        .justify_end()
                        .mono()
                        .small()
                        .tabular()
                        .text_color(rgb(if object.care.is_some() {
                            palette.warning
                        } else {
                            palette.muted
                        }))
                        .child(units::approx_rows(rows)),
                )
                .into_any_element()
        } else {
            div()
                .mono()
                .small()
                .truncate()
                .text_color(rgb(palette.muted))
                .children(
                    object
                        .detail
                        .as_deref()
                        .map(|d| SharedString::from(d.to_owned())),
                )
                .into_any_element()
        }
    }
}

/// The peek's middle: the columns and their types, or why there are none.
/// `note`, when given, says why there are no columns (still reading, or
/// none); otherwise the kind does.
fn peek_body(
    kind: ObjectKind,
    columns: &[Column],
    note: Option<&'static str>,
    palette: &Palette,
) -> AnyElement {
    if columns.is_empty() {
        return div()
            .small()
            .text_color(rgb(palette.muted))
            .child(note.unwrap_or_else(|| match kind {
                ObjectKind::Table => "Columns are still being read.",
                ObjectKind::Function => "Opening it shows its definition.",
                ObjectKind::Sequence => "Opening it reads its current value.",
                k if k.has_rows() => "Its columns show when you open it.",
                _ => "Nothing to open yet: its definition comes with the object view.",
            }))
            .into_any_element();
    }
    let more = columns.len().saturating_sub(PEEK_COLUMNS);
    div()
        .flex()
        .flex_col()
        .children(columns.iter().take(PEEK_COLUMNS).map(|column| {
            div()
                .flex()
                .justify_between()
                .gap(px(S3))
                .mono()
                .small()
                .child(
                    div()
                        .truncate()
                        .child(SharedString::from(column.name.to_string())),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(palette.muted))
                        .child(SharedString::from(column.type_name.to_string())),
                )
        }))
        .when(more > 0, |d| {
            d.child(
                div()
                    .mono()
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(format!("+ {more} more")),
            )
        })
        .into_any_element()
}

/// A heading inside a menu.
fn menu_caption(text: &str, palette: &Palette) -> AnyElement {
    div()
        .px(px(S2))
        .pt(px(S2))
        .pb(px(2.))
        .caption()
        .semibold()
        .text_color(rgb(palette.muted))
        .child(text.to_uppercase())
        .into_any_element()
}

/// A sentence at the foot of a menu.
fn menu_note(text: String, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .px(px(S2))
        .pt(px(S2))
        .pb(px(S1))
        .small()
        .text_color(rgb(palette.muted))
        .child(text)
        .into_any_element()
}

/// "Extensions, publications and foreign servers": kinds' plurals as a
/// sentence begins them.
fn sentence_list(kinds: &[ObjectKind]) -> String {
    let words: Vec<String> = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
            let plural = kind.plural();
            if i == 0 {
                plural.to_owned()
            } else {
                plural.to_lowercase()
            }
        })
        .collect();
    match words.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => words.concat(),
    }
}

/// The lines for one of the database's own kinds: a heading, then each
/// whose name holds the filter's text.
fn database_lines(listing: &Listing, database: &str, kind: ObjectKind, query: &str) -> Vec<Line> {
    let all = listing.in_database(kind);
    let plural = kind.plural().to_lowercase();
    // Lowered once; a database has a handful of these, so lowering each
    // name to compare costs nothing worth saving.
    let query = query.to_lowercase();
    let shown: Vec<Line> = all
        .iter()
        .enumerate()
        .filter(|(_, o)| query.is_empty() || o.name.to_lowercase().contains(&query))
        .map(|(i, _)| Line::InDatabase(i))
        .collect();
    let caption = if all.is_empty() {
        return vec![Line::Note(format!("No {plural} in {database}.").into())];
    } else if query.is_empty() && all.len() == 1 {
        format!("1 {} in {database}", kind.singular())
    } else if query.is_empty() {
        format!("{} {plural} in {database}", grouped(all.len()))
    } else {
        format!(
            "{} of {} {plural} in {database}",
            grouped(shown.len()),
            grouped(all.len())
        )
    };
    std::iter::once(Line::Caption(caption.into()))
        .chain(shown)
        .collect()
}

/// One choice in a menu: a tick for the current one, its name, a count.
fn menu_item(
    id: (&'static str, usize),
    text: String,
    detail: String,
    current: bool,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(26.))
        .px(px(S2))
        .flex()
        .items_center()
        .gap(px(S2))
        .rounded(px(RADIUS_SMALL))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette.hover)))
        .child(div().w(px(ICON_SMALL)).flex_none().when(current, |d| {
            d.child(icon(Icon::Check, ICON_SMALL, palette.accent))
        }))
        .child(div().flex_1().min_w_0().truncate().body().child(text))
        .child(
            div()
                .small()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(detail),
        )
}

/// A small action on a row, shown while the pointer is over it.
fn row_action(
    id: (&'static str, usize),
    text: &'static str,
    palette: &Palette,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(16.))
        .px(px(5.))
        .flex()
        .items_center()
        .rounded(px(RADIUS_SMALL))
        .border_1()
        .border_color(rgb(palette.strong))
        .bg(rgb(palette.work))
        .caption()
        .text_color(rgb(palette.accent))
        .child(text)
}

impl Explorer {
    /// The database and schema chips.
    fn scope_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let schema = self
            .schema
            .and_then(|s| self.listing.schema_at(s))
            .map_or("—", |s| &*s.name);
        let chip = |id: &'static str, mark: &'static str, color: u32, text: String| {
            div()
                .id(id)
                .h(px(24.))
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(6.))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .cursor_pointer()
                .debug_selector(move || id.to_owned())
                .child(letter(mark, color))
                .child(div().min_w_0().truncate().body().semibold().child(text))
                .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
        };
        div()
            .h(px(TABS))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(S2))
            .child(
                chip(
                    "scope-database",
                    "D",
                    palette.kinds.database,
                    self.database.to_string(),
                )
                .on_click(
                    cx.listener(|explorer, _, _, cx| explorer.toggle_menu(Menu::Database, cx)),
                ),
            )
            .child(div().text_color(rgb(palette.muted)).child("/"))
            .child(
                chip("scope-schema", "§", palette.kinds.schema, schema.to_owned()).on_click(
                    cx.listener(|explorer, _, _, cx| explorer.toggle_menu(Menu::Schema, cx)),
                ),
            )
    }

    /// A tab per kind with its count in this schema, the rest under More.
    fn kind_tabs(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let count = |kind| self.count(kind);
        let tab = |kind: ObjectKind| {
            let active = kind == self.kind;
            div()
                .id(kind.key())
                .h(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(5.))
                .rounded(px(RADIUS_SMALL))
                .cursor_pointer()
                .small()
                .when(active, |d| {
                    d.bg(rgb(palette.work))
                        .semibold()
                        .text_color(rgb(palette.work_text))
                })
                .when(!active, |d| d.text_color(rgb(palette.muted)))
                .child(kind.plural())
                .child(
                    div()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(grouped(count(kind))),
                )
        };
        let tabbed: Vec<ObjectKind> = TABBED
            .iter()
            .copied()
            .filter(|kind| self.kinds.contains(kind))
            .collect();
        let others = self
            .kinds
            .iter()
            .chain(&self.database_kinds)
            .any(|kind| !tabbed.contains(kind));
        // A kind chosen under More lights More itself; the caption over
        // the list names it. Its own name in the row ("Materialized views
        // 1") would not fit beside the others.
        let chosen_other = !tabbed.contains(&self.kind);
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(S2))
            .pb(px(S1))
            .children(tabbed.iter().map(|kind| {
                let kind = *kind;
                tab(kind)
                    .on_click(cx.listener(move |explorer, _, _, cx| explorer.pick_kind(kind, cx)))
            }))
            .when(others, |d| {
                d.child(
                    div()
                        .id("more-kinds")
                        .flex_none()
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .px(px(5.))
                        .rounded(px(RADIUS_SMALL))
                        .cursor_pointer()
                        .small()
                        .when(chosen_other, |d| {
                            d.bg(rgb(palette.work))
                                .semibold()
                                .text_color(rgb(palette.work_text))
                        })
                        .when(!chosen_other, |d| d.text_color(rgb(palette.muted)))
                        .child("More")
                        .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
                        .on_click(
                            cx.listener(|explorer, _, _, cx| explorer.toggle_menu(Menu::Kinds, cx)),
                        ),
                )
            })
    }

    /// More's menu: the schema's other kinds, the database's own, and
    /// the Admin kinds named so people know where they went.
    fn kinds_menu(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let item = |id, text, detail, current| menu_item(id, text, detail, current, palette);
        let kind_item = |id: (&'static str, usize), kind: ObjectKind| {
            item(
                id,
                kind.plural().to_owned(),
                grouped(self.count(kind)),
                kind == self.kind,
            )
            .on_click(cx.listener(move |explorer, _, _, cx| explorer.pick_kind(kind, cx)))
            .into_any_element()
        };
        let schema_name = self
            .schema
            .and_then(|s| self.listing.schema_at(s))
            .map_or("", |s| &*s.name);
        let in_schema = self
            .kinds
            .iter()
            .copied()
            .filter(|kind| !TABBED.contains(kind))
            .enumerate()
            .map(|(i, kind)| kind_item(("kind", i), kind));
        let in_database = self
            .database_kinds
            .iter()
            .enumerate()
            .map(|(i, kind)| kind_item(("database-kind", i), *kind));
        let admin = (!self.admin_kinds.is_empty()).then(|| {
            menu_note(
                format!(
                    "{} change the server, so they belong to Admin, not here.",
                    sentence_list(&self.admin_kinds)
                ),
                palette,
            )
        });
        std::iter::once(menu_caption(&format!("In {schema_name}"), palette))
            .chain(in_schema)
            .chain(
                (!self.database_kinds.is_empty())
                    .then(|| menu_caption(&format!("In database {}", self.database), palette)),
            )
            .chain(in_database)
            .chain(admin)
            .collect()
    }

    /// The open menu, over the list.
    fn menu(&self, menu: Menu, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let item = |id, text, detail, current| menu_item(id, text, detail, current, palette);
        let items: Vec<AnyElement> = match menu {
            Menu::Database => {
                let others = self.databases.iter().enumerate().map(|(i, name)| {
                    let current = **name == *self.database;
                    // The menu's own copy, for its click.
                    let chosen = name.clone();
                    item(("database", i), name.to_string(), String::new(), current)
                        .on_click(cx.listener(move |explorer, _, _, cx| {
                            explorer.menu = None;
                            if *chosen != *explorer.database {
                                cx.emit(ExplorerEvent::Database(chosen.clone()));
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                });
                let shown: Vec<AnyElement> = others.collect();
                let overview = item(
                    ("database-overview", 0),
                    format!("{} Overview", self.database),
                    "size, activity, what needs attention".to_owned(),
                    false,
                )
                .debug_selector(|| "database-overview".to_owned())
                .on_click(cx.listener(|explorer, _, _, cx| {
                    explorer.menu = None;
                    cx.emit(ExplorerEvent::Overview);
                    cx.notify();
                }))
                .into_any_element();
                let known = item(
                    ("database-known", 0),
                    format!("About {}", self.database),
                    "its facts, schemas, terms".to_owned(),
                    false,
                )
                .on_click(cx.listener(|explorer, _, _, cx| {
                    explorer.menu = None;
                    cx.emit(ExplorerEvent::Known(None));
                    cx.notify();
                }))
                .into_any_element();
                let switch = menu_caption("Switch database", palette);
                let others = if shown.is_empty() {
                    vec![
                        div()
                            .p(px(S2))
                            .small()
                            .text_color(rgb(palette.muted))
                            .child("This login can connect to no other database.")
                            .into_any_element(),
                    ]
                } else {
                    shown
                };
                [overview, known, switch]
                    .into_iter()
                    .chain(others)
                    .collect()
            }
            Menu::Schema => self.schema_menu(palette, cx),
            Menu::Kinds => self.kinds_menu(palette, cx),
        };
        Self::menu_box(menu, items, palette)
    }

    /// The schema menu: what is known about the schema shown, then the
    /// schemas to switch to.
    fn schema_menu(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let item = |id, text, detail, current| menu_item(id, text, detail, current, palette);
        let shown = self
            .schema
            .and_then(|index| self.listing.schemas().get(usize::try_from(index).ok()?))
            .map(|schema| schema.name.to_string());
        let known = shown.map(|schema| {
            // The menu's own copy, for its click.
            let named: Box<str> = schema.as_str().into();
            item(
                ("schema-known", 0),
                format!("About {schema}"),
                "what it holds, notes".to_owned(),
                false,
            )
            .on_click(cx.listener(move |explorer, _, _, cx| {
                explorer.menu = None;
                cx.emit(ExplorerEvent::Known(Some(named.clone())));
                cx.notify();
            }))
            .into_any_element()
        });
        let schemas = self
            .listing
            .schemas()
            .iter()
            .enumerate()
            .filter_map(|(i, schema)| {
                let index = u32::try_from(i).ok()?;
                let tables = self.listing.span(index, ObjectKind::Table).len();
                Some(
                    item(
                        ("schema", i),
                        schema.name.to_string(),
                        units::count(u64::try_from(tables).unwrap_or(0), "table", "tables"),
                        self.schema == Some(index),
                    )
                    .on_click(
                        cx.listener(move |explorer, _, _, cx| explorer.pick_schema(index, cx)),
                    )
                    .into_any_element(),
                )
            });
        known
            .into_iter()
            .chain(std::iter::once(menu_caption("Switch schema", palette)))
            .chain(schemas)
            .collect()
    }

    fn menu_box(menu: Menu, items: Vec<AnyElement>, palette: &Palette) -> impl IntoElement {
        let top = match menu {
            Menu::Database | Menu::Schema => TABS,
            Menu::Kinds => TABS + 66.,
        };
        div()
            .id("explorer-menu")
            .occlude()
            .absolute()
            .top(px(top))
            .left(px(S2))
            .w(px(LIST - 2. * S2))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p(px(S1))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(rgb(palette.border))
            .bg(rgb(palette.work))
            .shadow(popover_shadow(palette))
            .text_color(rgb(palette.work_text))
            .children(items)
    }

    /// The selected object's catalog facts over the list's foot: columns
    /// and types, size, comment. No rows are read.
    fn peek_card(&self, palette: &Palette) -> Option<impl IntoElement> {
        let (at, object) = self.object_at(self.selected?)?;
        let schema = self.listing.schema_at(object.schema)?;
        let table = self
            .catalog
            .as_deref()
            .and_then(|catalog| catalog.get(&Name::new(&schema.name, &object.name)));
        // A view's (and the like's) columns, read when the peek opened.
        let (read, note): (&[Column], Option<&'static str>) = match &self.peeked {
            Peeked::Read { at: here, columns } if *here == at => (columns, Some("No columns.")),
            Peeked::Reading { at: here, .. } if *here == at => (&[], Some("Reading its columns…")),
            Peeked::Failed { at: here } if *here == at => {
                (&[], Some("Its columns couldn’t be read."))
            }
            _ => (&[], None),
        };
        let (letter_text, color) = mark(object.kind, palette);
        let size = match (object.rows, object.bytes) {
            (Some(rows), Some(bytes)) => format!(
                "{} rows · {}",
                units::approx_rows(rows),
                units::bytes(bytes)
            ),
            (Some(rows), None) => format!("{} rows", units::approx_rows(rows)),
            _ => object.detail.as_deref().unwrap_or("").to_owned(),
        };
        let columns: &[Column] = table.map_or(read, |t| &t.columns);
        let body = peek_body(object.kind, columns, note, palette);
        Some(
            div()
                .id("peek")
                .occlude()
                .absolute()
                .left(px(S2))
                .right(px(S2))
                .bottom(px(44.))
                .p(px(S3))
                .flex()
                .flex_col()
                .gap(px(S2))
                .rounded(px(RADIUS))
                .border_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .shadow(popover_shadow(palette))
                .text_color(rgb(palette.work_text))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(letter(letter_text, color))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .mono()
                                .semibold()
                                .child(qualified_display(&schema.name, &object.name)),
                        ),
                )
                .when(!size.is_empty(), |d| {
                    d.child(div().small().text_color(rgb(palette.muted)).child(size))
                })
                .children(
                    table
                        .and_then(|t| t.comment.as_deref())
                        .map(|comment| div().small().child(SharedString::from(comment.to_owned()))),
                )
                .child(body)
                .child(
                    div()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child("Space or Esc closes · ↵ opens · catalog only, no rows read"),
                ),
        )
    }

    /// What the list says when there is nothing to list yet.
    fn waiting(&self, palette: &Palette) -> Option<impl IntoElement> {
        let (title, words): (&str, SharedString) = match &self.state {
            State::Idle => (
                "No connection",
                "The database's tables, views and functions show here once it connects.".into(),
            ),
            State::Reading(_) => (
                "Reading the catalog…",
                "One query: names, kinds and estimates.".into(),
            ),
            State::Failed(message) => ("Couldn’t read the catalog", message.to_string().into()),
            State::Ready => return None,
        };
        Some(
            div()
                .px(px(S3))
                .pt(px(S2))
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(div().body().semibold().child(title))
                .child(div().small().text_color(rgb(palette.muted)).child(words)),
        )
    }
}

/// `schema.name` as the peek's heading shows it.
fn qualified_display(schema: &str, name: &str) -> SharedString {
    format!("{schema}.{name}").into()
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let count = self.lines.len();
        let list: AnyElement = if count > VIRTUAL_FROM {
            uniform_list(
                "explorer-lines",
                count,
                cx.processor(|explorer, range, _, cx| explorer.draw_lines(range, cx)),
            )
            .flex_1()
            .px(px(S1))
            .into_any_element()
        } else {
            div()
                .id("explorer-lines")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(S1))
                .children(self.draw_lines(0..count, cx))
                .into_any_element()
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::open_action))
            .on_action(cx.listener(Self::peek_action))
            .on_action(cx.listener(Self::dismiss))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .text_color(rgb(palette.tree_text))
            .child(self.scope_bar(palette, cx))
            .child(
                // A flex column, so the field keeps the full width whatever
                // is typed in it.
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .px(px(S2))
                    .pb(px(6.))
                    // An entity handle is a cheap reference.
                    .child(self.filter.clone()),
            )
            .when(matches!(self.state, State::Ready), |d| {
                d.child(self.kind_tabs(palette, cx))
            })
            .children(self.waiting(palette))
            .child(list)
            .child(
                div()
                    .flex_none()
                    .px(px(S3))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(palette.border))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Click opens it. Space peeks; right-click pins."),
            )
            .children(self.peek.then(|| self.peek_card(palette)).flatten())
            .children(self.menu.map(|menu| self.menu(menu, palette, cx)))
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{DatabaseObject, Listing, Object, ObjectKind, Schema};
    use sequelizer_store::Pin;

    use super::{Line, Place, database_lines, lines, qualified, sentence_list};

    fn listing() -> Listing {
        let schema = |name: &str, can_create| Schema {
            name: name.into(),
            owner: "app".into(),
            can_create,
        };
        let object = |schema, name: &str, kind| Object {
            schema,
            name: name.into(),
            kind,
            detail: None,
            rows: Some(10),
            bytes: None,
            care: None,
        };
        Listing::new(
            vec![
                schema("billing", true),
                schema("public", true),
                schema("reporting", false),
            ],
            vec![
                object(0, "invoices", ObjectKind::Table),
                object(1, "orders", ObjectKind::Table),
                object(1, "order_items", ObjectKind::Table),
                object(1, "order_summary", ObjectKind::View),
            ],
        )
    }

    fn captions(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .filter_map(|line| match line {
                Line::Caption(text) | Line::Note(text) => Some(text.to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn pins_come_first_then_every_object_of_the_kind() {
        let listing = listing();
        let pins = [Pin {
            schema: "billing".into(),
            name: "invoices".into(),
            kind: ObjectKind::Table,
        }];
        let built = lines(&listing, &pins, 1, ObjectKind::Table, "");
        assert_eq!(captions(&built), ["Pinned", "All 2 tables in public"]);
        assert!(matches!(
            built.get(1),
            Some(Line::Object {
                place: Place::Pinned,
                ..
            })
        ));
        assert_eq!(built.len(), 5);
    }

    #[test]
    fn an_empty_schema_says_who_owns_it_and_whether_you_can_create() {
        let built = lines(&listing(), &[], 2, ObjectKind::Table, "");
        assert_eq!(
            captions(&built),
            [
                "reporting has no tables yet",
                "Owned by app. This login cannot create here: ask the owner for CREATE on reporting."
            ]
        );
    }

    #[test]
    fn filtering_shows_matches_here_then_elsewhere() {
        let built = lines(&listing(), &[], 1, ObjectKind::Table, "ord");
        assert_eq!(
            captions(&built),
            ["2 of 2 tables in public", "Elsewhere in this database"]
        );
        assert!(matches!(
            built.last(),
            Some(Line::Object {
                place: Place::Elsewhere,
                ..
            })
        ));
    }

    #[test]
    fn no_match_offers_the_closest_name_in_any_schema() {
        let built = lines(&listing(), &[], 1, ObjectKind::Table, "invoice_lines");
        assert_eq!(
            captions(&built),
            ["No table in public matches “invoice_lines”"]
        );
        assert!(matches!(built.last(), Some(Line::Closest(0))));
    }

    #[test]
    fn names_are_quoted_only_when_they_must_be() {
        assert_eq!(qualified("public", "orders"), "public.orders");
        assert_eq!(
            qualified("Sales", "order items"),
            "\"Sales\".\"order items\""
        );
        assert_eq!(
            qualified("public", "order_total(bigint)"),
            "public.order_total"
        );
    }

    #[test]
    fn the_databases_own_kinds_list_apart_from_any_schema() {
        let trigger = |name: &str| DatabaseObject {
            name: name.into(),
            kind: ObjectKind::EventTrigger,
            detail: Some("ddl_command_end".into()),
        };
        let listing = listing().with_database_objects(vec![trigger("audit_ddl"), trigger("stamp")]);
        let all = database_lines(&listing, "shop", ObjectKind::EventTrigger, "");
        assert_eq!(captions(&all), ["2 event triggers in shop"]);
        assert!(matches!(
            all.as_slice(),
            [_, Line::InDatabase(0), Line::InDatabase(1)]
        ));
        let found = database_lines(&listing, "shop", ObjectKind::EventTrigger, "STAMP");
        assert_eq!(captions(&found), ["1 of 2 event triggers in shop"]);
        assert!(matches!(found.as_slice(), [_, Line::InDatabase(1)]));
        let one = self::listing().with_database_objects(vec![trigger("stamp")]);
        assert_eq!(
            captions(&database_lines(&one, "shop", ObjectKind::EventTrigger, "")),
            ["1 event trigger in shop"]
        );
        let none = database_lines(&self::listing(), "shop", ObjectKind::EventTrigger, "");
        assert_eq!(captions(&none), ["No event triggers in shop."]);
    }

    #[test]
    fn admin_kinds_are_named_as_a_sentence() {
        assert_eq!(
            sentence_list(&[
                ObjectKind::Extension,
                ObjectKind::Publication,
                ObjectKind::ForeignServer
            ]),
            "Extensions, publications and foreign servers"
        );
        assert_eq!(sentence_list(&[ObjectKind::Extension]), "Extensions");
        assert_eq!(sentence_list(&[]), "");
    }
}
