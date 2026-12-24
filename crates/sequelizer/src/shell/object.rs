//! The screen for a view, materialized view, function, sequence or type,
//! as the `ObjectKinds` boards draw them: what it is over its definition
//! (or values) on the left, and on the right the facts that matter about
//! it, a callout when one of them needs attention, and what to do next.
//!
//! One read of the catalog ([`Connection::object`], one round trip) when
//! the tab opens and on Refresh. Everything the screen offers to change is
//! drafted into a new SQL tab for the person to read and run: the screen
//! itself never writes.

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    ParentElement, Render, SharedString, Styled, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_engine::{
    Calls, FunctionDetails, MatviewDetails, ObjectDetails, ObjectKind, SequenceInfo, TypeDetails,
    TypeShape, ViewDetails, Volatility,
};

use super::table::{card, code, fixed, grow, right, table_card, words};
use crate::db::{Connection, ObjectRead};
use crate::editor::{Source, SqlEditor};
use crate::theme::size::{CARD_HEAD, S2, S3, S4, S6};
use crate::theme::ty::{self, Type as _};
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind};
use crate::units;

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ObjectEvent {
    /// Read the object again.
    Refresh,
    /// Open this text in a new query tab.
    OpenSql(String),
    /// Open another object's tab.
    Open {
        schema: Box<str>,
        name: Box<str>,
        kind: ObjectKind,
    },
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
    /// "prod-orders · orders · public".
    pub(super) place: String,
    /// `SELECT * FROM` it, for kinds that hold rows.
    pub(super) data_sql: Option<String>,
    /// The server can make a view run with its reader's rights.
    pub(super) security_invoker: bool,
    pub(super) source: Source,
    pub(super) appearance: Appearance,
}

pub(super) struct ObjectView {
    appearance: Appearance,
    focus: FocusHandle,
    schema: SharedString,
    name: SharedString,
    kind: ObjectKind,
    place: SharedString,
    data_sql: Option<String>,
    security_invoker: bool,
    read: Read,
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
    /// What kind of object it shows, for its tab's mark.
    pub(super) fn names(&self) -> (&str, &str) {
        (&self.schema, &self.name)
    }

    pub(super) const fn kind(&self) -> ObjectKind {
        self.kind
    }

    pub(super) fn new(opened: Opened<'_>, cx: &mut Context<Self>) -> Self {
        let Opened {
            schema,
            name,
            kind,
            place,
            data_sql,
            security_invoker,
            source,
            appearance,
        } = opened;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::read_only("", cx);
            editor.set_source(source, cx);
            editor.set_appearance(appearance, cx);
            editor
        });
        Self {
            appearance,
            focus: cx.focus_handle(),
            // The view's own copies, for its header and its reads.
            schema: SharedString::from(schema.to_owned()),
            name: SharedString::from(name.to_owned()),
            kind,
            place: place.into(),
            data_sql,
            security_invoker,
            read: Read::Missing,
            editor,
        }
    }

    /// Reads the object on `connection`; what shows now stays until it
    /// comes.
    pub(super) fn load(&mut self, connection: &Connection, cx: &mut Context<Self>) {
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
        self.read = Read::Reading { _task: task };
        cx.notify();
    }

    /// Shows what was read; the editor gets its definition or source.
    fn ready(&mut self, read: Read, cx: &mut Context<Self>) {
        let text = match &read {
            Read::Ready(object) => source_text(object.details()),
            _ => None,
        };
        self.editor.update(cx, |editor, cx| {
            editor.replace_all(text.unwrap_or_default(), cx);
            editor.go_to_line(0, cx);
        });
        self.read = read;
        cx.notify();
    }

    /// Where it is, after the window moved to another database.
    pub(super) fn set_place(&mut self, label: &str, database: &str, cx: &mut Context<Self>) {
        self.place = format!("{label} · {database} · {}", self.schema).into();
        cx.notify();
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.editor
            .update(cx, |editor, cx| editor.set_appearance(appearance, cx));
        cx.notify();
    }

    fn screen(&self) -> Option<Screen> {
        let Read::Ready(object) = &self.read else {
            return None;
        };
        let asked = Asked {
            schema: &self.schema,
            name: &self.name,
            data_sql: self.data_sql.as_deref(),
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

    fn header(&self, screen: Option<&Screen>, palette: &Palette, cx: &Context<Self>) -> Div {
        let reading = matches!(self.read, Read::Reading { .. });
        let title = screen.map_or_else(|| self.name.to_string(), |s| s.title.clone());
        let subtitle = screen.map_or_else(
            || if reading { "Reading…" } else { "" }.to_owned(),
            |s| s.subtitle.clone(),
        );
        div()
            .flex_none()
            .px(px(S6))
            .pt(px(S4))
            .pb(px(S3))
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
                            .child(format!("{} · {}", self.place, kind_word(self.kind))),
                    )
                    .child(
                        div()
                            .mono_headline()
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
                            .child(subtitle),
                    ),
            )
            .child(
                Button::new("refresh-object", "Refresh")
                    .kind(Kind::Quiet)
                    .small()
                    .disabled(reading)
                    .render(palette)
                    .debug_selector(|| "refresh-object".to_owned())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ObjectEvent::Refresh))),
            )
    }

    /// Reading, missing or failed: said in a card where the screen goes.
    fn not_ready(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let (title, words, retry) = match &self.read {
            Read::Ready(_) | Read::Reading { .. } => (
                String::new(),
                "Reading its details from the catalog…".to_owned(),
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
                "Couldn’t read its details".to_owned(),
                message.to_string(),
                true,
            ),
        };
        div().px(px(S6)).child(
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
                            Button::new("retry-object", "Try again")
                                .render(palette)
                                .debug_selector(|| "retry-object".to_owned())
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(ObjectEvent::Refresh))),
                        ),
                    )
                }),
        )
    }

    /// The definition, source or values, on the left.
    fn left(&self, left: Left, palette: &Palette) -> AnyElement {
        match left {
            Left::Code { title, note, lines } => {
                // Tall enough for the text, never taller than the room.
                let height =
                    ty::LH_CODE * (f32::from(u16::try_from(lines).unwrap_or(u16::MAX)) + 1.) + 16.;
                card(palette)
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(card_head(title, note, palette))
                    .child(
                        div()
                            .h(px(height))
                            .max_h_full()
                            .min_h_0()
                            .py(px(S2))
                            .child(self.editor.clone()),
                    )
                    .into_any_element()
            }
            Left::Words { title, note, text } => card(palette)
                .child(card_head(title, note, palette))
                .child(
                    div()
                        .px(px(S4))
                        .py(px(S3))
                        .body()
                        .text_color(rgb(palette.muted))
                        .child(text),
                )
                .into_any_element(),
            Left::Rows { title, note, rows } => rows_card(title, note, rows, palette),
        }
    }

    fn facts(screen: &Screen, palette: &Palette) -> impl IntoElement {
        card(palette)
            .px(px(S4))
            .py(px(S3))
            .flex()
            .flex_col()
            .gap(px(S2))
            .children(screen.facts.iter().map(|fact| {
                div()
                    .flex()
                    .gap(px(S4))
                    .body()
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
                            .text_color(rgb(tone(fact.tone, palette)))
                            .when(fact.tone != Tone::Plain, ty::Type::semibold)
                            .child(fact.value.clone()),
                    )
            }))
            .child(
                div()
                    .pt(px(S1_5))
                    .caption()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(screen.facts_from),
            )
    }

    fn actions(screen: &Screen, palette: &Palette, cx: &Context<Self>) -> impl IntoElement {
        card(palette)
            .px(px(S4))
            .py(px(S3))
            .flex()
            .flex_wrap()
            .gap(px(S2))
            .children(screen.actions.iter().enumerate().map(|(i, action)| {
                Button::new(("object-action", i), action.label.clone())
                    .kind(if action.primary {
                        Kind::Primary
                    } else {
                        Kind::Secondary
                    })
                    .render(palette)
                    .debug_selector(|| format!("action-{i}"))
                    .on_click(cx.listener(move |view, _, _, cx| view.act(i, cx)))
            }))
    }
}

/// Half the small spacing step, for a footnote under the facts.
const S1_5: f32 = 4.;

impl Render for ObjectView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.appearance.palette();
        let screen = self.screen();
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(screen.as_ref(), palette, cx));
        let Some(screen) = screen else {
            return base.child(self.not_ready(palette, cx));
        };
        let facts = Self::facts(&screen, palette).into_any_element();
        let callout = screen
            .callout
            .as_ref()
            .map(|(title, body)| callout(title, body, palette));
        let actions = (!screen.actions.is_empty())
            .then(|| Self::actions(&screen, palette, cx).into_any_element());
        let left = self.left(screen.left, palette);
        base.child(
            div()
                .id("object-body")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(S6))
                .pb(px(S6))
                .flex()
                .items_start()
                .gap(px(S4))
                .child(div().flex_1().min_w_0().child(left))
                .child(
                    div()
                        .w(px(480.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(S4))
                        .child(facts)
                        .children(callout)
                        .children(actions),
                ),
        )
    }
}

// ---- What each kind's screen says ----

/// What the screen shows, worked out from what was read: no drawing, so
/// it can be checked on its own.
pub(super) struct Screen {
    title: String,
    subtitle: String,
    left: Left,
    facts: Vec<Fact>,
    /// Where the facts come from, in the catalog's words.
    facts_from: &'static str,
    callout: Option<(String, String)>,
    actions: Vec<Action>,
}

enum Left {
    /// The text is in the view's editor.
    Code {
        title: &'static str,
        note: &'static str,
        lines: usize,
    },
    Words {
        title: &'static str,
        note: &'static str,
        text: String,
    },
    Rows {
        title: &'static str,
        note: &'static str,
        rows: Rows,
    },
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Action {
    label: String,
    primary: bool,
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
    schema: &'a str,
    name: &'a str,
    data_sql: Option<&'a str>,
    security_invoker: bool,
}

fn screen(object: &ObjectRead, asked: &Asked<'_>) -> Screen {
    match object.details() {
        ObjectDetails::View(view) => view_screen(object, view, asked),
        ObjectDetails::Materialized(view) => matview_screen(object, view, asked),
        ObjectDetails::Function(function) => function_screen(object, function),
        ObjectDetails::Sequences(all) => sequences_screen(object, all, asked.name),
        ObjectDetails::Type(found) => type_screen(object, found, asked),
    }
}

/// The text the editor shows: a definition or source.
fn source_text(details: &ObjectDetails) -> Option<&str> {
    match details {
        ObjectDetails::View(view) => Some(view.definition.trim_start_matches(' ')),
        ObjectDetails::Materialized(view) => Some(view.definition.trim_start_matches(' ')),
        // Its trailing newline would show as an empty last line.
        ObjectDetails::Function(function) => function.source.as_deref().map(str::trim_end),
        ObjectDetails::Sequences(_) | ObjectDetails::Type(_) => None,
    }
}

fn code_left(title: &'static str, note: &'static str, text: &str) -> Left {
    Left::Code {
        title,
        note,
        lines: text.trim_end().lines().count(),
    }
}

fn open_data(asked: &Asked<'_>, primary: bool) -> Option<Action> {
    asked.data_sql.map(|sql| Action {
        label: "Open as data".to_owned(),
        primary,
        does: Does::Sql(sql.to_owned()),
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
    let mut actions: Vec<Action> = open_data(asked, true).into_iter().collect();
    actions.push(Action {
        label: "Edit as CREATE OR REPLACE".to_owned(),
        primary: false,
        does: Does::Sql(object.replace_view(&view.definition)),
    });
    if !view.exposes.is_empty() && asked.security_invoker {
        actions.push(Action {
            label: "Draft security_invoker".to_owned(),
            primary: false,
            does: Does::Sql(object.runs_as_reader()),
        });
    }
    Screen {
        title: asked.name.to_owned(),
        subtitle: format!(
            "Plain view · owner {} · {}",
            view.owner,
            units::count(
                u64::try_from(view.used_by.len()).unwrap_or(u64::MAX),
                "dependant",
                "dependants"
            )
        ),
        left: code_left("Definition", "pg_get_viewdef(oid, true)", &view.definition),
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
                names(&view.used_by, "nothing in the database"),
                Tone::Plain,
            ),
            rights,
            fact("Columns", view.columns.to_string(), Tone::Plain),
        ],
        facts_from: "pg_depend · pg_rewrite · pg_class.reloptions · aclexplode",
        callout,
        actions,
    }
}

fn matview_screen(object: &ObjectRead, view: &MatviewDetails, asked: &Asked<'_>) -> Screen {
    let rows = view.rows.map_or_else(
        || "rows not counted yet".to_owned(),
        |n| units::count(n, "row", "rows"),
    );
    let refresh = match &view.unique_index {
        Some(index) => fact(
            "Refresh",
            format!("CONCURRENTLY possible: unique index {index}"),
            Tone::Good,
        ),
        None => fact(
            "Refresh",
            "blocks readers while it runs: no unique index for CONCURRENTLY".to_owned(),
            Tone::Warning,
        ),
    };
    let cost = if view.reads.is_empty() {
        "reads no table".to_owned()
    } else {
        format!(
            "reads {}",
            view.reads
                .iter()
                .map(|(name, bytes)| format!("{name} ({})", units::bytes(*bytes)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let concurrently = view.unique_index.is_some() && view.populated;
    let callout = if view.populated {
        (
            "PostgreSQL doesn’t record refresh times".to_owned(),
            "Nothing in the catalog says when it was last refreshed. If a scheduled job \
             refreshes it, that job’s schedule is the place to look."
                .to_owned(),
        )
    } else {
        (
            "Not populated yet".to_owned(),
            "It was made WITH NO DATA: reading it fails until it is refreshed once.".to_owned(),
        )
    };
    let mut actions = vec![Action {
        label: if concurrently {
            "Refresh concurrently"
        } else {
            "Refresh"
        }
        .to_owned(),
        primary: true,
        does: Does::Sql(object.refresh(concurrently)),
    }];
    actions.extend(open_data(asked, false));
    Screen {
        title: asked.name.to_owned(),
        subtitle: format!(
            "{rows} · {} · {}",
            units::bytes(view.bytes),
            if view.populated {
                "populated"
            } else {
                "not populated"
            }
        ),
        left: code_left(
            "Definition",
            "pg_get_viewdef · pg_matviews",
            &view.definition,
        ),
        facts: vec![
            refresh,
            fact("Refresh cost", cost, Tone::Plain),
            fact(
                "Read by",
                names(&view.used_by, "nothing in the database"),
                Tone::Plain,
            ),
        ],
        facts_from: "pg_class.relispopulated · pg_index · pg_depend",
        callout: Some(callout),
        actions,
    }
}

/// "plpgsql · STABLE · SECURITY DEFINER · returns void".
fn function_subtitle(function: &FunctionDetails) -> String {
    let volatility = match function.volatility {
        Volatility::Immutable => "IMMUTABLE",
        Volatility::Stable => "STABLE",
        Volatility::Volatile => "VOLATILE",
    };
    let mut subtitle = vec![function.language.to_string(), volatility.to_owned()];
    if &*function.kind != "function" {
        subtitle.insert(0, function.kind.to_string());
    }
    if function.security_definer {
        subtitle.push("SECURITY DEFINER".to_owned());
    }
    if let Some(returns) = &function.returns {
        subtitle.push(format!("returns {returns}"));
    }
    subtitle.join(" · ")
}

/// Who may call it.
fn executable_by(function: &FunctionDetails) -> Fact {
    if function.public_execute {
        fact(
            "Executable by",
            "PUBLIC (the default)".to_owned(),
            if function.security_definer {
                Tone::Warning
            } else {
                Tone::Plain
            },
        )
    } else if function.executable_by.is_empty() {
        fact("Executable by", "its owner only".to_owned(), Tone::Plain)
    } else {
        fact(
            "Executable by",
            function.executable_by.join(", "),
            Tone::Plain,
        )
    }
}

/// What the server counted of its calls.
fn calls_text(calls: Calls) -> String {
    match calls {
        Calls::NotTracked => "not counted: track_functions is off for it".to_owned(),
        Calls::Counted { calls: 0, .. } => "none since statistics began".to_owned(),
        Calls::Counted { calls, total_ms } => format!(
            "{} · {} in all",
            units::count(calls, "call", "calls"),
            units::duration(std::time::Duration::from_secs_f64(
                total_ms.max(0.) / 1_000.
            ))
        ),
    }
}

fn function_screen(object: &ObjectRead, function: &FunctionDetails) -> Screen {
    let subtitle = function_subtitle(function);
    let risky = function.security_definer && function.search_path.is_none();
    let executable = executable_by(function);
    let calls = calls_text(function.calls);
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
            label: "Draft the fix".to_owned(),
            primary: true,
            does: Does::Sql(object.secure_function(&function.signature, function.public_execute)),
        });
    }
    if let Some(source) = &function.source {
        actions.push(Action {
            label: "Edit source".to_owned(),
            primary: !risky,
            does: Does::Sql(source.to_string()),
        });
    }
    let left = match &function.source {
        Some(source) => code_left("Source", "pg_get_functiondef(oid)", source),
        None => Left::Words {
            title: "Source",
            note: "pg_proc",
            text: format!(
                "An {} has no single source to show: it is made of other functions.",
                function.kind
            ),
        },
    };
    let owner = if function.owner_superuser {
        format!("{} (superuser)", function.owner)
    } else {
        function.owner.to_string()
    };
    Screen {
        title: function.signature.to_string(),
        subtitle,
        left,
        facts: vec![
            fact("Owner", owner, Tone::Plain),
            executable,
            match &function.search_path {
                Some(path) => fact("search_path", path.to_string(), Tone::Plain),
                None => fact(
                    "search_path",
                    "not set".to_owned(),
                    if function.security_definer {
                        Tone::Warning
                    } else {
                        Tone::Plain
                    },
                ),
            },
            fact("Calls", calls, Tone::Plain),
        ],
        facts_from: "pg_proc · has_function_privilege · pg_stat_user_functions",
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
                label: "Draft a bigint migration".to_owned(),
                primary: true,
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
        subtitle: "how close each is to its limit".to_owned(),
        left: Left::Rows {
            title: "Sequences by headroom",
            note: "pg_sequences.last_value · pg_attribute type",
            rows: Rows {
                columns: vec![
                    ("Sequence", None, false),
                    ("Last value", Some(130.), true),
                    ("Used", Some(110.), false),
                ],
                cells,
            },
        },
        facts,
        facts_from: "pg_sequence · pg_depend",
        callout,
        actions,
    }
}

/// The type's subtitle and what the left card shows of it.
fn type_shape(shape: &TypeShape, columns: usize) -> (String, Left) {
    match shape {
        TypeShape::Enum(values) => (
            format!(
                "enum · {} · used by {}",
                units::count(u64::try_from(values.len()).unwrap_or(0), "value", "values"),
                units::count(u64::try_from(columns).unwrap_or(0), "column", "columns")
            ),
            Left::Rows {
                title: "Values, in sort order",
                note: "pg_enum ORDER BY enumsortorder",
                rows: Rows {
                    columns: vec![("Value", None, false), ("#", Some(60.), true)],
                    cells: values
                        .iter()
                        .enumerate()
                        .map(|(i, value)| {
                            vec![plain(value.to_string()), plain((i + 1).to_string())]
                        })
                        .collect(),
                },
            },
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
                Left::Rows {
                    title: "Definition",
                    note: "pg_type · pg_constraint",
                    rows: Rows {
                        columns: vec![("", Some(90.), false), ("", None, false)],
                        cells,
                    },
                },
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
            Left::Rows {
                title: "Attributes",
                note: "pg_attribute",
                rows: Rows {
                    columns: vec![("Name", None, false), ("Type", None, false)],
                    cells: attributes
                        .iter()
                        .map(|(name, type_name)| {
                            vec![plain(name.to_string()), plain(type_name.to_string())]
                        })
                        .collect(),
                },
            },
        ),
        TypeShape::Range { subtype } => (
            format!("range of {subtype}"),
            Left::Words {
                title: "Definition",
                note: "pg_range",
                text: format!("Ranges of {subtype} values, with bounds that may be open."),
            },
        ),
        TypeShape::Other => (
            "type".to_owned(),
            Left::Words {
                title: "Definition",
                note: "pg_type",
                text: "A base type defined in C: its input and output functions are its \
                       definition."
                    .to_owned(),
            },
        ),
    }
}

fn type_screen(object: &ObjectRead, found: &TypeDetails, asked: &Asked<'_>) -> Screen {
    let columns = found
        .used_by
        .iter()
        .filter(|d| &*d.kind == "column")
        .count();
    let (subtitle, left) = type_shape(&found.shape, columns);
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
            primary: true,
            does: Does::Open {
                schema: asked.schema.into(),
                name: table.into(),
                kind: ObjectKind::Table,
            },
        });
    }
    if unused {
        actions.push(Action {
            label: "Drop the type".to_owned(),
            primary: actions.is_empty(),
            does: Does::Sql(object.drop_type()),
        });
    }
    Screen {
        title: asked.name.to_owned(),
        subtitle,
        left,
        facts,
        facts_from: "pg_type · pg_depend · pg_stats",
        callout,
        actions,
    }
}

// ---- Pieces ----

/// What the header calls each kind, after where it is.
const fn kind_word(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::View => "view",
        ObjectKind::MaterializedView => "materialized view",
        ObjectKind::Function | ObjectKind::Aggregate => "function",
        ObjectKind::Sequence => "sequences",
        _ => "type",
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

/// A card's head: its title, and where its content comes from.
fn card_head(title: &'static str, note: &'static str, palette: &Palette) -> Div {
    div()
        .h(px(CARD_HEAD + 8.))
        .px(px(S4))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .border_b_1()
        .border_color(rgb(palette.border))
        .child(
            div()
                .body()
                .semibold()
                .text_color(rgb(palette.work_text))
                .child(title),
        )
        .child(
            div()
                .caption()
                .mono()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(note),
        )
}

fn rows_card(title: &'static str, note: &'static str, rows: Rows, palette: &Palette) -> AnyElement {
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
    card(palette)
        .child(card_head(title, note, palette))
        .child(table_card(&columns, cells, None, palette))
        .into_any_element()
}

/// A note that needs attention: a tinted card, a bold title, words.
fn callout(title: &str, body: &str, palette: &Palette) -> AnyElement {
    let warning: Hsla = rgb(palette.warning).into();
    div()
        .px(px(S4))
        .py(px(S3))
        .rounded(px(crate::theme::size::RADIUS_LARGE))
        .bg(warning.opacity(0.1))
        .border_1()
        .border_color(warning.opacity(0.45))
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
        .into_any_element()
}

#[cfg(test)]
#[path = "object_tests.rs"]
mod tests;
