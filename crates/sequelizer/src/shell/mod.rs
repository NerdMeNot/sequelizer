//! The window, as the design's anatomy board lays it out: the title bar,
//! the section rail and its list, query tabs over the work surface, and the
//! status bar. The assistant dock and the bottom panel's other views come
//! with their screens.

mod arrived;
mod asking;
mod assistant;
mod batch;
mod beside;
mod came;
mod carried;
mod changed;
mod chrome;
mod closing;
mod columns;
mod comments;
mod compare;
mod connecting;
mod conversations;
mod dashboards;
mod database;
mod debugging;
mod dev;
mod diagram;
mod events;
mod explorer;
mod export_rows;
mod filters;
mod finder;
mod flat;
mod grouping;
mod history;
mod import;
mod inline;
mod kept;
mod lake;
mod left_off;
mod links;
mod looking;
mod meaning;
mod misfit;
mod monitor;
mod moving;
mod object;
mod opening;
mod opens;
mod optimise;
mod past;
mod peek;
mod places;
mod plan;
mod profile;
mod query_chart;
mod questions;
mod reader;
mod reshape;
mod run_bar;
mod running;
mod saved;
mod schema;
mod sections;
mod table;
mod tabs;
mod trail;
mod txn;
mod uses;
mod value;
mod watch;
mod whole;
mod why;

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseMoveEvent, ParentElement, Render, SharedString, Styled, Subscription, Task, Window,
    actions, div, prelude::*, px,
};
use sequelizer_context::Catalog;
use sequelizer_engine::{Capabilities, Dialect, Engine, ObjectKind, Surface};
use sequelizer_store::{Environment, SavedConnection, Scope};

use crate::Cancel;
use crate::ai_switch;
use crate::assets::Icon;
use crate::charts::events::MarkEvent;
use crate::connect::Ask;
use crate::db::{Connection, Target};
use crate::editor::{Source, SqlEditor};
use crate::grid::{ResultEvent, ResultGrid};
use crate::local::Local;
use crate::motion::{Held, draw_again};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette, size};
use crate::windows::{self, Opening};
use arrived::ArrivedView;
use assistant::Assistant;
use assistant::converse::ConverseView;
use assistant::edit::InlineEdit;
use batch::Batch;
use changed::{Changed, ChangedView, Look};
use conversations::ConversationList;
use database::DatabaseView;
use dev::dev_engine;
use dev::dev_environment;
use explorer::{Explorer, ExplorerEvent};
use export_rows::{Closed, ExportRows};
use finder::{Finder, Mode};
use history::{HistoryList, HistoryPreview};
use meaning::Meaning;
use object::ObjectView;
use peek::PeekView;
use plan::PlanView;
use saved::{SaveSheet, SavedList};
use sections::{QueryList, Section};
use table::TableView;
use txn::Txn;
use whole::CellAt;

pub use dev::dev_target;
pub use explorer::bind_keys as bind_explorer_keys;
pub use filters::bind_keys as bind_filter_keys;
pub use finder::bind_keys as bind_finder_keys;
pub(crate) use meaning::outside::Told;
pub use peek::bind_keys as bind_peek_keys;
pub use reader::bind_keys as bind_reader_keys;

pub use assistant::converse::{AskOnTheSide, EarlierQuestion, FindInConversation, LaterQuestion};

/// The explorer's actions, for the shortcuts window.
pub mod explorer_actions {
    pub use super::explorer::{Dismiss, OpenSelected, PeekSelected, SelectNext, SelectPrevious};
}

actions!(
    shell,
    [
        NewTab,
        CloseTab,
        ReopenTab,
        NextTab,
        PreviousTab,
        ToggleList,
        ToggleAppearance,
        GoToObject,
        Commands,
        SaveSql,
        SaveSqlAs,
        SaveToFile,
        OpenFile,
        ShowSaved,
        ShowDatabase,
        ShowChanged,
        /// The diagram of the schema shown.
        ShowDiagram,
        EditWithAi,
        ShowHistory,
        ShowExplorer,
        ShowQuery,
        ShowConverse,
        NewConversation,
        /// The conversation as text, to hand to someone else.
        CopyConversation,
        GoBack,
        GoForward,
        ShowQuestions,
        ShowDashboards,
        ShowOptimise,
        ShowMonitor,
        NextEnvironment,
        PreviousEnvironment,
        Reconnect,
        EditConnection,
        CompareTable
    ]
);

/// Reads which tab tables were last asked to open on.
pub fn start(cx: &App) {
    opens::start(cx);
}

/// The window's shortcuts. They work wherever focus is in the window.
pub fn bind_keys(cx: &mut App) {
    diagram::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-n", NewConversation, None),
        KeyBinding::new("cmd-[", GoBack, None),
        KeyBinding::new("cmd-]", GoForward, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-shift-t", ReopenTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-b", ToggleList, None),
        KeyBinding::new("cmd-i", ShowConverse, None),
        KeyBinding::new("cmd-shift-i", EditWithAi, None),
        KeyBinding::new("ctrl-cmd-down", NextEnvironment, None),
        KeyBinding::new("ctrl-cmd-up", PreviousEnvironment, None),
        KeyBinding::new("cmd-o", GoToObject, None),
        KeyBinding::new("cmd-p", GoToObject, None),
        KeyBinding::new("cmd-k", Commands, None),
        KeyBinding::new("cmd-s", SaveSql, None),
        KeyBinding::new("cmd-shift-s", SaveSqlAs, None),
        KeyBinding::new("cmd-shift-o", OpenFile, None),
        // The sections, as the rail lists them. Each keeps its number:
        // with AI off, ⌘3 does nothing.
        KeyBinding::new("cmd-1", ShowExplorer, None),
        KeyBinding::new("cmd-2", ShowQuery, None),
        KeyBinding::new("cmd-3", ShowConverse, None),
        KeyBinding::new("cmd-4", ShowDashboards, None),
        KeyBinding::new("cmd-5", ShowQuestions, None),
        KeyBinding::new("cmd-6", ShowOptimise, None),
        KeyBinding::new("cmd-7", ShowMonitor, None),
    ]);
    saved::bind_keys(cx);
    questions::bind_keys(cx);
    assistant::converse::bind_keys(cx);
    dashboards::bind_keys(cx);
    optimise::bind_keys(cx);
    monitor::bind_keys(cx);
    export_rows::bind_keys(cx);
    assistant::edit::bind_keys(cx);
    history::bind_keys(cx);
}

/// The rail's sections that have a list.
/// The lists a connection fills as it opens: the explorer, Saved, History.
type Lists<'a> = (
    &'a Entity<Explorer>,
    &'a Entity<SavedList>,
    &'a Entity<HistoryList>,
);

/// The editor's share of the height above the results, at first and at
/// most and least.
const SPLIT: f32 = 0.36;
const SPLIT_RANGE: (f32, f32) = (0.15, 0.85);

/// The root view: the connection, the saved list, the query tabs, and how
/// the window is arranged. Everything it draws is derived from these.
pub struct Shell {
    /// AI turned on or off, here or in the app.
    _switched: Subscription,
    focus: FocusHandle,
    tabs: Vec<QueryTab>,
    /// Index into `tabs`; there is always at least one tab.
    active: usize,
    /// The number the next new tab is titled with.
    next_tab: u32,
    /// What queries ran before the tables were read, by their tab's number:
    /// they are called after them once they are.
    ran_early: Vec<(u32, Box<str>)>,
    /// How many times a tab was shown: each showing's stamp.
    shows: u64,
    /// Where the person has been, to go back.
    trail: trail::Trail,
    /// What a new tab's editor completes from: the sample, then the open
    /// connection's catalog.
    source: Source,
    link: Link,
    /// The tab that ran last on the connection, which owns its one cursor.
    cursor_owner: Option<u32>,
    /// The saved connection the window is on, if it is one: switching
    /// database reconnects with its settings and Keychain password.
    saved: Option<SavedConnection>,
    /// The saved database this connection looks like, while asking.
    group_suggestion: Option<sequelizer_store::Suggestion>,
    /// The database this connection was added to, which it hardly looks
    /// like, until a person says.
    misfit: Option<sequelizer_store::Misfit>,
    /// The window this is.
    window_id: gpui::WindowId,
    /// The sheet an event is marked on, while it is open.
    marking: Option<(Entity<events::EventSheet>, Subscription)>,
    /// The conversation as text, while it is looked at to be copied.
    debugging: debugging::Debugging,
    /// For a connection that asks for its password each time: the field
    /// it is typed in, while not connected.
    asked: Option<(Entity<crate::field::TextField>, Subscription)>,
    /// The other environments and replicas of this connection's database,
    /// with it, in pipeline order.
    siblings: std::rc::Rc<[SavedConnection]>,
    places: places::Places,
    /// The server and login of a window opened without being saved, for
    /// more connections like it (its password isn't kept).
    unsaved_target: Option<Target>,
    /// The list beside the rail.
    explorer: Entity<Explorer>,
    /// Query's list: Saved or History.
    query_list: QueryList,
    /// The tabs, or the full page that covers them. With the tab in front
    /// it says which section the window is in (`sections.rs`).
    surface: Surface,
    /// What is drawn while what was asked for is being read: the section,
    /// and the page of the tab in front.
    drawn: (Held<Surface>, Held<AnyView>),
    /// What is known about the database, once its page was shown: a
    /// description under way goes on with the page closed.
    meaning: Option<MeaningHold>,
    saved_sql: Entity<SavedList>,
    _saved_events: Subscription,
    /// Export, for a query's rows, while open.
    exporting: Option<(Entity<ExportRows>, Subscription)>,
    saving: kept::Saving,
    /// The box naming SQL being saved, while open.
    sheet: Option<(Entity<SaveSheet>, Subscription)>,
    /// ⌘P, shown over the window while `finding`.
    finder: Entity<Finder>,
    finding: bool,
    _finder_events: Subscription,
    _explorer_events: Subscription,
    /// What `SEQUELIZER_DEV_ENV` marks a connection that isn't saved with:
    /// a saved one's environment is its own.
    dev_environment: Option<Environment>,
    /// The section's list beside the rail; Cmd-B hides it.
    list_open: bool,
    /// While the divider between editor and results is held.
    dragging: bool,
    /// The person's transaction on the window's connection.
    txn: Txn,
    /// What was closed here, and whether the window goes with its last tab.
    leaving: closing::Leaving,
    /// Its tabs, kept so it opens where it was left.
    keeping: left_off::Keeping,
    /// Whether something on the server needs a person.
    watch: watch::Watch,
    /// The chart beside a query's rows.
    chart_beside: beside::Beside,
    /// What changed in the structure since it was read last: the list and
    /// its page both read it.
    changed: Entity<Changed>,
    /// What is kept that reads each table: a table's foot and the list say it.
    uses: Entity<uses::Uses>,
    /// When the structure is looked at again.
    look: Look,
    /// Whose the columns of the results shown so far are.
    origins: columns::Origins,
    /// The rail's History list: the connection's, not a tab's.
    history: Entity<HistoryList>,
    _history_events: Subscription,
    /// Converse: the conversations as a page of their own.
    converse: ConverseHold,
    /// Questions: queries worth keeping, a page of their own.
    questions: questions::window::QuestionsHold,
    dashboards: dashboards::window::DashboardsHold,
    optimise: optimise::window::OptimiseHold,
    monitor: monitor::window::MonitorHold,
    lake: lake::window::LakeHold,
    conversations: Entity<ConversationList>,
    _conversation_events: Subscription,
    /// One statement from History, whole, over the work area.
    preview: Entity<HistoryPreview>,
    _preview_events: Subscription,
    /// A peek at one cell, shared by every tab; `peeking` names the tab
    /// it was opened from.
    peek: Entity<PeekView>,
    peeking: Option<CellAt>,
    _peek_events: Subscription,
    /// The value of the cell picked, beside the rows while it is open.
    reader: reader::window::ReaderHold,
    /// The assistant beside the work, while the dock shows it.
    assistant: Entity<Assistant>,
    /// The inline edit open over a tab's editor: the tab's number.
    editing: Option<(u32, Entity<InlineEdit>, Subscription)>,
    /// `SEQUELIZER_DEV_EDIT_AI`'s instruction, waiting for the next frame.
    dev_edit: Option<String>,
    _assistant_events: Subscription,
    /// The hold on the connection: getting it back once it drops, and its
    /// card over the status bar.
    moving: moving::Moving,
    /// What had the keyboard as ⌘P or ⌘K opened: closed, it goes back.
    found_from: Option<FocusHandle>,
    /// When the tables shown were asked for: an older read never replaces
    /// a newer one.
    catalogs: crate::local::Newest,
    /// What another window asked to see here, opened once connected.
    pending: Option<Pending>,
    /// `SEQUELIZER_DEV_COMPARE`'s table, compared at the next frame.
    pending_compare: Option<compare::What>,
}

/// What another window asked to see in this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// A table, by its schema and name.
    Table((Box<str>, Box<str>)),
    /// A question of the database's.
    Question(i64),
    /// The server as it is now.
    Monitor,
}

/// A statement running in a tab.
struct Running {
    sql: Box<str>,
    /// Where it starts in the editor.
    offset: Option<usize>,
    /// The connection and database it was sent to.
    on: (Box<str>, Box<str>),
    /// The window has left that database since: what it gives stays, and
    /// is about nothing here.
    left: bool,
}

/// One query tab: its editor, its results, and its last run.
pub(super) struct QueryTab {
    /// Finds the tab from its views' events and whatever it asked for:
    /// never another tab's, even once it is closed. Never shown.
    number: u32,
    /// What it is called without a title of its own, "Query 2": the
    /// lowest no other open query has, so a closed one's is used again.
    nth: u32,
    /// An object's name, for a tab opened from the explorer.
    title: Option<SharedString>,
    /// What it is called by the tables its last run read, without a title:
    /// "flights, airlines".
    reads: Option<SharedString>,
    /// The explorer's preview tab: the next object opened replaces it.
    /// Its title is in italics.
    preview: bool,
    editor: Entity<SqlEditor>,
    /// The first statement's result, and a table's Data.
    results: Entity<ResultGrid>,
    /// The results of the second statement on, when several ran together.
    more: Vec<(Entity<ResultGrid>, Subscription)>,
    /// The statements of the last run: those still to run, and how each
    /// ended.
    batch: Batch,
    /// The statement running now and where it starts in the editor, so a
    /// finished run can be recorded and its error shown in place.
    running: Option<Running>,
    last: Option<LastRun>,
    /// The editor's share of the height, the results below.
    split: f32,
    /// What the results panel shows.
    panel: Panel,
    /// A table's tab shows its view instead of the editor; its Data is
    /// this tab's results.
    object: Option<ObjectTab>,
    /// Its rows drawn, once Chart is shown.
    chart: Entity<query_chart::QueryChart>,
    /// The Plan tab: the statement's plan, once asked for with ⌘E.
    plan: Entity<PlanView>,
    /// Where it is kept, once saved or opened from there: ⌘S writes it back.
    kept: Option<kept::Kept>,
    /// The question it is: opened from, or kept as.
    question: Option<links::AsQuestion>,
    /// SQL carried here from another environment's window.
    arrived: Option<carried::Arrived>,
    /// The conversation it was opened from.
    came: Option<came::CameFrom>,
    /// The dashboard it was started for.
    made_for: Option<dashboards::errand::MadeFor>,
    /// The finding in Optimise it was opened from.
    from: Option<Box<optimise::window::FromOptimise>>,
    /// The session on the server its SQL ends, opened from Monitor.
    ends: Option<Box<monitor::window::FromMonitor>>,
    /// The table whose comments its SQL writes, opened from its Meaning.
    comments: Option<sequelizer_context::Name>,
    /// Its statement looked into, once asked for.
    check: Option<(Entity<optimise::check::CheckView>, Subscription)>,
    /// When it was last shown, as [`Shell::shows`] counts: going back to
    /// a section goes to the tab seen last in it.
    seen: u64,
    /// An object brought back with the window, read once looked at.
    waiting: Option<left_off::Waiting>,
    _events: [Subscription; 4],
}

impl QueryTab {
    /// The result of the run's statement at `index`.
    fn grid(&self, index: usize) -> Option<&Entity<ResultGrid>> {
        match index.checked_sub(1) {
            None => Some(&self.results),
            Some(more) => self.more.get(more).map(|(grid, _)| grid),
        }
    }

    /// Every result the tab holds.
    /// What the tab is called: its own name, else the tables it reads, else
    /// "Query 2".
    fn name(&self) -> SharedString {
        // A shared string: a cheap reference.
        self.title
            .clone()
            .or_else(|| self.reads.clone())
            .unwrap_or_else(|| format!("Query {}", self.nth).into())
    }

    fn grids(&self) -> impl Iterator<Item = &Entity<ResultGrid>> {
        std::iter::once(&self.results).chain(self.more.iter().map(|(grid, _)| grid))
    }

    /// The result the panel shows, or would show if it shows the plan.
    fn shown(&self) -> &Entity<ResultGrid> {
        match self.panel {
            Panel::Result(index) => self.grid(index).unwrap_or(&self.results),
            Panel::Chart | Panel::Plan | Panel::Check => &self.results,
        }
    }

    /// The result that is running now, else the one shown.
    fn live(&self) -> &Entity<ResultGrid> {
        if self.running.is_some() {
            self.grid(self.batch.current()).unwrap_or(&self.results)
        } else {
            self.shown()
        }
    }
}

/// A new, empty result area.
/// What an empty line of a query says while AI is on.
const AI_HINT: &str = "⇧⌘I to write or change SQL with AI";

fn new_grid(cx: &mut App) -> Entity<ResultGrid> {
    cx.new(|cx| ResultGrid::new(cx))
}

/// Asks before running a statement that writes for its actual times.
fn confirm_run(plan: &Entity<PlanView>, window: &mut Window, cx: &mut Context<Shell>) {
    let answer = window.prompt(
        gpui::PromptLevel::Warning,
        "Run a statement that changes rows?",
        Some(
            "To measure it, the statement makes its changes, holding their locks \
             while it runs; then they are rolled back.",
        ),
        &["Run and Roll Back", "Cancel"],
        cx,
    );
    let plan = plan.downgrade();
    cx.spawn(async move |_, cx| {
        if answer.await == Ok(0) {
            // The tab closed meanwhile: nothing to run.
            plan.update(cx, PlanView::run_confirmed).ok();
        }
    })
    .detach();
}

/// Listens to the result of statement `index` in tab `number`.
fn watch_grid(
    number: u32,
    index: usize,
    grid: &Entity<ResultGrid>,
    window: &Window,
    cx: &mut Context<Shell>,
) -> Subscription {
    cx.subscribe_in(
        grid,
        window,
        move |shell, _, event: &ResultEvent, window, cx| match event {
            ResultEvent::Finished {
                took,
                rows,
                paged,
                error,
            } => {
                let last = LastRun {
                    took: *took,
                    rows: *rows,
                    paged: *paged,
                    failed: error.is_some(),
                };
                shell.finished(number, index, last, error.as_ref(), window, cx);
                shell.tell_columns(number, index, cx);
                shell.reader_follows(cx);
                shell.dev_second_tab(number, window, cx);
                // `SEQUELIZER_DEV_FIX=1` presses "Fix it" on a failure.
                if let Some((message, _)) = error.as_ref().filter(|_| {
                    shell.editing.is_none()
                        && crate::switches::var_os("SEQUELIZER_DEV_FIX").is_some()
                }) {
                    let words = format!("Fix this error: {message}");
                    cx.defer_in(window, move |shell, window, cx| {
                        shell.fix_error(&words, window, cx);
                    });
                }
            }
            // The pending edits the status bar counts. A tab with some is no
            // preview: the next table opened mustn't take its place.
            ResultEvent::Edited => {
                shell.keep_if_preview(number, cx);
                shell.reader_follows(cx);
                cx.notify();
            }
            // The header's summary of the result changed.
            ResultEvent::Changed => {
                shell.reader_follows(cx);
                cx.notify();
            }
            ResultEvent::Picked => shell.reader_follows(cx),
            ResultEvent::Beside => shell.toggle_reader(window, cx),
            ResultEvent::Find => shell.find_in_value(window, cx),
            // A table's view answers these.
            ResultEvent::CannotEdit { .. }
            | ResultEvent::Review
            | ResultEvent::Order(_)
            | ResultEvent::Narrow(_)
            | ResultEvent::Kept => {}
            ResultEvent::ExplainError => {
                shell.explain_error(window, cx);
            }
            ResultEvent::Meaning(table, column) => {
                shell.edit_meaning(table, column, window, cx);
            }
            ResultEvent::FixError(words) => shell.fix_error(words, window, cx),
            ResultEvent::UseName(meant) => shell.use_name(meant, window, cx),
            ResultEvent::OtherConnection => windows::show_launcher(Ask::List, cx),
            ResultEvent::Peek {
                row,
                column,
                anchor,
            } => shell.peek_at(number, index, *row, *column, *anchor, window, cx),
        },
    )
}

/// The view an object's tab shows, and the subscription to it.
struct MeaningHold {
    view: Entity<Meaning>,
    _events: Subscription,
}

/// Converse's view and the shell's ear on it.
struct ConverseHold {
    view: Entity<ConverseView>,
    _events: Subscription,
}

pub(super) struct ObjectTab {
    view: Shown,
    _events: Subscription,
}

/// What an editor completes from until the catalog is read: its engine's
/// own words.
fn unread_source() -> Source {
    let dialect = Dialect::default();
    Source {
        dialect,
        catalog: Arc::new(Catalog::default()),
        search_path: vec![dialect.home_schema().into()],
    }
}

/// A table's screen, another kind's, or one of the database's own.
enum Shown {
    Table(Entity<TableView>),
    Other(Entity<ObjectView>),
    /// The database's own page, what a saved connection opens on.
    Arrived(Entity<ArrivedView>),
    Database(Entity<DatabaseView>),
    /// What changed since the structure was read last.
    Changed(Entity<ChangedView>),
    /// What a schema holds.
    Schema(Entity<schema::SchemaView>),
    /// A schema's tables and the keys between them.
    Diagram(Entity<diagram::DiagramView>),
    /// The same table on two environments.
    Compare(Entity<compare::CompareView>),
}

impl ObjectTab {
    fn focus(&self, window: &mut Window, cx: &mut App) {
        self.keyboard(cx).focus(window, cx);
    }

    /// What has the keyboard while it is in front.
    fn keyboard(&self, cx: &App) -> FocusHandle {
        match &self.view {
            Shown::Table(view) => view.read(cx).focus_handle(cx),
            Shown::Other(view) => view.read(cx).focus_handle(cx),
            Shown::Arrived(view) => view.read(cx).focus_handle(cx),
            Shown::Database(view) => view.read(cx).focus_handle(cx),
            Shown::Changed(view) => view.read(cx).focus_handle(cx),
            Shown::Schema(view) => view.read(cx).focus_handle(cx),
            Shown::Diagram(view) => view.read(cx).focus_handle(cx),
            Shown::Compare(view) => view.read(cx).focus_handle(cx),
        }
    }

    /// Reads it again, on `connection` (another database, perhaps).
    fn reload(&self, connection: &Connection, cx: &mut App) {
        match &self.view {
            Shown::Table(view) => view.update(cx, |view, cx| {
                view.load(connection, cx);
            }),
            Shown::Other(view) => view.update(cx, |view, cx| {
                view.load(connection, cx);
            }),
            Shown::Arrived(view) => view.update(cx, |view, cx| view.load(connection, cx)),
            Shown::Database(view) => view.update(cx, |view, cx| view.load(cx)),
            Shown::Compare(view) => view.update(cx, compare::CompareView::reload),
            // The window reads it with its catalog.
            Shown::Changed(_) | Shown::Schema(_) | Shown::Diagram(_) => {}
        }
    }

    /// The table's view, when the tab is a table's.
    const fn table(&self) -> Option<&Entity<TableView>> {
        match &self.view {
            Shown::Table(view) => Some(view),
            Shown::Other(_)
            | Shown::Arrived(_)
            | Shown::Database(_)
            | Shown::Changed(_)
            | Shown::Schema(_)
            | Shown::Diagram(_)
            | Shown::Compare(_) => None,
        }
    }

    /// Whether it has something to show yet.
    pub(super) fn is_read(&self, cx: &App) -> bool {
        match &self.view {
            Shown::Table(view) => view.read(cx).is_read(),
            Shown::Other(view) => view.read(cx).is_read(),
            Shown::Arrived(view) => view.read(cx).is_read(),
            Shown::Database(view) => view.read(cx).is_read(),
            Shown::Diagram(view) => view.read(cx).is_read(),
            // Drawn from what the window holds.
            Shown::Changed(_) | Shown::Schema(_) | Shown::Compare(_) => true,
        }
    }

    /// What the tab draws.
    pub(super) fn element(&self) -> AnyView {
        // Entity handles are cheap references.
        match &self.view {
            Shown::Table(view) => view.clone().into(),
            Shown::Other(view) => view.clone().into(),
            Shown::Arrived(view) => view.clone().into(),
            Shown::Database(view) => view.clone().into(),
            Shown::Changed(view) => view.clone().into(),
            Shown::Schema(view) => view.clone().into(),
            Shown::Diagram(view) => view.clone().into(),
            Shown::Compare(view) => view.clone().into(),
        }
    }

    /// Whether the tab is the database's own screen.
    const fn is_database(&self) -> bool {
        matches!(self.view, Shown::Database(_))
    }

    /// The tab's mark: an icon for what it shows, in the colour the
    /// explorer gives that kind.
    fn mark(&self, palette: &Palette, cx: &App) -> (Icon, u32) {
        let kinds = &palette.kinds;
        match &self.view {
            Shown::Table(_) | Shown::Compare(_) => (Icon::Table, kinds.table),
            Shown::Other(view) => kind_mark(view.read(cx).kind(), palette),
            Shown::Arrived(_) | Shown::Database(_) | Shown::Changed(_) => {
                (Icon::Database, kinds.database)
            }
            Shown::Schema(_) => (Icon::Folder, kinds.database),
            Shown::Diagram(_) => (Icon::Steps, kinds.database),
        }
    }

    /// A comparison's two environments, "staging ⇄ production".
    fn between(&self, cx: &App) -> Option<String> {
        match &self.view {
            Shown::Compare(view) => Some(view.read(cx).between()),
            _ => None,
        }
    }

    /// Whether the tab is the database's own page.
    const fn is_arrived(&self) -> bool {
        matches!(self.view, Shown::Arrived(_))
    }

    /// Whether the tab is what changed.
    const fn is_changed(&self) -> bool {
        matches!(self.view, Shown::Changed(_))
    }
}

/// The results panel's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    /// The result of the run's statement at this index.
    Result(usize),
    /// The one result, drawn.
    Chart,
    Plan,
    /// Whether it could be faster, or how two versions of it compare.
    Check,
}

/// What the status bar says about a tab's last statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LastRun {
    pub(super) took: Duration,
    pub(super) rows: Option<u64>,
    /// Rows came back and are read a page at a time: `took` is the first
    /// page's, and `rows` is known only once counted or all read.
    pub(super) paged: bool,
    pub(super) failed: bool,
}

/// The connection the window works on. While connecting, `saved` is the
/// saved connection's id, when it is one, to record the opening under.
enum Link {
    Connecting {
        label: Box<str>,
        saved: Option<i64>,
        /// Where it is going, to be offline there if it doesn't answer.
        target: Target,
        _task: Task<()>,
    },
    Open {
        label: Box<str>,
        connection: Box<Connection>,
    },
    /// Not connected: it didn't answer, was lost and couldn't be got back,
    /// or was opened without connecting. What is saved is all there.
    Offline {
        label: Box<str>,
        /// Why, in plain words; none when nothing was tried.
        why: Option<SharedString>,
        /// Where it goes, so Connect tries the same place.
        target: Target,
    },
}

/// Whose password a new connection is opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Login {
    /// The open connection's, not read again.
    AsOpen,
    /// The saved one's: it was changed.
    Afresh,
}

impl Link {
    /// The saved connection goes by another name now: what is kept from
    /// here on is kept under that one, where the rest was moved.
    fn call(&mut self, name: &str) {
        let (Self::Open { label, .. }
        | Self::Connecting { label, .. }
        | Self::Offline { label, .. }) = self;
        *label = name.into();
    }

    fn connection(&self) -> Option<&Connection> {
        match self {
            Self::Open { connection, .. } => Some(connection),
            _ => None,
        }
    }

    /// Whose work is kept: the connection's name and the database, known
    /// before it is connected.
    fn scope(&self) -> Scope<'_> {
        let (label, database) = match self {
            Self::Open { label, connection } => (label, connection.database()),
            Self::Connecting { label, target, .. } | Self::Offline { label, target, .. } => {
                (label, &*target.database)
            }
        };
        Scope {
            connection: label,
            database,
        }
    }
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("tabs", &self.tabs.len())
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

/// The engine as a model is told it: a lake's own version says nothing of
/// the SQL it is read with.
fn engine_for_ai(connection: &Connection) -> String {
    let said = connection.engine_said();
    if connection.capabilities().snapshots {
        format!("{said} (DuckDB SQL)")
    } else {
        said
    }
}

/// `SEQUELIZER_DEV_SIDE=saved|history`: the list Query shows first.
fn first_list() -> QueryList {
    match crate::switches::var("SEQUELIZER_DEV_SIDE").as_deref() {
        Ok("history") => QueryList::History,
        _ => QueryList::Saved,
    }
}

impl Shell {
    /// A work window on one connection, with one query tab, holding
    /// focus so window shortcuts reach it from anywhere inside.
    pub fn new(opening: Opening, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (changed, uses, explorer, explorer_events) = Self::explorer_view(window, cx);
        let (saved_sql, saved_events) = Self::saved_view(window, cx);
        let (conversations, conversation_events) = Self::conversation_view(window, cx);
        let (finder, finder_events) =
            Self::finder_view((&explorer, &saved_sql, &conversations), window, cx);
        let unsaved_target = opening.unsaved();
        let (history, history_events, preview, preview_events) = Self::history_views(window, cx);
        let (link, saved, first_sight) =
            Self::link_of(opening, (&explorer, &saved_sql, &history), cx);
        let (peek, peek_events) = Self::peek_view(window, cx);
        let (assistant, assistant_events) = Self::assistant_view(window, cx);
        let switched = cx.observe_global_in::<ai_switch::Switches>(window, Self::ai_switched);
        let questions = questions::window::QuestionsHold::new(&assistant, window, cx);
        let dashboards = dashboards::window::DashboardsHold::new(&questions, &finder, window, cx);
        let found_in = (&questions, &dashboards);
        let converse = Self::converse_view(&assistant, &conversations, found_in, window, cx);
        let optimise = optimise::window::OptimiseHold::new(&questions, window, cx);
        let monitor = monitor::window::MonitorHold::new(&optimise, window, cx);
        let mut shell = Self {
            _switched: switched,
            pending: None,
            pending_compare: None,
            moving: moving::Moving::of(&link),
            editing: None,
            dev_edit: None,
            assistant,
            _assistant_events: assistant_events,
            peek,
            peeking: None,
            _peek_events: peek_events,
            reader: reader::window::ReaderHold::new(window, cx),
            history,
            _history_events: history_events,
            converse,
            questions,
            dashboards,
            found_from: None,
            catalogs: crate::local::Newest::default(),
            optimise,
            monitor,
            lake: lake::window::LakeHold::new(window, cx),
            conversations,
            _conversation_events: conversation_events,
            preview,
            _preview_events: preview_events,
            explorer,
            _explorer_events: explorer_events,
            query_list: first_list(),
            saved_sql,
            _saved_events: saved_events,
            exporting: None,
            saving: kept::Saving::default(),
            sheet: None,
            finder,
            finding: false,
            _finder_events: finder_events,
            focus: cx.focus_handle(),
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            ran_early: Vec::new(),
            shows: 0,
            trail: trail::Trail::default(),
            source: unread_source(),
            link,
            cursor_owner: None,
            dev_environment: dev_environment(),
            saved,
            group_suggestion: None,
            misfit: None,
            window_id: window.window_handle().window_id(),
            marking: None,
            debugging: None,
            asked: None,
            siblings: std::rc::Rc::default(),
            places: places::Places::default(),
            unsaved_target,
            list_open: true,
            surface: Surface::Work,
            drawn: Default::default(),
            meaning: None,
            dragging: false,
            txn: Txn::default(),
            leaving: closing::Leaving::default(),
            keeping: left_off::Keeping::default(),
            watch: watch::Watch::default(),
            chart_beside: beside::Beside::kept(cx),
            changed,
            uses,
            look: Look::default(),
            origins: columns::Origins::new(),
        };
        shell.begin(first_sight.unwrap_or(false), window, cx);
        shell.place_sections(cx);
        shell.load_siblings(cx);
        shell.dev_offline(window, cx);
        shell.already_connected(cx);
        shell
    }

    /// The list of what the database holds, and what changed in it since it
    /// was read last, which the list and the page of changes both read.
    fn explorer_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<Changed>,
        Entity<uses::Uses>,
        Entity<Explorer>,
        Subscription,
    ) {
        let changed = cx.new(|_| Changed::default());
        let uses = cx.new(|_| uses::Uses::default());
        let shared = (Entity::clone(&changed), Entity::clone(&uses));
        let explorer = cx.new(|cx| Explorer::new(shared, window, cx));
        let events = cx.subscribe_in(
            &explorer,
            window,
            |shell, _, event: &ExplorerEvent, window, cx| shell.explored(event, window, cx),
        );
        (changed, uses, explorer, events)
    }

    /// Saved connections or environments changed somewhere: what the
    /// window's own is now. Where it goes stays as it was opened, until
    /// the person connects again.
    pub fn saved_again(&self, cx: &Context<Self>) {
        let (Some(own), Some(local)) = (&self.saved, cx.try_global::<Local>()) else {
            return;
        };
        let id = own.id;
        let asked = local.ask(move |store| {
            let all = store.connections()?;
            Ok::<_, sequelizer_store::Error>(all.into_iter().find(|c| c.id == id))
        });
        cx.spawn(async move |shell, cx| {
            // Not read, the window goes on as it is.
            let Some(Ok(Some(now))) = asked.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| {
                    let Some(own) = &shell.saved else { return };
                    let same = own.name == now.name
                        && own.ai_access == now.ai_access
                        && (&own.environment, &own.group) == (&now.environment, &now.group);
                    if same {
                        // Its name or place among the others may differ.
                        shell.load_siblings(cx);
                        shell.answers_again(cx);
                        return;
                    }
                    let now = SavedConnection {
                        name: now.name,
                        environment: now.environment,
                        group: now.group,
                        ai_access: now.ai_access,
                        apart: now.apart,
                        // The rest of the window's own.
                        ..own.clone()
                    };
                    shell.moved_to(now, cx);
                    cx.defer(windows::refresh_menus);
                })
                // The window closed meanwhile.
                .ok();
        })
        .detach();
    }

    /// Another window kept a dashboard of its own database: this one's may
    /// be the same.
    pub fn read_dashboards(&self, cx: &mut Context<Self>) {
        self.dashboards
            .view
            .update(cx, |view, cx| view.read_again(cx));
    }

    /// Who answers may have changed in Settings, or in another window.
    fn answers_again(&self, cx: &mut Context<Self>) {
        self.assistant
            .update(cx, |assistant, cx| assistant.refresh(cx));
        if let Some(hold) = &self.meaning {
            hold.view.update(cx, |view, cx| view.load(cx));
        }
    }

    /// The window's saved connection is in another environment or another
    /// database now: all that is kept by either follows it.
    fn moved_to(&mut self, saved: SavedConnection, cx: &mut Context<Self>) {
        if *self.link.scope().connection != *saved.name {
            self.link.call(&saved.name);
            let Scope {
                connection,
                database,
            } = self.link.scope();
            self.saved_sql
                .update(cx, |list, cx| list.load(connection, database, cx));
            self.history
                .update(cx, |list, cx| list.load(connection, database, cx));
            if let Some(open) = self.link.connection() {
                self.explorer
                    .update(cx, |explorer, cx| explorer.load(open, connection, cx));
                Self::load_catalog(open, connection, cx);
            }
        }
        self.saved = Some(saved);
        if let Some(place) = self.place_here() {
            self.assistant.update(cx, |assistant, cx| {
                assistant.moved(place, cx);
                assistant.refresh(cx);
            });
        }
        let confirm = self.typed_name();
        for tab in &self.tabs {
            match tab.object.as_ref().map(|object| &object.view) {
                // A cheap shared string.
                Some(Shown::Table(view)) => view.update(cx, |view, _| {
                    view.set_confirm(confirm.clone());
                }),
                // The page's own copy.
                Some(Shown::Arrived(view)) => view.update(cx, |view, cx| {
                    view.set_saved(self.saved.clone(), cx);
                }),
                _ => {}
            }
        }
        self.place_questions(cx);
        self.place_meaning(cx);
        self.load_siblings(cx);
        cx.notify();
    }

    /// The saved connection was changed and connected to while this window
    /// is open on it: the window goes where it points now, once nothing is
    /// lost by that.
    pub fn edited(&mut self, saved: &SavedConnection, window: &mut Window, cx: &mut Context<Self>) {
        let elsewhere = self
            .saved
            .as_ref()
            .is_none_or(|own| windows::target_of(own) != windows::target_of(saved));
        self.moved_to(saved.clone(), cx); // the window's own
        if elsewhere {
            self.change_database(&saved.database, Login::Afresh, window, cx);
        }
    }

    /// The database's page read again, its meaning with it.
    /// The connection's name, which a protected environment waits for
    /// before anything is written to it.
    fn typed_name(&self) -> Option<SharedString> {
        self.protected().then(|| self.connection_name())
    }

    /// Whether Work (the list and the tabs) is out of view.
    pub(super) fn off_work(&self) -> bool {
        self.converse_shown()
            || self.questions_shown()
            || self.dashboards_shown()
            || self.optimise_shown()
            || self.monitor_shown()
            || self.lake_shown()
    }

    /// Whether there is a server to watch for trouble: the window's own,
    /// or the one a lake's catalog is on.
    pub(super) fn is_served(&self) -> bool {
        self.link.connection().is_some_and(Connection::is_served)
    }

    /// The window's engine.
    pub(super) fn engine(&self) -> Engine {
        match (&self.saved, &self.unsaved_target) {
            (Some(saved), _) => saved.engine,
            (None, Some(target)) => target.engine(),
            (None, None) => dev_engine(),
        }
    }

    /// What the window's engine can do: the server's own answer once it is
    /// connected to, the oldest supported one's until then.
    pub(super) fn can(&self) -> Capabilities {
        self.link.connection().map_or_else(
            || {
                let engine = self.engine();
                engine.capabilities(engine.oldest_supported())
            },
            Connection::capabilities,
        )
    }

    /// Export pressed over a query's rows: asks how and where.
    fn export_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        if tab.running.is_some() || tab.shown().read(cx).columns().is_none() {
            return;
        }
        let title = tab.name();
        // The dialog's own handles.
        let results = tab.shown().clone();
        let connection = self.link.connection().cloned();
        let export = cx.new(|cx| ExportRows::new(results, &title, connection, window, cx));
        let events = cx.subscribe_in(&export, window, |shell, _, _: &Closed, window, cx| {
            shell.exporting = None;
            let active = shell.active;
            shell.show_tab(active, window, cx);
        });
        self.exporting = Some((export, events));
        cx.notify();
    }

    /// The connection this window holds, while it is open.
    pub fn connection(&self) -> Option<&Connection> {
        self.link.connection().filter(|c| !c.has_ended())
    }

    /// The connection's own name, whichever its environment.
    pub(super) fn connection_name(&self) -> SharedString {
        self.saved.as_ref().map_or_else(
            || self.label(),
            |saved| SharedString::from(saved.group.name.to_string()),
        )
    }

    /// What the window calls this workspace, to read: its database and
    /// environment. (What its work is kept under is `Link::scope`'s.)
    pub fn label(&self) -> SharedString {
        if let Some(saved) = &self.saved {
            return saved.title().into();
        }
        match &self.link {
            Link::Connecting { label, .. }
            | Link::Offline { label, .. }
            | Link::Open { label, .. } => SharedString::from(label.to_string()),
        }
    }

    /// Puts the keyboard back where it was, as the window shows this
    /// workspace again.
    pub fn focus_here(&self, window: &mut Window, cx: &mut App) {
        match self.tabs.get(self.active) {
            Some(tab) => match &tab.object {
                Some(object) => object.focus(window, cx),
                None => tab.editor.read(cx).focus_handle(cx).focus(window, cx),
            },
            None => self.focus.focus(window, cx),
        }
    }

    /// What is drawn over the window: ⌘P or ⌘K, and the box naming SQL
    /// being saved.
    fn overlays(&self, d: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        let palette = theme::palette(cx);
        d.children(self.group_card(palette, cx))
            .children(self.misfit_page(palette, cx))
            .when(self.finding, |d| {
                d.child(
                    div()
                        .id("finder-backdrop")
                        .absolute()
                        .inset_0()
                        .pt(px(72.))
                        .flex()
                        .justify_center()
                        .items_start()
                        .bg(gpui::rgba(palette.shadow))
                        .occlude()
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.finder_gone(window, cx);
                        }))
                        // An entity handle is a cheap reference.
                        .child(self.finder.clone()),
                )
            })
            // An entity handle is a cheap reference.
            .children(self.exporting.as_ref().map(|(export, _)| export.clone()))
            .children(self.question_sheet(palette))
            .children(self.put_sheet(palette))
            .children(self.event_sheet(palette))
            .children(self.debug_sheet(palette))
            .when_some(self.sheet.as_ref(), |d, (sheet, _)| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .pt(px(72.))
                        .flex()
                        .justify_center()
                        .items_start()
                        .bg(gpui::rgba(palette.shadow))
                        .occlude()
                        // An entity handle is a cheap reference.
                        .child(sheet.clone()),
                )
            })
    }

    /// The section and the tab's page to draw: what was asked for, or while
    /// it has nothing to show yet, for a moment, what was there before.
    fn what_to_draw(&mut self, cx: &Context<Self>) -> (Surface, Option<AnyView>) {
        let now = cx.background_executor().now();
        let open = self.link.connection().is_some();
        let object = self
            .active_tab()
            .and_then(|tab| tab.object.as_ref())
            .map(|object| (object.element(), !open || object.is_read(cx)));
        let work_read = object.as_ref().is_none_or(|(_, read)| *read);
        let read = match self.surface {
            Surface::Optimise => self.optimise.view.read(cx).is_read(),
            Surface::Monitor => self.monitor.view.read(cx).is_read(),
            Surface::Lake => self.lake.view.read(cx).is_read(cx),
            Surface::Questions => self.questions.view.read(cx).is_read(),
            Surface::Dashboards => self.dashboards.view.read(cx).is_read(),
            Surface::Work => work_read,
            Surface::Converse => true,
        };
        let (section, page) = &mut self.drawn;
        let surface = section.draw(self.surface, read, now, |after| draw_again(after, cx));
        let object = if let Some((view, read)) = object {
            Some(page.draw(view, read, now, |after| draw_again(after, cx)))
        } else {
            // A query is whole at once, and isn't one view to keep.
            page.forget();
            None
        };
        (surface, object)
    }

    /// What has the keyboard when that is a page not drawn yet: a key
    /// pressed meanwhile (⌘6 then ⌘7) would otherwise reach nothing.
    fn keyboard_of_undrawn(
        &self,
        drawn: Surface,
        page: Option<&AnyView>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<FocusHandle> {
        let object = self.active_tab().and_then(|tab| tab.object.as_ref());
        let undrawn = match self.surface {
            Surface::Work => object
                .filter(|object| drawn != Surface::Work || page != Some(&object.element()))
                .map(|object| object.keyboard(cx)),
            _ if drawn == self.surface => None,
            Surface::Optimise => Some(self.optimise.view.read(cx).focus_handle(cx)),
            Surface::Monitor => Some(self.monitor.view.read(cx).focus_handle(cx)),
            Surface::Lake => Some(self.lake.view.read(cx).focus_handle(cx)),
            Surface::Questions => Some(self.questions.view.read(cx).focus_handle(cx)),
            Surface::Dashboards => Some(self.dashboards.view.read(cx).focus_handle(cx)),
            Surface::Converse => None,
        };
        undrawn.filter(|keyboard| keyboard.is_focused(window))
    }

    /// Between the title and status bars: the rail, then Work's list and
    /// tabs or a full page in their place, then the assistant's dock.
    fn middle(
        &self,
        drawn: Surface,
        work: impl IntoElement,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let full = drawn == Surface::Dashboards && self.dashboards.view.read(cx).is_full();
        let row = div()
            .flex()
            .flex_1()
            .min_h_0()
            .when(!full, |d| d.child(self.rail(palette, cx)));
        if drawn == Surface::Converse {
            // Entity handles are cheap references.
            let view = self.converse.view.clone();
            return row.child(div().flex_1().min_w_0().h_full().child(view));
        }
        if drawn == Surface::Dashboards {
            // Entity handles are cheap references.
            let view = self.dashboards.view.clone();
            let bar = self.dashboard_came_bar(palette, cx);
            let page = came::over_page(bar, self.list_open, view);
            return row.child(page);
        }
        if drawn == Surface::Optimise {
            // An entity handle is a cheap reference.
            let view = self.optimise.view.clone();
            let bar = self.slow_bar(palette, cx);
            let page = came::over_page(bar, self.list_open, view);
            return row.child(page);
        }
        if drawn == Surface::Monitor {
            // An entity handle is a cheap reference.
            let view = self.monitor.view.clone();
            let bar = self.monitor_came_bar(palette, cx);
            let page = came::over_page(bar, self.list_open, view);
            return row.child(page);
        }
        if drawn == Surface::Lake {
            // An entity handle is a cheap reference.
            let view = self.lake.view.clone();
            return row.child(div().flex_1().min_w_0().h_full().child(view));
        }
        if drawn == Surface::Questions {
            // Entity handles are cheap references.
            let view = self.questions.view.clone();
            let bar = self.question_came_bar(palette, cx);
            let page = came::over_page(bar, self.list_open, view);
            return row.child(page);
        }
        row.when(self.list_open, |row| row.child(self.list(palette, cx)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .child(work)
                    .when(self.preview.read(cx).is_shown(), |d| {
                        d.child(
                            div()
                                .absolute()
                                // Below the tabs, so the one Add goes to shows.
                                .top(px(size::TABS + size::S2))
                                .left(px(size::S3))
                                .right(px(size::S3))
                                // Entity handles are cheap references.
                                .child(self.preview.clone()),
                        )
                    }),
            )
    }

    /// Hides or shows the list beside the rail, whichever section is in
    /// front.
    fn toggle_list(&mut self, cx: &mut Context<Self>) {
        self.show_list(!self.list_open, cx);
    }

    /// The list beside the rail is shown or hidden in every section alike:
    /// the one place that says so, as each draws its own.
    fn show_list(&mut self, open: bool, cx: &mut Context<Self>) {
        self.list_open = open;
        let (questions, dashboards) = (&self.questions.view, &self.dashboards.view);
        questions.update(cx, |view, cx| view.set_list(open, cx));
        dashboards.update(cx, |view, cx| view.set_list(open, cx));
        let optimise = &self.optimise.view;
        optimise.update(cx, |view, cx| view.set_list(open, cx));
        let monitor = &self.monitor.view;
        monitor.update(cx, |view, cx| view.set_list(open, cx));
        let lake = &self.lake.view;
        lake.update(cx, |view, cx| view.set_list(open, cx));
        cx.notify();
    }

    /// Shows one of the active tab's results, or its plan.
    fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.panel = panel;
        }
        cx.notify();
    }

    /// Moves the divider to the mouse, while it is held.
    fn drag_divider(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        // Everything above and below the editor and results.
        let came = self.active_tab().is_some_and(|tab| tab.came.is_some()) && self.ai_on(cx);
        let bars = f32::from(u8::from(came) + u8::from(self.is_offline()));
        let top = size::TITLE_BAR + size::TABS + bars * size::TOOLBAR;
        let bottom = f32::from(window.viewport_size().height) - size::STATUS - size::RUN_BAR;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.split = split_at(f32::from(event.position.y), top, bottom);
        cx.notify();
    }
}

/// How much of a query tab a question about it reads: it is for a query,
/// not a whole migration script.
const ASKED_BYTES: usize = 16_384;

/// The editor's share when the divider is at `y`, between the work area's
/// `top` and `bottom`, kept inside [`SPLIT_RANGE`].
fn split_at(y: f32, top: f32, bottom: f32) -> f32 {
    let height = bottom - top;
    let share = if height > 0.0 {
        (y - top) / height
    } else {
        SPLIT
    };
    if share.is_finite() {
        share.clamp(SPLIT_RANGE.0, SPLIT_RANGE.1)
    } else {
        SPLIT
    }
}

impl Shell {
    /// The window's actions for moving about: the rail's lists, the other
    /// environments, and the connection.
    fn moving_actions<E: InteractiveElement>(element: E, cx: &Context<Self>) -> E {
        element
            .on_action(cx.listener(|shell, _: &ShowHistory, window, cx| {
                shell.show_query_list(QueryList::History, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ShowExplorer, window, cx| {
                shell.go_to_section(Section::Explorer, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ShowQuery, window, cx| {
                shell.go_to_section(Section::Query, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ShowDashboards, window, cx| {
                shell.open_dashboards(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ShowOptimise, window, cx| {
                // The sixth place is Lake's where there is one.
                let can = shell.can();
                if can.snapshots {
                    shell.open_lake(window, cx);
                } else if can.statement_stats {
                    shell.open_optimise(window, cx);
                }
            }))
            .on_action(cx.listener(|shell, _: &ShowMonitor, window, cx| {
                if shell.can().has_monitor() {
                    shell.open_monitor(window, cx);
                }
            }))
            .on_action(cx.listener(|shell, _: &ShowQuestions, window, cx| {
                shell.open_questions(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ShowConverse, window, cx| {
                shell.open_converse(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &NextEnvironment, _, cx| {
                shell.step_environment(true, cx);
            }))
            .on_action(cx.listener(|shell, _: &PreviousEnvironment, _, cx| {
                shell.step_environment(false, cx);
            }))
            .on_action(cx.listener(|shell, _: &Reconnect, window, cx| {
                shell.reconnect_any(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &CompareTable, window, cx| {
                shell.compare_active(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &EditConnection, _, cx| {
                if let Some(id) = shell.saved.as_ref().map(|s| s.id) {
                    Self::show_launcher(Ask::Edit(id), cx);
                }
            }))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dev_edit_now(window, cx);
        self.open_pending(window, cx);
        if self.has_waiting() {
            cx.defer_in(window, Self::open_waiting);
        }
        let palette = theme::palette(cx);
        self.note_place(cx);
        self.leave_room_for_bars(palette, cx);
        if self.misfit.is_some() && !self.finding && !self.focus.is_focused(window) {
            // Nothing is typed into a tab the page covers.
            window.focus(&self.focus, cx);
        }
        let (surface, page) = self.what_to_draw(cx);
        let waiting = self.keyboard_of_undrawn(surface, page.as_ref(), window, cx);
        let panel = self.panel_width(window);
        self.fit_reader(panel, cx);
        let work = self.work_area(page, panel, palette, cx);
        let full = surface == Surface::Dashboards && self.dashboards.view.read(cx).is_full();
        Self::moving_actions(div(), cx)
            .ui()
            .track_focus(&self.focus)
            .on_action(cx.listener(|shell, _: &NewTab, window, cx| {
                shell.new_tab("", window, cx);
            }))
            .on_action(cx.listener(|shell, _: &CloseTab, window, cx| {
                // ⌘W on a full page goes back to Work; it never closes a tab
                // that isn't in view.
                if shell.off_work() {
                    shell.show_tab(shell.active, window, cx);
                } else {
                    shell.ask_close(shell.active, window, cx);
                }
            }))
            .on_action(cx.listener(|shell, _: &ReopenTab, window, cx| {
                shell.reopen_tab(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &NextTab, window, cx| {
                if shell.step_dashboard(true, cx) {
                    return;
                }
                let next = shell.tab_along(1);
                shell.show_tab(next, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &PreviousTab, window, cx| {
                if shell.step_dashboard(false, cx) {
                    return;
                }
                let previous = shell.tab_along(-1);
                shell.show_tab(previous, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &ToggleList, _, cx| shell.toggle_list(cx)))
            .on_action(|_: &ToggleAppearance, _, cx| theme::toggle(cx))
            .on_action(cx.listener(|shell, _: &GoToObject, window, cx| {
                shell.go_to_object("", window, cx);
            }))
            .on_action(cx.listener(|shell, _: &crate::CloseWindow, window, cx| {
                shell.close_window(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &Commands, window, cx| {
                shell.find("", Mode::Commands, window, cx);
            }))
            .on_action(cx.listener(|shell, what: &MarkEvent, window, cx| {
                shell.mark_event(*what, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &Cancel, _, cx| {
                if let (Some(connection), Some(tab)) = (shell.link.connection(), shell.active_tab())
                {
                    tab.live().read(cx).cancel(connection, cx);
                }
            }))
            .on_mouse_move(cx.listener(|shell, event: &MouseMoveEvent, window, cx| {
                shell.drag_divider(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    if shell.dragging {
                        shell.dragging = false;
                        cx.notify();
                    }
                }),
            )
            .map(|root| self.saving_actions(root, window, cx))
            .map(|root| Self::assistant_actions(root, cx))
            .map(|root| Self::place_actions(root, cx))
            .size_full()
            .flex()
            .flex_col()
            .body()
            .when(!full, |d| d.child(self.title_bar(window, palette, cx)))
            .children(self.offline_bar(palette, cx))
            .child(self.middle(surface, work, palette, cx))
            .children(waiting.map(|keyboard| div().track_focus(&keyboard)))
            .when(!full, |d| d.child(self.status_bar(palette, cx)))
            .child(self.peek.clone())
            .relative()
            .map(|d| self.overlays(d, cx))
    }
}

/// Kinds with a screen of their own, besides tables.
const fn has_screen(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::View
            | ObjectKind::MaterializedView
            | ObjectKind::Function
            | ObjectKind::Aggregate
            | ObjectKind::Sequence
            | ObjectKind::Type
            | ObjectKind::Trigger
            | ObjectKind::Index
            | ObjectKind::Event
    )
}

#[cfg(test)]
#[cfg(feature = "server-tests")]
mod window_tests;

/// A kind of object's icon and colour, as its tab shows it.
fn kind_mark(kind: ObjectKind, palette: &Palette) -> (Icon, u32) {
    let kinds = &palette.kinds;
    match kind {
        ObjectKind::Table => (Icon::Table, kinds.table),
        ObjectKind::View => (Icon::View, kinds.view),
        ObjectKind::MaterializedView => (Icon::Stack, kinds.view),
        ObjectKind::Function
        | ObjectKind::Aggregate
        | ObjectKind::EventTrigger
        | ObjectKind::Trigger => (Icon::Function, kinds.function),
        ObjectKind::Index => (Icon::Hash, kinds.table),
        ObjectKind::Event => (Icon::Calendar, kinds.function),
        ObjectKind::Sequence => (Icon::Sequence, kinds.sequence),
        ObjectKind::Type => (Icon::Type, kinds.type_),
        ObjectKind::ForeignTable => (Icon::Table, kinds.foreign),
        _ => (Icon::Database, kinds.foreign),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_divider_follows_the_mouse_inside_its_range() {
        assert!((split_at(150.0, 100.0, 200.0) - 0.5).abs() < f32::EPSILON);
        assert!((split_at(0.0, 100.0, 200.0) - SPLIT_RANGE.0).abs() < f32::EPSILON);
        assert!((split_at(900.0, 100.0, 200.0) - SPLIT_RANGE.1).abs() < f32::EPSILON);
        // A window too short to have a work area keeps the default.
        assert!((split_at(50.0, 100.0, 100.0) - SPLIT).abs() < f32::EPSILON);
        assert!((split_at(f32::NAN, 100.0, 200.0) - SPLIT).abs() < f32::EPSILON);
    }
}
