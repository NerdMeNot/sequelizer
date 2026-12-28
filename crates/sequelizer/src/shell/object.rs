//! The page of a view, kept (materialized) view, function, sequence or
//! type, as the Explorer's boards draw them. A view
//! has tabs, as a table does: Structure (its columns, then the few facts
//! that matter), Data, Meaning and DDL. The others are one page: the source or the
//! values, then the facts. Something that needs a person is said at the
//! top, with the statement that puts it right.
//!
//! One read of the catalog ([`Connection::object`], one round trip) when
//! the tab opens and on Refresh; a view's rows only once Data is shown,
//! through the tab's own statement and grid. Everything the page offers
//! to change opens in Query for the person to read and run: the page
//! itself never writes.

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, prelude::*, px,
    rgb,
};
use sequelizer_context::Name;
use sequelizer_engine::{
    Calls, Dialect, EventDetails, FunctionDetails, IndexDetails, IndexKind, MatviewDetails,
    ObjectDetails, ObjectKind, SearchPath, SequenceInfo, TriggerDetails, TriggerState, TypeDetails,
    TypeShape, ViewColumn, ViewDetails, Volatility,
};

use super::explorer::first_rows;
use super::flat::{code, fixed, flat_table, grow, right, words};
use super::meaning::Meaning;
use super::meaning::table::{TableMeaning, TableMeaningEvent};
use super::opens::{self, OpensOn};
use super::table::page_tab;
use crate::assets::Icon;
use crate::db::{Connection, ObjectRead};
use crate::editor::{Source, SqlEditor};
use crate::grid::ResultGrid;
use crate::motion::{Refresh, soon};
use crate::theme::size::{PAGE, PAGE_TABS, RADIUS_LARGE, S2, S3, S4, S6};
use crate::theme::ty::{self, Type as _};
use crate::theme::{self, Palette};
use crate::ui::Button;
use crate::units;

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ObjectEvent {
    /// Read the object again.
    Refresh,
    /// It is gone: show what the database has now.
    Gone,
    /// Read its rows into the tab's grid, from the top.
    Rows,
    /// Open this text in a new query tab.
    OpenSql(String),
    /// Open another object's tab.
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
    },
    /// A question about it.
    Ask,
    /// What its Meaning tab asks.
    Meaning(TableMeaningEvent),
}

/// The head of an object's page: its name, and under it what is said of
/// it. What can be done with it goes at the right.
pub(super) fn object_head(title: String, said: String, palette: &Palette) -> Div {
    div()
        .flex_none()
        .px(px(PAGE))
        .pt(px(S4))
        .pb(px(S3))
        .flex()
        .items_center()
        .gap(px(S2))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .heading()
                        .text_color(rgb(palette.work_text))
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .body()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .truncate()
                        .child(said),
                ),
        )
}

/// A view's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sub {
    Structure,
    Data,
    Meaning,
    Ddl,
}

impl Sub {
    const ALL: [Self; 4] = [Self::Structure, Self::Data, Self::Meaning, Self::Ddl];

    const fn label(self) -> &'static str {
        match self {
            Self::Structure => "Structure",
            Self::Data => "Data",
            Self::Meaning => "Meaning",
            Self::Ddl => "DDL",
        }
    }
}

enum Read {
    /// Kept so the read isn't dropped; replaced when it answers.
    Reading {
        _task: Task<()>,
    },
    Ready(Box<ObjectRead>),
    /// Not there: dropped or renamed since the list was read.
    Missing,
    Failed(Box<str>),
}

/// Who the view is for and where it shows.
pub(super) struct Opened<'a> {
    pub(super) schema: &'a str,
    pub(super) name: &'a str,
    pub(super) kind: ObjectKind,
    /// The tab's results grid, for kinds that hold rows: their Data.
    pub(super) grid: Option<Entity<ResultGrid>>,
    /// The server can make a view run with its reader's rights.
    pub(super) security_invoker: bool,
    pub(super) source: Source,
}

pub(super) struct ObjectView {
    focus: FocusHandle,
    schema: SharedString,
    /// How it is called: its schema first, or not.
    dialect: Dialect,
    name: SharedString,
    kind: ObjectKind,
    grid: Option<Entity<ResultGrid>>,
    shown: Sub,
    /// Its rows were asked for: showing Data again reads nothing.
    rows_read: bool,
    security_invoker: bool,
    read: Read,
    /// Being read again, under what is shown.
    again: Option<Task<()>>,
    /// What is known of a view, once the window has it.
    meaning: Option<(Entity<TableMeaning>, Subscription)>,
    /// The definition or source, read-only: select and copy.
    editor: Entity<SqlEditor>,
}

impl EventEmitter<ObjectEvent> for ObjectView {}

impl Focusable for ObjectView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

impl ObjectView {
    /// Whether there is something to show: its details, or why not.
    pub(super) const fn is_read(&self) -> bool {
        !matches!(self.read, Read::Reading { .. })
    }

    /// What kind of object it shows, for its tab's mark.
    pub(super) fn names(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }

    /// It, by its schema and name.
    pub(super) fn qualified(&self) -> Name {
        Name::new(&self.schema, &self.name)
    }

    pub(super) const fn kind(&self) -> ObjectKind {
        self.kind
    }

    #[cfg(all(test, feature = "server-tests"))]
    pub(super) const fn is_shown(&self) -> bool {
        matches!(self.read, Read::Ready(_))
    }

    pub(super) fn new(opened: Opened<'_>, cx: &mut Context<Self>) -> Self {
        let Opened {
            schema,
            name,
            kind,
            grid,
            security_invoker,
            source,
        } = opened;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor
        });
        Self {
            focus: cx.focus_handle(),
            // The view's own copies, for its header and its reads.
            schema: SharedString::from(schema.to_owned()),
            dialect: Dialect::default(),
            name: SharedString::from(name.to_owned()),
            kind,
            grid,
            // SEQUELIZER_DEV_SUBTAB picks another, as for a table. For
            // development, never in normal use.
            shown: crate::switches::var("SEQUELIZER_DEV_SUBTAB")
                .ok()
                .and_then(|word| {
                    Sub::ALL
                        .into_iter()
                        .find(|sub| sub.label().eq_ignore_ascii_case(&word))
                })
                .unwrap_or_else(|| match opens::opens_on(cx) {
                    OpensOn::Structure => Sub::Structure,
                    OpensOn::Data => Sub::Data,
                }),
            rows_read: false,
            security_invoker,
            read: Read::Missing,
            again: None,
            meaning: None,
            editor,
        }
    }

    /// Reads the object on `connection`; what shows now stays until it
    /// comes.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
        self.dialect = connection.capabilities().dialect;
        let reading = connection.object(&self.schema, &self.name, self.kind);
        let task = cx.spawn(async move |view, cx| {
            let read = reading.await;
            view.update(cx, |view, cx| {
                view.ready(
                    match read {
                        Ok(Some(object)) => Read::Ready(Box::new(object)),
                        Ok(None) => Read::Missing,
                        Err(error) => Read::Failed(error.to_string().into()),
                    },
                    cx,
                );
            })
            .ok();
        });
        if matches!(self.read, Read::Ready(_)) {
            self.again = Some(task);
        } else {
            self.read = Read::Reading { _task: task };
        }
        cx.notify();
    }

    /// Shows what was read; the editor gets its definition or source.
    fn ready(&mut self, read: Read, cx: &mut Context<Self>) {
        let text = match &read {
            Read::Ready(object) => source_text(object),
            _ => None,
        };
        self.editor.update(cx, |editor, cx| {
            let text = text.as_deref().unwrap_or_default();
            // Read again and the same: it stays where it was being read.
            if *editor.text() != *text {
                editor.replace_all(text, cx);
                editor.go_to_line(0, cx);
            }
        });
        self.again = None;
        self.read = read;
        self.read_rows(cx);
        cx.notify();
    }

    /// Shows what `meaning` knows of a view on its Meaning tab.
    pub(super) fn set_meaning(&mut self, meaning: Entity<Meaning>, cx: &mut Context<Self>) {
        let has = self.meaning.as_ref();
        if !self.tabbed() || has.is_some_and(|(view, _)| view.read(cx).draws(&meaning)) {
            return;
        }
        let name = Name::new(&self.schema, &self.name);
        let view = cx.new(|cx| TableMeaning::new(meaning, name, cx));
        let events = cx.subscribe(&view, |_, _, event: &TableMeaningEvent, cx| {
            // The event's own copy.
            cx.emit(ObjectEvent::Meaning(event.clone()));
        });
        self.meaning = Some((view, events));
        cx.notify();
    }

    /// Shows a view's Meaning tab.
    pub(super) fn show_meaning(&mut self, cx: &mut Context<Self>) {
        self.show(Sub::Meaning, cx);
    }

    /// Whether it has tabs: it holds rows to show.
    const fn tabbed(&self) -> bool {
        self.grid.is_some()
    }

    /// Whether its rows are what is drawn.
    pub(super) fn shows_rows(&self) -> bool {
        self.tabbed() && self.shown == Sub::Data
    }

    fn show(&mut self, sub: Sub, cx: &mut Context<Self>) {
        self.shown = sub;
        self.read_rows(cx);
        cx.notify();
    }

    /// Asks for the rows the first time Data is seen, once the view is
    /// known to be there.
    fn read_rows(&mut self, cx: &mut Context<Self>) {
        let wanted = self.tabbed() && self.shown == Sub::Data && !self.rows_read;
        if wanted && matches!(self.read, Read::Ready(_)) {
            self.rows_read = true;
            cx.emit(ObjectEvent::Rows);
        }
    }

    /// Reads what is shown again: on Data its rows too.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.reading() {
            self.rows_read = false;
            cx.emit(ObjectEvent::Refresh);
        }
    }

    fn screen(&self) -> Option<Screen> {
        let Read::Ready(object) = &self.read else {
            return None;
        };
        let asked = Asked {
            dialect: object.dialect(),
            schema: &self.schema,
            name: &self.name,
            has_rows: self.tabbed(),
            security_invoker: self.security_invoker,
        };
        Some(screen(object, &asked))
    }

    fn act(&self, index: usize, cx: &mut Context<Self>) {
        let Some(action) = self.screen().and_then(|s| s.actions.into_iter().nth(index)) else {
            return;
        };
        cx.emit(match action.does {
            Does::Sql(sql) => ObjectEvent::OpenSql(sql),
            Does::Open { schema, name, kind } => ObjectEvent::Open { schema, name, kind },
        });
    }

    // ---- Drawing ----

    /// Its name and what is said of it, what can be done with it, and a
    /// view's tabs.
    fn header(&self, screen: Option<&Screen>, palette: &Palette, cx: &Context<Self>) -> Div {
        let title = screen.map_or_else(|| self.name.to_string(), |s| s.title.clone());
        let title = if self.dialect.is_mysql() {
            title
        } else if self.kind == ObjectKind::Sequence {
            format!("{title} in {}", self.schema)
        } else {
            format!("{}.{title}", self.schema)
        };
        let said = match screen {
            // "A view: orders and revenue for each day."
            Some(screen) => {
                let joined = if screen.comment.is_some() { ":" } else { "." };
                format!("{}{joined} {}", kind_word(self.kind), screen.said())
            }
            None if self.reading() => "Reading…".to_owned(),
            None => String::new(),
        };
        // Only a view has what is known of it, and only that is asked about.
        let ai = self
            .meaning
            .as_ref()
            .is_some_and(|(view, _)| view.read(cx).ai_on(cx));
        let head = object_head(title, said, palette)
            .children(screen.map(|s| Self::buttons(s, At::Head, palette, cx)))
            .when(ai, |d| {
                d.child(
                    Button::new("object-ask", "Ask about it")
                        .icon(Icon::Chat)
                        .render(palette)
                        .debug_selector(|| "object-ask".to_owned())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ObjectEvent::Ask))),
                )
            })
            .when(!self.tabbed(), |d| d.child(self.refresh_button(cx)));
        if !self.tabbed() {
            return head;
        }
        div()
            .flex_none()
            .border_b_1()
            .border_color(rgb(palette.border))
            .child(head)
            .child(
                div()
                    .h(px(PAGE_TABS))
                    .px(px(PAGE))
                    .flex()
                    .items_center()
                    .gap(px(PAGE))
                    .body()
                    .children(Sub::ALL.into_iter().map(|sub| {
                        page_tab(sub.label(), sub == self.shown, palette).on_click(cx.listener(
                            move |view, _, _, cx| {
                                match sub {
                                    Sub::Structure => opens::pressed(OpensOn::Structure, cx),
                                    Sub::Data => opens::pressed(OpensOn::Data, cx),
                                    Sub::Meaning | Sub::Ddl => {}
                                }
                                view.show(sub, cx);
                            },
                        ))
                    }))
                    .child(div().flex_1())
                    .child(self.refresh_button(cx)),
            )
    }

    const fn reading(&self) -> bool {
        matches!(self.read, Read::Reading { .. }) || self.again.is_some()
    }

    fn refresh_button(&self, cx: &Context<Self>) -> impl IntoElement {
        Refresh::new("refresh-object", "Read it again")
            .busy(self.reading())
            .on_click(cx.listener(|view, _, _, cx| view.refresh(cx)))
    }

    /// The buttons that go `at` one place.
    fn buttons(screen: &Screen, at: At, palette: &Palette, cx: &Context<Self>) -> Div {
        let here = screen
            .actions
            .iter()
            .enumerate()
            .filter(|(_, action)| action.at == at);
        div()
            .flex_none()
            .flex()
            .gap(px(S2))
            .children(here.map(|(i, action)| {
                Button::new(("object-action", i), action.label.clone())
                    .icon(action.icon)
                    .render(palette)
                    .debug_selector(|| format!("action-{i}"))
                    .on_click(cx.listener(move |view, _, _, cx| view.act(i, cx)))
            }))
    }

    /// Reading, missing or failed: said in a card where the screen goes.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let (title, words, retry): (String, String, bool) = match &self.read {
            Read::Ready(_) | Read::Reading { .. } => {
                let words = div()
                    .body()
                    .text_color(rgb(palette.muted))
                    .child("Reading its details from the catalog…");
                return div()
                    .px(px(PAGE))
                    .py(px(S4))
                    .child(soon("object-reading", words));
            }
            Read::Missing => (
                format!("{} isn’t there any more", self.name),
                "It was dropped or renamed since. The database’s page has what is there now."
                    .to_owned(),
                false,
            ),
            Read::Failed(message) => (
                "Couldn’t read its details".to_owned(),
                message.to_string(),
                true,
            ),
        };
        div()
            .px(px(PAGE))
            .py(px(S4))
            .flex()
            .flex_col()
            .items_start()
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
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ObjectEvent::Gone))),
                    ),
                )
            })
            .when(retry, |d| {
                d.child(
                    div().pt(px(S2)).child(
                        Button::new("retry-object", "Try again")
                            .render(palette)
                            .debug_selector(|| "retry-object".to_owned())
                            .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
                    ),
                )
            })
    }

    /// The source, the values, or a view's columns.
    fn main(&self, main: Main, palette: &Palette) -> AnyElement {
        match main {
            Main::Code { lines } => {
                // As tall as its text: the page scrolls, not the source.
                let lines = f32::from(u16::try_from(lines).unwrap_or(u16::MAX));
                div()
                    .h(px(ty::LH_CODE * (lines + 1.)))
                    .pl(px(S2))
                    // Entity handles are cheap references.
                    .child(self.editor.clone())
                    .into_any_element()
            }
            Main::Words(text) => div()
                .px(px(PAGE))
                .body()
                .text_color(rgb(palette.muted))
                .child(text)
                .into_any_element(),
            Main::Rows(rows) => rows_list(rows, palette),
        }
    }

    /// The few facts that matter, a line each.
    fn facts(facts: Vec<Fact>, palette: &Palette) -> impl IntoElement {
        div()
            .px(px(PAGE))
            .flex()
            .flex_col()
            .gap(px(S2))
            .body()
            .children(facts.into_iter().map(|fact| {
                div()
                    .flex()
                    .gap(px(S4))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_none()
                            .text_color(rgb(palette.muted))
                            .child(fact.label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(720.))
                            .text_color(rgb(tone(fact.tone, palette)))
                            .child(fact.value),
                    )
            }))
    }

    /// Everything but a view's Data and DDL: what needs a person, the
    /// thing itself, then its facts.
    fn body(&self, screen: Screen, palette: &Palette, cx: &Context<Self>) -> AnyElement {
        let note = screen.callout.as_ref().map(|(title, words)| {
            callout(title, words, palette).child(Self::buttons(&screen, At::Note, palette, cx))
        });
        div()
            .id("object-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .pb(px(S6))
            .flex()
            .flex_col()
            .gap(px(S4))
            .children(note)
            .child(self.main(screen.main, palette))
            .child(Self::facts(screen.facts, palette))
            .into_any_element()
    }
}

impl Render for ObjectView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
        let screen = self.screen();
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.work))
            .text_color(rgb(palette.work_text))
            .child(self.header(screen.as_ref(), palette, cx));
        let Some(screen) = screen else {
            return base.child(self.not_ready(palette, cx));
        };
        // Entity handles are cheap references.
        let room = || div().flex_1().min_h_0().w_full();
        match (&self.grid, self.shown) {
            (Some(_), Sub::Meaning) => {
                base.child(room().children(self.meaning.as_ref().map(|(view, _)| view.clone())))
            }
            (Some(grid), Sub::Data) => base.child(room().child(grid.clone())),
            (Some(_), Sub::Ddl) => base
                .child(
                    div()
                        .flex_none()
                        .px(px(PAGE))
                        .py(px(S2))
                        .flex()
                        .justify_end()
                        .child(Self::buttons(&screen, At::Ddl, palette, cx)),
                )
                .child(room().child(self.editor.clone())),
            _ => base.child(self.body(screen, palette, cx)),
        }
    }
}

// ---- What each kind's screen says ----

/// What the page shows, worked out from what was read: no drawing, so
/// it can be checked on its own.
pub(super) struct Screen {
    title: String,
    /// What kind of thing it is, in a line.
    subtitle: String,
    /// The database's own comment, said instead of the subtitle.
    comment: Option<Box<str>>,
    main: Main,
    facts: Vec<Fact>,
    callout: Option<(String, String)>,
    actions: Vec<Action>,
}

impl Screen {
    fn said(&self) -> &str {
        self.comment.as_deref().unwrap_or(&self.subtitle)
    }
}

enum Main {
    /// The text is in the view's editor.
    Code {
        lines: usize,
    },
    Words(String),
    Rows(Rows),
}

/// A table of values: column labels, then each row's cells.
struct Rows {
    columns: Vec<(&'static str, Option<f32>, bool)>,
    cells: Vec<Vec<Cell>>,
}

struct Cell {
    text: String,
    tone: Tone,
    mono: bool,
}

const fn plain(text: String) -> Cell {
    Cell {
        text,
        tone: Tone::Plain,
        mono: true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Plain,
    Good,
    Warning,
    /// The one the person opened, among others.
    Picked,
}

struct Fact {
    label: &'static str,
    value: String,
    tone: Tone,
}

const fn fact(label: &'static str, value: String, tone: Tone) -> Fact {
    Fact { label, value, tone }
}

/// Where an action's button goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum At {
    /// Beside the name.
    Head,
    /// Over a view's DDL.
    Ddl,
    /// With the note it puts right.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Action {
    label: String,
    icon: Icon,
    at: At,
    does: Does,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Does {
    Sql(String),
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
    },
}

/// What the screen was opened for, besides what was read.
struct Asked<'a> {
    dialect: Dialect,
    schema: &'a str,
    name: &'a str,
    /// It holds rows a query can start from.
    has_rows: bool,
    security_invoker: bool,
}

fn screen(object: &ObjectRead, asked: &Asked<'_>) -> Screen {
    match object.details() {
        ObjectDetails::View(view) => view_screen(object, view, asked),
        ObjectDetails::Materialized(view) => matview_screen(object, view, asked),
        ObjectDetails::Function(function) => function_screen(object, function),
        ObjectDetails::Sequences(all) => sequences_screen(object, all, asked.name),
        ObjectDetails::Type(found) => type_screen(object, found, asked),
        ObjectDetails::Trigger(found) => trigger_screen(object, found, asked),
        ObjectDetails::Index(found) => index_screen(object, found, asked),
        ObjectDetails::Event(found) => event_screen(found, asked),
    }
}

/// The text the editor shows: the statement that makes it, or its source.
fn source_text(object: &ObjectRead) -> Option<String> {
    match object.details() {
        ObjectDetails::View(view) => Some(object.replace_view(&view.definition)),
        ObjectDetails::Materialized(view) => Some(object.create_kept_view(&view.definition)),
        // Its trailing newline would show as an empty last line.
        ObjectDetails::Function(function) => {
            function.source.as_deref().map(|s| s.trim_end().to_owned())
        }
        ObjectDetails::Trigger(found) => Some(object.replace_trigger(found).trim_end().to_owned()),
        ObjectDetails::Index(found) => Some(index_sql(found)),
        ObjectDetails::Event(found) => Some(found.statement.trim_end().to_owned()),
        ObjectDetails::Sequences(_) | ObjectDetails::Type(_) => None,
    }
}

fn open_in_query(sql: String, at: At) -> Action {
    Action {
        label: "Open in Query".to_owned(),
        icon: Icon::Code,
        at,
        does: Does::Sql(sql),
    }
}

/// Its first rows, as a query to go on from.
fn query_it(asked: &Asked<'_>) -> Option<Action> {
    asked.has_rows.then(|| Action {
        label: "Query it".to_owned(),
        icon: Icon::Code,
        at: At::Head,
        does: Does::Sql(first_rows(asked.dialect, asked.schema, asked.name)),
    })
}

/// A view's columns: a comment only where one has it.
fn columns(all: &[ViewColumn]) -> Main {
    let said = all.iter().any(|column| column.comment.is_some());
    Main::Rows(Rows {
        columns: [
            ("column", Some(220.), false),
            ("type", if said { Some(240.) } else { None }, false),
        ]
        .into_iter()
        .chain(said.then_some(("means", None, false)))
        .collect(),
        cells: all
            .iter()
            .map(|column| {
                let comment = column.comment.as_deref().unwrap_or_default();
                [&*column.name, &*column.type_name]
                    .into_iter()
                    .map(|text| plain(text.to_owned()))
                    .chain(said.then(|| Cell {
                        text: comment.to_owned(),
                        tone: Tone::Plain,
                        mono: false,
                    }))
                    .collect()
            })
            .collect(),
    })
}

/// "weekly (view), daily (materialized view)", or what to say for none.
fn names(list: &[sequelizer_engine::Dependency], none: &str) -> String {
    if list.is_empty() {
        return none.to_owned();
    }
    list.iter()
        .map(|d| format!("{} ({})", d.name, d.kind))
        .collect::<Vec<_>>()
        .join(", ")
}

fn view_screen(object: &ObjectRead, view: &ViewDetails, asked: &Asked<'_>) -> Screen {
    let rights = match view.runs_as_owner {
        Some(true) => fact(
            "security_invoker",
            "off: runs with the owner’s rights".to_owned(),
            if view.exposes.is_empty() {
                Tone::Plain
            } else {
                Tone::Warning
            },
        ),
        Some(false) => fact(
            "security_invoker",
            "on: runs with the reader’s rights".to_owned(),
            Tone::Good,
        ),
        None => fact(
            "Runs as",
            "its owner (PostgreSQL 14 has no other choice)".to_owned(),
            Tone::Plain,
        ),
    };
    let callout = view.exposes.first().map(|first| {
        let others = view.exposes.len() - 1;
        let more = if others > 0 {
            format!(" ({others} more like it)")
        } else {
            String::new()
        };
        let fix = if asked.security_invoker {
            " Turning on security_invoker makes it respect the reader’s rights."
        } else {
            " PostgreSQL 15 can make it respect the reader’s rights; here, grant the view \
             only to roles meant to see all it shows."
        };
        (
            format!("Exposes {} to roles that can’t read it", first.table),
            format!(
                "{} can SELECT {} but not {} directly{more}. Because the view runs as its \
                 owner, it bypasses that.{fix}",
                first.role, asked.name, first.table
            ),
        )
    });
    let mut actions: Vec<Action> = query_it(asked).into_iter().collect();
    actions.push(open_in_query(
        object.replace_view(&view.definition),
        At::Ddl,
    ));
    if !view.exposes.is_empty() && asked.security_invoker {
        actions.push(Action {
            label: "Write the fix".to_owned(),
            icon: Icon::Code,
            at: At::Note,
            does: Does::Sql(object.runs_as_reader()),
        });
    }
    Screen {
        title: asked.name.to_owned(),
        subtitle: if view.reads.is_empty() {
            "Reads no table".to_owned()
        } else {
            format!("Reads {}", view.reads.join(", "))
        },
        // The page's own copy.
        comment: view.comment.clone(),
        main: columns(&view.columns),
        facts: vec![
            fact(
                "Reads",
                if view.reads.is_empty() {
                    "no table".to_owned()
                } else {
                    view.reads.join(", ")
                },
                Tone::Plain,
            ),
            fact(
                "Used by",
                names(&view.used_by, "Nothing in the database"),
                Tone::Plain,
            ),
            rights,
            fact("Owner", view.owner.to_string(), Tone::Plain),
        ],
        callout,
        actions,
    }
}

fn matview_screen(object: &ObjectRead, view: &MatviewDetails, asked: &Asked<'_>) -> Screen {
    let rows = view.rows.map(|n| units::count(n, "row", "rows"));
    let refresh = match &view.unique_index {
        Some(index) => fact(
            "Refresh",
            format!("Can run CONCURRENTLY: unique index {index}"),
            Tone::Good,
        ),
        None => fact(
            "Refresh",
            "Blocks readers while it runs: no unique index for CONCURRENTLY".to_owned(),
            Tone::Warning,
        ),
    };
    let cost = if view.reads.is_empty() {
        "Reads no table".to_owned()
    } else {
        format!(
            "Reads {}",
            view.reads
                .iter()
                .map(|(name, bytes)| format!("{name} ({})", units::bytes(*bytes)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let concurrently = view.unique_index.is_some() && view.populated;
    let callout = (!view.populated).then(|| {
        (
            "Holds no rows yet".to_owned(),
            "It was made WITH NO DATA: reading it fails until it is refreshed once.".to_owned(),
        )
    });
    let mut actions = vec![Action {
        label: if concurrently {
            "Write a concurrent refresh"
        } else {
            "Write a refresh"
        }
        .to_owned(),
        icon: Icon::Code,
        at: if view.populated { At::Head } else { At::Note },
        does: Does::Sql(object.refresh(concurrently)),
    }];
    actions.extend(query_it(asked));
    actions.push(open_in_query(
        object.create_kept_view(&view.definition),
        At::Ddl,
    ));
    Screen {
        title: asked.name.to_owned(),
        subtitle: rows
            .into_iter()
            .chain([units::bytes(view.bytes)])
            .collect::<Vec<_>>()
            .join(", "),
        // The page's own copy.
        comment: view.comment.clone(),
        main: columns(&view.columns),
        facts: vec![
            refresh,
            fact("Refresh cost", cost, Tone::Plain),
            fact("Owner", view.owner.to_string(), Tone::Plain),
            fact(
                "Read by",
                names(&view.used_by, "Nothing in the database"),
                Tone::Plain,
            ),
        ],
        callout,
        actions,
    }
}

/// "plpgsql · STABLE · SECURITY DEFINER · returns void".
fn function_subtitle(function: &FunctionDetails, dialect: Dialect) -> String {
    let its_own = dialect.is_mysql();
    let volatility = match function.volatility {
        Volatility::Immutable if its_own => "DETERMINISTIC",
        _ if its_own => "NOT DETERMINISTIC",
        Volatility::Immutable => "IMMUTABLE",
        Volatility::Stable => "STABLE",
        Volatility::Volatile => "VOLATILE",
    };
    let mut subtitle = vec![function.language.to_string(), volatility.to_owned()];
    if &*function.kind != "function" {
        subtitle.insert(0, function.kind.to_string());
    }
    if function.security_definer {
        let definer = if its_own {
            "SQL SECURITY DEFINER"
        } else {
            "SECURITY DEFINER"
        };
        subtitle.push(definer.to_owned());
    }
    if let Some(returns) = &function.returns {
        subtitle.push(format!("returns {returns}"));
    }
    subtitle.join(" · ")
}

/// Who may call it, where that is known.
fn executable_by(function: &FunctionDetails) -> Option<Fact> {
    let named = function.executable_by.as_ref()?;
    Some(if function.public_execute {
        fact(
            "Executable by",
            "PUBLIC (the default)".to_owned(),
            if function.security_definer {
                Tone::Warning
            } else {
                Tone::Plain
            },
        )
    } else if named.is_empty() {
        fact("Executable by", "its owner only".to_owned(), Tone::Plain)
    } else {
        fact("Executable by", named.join(", "), Tone::Plain)
    })
}

/// Where it looks for the names it uses, where that is anybody's to turn.
fn looks_in(function: &FunctionDetails) -> Option<Fact> {
    match &function.search_path {
        SearchPath::Own => None,
        SearchPath::Fixed(path) => Some(fact("search_path", path.to_string(), Tone::Plain)),
        SearchPath::Callers => {
            let tone = if function.security_definer {
                Tone::Warning
            } else {
                Tone::Plain
            };
            Some(fact("search_path", "not set".to_owned(), tone))
        }
    }
}

/// What the server counted of its calls.
fn calls_text(calls: Calls) -> Option<String> {
    Some(match calls {
        Calls::Unknown => return None,
        Calls::NotTracked => "not counted: track_functions is off for it".to_owned(),
        Calls::Counted { calls: 0, .. } => "none since statistics began".to_owned(),
        Calls::Counted { calls, total_ms } => format!(
            "{} · {} in all",
            units::count(calls, "call", "calls"),
            units::duration(std::time::Duration::from_secs_f64(
                total_ms.max(0.) / 1_000.
            ))
        ),
    })
}

fn function_screen(object: &ObjectRead, function: &FunctionDetails) -> Screen {
    let subtitle = function_subtitle(function, object.dialect());
    let risky = function.security_definer && function.search_path == SearchPath::Callers;
    let callout = risky.then(|| {
        let who = if function.owner_superuser {
            "a superuser"
        } else {
            "its owner"
        };
        let callers = if function.public_execute {
            "callable by anyone"
        } else {
            "callable by the roles granted it"
        };
        let revoke = if function.public_execute {
            " and REVOKE EXECUTE FROM PUBLIC"
        } else {
            ""
        };
        (
            format!("Runs as {who}, {callers}, no fixed search_path"),
            format!(
                "A role that can create objects in a schema earlier on its search_path could \
                 make the names it uses mean their own objects. Fix: SET search_path on the \
                 function{revoke}."
            ),
        )
    });
    let mut actions = Vec::new();
    if risky {
        actions.push(Action {
            label: "Write the fix".to_owned(),
            icon: Icon::Code,
            at: At::Note,
            does: Does::Sql(object.secure_function(&function.signature, function.public_execute)),
        });
    }
    if let Some(source) = &function.source {
        actions.push(open_in_query(source.to_string(), At::Head));
    }
    let main = match &function.source {
        Some(source) => Main::Code {
            lines: source.trim_end().lines().count(),
        },
        None => Main::Words(format!(
            "An {} has no single source to show: it is made of other functions.",
            function.kind
        )),
    };
    let owner = if function.owner_superuser {
        format!("{} (superuser)", function.owner)
    } else {
        function.owner.to_string()
    };
    Screen {
        title: function.signature.to_string(),
        // Beside a comment, what it is goes with the facts.
        facts: function
            .comment
            .is_some()
            .then(|| fact("Is", subtitle.clone(), Tone::Plain))
            .into_iter()
            .chain((!owner.is_empty()).then(|| fact("Owner", owner, Tone::Plain)))
            .chain(executable_by(function))
            .chain(looks_in(function))
            .chain(calls_text(function.calls).map(|calls| fact("Calls", calls, Tone::Plain)))
            .collect(),
        subtitle,
        // The page's own copy.
        comment: function.comment.clone(),
        main,
        callout,
        actions,
    }
}

/// How much of its range a sequence has used, in parts per billion;
/// `None` before its first value or when the login can't see it.
fn used(sequence: &SequenceInfo) -> Option<u64> {
    let last = i128::from(sequence.last_value?);
    let limit = i128::from(sequence.limit);
    if limit == 0 {
        return None;
    }
    u64::try_from((last * 1_000_000_000 / limit).max(0)).ok()
}

/// A share in parts per billion as people read it: "69 %", "0.25 %",
/// "< 0.01 %".
fn share(ppb: u64) -> String {
    let hundredths = ppb / 100_000;
    match hundredths {
        0 if ppb == 0 => "0 %".to_owned(),
        0 => "< 0.01 %".to_owned(),
        1..100 => format!("0.{hundredths:02} %"),
        _ => format!("{} %", (hundredths + 50) / 100),
    }
}

/// Used half its range or more: worth planning for.
const NEAR: u64 = 500_000_000;

/// A sequence's row: what it numbers, its last value, how much is used.
/// `picked`: the sequence the person opened, marked among the rest.
fn sequence_row(sequence: &SequenceInfo, used: Option<u64>, picked: bool) -> Vec<Cell> {
    let what = sequence.column.as_ref().map_or_else(
        || format!("{} ({})", sequence.name, sequence.type_name),
        |column| {
            let identity = if sequence.identity { "identity, " } else { "" };
            format!("{column} ({identity}{})", sequence.type_name)
        },
    );
    let near = used.is_some_and(|u| u >= NEAR);
    vec![
        Cell {
            text: what,
            tone: if picked { Tone::Picked } else { Tone::Plain },
            mono: true,
        },
        plain(sequence.last_value.map_or_else(
            || "–".to_owned(),
            |v| u64::try_from(v).map_or_else(|_| v.to_string(), units::grouped),
        )),
        Cell {
            text: used.map_or_else(
                || "not used yet".to_owned(),
                |u| format!("{} used", share(u)),
            ),
            tone: if near { Tone::Warning } else { Tone::Plain },
            mono: false,
        },
    ]
}

fn sequences_screen(object: &ObjectRead, all: &[SequenceInfo], picked: &str) -> Screen {
    let mut ranked: Vec<(&SequenceInfo, Option<u64>)> = all.iter().map(|s| (s, used(s))).collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));
    let cells = ranked
        .iter()
        .map(|(sequence, used)| sequence_row(sequence, *used, &*sequence.name == picked))
        .collect();
    let mut facts = Vec::new();
    let mut callout = None;
    let mut actions = Vec::new();
    if let Some((top, top_used)) = ranked.first() {
        let label = top.column.as_deref().unwrap_or(&top.name);
        facts.push(fact(
            "Closest to its limit",
            format!("{label}, {}", top.type_name),
            Tone::Plain,
        ));
        facts.push(fact(
            "Limit",
            u64::try_from(top.limit).map_or_else(|_| top.limit.to_string(), units::grouped),
            Tone::Plain,
        ));
        if let Some(last) = top.last_value {
            let left = i128::from(top.limit) - i128::from(last);
            facts.push(fact(
                "Left",
                u64::try_from(left).map_or_else(
                    |_| left.to_string(),
                    |n| format!("{} values", units::grouped(n)),
                ),
                Tone::Plain,
            ));
        }
        let narrow = matches!(&*top.type_name, "integer" | "smallint");
        if narrow {
            facts.push(fact(
                "Fix",
                "ALTER COLUMN … TYPE bigint (rewrites the table) and the sequence AS bigint"
                    .to_owned(),
                Tone::Plain,
            ));
        }
        if top_used.is_some_and(|u| u >= NEAR) {
            let table = top
                .column
                .as_deref()
                .and_then(|c| c.split_once('.'))
                .map_or("its table", |(table, _)| table);
            callout = Some((
                "Plan the bigint change while it’s cheap to schedule".to_owned(),
                format!(
                    "{label} has used {} of what {} can hold. Nothing breaks until it runs \
                     out, but widening the column rewrites {table} under a lock that blocks \
                     reads and writes.",
                    top_used.map_or_default(share),
                    top.type_name
                ),
            ));
        }
        if narrow
            && let Some(sql) = top
                .column
                .as_deref()
                .and_then(|column| object.widen(column, &top.name))
        {
            actions.push(Action {
                label: "Write the change to bigint".to_owned(),
                icon: Icon::Code,
                at: if callout.is_some() {
                    At::Note
                } else {
                    At::Head
                },
                does: Does::Sql(sql),
            });
        }
    }
    Screen {
        title: units::count(
            u64::try_from(all.len()).unwrap_or(u64::MAX),
            "sequence",
            "sequences",
        ),
        subtitle: "How close each is to its limit".to_owned(),
        comment: None,
        main: Main::Rows(Rows {
            columns: vec![
                ("Sequence", None, false),
                ("Last value", Some(130.), true),
                ("Used", Some(130.), false),
            ],
            cells,
        }),
        facts,
        callout,
        actions,
    }
}

/// The type's subtitle and what the left card shows of it.
fn type_shape(shape: &TypeShape, columns: usize) -> (String, Main) {
    match shape {
        TypeShape::Enum(values) => (
            format!(
                "enum · {} · used by {}",
                units::count(u64::try_from(values.len()).unwrap_or(0), "value", "values"),
                units::count(u64::try_from(columns).unwrap_or(0), "column", "columns")
            ),
            Main::Rows(Rows {
                columns: vec![("Value", None, false), ("#", Some(60.), true)],
                cells: values
                    .iter()
                    .enumerate()
                    .map(|(i, value)| vec![plain(value.to_string()), plain((i + 1).to_string())])
                    .collect(),
            }),
        ),
        TypeShape::Domain {
            base,
            not_null,
            default,
            checks,
        } => {
            let mut cells = vec![vec![plain("over".to_owned()), plain(base.to_string())]];
            if *not_null {
                cells.push(vec![plain("null".to_owned()), plain("NOT NULL".to_owned())]);
            }
            if let Some(default) = default {
                cells.push(vec![
                    plain("default".to_owned()),
                    plain(default.to_string()),
                ]);
            }
            cells.extend(
                checks
                    .iter()
                    .map(|check| vec![plain("check".to_owned()), plain(check.to_string())]),
            );
            (
                format!("domain over {base}"),
                Main::Rows(Rows {
                    columns: vec![("", Some(90.), false), ("", None, false)],
                    cells,
                }),
            )
        }
        TypeShape::Composite(attributes) => (
            format!(
                "composite type · {}",
                units::count(
                    u64::try_from(attributes.len()).unwrap_or(0),
                    "attribute",
                    "attributes"
                )
            ),
            Main::Rows(Rows {
                columns: vec![("Name", None, false), ("Type", None, false)],
                cells: attributes
                    .iter()
                    .map(|(name, type_name)| {
                        vec![plain(name.to_string()), plain(type_name.to_string())]
                    })
                    .collect(),
            }),
        ),
        TypeShape::Range { subtype } => (
            format!("range of {subtype}"),
            Main::Words(format!(
                "Ranges of {subtype} values, with bounds that may be open."
            )),
        ),
        TypeShape::Other => (
            "type".to_owned(),
            Main::Words(
                "A base type defined in C: its input and output functions are its \
                       definition."
                    .to_owned(),
            ),
        ),
    }
}

fn type_screen(object: &ObjectRead, found: &TypeDetails, asked: &Asked<'_>) -> Screen {
    let columns = found
        .used_by
        .iter()
        .filter(|d| &*d.kind == "column")
        .count();
    let (subtitle, main) = type_shape(&found.shape, columns);
    let unused = found.used_by.is_empty();
    let mut facts = vec![
        fact(
            "Used by",
            if unused {
                "no column, view or function".to_owned()
            } else {
                found
                    .used_by
                    .iter()
                    .map(|d| format!("{} ({})", d.name, d.kind))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
            if unused { Tone::Warning } else { Tone::Plain },
        ),
        fact("Owner", found.owner.to_string(), Tone::Plain),
    ];
    let similar = found.similar.first();
    if let Some(similar) = similar {
        let extra = if similar.extra.is_empty() {
            String::new()
        } else {
            format!(
                " plus {}",
                similar
                    .extra
                    .iter()
                    .map(|v| format!("“{v}”"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        facts.push(fact(
            "Similar data",
            format!(
                "{} ({}) holds {} of its values{extra}",
                similar.column, similar.type_name, similar.shared
            ),
            Tone::Plain,
        ));
    }
    let is_enum = matches!(found.shape, TypeShape::Enum(_));
    let callout = (unused && is_enum).then(|| {
        (
            "Made, then never used".to_owned(),
            similar.map_or_else(
                || "Nothing uses it: dropping it changes nothing else.".to_owned(),
                |similar| {
                    format!(
                        "{} stayed {}. Switching it to this type rewrites the table under a \
                         full lock; a CHECK constraint gets the same protection without a \
                         rewrite.",
                        similar.column, similar.type_name
                    )
                },
            ),
        )
    });
    let mut actions = Vec::new();
    if let Some((table, _)) = similar.and_then(|s| s.column.split_once('.')) {
        actions.push(Action {
            label: format!("See {}", similar.map_or("", |s| &s.column)),
            icon: Icon::Table,
            at: At::Head,
            does: Does::Open {
                schema: asked.schema.into(),
                name: table.into(),
                kind: ObjectKind::Table,
            },
        });
    }
    if unused {
        actions.push(Action {
            label: "Write the DROP".to_owned(),
            icon: Icon::Code,
            at: if callout.is_some() {
                At::Note
            } else {
                At::Head
            },
            does: Does::Sql(object.drop_type()),
        });
    }
    Screen {
        title: asked.name.to_owned(),
        subtitle,
        // The page's own copy.
        comment: found.comment.clone(),
        main,
        facts,
        callout,
        actions,
    }
}

fn trigger_screen(object: &ObjectRead, found: &TriggerDetails, asked: &Asked<'_>) -> Screen {
    let trigger = &found.trigger;
    let source = object.replace_trigger(found);
    let (state, tone) = match trigger.state {
        TriggerState::Enabled => ("on", Tone::Plain),
        TriggerState::Disabled => ("off: nothing runs", Tone::Warning),
        TriggerState::Replica => ("only in a replica’s session", Tone::Plain),
        TriggerState::Always => ("on, in a replica’s session too", Tone::Plain),
    };
    Screen {
        title: asked.name.to_owned(),
        subtitle: trigger.when.to_string(),
        // The page's own copy.
        comment: found.comment.clone(),
        main: Main::Code {
            lines: source.trim_end().lines().count(),
        },
        // Beside a comment, when it runs goes with the facts.
        facts: found
            .comment
            .is_some()
            .then(|| fact("Runs", trigger.when.to_string(), Tone::Plain))
            .into_iter()
            .chain([
                fact("On", said_on(asked, &found.on), Tone::Plain),
                fact("Calls", trigger.calls.to_string(), Tone::Plain),
                fact("State", state.to_owned(), tone),
            ])
            .collect(),
        callout: None,
        actions: vec![
            open_table(asked, &found.on, found.on_kind),
            open_in_query(source, At::Head),
        ],
    }
}

/// The table something is on, with its schema where there are some.
fn said_on(asked: &Asked<'_>, on: &str) -> String {
    if asked.dialect.is_mysql() {
        return on.to_owned();
    }
    format!("{}.{on}", asked.schema)
}

/// Opens the table something is on.
fn open_table(asked: &Asked<'_>, on: &str, kind: ObjectKind) -> Action {
    Action {
        label: format!("Open {on}"),
        icon: Icon::Table,
        at: At::Head,
        does: Does::Open {
            schema: asked.schema.into(),
            name: on.into(),
            kind,
        },
    }
}

/// What the server runs by itself: when, whether it does, and what.
fn event_screen(found: &EventDetails, asked: &Asked<'_>) -> Screen {
    let source = found.statement.trim_end();
    let (state, tone) = if found.enabled {
        ("on", Tone::Plain)
    } else {
        ("off: it doesn’t run", Tone::Warning)
    };
    let stopped = found.enabled && !found.scheduler;
    let turn_on = Action {
        label: "Write the fix".to_owned(),
        icon: Icon::Code,
        at: At::Note,
        does: Does::Sql("SET GLOBAL event_scheduler = ON;".to_owned()),
    };
    Screen {
        title: asked.name.to_owned(),
        subtitle: format!("Runs {}", found.schedule),
        // The page's own copy.
        comment: found.comment.clone(),
        main: Main::Code {
            lines: source.lines().count(),
        },
        // Beside a comment, when it runs goes with the facts.
        facts: found
            .comment
            .is_some()
            .then(|| fact("Runs", found.schedule.to_string(), Tone::Plain))
            .into_iter()
            .chain([
                fact("State", state.to_owned(), tone),
                fact(
                    "Last ran",
                    found.last_run.as_deref().unwrap_or("not yet").to_owned(),
                    Tone::Plain,
                ),
                fact("Owner", found.owner.to_string(), Tone::Plain),
            ])
            .collect(),
        callout: stopped.then(|| {
            (
                "The server isn’t running its events".to_owned(),
                "This one is on, but the event scheduler is off, so none of them run. Turning \
                 it on counts for the whole server, until it restarts: its configuration has \
                 to say so too."
                    .to_owned(),
            )
        }),
        actions: stopped
            .then_some(turn_on)
            .into_iter()
            .chain([open_in_query(source.to_owned(), At::Head)])
            .collect(),
    }
}

fn index_sql(found: &IndexDetails) -> String {
    format!("{};", found.index.statement.trim_end())
}

fn index_screen(object: &ObjectRead, found: &IndexDetails, asked: &Asked<'_>) -> Screen {
    let index = &found.index;
    let source = index_sql(found);
    let kind = match (index.kind, index.constraint) {
        (IndexKind::Primary, _) => "the primary key",
        (IndexKind::Unique, true) => "unique, behind a constraint",
        (IndexKind::Unique, false) => "unique",
        (IndexKind::Plain, true) => "behind a constraint",
        (IndexKind::Plain, false) => "",
    };
    let on = format!("On {}, {}", found.on, index.definition);
    let subtitle = if kind.is_empty() {
        on
    } else {
        format!("{on} · {kind}")
    };
    let read = index.scans.map(|scans| match scans {
        0 => "never, since statistics began".to_owned(),
        scans => format!(
            "{} since statistics began",
            units::count(scans, "time", "times")
        ),
    });
    let mut actions = vec![open_table(asked, &found.on, found.on_kind)];
    if !index.valid {
        actions.push(Action {
            label: "Write the fix".to_owned(),
            icon: Icon::Code,
            at: At::Note,
            does: Does::Sql(object.build_index_again()),
        });
    }
    actions.push(open_in_query(source.clone(), At::Head));
    Screen {
        title: asked.name.to_owned(),
        // The page's own copy.
        comment: found.comment.clone(),
        main: Main::Code {
            lines: source.lines().count(),
        },
        // Beside a comment, what it is on goes with the facts.
        facts: found
            .comment
            .is_some()
            .then(|| fact("Is", subtitle.clone(), Tone::Plain))
            .into_iter()
            .chain((index.bytes > 0).then(|| fact("Size", units::bytes(index.bytes), Tone::Plain)))
            .chain(read.map(|read| fact("Read", read, Tone::Plain)))
            .collect(),
        subtitle,
        callout: (!index.valid).then(|| {
            (
                "It was never finished, so no query uses it".to_owned(),
                "Building it failed or was stopped part way. It still slows every change to \
                 the table. Build it again, or drop it."
                    .to_owned(),
            )
        }),
        actions,
    }
}

// ---- Pieces ----

/// What the header calls each kind.
const fn kind_word(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::View => "A view",
        ObjectKind::MaterializedView => "A kept (materialized) view",
        ObjectKind::Function | ObjectKind::Aggregate => "A function",
        ObjectKind::Sequence => "Sequences",
        ObjectKind::Trigger => "A trigger",
        ObjectKind::Index => "An index",
        ObjectKind::Event => "An event",
        _ => "A type",
    }
}

fn tone(tone: Tone, palette: &Palette) -> u32 {
    match tone {
        Tone::Plain => palette.work_text,
        Tone::Good => palette.ok,
        Tone::Warning => palette.warning,
        Tone::Picked => palette.accent,
    }
}

fn rows_list(rows: Rows, palette: &Palette) -> AnyElement {
    let columns: Vec<_> = rows
        .columns
        .iter()
        .map(|(label, width, at_right)| match (width, at_right) {
            (Some(w), true) => right(label, *w),
            (Some(w), false) => fixed(label, *w),
            (None, _) => grow(label),
        })
        .collect();
    let cells = rows
        .cells
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| {
                    let ink = tone(cell.tone, palette);
                    match (cell.mono, cell.tone) {
                        (true, _) => code(cell.text, ink),
                        (false, Tone::Plain) => words(cell.text, ink),
                        (false, _) => div()
                            .body()
                            .semibold()
                            .truncate()
                            .text_color(rgb(ink))
                            .child(cell.text)
                            .into_any_element(),
                    }
                })
                .collect()
        })
        .collect();
    flat_table(&columns, cells, None, palette)
}

/// A note that needs attention: a tinted card, a bold title, words.
fn callout(title: &str, body: &str, palette: &Palette) -> Div {
    let warning: Hsla = rgb(palette.warning).into();
    div()
        .mx(px(PAGE))
        .flex()
        .flex_col()
        .gap(px(S2))
        .px(px(S4))
        .py(px(S3))
        .rounded(px(RADIUS_LARGE))
        .bg(warning.opacity(0.1))
        .body()
        .child(
            div()
                .semibold()
                .text_color(rgb(palette.warning))
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_color(rgb(palette.work_text))
                .child(body.to_owned()),
        )
}

#[cfg(test)]
#[path = "object_tests.rs"]
mod tests;
