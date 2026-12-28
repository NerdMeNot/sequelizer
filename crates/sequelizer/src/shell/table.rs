//! A table's tab: its name and size over sub-tabs for its rows, structure,
//! indexes, relations, triggers, policies, grants and DDL, as the
//! `TableView` boards draw them.
//!
//! Everything but Data comes from one read of the catalog
//! ([`Connection::table`], one round trip), made when the tab opens and
//! again on Refresh; switching sub-tabs reads nothing. Data is the tab's
//! own results grid, under a bar of filters. The view holds no connection:
//! the shell asks it to read, so a window that switches database never
//! keeps the old one open (the filter bar's, for its plans, is let go).

mod add_row;
mod export;
pub(super) use export::{downloads, shown};
mod parts;
mod relations;
mod review;
mod structure;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, AnyView, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, ScrollHandle, SharedString, Styled, Subscription, Task,
    Window, anchored, deferred, div, point, prelude::*, px, rgb,
};
use sequelizer_engine::{
    Capabilities, DdlOptions, IndexKind, Partitions, Reference, Script, TableDetails,
};

use super::explorer::first_rows;
use super::flat::card;
use super::import::{self, Brought, Existing, Import, ImportEvent, ImportInto};
use super::lake::{Changes, LakeEvent, TableFiles};
use super::meaning::Meaning;
use super::meaning::table::{TableMeaning, TableMeaningEvent};
use super::object::object_head;
use super::opens::{self, OpensOn};
use super::peek::holds_at;
use super::profile::{self, Profiled};
use super::uses::{Sort, Uses};
use crate::assets::Icon;
use crate::db::{Connection, Order, TableRead};
use crate::editor::{Source, SqlEditor};
use crate::grid::{Narrowing, ResultEvent, ResultGrid};
use crate::motion::{Held, Refresh, draw_again, soon};
use crate::shell::filters::{FilterBar, FilterEvent};
use crate::shell::run_bar::save_button;
use crate::theme::size::{
    FLAT_ROW, ICON_SMALL, PAGE, PAGE_TABS, S1, S2, S3, S4, S6, TIGHT, TOOLBAR,
};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, backdrop, icon, icon_button, menu_panel, menu_row, menu_rule, tip};
use crate::units;
use sequelizer_engine::filter::{Filter, Test};
use sequelizer_engine::json::Step;
use sequelizer_engine::question::{Built, Col, Holds, Only};
use sequelizer_engine::rows::Member;
use sequelizer_store::KeptAs;

/// The table tab's sub-tabs, in the order they show; the last four are
/// under More.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sub {
    Meaning,
    Data,
    Profile,
    Structure,
    Indexes,
    /// What the table is split into.
    Partitions,
    Relations,
    /// A lake's: every change to the table, and the files it is in.
    History,
    Files,
    Triggers,
    Policies,
    Grants,
    Ddl,
}

impl Sub {
    const ALL: [Self; 13] = [
        Self::Structure,
        Self::Data,
        Self::Relations,
        Self::Meaning,
        Self::Indexes,
        Self::Partitions,
        Self::History,
        Self::Files,
        Self::Ddl,
        Self::Profile,
        Self::Grants,
        Self::Triggers,
        Self::Policies,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Meaning => "Meaning",
            Self::Data => "Data",
            Self::Profile => "Profile",
            Self::Structure => "Structure",
            Self::Indexes => "Indexes",
            Self::Partitions => "Partitions",
            Self::Relations => "Relations",
            Self::History => "History",
            Self::Files => "Files",
            Self::Triggers => "Triggers",
            Self::Policies => "Policies",
            Self::Grants => "Grants",
            Self::Ddl => "DDL",
        }
    }

    /// `SEQUELIZER_DEV_SUBTAB`'s words for each.
    fn named(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|sub| sub.label().eq_ignore_ascii_case(word))
    }

    /// Whether it is under More, beside the tabs everyone looks at.
    const fn more(self) -> bool {
        matches!(
            self,
            Self::Profile | Self::Grants | Self::Triggers | Self::Policies
        )
    }

    /// Whether this engine has such a thing at all.
    const fn known_to(self, can: &Capabilities) -> bool {
        match self {
            Self::Relations => can.keys,
            Self::Indexes => can.indexes,
            Self::Grants => can.roles,
            Self::History | Self::Files => can.snapshots,
            _ => true,
        }
    }

    /// Whether there is anything to show: triggers, policies and
    /// partitions only where there are some.
    fn applies(self, details: &TableDetails) -> bool {
        match self {
            Self::Triggers => !details.triggers.is_empty(),
            Self::Partitions => details.partitions.is_some(),
            Self::Policies => !details.policies.is_empty() || details.row_security,
            _ => true,
        }
    }
}

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TableEvent {
    /// Open the SQL that writes what is known as the table's comments.
    Comments(
        sequelizer_context::Name,
        sequelizer_context::meaning::Comments,
    ),
    /// Read the table again.
    Refresh,
    /// Read the table's statistics for its Profile.
    ReadProfile,
    /// It is gone: show what the database has now.
    Gone,
    /// Open this text in a new query tab.
    OpenSql(String),
    /// Its History asks for something.
    Lake(LakeEvent),
    /// Keep Data, as filtered, as a question.
    Keep,
    /// Show the question it was kept as.
    Question(i64),
    /// Show something that reads this table.
    Kept(KeptAs),
    /// Open another table's tab.
    Open { schema: Box<str>, name: Box<str> },
    /// Show it in its schema's diagram.
    Diagram { schema: Box<str>, name: Box<str> },
    /// A new conversation with this table added to its question, begun
    /// with one of its columns where that was asked about.
    Ask(Option<Box<str>>),
    /// A new conversation with this table added, and this question in its
    /// box, unsent.
    AskThis(String),
    /// The table has no key to page by: show Data through the tab's own
    /// statement and the server cursor instead.
    NoKey,
    /// The filters changed: read Data again through them.
    Filtered,
    /// What is typed in the filters is to be read by the assistant.
    Narrow,
    /// The reviewed edits are to be committed: run them on the
    /// connection.
    Commit,
    /// A file to export to was chosen: read the rows into it.
    Export,
    /// An import is to be checked or run on the connection.
    Import(Entity<Import>),
    /// An import made this table.
    Imported { schema: Box<str>, name: Box<str> },
    /// Every change to what is known, on the database's page.
    History,
    /// Something the audit log keeps: what was done, and how it went.
    Audit { what: String, outcome: String },
}

/// The read of the table's details.
enum Read {
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Box<TableRead>),
    /// Not there: dropped or renamed since the list was read.
    Missing,
    Failed(Box<str>),
}

/// The DDL sub-tab: the script once built, and the editor showing it.
struct Ddl {
    /// Built when the sub-tab first shows, and again once the table is
    /// read again.
    script: Option<Script>,
    editor: Entity<SqlEditor>,
}

pub(super) struct TableView {
    focus: FocusHandle,
    schema: SharedString,
    name: SharedString,
    read: Read,
    shown: Sub,
    /// Values inside its JSON columns that Data shows as columns too.
    members: Vec<Member>,
    /// The order asked for Data's rows; the table's own when `None`.
    order: Option<Order>,
    /// Meaning: what is known about the table, once the window has it.
    meaning: Option<(Entity<TableMeaning>, Subscription)>,
    profile: Profiled,
    /// What this engine has: its tabs follow it.
    can: Capabilities,
    /// On a lake, the table's changes and its files, made as they are
    /// first looked at.
    history: Option<(Entity<Changes>, Subscription)>,
    files: Option<Entity<TableFiles>>,
    /// The lake's connection, once the table was read on it.
    lake_of: Option<Connection>,
    /// The tab's results grid: Data.
    grid: Entity<ResultGrid>,
    ddl: Ddl,
    /// Data is read through the cursor: the table has no key.
    keyless: bool,
    /// The neighbour the pointer rests on, on Relations.
    over: Option<relations::Over>,
    /// Data's filters, over the grid.
    filters: Entity<FilterBar>,
    /// The question Data was kept as, until its filters change.
    question: Option<i64>,
    _filter_events: Subscription,
    /// The login, for saying what it may read.
    login: SharedString,
    /// The person chose to see only the columns the login may read.
    see_readable: bool,
    /// Data came back with no rows, and what may explain it.
    nothing: Option<Nothing>,
    _grid_events: Subscription,
    /// The pending edits being reviewed before they are committed.
    review: Option<review::Review>,
    /// On production, the connection's name: typed to commit edits.
    confirm: Option<SharedString>,
    /// The Export dialog, while open.
    export: Option<export::ExportDialog>,
    /// The "+ Row" form, while open.
    add_row: Option<add_row::AddRow>,
    /// The Import dialog, while open.
    import: Option<(Entity<Import>, Subscription)>,
    /// When Data's rows were last asked for: "Read at 18:54".
    read_at: SharedString,
    /// The menu that is open.
    menu: Option<Menu>,
    /// `SEQUELIZER_DEV_DATA_OPEN`: what to open once Data's rows come.
    dev_open: Option<String>,
    /// The connection Data reads its rows on when it is first shown: a
    /// table opens on Structure, and no row is read until Data is asked
    /// for.
    waiting: Option<Connection>,
    /// Being read again, under what is shown.
    again: Option<Task<()>>,
    /// The tab drawn: the one before while the one pressed has nothing yet.
    drawn: Held<Sub>,
    /// Profile's statistics being read again, the same way.
    profiling: Option<Task<()>>,
    /// The column the person was sent to see: its line in Structure is
    /// tinted, and scrolled to once the columns are read.
    at: Option<Box<str>>,
    scroll: ScrollHandle,
    /// What is kept for the window's database, for those reading this table.
    uses: Entity<Uses>,
    _uses: Subscription,
}

/// The menus: the tabs' More, and those of Data's bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    More,
    /// What reads this table, of one sort.
    Uses(Sort),
    Rows,
}

/// Data came back empty.
struct Nothing {
    /// A filter whose value the column's statistics don't list.
    unlisted: Option<Unlisted>,
    _reading: Option<Task<()>>,
}

/// `column = value` where the statistics list the column's values and
/// `value` isn't among them.
#[derive(Debug, Clone, PartialEq)]
struct Unlisted {
    /// Which filter, among the bar's.
    at: usize,
    filter: Filter,
    value: Box<str>,
    /// How many values the statistics list, and their rows' share.
    listed: usize,
    covered: f32,
    /// The listed value most like it.
    closest: Option<Box<str>>,
}

impl EventEmitter<TableEvent> for TableView {}

impl Focusable for TableView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Who the view is for and where it shows.
pub(super) struct Opened<'a> {
    pub(super) schema: &'a str,
    pub(super) name: &'a str,
    pub(super) grid: Entity<ResultGrid>,
    pub(super) source: Source,
    /// On production, the connection's name, typed to commit edits.
    pub(super) confirm: Option<SharedString>,
    /// What is kept for the window's database.
    pub(super) uses: Entity<Uses>,
    pub(super) can: Capabilities,
    /// The saved connection it is read on, if it is one.
    pub(super) saved: Option<i64>,
}

impl TableView {
    /// The table's schema and name.
    pub(super) fn names(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }
}

impl TableView {
    /// What is typed to commit edits, where the environment asks for it.
    pub(super) fn set_confirm(&mut self, confirm: Option<SharedString>) {
        self.confirm = confirm;
    }

    /// Whether committing edits asks for something typed.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn asks_to_confirm(&self) -> bool {
        self.confirm.is_some()
    }

    /// Shows what `meaning` knows of the table on its Meaning tab.
    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        let has = self.meaning.as_ref();
        if has.is_some_and(|(view, _)| view.read(cx).draws(&meaning)) {
            return;
        }
        let name = sequelizer_context::Name::new(&self.schema, &self.name);
        let view = cx.new(|cx| TableMeaning::new(meaning, name, cx));
        let events = cx.subscribe(&view, |_, _, event, cx| match event {
            // The events' own copies.
            TableMeaningEvent::Ask(column) => cx.emit(TableEvent::Ask(Some(column.clone()))),
            TableMeaningEvent::History => cx.emit(TableEvent::History),
            // The events' own copies.
            TableMeaningEvent::Comments(name, comments) => {
                cx.emit(TableEvent::Comments(name.clone(), comments.clone()));
            }
        });
        self.meaning = Some((view, events));
        cx.notify();
    }

    /// The table, by its schema and name.
    pub(super) fn qualified(&self) -> sequelizer_context::Name {
        sequelizer_context::Name::new(&self.schema, &self.name)
    }

    /// Shows the Meaning tab, changing what `column` means.
    pub(super) fn edit_meaning(&mut self, column: &str, cx: &mut Context<Self>) {
        if let Some((meaning, _)) = &self.meaning {
            meaning.update(cx, |meaning, cx| meaning.edit(column, cx));
        }
        self.show_meaning(cx);
    }

    /// Shows the Meaning tab.
    pub(super) fn show_meaning(&mut self, cx: &mut Context<Self>) {
        self.shown = Sub::Meaning;
        cx.notify();
    }

    /// Shows Structure at `column`.
    pub(super) fn point_at(&mut self, column: &str, cx: &mut Context<Self>) {
        self.shown = Sub::Structure;
        self.at = Some(column.into());
        self.scroll_to_column();
        cx.notify();
    }

    /// Brings the column pointed at into view, a few lines above it kept.
    fn scroll_to_column(&self) {
        const ABOVE: usize = 4;
        let line = self.at.as_deref().and_then(|at| {
            let columns = &self.table()?.details().columns;
            columns.iter().position(|column| *column.name == *at)
        });
        if let Some(line) = line {
            let above = u16::try_from(line.saturating_sub(ABOVE)).unwrap_or(u16::MAX);
            // Past the end, the list stops at its end.
            self.scroll
                .set_offset(point(px(0.), px(-f32::from(above) * FLAT_ROW)));
        }
    }

    /// Shows the Meaning tab, asking what a column's value means.
    pub(super) fn ask_value(
        &mut self,
        said: (&str, &str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shown = Sub::Meaning;
        if let Some((meaning, _)) = &self.meaning {
            meaning.update(cx, |meaning, cx| meaning.ask_value(said, window, cx));
        }
        cx.notify();
    }

    /// Shows the Meaning tab, asking about `line`, which differs here.
    pub(super) fn ask_differs(&mut self, line: &str, cx: &mut Context<Self>) {
        self.shown = Sub::Meaning;
        if let Some((meaning, _)) = &self.meaning {
            meaning.update(cx, |meaning, cx| meaning.ask_differs(line, cx));
        }
        cx.notify();
    }

    pub(super) fn new(opened: Opened<'_>, window: &Window, cx: &mut Context<Self>) -> Self {
        let Opened {
            schema,
            name,
            grid,
            source,
            confirm,
            uses,
            can,
            saved,
        } = opened;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor
        });
        let filters = cx.new(|cx| FilterBar::new(saved, cx));
        let filter_events =
            cx.subscribe(&filters, |view, _, event: &FilterEvent, cx| match event {
                FilterEvent::Changed => {
                    // Other rows than the question it was kept as.
                    view.question = None;
                    cx.emit(TableEvent::Filtered);
                }
                FilterEvent::Ask => cx.emit(TableEvent::Narrow),
                FilterEvent::Converse => {
                    if let Some(words) = view.filters.update(cx, FilterBar::hand_over) {
                        cx.emit(TableEvent::AskThis(words));
                    }
                }
            });
        let grid_events = cx.subscribe_in(&grid, window, |view, _, event, window, cx| {
            view.heard(event, window, cx);
        });
        Self {
            focus: cx.focus_handle(),
            // The view's own copies, for its header and its reads.
            schema: SharedString::from(schema.to_owned()),
            name: SharedString::from(name.to_owned()),
            read: Read::Missing,
            shown: opens_on(cx),
            members: Vec::new(),
            order: None,
            meaning: None,
            profile: Profiled::NotRead,
            can,
            history: None,
            files: None,
            lake_of: None,
            grid,
            ddl: Ddl {
                script: None,
                editor,
            },
            keyless: false,
            over: None,
            read_at: SharedString::default(),
            filters,
            question: None,
            _filter_events: filter_events,
            login: SharedString::default(),
            // SEQUELIZER_DEV_SEE_READABLE=1 presses "Show the columns" for
            // screenshots. For development, never in normal use.
            see_readable: crate::switches::var_os("SEQUELIZER_DEV_SEE_READABLE").is_some(),
            nothing: None,
            _grid_events: grid_events,
            review: None,
            confirm,
            export: None,
            add_row: None,
            import: None,
            menu: None,
            // SEQUELIZER_DEV_DATA_OPEN=export|row|copy-as opens that for
            // screenshots. For development, never in normal use.
            dev_open: crate::switches::var("SEQUELIZER_DEV_DATA_OPEN").ok(),
            waiting: None,
            again: None,
            drawn: Held::default(),
            profiling: None,
            at: None,
            scroll: ScrollHandle::new(),
            _uses: cx.observe(&uses, |_, _, cx| cx.notify()),
            uses,
        }
    }

    /// What the rows say was done to them.
    fn heard(&mut self, event: &ResultEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            // A read by key that came back whole says exactly how many
            // rows the filters let through; none at all may need
            // explaining.
            ResultEvent::Finished {
                rows: Some(rows),
                paged: true,
                error: None,
                ..
            } => {
                let rows = *rows;
                self.filters.update(cx, |bar, cx| bar.counted(rows, cx));
                if rows == 0 {
                    self.found_nothing(cx);
                }
            }
            ResultEvent::CannotEdit {
                column,
                why,
                anchor,
            } => self.explain_refusal(*column, *why, *anchor, cx),
            ResultEvent::Review => self.open_review(window, cx),
            ResultEvent::Order(order) => {
                // The view's own copy: a refresh asks for it again.
                self.order.clone_from(order);
                cx.emit(TableEvent::Filtered);
            }
            ResultEvent::Kept => {
                self.order = self.grid.read(cx).order().cloned();
            }
            ResultEvent::Narrow(to) => self.narrow_to(to, window, cx),
            _ => {}
        }
    }

    /// Lets go of the filter bar's connection: the window is moving to
    /// another database, and the next load brings the new one.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
        self.lake_of = None;
        self.history = None;
        self.files = None;
        self.filters.update(cx, |bar, cx| {
            let columns = bar.columns().to_vec();
            bar.set_table(columns, 0, None, None, cx);
        });
    }

    /// Reads the table's details on `connection`, then Data from the top;
    /// what shows now stays until they come.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let reading = connection.table(&self.schema, &self.name);
        // The task's own handle: Data's pages are read on it afterwards.
        let connection = connection.clone();
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.again = None;
                view.read = match read {
                    Ok(Some(table)) => Read::Ready(Box::new(table)),
                    Ok(None) => Read::Missing,
                    Err(error) => Read::Failed(error.to_string().into()),
                };
                // Rows are read now only if Data shows; else when it does.
                if view.shown == Sub::Data {
                    view.waiting = None;
                    view.start_data(&connection, cx);
                } else {
                    view.waiting = Some(connection.clone());
                }
                view.scroll_to_column();
                view.ddl.script = None;
                if view.shown == Sub::Ddl {
                    view.build_ddl(cx);
                }
                // Statistics are read again only when Profile shows.
                if view.shown == Sub::Profile {
                    view.read_profile(&connection, cx);
                } else {
                    view.profile = Profiled::NotRead;
                }
                view.read_of_lake(&connection, cx);
                cx.notify();
            })
            .ok();
        });
        // What is shown stays until the new read comes: no flash.
        if matches!(self.read, Read::Ready(_)) {
            self.again = Some(task);
        } else {
            self.read = Read::Reading { _task: task };
        }
        cx.notify();
    }

    /// Data from the top: by the table's key, or through the cursor (the
    /// shell runs the tab's statement) when it has none. The filter bar
    /// learns the table's columns, and the connection for its plans.
    fn start_data(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        // The view's own copy of the login's name, for what it may read.
        self.login = connection.user().to_owned().into();
        let Some(table) = self.table() else {
            return;
        };
        let estimate = table.details().about.rows.unwrap_or(0);
        // The bar's own list of the columns it may filter by (those the
        // login may read), name and type: it outlives this read.
        let columns: Vec<(Box<str>, Box<str>)> = table
            .details()
            .columns
            .iter()
            .filter(|c| c.readable)
            .map(|c| (c.name.clone(), c.type_name.clone()))
            .collect();
        let hidden = table.hidden();
        let source = table.source();
        let editable = review::editable(table.details());
        // A handle on the connection's task, for the bar's plans.
        let handle = connection.clone();
        // The bar's unfiltered source, for its plans: the read below
        // takes its own with the filters in it.
        let unfiltered = source.clone().map(Arc::new);
        // Foreign keys' columns are drawn as links; the grid keeps its
        // own copies of their names.
        let links: Box<[Box<str>]> = table
            .details()
            .points_to
            .iter()
            .flat_map(|r| r.columns.iter().cloned())
            .collect();
        self.grid.update(cx, |grid, cx| grid.set_links(links, cx));
        self.filters.update(cx, |bar, cx| {
            bar.set_table(columns, estimate, Some(handle), unfiltered, cx);
        });
        if hidden > 0 && (!self.see_readable || source.is_none()) {
            // Data says what the login may read, and waits to be asked.
            self.keyless = false;
            cx.notify();
        } else if source.is_some() {
            self.keyless = false;
            self.grid
                .update(cx, |grid, cx| grid.set_editable(editable, cx));
            self.read_data(connection, cx);
        } else {
            self.keyless = true;
            cx.emit(TableEvent::NoKey);
        }
    }

    /// Data came back empty: when a filter asks for a value, look in the
    /// column's statistics for whether it is one the column holds.
    fn found_nothing(&mut self, cx: &mut Context<Self>) {
        let bar = self.filters.read(cx);
        let equals = bar
            .filters()
            .iter()
            .enumerate()
            .find_map(|(at, f)| match &f.test {
                Test::Equals(value) => Some((at, f, value)),
                _ => None,
            });
        let reading = equals.and_then(|(at, filter, value)| {
            let asked = bar.ask_common(&filter.column)?;
            // The task's own copies of the filter and its value.
            let (filter, value) = (filter.clone(), value.clone());
            Some(cx.spawn(async move |view, cx| {
                // Statistics that can't be read leave the message without them.
                let Ok(common) = asked.await else {
                    return;
                };
                view.update(cx, |view, cx| {
                    if let Some(nothing) = view.nothing.as_mut() {
                        nothing.unlisted = unlisted(at, filter, &value, &common);
                        cx.notify();
                    }
                })
                .ok();
            }))
        });
        self.nothing = Some(Nothing {
            unlisted: None,
            _reading: reading,
        });
        cx.notify();
    }

    /// Data from the top, through the filters as they are now.
    pub(super) fn read_data(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        self.nothing = None;
        let Some(table) = self.table() else {
            return;
        };
        let Some(source) = table.source() else {
            return;
        };
        // One whose column is gone since is left out.
        let columns = &table.details().columns;
        let is_here = |member: &Member| columns.iter().any(|c| *c.name == *member.column);
        // The read's own copy: the next one asks for the same.
        let order = self.order.as_ref().filter(|order| {
            let own = columns.iter().any(|c| *c.name == *order.column);
            own || self.members.iter().any(|m| m.name == order.column)
        });
        let order = order.cloned();
        let bar = self.filters.read(cx);
        let estimate = bar
            .estimate()
            .unwrap_or_else(|| table.details().about.rows.unwrap_or(0));
        let source = crate::db::TableSource {
            // The read's own copy of the filters: the bar keeps its own.
            filters: bar.filters().into(),
            members: self
                .members
                .iter()
                .filter(|m| is_here(m))
                .cloned()
                .collect(),
            order,
            ..source
        };
        // The same rows in another order: from the top, the same columns.
        let grid = self.grid.read(cx);
        let top = (grid.order() != source.order.as_ref())
            .then(|| grid.top())
            .flatten();
        self.read_at = jiff::Zoned::now()
            .strftime("Read at %H:%M")
            .to_string()
            .into();
        self.grid.update(cx, |grid, cx| {
            grid.browse(connection, source, estimate, cx);
            if top.is_some() {
                grid.go_back_to(top);
            }
        });
    }

    /// Filters Data by what a cell or a heading was asked for.
    fn narrow_to(&mut self, to: &Narrowing, window: &mut Window, cx: &mut Context<Self>) {
        let (column, test) = match to {
            Narrowing::By(column) => {
                let bar = self.filters.read(cx);
                let within = self.member(column).map(|(member, _)| &*member.column);
                let named = within.unwrap_or(column);
                let at = bar.columns().iter().position(|(name, _)| **name == *named);
                self.filters
                    .update(cx, |bar, cx| bar.open(None, at, window, cx));
                return;
            }
            // The filter's own copies of the value.
            Narrowing::To(column, Some(value)) => (column, Test::Equals(value.clone())),
            Narrowing::To(column, None) => (column, Test::IsNull),
            Narrowing::Without(column, Some(value)) => (column, Test::NotEquals(value.clone())),
            Narrowing::Without(column, None) => (column, Test::IsNotNull),
        };
        let columns = self.filters.read(cx).columns();
        let type_name = columns.iter().find(|(name, _)| name == column);
        let filter = Filter {
            type_name: type_name.map_or_else(Box::default, |(_, type_name)| type_name.clone()),
            column: column.clone(),
            test,
        };
        if !self.filters.read(cx).filters().contains(&filter) {
            self.add_filters(vec![filter], cx);
        }
    }

    /// Data as it is filtered now, for a question of the same rows.
    pub(super) fn to_keep(&self, cx: &gpui::App) -> Built {
        let filters = self.filters.read(cx).filters();
        // The question's own copies of the filters.
        let only = filters.iter().map(|filter| Only {
            col: Col {
                table: 0,
                name: filter.column.clone(),
                type_name: filter.type_name.clone(),
            },
            holds: Holds::Fixed(filter.test.clone()),
        });
        Built {
            show: Vec::new(),
            only: only.collect(),
            ..Built::from(&self.schema, &self.name)
        }
    }

    /// The question Data is kept as; none once that is gone.
    pub(super) fn set_question(&mut self, question: Option<i64>, cx: &mut Context<Self>) {
        self.question = question;
        cx.notify();
    }

    pub(super) const fn question(&self) -> Option<i64> {
        self.question
    }

    /// The table's foreign keys, once its details are read.
    pub(super) fn references(&self) -> Option<&[Reference]> {
        self.table().map(|t| t.details().points_to.as_slice())
    }

    /// The member its column called `name` is, with the type of the column
    /// it is in.
    pub(super) fn member(&self, name: &str) -> Option<(&Member, &str)> {
        let member = self.members.iter().find(|member| *member.name == *name)?;
        let columns = &self.table()?.details().columns;
        let within = columns.iter().find(|c| *c.name == *member.column)?;
        Some((member, &within.type_name))
    }

    /// Shows the value at `path` in a JSON column as a column of its own,
    /// or takes it off again. The rows are read again, and stay where they
    /// are.
    pub(super) fn turn_member(
        &mut self,
        column: &str,
        path: &[Step],
        connection: &Connection,
        cx: &mut Context<Self>,
    ) {
        let member = Member::of(column, path);
        let before = self.members.len();
        self.members.retain(|one| *one != member);
        let added = (self.members.len() == before).then(|| member.name.clone());
        if added.is_some() {
            self.members.push(member);
        }
        let place = self.grid.read(cx).place(added);
        self.read_data(connection, cx);
        self.grid.update(cx, |grid, _| grid.go_back_to(place));
    }

    /// A filter on a member's column, as one on the column it is in;
    /// `None` where that can't say it.
    fn on_its_own(&self, filter: Filter) -> Option<Filter> {
        let Some((member, type_name)) = self.member(&filter.column) else {
            return Some(filter);
        };
        let Test::Equals(value) = filter.test else {
            return None;
        };
        let test = holds_at(&member.path, value);
        Some(Filter {
            // The filter's own copies.
            column: member.column.clone(),
            type_name: type_name.into(),
            test,
        })
    }

    /// The filters Data is held to.
    #[cfg(all(test, feature = "server-tests"))]
    pub(super) fn applied_filters<'a>(&self, cx: &'a gpui::App) -> &'a [Filter] {
        self.filters.read(cx).filters()
    }

    /// Has `assistant` read what is typed in the filters.
    pub(super) fn narrow_by(
        &self,
        assistant: gpui::WeakEntity<super::assistant::Assistant>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.filters
            .update(cx, |bar, cx| bar.answered_by(assistant, window, cx));
    }

    /// AI was turned off: nothing is being read for the filters.
    pub(super) fn stop_narrowing(&self, cx: &mut Context<Self>) {
        self.filters.update(cx, FilterBar::stop_asking);
    }

    /// Narrows Data by `filters` too; the rows are read again.
    pub(super) fn add_filters(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
        let filters = filters.into_iter().filter_map(|f| self.on_its_own(f));
        let filters: Vec<Filter> = filters.collect();
        self.show_data(cx);
        self.filters.update(cx, |bar, cx| bar.add(filters, cx));
        cx.notify();
    }

    /// Filters Data opens with, read once the details come.
    pub(super) fn preset_filters(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
        self.shown = Sub::Data;
        self.filters.update(cx, |bar, cx| bar.preset(filters, cx));
        cx.notify();
    }

    pub(super) fn table(&self) -> Option<&TableRead> {
        match &self.read {
            Read::Ready(table) => Some(table),
            _ => None,
        }
    }

    /// Whether there is something to show: the table's details are in, or
    /// why they aren't.
    pub(super) const fn is_read(&self) -> bool {
        !matches!(self.read, Read::Reading { .. })
    }

    /// Whether the tab pressed has something to show.
    fn tab_read(&self, cx: &gpui::App) -> bool {
        match self.shown {
            Sub::Data => !self.grid.read(cx).nothing_yet(),
            Sub::Profile => !matches!(self.profile, Profiled::NotRead | Profiled::Reading { .. }),
            _ => true,
        }
    }

    /// Shows Data, reading its first rows if they haven't been.
    fn show_data(&mut self, cx: &mut Context<Self>) {
        self.shown = Sub::Data;
        if let Some(connection) = self.waiting.take() {
            self.start_data(&connection, cx);
        }
    }

    fn show(&mut self, sub: Sub, cx: &mut Context<Self>) {
        if sub == Sub::Data {
            self.show_data(cx);
        }
        self.shown = sub;
        if sub == Sub::Ddl && self.ddl.script.is_none() {
            self.build_ddl(cx);
        }
        if matches!(sub, Sub::History | Sub::Files) {
            self.look_at_lake(cx);
        }
        if sub == Sub::Profile && matches!(self.profile, Profiled::NotRead) {
            cx.emit(TableEvent::ReadProfile);
        }
        cx.notify();
    }

    /// Makes History or Files as it is first shown, and reads it.
    fn look_at_lake(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.lake_of.clone() else {
            // a handle on its queue
            return;
        };
        // The pages' own copies of the name.
        let (schema, name): (Box<str>, Box<str>) =
            (self.schema.as_ref().into(), self.name.as_ref().into());
        if self.shown == Sub::History && self.history.is_none() {
            let view = cx.new(|cx| {
                let mut view = Changes::new(Some((schema, name)));
                view.set(&connection);
                view.read_again(cx);
                view
            });
            let events = cx.subscribe(&view, |_, _, event: &LakeEvent, cx| {
                cx.emit(TableEvent::Lake(event.clone())); // the event's own copy
            });
            self.history = Some((view, events));
        } else if self.shown == Sub::Files && self.files.is_none() {
            self.files = Some(cx.new(|cx| {
                let mut view = TableFiles::new(schema, name);
                view.read_on(&connection, cx);
                view
            }));
        }
    }

    /// The table was read again: so is what is shown of the lake.
    fn read_of_lake(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        if !self.can.snapshots {
            return;
        }
        self.lake_of = Some(connection.clone()); // a handle on its queue
        if let Some((view, _)) = &self.history {
            view.update(cx, |view, cx| {
                view.follow(connection);
                view.read_again(cx);
            });
        }
        if let Some(view) = &self.files {
            view.update(cx, |view, cx| view.read_on(connection, cx));
        }
        self.look_at_lake(cx);
    }

    /// Reads the table's statistics on `connection`, for Profile.
    pub(super) fn read_profile(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let reading = connection.profile(&self.schema, &self.name);
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.profiling = None;
                view.profile = match read {
                    Ok(profile) => Profiled::Ready(Box::new(profile)),
                    Err(error) => Profiled::Failed(error.to_string().into()),
                };
                cx.notify();
            })
            .ok();
        });
        if matches!(self.profile, Profiled::Ready(_)) {
            self.profiling = Some(task);
        } else {
            self.profile = Profiled::Reading { _task: task };
        }
        cx.notify();
    }

    /// Builds the script with the options chosen and puts it in the editor.
    fn build_ddl(&mut self, cx: &mut Context<Self>) {
        let Some(script) = self.table().map(|table| table.ddl(DdlOptions::default())) else {
            return;
        };
        self.ddl.editor.update(cx, |editor, cx| {
            // Read again and the same: it stays where it was being read.
            if *editor.text() != *script.text {
                editor.replace_all(&script.text, cx);
                // Read from the top, not where replacing left the cursor.
                editor.go_to_line(0, cx);
            }
        });
        self.ddl.script = Some(script);
    }

    // ---- Drawing ----

    fn header(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let summary = self.table().map(|table| summary(table.details()));
        let reading = self.reading();
        // What a row is, once somebody said it, before how many there are.
        let row = self
            .meaning
            .as_ref()
            .and_then(|(view, _)| view.read(cx).row(cx));
        let said = [row, summary]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(". ");
        let said = if said.is_empty() && reading {
            "Reading…".to_owned()
        } else {
            said
        };
        let ai = self
            .meaning
            .as_ref()
            .is_some_and(|(view, _)| view.read(cx).ai_on(cx));
        div()
            .flex_none()
            .bg(rgb(palette.work))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                object_head(
                    self.can.dialect.called(&self.schema, &self.name),
                    said,
                    palette,
                )
                .children(self.known_line(palette, cx))
                .child(
                    Button::new("table-query", "Query it")
                        .icon(Icon::Code)
                        .render(palette)
                        .debug_selector(|| "table-query".to_owned())
                        .on_click(cx.listener(|view, _, _, cx| {
                            let sql = first_rows(view.can.dialect, &view.schema, &view.name);
                            cx.emit(TableEvent::OpenSql(sql));
                        })),
                )
                .children(ai.then(|| {
                    Button::new("table-ask", "Ask about it")
                        .icon(Icon::Chat)
                        .render(palette)
                        .debug_selector(|| "table-ask".to_owned())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::Ask(None))))
                })),
            )
            .child(self.sub_tabs(window, palette, cx))
    }

    /// Which environments its description is for.
    fn known_line(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let shared = self.meaning.as_ref()?.0.read(cx).shared(cx)?;
        Some(
            div()
                .pt(px(S1))
                .small()
                .text_color(rgb(palette.muted))
                .child(shared),
        )
    }

    fn sub_tabs(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let main = Sub::ALL
            .into_iter()
            .filter(|sub| !sub.more() && sub.known_to(&self.can))
            .filter(|sub| {
                // Most tables have none, so it comes with the details.
                *sub != Sub::Partitions || self.table().is_some_and(|t| sub.applies(t.details()))
            })
            .map(|sub| {
                page_tab(sub.label(), sub == self.shown, palette).on_click(cx.listener(
                    move |view, _, _, cx| {
                        match sub {
                            Sub::Structure => opens::pressed(OpensOn::Structure, cx),
                            Sub::Data => opens::pressed(OpensOn::Data, cx),
                            _ => {}
                        }
                        view.show(sub, cx);
                    },
                ))
            });
        // More takes the name of what it shows.
        let under = self.shown.more();
        let more = page_tab(
            if under { self.shown.label() } else { "More" },
            under,
            palette,
        )
        .child(icon(Icon::ChevronDown, ICON_SMALL, palette.muted))
        .on_click(cx.listener(|view, _, _, cx| {
            view.menu = Some(Menu::More);
            cx.notify();
        }));
        let open = (self.menu == Some(Menu::More)).then(|| self.more_menu(window, palette, cx));
        div()
            .h(px(PAGE_TABS))
            .px(px(PAGE))
            .flex()
            .items_center()
            .gap(px(PAGE))
            .body()
            .children(main)
            .child(div().relative().h_full().child(more).children(open))
            .child(div().flex_1())
            // Data has its own, beside when its rows were read.
            .children((!self.has_data_bar()).then(|| {
                Refresh::new("refresh-table", "Read the table again")
                    .busy(self.reading())
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx)))
            }))
    }

    const fn reading(&self) -> bool {
        matches!(self.read, Read::Reading { .. })
            || self.again.is_some()
            || self.profiling.is_some()
    }

    /// Reads the table again, once the read under way has ended.
    fn refresh(&self, cx: &mut Context<Self>) {
        if !self.reading() {
            cx.emit(TableEvent::Refresh);
        }
    }

    /// Whether Data's bar is shown: not without a key, where the rows
    /// come from the tab's own statement.
    /// Whether its rows are what is drawn.
    pub(super) fn shows_rows(&self) -> bool {
        self.shown == Sub::Data && self.nothing.is_none()
    }

    fn has_data_bar(&self) -> bool {
        self.shown == Sub::Data && !self.keyless && self.table().is_some()
    }

    /// Profile, Grants, and Triggers and Policies where there are some.
    fn more_menu(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let close = |view: &mut Self, cx: &mut Context<Self>| {
            view.menu = None;
            cx.notify();
        };
        let details = self.table().map(TableRead::details);
        let rows = Sub::ALL
            .into_iter()
            .filter(|sub| sub.more() && sub.known_to(&self.can))
            .filter(|sub| *sub == self.shown || details.is_none_or(|d| sub.applies(d)))
            .map(|sub| {
                menu_row(sub.label(), sub.label(), None, true, palette)
                    .debug_selector(move || format!("sub-{}", sub.label()))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.menu = None;
                        view.show(sub, cx);
                    }))
            });
        div()
            .absolute()
            .left_0()
            .bottom_0()
            .child(backdrop(window, cx, close))
            .child(
                deferred(
                    anchored()
                        .snap_to_window()
                        .child(menu_panel(palette).occlude().min_w(px(160.)).children(rows)),
                )
                .with_priority(1),
            )
    }

    /// What reads this table, at the page's foot: nothing while nothing does.
    fn used_by(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let uses = self.uses.read(cx);
        let sorts: Vec<_> = Sort::ALL
            .into_iter()
            .filter_map(|sort| {
                let count = uses.by(sort, &self.schema, &self.name).count();
                (count > 0).then_some((sort, count))
            })
            .collect();
        if sorts.is_empty() {
            return None;
        }
        let strong = palette.work_text;
        let sorts = sorts.into_iter().map(|(sort, count)| {
            let open = (self.menu == Some(Menu::Uses(sort)))
                .then(|| self.uses_menu(sort, window, palette, cx));
            div()
                .relative()
                .child(
                    div()
                        .id(sort.key())
                        .debug_selector(move || sort.key().to_owned())
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .cursor_pointer()
                        .hover(move |s| s.text_color(rgb(strong)))
                        .child(icon(sort.icon(), ICON_SMALL, palette.muted))
                        .child(sort.counted(count))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.menu = Some(Menu::Uses(sort));
                            cx.notify();
                        })),
                )
                .children(open)
        });
        Some(
            div()
                .flex_none()
                .h(px(TOOLBAR))
                .px(px(PAGE))
                .flex()
                .items_center()
                .gap(px(PAGE))
                .border_t_1()
                .border_color(rgb(palette.line))
                .body()
                .text_color(rgb(palette.muted))
                .child("Used by")
                .children(sorts),
        )
    }

    /// Each of one sort by name, over the foot; one pressed opens.
    fn uses_menu(&self, sort: Sort, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        let uses = self.uses.read(cx);
        let rows = uses
            .by(sort, &self.schema, &self.name)
            .enumerate()
            .map(|(at, kept)| {
                let what = kept.what;
                // A cheap reference to the name.
                menu_row(("used-by", at), kept.name.clone(), None, true, palette)
                    .debug_selector(move || format!("used-by-{at}"))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.menu = None;
                        cx.emit(TableEvent::Kept(what));
                        cx.notify();
                    }))
            });
        let close = |view: &mut Self, cx: &mut Context<Self>| {
            view.menu = None;
            cx.notify();
        };
        div()
            .absolute()
            .left_0()
            .top(px(-S1))
            .child(backdrop(window, cx, close))
            .child(
                deferred(
                    anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .snap_to_window()
                        .child(
                            menu_panel(palette)
                                .id("used-by-menu")
                                .occlude()
                                .min_w(px(200.))
                                .max_w(px(360.))
                                .max_h(px(320.))
                                .overflow_y_scroll()
                                .children(rows),
                        ),
                )
                .with_priority(1),
            )
    }

    /// Reading, missing or failed: said in the middle of the body.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let (title, words, retry): (String, String, bool) = match &self.read {
            Read::Ready(_) => return None,
            Read::Reading { .. } => {
                let words = div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("Reading the table’s details from the catalog…");
                return Some(div().p(px(S6)).child(soon("table-reading", words)));
            }
            Read::Missing => (
                format!("{} isn’t there any more", self.name),
                "It was dropped or renamed since. The database’s page has what is there now."
                    .to_owned(),
                false,
            ),
            Read::Failed(message) => (
                "Couldn’t read the table’s details".to_owned(),
                message.to_string(),
                true,
            ),
        };
        Some(
            div().p(px(S6)).child(
                card(palette)
                    .p(px(S6))
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .when(!title.is_empty(), |d| {
                        d.child(
                            div()
                                .title()
                                .text_color(rgb(palette.work_text))
                                .child(title),
                        )
                    })
                    .child(div().body().text_color(rgb(palette.muted)).child(words))
                    .when(matches!(self.read, Read::Missing), |d| {
                        d.child(
                            div().pt(px(S2)).child(
                                Button::new("gone-back", "Show the database")
                                    .render(palette)
                                    .debug_selector(|| "gone-back".to_owned())
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::Gone))),
                            ),
                        )
                    })
                    .when(retry, |d| {
                        d.child(
                            div().pt(px(S2)).child(
                                Button::new("retry-table", "Try again")
                                    .render(palette)
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(TableEvent::Refresh)),
                                    ),
                            ),
                        )
                    }),
            ),
        )
    }

    /// Some columns are hidden from the login, and Data shows only what
    /// it may read once the person asks; `None` when it may read them all.
    fn denied(&self, palette: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let table = self.table()?;
        let hidden = table.hidden();
        if hidden == 0 || (self.see_readable && table.source().is_some()) {
            return None;
        }
        let readable: Vec<&str> = table.readable().collect();
        let name = self.can.dialect.called(&self.schema, &self.name);
        let (title, words) = self.denied_words(&readable, hidden, &name);
        let paged = table.source().is_some();
        let show = match (readable.len(), paged) {
            (0, _) => None,
            (n, true) => Some(format!(
                "Show the {}",
                units::count(u64::try_from(n).unwrap_or(0), "column", "columns")
            )),
            (n, false) => Some(format!(
                "Open the {} in SQL",
                units::count(u64::try_from(n).unwrap_or(0), "column", "columns")
            )),
        };
        let sql = table.readable_sql();
        Some(
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(px(S6))
                .bg(rgb(palette.work))
                .child(
                    div()
                        .max_w(px(640.))
                        .flex()
                        .flex_col()
                        .gap(px(S2))
                        .child(div().title().child(title))
                        .child(div().body().text_color(rgb(palette.muted)).child(words))
                        .child(
                            div()
                                .caption()
                                .mono()
                                .text_color(rgb(palette.muted))
                                .child(table.privilege_check(&self.login)),
                        )
                        .child(
                            div()
                                .pt(px(S2))
                                .flex()
                                .gap(px(S2))
                                .children(show.map(|label| {
                                    Button::new("denied-show", label)
                                        .kind(Kind::Primary)
                                        .render(palette)
                                        .debug_selector(|| "denied-show".to_owned())
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if paged {
                                                view.see_readable = true;
                                                cx.emit(TableEvent::Filtered);
                                                cx.notify();
                                            } else {
                                                // The tab's own copy of the statement.
                                                cx.emit(TableEvent::OpenSql(sql.clone()));
                                            }
                                        }))
                                }))
                                .child(
                                    Button::new("denied-who", "Who can see the rest?")
                                        .render(palette)
                                        .debug_selector(|| "denied-who".to_owned())
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.show(Sub::Grants, cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// What the denied state says: its title and its explanation.
    fn denied_words(&self, readable: &[&str], hidden: usize, name: &str) -> (String, String) {
        let all = readable.len() + hidden;
        if readable.is_empty() {
            (
                format!("You can't read any column of {name}"),
                format!(
                    "{} has no SELECT on the table or on any of its {all} columns.",
                    self.login
                ),
            )
        } else {
            let listed = match readable {
                [one] => (*one).to_owned(),
                [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
                [] => String::new(),
            };
            (
                format!("You can see {} of {all} columns of {name}", readable.len()),
                format!(
                    "{} has column-level SELECT on {listed} only. The grid shows those and \
                     lists the rest as hidden, rather than failing with “permission denied \
                     for table {}” (42501).",
                    self.login, self.name
                ),
            )
        }
    }

    /// What the no-rows state says: its title and its explanation.
    fn nothing_words(&self, nothing: &Nothing, filters: &[Filter]) -> (String, String) {
        match (&nothing.unlisted, filters.is_empty()) {
            (_, true) => (
                format!("No rows in {}", self.name),
                "The table is empty.".to_owned(),
            ),
            (None, false) => (
                "No rows match these filters".to_owned(),
                format!(
                    "None of the rows pass {}.",
                    filters
                        .iter()
                        .map(Filter::describe)
                        .collect::<Vec<_>>()
                        .join(" and ")
                ),
            ),
            (Some(u), false) => {
                let column = &u.filter.column;
                let covers = if u.covered >= 0.999 {
                    ", which cover every row it sampled"
                } else {
                    ""
                };
                let guess = u
                    .closest
                    .as_ref()
                    .map_or_default(|c| format!(" Did you mean {c}?"));
                (
                    "No rows match these filters".to_owned(),
                    format!(
                        "{column} = '{}' isn't among the {} values its statistics list for \
                         {column}{covers}.{guess}",
                        u.value, u.listed
                    ),
                )
            }
        }
    }

    /// Data has no rows: why, when the statistics can say, and a way on.
    fn nothing_view(&self, nothing: &Nothing, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let filters = self.filters.read(cx).filters();
        let (title, words) = self.nothing_words(nothing, filters);
        let use_closest = nothing.unlisted.as_ref().and_then(|u| {
            let closest = u.closest.as_ref()?;
            let label = format!("Use {} = {closest}", u.filter.column);
            let (at, filter) = (
                u.at,
                Filter {
                    // The bar's own copy.
                    test: Test::Equals(closest.clone()),
                    ..u.filter.clone()
                },
            );
            Some(
                Button::new("nothing-use", label)
                    .kind(Kind::Primary)
                    .render(palette)
                    .debug_selector(|| "nothing-use".to_owned())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        // The bar's own copy, given on each click.
                        let filter = filter.clone();
                        view.filters
                            .update(cx, |bar, cx| bar.replace(at, filter, cx));
                    })),
            )
        });
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .p(px(S6))
            .bg(rgb(palette.work))
            .child(
                div()
                    .max_w(px(560.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(S2))
                    .child(div().title().child(title))
                    .child(
                        div()
                            .body()
                            .text_center()
                            .text_color(rgb(palette.muted))
                            .child(words),
                    )
                    .when(!filters.is_empty(), |d| {
                        d.child(
                            div()
                                .pt(px(S2))
                                .flex()
                                .gap(px(S2))
                                .children(use_closest)
                                .child(
                                    Button::new("nothing-clear", "Clear filters")
                                        .render(palette)
                                        .debug_selector(|| "nothing-clear".to_owned())
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            view.filters.update(cx, FilterBar::clear);
                                        })),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    /// What can be done with the rows, under the bar's three dots.
    fn rows_menu(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> Div {
        use crate::grid::CopyAs;
        use sequelizer_engine::export::Format;

        type Act = fn(&mut TableView, &mut Window, &mut Context<TableView>);
        let close = |view: &mut Self, cx: &mut Context<Self>| {
            view.menu = None;
            cx.notify();
        };
        let act = |id: &'static str, label: &'static str, act: Act| {
            menu_row(id, label, None, true, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |view, _, window, cx| {
                    close(view, cx);
                    act(view, window, cx);
                }))
        };
        let copy = |id: &'static str, label: &'static str, how: CopyAs| {
            menu_row(id, label, None, true, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    close(view, cx);
                    view.grid.update(cx, |grid, cx| grid.copy_as(how, cx));
                }))
        };
        let insert = self.table().is_some_and(|t| t.details().writes.insert);
        let writes = insert.then(|| {
            [
                act("add-row-open", "New row…", Self::open_add_row),
                act("import-open", "Import…", |_, window, cx| {
                    import::choose_file(window, cx, Self::read_import);
                }),
            ]
        });
        let panel = menu_panel(palette)
            .debug_selector(|| "rows-menu".to_owned())
            .occlude()
            .children(writes.into_iter().flatten())
            .child(act("export-open", "Export…", Self::open_export))
            .child(menu_rule(palette))
            .child(
                div()
                    .px(px(S2))
                    .py(px(S1))
                    .caption()
                    .text_color(rgb(palette.muted))
                    .child("Copy the selection, or every row read, as"),
            )
            .child(copy("copy-as-csv", "CSV", CopyAs::Text(Format::Csv)))
            .child(copy("copy-as-tsv", "TSV", CopyAs::Text(Format::Tsv)))
            .child(copy(
                "copy-as-json",
                "JSON lines",
                CopyAs::Text(Format::JsonLines),
            ))
            .child(copy(
                "copy-as-markdown",
                "Markdown",
                CopyAs::Text(Format::Markdown),
            ))
            .child(copy("copy-as-insert", "SQL INSERT", CopyAs::Insert));
        div()
            .absolute()
            .top_full()
            .right_0()
            .child(backdrop(window, cx, close))
            .child(
                deferred(anchored().anchor(gpui::Anchor::TopRight).child(panel)).with_priority(1),
            )
    }

    /// Data's bar: the filters, when the rows were read, and what can be
    /// done with them.
    fn data_bar(&self, window: &Window, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let menu = (self.menu == Some(Menu::Rows)).then(|| self.rows_menu(window, palette, cx));
        div()
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(S2))
            .pr(px(S4))
            .border_b_1()
            .border_color(rgb(palette.border))
            // Entity handles are cheap references.
            .child(div().flex_1().min_w_0().child(self.filters.clone()))
            .child(
                div()
                    .flex_none()
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(self.read_at.clone()),
            )
            .child(
                Refresh::new("refresh-data", "Read the rows again")
                    .busy(self.reading())
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
            )
            .child(
                save_button("keep-data", self.question)
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .debug_selector(|| "keep-data".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        cx.emit(view.question.map_or(TableEvent::Keep, TableEvent::Question));
                    })),
            )
            .child(
                div()
                    .relative()
                    .child(
                        icon_button("rows-more", Icon::More, palette.muted, palette)
                            .debug_selector(|| "rows-more".to_owned())
                            .tooltip(tip("Copy, export and add rows", None))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.menu = Some(Menu::Rows);
                                cx.notify();
                            })),
                    )
                    .children(menu),
            )
    }

    fn body(
        &self,
        shown: Sub,
        window: &Window,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        if shown == Sub::Meaning {
            // Entity handles are cheap references.
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .children(self.meaning.as_ref().map(|(view, _)| view.clone()))
                .into_any_element();
        }
        if shown == Sub::Data
            && let Some(denied) = self.denied(palette, cx)
        {
            return denied;
        }
        if shown == Sub::Data {
            // Entity handles are cheap references.
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .when(self.has_data_bar(), |d| {
                    d.child(self.data_bar(window, palette, cx))
                })
                .child(match &self.nothing {
                    Some(nothing) => self.nothing_view(nothing, palette, cx),
                    None => div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.grid.clone())
                        .into_any_element(),
                })
                .when(self.keyless, |d| d.child(keyless_note(palette)))
                .children(self.hidden_note(palette))
                .into_any_element();
        }
        // Entity handles are cheap references.
        let of_lake = match shown {
            Sub::History => self
                .history
                .as_ref()
                .map(|(view, _)| AnyView::from(view.clone())),
            Sub::Files => self.files.clone().map(AnyView::from),
            _ => None,
        };
        if let Some(view) = of_lake {
            return div().flex_1().min_h_0().child(view).into_any_element();
        }
        if let Some(note) = self.not_ready(palette, cx) {
            return div().flex_1().child(note).into_any_element();
        }
        let Some(table) = self.table() else {
            return div().flex_1().into_any_element();
        };
        let details = table.details();
        // What is known of it, read from Sequelizer's own file.
        let known = self.meaning.as_ref().map(|(view, _)| view.read(cx));
        let lists: Vec<AnyElement> = match shown {
            Sub::Ddl => return self.ddl_tab(palette, cx).into_any_element(),
            Sub::Relations => {
                let catalog = known.and_then(|known| known.catalog(cx));
                return self.relations(details, catalog, palette, cx);
            }
            Sub::Profile => profile::cards(&self.profile, details, &self.can, now(), palette),
            Sub::Structure => {
                let facts = known.and_then(|known| known.facts(cx));
                structure::structure(details, facts, self.at.as_deref(), self.can.keys, palette)
            }
            Sub::Indexes => [parts::indexes(details, now(), palette)]
                .into_iter()
                .chain(Self::unused(details, palette, cx))
                .collect(),
            Sub::Partitions => details
                .partitions
                .iter()
                .map(|split| Self::partitions(split, palette, cx))
                .collect(),
            Sub::Triggers => vec![parts::triggers(&self.name, details, palette)],
            Sub::Policies => vec![parts::policies(&self.name, details, palette)],
            Sub::Grants => vec![parts::grants(details, palette)],
            Sub::Meaning | Sub::Data | Sub::History | Sub::Files => Vec::new(),
        };
        div()
            .id("table-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(PAGE))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S3))
            .children(lists)
            .into_any_element()
    }

    /// The table's partitions; one that is a table of its own opens.
    fn partitions(split: &Partitions, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        parts::partitions(split, palette, |at, part| {
            let schema = part.schema.as_ref()?;
            // The event's own copies.
            let event = TableEvent::Open {
                schema: schema.clone(),
                name: part.name.clone(),
            };
            Some(
                div()
                    .id(("partition", at))
                    .debug_selector(move || format!("partition-{at}"))
                    .cursor_pointer()
                    .hover(gpui::Styled::underline)
                    .child(parts::partition_name(part, palette.accent))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(event.clone())))
                    .into_any_element(),
            )
        })
    }

    /// A line for each index nothing reads and no constraint needs, with
    /// the statement that drops it, for the person to run.
    fn unused(
        details: &TableDetails,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> impl Iterator<Item = AnyElement> {
        unused_indexes(details).enumerate().map(|(i, index)| {
            // The listener's own copy of the name, for the statement.
            let name = index.name.clone();
            card(palette)
                .px(px(S3))
                .py(px(S3))
                .flex()
                .items_center()
                .gap(px(S3))
                .body()
                .text_color(rgb(palette.work_text))
                .child(div().flex_1().min_w_0().child(format!(
                    "{} has never been read, and is written on every change.",
                    index.name
                )))
                .child(
                    Button::new(("draft-drop", i), "Write the DROP")
                        .icon(Icon::Code)
                        .render(palette)
                        .debug_selector(|| format!("draft-drop-{i}"))
                        .tooltip(tip(
                            format!(
                                "Opens it in Query for you to run. Gives back {}",
                                units::bytes(index.bytes)
                            ),
                            None,
                        ))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(table) = view.table() {
                                cx.emit(TableEvent::OpenSql(table.drop_index(&name)));
                            }
                        })),
                )
                .into_any_element()
        })
    }

    /// The statements that would make the table again, to read, copy or
    /// open in Query.
    fn ddl_tab(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let ready = self.ddl.script.is_some();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(PAGE))
                    .py(px(S2))
                    .flex()
                    .justify_end()
                    .gap(px(TIGHT))
                    .child(
                        Button::new("ddl-copy", "Copy")
                            .icon(Icon::Copy)
                            .disabled(!ready)
                            .render(palette)
                            .debug_selector(|| "ddl-copy".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(script) = &view.ddl.script {
                                    // The clipboard keeps its own copy.
                                    let text = script.text.clone();
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            })),
                    )
                    .child(
                        Button::new("ddl-open", "Open in Query")
                            .icon(Icon::Code)
                            .disabled(!ready)
                            .render(palette)
                            .debug_selector(|| "ddl-open".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(script) = &view.ddl.script {
                                    // The new tab's editor keeps its own copy.
                                    cx.emit(TableEvent::OpenSql(script.text.clone()));
                                }
                            })),
                    ),
            )
            // Entity handles are cheap references.
            .child(div().flex_1().min_h_0().child(self.ddl.editor.clone()))
    }
}

impl TableView {
    /// Opens Import on `path`: its rows go into this table or a new one.
    pub(super) fn read_import(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(read) = self.table() else {
            return;
        };
        let details = read.details();
        let (schema, name) = read.named();
        // The dialog's own copies: the table may be read again under it.
        let place = ImportInto {
            dialect: read.dialect(),
            schema: schema.into(),
            table: Some(Existing {
                name: name.into(),
                columns: details
                    .columns
                    .iter()
                    .filter(|c| c.readable && c.editable())
                    .map(|c| (c.name.clone(), c.type_name.clone()))
                    .collect(),
                key: read.own_key(),
            }),
            confirm: self.confirm.clone(),
        };
        let dialog = cx.new(|cx| Import::new(path, place, window, cx));
        let events = cx.subscribe_in(&dialog, window, |view, dialog, event, window, cx| {
            match event {
                ImportEvent::Run => cx.emit(TableEvent::Import(Entity::clone(dialog))),
                ImportEvent::Closed(brought) => {
                    view.import = None;
                    view.grid.read(cx).focus_handle(cx).focus(window, cx);
                    match brought {
                        Brought::Nothing => {}
                        // The rows as they are now.
                        Brought::Rows => cx.emit(TableEvent::Filtered),
                        // The event's own copies.
                        Brought::Table { schema, name } => cx.emit(TableEvent::Imported {
                            schema: schema.clone(),
                            name: name.clone(),
                        }),
                    }
                    cx.notify();
                }
            }
        });
        self.import = Some((dialog, events));
        cx.notify();
    }
}

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dev_open.is_some() && self.grid.read(cx).is_table() {
            let asked = self.dev_open.take();
            cx.defer_in(window, move |view, window, cx| match asked.as_deref() {
                Some("export") => view.open_export(window, cx),
                // `export:<path>` writes to that file without the save
                // panel: for measuring, never in normal use.
                Some(path) if path.starts_with("export:") => {
                    view.open_export(window, cx);
                    let path = path.trim_start_matches("export:");
                    view.file_chosen(Some(std::path::PathBuf::from(path)), cx);
                }
                Some("row") => view.open_add_row(window, cx),
                Some(path) if path.starts_with("import") => {
                    let path = path.split_once(':').map_or("", |(_, path)| path);
                    let path = std::path::PathBuf::from(path);
                    view.read_import(path, window, cx);
                }
                Some("copy-as") => {
                    view.menu = Some(Menu::Rows);
                    cx.notify();
                }
                _ => {}
            });
        }
        let read = self.tab_read(cx);
        let shown = self
            .drawn
            .draw(self.shown, read, cx.background_executor().now(), |after| {
                draw_again(after, cx)
            });
        let palette = theme::palette(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .child(self.header(window, palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(self.body(shown, window, palette, cx)),
            )
            .children(self.used_by(window, palette, cx))
            .relative()
            .children(
                self.review
                    .as_ref()
                    .map(|review| self.review_view(review, palette, cx)),
            )
            .children(
                self.export
                    .as_ref()
                    .map(|dialog| self.export_view(dialog, palette, cx)),
            )
            .children(
                self.add_row
                    .as_ref()
                    .map(|form| self.add_row_view(form, palette, cx)),
            )
            .children(
                // Entity handles are cheap references.
                self.import.as_ref().map(|(dialog, _)| dialog.clone()),
            )
    }
}

/// A tab under a page's name: the one shown stands on the page's line.
pub(super) fn page_tab(label: &'static str, here: bool, palette: &Palette) -> gpui::Stateful<Div> {
    tab_of(label, label, here, palette).debug_selector(move || format!("sub-{label}"))
}

/// The same, for one a person named.
pub(super) fn tab_of(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    here: bool,
    palette: &Palette,
) -> gpui::Stateful<Div> {
    let strong = palette.work_text;
    div()
        .id(id)
        .relative()
        .h_full()
        .flex()
        .items_center()
        .gap(px(S1))
        .cursor_pointer()
        .when(here, |d| {
            d.medium().text_color(rgb(strong)).child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .bg(rgb(palette.accent)),
            )
        })
        .when(!here, |d| {
            d.text_color(rgb(palette.muted))
                .hover(move |s| s.text_color(rgb(strong)))
        })
        .child(label.into())
}

// ---- The header's summary ----

/// "48.2 M rows, about · 50.0 GB": where the bytes are is on DDL. Then
/// how many partitions it is in, or whose it is.
fn summary(details: &TableDetails) -> String {
    let about = &details.about;
    let rows = about.rows.map_or_else(
        || "Rows not counted yet".to_owned(),
        |n| format!("About {} rows", units::compact(n)),
    );
    let said = match about.heap_bytes + about.index_bytes + about.toast_bytes {
        // Not known: a file's tables aren't measured where that takes long.
        0 => rows,
        bytes => format!("{rows} · {}", units::bytes(bytes)),
    };
    match (&details.partitions, &details.part_of) {
        (_, Some(whole)) => format!("{said} · a partition of {}.{}", whole.schema, whole.name),
        (Some(split), None) => {
            let count = u64::try_from(split.parts.len()).unwrap_or(u64::MAX);
            format!(
                "{said} · {}",
                units::count(count, "partition", "partitions")
            )
        }
        (None, None) => said,
    }
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn now() -> u64 {
    seconds(SystemTime::now())
}

/// How long the server must have counted before an index nobody read is
/// said to be unused.
const A_WEEK: u64 = 7 * 86_400;

/// Indexes nothing has read in at least a week of counting, that no
/// constraint needs: plain (not unique, not the key) and valid.
fn unused_indexes(details: &TableDetails) -> impl Iterator<Item = &sequelizer_engine::Index> {
    let long_enough = details
        .about
        .stats_since
        .is_none_or(|since| now().saturating_sub(seconds(since)) >= A_WEEK);
    details.indexes.iter().filter(move |index| {
        long_enough
            && index.scans == Some(0)
            && index.valid
            && !index.constraint
            && index.kind == IndexKind::Plain
    })
}

impl TableView {
    /// Under Data, while only the readable columns are shown.
    fn hidden_note(&self, palette: &Palette) -> Option<impl IntoElement> {
        let table = self.table()?;
        let hidden = table.hidden();
        (hidden > 0 && self.see_readable).then(|| {
            note_bar(palette).child(format!(
                "{} hidden: {} may not read {}.",
                units::count(u64::try_from(hidden).unwrap_or(0), "column", "columns"),
                self.login,
                if hidden == 1 { "it" } else { "them" }
            ))
        })
    }
}

/// What the statistics say of `value`, when they list the column's
/// values and it isn't one of them.
fn unlisted(
    at: usize,
    filter: Filter,
    value: &str,
    common: &[(Box<str>, f32)],
) -> Option<Unlisted> {
    if common.is_empty() || common.iter().any(|(v, _)| &**v == value) {
        return None;
    }
    Some(Unlisted {
        at,
        filter,
        value: value.into(),
        listed: common.len(),
        covered: common.iter().map(|(_, share)| share).sum(),
        closest: sequelizer_engine::filter::closest(value, common.iter().map(|(v, _)| &**v))
            .map(Box::from),
    })
}

fn note_bar(palette: &Palette) -> Div {
    div()
        .flex_none()
        .w_full()
        .px(px(S4))
        .py(px(S2))
        .border_t_1()
        .border_color(rgb(palette.border))
        .bg(rgb(palette.work))
        .caption()
        .text_color(rgb(palette.muted))
}

fn keyless_note(palette: &Palette) -> impl IntoElement {
    note_bar(palette).child(
        "No primary key or unique index on NOT NULL columns, so rows can’t be told \
             apart to page by: read through a cursor, in the order the server returns them, \
             and released after a minute idle.",
    )
}

/// A table opens on its columns, or on its rows where those were asked for
/// last (`opens.rs`); no row is read before. `SEQUELIZER_DEV_SUBTAB` picks another, and Data's own
/// switches open on Data, for screenshots.
fn opens_on(cx: &gpui::App) -> Sub {
    let asked = crate::switches::var("SEQUELIZER_DEV_SUBTAB").ok();
    asked
        .and_then(|word| Sub::named(&word))
        .unwrap_or_else(|| match opens::opens_on(cx) {
            _ if dev_wants_data() => Sub::Data,
            OpensOn::Data => Sub::Data,
            OpensOn::Structure => Sub::Structure,
        })
}

/// Whether a development switch for Data is set: the table then opens on
/// Data, as those switches expect. For development, never in normal use.
fn dev_wants_data() -> bool {
    [
        "SEQUELIZER_DEV_DATA_FILTER",
        "SEQUELIZER_DEV_CELL",
        "SEQUELIZER_DEV_EDIT",
        "SEQUELIZER_DEV_DATA_OPEN",
        "SEQUELIZER_DEV_SEE_READABLE",
    ]
    .iter()
    .any(|name| crate::switches::var_os(name).is_some())
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::Sub;

    #[test]
    fn each_sub_tab_is_named_by_its_first_word() {
        assert_eq!(Sub::named("Indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("ddl"), Some(Sub::Ddl));
        assert_eq!(Sub::named("nothing"), None);
    }
}
