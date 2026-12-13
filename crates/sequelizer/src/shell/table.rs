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
mod import;
pub(super) mod knowledge;
mod review;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, Window, anchored,
    deferred, div, prelude::*, px, rgb,
};
use sequelizer_engine::{
    ColumnDefault, ConstraintKind, DdlOptions, DdlSection, Distinct, IndexKind, Privileges,
    Reference, Script, Shape, TableDetails, TriggerState,
};

use super::profile::{self, Profiled};
use crate::assets::Icon;
use crate::db::{Connection, TableRead};
use crate::editor::{Source, SqlEditor};
use crate::grid::{ResultEvent, ResultGrid};
use crate::shell::filters::{FilterBar, FilterEvent};
use crate::theme::size::{
    CARD_HEAD, CARD_ROW, ICON_SMALL, RADIUS_LARGE, RADIUS_SMALL, S1, S2, S3, S4, S6, TABS,
};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, badge, icon};
use crate::units;
use sequelizer_engine::filter::{Filter, Test};

/// The table tab's sub-tabs, in the order they show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sub {
    Knowledge,
    Data,
    Profile,
    Structure,
    Indexes,
    Relations,
    Triggers,
    Policies,
    Grants,
    Ddl,
}

impl Sub {
    const ALL: [Self; 10] = [
        Self::Knowledge,
        Self::Data,
        Self::Profile,
        Self::Structure,
        Self::Indexes,
        Self::Relations,
        Self::Triggers,
        Self::Policies,
        Self::Grants,
        Self::Ddl,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Knowledge => "Knowledge",
            Self::Data => "Data",
            Self::Profile => "Profile",
            Self::Structure => "Structure",
            Self::Indexes => "Indexes",
            Self::Relations => "Relations",
            Self::Triggers => "Triggers",
            Self::Policies => "Policies",
            Self::Grants => "Grants",
            Self::Ddl => "Info & DDL",
        }
    }

    /// `SEQUELIZER_DEV_SUBTAB`'s words for each.
    fn named(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sub| {
            let first = sub.label().split(' ').next().unwrap_or_default();
            first.eq_ignore_ascii_case(word)
                || (*sub == Self::Ddl && word.eq_ignore_ascii_case("ddl"))
        })
    }

    /// How many the tab's label counts, once the table is read.
    fn count(self, details: &TableDetails) -> Option<usize> {
        let counts = details.counts();
        match self {
            Self::Knowledge | Self::Data | Self::Profile | Self::Ddl => None,
            Self::Structure => Some(counts.columns),
            Self::Indexes => Some(counts.indexes),
            Self::Relations => Some(counts.relations),
            Self::Triggers => Some(counts.triggers),
            Self::Policies => Some(counts.policies),
            Self::Grants => Some(counts.grants),
        }
    }
}

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TableEvent {
    /// Read the table again.
    Refresh,
    /// Read the table's statistics for its Profile.
    ReadProfile,
    /// Open this text in a new query tab.
    OpenSql(String),
    /// The table has no key to page by: show Data through the tab's own
    /// statement and the server cursor instead.
    NoKey,
    /// The filters changed: read Data again through them.
    Filtered,
    /// The reviewed edits are to be committed: run them on the
    /// connection.
    Commit,
    /// A file to export to was chosen: read the rows into it.
    Export,
    /// An import is to be checked or run on the connection.
    Import,
    /// Draft the table's knowledge with the AI: the tab says what to.
    DraftKnowledge(Entity<knowledge::KnowledgeView>),
    /// Show the table in the Atlas.
    OpenInAtlas,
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

/// The DDL sub-tab: what the script includes, the script itself once
/// built, and the editor showing it.
struct Ddl {
    options: DdlOptions,
    /// Built when the sub-tab first shows, and again when an option changes.
    script: Option<Script>,
    editor: Entity<SqlEditor>,
}

pub(super) struct TableView {
    appearance: Appearance,
    focus: FocusHandle,
    schema: SharedString,
    name: SharedString,
    /// Where it is: "prod-orders · orders · public".
    place: SharedString,
    read: Read,
    shown: Sub,
    /// Knowledge: what people wrote about the table.
    knowledge: Entity<knowledge::KnowledgeView>,
    profile: Profiled,
    /// The tab's results grid: Data.
    grid: Entity<ResultGrid>,
    /// Whether the server records when an index was last used.
    index_last_used: bool,
    ddl: Ddl,
    /// Data is read through the cursor: the table has no key.
    keyless: bool,
    /// Which list shows under the DDL; `None` when closed.
    uses: Option<Uses>,
    /// Data's filters, over the grid.
    filters: Entity<FilterBar>,
    _filter_events: Subscription,
    _knowledge_events: Subscription,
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
    import: Option<import::ImportDialog>,
    /// A menu of Data's bar, while open.
    menu: Option<DataMenu>,
    /// `SEQUELIZER_DEV_DATA_OPEN`: what to open once Data's rows come.
    dev_open: Option<String>,
    /// The connection Data reads its rows on when it is first shown: a
    /// table opens on Structure, and no row is read until Data is asked
    /// for.
    waiting: Option<Connection>,
}

/// The menus of Data's bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DataMenu {
    CopyAs,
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

/// The lists under the DDL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uses {
    DependsOn,
    UsedBy,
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
    pub(super) place: String,
    pub(super) grid: Entity<ResultGrid>,
    pub(super) index_last_used: bool,
    pub(super) source: Source,
    pub(super) appearance: Appearance,
    /// On production, the connection's name, typed to commit edits.
    pub(super) confirm: Option<SharedString>,
    /// Where its knowledge is kept: the connection's label and the
    /// database.
    pub(super) scope: knowledge::KnowledgeScope,
}

impl TableView {
    /// The table's schema and name.
    pub(super) fn names(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }
}

impl TableView {
    /// The Knowledge tab, and its requests passed on to the shell.
    fn knowledge_view(
        scope: knowledge::KnowledgeScope,
        name: sequelizer_context::Name,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> (Entity<knowledge::KnowledgeView>, Subscription) {
        let view = cx.new(|cx| knowledge::KnowledgeView::new(scope, name, appearance, cx));
        let events =
            cx.subscribe(
                &view,
                |_, view, event: &knowledge::KnowledgeEvent, cx| match event {
                    knowledge::KnowledgeEvent::Draft => cx.emit(TableEvent::DraftKnowledge(view)),
                    knowledge::KnowledgeEvent::Changed => {}
                },
            );
        (view, events)
    }

    pub(super) fn new(opened: Opened<'_>, window: &Window, cx: &mut Context<Self>) -> Self {
        let Opened {
            schema,
            name,
            place,
            grid,
            index_last_used,
            source,
            appearance,
            confirm,
            scope,
        } = opened;
        let (knowledge, knowledge_events) = Self::knowledge_view(
            scope,
            sequelizer_context::Name::new(schema, name),
            appearance,
            cx,
        );
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor.set_appearance(appearance, cx);
            editor
        });
        let filters = cx.new(|cx| FilterBar::new(appearance, cx));
        let filter_events = cx.subscribe(&filters, |_, _, event: &FilterEvent, cx| match event {
            FilterEvent::Changed => cx.emit(TableEvent::Filtered),
        });
        let grid_events = cx.subscribe_in(
            &grid,
            window,
            |view, _, event: &ResultEvent, window, cx| match event {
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
                    view.filters.update(cx, |bar, cx| bar.counted(rows, cx));
                    if rows == 0 {
                        view.found_nothing(cx);
                    }
                }
                ResultEvent::CannotEdit {
                    column,
                    why,
                    anchor,
                } => view.explain_refusal(*column, *why, *anchor, cx),
                ResultEvent::Review => view.open_review(window, cx),
                _ => {}
            },
        );
        // A table opens on what people wrote about it, read from
        // Sequelizer's own file; its rows are read only once Data is
        // shown. SEQUELIZER_DEV_SUBTAB picks another, and Data's own
        // switches open on Data, for screenshots.
        let shown = std::env::var("SEQUELIZER_DEV_SUBTAB")
            .ok()
            .and_then(|word| Sub::named(&word))
            .unwrap_or_else(|| {
                if dev_wants_data() {
                    Sub::Data
                } else {
                    Sub::Knowledge
                }
            });
        Self {
            appearance,
            focus: cx.focus_handle(),
            // The view's own copies, for its header and its reads.
            schema: SharedString::from(schema.to_owned()),
            name: SharedString::from(name.to_owned()),
            place: place.into(),
            read: Read::Missing,
            shown,
            knowledge,
            profile: Profiled::NotRead,
            grid,
            index_last_used,
            ddl: Ddl {
                options: DdlOptions::default(),
                script: None,
                editor,
            },
            keyless: false,
            uses: Some(Uses::DependsOn),
            filters,
            _filter_events: filter_events,
            _knowledge_events: knowledge_events,
            login: SharedString::default(),
            // SEQUELIZER_DEV_SEE_READABLE=1 presses "Show the columns" for
            // screenshots. For development, never in normal use.
            see_readable: std::env::var_os("SEQUELIZER_DEV_SEE_READABLE").is_some(),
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
            dev_open: std::env::var("SEQUELIZER_DEV_DATA_OPEN").ok(),
            waiting: None,
        }
    }

    /// Lets go of the filter bar's connection: the window is moving to
    /// another database, and the next load brings the new one.
    pub(super) fn let_go(&mut self, cx: &mut Context<Self>) {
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
                if let Ok(Some(table)) = &read {
                    let details = table.details();
                    view.knowledge
                        .update(cx, |knowledge, cx| knowledge.set_table(details, cx));
                }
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
                view.ddl.script = None;
                if view.shown == Sub::Ddl {
                    view.build_ddl(cx);
                }
                // Statistics are read again only when Profile shows.
                view.profile = Profiled::NotRead;
                if view.shown == Sub::Profile {
                    view.read_profile(&connection, cx);
                }
                cx.notify();
            })
            .ok();
        });
        self.read = Read::Reading { _task: task };
        cx.notify();
    }

    /// Where it is, after the window moved to another database.
    pub(super) fn set_place(&mut self, label: &str, database: &str, cx: &mut Context<Self>) {
        self.place = format!("{label} · {database} · {}", self.schema).into();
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
        let bar = self.filters.read(cx);
        let estimate = bar
            .estimate()
            .unwrap_or_else(|| table.details().about.rows.unwrap_or(0));
        let source = crate::db::TableSource {
            // The read's own copy of the filters: the bar keeps its own.
            filters: bar.filters().into(),
            ..source
        };
        self.grid
            .update(cx, |grid, cx| grid.browse(connection, source, estimate, cx));
    }

    /// The table's foreign keys, once its details are read.
    pub(super) fn references(&self) -> Option<&[Reference]> {
        self.table().map(|t| t.details().points_to.as_slice())
    }

    /// Narrows Data by `filters` too; the rows are read again.
    pub(super) fn add_filters(&mut self, filters: Vec<Filter>, cx: &mut Context<Self>) {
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

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.knowledge
            .update(cx, |knowledge, cx| knowledge.set_appearance(appearance, cx));
        self.filters
            .update(cx, |bar, cx| bar.set_appearance(appearance, cx));
        self.ddl
            .editor
            .update(cx, |editor, cx| editor.set_appearance(appearance, cx));
        cx.notify();
    }

    fn table(&self) -> Option<&TableRead> {
        match &self.read {
            Read::Ready(table) => Some(table),
            _ => None,
        }
    }

    /// Browse: shows Data, read once the details come.
    pub(super) fn browse(&mut self, cx: &mut Context<Self>) {
        self.show_data(cx);
        cx.notify();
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
        if sub == Sub::Profile && matches!(self.profile, Profiled::NotRead) {
            cx.emit(TableEvent::ReadProfile);
        }
        cx.notify();
    }

    /// Reads the table's statistics on `connection`, for Profile.
    pub(super) fn read_profile(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        let reading = connection.profile(&self.schema, &self.name);
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.profile = match read {
                    Ok(profile) => Profiled::Ready(Box::new(profile)),
                    Err(error) => Profiled::Failed(error.to_string().into()),
                };
                cx.notify();
            })
            .ok();
        });
        self.profile = Profiled::Reading { _task: task };
        cx.notify();
    }

    /// Builds the script with the options chosen and puts it in the editor.
    fn build_ddl(&mut self, cx: &mut Context<Self>) {
        let Some(script) = self.table().map(|table| table.ddl(self.ddl.options)) else {
            return;
        };
        self.ddl.editor.update(cx, |editor, cx| {
            editor.replace_all(&script.text, cx);
            // Read from the top, not where replacing left the cursor.
            editor.go_to_line(0, cx);
        });
        self.ddl.script = Some(script);
    }

    fn toggle(&mut self, section: DdlSection, cx: &mut Context<Self>) {
        let options = &mut self.ddl.options;
        match section {
            DdlSection::Constraints => options.constraints = !options.constraints,
            DdlSection::Indexes => options.indexes = !options.indexes,
            DdlSection::Triggers => options.triggers = !options.triggers,
            DdlSection::Comments => options.comments = !options.comments,
            DdlSection::Grants => options.grants = !options.grants,
            DdlSection::Table | DdlSection::Policies => return,
        }
        self.build_ddl(cx);
        cx.notify();
    }

    fn toggle_if_not_exists(&mut self, cx: &mut Context<Self>) {
        self.ddl.options.if_not_exists = !self.ddl.options.if_not_exists;
        self.build_ddl(cx);
        cx.notify();
    }

    fn go_to_section(&self, line: usize, cx: &mut Context<Self>) {
        self.ddl
            .editor
            .update(cx, |editor, cx| editor.go_to_line(line, cx));
    }

    // ---- Drawing ----

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let summary = self.table().map(|table| summary(table.details()));
        let reading = matches!(self.read, Read::Reading { .. });
        div()
            .flex_none()
            .bg(rgb(palette.work))
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .px(px(S6))
                    .pt(px(S4))
                    .flex()
                    .items_start()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .body()
                                    .text_color(rgb(palette.muted))
                                    .truncate()
                                    .child(self.place.clone()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_end()
                                    .gap(px(S6))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .mono_headline()
                                            .text_color(rgb(palette.work_text))
                                            .truncate()
                                            .child(self.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .pb(px(3.))
                                            .body()
                                            .tabular()
                                            .text_color(rgb(palette.muted))
                                            .truncate()
                                            .child(summary.unwrap_or_else(|| {
                                                if reading { "Reading…" } else { "" }.to_owned()
                                            })),
                                    ),
                            ),
                    )
                    .children(self.known_line(palette, cx))
                    .child(
                        Button::new("refresh-table", "Refresh")
                            .kind(Kind::Quiet)
                            .small()
                            .disabled(reading)
                            .render(palette)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::Refresh))),
                    ),
            )
            .child(self.sub_tabs(palette, cx))
    }

    /// "Known: 3 of 7 columns · Open in Atlas", once the columns and the
    /// facts are read.
    fn known_line(&self, palette: &Palette, cx: &Context<Self>) -> Option<gpui::Stateful<Div>> {
        let (known, of) = self.knowledge.read(cx).known_columns()?;
        Some(
            div()
                .id("open-in-atlas")
                .debug_selector(|| "open-in-atlas".to_owned())
                .pt(px(S1))
                .small()
                .tabular()
                .cursor_pointer()
                .text_color(rgb(palette.muted))
                .hover(|s| s.text_color(rgb(palette.accent)))
                .child(format!("Known: {known} of {of} columns · Open in Atlas"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::OpenInAtlas))),
        )
    }

    fn sub_tabs(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let details = self.table().map(TableRead::details);
        let tabs = Sub::ALL.into_iter().map(|sub| {
            let here = sub == self.shown;
            let strong = palette.work_text;
            let count = details.and_then(|d| sub.count(d));
            div()
                .id(sub.label())
                .debug_selector(|| format!("sub-{}", sub.label()))
                .relative()
                .h_full()
                .px(px(S2 + 2.))
                .flex()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .when(here, |d| {
                    d.semibold().text_color(rgb(strong)).child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left(px(S1))
                            .right(px(S1))
                            .h(px(2.))
                            .rounded(px(1.))
                            .bg(rgb(palette.accent)),
                    )
                })
                .when(!here, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .child(sub.label())
                .children(count.map(|n| {
                    div()
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(n.to_string())
                }))
                .on_click(cx.listener(move |view, _, _, cx| view.show(sub, cx)))
        });
        div()
            .h(px(TABS))
            .px(px(S4))
            .flex()
            .items_center()
            .body()
            .children(tabs)
    }

    /// Reading, missing or failed: said in the middle of the body.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Option<Div> {
        let (title, words, retry): (String, String, bool) = match &self.read {
            Read::Ready(_) => return None,
            Read::Reading { .. } => (
                String::new(),
                "Reading the table’s details from the catalog…".to_owned(),
                false,
            ),
            Read::Missing => (
                format!("{} isn’t there any more", self.name),
                "It was dropped or renamed after the list was read. Refresh the explorer to \
                 see what is there now."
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
        let name = format!("{}.{}", self.schema, self.name);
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
                        "{column} = '{}' isn't among the {} values pg_stats lists for \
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

    /// Copy as's menu, under its button.
    fn copy_as_menu(palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        use crate::grid::CopyAs;
        use sequelizer_engine::export::Format;

        let item = |id: &'static str, label: &'static str, how: CopyAs| {
            crate::ui::menu_row(id, label, None, true, palette)
                .debug_selector(move || id.to_owned())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.menu = None;
                    view.grid.update(cx, |grid, cx| grid.copy_as(how, cx));
                    cx.notify();
                }))
        };
        div().absolute().top_full().right_0().child(deferred(
            anchored().anchor(gpui::Anchor::TopRight).child(
                crate::ui::menu_panel(palette)
                    .id("copy-as-menu")
                    .occlude()
                    .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                        view.menu = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .px(px(S2))
                            .py(px(S1))
                            .caption()
                            .text_color(rgb(palette.muted))
                            .child("The selection, or every row read"),
                    )
                    .child(item("copy-as-csv", "CSV", CopyAs::Text(Format::Csv)))
                    .child(item("copy-as-tsv", "TSV", CopyAs::Text(Format::Tsv)))
                    .child(item(
                        "copy-as-json",
                        "JSON lines",
                        CopyAs::Text(Format::JsonLines),
                    ))
                    .child(item(
                        "copy-as-markdown",
                        "Markdown",
                        CopyAs::Text(Format::Markdown),
                    ))
                    .child(item("copy-as-insert", "SQL INSERT", CopyAs::Insert)),
            ),
        ))
    }

    /// Data's bar: the filters, then what can be done with the rows.
    fn data_bar(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let insert = self.table().is_some_and(|t| t.details().writes.insert);
        let copy_menu =
            (self.menu == Some(DataMenu::CopyAs)).then(|| Self::copy_as_menu(palette, cx));
        div()
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(rgb(palette.border))
            // Entity handles are cheap references.
            .child(div().flex_1().min_w_0().child(self.filters.clone()))
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .pr(px(S3))
                    .child(
                        Button::new("copy-as", "Copy as")
                            .kind(Kind::Secondary)
                            .menu()
                            .small()
                            .render(palette)
                            .debug_selector(|| "copy-as".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.menu = match view.menu {
                                    Some(DataMenu::CopyAs) => None,
                                    None => Some(DataMenu::CopyAs),
                                };
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("export-open", "Export")
                            .kind(Kind::Secondary)
                            .small()
                            .render(palette)
                            .debug_selector(|| "export-open".to_owned())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_export(window, cx);
                            })),
                    )
                    .when(insert, |d| {
                        d.child(
                            Button::new("import-open", "Import")
                                .kind(Kind::Secondary)
                                .small()
                                .render(palette)
                                .debug_selector(|| "import-open".to_owned())
                                .on_click(cx.listener(|_, _, window, cx| {
                                    Self::choose_import(window, cx);
                                })),
                        )
                    })
                    .when(insert, |d| {
                        d.child(
                            Button::new("add-row-open", "Row")
                                .kind(Kind::Secondary)
                                .icon(Icon::Plus)
                                .small()
                                .render(palette)
                                .debug_selector(|| "add-row-open".to_owned())
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.open_add_row(window, cx);
                                })),
                        )
                    })
                    .children(copy_menu),
            )
    }

    fn body(&self, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        if self.shown == Sub::Knowledge {
            // Entity handles are cheap references.
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(self.knowledge.clone())
                .into_any_element();
        }
        if self.shown == Sub::Data
            && let Some(denied) = self.denied(palette, cx)
        {
            return denied;
        }
        if self.shown == Sub::Data {
            // Entity handles are cheap references.
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .when(!self.keyless && self.table().is_some(), |d| {
                    d.child(self.data_bar(palette, cx))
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
        if let Some(note) = self.not_ready(palette, cx) {
            return div().flex_1().child(note).into_any_element();
        }
        let Some(table) = self.table() else {
            return div().flex_1().into_any_element();
        };
        let details = table.details();
        if self.shown == Sub::Ddl {
            return self.ddl_tab(details, palette, cx).into_any_element();
        }
        let cards: Vec<AnyElement> = match self.shown {
            Sub::Profile => profile::cards(&self.profile, details, now(), palette),
            Sub::Structure => structure(details, palette),
            Sub::Indexes => {
                let mut cards = indexes(details, self.index_last_used, palette);
                cards.extend(Self::unused(details, palette, cx));
                cards
            }
            Sub::Relations => vec![relations(&self.name, details, palette)],
            Sub::Triggers => vec![triggers(&self.name, details, palette)],
            Sub::Policies => vec![policies(&self.name, details, palette)],
            Sub::Grants => vec![grants(details, palette)],
            Sub::Knowledge | Sub::Data | Sub::Ddl => Vec::new(),
        };
        div()
            .id("table-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(cards)
            .into_any_element()
    }

    /// A callout for each index never scanned since the counters began
    /// that backs no constraint: what dropping it frees, and the statement
    /// to drop it, drafted in a SQL tab for the person to run.
    fn unused(details: &TableDetails, palette: &Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let since = if details.about.stats_since.is_some() {
            "since the reset"
        } else {
            "since statistics began"
        };
        unused_indexes(details)
            .enumerate()
            .map(|(i, index)| {
                // The listener's own copy of the name, for the statement.
                let name = index.name.clone();
                card(palette)
                    .px(px(S4))
                    .py(px(S3))
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .body()
                            .text_color(rgb(palette.work_text))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .child(div().mono().semibold().child(index.name.to_string()))
                                    .child(format!(
                                        "\u{a0}has never been used {since} and backs no \
                                         constraint. Dropping it frees {}.",
                                        units::bytes(index.bytes)
                                    )),
                            ),
                    )
                    .child(
                        Button::new(("draft-drop", i), "Draft DROP")
                            .small()
                            .render(palette)
                            .debug_selector(|| format!("draft-drop-{i}"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(table) = view.table() {
                                    cx.emit(TableEvent::OpenSql(table.drop_index(&name)));
                                }
                            })),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn ddl_tab(&self, details: &TableDetails, palette: &Palette, cx: &Context<Self>) -> Div {
        let lines = self.ddl.script.as_ref().map_or(0, Script::line_count);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(info(details, palette))
            .child(self.ddl_options(palette, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(self.sections(lines, palette, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex_none()
                                    .h(px(CARD_HEAD))
                                    .px(px(S4))
                                    .flex()
                                    .items_center()
                                    .gap(px(S2))
                                    .border_b_1()
                                    .border_color(rgb(palette.border))
                                    .small()
                                    .tabular()
                                    .text_color(rgb(palette.muted))
                                    .child(
                                        div()
                                            .mono()
                                            .text_color(rgb(palette.work_text))
                                            .child(format!("{}.{}.sql", self.schema, self.name)),
                                    )
                                    .child(format!(
                                        "· built from the catalog, not a dump · {}",
                                        units::count(
                                            u64::try_from(lines).unwrap_or(u64::MAX),
                                            "line",
                                            "lines"
                                        )
                                    )),
                            )
                            .child(div().flex_1().min_h_0().child(self.ddl.editor.clone()))
                            .children(self.uses_panel(details, palette, cx)),
                    ),
            )
    }

    /// What the table uses and what uses it, under the DDL.
    fn uses_panel(
        &self,
        details: &TableDetails,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let shown = self.uses?;
        let tab = |which: Uses, label: &'static str| {
            let here = which == shown;
            let strong = palette.work_text;
            div()
                .id(label)
                .debug_selector(|| format!("uses-{label}"))
                .h_full()
                .px(px(S3))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(here, |d| {
                    d.semibold().text_color(rgb(strong)).bg(rgb(palette.work))
                })
                .when(!here, |d| {
                    d.text_color(rgb(palette.muted))
                        .hover(move |s| s.text_color(rgb(strong)))
                })
                .child(label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.uses = Some(which);
                    cx.notify();
                }))
        };
        let (list, none) = match shown {
            Uses::DependsOn => (
                &details.depends_on,
                "Nothing outside the table: its columns use built-in types only.",
            ),
            Uses::UsedBy => (
                &details.used_by,
                "Nothing uses this table: no view, function or other table refers to it.",
            ),
        };
        let rows = list.iter().map(|dependency| uses_row(dependency, palette));
        Some(
            div()
                .flex_none()
                .w_full()
                .border_t_1()
                .border_color(rgb(palette.border))
                .bg(rgb(palette.work))
                .child(
                    div()
                        .w_full()
                        .h(px(CARD_HEAD))
                        .pl(px(S2))
                        .pr(px(S3))
                        .flex()
                        .items_center()
                        .bg(rgb(palette.chip))
                        .border_b_1()
                        .border_color(rgb(palette.border))
                        .body()
                        .child(tab(Uses::DependsOn, "Depends on"))
                        .child(tab(Uses::UsedBy, "Used by"))
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("close-uses")
                                .debug_selector(|| "close-uses".to_owned())
                                .cursor_pointer()
                                .child(icon(Icon::Close, ICON_SMALL, palette.muted))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.uses = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("uses-list")
                        .w_full()
                        .max_h(px(26. * 5. + 8.))
                        .overflow_y_scroll()
                        .py(px(S1))
                        .when(list.is_empty(), |d| {
                            d.child(
                                div()
                                    .px(px(S4))
                                    .py(px(S2))
                                    .body()
                                    .text_color(rgb(palette.muted))
                                    .child(none),
                            )
                        })
                        .children(rows),
                ),
        )
    }

    /// What the script includes, and what to do with it.
    fn ddl_options(&self, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let options = self.ddl.options;
        let ready = self.ddl.script.is_some();
        let boxes = [
            (DdlSection::Constraints, "Constraints", options.constraints),
            (DdlSection::Indexes, "Indexes", options.indexes),
            (DdlSection::Triggers, "Triggers", options.triggers),
            (DdlSection::Comments, "Comments", options.comments),
            (DdlSection::Grants, "Owner & grants", options.grants),
        ]
        .into_iter()
        .map(|(section, label, on)| {
            check_box(("ddl-option", section as usize), label, on, palette)
                .debug_selector(|| format!("ddl-{label}"))
                .on_click(cx.listener(move |view, _, _, cx| view.toggle(section, cx)))
        });
        div()
            .flex_none()
            .px(px(S6))
            .py(px(S3))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(S4))
            .border_b_1()
            .border_color(rgb(palette.border))
            .children(boxes)
            .child(
                check_box(
                    "ddl-if-not-exists",
                    "IF NOT EXISTS",
                    options.if_not_exists,
                    palette,
                )
                .debug_selector(|| "ddl-IF NOT EXISTS".to_owned())
                .on_click(cx.listener(|view, _, _, cx| view.toggle_if_not_exists(cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("ddl-copy", "Copy")
                    .small()
                    .disabled(!ready)
                    .render(palette)
                    .debug_selector(|| "ddl-copy".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(script) = &view.ddl.script {
                            // The clipboard keeps its own copy.
                            cx.write_to_clipboard(ClipboardItem::new_string(script.text.clone()));
                        }
                    })),
            )
            .child(
                Button::new("ddl-open", "Open in SQL tab")
                    .small()
                    .disabled(!ready)
                    .render(palette)
                    .debug_selector(|| "ddl-open".to_owned())
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(script) = &view.ddl.script {
                            // The new tab's editor keeps its own copy.
                            cx.emit(TableEvent::OpenSql(script.text.clone()));
                        }
                    })),
            )
    }

    /// The script's sections, each jumping to where it starts; one
    /// switched off says so.
    fn sections(&self, lines: usize, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        let options = self.ddl.options;
        let found = self
            .ddl
            .script
            .as_ref()
            .map_or(&[][..], |s| &s.sections[..]);
        let row =
            |id: usize, label: &'static str, note: String, line: Option<usize>, strong: bool| {
                div()
                    .id(("ddl-section", id))
                    .debug_selector(|| format!("section-{label}"))
                    .h(px(30.))
                    .px(px(S3))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(RADIUS_SMALL))
                    .body()
                    .text_color(rgb(if line.is_some() {
                        palette.work_text
                    } else {
                        palette.muted
                    }))
                    .when(strong, |d| d.semibold().bg(rgb(palette.chip)))
                    .when(line.is_some() && !strong, |d| {
                        let hover = palette.hover;
                        d.cursor_pointer().hover(move |s| s.bg(rgb(hover)))
                    })
                    .child(label)
                    .child(
                        div()
                            .small()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(note),
                    )
                    .when_some(line, |d, line| {
                        d.on_click(cx.listener(move |view, _, _, cx| view.go_to_section(line, cx)))
                    })
            };
        let full = row(99, "Full script", format!("{lines} ln"), Some(0), true);
        let each = DdlSection::ALL.into_iter().enumerate().map(|(i, section)| {
            let on = match section {
                DdlSection::Table | DdlSection::Policies => true,
                DdlSection::Constraints => options.constraints,
                DdlSection::Indexes => options.indexes,
                DdlSection::Triggers => options.triggers,
                DdlSection::Comments => options.comments,
                DdlSection::Grants => options.grants,
            };
            let here = found.iter().find(|(s, _, _)| *s == section);
            let (note, line) = match (on, here) {
                (false, _) => ("off".to_owned(), None),
                (true, None) => ("none".to_owned(), None),
                (true, Some((DdlSection::Table, _, columns))) => {
                    (format!("{columns} cols"), here.map(|(_, r, _)| r.start))
                }
                (true, Some((_, range, items))) => (items.to_string(), Some(range.start)),
            };
            row(i, section.label(), note, line, false)
        });
        div()
            .w(px(200.))
            .flex_none()
            .p(px(S2))
            .flex()
            .flex_col()
            .gap(px(2.))
            .border_r_1()
            .border_color(rgb(palette.border))
            .child(
                div()
                    .px(px(S3))
                    .pt(px(S1))
                    .pb(px(S2))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .child("SECTIONS"),
            )
            .child(full)
            .children(each)
            .child(div().flex_1())
            .child(
                div()
                    .px(px(S3))
                    .pb(px(S2))
                    .small()
                    .text_color(rgb(palette.muted))
                    .child(
                        "Sections jump within one script. The whole script is what Copy \
                         and Open in SQL tab use.",
                    ),
            )
    }
}

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dev_open.is_some() && self.grid.read(cx).export_source().is_some() {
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
                    view.menu = Some(DataMenu::CopyAs);
                    cx.notify();
                }
                _ => {}
            });
        }
        let palette = self.appearance.palette();
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(palette, cx))
            .child(self.body(palette, cx))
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
                self.import
                    .as_ref()
                    .map(|dialog| self.import_view(dialog, palette, cx)),
            )
    }
}

// ---- The header's summary and the info strip ----

/// "48.2 M rows (estimate) · 40.0 GB heap · 9.4 GB indexes · 614 MB TOAST".
fn summary(details: &TableDetails) -> String {
    let about = &details.about;
    let rows = about.rows.map_or_else(
        || "rows not counted yet".to_owned(),
        |n| format!("{} rows (estimate)", units::compact(n)),
    );
    let mut parts = vec![
        rows,
        format!("{} heap", units::bytes(about.heap_bytes)),
        format!("{} indexes", units::bytes(about.index_bytes)),
    ];
    if about.toast_bytes > 0 {
        parts.push(format!("{} TOAST", units::bytes(about.toast_bytes)));
    }
    parts.join(" · ")
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn now() -> u64 {
    seconds(SystemTime::now())
}

/// One thing the table uses, or that uses it: what, which, through what.
fn uses_row(dependency: &sequelizer_engine::Dependency, palette: &Palette) -> Div {
    div()
        .w_full()
        .h(px(26.))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .body()
        .child(
            div()
                .w(px(150.))
                .flex_none()
                .text_color(rgb(palette.muted))
                .child(capitalised(&dependency.kind)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .mono()
                .truncate()
                .text_color(rgb(palette.work_text))
                .child(dependency.name.to_string()),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(280.))
                .truncate()
                .small()
                .text_color(rgb(palette.muted))
                .child(dependency.via.to_string()),
        )
}

/// "function" as "Function".
fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Indexes nothing has read since the counters began, that no constraint
/// needs: plain (not unique, not the key) and valid.
fn unused_indexes(details: &TableDetails) -> impl Iterator<Item = &sequelizer_engine::Index> {
    details.indexes.iter().filter(|index| {
        index.scans == Some(0) && index.valid && !index.constraint && index.kind == IndexKind::Plain
    })
}

/// The table's facts over its DDL, as label and value: what it is, how
/// big, how much is dead, when it was last vacuumed and analyzed.
fn facts(details: &TableDetails, now: u64) -> [(&'static str, String); 12] {
    let about = &details.about;
    let kind = match about.shape {
        Shape::Plain => "table · heap",
        Shape::Partitioned => "partitioned table",
        Shape::Foreign => "foreign table",
    };
    let rows = match (about.live_rows, about.rows) {
        (Some(live), _) if live > 0 => format!("~{} live", units::compact(live)),
        (_, Some(n)) => format!("~{}", units::compact(n)),
        _ => "not counted".to_owned(),
    };
    let dead = match (about.dead_rows, about.live_rows) {
        (Some(dead), Some(live)) if dead + live > 0 => share(dead, dead + live),
        (Some(_), Some(_)) => "0 %".to_owned(),
        _ => "not counted".to_owned(),
    };
    let when = |done: Option<sequelizer_engine::Maintained>| {
        done.map_or_else(
            || "never".to_owned(),
            |done| {
                let ago = units::ago(now, seconds(done.at));
                if done.automatic {
                    format!("auto · {ago}")
                } else {
                    ago
                }
            },
        )
    };
    let counted = about.stats_since.map_or_else(
        || "never reset".to_owned(),
        |at| units::ago(now, seconds(at)),
    );
    [
        ("TYPE", kind.to_owned()),
        ("ROWS", rows),
        ("DEAD ROWS", dead),
        ("TABLE SIZE", units::bytes(about.heap_bytes)),
        (
            "INDEX SIZE",
            format!(
                "{} · {}",
                units::bytes(about.index_bytes),
                details.indexes.len()
            ),
        ),
        ("TOAST", units::bytes(about.toast_bytes)),
        ("OWNER", about.owner.to_string()),
        (
            "TABLESPACE",
            about
                .tablespace
                .as_deref()
                .unwrap_or("pg_default")
                .to_owned(),
        ),
        ("LAST VACUUM", when(about.vacuumed)),
        ("LAST ANALYZE", when(about.analyzed)),
        (
            "ROW SECURITY",
            if details.row_security { "on" } else { "off" }.to_owned(),
        ),
        ("COUNTERS RESET", counted),
    ]
}

/// The table's facts over its DDL, then its comment.
fn info(details: &TableDetails, palette: &Palette) -> impl IntoElement {
    let about = &details.about;
    let facts = facts(details, now());
    div()
        .flex_none()
        .px(px(S6))
        .py(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .bg(rgb(palette.work))
        .border_b_1()
        .border_color(rgb(palette.border))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(S6))
                .gap_y(px(S2))
                .children(facts.into_iter().map(|(label, value)| {
                    div()
                        .w(px(132.))
                        .child(
                            div()
                                .caption()
                                .semibold()
                                .text_color(rgb(palette.muted))
                                .child(label),
                        )
                        .child(div().mono().tabular().truncate().child(value))
                })),
        )
        .children(about.comment.as_ref().map(|comment| {
            div()
                .flex()
                .gap(px(S3))
                .body()
                .child(
                    div()
                        .caption()
                        .semibold()
                        .pt(px(2.))
                        .text_color(rgb(palette.muted))
                        .child("COMMENT"),
                )
                .child(div().min_w_0().child(comment.to_string()))
        }))
}

// ---- Cards ----

/// A white card on the tab's ground.
pub(super) fn card(palette: &Palette) -> Div {
    div()
        .flex_none()
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS_LARGE))
        .overflow_hidden()
}

/// A column of a card's table: fixed width or a share of what's left.
#[derive(Debug, Clone, Copy)]
pub(super) struct Col {
    label: &'static str,
    width: Option<f32>,
    right: bool,
}

pub(super) const fn fixed(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: false,
    }
}

pub(super) const fn grow(label: &'static str) -> Col {
    Col {
        label,
        width: None,
        right: false,
    }
}

pub(super) const fn right(label: &'static str, width: f32) -> Col {
    Col {
        label,
        width: Some(width),
        right: true,
    }
}

/// The narrowest a growing column gets: past it, the card scrolls
/// sideways rather than squeeze it to nothing.
const GROW_MIN: f32 = 160.;

fn cell(col: Col) -> Div {
    let d = div().overflow_hidden().flex().items_center();
    let d = match col.width {
        Some(width) => d.w(px(width)).flex_none(),
        None => d.flex_1().min_w(px(GROW_MIN)),
    };
    if col.right { d.justify_end() } else { d }
}

/// A card holding a table: a head row, a row per item, and a footnote
/// saying where the figures come from.
pub(super) fn table_card(
    cols: &[Col],
    rows: Vec<Vec<AnyElement>>,
    note: Option<String>,
    palette: &Palette,
) -> AnyElement {
    let head = div()
        .h(px(CARD_HEAD))
        .px(px(S4))
        .flex()
        .items_center()
        .gap(px(S3))
        .small()
        .semibold()
        .text_color(rgb(palette.muted))
        .children(cols.iter().map(|col| {
            let label = col.label;
            cell(*col)
                .debug_selector(move || format!("col-{label}"))
                .child(label)
        }));
    let rows = rows.into_iter().map(|cells| {
        div()
            .h(px(CARD_ROW))
            .px(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .children(
                cols.iter()
                    .zip(cells)
                    .map(|(col, content)| cell(*col).child(content)),
            )
    });
    // As wide as its columns need: a narrower card (the assistant open
    // beside it) scrolls sideways instead of cutting columns off.
    let gaps = S3 * f32::from(u16::try_from(cols.len().saturating_sub(1)).unwrap_or(u16::MAX));
    let least = cols
        .iter()
        .map(|col| col.width.unwrap_or(GROW_MIN))
        .sum::<f32>()
        + gaps
        + 2. * S4;
    let id = SharedString::from(format!(
        "card-{}",
        cols.iter()
            .map(|col| col.label)
            .collect::<Vec<_>>()
            .join("|")
    ));
    card(palette)
        .child(
            div().id(id).overflow_x_scroll().child(
                div()
                    .min_w(px(least))
                    .flex()
                    .flex_col()
                    .child(head)
                    .children(rows),
            ),
        )
        .children(note.map(|note| {
            div()
                .px(px(S4))
                .py(px(S2))
                .border_t_1()
                .border_color(rgb(palette.line))
                .caption()
                .text_color(rgb(palette.muted))
                .child(note)
        }))
        .into_any_element()
}

/// Code in a cell: a name, a type, a definition.
pub(super) fn code(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .mono()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Words in a cell.
pub(super) fn words(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .body()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// A figure in a cell, one width per digit.
pub(super) fn figure(text: impl Into<SharedString>, ink: u32) -> AnyElement {
    div()
        .mono()
        .tabular()
        .truncate()
        .text_color(rgb(ink))
        .child(text.into())
        .into_any_element()
}

/// Said instead of a table when there is nothing to list.
fn empty_card(title: String, words: &str, note: &str, palette: &Palette) -> AnyElement {
    card(palette)
        .p(px(S6))
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .title()
                .text_color(rgb(palette.work_text))
                .child(title),
        )
        .child(
            div()
                .body()
                .max_w(px(680.))
                .text_color(rgb(palette.muted))
                .child(words.to_owned()),
        )
        .child(
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(note.to_owned()),
        )
        .into_any_element()
}

/// A check box and its label; the caller adds `on_click`.
fn check_box(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    on: bool,
    palette: &Palette,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .body()
        .child(
            div()
                .size(px(14.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SMALL))
                .when(on, |d| d.bg(rgb(palette.accent)))
                .when(!on, |d| {
                    d.bg(rgb(palette.work))
                        .border_1()
                        .border_color(rgb(palette.strong))
                })
                .when(on, |d| {
                    d.child(icon(Icon::Check, ICON_SMALL - 2., palette.on_accent))
                }),
        )
        .child(label)
}

// ---- Structure ----

/// A share of rows as people read it: "0 %", "0.3 %", "86 %".
/// `part` of `whole` as a percentage, to a tenth below 1 %: in whole
/// numbers, so a count never goes through a float.
fn share(part: u64, whole: u64) -> String {
    let tenths = part.saturating_mul(1_000) / whole.max(1);
    if part > 0 && tenths < 10 {
        format!("{}.{} %", tenths / 10, tenths.max(1) % 10)
    } else {
        format!("{} %", (tenths + 5) / 10)
    }
}

fn percent(share: f32) -> String {
    let p = share * 100.;
    if p > 0. && p < 1. {
        format!("{p:.1} %")
    } else {
        format!("{p:.0} %")
    }
}

/// How many different values: "6", "2.7 M", "unique", "unique-ish".
fn distinct(value: Distinct) -> String {
    match value {
        Distinct::Count(n) if !n.is_finite() => "many".to_owned(),
        Distinct::Count(n) => format!("{:.0}", n.max(0.))
            .parse::<u64>()
            .map_or_else(|_| "many".to_owned(), units::compact),
        Distinct::Share(share) if share >= 0.999 => "unique".to_owned(),
        Distinct::Share(share) if share >= 0.5 => "unique-ish".to_owned(),
        Distinct::Share(share) => format!("{} of rows", percent(share)),
    }
}

fn structure(details: &TableDetails, palette: &Palette) -> Vec<AnyElement> {
    let cols = [
        fixed("#", 32.),
        fixed("Column", 190.),
        fixed("Type", 190.),
        fixed("Null", 44.),
        grow("Default"),
        right("Null %", 64.),
        right("Distinct", 88.),
        grow("Comment"),
    ];
    let rows = details
        .columns
        .iter()
        .enumerate()
        .map(|(at, column)| {
            let default = match &column.default {
                None => code("", palette.muted),
                Some(ColumnDefault::Expression(e)) => code(e.to_string(), palette.work_text),
                Some(ColumnDefault::Identity { always: true }) => {
                    code("generated always as identity", palette.muted)
                }
                Some(ColumnDefault::Identity { always: false }) => {
                    code("generated by default as identity", palette.muted)
                }
                Some(ColumnDefault::Generated(e)) => code(format!("generated: {e}"), palette.muted),
            };
            let comment = column.comment.as_ref().map_or_else(
                || {
                    details.reference_from(&column.name).map_or_else(
                        || words("", palette.muted),
                        |r| {
                            let other = r.other_columns.first().map_or("", |c| &**c);
                            words(format!("FK {}.{other}", r.table), palette.muted)
                        },
                    )
                },
                |c| words(c.to_string(), palette.work_text),
            );
            vec![
                figure((at + 1).to_string(), palette.muted),
                code(column.name.to_string(), palette.work_text),
                code(column.type_name.to_string(), palette.work_text),
                words(if column.nullable { "yes" } else { "no" }, palette.muted),
                default,
                figure(
                    column.null_fraction.map_or_default(percent),
                    palette.work_text,
                ),
                figure(column.distinct.map_or_default(distinct), palette.work_text),
                comment,
            ]
        })
        .collect();
    let columns = table_card(
        &cols,
        rows,
        Some(
            "From the catalog. Null % and distinct are the planner’s statistics from the last \
             ANALYZE, empty until the table is analysed; a distinct share that grows with the \
             table shows as “unique-ish”."
                .to_owned(),
        ),
        palette,
    );
    let constraints: Vec<Vec<AnyElement>> = details
        .constraints
        .iter()
        .filter(|c| c.kind != ConstraintKind::NotNull)
        .map(|c| {
            vec![
                code(c.name.to_string(), palette.work_text),
                words(c.kind.label(), palette.muted),
                code(c.definition.to_string(), palette.work_text),
            ]
        })
        .collect();
    let mut cards = vec![columns];
    if !constraints.is_empty() {
        cards.push(table_card(
            &[
                fixed("Constraint", 240.),
                fixed("Kind", 100.),
                grow("Definition"),
            ],
            constraints,
            None,
            palette,
        ));
    }
    cards
}

// ---- Indexes ----

fn indexes(details: &TableDetails, last_used: bool, palette: &Palette) -> Vec<AnyElement> {
    if details.indexes.is_empty() {
        return vec![empty_card(
            "No indexes".to_owned(),
            "Every query on this table reads all of it. That’s fine while it is small.",
            "From the catalog: no index is defined on this table.",
            palette,
        )];
    }
    let mut cols = vec![
        fixed("Index", 240.),
        grow("Definition"),
        right("Size", 80.),
        right("Scans", 80.),
    ];
    if last_used {
        cols.push(fixed("Last used", 130.));
    }
    let now = now();
    let rows = details
        .indexes
        .iter()
        .map(|index| {
            let kind = match index.kind {
                IndexKind::Plain => "",
                IndexKind::Unique => " · unique",
                IndexKind::Primary => " · primary key",
            };
            let invalid = if index.valid { "" } else { " · invalid" };
            let unused = index.scans == Some(0);
            let mut cells = vec![
                code(
                    index.name.to_string(),
                    if index.valid {
                        palette.work_text
                    } else {
                        palette.danger
                    },
                ),
                code(
                    format!("{}{kind}{invalid}", index.definition),
                    palette.muted,
                ),
                figure(units::bytes(index.bytes), palette.work_text),
                figure(
                    index.scans.map_or_default(units::compact),
                    if unused {
                        palette.warning
                    } else {
                        palette.work_text
                    },
                ),
            ];
            if last_used {
                cells.push(match index.last_used {
                    Some(at) => words(units::ago(now, seconds(at)), palette.work_text),
                    None if unused => words("never", palette.warning),
                    None => words("", palette.muted),
                });
            }
            cells
        })
        .collect();
    let since = details.about.stats_since.map_or_else(
        || "Scans are counted since the database’s statistics began (never reset).".to_owned(),
        |at| {
            format!(
                "Scans are counted since the database’s statistics were reset, {}.",
                units::ago(now, seconds(at))
            )
        },
    );
    let note = if last_used {
        since
    } else {
        format!("{since} This server doesn’t record when an index was last used.")
    };
    vec![table_card(&cols, rows, Some(note), palette)]
}

// ---- Relations ----

/// One foreign key at the far end: the other table, its columns, and
/// whether the referencing side is indexed.
fn reference_card(r: &Reference, outgoing: bool, palette: &Palette) -> Div {
    let (from, to) = if outgoing {
        (&r.columns, &r.other_columns)
    } else {
        (&r.other_columns, &r.columns)
    };
    let (word, ink) = if r.indexed {
        ("indexed", palette.ok)
    } else {
        ("no index", palette.warning)
    };
    div()
        .w(px(240.))
        .px(px(S3))
        .py(px(S2))
        .bg(rgb(palette.work))
        .border_1()
        .border_color(rgb(palette.border))
        .rounded(px(RADIUS_LARGE - 2.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .child(
                    div()
                        .mono()
                        .semibold()
                        .truncate()
                        .text_color(rgb(palette.work_text))
                        .child(r.table.to_string()),
                )
                .child(badge(word, ink)),
        )
        .child(
            div()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(format!("{} → {}", from.join(", "), to.join(", "))),
        )
}

fn relations(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.points_to.is_empty() && details.pointed_from.is_empty() {
        return empty_card(
            format!("{name} has no foreign keys either way"),
            "No foreign key points from it, and none points to it.",
            "From the catalog’s foreign key constraints.",
            palette,
        );
    }
    let side = |refs: &[Reference], outgoing: bool, heading: String| {
        div()
            .flex()
            .flex_col()
            .gap(px(S2))
            .children(refs.iter().map(|r| reference_card(r, outgoing, palette)))
            .child(
                div()
                    .pt(px(S1))
                    .caption()
                    .semibold()
                    .text_color(rgb(palette.muted))
                    .child(heading.to_uppercase()),
            )
    };
    let arrow = |shown: bool| {
        div()
            .w(px(S6))
            .flex_none()
            .body()
            .text_color(rgb(palette.muted))
            .when(shown, |d| d.child("→"))
    };
    let rows = details
        .about
        .rows
        .map_or_else(String::new, |n| format!("{} rows", units::compact(n)));
    card(palette)
        .p(px(S6))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(S4))
        .when(!details.points_to.is_empty(), |d| {
            d.child(side(&details.points_to, true, format!("{name} points to")))
                .child(arrow(true))
        })
        .child(
            div()
                .px(px(S4))
                .py(px(S3))
                .border_2()
                .border_color(rgb(palette.accent))
                .rounded(px(RADIUS_LARGE - 2.))
                .child(
                    div()
                        .mono()
                        .semibold()
                        .text_color(rgb(palette.work_text))
                        .child(name.to_owned()),
                )
                .child(div().small().text_color(rgb(palette.muted)).child(rows)),
        )
        .when(!details.pointed_from.is_empty(), |d| {
            d.child(arrow(false).child("←")).child(side(
                &details.pointed_from,
                false,
                format!("point to {name}"),
            ))
        })
        .into_any_element()
}

// ---- Triggers, policies, grants ----

fn triggers(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.triggers.is_empty() {
        return empty_card(
            format!("No triggers on {name}"),
            "Nothing runs when its rows change, beyond the statement itself.",
            "From the catalog: internal triggers (those behind foreign keys) are left out.",
            palette,
        );
    }
    let rows = details
        .triggers
        .iter()
        .map(|t| {
            let (state, ink) = match t.state {
                TriggerState::Enabled => ("enabled", palette.muted),
                TriggerState::Disabled => ("disabled", palette.warning),
                TriggerState::Replica => ("replica only", palette.muted),
                TriggerState::Always => ("always", palette.muted),
            };
            vec![
                code(t.name.to_string(), palette.work_text),
                words(t.when.to_string(), palette.work_text),
                code(t.calls.to_string(), palette.work_text),
                words(state, ink),
            ]
        })
        .collect();
    table_card(
        &[
            fixed("Trigger", 220.),
            fixed("When", 220.),
            grow("Calls"),
            fixed("State", 100.),
        ],
        rows,
        Some(
            "A disabled trigger doesn’t fire; a replica-only one fires only while replicating."
                .to_owned(),
        ),
        palette,
    )
}

fn policies(name: &str, details: &TableDetails, palette: &Palette) -> AnyElement {
    if details.policies.is_empty() {
        return if details.row_security {
            empty_card(
                format!("Row-level security is on for {name}, with no policies"),
                "Only the owner and roles that bypass row security see any rows. Every other \
                 role sees an empty table until a policy lets it in.",
                "From the catalog: row security is enabled and no policy is defined.",
                palette,
            )
        } else {
            empty_card(
                format!("Row-level security is off for {name}"),
                "Every role with SELECT sees every row. That’s normal for a service table. If \
                 you turn it on with no policies, everyone except the owner and roles that \
                 bypass it sees nothing, so add a policy first.",
                "From the catalog: row security is off and no policy is defined.",
                palette,
            )
        };
    }
    let rows = details
        .policies
        .iter()
        .map(|p| {
            let roles: Vec<&str> = p.roles.iter().map(|r| &**r).collect();
            vec![
                code(p.name.to_string(), palette.work_text),
                words(p.command.to_string(), palette.work_text),
                words(
                    if p.permissive {
                        "permissive"
                    } else {
                        "restrictive"
                    },
                    palette.muted,
                ),
                words(roles.join(", "), palette.work_text),
                code(
                    p.using.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
                code(
                    p.check.as_deref().unwrap_or("").to_owned(),
                    palette.work_text,
                ),
            ]
        })
        .collect();
    let note = if details.row_security {
        "Row-level security is on: permissive policies are or’ed, restrictive ones and’ed."
    } else {
        "Row-level security is off, so these policies don’t apply until it is turned on."
    };
    table_card(
        &[
            fixed("Policy", 180.),
            fixed("Command", 80.),
            fixed("Kind", 90.),
            fixed("Roles", 150.),
            grow("Using"),
            grow("With check"),
        ],
        rows,
        Some(note.to_owned()),
        palette,
    )
}

fn grants(details: &TableDetails, palette: &Palette) -> AnyElement {
    let mut cols = vec![fixed("Role", 200.)];
    cols.extend(Privileges::SHOWN.iter().map(|(_, label)| fixed(label, 64.)));
    cols.push(grow("Login roles that get it"));
    let rows = details
        .grants
        .iter()
        .map(|g| {
            let role = if g.owner {
                format!("{} (owner)", g.role)
            } else if &*g.role == "PUBLIC" {
                "PUBLIC (everyone)".to_owned()
            } else {
                g.role.to_string()
            };
            let mut cells = vec![code(role, palette.work_text)];
            cells.extend(Privileges::SHOWN.iter().map(|(privilege, _)| {
                if g.privileges.has(*privilege) {
                    icon(Icon::Check, ICON_SMALL, palette.ok).into_any_element()
                } else {
                    words("·", palette.muted)
                }
            }));
            let logins: Vec<&str> = g.logins.iter().map(|l| &**l).collect();
            cells.push(words(logins.join(", "), palette.work_text));
            cells
        })
        .collect();
    table_card(
        &cols,
        rows,
        Some(format!(
            "Granted directly on the table; logins get them by being, or belonging to, the \
             role. Owner: {}.",
            details.about.owner
        )),
        palette,
    )
}

/// Under Data when the table has no key.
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
    .any(|name| std::env::var_os(name).is_some())
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::{Sub, distinct, percent};
    use sequelizer_engine::Distinct;

    #[test]
    fn shares_and_distinct_values_read_as_the_board_writes_them() {
        assert_eq!(percent(0.0), "0 %");
        assert_eq!(percent(0.003), "0.3 %");
        assert_eq!(percent(0.86), "86 %");
        assert_eq!(distinct(Distinct::Count(6.)), "6");
        assert_eq!(distinct(Distinct::Count(2_700_000.)), "2.7 M");
        assert_eq!(distinct(Distinct::Share(1.)), "unique");
        assert_eq!(distinct(Distinct::Share(0.8)), "unique-ish");
        assert_eq!(distinct(Distinct::Share(0.2)), "20 % of rows");
        // A count that isn't a number says so rather than failing.
        assert_eq!(distinct(Distinct::Count(f64::NAN)), "many");
    }

    #[test]
    fn each_sub_tab_is_named_by_its_first_word() {
        assert_eq!(Sub::named("Indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("indexes"), Some(Sub::Indexes));
        assert_eq!(Sub::named("ddl"), Some(Sub::Ddl));
        assert_eq!(Sub::named("Info"), Some(Sub::Ddl));
        assert_eq!(Sub::named("nothing"), None);
    }
}
