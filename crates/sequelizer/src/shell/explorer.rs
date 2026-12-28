//! The explorer: Explorer's list. A filter with a refresh beside it, the
//! kinds (Tables, Views, Functions, the rest under More), the database and the schema
//! being looked at, then one flat list: what is pinned, then every object
//! of the kind in the schema with the catalog's row estimate.
//!
//! The listing is read in one catalog query when the connection opens
//! (`Connection::objects`), and again on refresh; filtering, counting and
//! switching kind or schema are local and instant. Clicking an object
//! opens it; what else can be done with it is in its right-click menu.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyBinding, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, actions, anchored, deferred, div, prelude::*, px, rgb,
    uniform_list,
};
use sequelizer_context::{Catalog, Column, Name};
use sequelizer_engine::{
    Capabilities, Care, Container, Dialect, Found, Listing, Object, ObjectKind,
};
use sequelizer_store::{KeptAs, Pin, Scope};

use super::changed::Changed;
use super::flat::{list_heading, list_row};
use super::kind_mark;
use super::uses::{Sort, Uses};
use crate::assets::Icon;
use crate::db::Connection;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::motion::Refresh;
use crate::theme::size::{
    HAIR, ICON_SMALL, LIST, LIST_ROW, RADIUS, RADIUS_SMALL, S1, S2, S3, S4, TIGHT,
};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{
    backdrop, icon, icon_button, menu_panel, menu_row, menu_rule, popover_shadow, segmented_with,
    tip,
};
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
/// The icon before a name.
const MARK: f32 = 15.;
/// Past this many lines the list draws only those in view.
const VIRTUAL_FROM: usize = 300;
/// Matches listed under "Elsewhere" while filtering.
const ELSEWHERE: usize = 30;
/// Kinds with a tab of their own; the rest are under More.
const TABBED: [ObjectKind; 3] = [ObjectKind::Table, ObjectKind::View, ObjectKind::Function];
/// Kinds More always has, also with none of them: people look for these,
/// and one left out would read as one Sequelizer doesn't know.
const ALWAYS: [ObjectKind; 4] = [
    ObjectKind::Trigger,
    ObjectKind::Index,
    ObjectKind::Sequence,
    ObjectKind::Type,
];
/// Columns a peek shows before "+ N more".
const PEEK_COLUMNS: usize = 8;

/// What the explorer asks of the window.
pub enum ExplorerEvent {
    /// What changed since the last read, pressed.
    Changed,
    /// Something used lately, pressed.
    Kept(KeptAs),
    /// Open this object: in the preview tab, or a tab of its own when
    /// `keep` (a double click) or `beside` (Cmd-click).
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
        keep: bool,
        beside: bool,
    },
    /// Open a new query with this SQL, unrun.
    Query(Box<str>),
    /// Read the catalog again.
    Refresh,
    /// Connect to another database on the same server.
    Database(Box<str>),
    /// Show what is known about the database: its own page.
    Known,
    /// Show what this schema holds: its page.
    About(Box<str>),
    /// A schema's diagram.
    Diagram(Box<str>),
    /// The title bar's connection menu, opened (`SEQUELIZER_DEV_MENU=places`).
    Places,
    /// Show the database's environments (only from
    /// `SEQUELIZER_DEV_DATABASE`; the title bar's switcher offers it).
    Environments,
    /// `SEQUELIZER_DEV_FIND`: open ⌘P with this typed, for screenshots.
    Find(Box<str>),
}

/// Where the listing is.
enum State {
    /// No connection open in the window.
    Idle,
    /// Nothing read yet. A refresh leaves what is listed in place.
    Reading,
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
    /// What extensions brought, pressed to list or put away.
    Brought {
        said: SharedString,
        open: bool,
    },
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
    /// Under the extension it came with.
    Brought,
}

/// An open menu.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Menu {
    Database,
    Schema,
    Kinds,
    /// What can be done with the object on `line`, where it was pressed.
    Object {
        line: usize,
        at: Point<Pixels>,
    },
}

/// What the kinds' switch picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Kind(ObjectKind),
    /// A kind from More's menu.
    More,
}

pub struct Explorer {
    focus: FocusHandle,
    filter: Entity<TextField>,
    _filter_events: Subscription,
    state: State,
    /// The catalog being read, first or again.
    reading: Option<Task<()>>,
    /// When what is listed was read, as the Mac's clock says it.
    read_at: SharedString,
    listing: Listing,
    /// Columns and comments, for peeking: completion's catalog, shared.
    catalog: Option<Arc<Catalog>>,
    /// The kinds the engine has inside a schema, in its order.
    kinds: Vec<ObjectKind>,
    /// Whose SQL a name or a query is written in.
    dialect: Dialect,
    /// It has schemas to pick from; without, a file's tables are all there is.
    has_schemas: bool,
    /// The Work kinds that belong to the database itself (event triggers).
    database_kinds: Vec<ObjectKind>,
    kind: ObjectKind,
    /// Whether what extensions brought is listed, once the person said;
    /// until then it is only where there is nothing else.
    brought: Option<bool>,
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
    /// What changed since the last read: the window's.
    changed: Entity<Changed>,
    _changed: Subscription,
    /// What is kept for this database, for those opened lately.
    uses: Entity<Uses>,
    _uses: Subscription,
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
    pub fn new(
        (changed, uses): (Entity<Changed>, Entity<Uses>),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            TextField::new("", cx)
                .with_icon(Icon::Search)
                .with_placeholder("Filter")
        });
        let filter_events =
            cx.subscribe_in(&filter, window, |explorer, _, event, _, cx| match event {
                FieldEvent::Changed => explorer.rebuild(cx),
                FieldEvent::Submit => explorer.open_selected(false, false, cx),
            });
        Self {
            focus: cx.focus_handle(),
            filter,
            _filter_events: filter_events,
            state: State::Idle,
            reading: None,
            read_at: SharedString::default(),
            listing: Listing::default(),
            catalog: None,
            kinds: vec![ObjectKind::Table],
            dialect: Dialect::default(),
            has_schemas: true,
            database_kinds: Vec::new(),
            kind: ObjectKind::Table,
            brought: None,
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
            _changed: cx.observe(&changed, |_, _, cx| cx.notify()),
            changed,
            _uses: cx.observe(&uses, |_, _, cx| cx.notify()),
            uses,
        }
    }

    /// Reads what `connection` holds, and this database's pins.
    pub fn load(&mut self, connection: &Connection, label: &str, cx: &mut Context<Self>) {
        let capabilities = connection.capabilities();
        self.dialect = capabilities.dialect;
        self.has_schemas = capabilities.has_schemas();
        self.kinds = schema_kinds(capabilities);
        self.database_kinds = capabilities
            .work_kinds()
            .filter(|kind| kind.container() == Container::Database)
            .collect();
        if !self.kinds.contains(&self.kind) && !self.database_kinds.contains(&self.kind) {
            self.kind = self.kinds.first().copied().unwrap_or(ObjectKind::Table);
        }
        // The same database read again keeps its place, and its list until
        // the new one is here.
        let again = matches!(self.state, State::Ready)
            && *self.database == *connection.database()
            && *self.connection == *label;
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
                explorer.reading = None;
                explorer.databases = databases;
                explorer.pins = pins;
                explorer.recent = recent;
                match listed {
                    Ok(listing) => {
                        let shown = explorer.schema.filter(|_| again);
                        let kept = shown
                            .and_then(|schema| explorer.listing.schema_at(schema))
                            .and_then(|schema| listing.schema(&schema.name));
                        let home = explorer.dialect.home_schema();
                        explorer.schema = kept.or_else(|| default_schema(&listing, home));
                        explorer.listing = listing;
                        explorer.state = State::Ready;
                        explorer.read_at = jiff::Zoned::now()
                            .strftime("Read at %H:%M")
                            .to_string()
                            .into();
                    }
                    Err(error) => explorer.state = State::Failed(error.to_string().into()),
                }
                explorer.rebuild(cx);
                if !again && matches!(explorer.state, State::Ready) {
                    explorer.dev_switches(cx);
                }
            })
            .ok();
        });
        self.reading = Some(reading);
        if !again {
            self.state = State::Reading;
        }
        self.rebuild(cx);
    }

    /// Whether the listing has been read: tests wait for it before using
    /// the menus, which the listing's arrival redraws.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) const fn is_listed(&self) -> bool {
        matches!(self.state, State::Ready)
    }

    /// Where a new table goes: the home schema if this login may make one there,
    /// else the first schema it may; the home one where there is none, and the
    /// server says why not.
    pub(super) fn place_to_create(&self) -> Box<str> {
        let may = |name: Option<&str>| {
            self.listing
                .schemas()
                .iter()
                .find(|s| s.can_create && name.is_none_or(|name| *s.name == *name))
        };
        may(Some(self.dialect.home_schema()))
            .or_else(|| may(None))
            .map_or_else(
                || self.dialect.home_schema().into(),
                |schema| Box::clone(&schema.name),
            )
    }

    /// Opens the statement for the table at `line`, unrun.
    fn open_care(&self, line: usize, care: Care, cx: &mut Context<Self>) {
        let Some(Line::Object { at, .. }) = self.lines.get(line) else {
            return;
        };
        if let Some(object) = self.listing.objects().get(*at)
            && let Some(schema) = self.listing.schema_at(object.schema)
        {
            let sql = care_sql(care, &schema.name, &object.name);
            cx.emit(ExplorerEvent::Query(sql.into()));
        }
    }

    /// Lists `schema`'s tables, whatever kind was shown or looked for.
    pub(super) fn show_schema(&mut self, schema: &str, cx: &mut Context<Self>) {
        if let Some(schema) = self.listing.schema(schema) {
            self.kind = ObjectKind::Table;
            self.filter.update(cx, |field, cx| field.set_text("", cx));
            self.pick_schema(schema, cx);
        }
    }

    /// Types `text` into the filter.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) fn look_for(&self, text: &str, cx: &mut Context<Self>) {
        self.filter.update(cx, |field, cx| field.set_text(text, cx));
    }

    /// The objects listed, by name.
    #[cfg(test)]
    #[cfg(feature = "server-tests")]
    pub(super) fn shown(&self) -> Vec<String> {
        (0..self.lines.len())
            .filter_map(|line| self.sql_name(line))
            .collect()
    }

    /// The window's connection closed or failed: nothing to list.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.state = State::Idle;
        self.reading = None;
        self.menu = None;
        self.listing = Listing::default();
        self.peeked = Peeked::Nothing;
        self.source = None;
        self.rebuild(cx);
    }

    /// How its objects are called.
    pub(super) const fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// Every schema's objects, as read on connect.
    pub(super) const fn listing(&self) -> &Listing {
        &self.listing
    }

    /// Columns and comments, once the editor's catalog is read.
    pub(super) fn catalog(&self) -> Option<&Catalog> {
        self.catalog.as_deref()
    }

    /// The same, shared: Meaning holds it too.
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
    pub(super) fn opened(
        &mut self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        cx: &mut Context<Self>,
    ) {
        // Opened from elsewhere, the list shows it too, where it lists it.
        let line = (0..self.lines.len()).find(|&line| {
            self.object_at(line).is_some_and(|(_, object)| {
                let its = self.listing.schema_at(object.schema);
                object.kind == kind
                    && *object.name == *name
                    && its.is_some_and(|its| *its.name == *schema)
            })
        });
        if let Some(line) = line {
            self.select(line, cx);
        }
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
        if let Some(schema) = crate::switches::var("SEQUELIZER_DEV_SCHEMA")
            .ok()
            .and_then(|name| self.listing.schema(&name))
        {
            self.schema = Some(schema);
        }
        if let Some(kind) = crate::switches::var("SEQUELIZER_DEV_KIND")
            .ok()
            .and_then(|key| ObjectKind::from_key(&key))
        {
            self.kind = kind;
        }
        if let Ok(text) = crate::switches::var("SEQUELIZER_DEV_FILTER") {
            self.filter
                .update(cx, |field, cx| field.set_text(&text, cx));
        }
        self.rebuild(cx);
        self.peek = crate::switches::var_os("SEQUELIZER_DEV_PEEK").is_some();
        if self.peek && self.selected.is_none() {
            // Peeking needs something selected: the first object.
            self.step(true, cx);
        }
        self.read_peek(cx);
        // SEQUELIZER_DEV_CHANGED=1: what changed.
        if crate::switches::var_os("SEQUELIZER_DEV_CHANGED").is_some() {
            cx.emit(ExplorerEvent::Changed);
        }
        // SEQUELIZER_DEV_DIAGRAM=<schema>: its diagram.
        if let Ok(schema) = crate::switches::var("SEQUELIZER_DEV_DIAGRAM") {
            let schema = schema.split(';').next().unwrap_or_default();
            cx.emit(ExplorerEvent::Diagram(schema.into()));
        }
        // SEQUELIZER_DEV_DATABASE=1: the database's Environments
        if crate::switches::var_os("SEQUELIZER_DEV_DATABASE").is_some() {
            cx.emit(ExplorerEvent::Environments);
        }
        // SEQUELIZER_DEV_FIND=<text>: ⌘P with that typed.
        if let Ok(text) = crate::switches::var("SEQUELIZER_DEV_FIND") {
            cx.emit(ExplorerEvent::Find(text.into()));
        }
        // SEQUELIZER_DEV_CLICK=<name>: that object of the kind, in the
        // schema, clicked once.
        if let Ok(name) = crate::switches::var("SEQUELIZER_DEV_CLICK") {
            self.rebuild(cx);
            if let Some(line) = self.lines.iter().position(|line| {
                matches!(line, Line::Object { at, .. }
                    if self.listing.objects().get(*at).is_some_and(|o| *o.name == *name))
            }) {
                self.selected = Some(line);
                self.open(line, false, false, cx);
            }
        }
        self.menu = match crate::switches::var("SEQUELIZER_DEV_MENU").as_deref() {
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
        let among = if self.has_schemas {
            schema_name
        } else {
            &self.database
        };
        let placeholder = format!("Filter {among}");
        self.lines = match (&self.state, self.schema) {
            (State::Ready, _) if self.kind.container() == Container::Database => {
                database_lines(&self.listing, &self.database, self.kind, query)
            }
            (State::Ready, Some(schema)) => {
                let sought = Sought {
                    schema,
                    database: (!self.has_schemas).then_some(&*self.database),
                    kind: self.kind,
                    query,
                };
                lines(&self.listing, &self.pins, sought, self.brought)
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

    /// Shows the first object's facts, as its menu's Peek does.
    #[cfg(all(test, feature = "server-tests"))]
    pub fn peek_at_first(&mut self, cx: &mut Context<Self>) {
        self.selected = self
            .lines
            .iter()
            .position(|line| matches!(line, Line::Object { .. }));
        self.peek = true;
        cx.notify();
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

    /// The name of the object on `line`, as SQL writes it.
    fn sql_name(&self, line: usize) -> Option<String> {
        let (_, object) = self.object_at(line)?;
        let schema = self.listing.schema_at(object.schema)?;
        Some(qualified(self.dialect, &schema.name, &object.name))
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
        self.brought = None;
        self.menu = None;
        self.selected = None;
        self.rebuild(cx);
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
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

/// The schema to start in: of those with a table, the one whose busiest
/// table is read the most, as the database's own page has them; before any
/// read is counted, `home`, else the one with the most tables.
fn default_schema(listing: &Listing, home: &str) -> Option<u32> {
    let at_home = listing.schema(home);
    let count = u32::try_from(listing.schemas().len()).unwrap_or(u32::MAX);
    // The first of those alike.
    (0..count)
        .rev()
        .filter(|schema| own_tables(listing, *schema) > 0)
        .max_by_key(|schema| {
            (
                listing.schema_at(*schema).and_then(|s| s.busiest),
                at_home == Some(*schema),
                own_tables(listing, *schema),
            )
        })
        .or(at_home)
        .or_else(|| (count > 0).then_some(0))
}

/// How many tables a schema has that no extension brought.
fn own_tables(listing: &Listing, schema: u32) -> usize {
    let tables = listing.of(schema, ObjectKind::Table).iter();
    tables.filter(|table| table.extension.is_none()).count()
}

/// A name as it is typed into SQL: quoted only when it must be. A
/// function goes in without its argument types, ready for its call.
fn qualified(dialect: Dialect, schema: &str, name: &str) -> String {
    let bare = name.split_once('(').map_or(name, |(bare, _)| bare);
    sequelizer_sql::path_in(dialect, &Name::new(schema, bare))
}

/// Under an empty schema's line: whose it is, and how something gets there.
fn empty_note(schema: &sequelizer_engine::Schema) -> Line {
    let (name, owner) = (&schema.name, &schema.owner);
    let create = if owner.is_empty() {
        // Nobody owns a lake's schema.
        "Import a CSV from the database\u{2019}s page, or write a CREATE TABLE.".to_owned()
    } else if schema.can_create {
        format!("You can CREATE in {name}; it is owned by {owner}.")
    } else {
        format!(
            "Owned by {owner}. This login cannot create here: ask the owner for CREATE on {name}."
        )
    };
    Line::Note(create.into())
}

/// What the list is about: a kind in a schema, and what is typed.
#[derive(Debug, Clone, Copy)]
struct Sought<'a> {
    schema: u32,
    /// What stands for the schema, where the engine has none.
    database: Option<&'a str>,
    kind: ObjectKind,
    query: &'a str,
}

/// The pinned objects that are still there.
fn pinned_lines(listing: &Listing, pins: &[Pin]) -> Vec<Line> {
    let there = pins
        .iter()
        .filter_map(|pin| listing.position(&pin.schema, &pin.name, pin.kind));
    there
        .map(|at| Line::Object {
            at,
            place: Place::Pinned,
        })
        .collect()
}

/// The objects at `brought`, which extensions brought, under a line that
/// says from where: listed when `open`.
fn brought_lines(listing: &Listing, mut brought: Vec<usize>, open: bool) -> Vec<Line> {
    let from = |at: &usize| {
        listing
            .objects()
            .get(*at)
            .and_then(|o| o.extension.as_deref())
    };
    brought.sort_by_key(from);
    let mut extensions: Vec<&str> = brought.iter().filter_map(from).collect();
    extensions.dedup();
    let count = grouped(brought.len());
    let said = match extensions.as_slice() {
        [] => return Vec::new(),
        [one] => format!("{count} from {one}"),
        many => format!("{count} from {} extensions", many.len()),
    };
    // Of several, each is named over its own.
    let many = extensions.len() > 1;
    let listed = extensions.iter().filter(|_| open).flat_map(|name| {
        let of = brought.iter().filter(|at| from(at) == Some(*name));
        let caption = many.then(|| Line::Caption((*name).to_owned().into()));
        caption.into_iter().chain(of.map(|at| Line::Object {
            at: *at,
            place: Place::Brought,
        }))
    });
    std::iter::once(Line::Brought {
        said: said.into(),
        open,
    })
    .chain(listed)
    .collect()
}

/// The list's lines: pins, then the kind's objects in the schema, then
/// what extensions brought; or, while filtering, matches here, then elsewhere, or the closest name.
fn lines(
    listing: &Listing,
    pins: &[Pin],
    Sought {
        schema,
        database,
        kind,
        query,
    }: Sought<'_>,
    brought_open: Option<bool>,
) -> Vec<Line> {
    let schema_name = listing.schema_at(schema).map_or("", |s| &*s.name);
    let schema_name = database.unwrap_or(schema_name);
    let plural = kind.plural().to_lowercase();
    let span = listing.span(schema, kind);
    // Kept views are views too: they follow them, marked.
    let kept = if kind == ObjectKind::View {
        listing.span(schema, ObjectKind::MaterializedView)
    } else {
        0..0
    };
    let count = span.len() + kept.len();
    if query.is_empty() {
        let pinned = pinned_lines(listing, pins);
        let heading = (!pinned.is_empty()).then(|| Line::Caption("Pinned".into()));
        let is_brought = |at: &usize| {
            listing
                .objects()
                .get(*at)
                .is_some_and(|o| o.extension.is_some())
        };
        let (brought, own): (Vec<usize>, Vec<usize>) = span.chain(kept).partition(is_brought);
        let open = brought_open.unwrap_or(own.is_empty());
        let count = own.len();
        let body = if count == 0 && !brought.is_empty() {
            vec![Line::Caption(
                format!("{schema_name} has no {plural} of its own").into(),
            )]
        } else if count == 0 {
            let note = listing.schema_at(schema).map(empty_note);
            vec![Line::Caption(
                format!("{schema_name} has no {plural} yet").into(),
            )]
            .into_iter()
            .chain(note)
            .collect::<Vec<_>>()
        } else {
            let words = if count == 1 {
                format!("1 {} in {schema_name}", kind.singular())
            } else {
                format!("{} {plural} in {schema_name}", grouped(count))
            };
            // The schema's row over the list already counts its tables.
            let caption = (kind != ObjectKind::Table || !pinned.is_empty())
                .then(|| Line::Caption(words.into()));
            caption
                .into_iter()
                .chain(own.into_iter().map(|at| Line::Object {
                    at,
                    place: Place::Here,
                }))
                .collect()
        };
        return heading
            .into_iter()
            .chain(pinned)
            .chain(body)
            .chain(brought_lines(listing, brought, open))
            .collect();
    }
    let found = listing.find(query, schema, kind, ELSEWHERE);
    let (kept_here, elsewhere): (Vec<usize>, Vec<usize>) =
        found.elsewhere.iter().partition(|at| kept.contains(at));
    let found = Found {
        here: found.here.into_iter().chain(kept_here).collect(),
        elsewhere,
    };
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
                grouped(count)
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

/// What the mark on a table that wants care says.
fn care_words(care: Care) -> String {
    match care {
        Care::Bloat { dead_percent } => {
            format!("{dead_percent}% of its rows are dead. Press for the VACUUM, in Query.")
        }
        Care::Wraparound => "Its rows are old enough that the server will freeze them by itself, \
             whatever the hour. Press for the VACUUM that does it now, in Query."
            .to_owned(),
    }
}

/// The statement that puts it right, for the person to run.
fn care_sql(care: Care, schema: &str, table: &str) -> String {
    let what = match care {
        Care::Bloat { .. } => "ANALYZE",
        Care::Wraparound => "FREEZE, ANALYZE",
    };
    format!(
        "VACUUM ({what}) {};",
        qualified(Dialect::Postgres, schema, table)
    )
}

impl Explorer {
    fn draw_lines(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let palette = theme::palette(cx);
        self.lines
            .get(range.clone())
            .unwrap_or_default()
            .iter()
            .zip(range)
            .map(|(line, index)| match line {
                Line::Caption(text) => div()
                    .h(px(LIST_ROW))
                    .flex()
                    .items_center()
                    .px(px(S2))
                    .caption()
                    .text_color(rgb(palette.muted))
                    // A cheap reference to the text.
                    .child(div().min_w_0().truncate().child(text.clone()))
                    .into_any_element(),
                Line::Note(text) => div()
                    .px(px(S2))
                    .py(px(S1))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(text.clone())
                    .into_any_element(),
                Line::Closest(at) => self.closest_line(*at, index, palette, cx),
                Line::Brought { said, open } => Self::brought_line(said, *open, palette, cx),
                Line::InDatabase(at) => self.database_object_line(*at, palette),
                Line::Object { at, place } => self.object_line(*at, *place, index, palette, cx),
            })
            .collect()
    }

    /// What extensions brought, listed under it or put away.
    fn brought_line(
        said: &SharedString,
        open: bool,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mark = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        list_row(palette)
            .id("explorer-brought")
            .debug_selector(|| "explorer-brought".to_owned())
            .cursor_pointer()
            .hover(|row| row.bg(rgb(palette.hover_side)))
            .child(icon(mark, 10., palette.muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .caption()
                    .text_color(rgb(palette.muted))
                    // A cheap reference to the text.
                    .child(said.clone()),
            )
            .on_click(cx.listener(move |explorer, _, _, cx| {
                explorer.brought = Some(!open);
                explorer.rebuild(cx);
            }))
            .into_any_element()
    }

    /// A row for one of the database's own objects: its name and what it
    /// fires on. It opens nothing yet.
    fn database_object_line(&self, at: usize, palette: &Palette) -> AnyElement {
        let Some(object) = self.listing.in_database(self.kind).get(at) else {
            return div().into_any_element();
        };
        let (which, _) = kind_mark(object.kind, palette);
        list_row(palette)
            .child(icon(which, MARK, palette.muted))
            .child(named(None, &object.name, palette))
            .children(
                object
                    .detail
                    .as_deref()
                    .map(|detail| aside(detail.to_owned(), palette).mono()),
            )
            .into_any_element()
    }

    /// The questions and dashboards opened last: not while something is
    /// looked for, nor before there are any.
    fn lately(&self, palette: &Palette, cx: &Context<Self>) -> Option<gpui::Div> {
        let lately = self.uses.read(cx).lately();
        if lately.is_empty()
            || !matches!(self.state, State::Ready)
            || !self.filter.read(cx).text().trim().is_empty()
        {
            return None;
        }
        let rows = lately.into_iter().enumerate().map(|(at, kept)| {
            let what = kept.what;
            list_row(palette)
                .id(("used-lately", at))
                .debug_selector(move || format!("used-lately-{at}"))
                .cursor_pointer()
                .hover(|row| row.bg(rgb(palette.hover)))
                .child(icon(Sort::of(what).icon(), MARK, palette.muted))
                // A cheap reference to the name.
                .child(div().flex_1().min_w_0().truncate().child(kept.name.clone()))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(ExplorerEvent::Kept(what));
                }))
        });
        Some(
            div()
                .flex_none()
                .child(list_heading("Used lately", palette))
                .children(rows),
        )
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
        let (which, _) = kind_mark(object.kind, palette);
        list_row(palette)
            .id(("closest", index))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.selection)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
            .child(icon(which, MARK, palette.muted))
            .child(named(Some(format!("{schema}.")), &object.name, palette))
            .child(aside("closest".to_owned(), palette))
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
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let Some(object) = self.listing.objects().get(at) else {
            return div().into_any_element();
        };
        let selected = self.selected == Some(index);
        let (which, _) = kind_mark(object.kind, palette);
        // Another schema's object says where it lives.
        let prefix = (self.schema != Some(object.schema))
            .then(|| self.listing.schema_at(object.schema))
            .flatten()
            .map(|schema| format!("{}.", schema.name));
        list_row(palette)
            .id(("object", index))
            .debug_selector(|| format!("object-{}", object.name))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette.selection)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(palette.hover_side))))
            .child(icon(which, MARK, palette.muted))
            .child(named(prefix, &object.name, palette).when(selected, Type::medium))
            .children(object.care.map(|care| {
                div()
                    .id(("care", index))
                    .debug_selector(move || format!("care-{index}"))
                    .flex_none()
                    .p(px(S1))
                    .rounded(px(RADIUS))
                    .hover(|mark| mark.bg(rgb(palette.border)))
                    .child(icon(Icon::Alert, ICON_SMALL, palette.warning))
                    .tooltip(tip(care_words(care), None))
                    .on_click(cx.listener(move |explorer, _, _, cx| {
                        // The row under it isn't pressed too.
                        cx.stop_propagation();
                        explorer.open_care(index, care, cx);
                    }))
            }))
            .children(self.said_beside(object, place, cx).map(|text| {
                aside(text, palette).when(object.care.is_some(), |d| {
                    d.text_color(rgb(palette.warning))
                })
            }))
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
                MouseButton::Right,
                cx.listener(move |explorer, event: &MouseDownEvent, _, cx| {
                    explorer.select(index, cx);
                    explorer.toggle_menu(
                        Menu::Object {
                            line: index,
                            at: event.position,
                        },
                        cx,
                    );
                }),
            )
            .into_any_element()
    }

    /// The right of a row: about how many rows, a function's result type,
    /// or, for a match of another kind, what it is.
    fn said_beside(&self, object: &Object, place: Place, cx: &App) -> Option<String> {
        let schema = self.listing.schema_at(object.schema);
        let is_table = object.kind == ObjectKind::Table;
        if is_table && schema.is_some_and(|s| self.changed.read(cx).is_new(&s.name, &object.name)) {
            return Some("new".to_owned());
        }
        if place == Place::Elsewhere && object.kind != self.kind {
            return Some(object.kind.singular().to_owned());
        }
        if self.kind == ObjectKind::View && object.kind == ObjectKind::MaterializedView {
            return Some("kept".to_owned());
        }
        if let Some(extension) = &object.extension
            && place != Place::Brought
        {
            return Some(extension.to_string());
        }
        object
            .rows
            .map(units::compact)
            .or_else(|| object.detail.as_deref().map(str::to_owned))
    }
}

/// A row's name in the code face, after the schema it lives in when that
/// isn't the one shown.
fn named(prefix: Option<String>, name: &str, palette: &Palette) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .mono()
        .children(prefix.map(|p| div().flex_none().text_color(rgb(palette.muted)).child(p)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(SharedString::from(name.to_owned())),
        )
}

/// What a row says at its right, quietly.
fn aside(text: String, palette: &Palette) -> gpui::Div {
    div()
        .flex_none()
        .max_w(px(110.))
        .truncate()
        .caption()
        .tabular()
        .text_color(rgb(palette.muted))
        .child(text)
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
                ObjectKind::Index => "Opening it shows what it is on and how much it is read.",
                ObjectKind::Trigger | ObjectKind::Event => {
                    "Opening it shows when it runs and what it does."
                }
                ObjectKind::Type => "Opening it shows what it holds and what uses it.",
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
        .pb(px(HAIR))
        .caption()
        .semibold()
        .text_color(rgb(palette.muted))
        .child(text.to_owned())
        .into_any_element()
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

/// A menu hanging under what was pressed.
fn under(items: Vec<AnyElement>, left: f32, palette: &Palette) -> impl IntoElement {
    div().absolute().top_full().left(px(left)).child(
        deferred(
            anchored().child(
                menu_panel(palette)
                    .id("explorer-menu")
                    .occlude()
                    .w(px(LIST - 2. * S2))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .children(items),
            ),
        )
        .with_priority(1),
    )
}

/// The statement a new query about an object starts with.
pub(super) fn first_rows(dialect: Dialect, schema: &str, name: &str) -> String {
    let name = qualified(dialect, schema, name);
    format!("SELECT *\nFROM {name}\nLIMIT 100")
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
        .flex_none()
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

impl Explorer {
    /// The filter, and reading the catalog again beside it.
    fn head(&self, cx: &Context<Self>) -> impl IntoElement {
        let reading = self.reading.is_some();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S1))
            .px(px(S2))
            .pt(px(S3))
            // An entity handle is a cheap reference.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.filter.clone()),
            )
            .child(
                Refresh::new("refresh-explorer", "Read the catalog again")
                    .busy(reading)
                    .on_click(cx.listener(|explorer, _, _, cx| {
                        if explorer.reading.is_none() {
                            cx.emit(ExplorerEvent::Refresh);
                        }
                    })),
            )
    }

    /// Tables, Views, and the rest under More.
    fn kinds_switch(
        &self,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let tabbed = TABBED.iter().filter(|kind| self.kinds.contains(kind));
        let others = self
            .kinds
            .iter()
            .chain(&self.database_kinds)
            .any(|kind| !TABBED.contains(kind));
        let choices = tabbed
            .map(|kind| (Pick::Kind(*kind), kind.plural(), None))
            .chain(others.then_some((Pick::More, "More", None)));
        // A kind chosen under More lights More; the caption over the list
        // names it.
        let picked = if TABBED.contains(&self.kind) {
            Pick::Kind(self.kind)
        } else {
            Pick::More
        };
        div()
            .relative()
            .flex_none()
            .flex()
            .px(px(S2))
            .pt(px(S2))
            .pb(px(S1))
            .child(segmented_with(
                S2,
                palette,
                "explorer-kinds",
                choices,
                picked,
                cx,
                |explorer: &mut Self, pick, _, cx| match pick {
                    Pick::Kind(kind) => explorer.pick_kind(kind, cx),
                    Pick::More => explorer.toggle_menu(Menu::Kinds, cx),
                },
            ))
            .when(self.menu == Some(Menu::Kinds), |d| {
                d.child(under(self.kinds_menu(palette, cx), S2, palette))
                    .child(backdrop(window, cx, Self::close_menu))
            })
    }

    /// The database and the schema being looked at, each pressed for the
    /// others.
    fn scope(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let schema = self.schema.and_then(|s| self.listing.schema_at(s));
        let schemas = u64::try_from(self.listing.schemas().len()).unwrap_or(u64::MAX);
        let tables = u64::try_from(self.count(ObjectKind::Table)).unwrap_or(u64::MAX);
        let place = |id: &'static str, menu: Menu, which: Icon, name: String, detail: String| {
            let open = self.menu == Some(menu);
            let pressed = list_row(palette)
                .id(id)
                .debug_selector(move || id.to_owned())
                .cursor_pointer()
                .when(open, |d| d.bg(rgb(palette.hover_side)))
                .hover(|s| s.bg(rgb(palette.hover_side)))
                .child(icon(which, MARK, palette.muted))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(aside(detail, palette))
                .child(icon(Icon::ChevronDown, 10., palette.muted))
                .on_click(cx.listener(move |explorer, _, _, cx| explorer.toggle_menu(menu, cx)));
            div().relative().child(pressed).when(open, |d| {
                let items = match menu {
                    Menu::Database => self.database_menu(palette, cx),
                    _ => self.schema_menu(palette, cx),
                };
                d.child(under(items, 0., palette))
                    .child(backdrop(window, cx, Self::close_menu))
            })
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px(px(S2))
            .child(place(
                "scope-database",
                Menu::Database,
                Icon::Database,
                self.database.to_string(),
                if self.has_schemas {
                    units::count(schemas, "schema", "schemas")
                } else {
                    units::count(tables, "table", "tables")
                },
            ))
            .when(self.has_schemas, |d| {
                d.child(place(
                    "scope-schema",
                    Menu::Schema,
                    Icon::Folder,
                    schema.map_or_else(|| "No schema".to_owned(), |s| s.name.to_string()),
                    units::count(tables, "table", "tables"),
                ))
            })
    }

    /// More's menu: the schema's other kinds, then the database's own,
    /// each with how many there are. Kinds with none aren't listed.
    fn kinds_menu(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let there: Vec<ObjectKind> = self
            .kinds
            .iter()
            .chain(&self.database_kinds)
            .copied()
            .filter(|kind| !TABBED.contains(kind))
            .filter(|kind| *kind == self.kind || ALWAYS.contains(kind) || self.count(*kind) > 0)
            .collect();
        if there.is_empty() {
            return vec![menu_caption("Nothing else here", palette)];
        }
        there
            .into_iter()
            .enumerate()
            .map(|(i, kind)| {
                let (which, _) = kind_mark(kind, palette);
                let words = match kind {
                    ObjectKind::MaterializedView => "Kept views",
                    kind => kind.plural(),
                };
                list_row(palette)
                    .id(("kind", i))
                    .debug_selector(|| format!("kind-{}", kind.key()))
                    .cursor_pointer()
                    .when(kind == self.kind, |d| d.bg(rgb(palette.selection)))
                    .hover(|s| s.bg(rgb(palette.hover)))
                    .child(icon(which, MARK, palette.muted))
                    .child(div().flex_1().min_w_0().truncate().body().child(words))
                    .child(aside(
                        match self.count(kind) {
                            0 => "none".to_owned(),
                            count => grouped(count),
                        },
                        palette,
                    ))
                    .on_click(cx.listener(move |explorer, _, _, cx| explorer.pick_kind(kind, cx)))
                    .into_any_element()
            })
            .collect()
    }

    /// This database, then the others on the same server.
    fn database_menu(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let item = |id, text, detail, current| menu_item(id, text, detail, current, palette);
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
        let known = item(
            ("database-known", 0),
            self.database.to_string(),
            "overview".to_owned(),
            false,
        )
        .debug_selector(|| "database-page".to_owned())
        .on_click(cx.listener(|explorer, _, _, cx| {
            explorer.menu = None;
            cx.emit(ExplorerEvent::Known);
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
        [known, switch].into_iter().chain(others).collect()
    }

    /// What can be done with an object, where it was pressed.
    fn object_menu(
        &self,
        line: usize,
        at: Point<Pixels>,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (_, object) = self.object_at(line)?;
        let schema = self.listing.schema_at(object.schema)?;
        let pinned = self.pins.iter().any(|pin| {
            pin.kind == object.kind && *pin.name == *object.name && *pin.schema == *schema.name
        });
        let item = |id: &'static str, label: &'static str, keys| {
            menu_row(id, label, keys, true, palette).debug_selector(move || id.to_owned())
        };
        let panel = menu_panel(palette)
            .occlude()
            .child(item("object-open", "Open", Some("↵")).on_click(cx.listener(
                move |explorer, _, _, cx| {
                    explorer.close_menu(cx);
                    explorer.open(line, true, false, cx);
                },
            )))
            .child(
                item("object-peek", "Peek at its columns", Some("Space")).on_click(cx.listener(
                    move |explorer, _, _, cx| {
                        explorer.close_menu(cx);
                        explorer.peek = true;
                        explorer.read_peek(cx);
                    },
                )),
            )
            .when(object.kind.has_rows(), |d| {
                d.child(item("object-query", "Query it", None).on_click(cx.listener(
                    move |explorer, _, _, cx| {
                        explorer.close_menu(cx);
                        if let Some((_, object)) = explorer.object_at(line)
                            && let Some(schema) = explorer.listing.schema_at(object.schema)
                        {
                            let sql = first_rows(explorer.dialect, &schema.name, &object.name);
                            cx.emit(ExplorerEvent::Query(sql.into()));
                        }
                    },
                )))
            })
            .child(menu_rule(palette))
            .child(item("object-copy", "Copy name", None).on_click(cx.listener(
                move |explorer, _, _, cx| {
                    explorer.close_menu(cx);
                    if let Some(name) = explorer.sql_name(line) {
                        cx.write_to_clipboard(ClipboardItem::new_string(name));
                    }
                },
            )))
            .child(
                item(
                    "object-pin",
                    if pinned { "Unpin" } else { "Pin to the top" },
                    None,
                )
                .on_click(cx.listener(move |explorer, _, _, cx| {
                    explorer.close_menu(cx);
                    explorer.toggle_pin(line, cx);
                })),
            );
        Some(deferred(anchored().position(at).snap_to_window().child(panel)).with_priority(1))
    }

    /// The schema whose objects are listed.
    pub(super) fn schema_shown(&self) -> Option<&str> {
        let index = usize::try_from(self.schema?).ok()?;
        Some(&self.listing.schemas().get(index)?.name)
    }

    /// The schema menu: what is known about the schema shown, then the
    /// schemas to switch to.
    fn schema_menu(&self, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let item = |id, text, detail, current| menu_item(id, text, detail, current, palette);
        let known = self.schema_shown().map(|schema| {
            let schema = schema.to_owned(); // the press's own
            item(
                ("schema-known", 0),
                format!("About {schema}"),
                "what it holds".to_owned(),
                false,
            )
            .debug_selector(|| "schema-known".to_owned())
            .on_click(cx.listener(move |explorer, _, _, cx| {
                explorer.menu = None;
                // The event's own copy.
                cx.emit(ExplorerEvent::About(schema.as_str().into()));
                cx.notify();
            }))
            .into_any_element()
        });
        let diagram = self.schema_shown().map(|schema| {
            let schema: Box<str> = schema.into(); // the press's own
            item(
                ("schema-diagram", 0),
                "Diagram".to_owned(),
                "its tables and keys".to_owned(),
                false,
            )
            .debug_selector(|| "schema-diagram".to_owned())
            .on_click(cx.listener(move |explorer, _, _, cx| {
                explorer.menu = None;
                // The event's own copy.
                cx.emit(ExplorerEvent::Diagram(schema.clone()));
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
            .chain(diagram)
            .chain(std::iter::once(menu_caption("Switch schema", palette)))
            .chain(schemas)
            .collect()
    }

    /// The selected object's catalog facts over the list's foot: columns
    /// and types, size, comment. No rows are read.
    fn peek_card(&self, palette: &Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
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
        let (which, _) = kind_mark(object.kind, palette);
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
                        .gap(px(TIGHT))
                        .child(icon(which, MARK, palette.muted))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .mono()
                                .semibold()
                                .child(self.dialect.called(&schema.name, &object.name)),
                        )
                        .child(div().flex_1())
                        .child(
                            // Opened from the menu, it is closed by hand too.
                            icon_button("peek-close", Icon::Close, palette.muted, palette)
                                .debug_selector(|| "peek-close".to_owned())
                                .on_click(cx.listener(|explorer, _, _, cx| {
                                    explorer.peek = false;
                                    cx.notify();
                                })),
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
            State::Reading => (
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
impl Render for Explorer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let count = self.lines.len();
        // Right under a short list, and under where a long one scrolls.
        let mut lately = self.lately(palette, cx);
        let list: AnyElement = if count > VIRTUAL_FROM {
            uniform_list(
                "explorer-lines",
                count,
                cx.processor(|explorer, range, _, cx| explorer.draw_lines(range, cx)),
            )
            .flex_1()
            .px(px(S2))
            .into_any_element()
        } else {
            div()
                .id("explorer-lines")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(S2))
                .children(self.draw_lines(0..count, cx))
                .children(lately.take())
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
            .child(self.head(cx))
            .when(matches!(self.state, State::Ready), |d| {
                d.child(self.kinds_switch(window, palette, cx))
                    .child(self.scope(window, palette, cx))
            })
            .children(self.waiting(palette))
            .child(list)
            .children(lately.map(|lately| lately.px(px(S2))))
            .child(
                div()
                    .flex_none()
                    .h(px(34.))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(if self.reading.is_some() {
                        SharedString::new_static("Reading…")
                    } else {
                        self.read_at.clone()
                    })
                    .child(div().flex_1())
                    .children(self.changed.read(cx).unseen_words().map(|words| {
                        div()
                            .id("whats-changed")
                            .debug_selector(|| "whats-changed".to_owned())
                            .cursor_pointer()
                            .medium()
                            .text_color(rgb(palette.accent))
                            .hover(|s| s.text_color(rgb(palette.chip_text)))
                            .child(words)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ExplorerEvent::Changed);
                            }))
                    })),
            )
            .children(self.peek.then(|| self.peek_card(palette, cx)).flatten())
            .when_some(self.menu, |d, menu| match menu {
                Menu::Object { line, at } => d
                    .child(backdrop(window, cx, Self::close_menu))
                    .children(self.object_menu(line, at, palette, cx)),
                _ => d,
            })
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::{Care, DatabaseObject, Listing, Object, ObjectKind, Schema};
    use sequelizer_store::Pin;

    use super::{Line, Place, Sought, care_sql, database_lines, default_schema, lines, qualified};

    fn listing() -> Listing {
        let schema = |name: &str, can_create| Schema {
            name: name.into(),
            owner: "app".into(),
            can_create,
            busiest: None,
        };
        let object = |schema, name: &str, kind| Object {
            schema,
            name: name.into(),
            kind,
            detail: None,
            rows: Some(10),
            bytes: None,
            care: None,
            extension: None,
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

    fn sought(schema: u32, kind: ObjectKind, query: &str) -> Sought<'_> {
        Sought {
            schema,
            database: None,
            kind,
            query,
        }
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
    fn a_table_that_wants_care_opens_the_statement_for_it() {
        assert_eq!(
            care_sql(Care::Bloat { dead_percent: 31 }, "sales", "orders"),
            "VACUUM (ANALYZE) sales.orders;"
        );
        assert_eq!(
            care_sql(Care::Wraparound, "public", "Order Lines"),
            "VACUUM (FREEZE, ANALYZE) public.\"Order Lines\";"
        );
    }

    #[test]
    fn pins_come_first_then_every_object_of_the_kind() {
        let listing = listing();
        let pins = [Pin {
            schema: "billing".into(),
            name: "invoices".into(),
            kind: ObjectKind::Table,
        }];
        let built = lines(&listing, &pins, sought(1, ObjectKind::Table, ""), None);
        assert_eq!(captions(&built), ["Pinned", "2 tables in public"]);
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
    fn kept_views_are_listed_after_the_views_they_are() {
        let object = |schema, name: &str, kind| Object {
            schema,
            name: name.into(),
            kind,
            detail: None,
            rows: None,
            bytes: None,
            care: None,
            extension: None,
        };
        let schema = |name: &str| Schema {
            name: name.into(),
            owner: "app".into(),
            can_create: true,
            busiest: None,
        };
        let listing = Listing::new(
            vec![schema("sales"), schema("stock")],
            vec![
                object(0, "daily_orders", ObjectKind::View),
                object(0, "a_month_of_orders", ObjectKind::MaterializedView),
                object(1, "orders_kept", ObjectKind::MaterializedView),
            ],
        );
        let shown = |query: &str| -> Vec<(String, Place)> {
            lines(&listing, &[], sought(0, ObjectKind::View, query), None)
                .iter()
                .filter_map(|line| match line {
                    Line::Object { at, place } => {
                        Some((listing.objects()[*at].name.to_string(), *place))
                    }
                    _ => None,
                })
                .collect()
        };
        let here = |name: &str| (name.to_owned(), Place::Here);
        assert_eq!(shown(""), [here("daily_orders"), here("a_month_of_orders")]);
        // Found while filtering too; another schema's stays elsewhere.
        assert_eq!(
            shown("orders"),
            [
                here("daily_orders"),
                here("a_month_of_orders"),
                ("orders_kept".to_owned(), Place::Elsewhere)
            ]
        );
        let all = lines(&listing, &[], sought(0, ObjectKind::View, ""), None);
        assert_eq!(captions(&all), ["2 views in sales"]);
    }

    #[test]
    fn what_extensions_brought_is_said_and_listed_apart() {
        let base = listing();
        let function = |name: &str, extension: Option<&str>| Object {
            schema: 1,
            name: name.into(),
            kind: ObjectKind::Function,
            detail: None,
            rows: None,
            bytes: None,
            care: None,
            extension: extension.map(Into::into),
        };
        let with = |own: &[&str]| {
            let brought = [("a_reset()", "stats"), ("near()", "maps")];
            let brought = brought.map(|(name, from)| function(name, Some(from)));
            let own = own.iter().map(|name| function(name, None));
            Listing::new(base.schemas().to_vec(), own.chain(brought).collect())
        };
        let shown = |listing: &Listing, open| {
            let built = lines(listing, &[], sought(1, ObjectKind::Function, ""), open);
            let words = built.iter().map(|line| match line {
                Line::Caption(text) | Line::Note(text) => text.to_string(),
                Line::Brought { said, open } => format!("{said} {open}"),
                Line::Object { at, .. } => listing.objects()[*at].name.to_string(),
                _ => String::new(),
            });
            words.collect::<Vec<_>>()
        };
        // Nothing else here: they are listed, by extension.
        let none = with(&[]);
        let listed = [
            "2 from 2 extensions true",
            "maps",
            "near()",
            "stats",
            "a_reset()",
        ];
        let said = shown(&none, None);
        assert_eq!(said.first().unwrap(), "public has no functions of its own");
        assert_eq!(said.get(1..).unwrap(), listed);
        // Under the person's own, one line until it is pressed.
        let some = with(&["total()"]);
        assert_eq!(
            shown(&some, None),
            [
                "1 function in public",
                "total()",
                "2 from 2 extensions false"
            ]
        );
        assert_eq!(shown(&some, Some(true)).get(2..).unwrap(), listed);
    }

    #[test]
    fn an_empty_schema_says_who_owns_it_and_whether_you_can_create() {
        let built = lines(&listing(), &[], sought(2, ObjectKind::Table, ""), None);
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
        let built = lines(&listing(), &[], sought(1, ObjectKind::Table, "ord"), None);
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
        let built = lines(
            &listing(),
            &[],
            sought(1, ObjectKind::Table, "invoice_lines"),
            None,
        );
        assert_eq!(
            captions(&built),
            ["No table in public matches “invoice_lines”"]
        );
        assert!(matches!(built.last(), Some(Line::Closest(0))));
    }

    #[test]
    fn it_starts_where_the_tables_are() {
        // `public` is there, but everything is in `sales`.
        let schema = |name: &str| Schema {
            name: name.into(),
            owner: "app".into(),
            can_create: true,
            busiest: None,
        };
        let table = |schema, name: &str| Object {
            schema,
            name: name.into(),
            kind: ObjectKind::Table,
            detail: None,
            rows: None,
            bytes: None,
            care: None,
            extension: None,
        };
        let schemas = || vec![schema("public"), schema("sales"), schema("stock")];
        let objects = vec![
            table(1, "customers"),
            table(1, "orders"),
            table(2, "levels"),
        ];
        assert_eq!(
            default_schema(&Listing::new(schemas(), objects), "public"),
            Some(1)
        );
        assert_eq!(
            default_schema(&Listing::new(schemas(), vec![]), "public"),
            Some(0)
        );
        assert_eq!(
            default_schema(&listing(), "public"),
            Some(1),
            "public has tables"
        );

        // The busiest, however many tables another has or `public` holds.
        let read = |name: &str, busiest| Schema {
            busiest,
            ..schema(name)
        };
        let objects = || {
            vec![
                table(0, "notes"),
                table(1, "old_1"),
                table(1, "old_2"),
                table(2, "orders"),
            ]
        };
        let start = |public, archive, sales| {
            let schemas = vec![
                read("public", public),
                read("archive", archive),
                read("sales", sales),
            ];
            default_schema(&Listing::new(schemas, objects()), "public")
        };
        assert_eq!(start(Some(2), Some(1), Some(90)), Some(2));
        assert_eq!(start(Some(0), Some(0), Some(0)), Some(0), "nothing read");
        assert_eq!(
            start(None, None, Some(0)),
            Some(2),
            "the only one it may open"
        );
        assert_eq!(default_schema(&Listing::default(), "public"), None);
    }

    #[test]
    fn names_are_quoted_only_when_they_must_be() {
        assert_eq!(
            qualified(sequelizer_engine::Dialect::MySql, "main", "order items"),
            "`order items`"
        );
        assert_eq!(
            qualified(sequelizer_engine::Dialect::Postgres, "public", "orders"),
            "public.orders"
        );
        assert_eq!(
            qualified(sequelizer_engine::Dialect::Postgres, "Sales", "order items"),
            "\"Sales\".\"order items\""
        );
        assert_eq!(
            qualified(
                sequelizer_engine::Dialect::Postgres,
                "public",
                "order_total(bigint)"
            ),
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

    /// Forty rows in a menu of 200 px, first the menu's own, then shared ones.
    struct LongMenu;

    impl gpui::Render for LongMenu {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
            let palette = crate::theme::palette(cx);
            let own = (0..20).map(|i| {
                super::menu_item(("own", i), "shop".into(), String::new(), false, palette)
                    .debug_selector(move || format!("own-{i}"))
            });
            let shared = (0..20_usize).map(|i| {
                crate::ui::menu_row(("shared", i), "shop", None, true, palette)
                    .debug_selector(move || format!("shared-{i}"))
            });
            crate::ui::menu_panel(palette)
                .max_h(gpui::px(200.))
                .children(own)
                .children(shared)
        }
    }

    #[gpui::test]
    fn a_long_menus_rows_keep_their_height(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| LongMenu);
        cx.run_until_parked();
        let height =
            |cx: &mut gpui::VisualTestContext, row| cx.debug_bounds(row).unwrap().size.height;
        assert_eq!(height(cx, "own-0"), gpui::px(26.));
        assert_eq!(height(cx, "shared-0"), gpui::px(24.));
    }
}
