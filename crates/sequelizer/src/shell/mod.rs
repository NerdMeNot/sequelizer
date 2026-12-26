//! The window, as the design's anatomy board lays it out: the title bar,
//! the section rail and its list, query tabs over the work surface, and the
//! status bar. The assistant dock and the bottom panel's other views come
//! with their screens.

mod arrived;
mod assistant;
mod batch;
mod beside;
mod came;
mod carried;
mod changed;
mod chrome;
mod columns;
mod comments;
mod compare;
mod conversations;
mod dashboards;
mod database;
mod events;
mod explorer;
mod export_rows;
mod filters;
mod finder;
mod flat;
mod grouping;
mod history;
mod import;
mod lake;
mod left_off;
mod links;
mod meaning;
mod misfit;
mod monitor;
mod moving;
mod object;
mod optimise;
mod peek;
mod places;
mod plan;
mod profile;
mod query_chart;
mod questions;
mod reader;
mod reshape;
mod run_bar;
mod saved;
mod schema;
mod sections;
mod table;
mod trail;
mod txn;
mod uses;
mod value;
mod watch;
mod whole;
mod why;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{
    AnyView, App, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton,
    MouseMoveEvent, ParentElement, Render, SharedString, Styled, Subscription, Task, Window,
    actions, div, prelude::*, px,
};
use sequelizer_context::Catalog;
use sequelizer_engine::plan::Explain;
use sequelizer_engine::{Capabilities, ConnectProblem, Dialect, Engine, ObjectKind, Surface};
use sequelizer_pg::Tls;
use sequelizer_store::{Environment, SavedConnection, Scope};

use crate::Cancel;
use crate::ai_switch;
use crate::assets::Icon;
use crate::charts::events::MarkEvent;
use crate::connect::{Ask, plainly};
use crate::db::{Connection, Credentials, Password, Target, reads_into};
use crate::editor::{EditorEvent, Source, SqlEditor};
use crate::frame::{Closing, PageEvent};
use crate::grid::{ResultEvent, ResultGrid};
use crate::io::Io;
use crate::local::Local;
use crate::motion::{Held, draw_again};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette, size};
use crate::windows::{self, Opening, Then};
use arrived::{ArrivedEvent, ArrivedView};
use assistant::about::{About, Origin};
use assistant::converse::{ConverseEvent, ConverseView};
use assistant::edit::{EditEvent, InlineEdit};
use assistant::{Assistant, AssistantEvent, Chip, Place};
use batch::{Batch, Queued};
use changed::{Changed, ChangedView, Look, Said};
use conversations::{ConversationEvent, ConversationList};
use database::{DatabaseEvent, DatabaseView};
use explorer::{Explorer, ExplorerEvent};
use export_rows::{Closed, ExportRows};
use finder::{Finder, FinderEvent, Mode};
use history::{HistoryEvent, HistoryList, HistoryPreview, PreviewEvent};
use import::{Import, ImportInto};
use meaning::table::TableMeaningEvent;
use meaning::{Meaning, MeaningEvent};
use object::{ObjectEvent, ObjectView};
use peek::{Body, PeekEvent, PeekView, Plan};
use plan::{PlanEvent, PlanView};
use saved::{SaveSheet, SavedEvent, SavedList, SheetEvent};
use sections::{QueryList, Section};
use table::{TableEvent, TableView};
use txn::Txn;
use whole::{CellAt, How};

pub use explorer::bind_keys as bind_explorer_keys;
pub use filters::bind_keys as bind_filter_keys;
pub use finder::bind_keys as bind_finder_keys;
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
        NextTab,
        PreviousTab,
        ToggleList,
        ToggleAppearance,
        GoToObject,
        Commands,
        SaveSql,
        SaveSqlAs,
        ShowSaved,
        ShowDatabase,
        ShowChanged,
        ToggleAssistant,
        EditWithAi,
        ShowHistory,
        ShowExplorer,
        ShowQuery,
        ShowConverse,
        NewConversation,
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

/// What the window shows on its right, beside the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dock {
    Hidden,
    Assistant,
}

impl Dock {
    /// `SEQUELIZER_DEV_ASSIST=1` starts with the assistant open.
    fn at_start() -> Self {
        if std::env::var_os("SEQUELIZER_DEV_ASSIST").is_some() {
            Self::Assistant
        } else {
            Self::Hidden
        }
    }
}

/// The window's shortcuts. They work wherever focus is in the window.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-n", NewConversation, None),
        KeyBinding::new("cmd-[", GoBack, None),
        KeyBinding::new("cmd-]", GoForward, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("cmd-shift-]", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, None),
        KeyBinding::new("cmd-shift-[", PreviousTab, None),
        KeyBinding::new("cmd-b", ToggleList, None),
        KeyBinding::new("cmd-i", ToggleAssistant, None),
        KeyBinding::new("cmd-shift-i", EditWithAi, None),
        KeyBinding::new("ctrl-cmd-down", NextEnvironment, None),
        KeyBinding::new("ctrl-cmd-up", PreviousEnvironment, None),
        KeyBinding::new("cmd-o", GoToObject, None),
        KeyBinding::new("cmd-p", GoToObject, None),
        KeyBinding::new("cmd-k", Commands, None),
        KeyBinding::new("cmd-s", SaveSql, None),
        KeyBinding::new("cmd-shift-s", SaveSqlAs, None),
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
    dock: Dock,
    /// The inline edit open over a tab's editor: the tab's number.
    editing: Option<(u32, Entity<InlineEdit>, Subscription)>,
    /// `SEQUELIZER_DEV_EDIT_AI`'s instruction, waiting for the next frame.
    dev_edit: Option<String>,
    _assistant_events: Subscription,
    /// The hold on the connection: getting it back once it drops, and its
    /// card over the status bar.
    moving: moving::Moving,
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
    running: Option<(Box<str>, Option<usize>)>,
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
    /// The saved SQL the tab holds, once saved or opened from Saved: ⌘S
    /// saves it again under its name, the tab's title.
    saved: Option<i64>,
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
                    shell.editing.is_none() && std::env::var_os("SEQUELIZER_DEV_FIX").is_some()
                }) {
                    let words = format!("Fix this error: {message}");
                    cx.defer_in(window, move |shell, window, cx| {
                        shell.fix_error(&words, window, cx);
                    });
                }
            }
            // The header's summary of the result changed, or the
            // pending edits the status bar counts.
            ResultEvent::Changed | ResultEvent::Edited => {
                shell.reader_follows(cx);
                cx.notify();
            }
            ResultEvent::Picked => shell.reader_follows(cx),
            ResultEvent::Beside => shell.toggle_reader(window, cx),
            ResultEvent::Find => shell.find_in_value(window, cx),
            // A table's view says why, and reviews its edits.
            ResultEvent::CannotEdit { .. } | ResultEvent::Review => {}
            ResultEvent::ExplainError => {
                shell.ask_assistant("Explain this error", window, cx);
            }
            ResultEvent::Meaning(table, column) => {
                shell.edit_meaning(table, column, window, cx);
            }
            ResultEvent::FixError(words) => shell.fix_error(words, window, cx),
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

/// The first table of an empty database, for the person to change and run.
const FIRST_TABLE: &str = "CREATE TABLE public.new_table (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
";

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
            Shown::Changed(_) | Shown::Schema(_) => {}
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

impl Link {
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

/// `SEQUELIZER_DEV_PG=host:port:user:database[:tls]`: a connection to open
/// at start, for development. `tls` is `off`, `require` or `verify` (the
/// default). The password is the Keychain's, under the account `dev`;
/// `SEQUELIZER_DEV_PASSWORD` overrides it for one run.
pub fn dev_target() -> Option<(Target, Password)> {
    let spec = std::env::var("SEQUELIZER_DEV_PG").ok()?;
    let mut parts = spec.split(':');
    let (host, port, user, database) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let tls = match parts.next() {
        Some("off") => Tls::Off,
        Some("require") => Tls::Require,
        _ => Tls::VerifyFull,
    };
    let target = Target {
        host: host.into(),
        port: port.parse().ok()?,
        user: user.into(),
        database: database.into(),
        lake: None,
        keys: None,
        file: None,
        tls,
        route: None,
        trusted_hosts: Box::default(),
        tls_files: crate::db::TlsCopies::default(),
    };
    // SEQUELIZER_DEV_PASSWORD: empty for none; with SEQUELIZER_DEV_REMEMBER
    // set, stored in the Keychain once the server accepts it.
    let password = match std::env::var("SEQUELIZER_DEV_PASSWORD") {
        Err(_) => Password::Keychain("dev".into()),
        Ok(p) if p.is_empty() => Password::None,
        Ok(p) if std::env::var_os("SEQUELIZER_DEV_REMEMBER").is_some() => Password::Remember {
            account: "dev".into(),
            password: p.into(),
        },
        Ok(p) => Password::Given(p.into()),
    };
    Some((target, password))
}

/// `SEQUELIZER_DEV_ENV=<environment>`: marks an unsaved connection, for
/// screenshots. For development, never in normal use.
fn dev_environment() -> Option<Environment> {
    std::env::var("SEQUELIZER_DEV_ENV")
        .ok()
        .and_then(|name| Environment::starting(&name))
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
            dock: Dock::at_start(),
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
            optimise,
            monitor,
            lake: lake::window::LakeHold::new(window, cx),
            conversations,
            _conversation_events: conversation_events,
            preview,
            _preview_events: preview_events,
            explorer,
            _explorer_events: explorer_events,
            // `SEQUELIZER_DEV_SIDE=saved|history`: the list Query shows first.
            query_list: match std::env::var("SEQUELIZER_DEV_SIDE").as_deref() {
                Ok("history") => QueryList::History,
                _ => QueryList::Saved,
            },
            saved_sql,
            _saved_events: saved_events,
            exporting: None,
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

    /// What the window opens with; `new`: saved just now.
    fn begin(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.start_watch(window, cx);
        // A saved connection opens on its database's own page, the editor
        // a ⌘T away. One that isn't saved, and `SEQUELIZER_DEV_RUN`, which
        // types into the first tab, open on the editor.
        let typed = std::env::var_os("SEQUELIZER_DEV_RUN").is_some();
        if self.saved.is_some() && !typed {
            self.open_arrived(new, window, cx);
            self.ask_left_off(window, cx);
            cx.on_release(|kept, cx| kept.keep_tabs(cx)).detach();
        } else {
            self.new_tab("", window, cx);
        }
    }

    /// The connection the window opens on: connecting now, or already
    /// open; and the saved connection it is, if it is one.
    fn link_of(
        opening: Opening,
        lists: Lists<'_>,
        cx: &mut Context<Self>,
    ) -> (Link, Option<SavedConnection>, Option<bool>) {
        match opening {
            Opening::Connect {
                target,
                credentials,
                label,
                saved,
            } => (
                Self::connect(
                    *target,
                    *credentials,
                    label,
                    saved.as_ref().map(|s| s.id),
                    cx,
                ),
                saved,
                None,
            ),
            Opening::Open {
                saved,
                connection,
                new,
            } => {
                Self::opened(&connection, &saved.name, Some(saved.id), lists, cx);
                (
                    Link::Open {
                        // The window's own copy of the name.
                        label: saved.name.clone(),
                        connection,
                    },
                    Some(saved),
                    Some(new),
                )
            }
            Opening::Offline { saved } => {
                let link = Link::Offline {
                    // The window's own copy of the name.
                    label: saved.name.clone(),
                    why: None,
                    target: windows::target_of(&saved),
                };
                let (_, saved_sql, history) = lists;
                let Scope {
                    connection,
                    database,
                } = link.scope();
                saved_sql.update(cx, |list, cx| list.load(connection, database, cx));
                history.update(cx, |list, cx| list.load(connection, database, cx));
                (link, Some(saved), None)
            }
        }
    }

    // ---- Tabs ----

    /// Whether an open query is called "Query `nth`".
    fn is_nth_taken(&self, nth: u32) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.title.is_none() && tab.reads.is_none() && tab.nth == nth)
    }

    /// The lowest number no open query is called by. Tables and named
    /// queries take none.
    fn lowest_free(&self) -> u32 {
        (1..=u32::MAX)
            .find(|nth| !self.is_nth_taken(*nth))
            .unwrap_or(u32::MAX)
    }

    /// The tables are read: the queries that ran before that are called
    /// after theirs.
    fn call_early_ones(&mut self, cx: &mut Context<Self>) {
        for (number, sql) in std::mem::take(&mut self.ran_early) {
            if let Some(at) = self.tab_index(number) {
                self.call_after(at, &sql);
            }
        }
        self.refresh_tray(cx);
        self.note_tabs(cx);
        cx.notify();
    }

    /// Calls a query without a name after the tables `sql`, which it just
    /// ran, reads. One that reads none stays as it is called. Two on the
    /// same tables are told apart: "flights", "flights 2".
    fn call_after(&mut self, index: usize, sql: &str) {
        let path: Vec<&str> = self.source.search_path.iter().map(|s| &**s).collect();
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.title.is_some() || tab.object.is_some() {
            return;
        }
        let Some(called) =
            sequelizer_sql::called_after(self.source.dialect, sql, &self.source.catalog, &path)
        else {
            return;
        };
        let is_still = tab.reads.as_ref().is_some_and(|now| {
            now.strip_prefix(&*called).is_some_and(|rest| {
                rest.is_empty()
                    || rest
                        .strip_prefix(' ')
                        .is_some_and(|nth| nth.parse::<u32>().is_ok())
            })
        });
        if is_still {
            return;
        }
        let is_taken = |name: &str| {
            let mut others = self.tabs.iter().enumerate().filter(|(at, _)| *at != index);
            others.any(|(_, tab)| tab.object.is_none() && *tab.name() == *name)
        };
        let name = if is_taken(&called) {
            (2..=u32::MAX)
                .map(|nth| format!("{called} {nth}"))
                .find(|name| !is_taken(name))
                .unwrap_or(called)
        } else {
            called
        };
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.reads = Some(name.into());
        }
    }

    /// Opens a query tab holding `text` after the others, and shows it.
    pub fn new_tab(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.next_tab;
        self.next_tab += 1;
        let nth = self.lowest_free();
        // Each editor holds the source; the catalog in it is shared.
        let source = self.source.clone();
        let ai = self.ai_on(cx);
        let window_of = cx.weak_entity();
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::new(text, cx);
            editor.set_means(Box::new(move |table, cx| {
                window_of.upgrade()?.read(cx).means(table, cx)
            }));
            editor.set_hint(ai.then_some(AI_HINT), cx);
            editor.set_source(source, cx);
            editor
        });
        let results = new_grid(cx);
        results.update(cx, |results, _| results.offer_fix(ai));
        let run = cx.subscribe_in(
            &editor,
            window,
            move |shell, editor, event: &EditorEvent, window, cx| match event {
                // Plain words are written as SQL in their place.
                EditorEvent::Run(_) if shell.writes_here(editor, cx) => {
                    // The bar open already is writing them.
                    if shell.editing.is_none() {
                        shell.edit_with_ai(window, cx);
                    }
                }
                EditorEvent::Run(range) => {
                    shell.run(number, editor, std::slice::from_ref(range), cx);
                }
                EditorEvent::RunAll(ranges) => shell.run(number, editor, ranges, cx),
                EditorEvent::Explain(range, how) => {
                    shell.explain(number, editor, range.clone(), *how, cx);
                }
                EditorEvent::Edited => {
                    if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.number == number) {
                        tab.hold_against_question(editor.read(cx));
                    }
                    shell.keep_if_preview(number, cx);
                    shell.refresh_tray(cx);
                    shell.note_tabs(cx);
                }
            },
        );
        let finished = watch_grid(number, 0, &results, window, cx);
        let plan = cx.new(|_| PlanView::new());
        let confirm = cx.subscribe_in(&plan, window, |_, plan, event, window, cx| match event {
            PlanEvent::ConfirmRun => confirm_run(plan, window, cx),
        });
        // An entity handle is a cheap reference.
        let drawn = results.clone();
        let chart = cx.new(|cx| query_chart::QueryChart::new(drawn, cx));
        // The status bar shows the cursor's line and column.
        let moved = cx.observe(&editor, |_, _, cx| cx.notify());
        self.tabs.push(QueryTab {
            number,
            nth,
            title: None,
            reads: None,
            preview: false,
            editor,
            results,
            more: Vec::new(),
            batch: Batch::default(),
            running: None,
            last: None,
            split: SPLIT,
            panel: Panel::Result(0),
            object: None,
            chart,
            plan,
            saved: None,
            question: None,
            arrived: None,
            came: None,
            made_for: None,
            from: None,
            ends: None,
            comments: None,
            check: None,
            waiting: None,
            seen: 0,
            _events: [run, finished, moved, confirm],
        });
        self.show_tab(self.tabs.len() - 1, window, cx);
    }

    /// Shows the tab at `index` and puts the cursor in its editor. The
    /// connection screen, if open, gives way.
    fn show_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        match &tab.object {
            Some(object) => object.focus(window, cx),
            None => tab.editor.read(cx).focus_handle(cx).focus(window, cx),
        }
        // A tab is Work's: showing one leaves a full page.
        if self.surface != Surface::Work {
            self.read_uses(cx);
        }
        self.surface = Surface::Work;
        self.active = index;
        self.shows += 1;
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.seen = self.shows;
        }
        self.refresh_tray(cx);
        self.note_tabs(cx);
        self.reader_follows(cx);
        cx.notify();
    }

    /// Closes the tab at `index`; closing the last one closes the window.
    /// A result still reading from the server gives its cursor back first.
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            // Closed on purpose: not brought back. (Staying after all, the
            // next change keeps the tabs again.)
            if matches!(self.keeping, left_off::Keeping::On { .. }) {
                self.keeping = left_off::Keeping::Emptied;
            }
            self.close_window(window, cx);
            return;
        }
        let tab = self.tabs.remove(index);
        // Its inline edit goes with it: the bar lives in its editor.
        if self
            .editing
            .as_ref()
            .is_some_and(|(number, _, _)| *number == tab.number)
        {
            self.editing = None;
        }
        if self.cursor_owner == Some(tab.number) {
            self.cursor_owner = None;
            for grid in tab.grids() {
                grid.update(cx, |results, cx| results.close(cx));
            }
        }
        if index != self.active {
            let active = self.active - usize::from(index < self.active);
            self.show_tab(active, window, cx);
            return;
        }
        // Its neighbour in the same section, else the tab seen last.
        let section = tab.section();
        let next = self.tabs_of(section).find(|(at, _)| *at >= index);
        let beside = next.or_else(|| self.tabs_of(section).last());
        let seen = || self.tabs.iter().enumerate().max_by_key(|(_, tab)| tab.seen);
        if let Some(at) = beside.or_else(seen).map(|(at, _)| at) {
            self.show_tab(at, window, cx);
        }
    }

    fn tab_index(&self, number: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.number == number)
    }

    fn active_tab(&self) -> Option<&QueryTab> {
        self.tabs.get(self.active)
    }

    // ---- The connection ----

    /// Shows the Connections window, asked to show `ask`.
    fn show_launcher(ask: Ask, cx: &mut Context<Self>) {
        windows::show_launcher(ask, cx);
    }

    /// The connection's environment, when it is a saved one; it decides
    /// the colour the window is marked with.
    fn environment(&self) -> Option<&Environment> {
        self.saved
            .as_ref()
            .map(|saved| &saved.environment)
            .or(self.dev_environment.as_ref())
    }

    /// Whether the window's connection is protected. Unknown is not: an
    /// unsaved connection marked by nothing asks nothing extra.
    fn protected(&self) -> bool {
        self.environment().is_some_and(Environment::is_protected)
    }

    fn connect(
        target: Target,
        credentials: Credentials,
        label: Box<str>,
        saved: Option<i64>,
        cx: &Context<Self>,
    ) -> Link {
        // Kept to connect with again, if this attempt fails.
        let kept = target.clone();
        // Its bastion's trusted keys and its TLS files, as they are now.
        let ready = windows::prepared(target, cx);
        let task = cx.spawn(async move |this, cx| {
            let target = ready.await;
            let opening = cx.update(|cx| Connection::open(cx.global::<Io>(), target, credentials));
            let opened = opening.await;
            this.update(cx, |shell, cx| {
                // Superseded by another connect in the meantime.
                let (label, saved, target) = match &shell.link {
                    Link::Connecting {
                        label,
                        saved,
                        target,
                        ..
                    } => (label.clone(), *saved, target.clone()),
                    _ => return,
                };
                shell.cursor_owner = None;
                // A new connection: whatever was open on the old one ended.
                shell.txn.ended();
                // ⌘P's results point into the old database's listing.
                shell.finding = false;
                shell.link = match opened {
                    Ok(connection) => {
                        shell.asked = None;
                        shell.moving.offline = false;
                        let lists = (&shell.explorer, &shell.saved_sql, &shell.history);
                        Self::opened(&connection, &label, saved, lists, cx);
                        shell.moving.since = Some(SystemTime::now());
                        // Open tables are read again from the new database.
                        for tab in &mut shell.tabs {
                            if let Some(object) = &tab.object {
                                object.reload(&connection, cx);
                            }
                        }
                        Link::Open {
                            label,
                            connection: Box::new(connection),
                        }
                    }
                    Err(error) => {
                        shell.explorer.update(cx, Explorer::clear);
                        let problem = error.connect_problem();
                        // The password is asked for in the bar, only
                        // where that is what is missing.
                        shell.asked = matches!(
                            problem,
                            ConnectProblem::PasswordNeeded | ConnectProblem::PasswordRefused
                        )
                        .then(|| shell.password_field(cx))
                        .flatten();
                        let why = plainly(problem, &target, &error.to_string());
                        Link::Offline {
                            label,
                            why: Some(why.into()),
                            target,
                        }
                    }
                };
                shell.watch_anew(cx);
                shell.changes_anew(cx);
                shell.place_sections(cx);
                shell.place_meaning(cx);
                // Converse, if shown, lists this connection's conversations.
                if shell.converse_shown() {
                    shell.load_conversations(cx);
                }
                shell.dev_connected(cx);
                cx.notify();
            })
            .ok();
        });
        Link::Connecting {
            label,
            saved,
            target: kept,
            _task: task,
        }
    }

    /// A window that came connected, from its card in Connections, does
    /// what one that connects by itself does once it has.
    fn already_connected(&mut self, cx: &mut Context<Self>) {
        if self.link.connection().is_some() {
            self.moving.since = Some(SystemTime::now());
            self.changes_anew(cx);
            self.dev_connected(cx);
        }
    }

    /// What the development switches do as soon as a window is connected,
    /// whichever way it was. Never in normal use.
    fn dev_connected(&mut self, cx: &mut Context<Self>) {
        self.dev_run("SEQUELIZER_DEV_RUN", cx);
        // `SEQUELIZER_DEV_CARD=1`: the status bar's connection card.
        if std::env::var_os("SEQUELIZER_DEV_CARD").is_some() && self.moving.card.is_none() {
            self.toggle_card(cx);
        }
    }

    /// `SEQUELIZER_DEV_RUN`: a statement put in the active tab's editor
    /// and run at once, the way Cmd-Enter would, for the grid bench and for
    /// trying results without typing. `SEQUELIZER_DEV_RUN2`: once that
    /// finishes, a second tab runs this one on the same connection.
    fn dev_run(&self, variable: &str, cx: &mut Context<Self>) {
        let (Some(_), Some(tab), Ok(sql)) = (
            self.link.connection(),
            self.active_tab(),
            std::env::var(variable),
        ) else {
            return;
        };
        // `SEQUELIZER_DEV_RUN_ALL=1` runs every statement, as ⌘⇧↵ does.
        let all = std::env::var_os("SEQUELIZER_DEV_RUN_ALL").is_some();
        // `SEQUELIZER_DEV_EXPLAIN=plan|run` plans it instead, as ⌘E or ⌘⇧E.
        let explain = match std::env::var("SEQUELIZER_DEV_EXPLAIN").as_deref() {
            Ok("plan") => Some(Explain::Plan),
            Ok("run") => Some(Explain::Run),
            _ => None,
        };
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(&sql, cx);
            if let Some(how) = explain {
                editor.explain(how, cx);
            } else if all {
                editor.run_all(cx);
            } else {
                editor.run_statement(cx);
            }
        });
    }

    /// A connection opened: the explorer reads its objects, completion its
    /// catalog, and the Connections window learns its version.
    fn opened(
        connection: &Connection,
        label: &str,
        saved: Option<i64>,
        (explorer, saved_sql, history): Lists<'_>,
        cx: &mut Context<Self>,
    ) {
        Self::watch_ended(connection, cx);
        explorer.update(cx, |explorer, cx| explorer.load(connection, label, cx));
        let database = connection.database();
        saved_sql.update(cx, |list, cx| list.load(label, database, cx));
        history.update(cx, |list, cx| list.load(label, database, cx));
        Self::load_catalog(connection, label, cx);
        if let Some(id) = saved {
            record_opened(id, connection, cx);
        }
    }

    /// Completion moves from the sample to the real catalog once it is
    /// read, in every tab, and the explorer peeks from it. The store
    /// compares it with the one it cached for `label`'s database and keeps
    /// what changed.
    fn load_catalog(connection: &Connection, label: &str, cx: &Context<Self>) {
        let dialect = connection.capabilities().dialect;
        let home = dialect.home_schema();
        let reading = connection.catalog();
        // The store job's own copies: it runs on the store's thread.
        let (label, database): (Box<str>, Box<str>) = (label.into(), connection.database().into());
        cx.spawn(async move |shell, cx| {
            // Without the catalog, completion keeps the sample; the
            // assistant is told, so it doesn't take the database for empty.
            let (fingerprint, catalog) = match reading.await {
                Ok(read) => read,
                Err(error) => {
                    shell
                        .update(cx, |shell, cx| {
                            shell.assistant.update(cx, |assistant, cx| {
                                assistant.catalog_failed(&error.to_string(), cx);
                            });
                            shell.tables_read(cx);
                        })
                        .ok();
                    return;
                }
            };
            let catalog = Arc::new(catalog);
            let kept = Arc::clone(&catalog);
            shell
                .update(cx, |shell, _| {
                    shell.look.read(&fingerprint);
                    // Its numbers may name something else by now.
                    shell.origins.clear();
                })
                .ok();
            let noting = cx.update(|cx| {
                cx.global::<Local>().ask(move |store| {
                    let scope = Scope {
                        connection: &label,
                        database: &database,
                    };
                    // A failure only costs what is said to have changed.
                    let found = store
                        .note_catalog(scope, &fingerprint, &kept, SystemTime::now())
                        .unwrap_or_default();
                    let unseen = store.unseen_changes(scope).unwrap_or_default();
                    (found, unseen.map(|unseen| Said::of(unseen, &kept, home)))
                })
            });
            shell
                .update(cx, |shell, cx| {
                    shell.explorer.update(cx, |explorer, cx| {
                        explorer.set_catalog(Arc::clone(&catalog), cx);
                    });
                    shell.look_for_group(&catalog, cx);
                    shell.look_for_misfit(&catalog, cx);
                    shell.assistant.update(cx, |assistant, cx| {
                        assistant.set_catalog(Arc::clone(&catalog), cx);
                    });
                    shell.tables_read(cx);
                    if let Some(meaning) = &shell.meaning {
                        meaning
                            .view
                            .update(cx, |view, cx| view.set_catalog(Arc::clone(&catalog), cx));
                    }
                    shell.dev_ask(cx);
                    // ⌘P, if open, can find columns now.
                    shell.finder.update(cx, Finder::refresh);
                    shell.source = Source {
                        dialect,
                        catalog,
                        search_path: vec![dialect.home_schema().into()],
                    };
                    shell.call_early_ones(cx);
                    shell.questions_source(cx);
                    shell.read_uses(cx);
                    for tab in &shell.tabs {
                        // Each editor holds the source; the catalog is shared.
                        let source = shell.source.clone();
                        tab.editor
                            .update(cx, |editor, cx| editor.set_source(source, cx));
                        // `SEQUELIZER_DEV_SUGGEST=<text>` types it into a
                        // blank query, its completion list open.
                        if let Ok(text) = std::env::var("SEQUELIZER_DEV_SUGGEST")
                            && tab.object.is_none()
                            && tab.editor.read(cx).slice(0..1).is_empty()
                        {
                            tab.editor
                                .update(cx, |editor, cx| editor.dev_suggest(&text, cx));
                        }
                    }
                })
                .ok();
            let Some((found, unseen)) = noting.await else {
                return;
            };
            shell
                .update(cx, |shell, cx| shell.changes_noted(&found, unseen, cx))
                .ok();
        })
        .detach();
    }

    // ---- The explorer ----

    fn explored(&mut self, event: &ExplorerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ExplorerEvent::Open {
                schema,
                name,
                kind,
                keep,
                beside,
            } => self.open_object(schema, name, *kind, *keep, *beside, window, cx),
            ExplorerEvent::Query(sql) => self.new_tab(sql, window, cx),
            ExplorerEvent::Refresh => self.read_structure(cx),
            ExplorerEvent::Changed => self.open_changed(window, cx),
            ExplorerEvent::Kept(what) => self.open_kept(*what, window, cx),
            ExplorerEvent::Database(database) => self.switch_database(database, cx),
            ExplorerEvent::Environments => self.open_database(window, cx),
            ExplorerEvent::Known => self.show_page(window, cx),
            ExplorerEvent::About(schema) => self.open_schema(schema, window, cx),
            ExplorerEvent::Places => self.toggle_places(cx),
            ExplorerEvent::Find(text) => {
                // `SEQUELIZER_DEV_COMMANDS=1` opens ⌘K instead, for screenshots.
                let mode = if std::env::var_os("SEQUELIZER_DEV_COMMANDS").is_some() {
                    Mode::Commands
                } else {
                    Mode::Go
                };
                self.find(text, mode, window, cx);
            }
        }
    }

    /// Opens an object as the explorer asks: what opening it runs goes in
    /// the preview tab (or a tab of its own) and runs, so the person sees
    /// the statement as well as its rows.
    #[expect(
        clippy::too_many_arguments,
        reason = "the explorer's request, unpacked"
    )]
    fn open_object(
        &mut self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        keep: bool,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        // A kind with a screen opens even with no statement (a type).
        if !has_screen(kind) && connection.open_sql(schema, name, kind).is_none() {
            return;
        }
        // One tab an object: opened again, it is gone back to as it is.
        if let Some(index) = self.object_tab((schema, name, kind), cx) {
            self.show_tab(index, window, cx);
            if let Some(tab) = self.tabs.get_mut(index) {
                tab.preview &= !keep && !beside;
            }
            return;
        }
        let reused = (!beside)
            .then(|| self.tabs.iter().position(|tab| tab.preview))
            .flatten();
        let index = if let Some(index) = reused {
            self.show_tab(index, window, cx);
            index
        } else {
            self.new_tab("", window, cx);
            self.tabs.len().saturating_sub(1)
        };
        self.fill_object(index, schema, name, kind, window, cx);
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.preview = !keep && !beside;
        }
    }

    /// The tab that shows this object, or will once it is
    /// looked at.
    fn object_tab(&self, object: (&str, &str, ObjectKind), cx: &App) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.shows_object(cx).is_some_and(|shown| shown == object))
    }

    /// Shows object `schema.name` in the tab at `index`, reading it now.
    fn fill_object(
        &mut self,
        index: usize,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        let screen = has_screen(kind);
        let Some(sql) = connection
            .open_sql(schema, name, kind)
            .or_else(|| screen.then(String::new))
        else {
            return;
        };
        // The tab's own copy of the name, for its title.
        let title = SharedString::from(name.to_owned());
        let object = if kind == ObjectKind::Table {
            self.table_view(schema, name, index, window, cx)
        } else if screen {
            self.object_view(schema, name, kind, index, window, cx)
        } else {
            None
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // A table's Data is read by its key once its details come; its
        // statement waits in the editor in case it has no key. Other
        // screens run nothing until the person asks.
        let run = object.is_none();
        tab.object = object;
        tab.title = Some(title);
        self.explorer
            .update(cx, |explorer, cx| explorer.opened(schema, name, kind, cx));
        // A tab brought back that never opened no longer waits.
        tab.waiting = None;
        tab.editor.update(cx, |editor, cx| {
            editor.replace_all(&sql, cx);
            if run {
                editor.run_statement(cx);
            }
        });
        // The tab shows the object only now.
        self.refresh_tray(cx);
        self.note_tabs(cx);
        cx.notify();
    }

    /// The view of table `schema.name` for the tab at `index`, reading its
    /// details now. Its Data is the tab's results.
    fn table_view(
        &self,
        schema: &str,
        name: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ObjectTab> {
        let (Link::Open { connection, .. }, Some(tab)) = (&self.link, self.tabs.get(index)) else {
            return None;
        };
        let opened = table::Opened {
            schema,
            name,
            // Entity handles are cheap references.
            grid: tab.results.clone(),
            // The editor holds the source; the catalog in it is shared.
            source: self.source.clone(),
            // Typed to commit edits on production.
            confirm: self.typed_name(),
            uses: Entity::clone(&self.uses),
            can: self.can(),
            saved: self.saved.as_ref().map(|saved| saved.id),
        };
        let view = cx.new(|cx| {
            let mut view = TableView::new(opened, window, cx);
            if let Some(hold) = &self.meaning {
                // Entity handles are cheap references.
                view.set_meaning(Entity::clone(&hold.view), cx);
            }
            view.load(connection, cx);
            view
        });
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, view, event: &TableEvent, window, cx| match event {
                TableEvent::Refresh => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.load(connection, cx));
                    }
                    if let Some(meaning) = &shell.meaning {
                        meaning.view.update(cx, Meaning::refresh);
                    }
                }
                TableEvent::Gone => shell.leave_gone(window, cx),
                TableEvent::ReadProfile => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.read_profile(connection, cx));
                    }
                }
                TableEvent::OpenSql(sql) => shell.new_tab(sql, window, cx),
                TableEvent::Lake(event) => shell.on_lake(event, window, cx),
                TableEvent::Keep => shell.save_table_as_question(view, window, cx),
                TableEvent::Question(id) => shell.show_question(*id, window, cx),
                TableEvent::Kept(what) => shell.open_kept(*what, window, cx),
                TableEvent::Open { schema, name } => {
                    shell.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                }
                TableEvent::Ask(column) => {
                    let name = view.read(cx).qualified();
                    shell.ask_about_column(&name, column.as_deref(), window, cx);
                }
                TableEvent::AskThis(words) => {
                    let name = view.read(cx).qualified();
                    shell.ask_about(Some(&name.to_string()), window, cx);
                    if shell.converse_shown() {
                        let assistant = Entity::clone(&shell.assistant);
                        assistant.update(cx, |assistant, cx| assistant.compose(words, cx));
                    }
                }
                TableEvent::Filtered => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.read_data(connection, cx));
                    }
                }
                TableEvent::Narrow => {
                    let assistant = shell.assistant.downgrade();
                    view.update(cx, |view, cx| view.narrow_by(assistant, window, cx));
                }
                TableEvent::Commit => shell.commit_edits(view, window, cx),
                TableEvent::Export => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.start_export(connection, window, cx));
                    }
                }
                TableEvent::Audit { what, outcome } => {
                    shell.audit(what, outcome, Surface::Work, cx);
                }
                TableEvent::History => shell.show_meaning_history(window, cx),
                TableEvent::Comments(name, comments) => {
                    // The tab keeps where it came from.
                    shell.open_comments(name.clone(), comments, window, cx);
                }
                TableEvent::Import(dialog) => shell.run_import(dialog, cx),
                TableEvent::Imported { schema, name } => {
                    shell.imported(schema, name, window, cx);
                }
                TableEvent::NoKey => shell
                    .run_own_statement(|shown| matches!(shown, Shown::Table(v) if v == view), cx),
            },
        );
        view.read(cx).focus_handle(cx).focus(window, cx);
        Some(ObjectTab {
            view: Shown::Table(view),
            _events: events,
        })
    }

    /// Runs the statement waiting in the editor of the tab showing what
    /// `is_shown` picks: its rows come through the server's cursor.
    fn run_own_statement(&self, is_shown: impl Fn(&Shown) -> bool, cx: &mut Context<Self>) {
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.object.as_ref().is_some_and(|o| is_shown(&o.view)));
        if let Some(tab) = tab {
            tab.editor.update(cx, |editor, cx| editor.run_statement(cx));
        }
    }

    /// Commits a table's reviewed edits. The connection holds one cursor,
    /// which committing ends: the tab reading from it stops reading.
    /// Keeps what the person did in the audit log: from a table view (a
    /// Work screen) or another section.
    fn audit(&self, what: &str, outcome: &str, surface: Surface, cx: &Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        // Copied into the job: the store's thread outlives this call.
        let (label, database): (Box<str>, Box<str>) = (label.clone(), connection.database().into());
        let (what, outcome): (Box<str>, Box<str>) = (what.into(), outcome.into());
        cx.global::<Local>().send(move |store| {
            let entry = sequelizer_store::Audit {
                scope: Scope {
                    connection: &label,
                    database: &database,
                },
                actor: sequelizer_store::Actor::Person,
                surface,
                sql: &what,
                question: None,
                approved_by: None,
                outcome: &outcome,
            };
            // What it records is already done (the file is written):
            // a failed write here can't undo or stop it.
            store.audit(&entry).ok();
        });
    }

    fn commit_edits(&mut self, view: &Entity<TableView>, window: &Window, cx: &mut Context<Self>) {
        let Some(connection) = self.link.connection() else {
            return;
        };
        if let Some(owner) = self.cursor_owner.take()
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        view.update(cx, |view, cx| view.commit(connection, window, cx));
    }

    /// The screen of a view, materialized view, function, sequence or
    /// type, for the tab at `index`, reading its details now. If it holds
    /// rows, its Data is the tab's results.
    fn object_view(
        &self,
        schema: &str,
        name: &str,
        kind: ObjectKind,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ObjectTab> {
        let (Link::Open { connection, .. }, Some(tab)) = (&self.link, self.tabs.get(index)) else {
            return None;
        };
        let opened = object::Opened {
            schema,
            name,
            kind,
            grid: kind.has_rows().then(|| tab.results.clone()),
            security_invoker: connection.capabilities().view_security_invoker,
            // The editor holds the source; the catalog in it is shared.
            source: self.source.clone(),
        };
        let view = cx.new(|cx| {
            let mut view = ObjectView::new(opened, cx);
            if let Some(hold) = &self.meaning {
                // Entity handles are cheap references.
                view.set_meaning(Entity::clone(&hold.view), cx);
            }
            view.load(connection, cx);
            view
        });
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, view, event: &ObjectEvent, window, cx| match event {
                ObjectEvent::Refresh => {
                    if let Some(connection) = shell.link.connection() {
                        view.update(cx, |view, cx| view.load(connection, cx));
                    }
                }
                ObjectEvent::Gone => shell.leave_gone(window, cx),
                ObjectEvent::Rows => shell
                    .run_own_statement(|shown| matches!(shown, Shown::Other(v) if v == view), cx),
                ObjectEvent::OpenSql(sql) => shell.new_tab(sql, window, cx),
                ObjectEvent::Open { schema, name, kind } => {
                    shell.open_object(schema, name, *kind, true, true, window, cx);
                }
                ObjectEvent::Ask => {
                    let name = view.read(cx).qualified();
                    shell.ask_about_column(&name, None, window, cx);
                }
                ObjectEvent::Meaning(asked) => {
                    let name = view.read(cx).qualified();
                    match asked {
                        TableMeaningEvent::History => shell.show_meaning_history(window, cx),
                        TableMeaningEvent::Ask(column) => {
                            shell.ask_about_column(&name, Some(column), window, cx);
                        }
                        // The tab keeps where it came from.
                        TableMeaningEvent::Comments(name, comments) => {
                            shell.open_comments(name.clone(), comments, window, cx);
                        }
                    }
                }
            },
        );
        view.read(cx).focus_handle(cx).focus(window, cx);
        Some(ObjectTab {
            view: Shown::Other(view),
            _events: events,
        })
    }

    /// The database's own page, as the window's first tab; `new` says what
    /// it was saved as. Still connecting, it is read once that is done, as
    /// every open tab is.
    fn open_arrived(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        let label = match &self.link {
            Link::Open { label, .. }
            | Link::Connecting { label, .. }
            | Link::Offline { label, .. } => {
                // The page's own copy.
                Box::clone(label)
            }
        };
        let opened = arrived::Opened {
            label,
            // The page's own copy, for what it was saved as.
            saved: self.saved.clone().map(|saved| (saved, new)),
        };
        let connection = self.link.connection();
        let view = cx.new(|cx| {
            let mut view = ArrivedView::new(opened, cx);
            if let Some(connection) = connection {
                view.load(connection, cx);
            }
            view
        });
        let events = cx.subscribe_in(&view, window, |shell, _, event, window, cx| {
            shell.arrived(event, window, cx);
        });
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(ObjectTab {
            view: Shown::Arrived(view),
            _events: events,
        });
        // Not the database's name: a table of it is often called the same.
        tab.title = Some("Overview".into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        self.place_meaning(cx);
        self.refresh_tray(cx);
        cx.notify();
    }

    /// The database's own page: its tab, or a new one once closed.
    fn show_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self
            .tabs
            .iter()
            .position(|tab| tab.object.as_ref().is_some_and(ObjectTab::is_arrived));
        match open {
            Some(index) => self.show_tab(index, window, cx),
            None => self.open_arrived(false, window, cx),
        }
    }

    /// From the tab of something dropped or renamed to the database's page,
    /// it and the list read again.
    fn leave_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_structure(cx);
        self.show_page(window, cx);
        self.reload_page(cx);
    }

    fn arrived(&mut self, event: &ArrivedEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ArrivedEvent::Ask => self.ask_about(None, window, cx),
            ArrivedEvent::OpenTable { schema, name } => {
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            }
            ArrivedEvent::ShowSchema(name) => {
                self.list_open = true;
                self.explorer
                    .update(cx, |explorer, cx| explorer.show_schema(name, cx));
                cx.notify();
            }
            ArrivedEvent::Meaning(table) => self.show_meaning_of(table, window, cx),
            ArrivedEvent::OpenKept(what) => self.open_kept(*what, window, cx),
            ArrivedEvent::AboutSchema(name) => self.open_schema(name, window, cx),
            ArrivedEvent::NewQuery => self.new_tab("", window, cx),
            ArrivedEvent::CreateTable => self.new_tab(FIRST_TABLE, window, cx),
            ArrivedEvent::ImportFile => {
                let place = ImportInto {
                    dialect: self.source.dialect,
                    schema: self.explorer.read(cx).place_to_create(),
                    table: None,
                    confirm: self.typed_name(),
                };
                if let Some(page) = self.page() {
                    page.update(cx, |page, cx| page.choose_import(place, window, cx));
                }
            }
            ArrivedEvent::Import(dialog) => self.run_import(dialog, cx),
            ArrivedEvent::Imported { schema, name } => self.imported(schema, name, window, cx),
            ArrivedEvent::Refresh => self.reload_page(cx),
            ArrivedEvent::Switch(database) => self.switch_database(database, cx),
            ArrivedEvent::Changed(saved) => {
                // The window's own copy of the settings.
                let saved = SavedConnection::clone(saved);
                self.moved_to(saved, cx);
            }
        }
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
                    let same = own.ai_access == now.ai_access
                        && (&own.environment, &own.group) == (&now.environment, &now.group);
                    if same {
                        // Its name or place among the others may differ.
                        shell.load_siblings(cx);
                        shell.answers_again(cx);
                        return;
                    }
                    let now = SavedConnection {
                        environment: now.environment,
                        group: now.group,
                        ai_access: now.ai_access,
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

    /// Shows the database's own screen (its environments): its tab if
    /// one is open, otherwise a new one.
    fn open_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.object.as_ref().is_some_and(ObjectTab::is_database))
        {
            self.show_tab(index, window, cx);
            return;
        }
        let Some(saved) = &self.saved else {
            return;
        };
        let (group, here) = (
            (saved.group.id, saved.group.name.to_string().into()),
            saved.id,
        );
        let view = cx.new(|cx| DatabaseView::new(group, here, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |shell, _, event: &DatabaseEvent, window, cx| match event {
                DatabaseEvent::OpenTable { schema, name } => {
                    shell.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                }
            },
        );
        self.new_tab("", window, cx);
        let Some(tab) = self.tabs.last_mut() else {
            return;
        };
        tab.object = Some(ObjectTab {
            view: Shown::Database(view),
            _events: events,
        });
        tab.title = Some("Environments".into());
        if let Some(object) = &tab.object {
            object.focus(window, cx);
        }
        self.refresh_tray(cx);
        cx.notify();
    }

    /// Where what is known about the window's database is kept.
    fn known_place(&self, label: &str, connection: &Connection) -> meaning::kept::Place {
        let own = self.own_database(connection.database());
        meaning::kept::Place {
            key: self.knowledge_key(label, connection.database()),
            group: own.map(|saved| (saved.group.id, saved.id)),
            connection: self.saved.as_ref().map(|saved| saved.id),
            label: label.into(),
            database: connection.database().into(),
            // The place's own copy.
            environment: self.environment().cloned(),
            dialect: connection.capabilities().dialect,
            comments: connection.capabilities().comments,
        }
    }

    /// The database's page read again, its meaning with it.
    /// The connection's name, which a protected environment waits for
    /// before anything is written to it.
    fn typed_name(&self) -> Option<SharedString> {
        self.protected()
            .then(|| SharedString::from(self.label().to_string()))
    }

    /// Checks or imports what `dialog` holds.
    fn run_import(&self, dialog: &Entity<Import>, cx: &mut Context<Self>) {
        if let Some(connection) = self.link.connection() {
            dialog.update(cx, |dialog, cx| dialog.run(connection, cx));
        }
    }

    /// An import made a table: it opens, and the lists read it in.
    fn imported(&mut self, schema: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.read_structure(cx);
        self.reload_page(cx);
        self.open_object(schema, name, ObjectKind::Table, true, false, window, cx);
    }

    fn reload_page(&self, cx: &mut Context<Self>) {
        if let (Some(connection), Some(page)) = (self.link.connection(), self.page()) {
            page.update(cx, |page, cx| page.load(connection, cx));
        }
        if let Some(meaning) = &self.meaning {
            meaning.view.update(cx, Meaning::refresh);
        }
    }

    /// The database's own page, if its tab is open.
    fn page(&self) -> Option<&Entity<ArrivedView>> {
        self.tabs
            .iter()
            .find_map(|tab| match &tab.object.as_ref()?.view {
                Shown::Arrived(view) => Some(view),
                _ => None,
            })
    }

    /// Asks this environment's statistics about `asked`, for `meaning`:
    /// once a day at most, and no table row is read.
    fn compare_meaning(
        &self,
        meaning: &Entity<Meaning>,
        asked: &[(sequelizer_context::Name, Vec<Box<str>>)],
        cx: &mut Context<Self>,
    ) {
        // The connection's task owns the request; the store's, the names.
        let asked = asked.to_vec();
        let Some(connection) = self.link.connection() else {
            meaning.update(cx, |meaning, cx| meaning.compared(asked, None, cx));
            return;
        };
        let reading = connection.column_stats(asked.clone());
        let meaning = meaning.downgrade();
        cx.spawn(async move |_, cx| {
            // Couldn't be read: what is known is used as it is.
            let found = reading.await.ok();
            meaning
                .update(cx, |meaning, cx| meaning.compared(asked, found, cx))
                .ok();
        })
        .detach();
    }

    /// What one row of `table` is, where anyone has said.
    fn means(&self, table: &sequelizer_context::Name, cx: &App) -> Option<SharedString> {
        let meaning = self.meaning.as_ref()?.view.read(cx);
        let row = meaning.facts_of(table)?.row.as_ref()?;
        // Drawn text owns its words.
        Some(row.to_string().into())
    }

    /// What is known about the database the window is connected to, read
    /// once for its page and its tables' Meaning tabs; another database
    /// starts afresh.
    fn place_meaning(&mut self, cx: &mut Context<Self>) {
        let Link::Open { label, connection } = &self.link else {
            return;
        };
        let place = self.known_place(label, connection);
        let kept = self
            .meaning
            .as_ref()
            .filter(|hold| hold.view.read(cx).is_about(&place));
        if let Some(hold) = kept {
            // Its environment may have changed.
            hold.view.update(cx, |view, cx| view.set_place(place, cx));
        } else {
            let catalog = self.explorer.read(cx).shared_catalog();
            let assistant = self.assistant.downgrade();
            let shared = (assistant, Entity::clone(&self.uses));
            let view = cx.new(|cx| Meaning::new(place, catalog, shared, cx));
            let events = cx.subscribe(&view, |shell, view, event, cx| {
                if let MeaningEvent::Compare(asked) = event {
                    shell.compare_meaning(&view, asked, cx);
                }
                if let MeaningEvent::Read = event {
                    shell.tell_all(cx);
                }
                if let MeaningEvent::Changed = event {
                    shell
                        .assistant
                        .update(cx, |assistant, cx| assistant.refresh(cx));
                }
            });
            let reader = self.questions.reader().downgrade();
            view.update(cx, |view, _| view.read_through(reader));
            self.assistant
                .update(cx, |assistant, cx| assistant.set_meaning(&view, cx));
            self.meaning = Some(MeaningHold {
                view,
                _events: events,
            });
        }
        let Some(hold) = &self.meaning else { return };
        let known = hold.view.downgrade();
        self.questions
            .view
            .update(cx, |view, _| view.set_meaning(Some(known)));
        for tab in &self.tabs {
            // Entity handles are cheap references.
            let meaning = Entity::clone(&hold.view);
            match tab.object.as_ref().map(|object| &object.view) {
                Some(Shown::Arrived(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Table(table)) => {
                    table.update(cx, |table, cx| table.set_meaning(meaning, cx));
                }
                Some(Shown::Schema(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Other(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                Some(Shown::Changed(page)) => {
                    page.update(cx, |page, cx| page.set_meaning(meaning, cx));
                }
                _ => {}
            }
        }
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
            (None, None) => Engine::Postgres,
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

    /// Where the window's connection goes: its server and login, on the
    /// database it is on now.
    fn target_here(&self, connection: &Connection) -> Option<Target> {
        let target = match &self.saved {
            Some(saved) => windows::target_of(saved),
            None => match dev_target() {
                Some((target, _)) => target,
                // A copy, given the database below.
                None => self.unsaved_target.clone()?,
            },
        };
        Some(Target {
            database: connection.database().into(),
            ..target
        })
    }

    /// Goes where an answer's link leads, once the person pressed it.
    fn go(&mut self, going: &assistant::Going, window: &mut Window, cx: &mut Context<Self>) {
        match going {
            assistant::Going::Query => self.new_tab("", window, cx),
            assistant::Going::Database => self.show_page(window, cx),
            assistant::Going::Saved => {
                self.show_query_list(QueryList::Saved, window, cx);
            }
            assistant::Going::Monitor => {
                self.monitor.came = self.came_from(None, cx);
                self.open_monitor(window, cx);
            }
            assistant::Going::Optimise => {
                self.optimise.came = self.came_from(None, cx);
                self.open_optimise(window, cx);
            }
            assistant::Going::Table {
                schema,
                table,
                column,
            } => {
                self.open_object(schema, table, ObjectKind::Table, true, true, window, cx);
                let shown = self
                    .tabs
                    .get(self.active)
                    .and_then(|tab| tab.object.as_ref());
                if let (Some(column), Some(Shown::Table(view))) =
                    (column, shown.map(|object| &object.view))
                {
                    view.update(cx, |view, cx| view.point_at(column, cx));
                }
            }
        }
    }

    /// Shows what is known where a conversation's button leads.
    fn show_known(
        &mut self,
        place: &assistant::describe::Known,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use assistant::describe::Known;
        if let Known::Table(name) = place {
            let (schema, name) = (&name.schema, &name.table);
            self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
            return;
        }
        self.show_page(window, cx);
        if let Some(hold) = &self.meaning {
            hold.view.update(cx, |meaning, cx| match place {
                Known::History => meaning.open_past(cx),
                Known::Asked => meaning.open_asked(cx),
                Known::Waiting => meaning.open_review(cx),
                _ => meaning.close_pages(cx),
            });
        }
    }

    /// Opens `table` on its Meaning tab, asking about `line`, which
    /// differs on this environment.
    fn ask_differs(
        &mut self,
        table: &sequelizer_context::Name,
        line: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (schema, name) = (&table.schema, &table.table);
        self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
        let shown = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.object.as_ref());
        if let Some(Shown::Table(view)) = shown.map(|object| &object.view) {
            view.update(cx, |view, cx| view.ask_differs(line, cx));
        }
    }

    /// Shows Converse in place of the list and the tabs: the conversation
    /// as it was left, or a new one. The side panel gives way to it.
    fn open_converse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        self.dock = Dock::Hidden;
        self.surface = Surface::Converse;
        self.load_conversations(cx);
        self.refresh_tray(cx);
        self.assistant
            .update(cx, |assistant, cx| assistant.refresh(cx));
        self.converse
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    /// Whether Converse is shown: the rail's section is lit.
    pub(super) fn converse_shown(&self) -> bool {
        self.surface == Surface::Converse
    }

    /// Converse, drawing the assistant and its conversations.
    fn converse_view(
        assistant: &Entity<Assistant>,
        conversations: &Entity<ConversationList>,
        (questions, dashboards): (
            &questions::window::QuestionsHold,
            &dashboards::window::DashboardsHold,
        ),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ConverseHold {
        // What the person runs themselves goes through Questions' session.
        assistant.update(cx, |assistant, _| {
            assistant.read_through(&questions.reader());
        });
        // Entity handles are cheap references.
        let (assistant, conversations) = (assistant.clone(), conversations.clone());
        let found_in = (questions.view.clone(), dashboards.view.clone());
        let view = cx.new(|cx| ConverseView::new(assistant, conversations, found_in, cx));
        let events =
            cx.subscribe_in(
                &view,
                window,
                |shell, _, event: &ConverseEvent, _, cx| match event {
                    ConverseEvent::Attached => shell.refresh_tray(cx),
                    ConverseEvent::Slow => {
                        shell.monitor.view.update(cx, monitor::Monitor::say_slow);
                    }
                    ConverseEvent::Access(access) => {
                        if let Some(saved) = shell.saved.as_mut() {
                            saved.ai_access = *access;
                        }
                    }
                },
            );
        ConverseHold {
            view,
            _events: events,
        }
    }

    /// The peek, shared by every tab, and the shell's subscription to it.
    fn peek_view(window: &Window, cx: &mut Context<Self>) -> (Entity<PeekView>, Subscription) {
        let peek = cx.new(|cx| PeekView::new(cx));
        let events = cx.subscribe_in(&peek, window, |shell, _, event: &PeekEvent, window, cx| {
            shell.peeked(event, window, cx);
        });
        (peek, events)
    }

    /// ⌘P and ⌘K, and what picking in them does.
    fn finder_view(
        (explorer, saved_sql, conversations): (
            &Entity<Explorer>,
            &Entity<SavedList>,
            &Entity<ConversationList>,
        ),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Finder>, Subscription) {
        let finder = cx.new(|cx| {
            let mut finder = Finder::new(explorer.clone(), window, cx);
            // Entity handles are cheap references.
            finder.search_saved(saved_sql.clone());
            finder.search_talks(conversations.clone());
            finder
        });
        let finder_events = cx.subscribe_in(
            &finder,
            window,
            |shell, finder, event: &FinderEvent, window, cx| {
                shell.found(finder, event, window, cx);
            },
        );
        (finder, finder_events)
    }

    /// Something was typed or picked in ⌘P or ⌘K.
    fn found(
        &mut self,
        finder: &Entity<Finder>,
        event: &FinderEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, FinderEvent::Typed) {
            self.finding = false;
        }
        match event {
            FinderEvent::Open {
                schema,
                name,
                kind,
                beside,
            } => {
                self.open_object(schema, name, *kind, *beside, *beside, window, cx);
            }
            FinderEvent::Typed => {
                finder.update(cx, |finder, cx| {
                    if let Some(connection) = self.link.connection() {
                        finder.search_mentions(connection, cx);
                    }
                    finder.search_elsewhere(cx);
                    finder.recall(self.link.scope(), cx);
                });
            }
            FinderEvent::GoTo(id) => {
                let here = self.saved.as_ref().is_some_and(|s| s.id == *id);
                if here {
                    let active = self.active;
                    self.show_tab(active, window, cx);
                } else {
                    let id = *id;
                    cx.defer(move |cx| windows::open_saved(id, Then::AsLeft, cx));
                }
            }
            FinderEvent::GoToTab { window: at, number } => {
                if *at == window.window_handle().window_id().as_u64() {
                    self.show_tab_number(*number, window, cx);
                } else {
                    let (at, number) = (*at, *number);
                    cx.defer(move |cx| windows::show_tab(at, number, cx));
                }
                cx.notify();
            }
            FinderEvent::GoToTable { id, schema, name } => {
                // The other window keeps its own copy of the name.
                let table = Pending::Table((schema.clone(), name.clone()));
                let id = *id;
                cx.defer(move |cx| windows::open_saved(id, Then::See(table), cx));
            }
            FinderEvent::Command(index) => {
                let active = self.active;
                // The command acts where focus lands: the tab's editor.
                self.show_tab(active, window, cx);
                if let Some(action) = finder.read(cx).command(*index) {
                    window.dispatch_action(action.boxed_clone(), cx);
                }
            }
            FinderEvent::OpenSaved(id) => {
                let list = self.saved_sql.clone();
                self.open_saved(*id, &list, window, cx);
            }
            FinderEvent::OpenQuestion(id) => {
                self.show_question(*id, window, cx);
            }
            FinderEvent::OpenDashboard(id) => {
                self.show_dashboard(*id, window, cx);
            }
            FinderEvent::Recall(sql) => {
                self.new_tab(sql, window, cx);
            }
            FinderEvent::Ask(question) => {
                self.ask_about(None, window, cx);
                if !question.is_empty() {
                    self.ask_assistant(question, window, cx);
                }
            }
            FinderEvent::OpenTalk(id) => {
                self.show_conversation(*id, window, cx);
            }
            FinderEvent::NewQuery => {
                self.new_tab("", window, cx);
            }
            FinderEvent::Closed => {
                let active = self.active;
                self.show_tab(active, window, cx);
            }
        }
    }

    /// The assistant's panel, and what its events do.
    fn assistant_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Assistant>, Subscription) {
        let assistant = cx.new(Assistant::new);
        let assistant_events = cx.subscribe_in(
            &assistant,
            window,
            |shell, _, event: &AssistantEvent, window, cx| match event {
                AssistantEvent::Ask(question) => shell.ask_assistant(question, window, cx),
                AssistantEvent::OpenSql(sql) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.new_tab(sql, window, cx);
                    });
                }
                AssistantEvent::OpenAnswer { name, sql, took } => {
                    shell.open_answer(name, sql, window, cx);
                    shell.run_arrived(*took, cx);
                }
                AssistantEvent::Slow(slow) => shell.open_slow(slow, window, cx),
                AssistantEvent::Dashboard(id, question) => {
                    shell.dashboard_by_answer((*id, *question), window, cx);
                }
                AssistantEvent::Put(turn) => shell.put_answer(*turn, window, cx),
                AssistantEvent::Keep(turn) => shell.keep_answer(*turn, window, cx),
                AssistantEvent::Question(id) => {
                    let id = *id;
                    shell.question_by_answer(id, window, cx);
                }
                AssistantEvent::Open(about) => shell.open_about(about, window, cx),
                AssistantEvent::OnTile(turn, onto) => {
                    shell.answer_on_tile(*turn, *onto, window, cx);
                }
                AssistantEvent::Home(turn) => shell.answer_home(*turn, window, cx),
                AssistantEvent::AddSql(sql) => shell.add_answer_sql(sql, window, cx),
                AssistantEvent::Expand | AssistantEvent::AllConversations => {
                    shell.open_converse(window, cx);
                }
                AssistantEvent::Settle(page) => {
                    // The event's page, copied out for the change.
                    let page = *page;
                    shell.open_converse(window, cx);
                    shell
                        .converse
                        .view
                        .update(cx, |view, cx| view.settle(page, window, cx));
                }
                AssistantEvent::Kept => shell.conversations_changed(cx),
                AssistantEvent::Go(going) => {
                    let column = match going {
                        assistant::Going::Table { column, .. } => column.as_deref(),
                        _ => None,
                    };
                    shell.opened_by_answer(column, window, cx, |shell, window, cx| {
                        shell.go(going, window, cx);
                    });
                }
                AssistantEvent::Waits(held) => {
                    let here = format!("These wait on {}.{}.", held.schema, held.table);
                    shell.monitor.came = shell.came_from(Some(&here), cx);
                    shell.open_monitor(window, cx);
                }
                AssistantEvent::EndWait(held) => {
                    let ending = monitor::Ending {
                        pid: held.by,
                        open: held.open,
                        waiting: held.waiting,
                    };
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.open_ending(ending, window, cx);
                    });
                }
                AssistantEvent::AskTable(table) => shell.go_on_about(table, window, cx),
                AssistantEvent::Known(place) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.show_known(place, window, cx);
                    });
                }
                AssistantEvent::Differs(table, line) => {
                    shell.opened_by_answer(None, window, cx, |shell, window, cx| {
                        shell.ask_differs(table, line, window, cx);
                    });
                }
                AssistantEvent::Close => {
                    shell.dock = Dock::Hidden;
                    let active = shell.active;
                    shell.show_tab(active, window, cx);
                }
            },
        );
        (assistant, assistant_events)
    }

    /// Goes on with the conversation shown, `table` going with what is
    /// typed next.
    fn go_on_about(&self, table: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.converse_shown() {
            self.converse
                .view
                .update(cx, |view, cx| view.attach(table, window, cx));
        } else {
            self.assistant.update(cx, |assistant, cx| {
                assistant.compose(&format!("In {table}, "), cx);
                assistant.focus_handle(cx).focus(window, cx);
            });
        }
    }

    /// A new conversation, about `table` when one is named.
    fn ask_about(&mut self, table: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        self.assistant.update(cx, Assistant::forget);
        self.open_converse(window, cx);
        self.converse_afresh(window, cx);
        if let Some(table) = table {
            self.converse
                .view
                .update(cx, |view, cx| view.attach(table, window, cx));
        }
    }

    /// A new conversation about table or view `name`, the question begun
    /// with its `column` where there is one.
    fn ask_about_column(
        &mut self,
        name: &sequelizer_context::Name,
        column: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_about(Some(&name.to_string()), window, cx);
        if let Some(column) = column.filter(|_| self.converse_shown()) {
            let begun = format!("{}.{column}: ", name.table);
            self.assistant
                .update(cx, |assistant, cx| assistant.compose(&begun, cx));
        }
    }

    /// Every change to what is known, on the database's page.
    fn show_meaning_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(window, cx);
        if let Some(hold) = &self.meaning {
            hold.view.update(cx, Meaning::open_past);
        }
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

    /// A new conversation about the query tab in front, its SQL with it.
    fn ask_about_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        let sql = tab.editor.read(cx).slice(0..TRAY_BYTES);
        let about = About::new(tab.name(), Origin::Query(Some(tab.number)), sql);
        self.ask_about_this(about, window, cx);
    }

    /// A new conversation about a query, a question or a tile.
    fn ask_about_this(
        &mut self,
        about: Option<About>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant.read(cx).busy() && self.ai_on(cx) {
            // An answer is being written: it isn't stopped for this, which
            // goes with the question asked after it.
            self.open_converse(window, cx);
        } else {
            self.ask_about(None, window, cx);
        }
        if about.is_some() && self.converse_shown() {
            self.assistant
                .update(cx, |assistant, cx| assistant.set_about(about, cx));
        }
    }

    /// Shows what a question was about, with the way back to it.
    fn open_about(&mut self, about: &About, window: &mut Window, cx: &mut Context<Self>) {
        match about.from {
            Origin::Tile(ref tile) => self.dashboard_of(tile, window, cx),
            Origin::Question(id) => self.question_by_answer(id, window, cx),
            Origin::Query(Some(number)) if self.tab_index(number).is_some() => {
                self.show_tab_number(number, window, cx);
            }
            Origin::Query(_) => self.opened_by_answer(None, window, cx, |shell, window, cx| {
                shell.new_tab(&about.sql, window, cx);
            }),
        }
    }

    /// Another conversation is shown in Converse: nothing added to the last
    /// one's question goes with it, and typing goes to its question box.
    fn converse_afresh(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.converse.view.update(cx, ConverseView::clear);
        self.converse
            .view
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    /// A conversation with nothing asked yet, in Converse.
    fn new_conversation(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.assistant.update(cx, Assistant::forget);
        self.converse_afresh(window, cx);
    }

    /// Converse's list, and what its clicks do: a conversation is shown;
    /// one forgotten while shown is left.
    fn conversation_view(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (Entity<ConversationList>, Subscription) {
        let list = cx.new(ConversationList::new);
        let events = cx.subscribe_in(
            &list,
            window,
            |shell, _, event: &ConversationEvent, window, cx| match event {
                ConversationEvent::Open(id) => {
                    let id = *id;
                    shell
                        .assistant
                        .update(cx, |assistant, cx| assistant.open_thread(id, cx));
                    shell.converse_afresh(window, cx);
                    let words = shell.conversations.read(cx).searched(id, cx);
                    if let Some(words) = words {
                        shell
                            .converse
                            .view
                            .update(cx, |view, cx| view.look_in_next(&words, cx));
                    }
                }
                // Go to anything finds them by name, and Questions says
                // which one a question came from.
                ConversationEvent::Read => {
                    if shell.finding {
                        shell.finder.update(cx, Finder::refresh);
                    }
                    let threads = shell
                        .conversations
                        .read(cx)
                        .threads()
                        .iter()
                        .map(|t| (t.id, SharedString::from(t.title.to_string())))
                        .collect();
                    shell
                        .questions
                        .view
                        .update(cx, |view, cx| view.set_threads(threads, cx));
                }
                ConversationEvent::New => shell.new_conversation(window, cx),
                ConversationEvent::Forgot(id) => {
                    let id = *id;
                    shell.assistant.update(cx, |assistant, cx| {
                        if assistant.thread() == Some(id) {
                            assistant.forget(cx);
                        } else {
                            assistant.reload_recent(cx);
                        }
                    });
                }
            },
        );
        (list, events)
    }

    /// A conversation was kept or changed: the list, if shown, reads it
    /// again, and marks the one the assistant shows.
    fn conversations_changed(&self, cx: &mut Context<Self>) {
        let shown = self.assistant.read(cx).thread();
        let open = self.converse_shown();
        self.conversations.update(cx, |list, cx| {
            list.set_shown(shown, cx);
            if open {
                list.reload(cx);
            }
        });
        self.read_uses(cx);
    }

    /// The History list and its card, and what their clicks do.
    fn history_views(
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<HistoryList>,
        Subscription,
        Entity<HistoryPreview>,
        Subscription,
    ) {
        let list = cx.new(HistoryList::new);
        let preview = cx.new(|cx| HistoryPreview::new(unread_source(), cx));
        let list_events = cx.subscribe_in(
            &list,
            window,
            |shell, list, event: &HistoryEvent, window, cx| match event {
                HistoryEvent::Picked => shell.preview_picked(list, window, cx),
                HistoryEvent::Listed => shell.dev_history(list, window, cx),
                HistoryEvent::Forgot => shell.preview.update(cx, HistoryPreview::close),
            },
        );
        let preview_events = cx.subscribe_in(
            &preview,
            window,
            |shell, _, event: &PreviewEvent, window, cx| {
                if let PreviewEvent::Step(forward) = event {
                    let forward = *forward;
                    shell.history.update(cx, |list, cx| list.step(forward, cx));
                    return;
                }
                shell.history.update(cx, HistoryList::unpick);
                match event {
                    PreviewEvent::Step(_) => {}
                    PreviewEvent::Add(sql) => shell.add_to_query(sql, window, cx),
                    PreviewEvent::Open(sql) => shell.new_tab(sql, window, cx),
                    PreviewEvent::Closed => shell.show_tab(shell.active, window, cx),
                }
            },
        );
        (list, list_events, preview, preview_events)
    }

    /// Shows History's picked entry in the card, its Add aimed at the
    /// active query tab.
    fn preview_picked(
        &self,
        list: &Entity<HistoryList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The card keeps its own copy: the list is read again as statements run.
        let Some(entry) = list.read(cx).picked().cloned() else {
            return;
        };
        let target = self
            .active_tab()
            .filter(|tab| tab.object.is_none())
            .map(QueryTab::name);
        self.preview.update(cx, |card, cx| {
            card.show(entry, target, cx);
            card.focus_handle(cx).focus(window, cx);
        });
    }

    /// Adds `sql` to the end of the active query tab, leaving what is
    /// written there as it was; a new tab when the active one isn't a query.
    fn add_to_query(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .active_tab()
            .filter(|tab| tab.object.is_none())
            .map(|tab| tab.editor.clone())
        else {
            self.new_tab(sql, window, cx);
            return;
        };
        editor.update(cx, |editor, cx| {
            editor.append(sql, cx);
            editor.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    /// `SEQUELIZER_DEV_HISTORY_PICK=<n>` shows the nth entry (from 1) once
    /// History is read; `SEQUELIZER_DEV_HISTORY_PRESS=add|open` then
    /// presses that button.
    fn dev_history(&self, list: &Entity<HistoryList>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = std::env::var("SEQUELIZER_DEV_HISTORY_PICK")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
        else {
            return;
        };
        // Once, on the first read: later reads follow statements run.
        if list.read(cx).reads() != 1
            || !list.update(cx, |list, cx| list.select(n.saturating_sub(1), cx))
        {
            return;
        }
        self.preview_picked(list, window, cx);
        match std::env::var("SEQUELIZER_DEV_HISTORY_PRESS").as_deref() {
            Ok("add") => self.preview.update(cx, HistoryPreview::add),
            Ok("open") => self.preview.update(cx, HistoryPreview::open),
            _ => {}
        }
    }

    /// The Saved list, and what its clicks do.
    fn saved_view(window: &Window, cx: &mut Context<Self>) -> (Entity<SavedList>, Subscription) {
        let list = cx.new(SavedList::new);
        let events = cx.subscribe_in(
            &list,
            window,
            |shell, list, event: &SavedEvent, window, cx| match event {
                SavedEvent::Open(id) => shell.open_saved(*id, list, window, cx),
                SavedEvent::Question(id) => shell.show_question(*id, window, cx),
                SavedEvent::Listed => shell.dev_saved(list, window, cx),
                SavedEvent::SaveFailed { name, reason } => {
                    let detail = format!("{reason}\n\nThe SQL is still in its tab.");
                    let answer = window.prompt(
                        gpui::PromptLevel::Critical,
                        &format!("Couldn\u{2019}t save \u{201c}{name}\u{201d}"),
                        Some(&detail),
                        // As the Mac writes it; GPUI's own "ok" reads "Ok".
                        &[gpui::PromptButton::Ok("OK".into())],
                        cx,
                    );
                    // Only an OK to wait for.
                    cx.background_spawn(answer).detach();
                }
                SavedEvent::Forgot(id) => {
                    for tab in shell.tabs.iter_mut().filter(|t| t.saved == Some(*id)) {
                        tab.saved = None;
                    }
                }
                SavedEvent::Saved { number, id, name } => {
                    if let Some(tab) = shell.tabs.iter_mut().find(|t| t.number == *number) {
                        tab.saved = Some(*id);
                        tab.title = Some(name.clone());
                        tab.preview = false;
                    }
                    // An answer's button says the new name.
                    shell.refresh_tray(cx);
                    shell.note_tabs(cx);
                    cx.notify();
                }
            },
        );
        (list, events)
    }

    /// For screenshots, once the Saved list is read:
    /// `SEQUELIZER_DEV_SAVE=<name>` saves the active tab as `name` (`?`
    /// opens the naming box); `SEQUELIZER_DEV_FORGET=1` asks to forget the
    /// newest. For development, never in normal use.
    fn dev_saved(&mut self, list: &Entity<SavedList>, window: &mut Window, cx: &mut Context<Self>) {
        if std::env::var_os("SEQUELIZER_DEV_FORGET").is_some() {
            let newest = list.read(cx).entries().first().map(|s| s.id);
            if let Some(id) = newest {
                list.update(cx, |list, cx| list.ask_forget(id, window, cx));
            }
        }
        let Ok(name) = std::env::var("SEQUELIZER_DEV_SAVE") else {
            return;
        };
        if name == "?" {
            self.save_sql(true, window, cx);
        } else if let Some(tab) = self.active_tab() {
            // Copied: the editor is read while the list is changed.
            let (number, sql): (u32, Box<str>) =
                (tab.number, tab.editor.read(cx).slice(0..usize::MAX).into());
            list.update(cx, |list, cx| list.save(number, &name, &sql, cx));
        }
    }

    /// Shows the tab holding saved SQL `id`, or opens it in a new one.
    fn open_saved(
        &mut self,
        id: i64,
        list: &Entity<SavedList>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.iter().position(|t| t.saved == Some(id)) {
            self.show_tab(index, window, cx);
            return;
        }
        let Some(saved) = list.read(cx).get(id) else {
            return;
        };
        // Copied out of the list, which the new tab's setup needs `cx` for.
        let (sql, name) = (
            saved.sql.clone(),
            SharedString::from(saved.name.to_string()),
        );
        self.new_tab(&sql, window, cx);
        if let Some(tab) = self.tabs.last_mut() {
            tab.saved = Some(id);
            tab.title = Some(name);
        }
        cx.notify();
    }

    /// ⌘S: saves the active tab's SQL under its name, asking for one the
    /// first time; ⌘⇧S (`ask`) always asks.
    fn save_sql(&mut self, ask: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.connection().is_none() {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        // A table's or object's tab has no SQL of its own to save.
        if tab.object.is_some() {
            return;
        }
        let number = tab.number;
        let named = tab.saved.and_then(|_| tab.title.clone());
        let sql: Box<str> = tab.editor.read(cx).slice(0..usize::MAX).into();
        match named {
            Some(name) if !ask => {
                self.saved_sql
                    .update(cx, |list, cx| list.save(number, &name, &sql, cx));
            }
            _ => {
                let suggested = tab
                    .title
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string);
                let list = self.saved_sql.downgrade();
                let taken = move |name: &str, cx: &App| {
                    list.upgrade()
                        .is_some_and(|list| list.read(cx).has_name(name))
                };
                let sheet = cx.new(|cx| SaveSheet::new(number, &suggested, taken, window, cx));
                let events = cx.subscribe_in(
                    &sheet,
                    window,
                    |shell, _, event: &SheetEvent, window, cx| {
                        if let SheetEvent::Save { number, name } = event
                            && let Some(tab) = shell.tabs.iter().find(|t| t.number == *number)
                        {
                            let sql: Box<str> = tab.editor.read(cx).slice(0..usize::MAX).into();
                            shell
                                .saved_sql
                                .update(cx, |list, cx| list.save(*number, name, &sql, cx));
                        }
                        shell.sheet = None;
                        let active = shell.active;
                        shell.show_tab(active, window, cx);
                    },
                );
                self.sheet = Some((sheet, events));
                cx.notify();
            }
        }
    }

    /// Opens the peek on a cell of tab `number`'s results: as held, read
    /// whole by its row's key, or the row its foreign key points to.
    #[expect(
        clippy::too_many_arguments,
        reason = "a peek's tab, result, cell, and where to show it"
    )]
    fn peek_at(
        &mut self,
        number: u32,
        index: usize,
        row: u64,
        column: usize,
        anchor: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.number == number) else {
            return;
        };
        let view = tab.object.as_ref().and_then(ObjectTab::table);
        let Some(grid) = tab.grid(index) else {
            return;
        };
        let grid = grid.read(cx);
        let references = view
            .and_then(|view| view.read(cx).references())
            .unwrap_or(&[]);
        let Some(plan) = peek::plan(grid, references, row, column) else {
            return;
        };
        let Some(this) = grid.columns().and_then(|columns| columns.get(column)) else {
            return;
        };
        // Copies of the column's name and type: the grid is let go of
        // before the peek is updated, and the peek keeps them anyway.
        let (name, type_name) = (this.name.clone(), this.type_name.clone());
        let is_member = view.is_some_and(|view| view.read(cx).member(&name).is_some());
        let cell = peek::Cell {
            dialect: self.source.dialect,
            column: &name,
            type_name: &type_name,
            row: row + 1,
            anchor,
            filterable: view.is_some() && !(is_member && matches!(plan, Plan::Show(Body::Null))),
            addable: tab.takes_members() && reads_into(self.source.dialect, &type_name),
        };
        let at = CellAt {
            number,
            index,
            row,
            column,
        };
        let whole = matches!(plan, Plan::Cut(_))
            .then(|| self.whole_cell(at, How::ByKey, cx))
            .flatten();
        let connection = self.link.connection();
        self.peek.update(cx, |peek, cx| match (plan, connection) {
            (Plan::Show(body), _) => peek.show(&cell, body, None, window, cx),
            (Plan::Cut(body), _) => {
                peek.show(&cell, body, None, window, cx);
                if let Some(whole) = whole {
                    peek.read_on(whole, cx);
                }
            }
            (Plan::Follow(pointed), Some(connection)) => {
                let reading = connection.referenced_row(
                    &pointed.schema,
                    &pointed.name,
                    pointed.columns.clone().into(),
                    pointed.values.clone().into(),
                );
                let task = cx.spawn(async move |peek, cx| {
                    let body = match reading.await {
                        Ok(row) => Body::Row { pointed, row },
                        Err(error) => Body::Gone(error.to_string().into()),
                    };
                    peek.update(cx, |peek, cx| peek.set_body(body, cx)).ok();
                });
                peek.show(&cell, Body::Reading, Some(task), window, cx);
            }
            (Plan::Follow(_), None) => {
                peek.show(&cell, Body::Gone("Not connected.".into()), None, window, cx);
            }
        });
        self.peeking = Some(at);
    }

    fn peeked(&mut self, event: &PeekEvent, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.peeking;
        match event {
            PeekEvent::Closed => {
                self.peeking = None;
                if let Some(tab) = self.tabs.get(self.active) {
                    tab.shown().read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            PeekEvent::ReadOn => {
                if let Some(whole) = from.and_then(|at| self.whole_cell(at, How::Again, cx)) {
                    self.peek.update(cx, |peek, cx| peek.read_on(whole, cx));
                }
            }
            PeekEvent::Column(path) => {
                if let Some(at) = from {
                    // What it can't do, the reader says; here it is rare.
                    self.turn_column(at, path, window, cx).ok();
                }
            }
            PeekEvent::Beside => {
                self.peek.update(cx, PeekView::close);
                if let Some(at) = from {
                    let grid = self
                        .active_tab()
                        .and_then(|tab| tab.grid(at.index))
                        .cloned();
                    if let Some(grid) = grid {
                        grid.update(cx, |grid, cx| grid.pick(at.row, at.column, cx));
                    }
                }
                self.open_reader(window, cx);
            }
            PeekEvent::Filter(filters) => {
                let view = self
                    .tabs
                    .iter()
                    .find(|tab| from.is_some_and(|from| from.number == tab.number))
                    .and_then(|tab| tab.object.as_ref())
                    .and_then(ObjectTab::table);
                if let Some(view) = view {
                    // The bar's own copies.
                    let filters = filters.clone();
                    view.update(cx, |view, cx| view.add_filters(filters, cx));
                }
            }
            PeekEvent::Open {
                schema,
                name,
                filters,
            } => {
                self.open_object(schema, name, ObjectKind::Table, true, true, window, cx);
                let opened = self
                    .tabs
                    .last()
                    .and_then(|tab| tab.object.as_ref())
                    .and_then(ObjectTab::table);
                if let Some(view) = opened {
                    // The new tab's own copies.
                    let filters = filters.clone();
                    view.update(cx, |view, cx| view.preset_filters(filters, cx));
                }
            }
        }
    }

    /// Shows ⌘P with `text` typed: only once there is a listing to search.
    pub(super) fn go_to_object(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.find(text, Mode::Go, window, cx);
    }

    /// Shows ⌘P or ⌘K with `text` typed. ⌘K starts with the statements run
    /// lately. Offline, what is saved is found.
    fn find(&mut self, text: &str, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        self.finding = true;
        let ai = self.ai_on(cx);
        let scope = self.link.scope();
        let can = self.can();
        self.finder.update(cx, |finder, cx| {
            finder.open(text, mode, (ai, can), window, cx);
            finder.recall(scope, cx);
        });
        if mode == Mode::Go {
            self.read_places(cx);
            if ai {
                self.load_conversations(cx);
            }
            let here = window.window_handle().window_id().as_u64();
            let tabs = self
                .open_tabs(here, true, cx)
                .into_iter()
                .chain(
                    windows::workspaces(cx)
                        .into_iter()
                        .filter(|(at, _)| *at != here)
                        .flat_map(|(at, shell)| shell.read(cx).open_tabs(at, false, cx)),
                )
                .collect();
            self.finder
                .update(cx, |finder, cx| finder.set_tabs(tabs, cx));
        }
        cx.notify();
    }

    /// This window's query tabs that hold SQL, for ⌘O (the active one
    /// left out when `here`).
    fn open_tabs(&self, window: u64, here: bool, cx: &App) -> Vec<finder::OpenTab> {
        let place: SharedString = match self.environment() {
            Some(environment) => environment.name.to_string().into(),
            None => self.label(),
        };
        self.tabs
            .iter()
            .enumerate()
            .filter(|(at, tab)| tab.object.is_none() && !(here && *at == self.active))
            .filter_map(|(_, tab)| {
                let sql = tab.editor.read(cx).text();
                let line = sql
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty() && !l.starts_with("--"))?;
                let cut = sql
                    .char_indices()
                    .nth(4_096)
                    .map_or(sql, |(at, _)| sql.get(..at).unwrap_or(sql));
                Some(finder::OpenTab {
                    window,
                    here,
                    number: tab.number,
                    title: tab.name(),
                    // The finder's own copy of the line, cut to what shows.
                    line: line.chars().take(120).collect::<String>().into(),
                    text: cut.to_lowercase().into(),
                    // Shared: a cheap reference to the same text.
                    place: place.clone(),
                })
            })
            .collect()
    }

    /// Shows the tab numbered `number`, if it is still open.
    pub fn show_tab_number(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.tab_index(number) {
            self.show_tab(index, window, cx);
        }
    }

    /// Every saved connection, for ⌘P to go to: which has a window, and
    /// which is this one's.
    fn read_places(&self, cx: &Context<Self>) {
        let here = self.saved.as_ref().map(|s| s.id);
        let windows = windows::open_ids(cx);
        let reading = cx.global::<Local>().ask(|store| store.connections());
        let finder = self.finder.downgrade();
        cx.spawn(async move |_, cx| {
            // Without the list, ⌘P still finds this database's objects.
            let Some(Ok(saved)) = reading.await else {
                return;
            };
            let places = saved
                .into_iter()
                .map(|saved| finder::Place {
                    window: windows.contains(&saved.id),
                    here: Some(saved.id) == here,
                    saved,
                })
                .collect();
            finder
                .update(cx, |finder, cx| finder.set_places(places, cx))
                .ok();
        })
        .detach();
    }

    /// Opens `table` once the window is connected: now, if it is.
    pub fn open_when_connected(&mut self, what: Pending, cx: &mut Context<Self>) {
        self.pending = Some(what);
        cx.notify();
    }

    /// What was asked for before the connection opened, opened at the
    /// first frame after it did.
    fn open_pending(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.link.connection().is_none() {
            return;
        }
        self.open_pending_compare(window, cx);
        if let Some(what) = self.pending.take() {
            cx.defer_in(window, move |shell, window, cx| match what {
                Pending::Table((schema, name)) => {
                    shell.open_object(&schema, &name, ObjectKind::Table, false, false, window, cx);
                }
                Pending::Question(id) => shell.show_question(id, window, cx),
                Pending::Monitor => shell.open_monitor(window, cx),
            });
        }
    }

    /// A preview tab the person edits is theirs: the next object opened
    /// takes a tab of its own instead of replacing their work.
    fn keep_if_preview(&mut self, number: u32, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.number == number)
            && tab.preview
        {
            tab.preview = false;
            cx.notify();
        }
    }

    /// Where this window's secrets come from when it connects again: the
    /// Keychain for a saved connection, the environment for the
    /// development one. Every window a person opens is a saved
    /// connection's, so there is always one.
    fn credentials(&self) -> Option<Credentials> {
        match &self.saved {
            Some(saved) => Some(Credentials::of(saved)),
            None => dev_target().map(|(_, password)| Credentials::password(password)),
        }
    }

    /// The password field, once the server wanted one it didn't get: for a
    /// saved connection, whose password is kept if it is one that is.
    fn password_field(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<crate::field::TextField>, Subscription)> {
        use sequelizer_store::PasswordFrom;
        let placeholder = match self.saved.as_ref()?.password {
            PasswordFrom::Ask => "Password, not kept",
            PasswordFrom::System => "Password, kept for next time",
        };
        let field = cx.new(|cx| {
            crate::field::TextField::new("", cx)
                .secret()
                .with_placeholder(placeholder)
        });
        let events = cx.subscribe(&field, |shell, _, event: &crate::field::FieldEvent, cx| {
            if *event == crate::field::FieldEvent::Submit {
                shell.connect_asked(cx);
            }
        });
        Some((field, events))
    }

    /// Connects with the password just typed: used once, or for a saved
    /// password, kept once the server accepts it.
    pub(super) fn connect_asked(&mut self, cx: &mut Context<Self>) {
        let (Link::Offline { label, target, .. }, Some(saved), Some((field, _))) =
            (&self.link, &self.saved, &self.asked)
        else {
            return;
        };
        let typed = field.read(cx).text();
        if typed.is_empty() {
            return;
        }
        let password = if saved.password == sequelizer_store::PasswordFrom::System {
            // Kept once the server accepts it.
            Password::Remember {
                account: crate::db::account_for(saved.id),
                password: typed.into(),
            }
        } else {
            // Used for this connection only, then dropped with it.
            Password::Given(typed.into())
        };
        let credentials = Credentials {
            password,
            ..Credentials::of(saved)
        };
        // The new attempt's own copies: the failed link is replaced.
        let (target, label, id) = (target.clone(), label.clone(), saved.id);
        field.update(cx, |field, cx| field.set_text("", cx));
        self.link = Self::connect(target, credentials, label, Some(id), cx);
        cx.notify();
    }

    /// Connects a window that isn't: where its connection goes now (it may
    /// have been edited), to the database it was on.
    fn reconnect(&mut self, cx: &mut Context<Self>) {
        let (Link::Offline { label, target, .. }, Some(credentials)) =
            (&self.link, self.credentials())
        else {
            return;
        };
        // The new attempt's own copies: the link is replaced.
        let label = label.clone();
        let target = match self.where_connected() {
            Some(place) => Target {
                database: target.database.clone(),
                ..place
            },
            None => target.clone(),
        };
        let saved = self.saved.as_ref().map(|s| s.id);
        self.link = Self::connect(target, credentials, label, saved, cx);
        cx.notify();
    }

    /// Connects the window to another database on the same server, with
    /// the saved connection's settings and Keychain secrets. A connection
    /// that isn't saved has none to reconnect with, except the development
    /// one from the environment.
    fn switch_database(&self, database: &str, cx: &Context<Self>) {
        // Like the open connection when there is one: the Keychain isn't
        // read again for another database on the same server.
        let like = self
            .link
            .connection()
            .map(|c| Credentials::like(&c.spare()));
        let (target, credentials, label, id) = if let Some(saved) = &self.saved {
            (
                windows::target_of(saved),
                like.unwrap_or_else(|| Credentials::of(saved)),
                // The new link's own copy of the name.
                saved.name.clone(),
                Some(saved.id),
            )
        } else if let Some((target, password)) = dev_target() {
            let label = format!("{}@{}/{database}", target.user, target.host);
            (target, Credentials::password(password), label.into(), None)
        } else {
            return;
        };
        let target = Target {
            database: database.into(),
            ..target
        };
        let ready = windows::prepared(target, cx);
        cx.spawn(async move |shell, cx| {
            let target = ready.await;
            shell
                .update(cx, |shell, cx| {
                    for tab in &shell.tabs {
                        for grid in tab.grids() {
                            grid.update(cx, ResultGrid::switched);
                        }
                        if let Some(ObjectTab {
                            view: Shown::Table(view),
                            ..
                        }) = &tab.object
                        {
                            view.update(cx, TableView::let_go);
                        }
                    }
                    shell.link = Self::connect(target, credentials, label, id, cx);
                    shell.explorer.update(cx, Explorer::clear);
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    // ---- Running ----

    /// Runs the statements at `ranges` in the tab's editor, one after
    /// another, each into a result of its own.
    /// Asks for the plan of the statement at `range` in tab `number`'s
    /// editor and shows the Plan tab. Asking closes the connection's open
    /// result, as running another statement would.
    fn explain(
        &mut self,
        number: u32,
        editor: &Entity<SqlEditor>,
        range: std::ops::Range<usize>,
        how: Explain,
        cx: &mut Context<Self>,
    ) {
        // A statement running now would lose its cursor to the plan.
        if self.link.connection().is_none() || self.tabs.iter().any(|t| t.running.is_some()) {
            return;
        }
        if let Some(owner) = self.cursor_owner.take()
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        // Copied: the editor's text is borrowed from `cx`, which asking needs.
        let sql: Box<str> = editor.read(cx).slice(range).into();
        let (Some(connection), Some(tab)) = (
            self.link.connection(),
            self.tabs.iter_mut().find(|tab| tab.number == number),
        ) else {
            return;
        };
        tab.plan
            .update(cx, |plan, cx| plan.explain(connection, &sql, how, cx));
        tab.panel = Panel::Plan;
        cx.notify();
    }

    fn run(
        &mut self,
        number: u32,
        editor: &Entity<SqlEditor>,
        ranges: &[std::ops::Range<usize>],
        cx: &mut Context<Self>,
    ) {
        if self.link.connection().is_none() || ranges.is_empty() {
            return;
        }
        let Some(index) = self.tab_index(number) else {
            return;
        };
        if self.hold_carried(index, ranges, cx) {
            return;
        }
        // The connection holds one cursor: running here replaces the one
        // another tab is reading from, so that tab stops reading.
        if let Some(owner) = self.cursor_owner.filter(|owner| *owner != number)
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        self.cursor_owner = Some(number);
        let editor = editor.read(cx);
        let statements = ranges
            .iter()
            .map(|range| Queued {
                // Copied: the editor's text is borrowed from `cx`, which
                // running needs, and history keeps the statement as it ran.
                sql: editor.slice(range.clone()).into(),
                offset: Some(range.start),
                start: editor.place(range.start),
            })
            .collect();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // Results from a longer run before have nothing to show now.
        tab.more.truncate(ranges.len() - 1);
        tab.batch = Batch::new(statements);
        self.start_next(number, None, cx);
    }

    /// Runs the tab's next statement, if one is waiting, into its own
    /// result; one that ran before it lets go of the cursor first.
    /// `window` is needed only to make a result for the second statement
    /// on.
    fn start_next(&mut self, number: u32, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let ai = self.ai_on(cx);
        let (Some(connection), Some(tab)) = (
            self.link.connection(),
            self.tabs.iter_mut().find(|tab| tab.number == number),
        ) else {
            return;
        };
        let at = tab.batch.current();
        if tab.grid(at).is_none() {
            let Some(window) = window else {
                return;
            };
            let grid = new_grid(cx);
            grid.update(cx, |grid, _| grid.offer_fix(ai));
            let watching = watch_grid(number, at, &grid, window, cx);
            tab.more.push((grid, watching));
        }
        let Some(next) = tab.batch.next() else {
            return;
        };
        if let Some(before) = at.checked_sub(1).and_then(|i| tab.grid(i)) {
            before.update(cx, ResultGrid::make_way);
        }
        if let Some(grid) = tab.grid(at) {
            grid.update(cx, |grid, cx| {
                grid.run(connection, &next.sql, next.start, cx);
            });
        }
        tab.running = Some((next.sql, next.offset));
        // A run shows the statement running, whatever the panel showed; a
        // query changed and run again under its chart is drawn again.
        if tab.panel != Panel::Chart || tab.batch.is_several() {
            tab.panel = Panel::Result(at);
        }
        cx.notify();
    }

    /// Records the run in history, shows an error where it was found, and
    /// starts the next statement of the run unless this one failed.
    fn finished(
        &mut self,
        number: u32,
        index: usize,
        last: LastRun,
        error: Option<&(Box<str>, Option<usize>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.cursor_owner;
        let Some(tab) = self.tab_index(number).and_then(|i| self.tabs.get_mut(i)) else {
            return;
        };
        // Another tab ran after this one was queued: its statement has
        // already replaced this result's cursor.
        if owner != Some(number)
            && let Some(grid) = tab.grid(index)
        {
            grid.update(cx, ResultGrid::release);
        }
        // Only the statement running now reports. A table's Data, read
        // again, reports through the first result with nothing running.
        if tab.running.is_some() && index != tab.batch.current() {
            return;
        }
        tab.last = Some(last);
        let (took, rows) = (last.took, last.rows);
        let Some((sql, offset)) = tab.running.take() else {
            return;
        };
        if !last.failed && sequelizer_sql::changes_structure(self.source.dialect, &sql) {
            self.look.owe();
        }
        let ran =
            (!last.failed && (tab.from.is_some() || tab.ends.is_some())).then(|| Box::clone(&sql));
        tab.batch.ended(last);
        // A whole run of several went through: show it from the first.
        if !last.failed
            && tab.batch.is_several()
            && tab.batch.current() == tab.batch.len()
            && matches!(tab.panel, Panel::Result(_))
        {
            tab.panel = Panel::Result(0);
        }
        if let (Some(offset), Some(at)) = (offset, error.and_then(|(_, at)| *at)) {
            tab.editor
                .update(cx, |editor, cx| editor.mark_error(offset + at, cx));
        }
        // Once a run of several is over, by its last.
        let is_over = tab.batch.current() == tab.batch.len();
        if !last.failed
            && is_over
            && let Some(at) = self.tab_index(number)
        {
            self.ran_early.retain(|(early, _)| *early != number);
            if self.assistant.read(cx).reads_tables() {
                // Its own copy: history keeps the other.
                self.ran_early.push((number, sql.clone()));
            } else {
                self.call_after(at, &sql);
                self.refresh_tray(cx);
                self.note_tabs(cx);
            }
        }
        cx.notify();
        if let Link::Open {
            label, connection, ..
        } = &self.link
        {
            // Copied into the job: the store's thread outlives this call.
            let connection_label = label.clone();
            let database: Box<str> = connection.database().into();
            let error = error.map(|(message, _)| message.clone());
            let duration_ms = u32::try_from(took.as_millis()).unwrap_or(u32::MAX);
            cx.global::<Local>().send(move |store| {
                let ran = sequelizer_store::Ran {
                    scope: Scope {
                        connection: &connection_label,
                        database: &database,
                    },
                    sql: &sql,
                    actor: sequelizer_store::Actor::Person,
                    duration_ms,
                    rows,
                    error: error.as_deref(),
                };
                // History is a convenience: a failed write must not stop work.
                store.record(&ran).ok();
            });
            // The store's jobs run in order, so this reads the new entry.
            if self.history_shown() {
                self.load_history(cx);
            }
        }
        if let Some(sql) = ran {
            self.ran_for_optimise(number, &sql, took, cx);
            self.ran_for_monitor(number, &sql, cx);
        }
        // Asked before the next statement is sent: the connection answers
        // in order, so this is the session as this statement left it.
        if let Some(connection) = self.link.connection() {
            let asking = connection.transaction();
            cx.spawn(async move |shell, cx| {
                // A connection gone says so on its next statement.
                if let Ok(state) = asking.await {
                    shell
                        .update(cx, |shell, cx| shell.transaction_is(state, cx))
                        .ok();
                }
            })
            .detach();
        }
        if owner == Some(number) {
            self.start_next(number, Some(window), cx);
        }
        // An error, or its end, shows in the assistant's tray.
        self.refresh_tray(cx);
    }

    /// A statement left the session in `state`.
    fn transaction_is(&mut self, state: sequelizer_engine::Transaction, cx: &mut Context<Self>) {
        if self.txn.ran(state, std::time::Instant::now()) {
            // Its age is written in minutes: redrawn once a minute while
            // it is open, and not at all once it ends (the task drops).
            self.txn.tick = Some(cx.spawn(async move |shell, cx| {
                loop {
                    cx.background_executor().timer(txn::TICK).await;
                    if shell.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        self.look_after_change(cx);
        cx.notify();
    }

    /// Runs `sql`, which the window wrote (BEGIN, COMMIT, ROLLBACK), in the
    /// active tab as if typed there, so it is recorded like any other.
    fn run_own(&mut self, sql: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let number = tab.number;
        if self.link.connection().is_none() || tab.running.is_some() {
            return;
        }
        if let Some(owner) = self.cursor_owner.filter(|owner| *owner != number)
            && let Some(other) = self.tab_index(owner).and_then(|i| self.tabs.get(i))
        {
            for grid in other.grids() {
                grid.update(cx, ResultGrid::release);
            }
        }
        self.cursor_owner = Some(number);
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.more.clear();
        tab.batch = Batch::new(vec![Queued {
            sql: sql.into(),
            offset: None,
            start: (1, 1),
        }]);
        self.start_next(number, None, cx);
    }

    /// Whether this workspace may close now, with the window or on its
    /// own. With a transaction open it asks first, and closes once the
    /// person agrees.
    pub fn may_close(
        &mut self,
        closing: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.txn.let_go || !self.txn.state().is_open() {
            self.keep_last(cx);
            return true;
        }
        let Link::Open { label, .. } = &self.link else {
            self.keep_last(cx);
            return true;
        };
        let label = label.to_string();
        let what = match closing {
            Closing::Window => "Closing the window",
            Closing::Connection => "Closing the connection",
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("A transaction is open on {label}"),
            Some(&format!(
                "{what} rolls it back: what it changed is undone, \
                 and the locks it holds are let go."
            )),
            &["Roll Back and Close", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |shell, cx| {
            if answer.await == Ok(0) {
                shell
                    .update_in(cx, |shell, window, cx| {
                        shell.txn.let_go = true;
                        shell.keep_last(cx);
                        match closing {
                            Closing::Window => window.remove_window(),
                            Closing::Connection => cx.emit(PageEvent::Leave),
                        }
                    })
                    .ok();
            }
        })
        .detach();
        false
    }

    /// Closes this connection's workspace, asking first while a
    /// transaction is open.
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(Closing::Connection, window, cx) {
            cx.emit(PageEvent::Leave);
        }
    }

    /// What the window calls this workspace: its connection's name.
    /// The connection this window holds, while it is open.
    pub fn connection(&self) -> Option<&Connection> {
        self.link.connection().filter(|c| !c.has_ended())
    }

    pub fn label(&self) -> SharedString {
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

    /// `SEQUELIZER_DEV_RUN2`: after the first tab's statement succeeds, a
    /// second tab runs this one on the same connection, which releases the
    /// first tab's rows. For development, never in normal use.
    fn dev_second_tab(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        // `SEQUELIZER_DEV_EXPORT=1`: Export, once the rows are in.
        if std::env::var_os("SEQUELIZER_DEV_EXPORT").is_some() && self.exporting.is_none() {
            self.export_rows(window, cx);
        }
        // `SEQUELIZER_DEV_CHART=1`: Chart, beside its rows; `save`: Save as
        // question.
        if let Some(way) = std::env::var_os("SEQUELIZER_DEV_CHART") {
            if way == "save" {
                self.save_tab_as_question(window, cx);
            } else {
                self.show_panel(Panel::Chart, cx);
            }
        }
        let first_succeeded = number == 1
            && self.tabs.len() == 1
            && self
                .active_tab()
                .and_then(|tab| tab.last)
                .is_some_and(|last| !last.failed);
        if first_succeeded && std::env::var_os("SEQUELIZER_DEV_RUN2").is_some() {
            self.new_tab("", window, cx);
            self.dev_run("SEQUELIZER_DEV_RUN2", cx);
        }
    }

    // ---- Appearance and layout ----

    // ---- The assistant ----

    /// Tells the assistant which connection the window is on.
    /// Where the window is, for what works on its database.
    fn place_here(&self) -> Option<Place> {
        let Link::Open { label, connection } = &self.link else {
            return None;
        };
        Some(Place {
            // Copies of whoever asks: read in tasks of their own.
            label: label.clone(),
            database: connection.database().into(),
            engine: engine_for_ai(connection).into(),
            // The assistant's place outlives this borrow of the window.
            environment: self.environment().cloned(),
            saved: self.saved.clone(),
            knowledge: self.knowledge_key(label, connection.database()),
            connection: Connection::clone(connection),
        })
    }

    /// Tells the assistant and the sections which database this is.
    fn place_sections(&self, cx: &mut Context<Self>) {
        self.place_assistant(cx);
        self.place_questions(cx);
    }

    fn place_assistant(&self, cx: &mut Context<Self>) {
        let Some(place) = self.place_here() else {
            return;
        };
        Self::dev_remember(&place, cx);
        self.refresh_tray(cx);
        self.assistant.update(cx, |assistant, cx| {
            assistant.set_place(place, cx);
            assistant.refresh(cx);
        });
    }

    /// The saved connection, while the window is on its own database.
    fn own_database(&self, database: &str) -> Option<&SavedConnection> {
        self.saved.as_ref().filter(|s| *s.database == *database)
    }

    /// Where knowledge about `database` is kept: its database's, when it
    /// is this saved connection's own; else this connection's.
    fn knowledge_key(&self, label: &str, database: &str) -> (Box<str>, Box<str>) {
        self.own_database(database).map_or_else(
            || (label.into(), database.into()),
            |saved| {
                let key = sequelizer_store::database_key(saved.group.id);
                (key.into(), Box::default())
            },
        )
    }

    /// `SEQUELIZER_DEV_REMEMBER=<schema.table>:<note>` adds a line to what
    /// is known of the table, as a person would. The store's jobs run in
    /// order, so the assistant reads it straight after.
    fn dev_remember(place: &Place, cx: &App) {
        let Ok(given) = std::env::var("SEQUELIZER_DEV_REMEMBER") else {
            return;
        };
        let Some((table, note)) = given.split_once(':') else {
            return;
        };
        let Some((schema, table)) = table.split_once('.') else {
            return;
        };
        let name = sequelizer_context::Name::new(schema, table);
        // Owned by the store's job.
        let ((label, database), note) = (place.knowledge.clone(), note.to_owned());
        cx.global::<Local>().send(move |store| {
            let scope = Scope {
                connection: &label,
                database: &database,
            };
            // Only a development aid: a failed read or write shows as no line.
            let before = store
                .knowledge(scope, Some(&name))
                .ok()
                .flatten()
                .map_or_default(|known| known.text);
            let text = if before.is_empty() {
                format!("## Watch out for\n- {note}")
            } else {
                format!("{before}\n- {note}")
            };
            let write = sequelizer_store::Write {
                text: &text,
                shape: None,
                by_ai: false,
                what: "You added a line",
                at: SystemTime::now(),
            };
            store.write_knowledge(scope, Some(&name), write).ok();
        });
    }

    /// What the active tab shows, for the assistant's tray.
    fn looking_at(&self, cx: &App) -> Vec<Chip> {
        if self.converse_shown() {
            return self.converse.view.read(cx).tray();
        }
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let chip = |label, text: &str, sql| Chip {
            label,
            text: text.into(),
            sql,
        };
        if let Some(object) = &tab.object {
            return vec![match &object.view {
                Shown::Table(view) => {
                    let (schema, name) = view.read(cx).names();
                    chip("Table", &format!("{schema}.{name}"), false)
                }
                Shown::Arrived(_) => chip(
                    "Screen",
                    "The database's own page: its tables, most used first",
                    false,
                ),
                Shown::Schema(_) => chip(
                    "Schema",
                    tab.title.as_ref().map_or("", |title| title.as_ref()),
                    false,
                ),
                Shown::Changed(_) => chip("Screen", "What changed in the structure", false),
                Shown::Database(_) => chip("Screen", "The database's environments", false),
                Shown::Compare(view) => chip(
                    "Screen",
                    &format!("Compare {}", view.read(cx).title()),
                    false,
                ),
                Shown::Other(_) => chip(
                    "Object",
                    tab.title.as_ref().map_or("", |title| title.as_ref()),
                    false,
                ),
            }];
        }
        let mut chips: Vec<Chip> = sql_chip(tab.editor.read(cx).slice(0..TRAY_BYTES))
            .into_iter()
            .collect();
        if let Some(message) = tab.shown().read(cx).error_message() {
            chips.push(chip("Error", message, false));
        }
        chips
    }

    /// Gives the assistant what the active tab shows now, while it is open.
    fn refresh_tray(&self, cx: &mut Context<Self>) {
        if self.dock == Dock::Assistant || self.converse_shown() {
            let tray = self.looking_at(cx);
            let added = self.converse_shown();
            // An answer's SQL applies to the query tab in front, not one a full page covers.
            let target = self
                .active_tab()
                .filter(|tab| tab.object.is_none() && !self.off_work())
                .map(QueryTab::name);
            self.assistant.update(cx, |assistant, cx| {
                assistant.set_tray(tray, added, cx);
                assistant.set_target(target, cx);
            });
        }
    }

    /// Whether AI is on for this window's connection: nothing of it is
    /// shown or done otherwise.
    fn ai_on(&self, cx: &App) -> bool {
        ai_switch::on(self.saved.as_ref().map(|saved| saved.id), cx)
    }

    /// AI was turned on or off, here or in the whole app, or the window's
    /// connection became another: what it shows of AI follows. Turned off,
    /// what the AI is doing ends too, and what it did stays.
    fn ai_switched(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = self.ai_on(cx);
        for tab in &self.tabs {
            tab.editor.update(cx, |editor, cx| {
                editor.set_hint(on.then_some(AI_HINT), cx);
            });
            for grid in tab.grids() {
                grid.update(cx, |grid, cx| {
                    grid.offer_fix(on);
                    cx.notify();
                });
            }
        }
        if ai_switch::is_off(self.saved.as_ref().map(|saved| saved.id), cx) {
            if self.editing.is_some() {
                self.close_edit(false, window, cx);
            }
            for tab in &self.tabs {
                if let Some(view) = tab.object.as_ref().and_then(ObjectTab::table) {
                    view.update(cx, |view, cx| view.stop_narrowing(cx));
                }
            }
            self.assistant.update(cx, Assistant::turned_off);
            self.questions
                .view
                .update(cx, questions::Questions::stop_reshaping);
            self.dashboards
                .view
                .update(cx, dashboards::Dashboards::stop_reshaping);
            if let Some(meaning) = &self.meaning {
                meaning.view.update(cx, Meaning::turned_off);
            }
            let docked = self.dock == Dock::Assistant;
            self.dock = Dock::Hidden;
            if self.converse_shown() {
                self.show_tab(self.active, window, cx);
            } else if docked && self.surface == Surface::Work && !self.finding {
                // Typing was in the panel, perhaps: back to the tab.
                self.show_tab(self.active, window, cx);
            }
        } else if on {
            self.assistant
                .update(cx, |assistant, cx| assistant.refresh(cx));
        }
        cx.notify();
    }

    fn open_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        self.dock = Dock::Assistant;
        self.refresh_tray(cx);
        self.assistant
            .update(cx, |assistant, cx| assistant.refresh(cx));
        self.assistant.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn toggle_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.converse_shown() {
            // The same conversation, beside the work.
            self.show_tab(self.active, window, cx);
            self.open_assistant(window, cx);
        } else if self.dock == Dock::Assistant {
            self.dock = Dock::Hidden;
            self.show_tab(self.active, window, cx);
        } else {
            self.open_assistant(window, cx);
        }
    }

    /// Asks the assistant `question` about what the active tab shows.
    fn ask_assistant(&mut self, question: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        if !self.converse_shown() {
            self.open_assistant(window, cx);
        }
        self.assistant
            .update(cx, |assistant, cx| assistant.ask(question, cx));
    }

    /// The inline edit open goes on with the tables just read.
    fn tables_read(&self, cx: &mut Context<Self>) {
        if let Some((_, edit, _)) = &self.editing {
            let catalog = self.assistant.read(cx).catalog();
            edit.update(cx, |edit, cx| edit.tables_read(catalog, cx));
        }
    }

    /// Whether what stands where a statement goes in `editor` is plain
    /// words, which ⌘↵ writes as SQL there.
    fn writes_here(&self, editor: &Entity<SqlEditor>, cx: &App) -> bool {
        self.ai_on(cx) && editor.read(cx).sentence().is_some()
    }

    /// ⇧⌘I: opens the inline edit above the statement under the cursor,
    /// or the selection. Again, or on a tab without SQL, closes it,
    /// undoing a change it shows. Where plain words stand, it asks for
    /// them at once; where nothing does, it writes a new statement.
    fn edit_with_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_on(cx) {
            return;
        }
        if self.editing.is_some() {
            self.close_edit(false, window, cx);
            return;
        }
        let Some(tab) = self.active_tab().filter(|tab| tab.object.is_none()) else {
            return;
        };
        let (number, editor) = (tab.number, Entity::clone(&tab.editor));
        // No statement there: the bar writes a new one at the cursor.
        let (range, words) = {
            let editor = editor.read(cx);
            let words = editor.sentence().is_some();
            let range = editor.statement().unwrap_or_else(|| editor.at_cursor());
            (range, words)
        };
        let assistant = self.assistant.read(cx);
        let Some(place) = assistant.place().cloned() else {
            return;
        };
        let (catalog, reading) = (assistant.catalog(), assistant.reads_tables());
        // The statement's text, kept to check it hasn't changed when the
        // change is shown.
        let before = editor.read(cx).slice(range.clone()).to_owned();
        let start = range.start;
        // A queue handle: the bar plans each change on it.
        let connection = self.link.connection().cloned();
        let edit = cx.new(|cx| {
            let edit = InlineEdit::new(place, catalog, range, &before, window, cx)
                .with_connection(connection)
                .while_reading(reading);
            if words || before.trim().is_empty() {
                edit.writing(cx)
            } else {
                edit
            }
        });
        let events = cx.subscribe_in(
            &edit,
            window,
            move |shell, edit, event: &EditEvent, window, cx| match event {
                EditEvent::Propose {
                    range,
                    before,
                    after,
                } => {
                    let shown = shell.edit_editor().is_some_and(|editor| {
                        editor.update(cx, |editor, cx| {
                            editor.propose(range.clone(), before, after, cx)
                        })
                    });
                    if !shown {
                        edit.update(cx, InlineEdit::stale);
                    }
                }
                EditEvent::Keep => shell.close_edit(true, window, cx),
                EditEvent::Close => shell.close_edit(false, window, cx),
            },
        );
        editor.update(cx, |editor, cx| {
            editor.open_room(start, assistant::edit::ROOM_ROWS, edit.clone().into(), cx);
        });
        edit.read(cx).focus_handle(cx).focus(window, cx);
        if words {
            edit.update(cx, |edit, cx| edit.ask(before.trim(), false, cx));
        }
        self.editing = Some((number, edit, events));
        cx.notify();
    }

    /// "Add to Query 2": an answer's SQL added below everything in the
    /// query tab in front, as its own statement; nothing there is replaced.
    fn add_answer_sql(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.close_edit(false, window, cx);
        }
        self.add_to_query(sql, window, cx);
    }

    /// "Fix it": the inline edit on the statement that failed, asked to
    /// fix the error.
    fn fix_error(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.close_edit(false, window, cx);
        }
        // The statement that failed: where the server placed its error,
        // else the start of the one that failed in a run of several.
        if let Some(tab) = self.active_tab() {
            let failed = tab.batch.failed_at();
            tab.editor.update(cx, |editor, cx| {
                if let Some(start) = failed {
                    editor.go_to(start, cx);
                }
                editor.go_to_error(cx);
            });
        }
        self.edit_with_ai(window, cx);
        if let Some((_, edit, _)) = &self.editing {
            edit.update(cx, |edit, cx| edit.ask(words, false, cx));
        }
    }

    /// The editor the inline edit is open on.
    fn edit_editor(&self) -> Option<Entity<SqlEditor>> {
        let (number, ..) = self.editing.as_ref()?;
        self.tabs
            .iter()
            .find(|tab| tab.number == *number)
            .map(|tab| Entity::clone(&tab.editor))
    }

    /// Closes the inline edit, keeping the change it shows or undoing it.
    fn close_edit(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.edit_editor();
        self.editing = None;
        if let Some(editor) = editor {
            editor.update(cx, |editor, cx| {
                if keep {
                    editor.keep(cx);
                } else {
                    editor.reject(cx);
                }
                editor.close_room(cx);
                editor.focus_handle(cx).focus(window, cx);
            });
        }
        cx.notify();
    }

    /// The assistant's keys: ⌘I shows it, ⇧⌘I edits with it.
    /// Saved SQL and the database's own page: places the window shows.
    fn place_actions(root: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        root.on_action(cx.listener(|shell, _: &ShowSaved, window, cx| {
            shell.show_query_list(QueryList::Saved, window, cx);
        }))
        .on_action(cx.listener(|shell, _: &ShowDatabase, window, cx| {
            shell.show_page(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &ShowChanged, window, cx| {
            shell.open_changed(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &GoBack, window, cx| {
            shell.go_back(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &GoForward, window, cx| {
            shell.go_forward(window, cx);
        }))
    }

    fn assistant_actions(root: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        root.on_action(cx.listener(|shell, _: &ToggleAssistant, window, cx| {
            shell.toggle_assistant(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &EditWithAi, window, cx| {
            shell.edit_with_ai(window, cx);
        }))
        .on_action(cx.listener(|shell, _: &NewConversation, window, cx| {
            if shell.ai_on(cx) {
                shell.open_converse(window, cx);
                shell.new_conversation(window, cx);
            }
        }))
    }

    /// `SEQUELIZER_DEV_EDIT_AI`, once the catalog is read: opening the edit
    /// needs the window, which only drawing has.
    fn dev_edit_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(instruction) = self.dev_edit.take() {
            cx.defer_in(window, move |shell, window, cx| {
                shell.edit_with_ai(window, cx);
                if let Some((_, edit, _)) = &shell.editing {
                    // A trailing `!` applies the change too.
                    let (words, apply) = instruction
                        .strip_suffix('!')
                        .map_or((instruction.as_str(), false), |words| (words, true));
                    // Empty words just open the bar.
                    if !words.is_empty() {
                        edit.update(cx, |edit, cx| edit.ask(words, apply, cx));
                    }
                }
            });
        }
    }

    /// `SEQUELIZER_DEV_ASK=<question>[||<follow-up>]`: asks once the
    /// catalog is read.
    fn dev_ask(&mut self, cx: &mut Context<Self>) {
        if let Ok(instruction) = std::env::var("SEQUELIZER_DEV_EDIT_AI")
            && self.editing.is_none()
        {
            self.dev_edit = Some(instruction);
            cx.notify();
        }
        // `SEQUELIZER_DEV_QUESTION=<step>;…` walks Questions (its `dev.rs`).
        if std::env::var_os("SEQUELIZER_DEV_QUESTION").is_some() {
            self.surface = Surface::Questions;
            self.load_conversations(cx);
            cx.notify();
        }
        // `SEQUELIZER_DEV_DASHBOARD=<step>;…` walks Dashboards, once
        // Questions' own steps are taken.
        if std::env::var_os("SEQUELIZER_DEV_DASHBOARD").is_some() {
            self.surface = Surface::Dashboards;
            cx.notify();
        }
        // `SEQUELIZER_DEV_OPTIMISE=<step>;…` walks Optimise.
        if std::env::var_os("SEQUELIZER_DEV_OPTIMISE").is_some() {
            self.surface = Surface::Optimise;
            self.optimise
                .view
                .update(cx, optimise::Optimise::read_if_old);
            cx.notify();
        }
        // `SEQUELIZER_DEV_MONITOR=<step>;…` walks Monitor.
        if std::env::var_os("SEQUELIZER_DEV_MONITOR").is_some() {
            self.surface = Surface::Monitor;
            cx.notify();
        }
        // `SEQUELIZER_DEV_LAKE=<step>;…` walks Lake.
        if std::env::var_os("SEQUELIZER_DEV_LAKE").is_some() && self.can().snapshots {
            self.surface = Surface::Lake;
            self.lake.view.update(cx, |view, cx| view.look(cx));
            cx.notify();
        }
        // `SEQUELIZER_DEV_CONVERSE=1` shows Converse; what is composed or
        // asked below is then composed or asked there.
        if std::env::var_os("SEQUELIZER_DEV_CONVERSE").is_some() && self.ai_on(cx) {
            self.surface = Surface::Converse;
            self.load_conversations(cx);
            self.refresh_tray(cx);
            cx.notify();
        }
        let dock = if self.converse_shown() {
            Dock::Hidden
        } else {
            Dock::Assistant
        };
        // `SEQUELIZER_DEV_COMPOSE=<text>` types into the composer (`\n`
        // a new line), without asking.
        if let Ok(text) = std::env::var("SEQUELIZER_DEV_COMPOSE") {
            self.dock = dock;
            self.assistant.update(cx, |assistant, cx| {
                assistant.compose(&text.replace("\\n", "\n"), cx);
            });
        }
        let Ok(question) = std::env::var("SEQUELIZER_DEV_ASK") else {
            return;
        };
        if self.assistant.read(cx).busy() {
            return;
        }
        self.dock = dock;
        self.refresh_tray(cx);
        // `first||second` asks second as a follow-up once first is answered.
        let (first, then) = question
            .split_once("||")
            .map_or((question.as_str(), None), |(a, b)| (a, Some(b)));
        self.assistant.update(cx, |assistant, cx| {
            assistant.ask(first, cx);
            if let Some(then) = then {
                assistant.queue(then);
            }
        });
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
                            shell.finding = false;
                            let active = shell.active;
                            shell.show_tab(active, window, cx);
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
        let row = row
            .when(self.list_open, |row| row.child(self.list(palette, cx)))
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
            );
        // Entity handles are cheap references.
        row.when(self.dock == Dock::Assistant, |row| {
            row.child(self.assistant.clone())
        })
    }

    /// Shows one of the active tab's results, or its plan.
    /// Hides or shows the list beside the rail, whichever section is in
    /// front.
    fn toggle_list(&mut self, cx: &mut Context<Self>) {
        self.list_open = !self.list_open;
        let open = self.list_open;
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

    fn show_panel(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.panel = panel;
        }
        cx.notify();
    }

    /// Reads the connection's conversations again.
    fn load_conversations(&self, cx: &mut Context<Self>) {
        let Scope {
            connection,
            database,
        } = self.link.scope();
        let shown = self.assistant.read(cx).thread();
        self.conversations.update(cx, |list, cx| {
            list.set_shown(shown, cx);
            list.load(connection, database, cx);
        });
    }

    /// Reads the open connection's history again.
    fn load_history(&self, cx: &mut Context<Self>) {
        let Scope {
            connection,
            database,
        } = self.link.scope();
        self.history
            .update(cx, |list, cx| list.load(connection, database, cx));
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

/// How much of a query tab the assistant's tray looks at: it is for a
/// query, not a whole migration script, and it is read on every edit while
/// it is open.
const TRAY_BYTES: usize = 16_384;

/// A query tab's SQL for the assistant, cut to what a question takes with
/// it; `None` for a blank one.
fn sql_chip(text: &str) -> Option<Chip> {
    let sql = text.trim();
    let end = sql
        .char_indices()
        .nth(4_000)
        .map_or(sql.len(), |(at, _)| at);
    (!sql.is_empty()).then(|| Chip {
        label: "SQL",
        text: sql.get(..end).unwrap_or(sql).into(),
        sql: true,
    })
}

/// Notes the saved connection `id` was opened, and on what version, so the
/// Connections window lists it first and says what it runs.
fn record_opened(id: i64, connection: &Connection, cx: &App) {
    let version = connection.version().to_string();
    let token = connection.token_changes();
    cx.global::<Local>().send(move |store| {
        // Only the list's order and its version line depend on it.
        store.connection_opened(id, &version).ok();
        if let Some(changes) = token {
            let kept = if changes { "changes" } else { "reads" };
            store.set_setting(&crate::db::token_key(id), kept).ok();
        }
    });
}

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
            .on_action(cx.listener(|shell, _: &Reconnect, _, cx| {
                shell.reconnect_any(cx);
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
                    shell.close_tab(shell.active, window, cx);
                }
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
            .on_action(|_: &ToggleAppearance, _, cx| theme::toggle_look(cx))
            .on_action(cx.listener(|shell, _: &GoToObject, window, cx| {
                shell.go_to_object("", window, cx);
            }))
            .on_action(cx.listener(|shell, _: &crate::CloseWindow, window, cx| {
                shell.close_window(window, cx);
            }))
            .on_action(cx.listener(|shell, _: &Commands, window, cx| {
                shell.find("", Mode::Commands, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &SaveSql, window, cx| {
                shell.save_sql(false, window, cx);
            }))
            .on_action(cx.listener(|shell, what: &MarkEvent, window, cx| {
                shell.mark_event(*what, window, cx);
            }))
            .on_action(cx.listener(|shell, _: &SaveSqlAs, window, cx| {
                shell.save_sql(true, window, cx);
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
