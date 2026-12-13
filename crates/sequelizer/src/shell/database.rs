//! A database's own screen, across its environments: Environments lists
//! each saved connection that is one of them (and its replicas), and the
//! tables that differ between them, as migration status: a change made on
//! an earlier environment is on its way; one only the last has was made
//! there alone.
//!
//! Knowledge (`known`) is what is written about the database and its
//! tables, one text for every environment, against each one's columns.
//!
//! Everything is read from Sequelizer's own file: the catalogs last read
//! on each environment. Nothing here connects to another environment's
//! server; opening one opens its window.

use gpui::{
    Context, Div, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Name;
use sequelizer_context::drift::{Cell, Drift, Standing, drift};
use sequelizer_store::{Error, SavedConnection, Scope, Store};

use super::table::card;
use crate::field::{FieldEvent, TextField};
use crate::local::Local;
use crate::theme::size::{CARD_ROW, S1, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{Appearance, Palette};
use crate::ui::{Button, Kind, dot, segmented};
use crate::windows;

mod about;
mod known;
mod schemas;

/// The tab's two pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Environments,
    Knowledge,
}

/// What the view asks of the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DatabaseEvent {
    /// Open this table's tab, here.
    OpenTable { schema: Box<str>, name: Box<str> },
}

/// One environment or replica of the database.
struct Member {
    saved: SavedConnection,
    /// Tables in the catalog last read there; `None` when none was.
    tables: Option<usize>,
}

struct Ready {
    /// In pipeline order, replicas after the environment they copy.
    members: Vec<Member>,
    /// The members compared (not replicas), as indexes into `members`.
    compared: Vec<usize>,
    /// The tables that differ, a cell per compared member.
    drift: Vec<Drift>,
    known: known::Knowledge,
    /// The catalog last read on this window's own connection: what Try a
    /// question picks from.
    catalog: Option<sequelizer_context::Catalog>,
}

enum Read {
    Reading {
        _task: Task<()>,
    },
    /// Boxed: far larger than the others.
    Ready(Box<Ready>),
    Failed(SharedString),
}

pub(super) struct DatabaseView {
    appearance: Appearance,
    focus: FocusHandle,
    /// The database, and the saved connection this window is on.
    group: (i64, SharedString),
    here: i64,
    page: Page,
    read: Read,
    /// The database's own facts, while their form is open.
    about: Option<about::AboutForm>,
    /// Why the last save of them failed.
    about_failed: Option<SharedString>,
    /// A schema's facts, while their form is open.
    schema_form: Option<schemas::SchemaForm>,
    /// A schema whose form was asked for before the page was read.
    wanted_schema: Option<Box<str>>,
    /// Try a question's question.
    trying: Entity<TextField>,
    _trying_events: Subscription,
}

impl EventEmitter<DatabaseEvent> for DatabaseView {}

impl Focusable for DatabaseView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Reads the database's members and compares their cached catalogs.
fn read(store: &Store, group: i64, here: i64) -> Result<Ready, Error> {
    let order = store.environments()?;
    let at = |id: i64| order.iter().position(|e| e.id == id).unwrap_or(usize::MAX);
    let mut members: Vec<SavedConnection> = store
        .connections()?
        .into_iter()
        .filter(|c| c.group.id == group)
        .collect();
    members.sort_by_key(|c| (at(c.environment.id), c.replica));
    let catalogs = members
        .iter()
        .map(|c| {
            store
                .load_catalog(Scope {
                    connection: &c.name,
                    database: &c.database,
                })
                .map(|cached| cached.map(|(_, catalog)| catalog))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let compared: Vec<usize> = (0..members.len())
        .filter(|&i| members.get(i).is_some_and(|m| !m.replica))
        .collect();
    let compared_catalogs: Vec<Option<&sequelizer_context::Catalog>> = compared
        .iter()
        .map(|&i| catalogs.get(i).and_then(Option::as_ref))
        .collect();
    let drift = drift(&compared_catalogs);
    let key = sequelizer_store::database_key(group);
    let known = known::knowledge(
        store.all_knowledge(Scope {
            connection: &key,
            database: "",
        })?,
        &compared_catalogs,
    );
    let mine = members.iter().position(|m| m.id == here);
    let tables: Vec<Option<usize>> = catalogs
        .iter()
        .map(|c| c.as_ref().map(sequelizer_context::Catalog::len))
        .collect();
    let catalog = mine.and_then(|at| catalogs.into_iter().nth(at)).flatten();
    let members = members
        .into_iter()
        .zip(tables)
        .map(|(saved, tables)| Member { saved, tables })
        .collect();
    Ok(Ready {
        members,
        compared,
        drift,
        known,
        catalog,
    })
}

impl DatabaseView {
    pub(super) fn new(
        group: (i64, SharedString),
        here: i64,
        page: Page,
        appearance: Appearance,
        cx: &mut Context<Self>,
    ) -> Self {
        // SEQUELIZER_DEV_TRY=<question> types it into Try a question.
        let asked = std::env::var("SEQUELIZER_DEV_TRY").unwrap_or_default();
        let trying = cx.new(|cx| {
            TextField::new(&asked, cx)
                .with_placeholder("What was revenue last week by channel, after refunds?")
                .with_appearance(appearance)
        });
        let events = cx.subscribe(&trying, |_, _, event: &FieldEvent, cx| {
            if *event == FieldEvent::Changed {
                cx.notify();
            }
        });
        let mut view = Self {
            appearance,
            focus: cx.focus_handle(),
            group,
            here,
            page,
            read: Read::Failed("Not read yet.".into()),
            about: None,
            about_failed: None,
            schema_form: None,
            wanted_schema: None,
            trying,
            _trying_events: events,
        };
        view.load(cx);
        view
    }

    pub(super) fn set_appearance(&mut self, appearance: Appearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.trying
            .update(cx, |field, cx| field.set_appearance(appearance, cx));
        cx.notify();
    }

    /// Shows `page`, read as it was.
    pub(super) fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }

    /// Reads it again: after a catalog is read, or on Refresh.
    pub(super) fn load(&mut self, cx: &Context<Self>) {
        let Some(local) = cx.try_global::<Local>() else {
            self.read = Read::Failed("Sequelizer's own file isn't open.".into());
            return;
        };
        let (group, here) = (self.group.0, self.here);
        let asking = local.ask(move |store| read(store, group, here));
        let task = cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.read = match read {
                    Some(Ok(ready)) => Read::Ready(Box::new(ready)),
                    Some(Err(error)) => Read::Failed(error.to_string().into()),
                    None => Read::Failed("Sequelizer's own file isn't open.".into()),
                };
                cx.notify();
            })
            .ok();
        });
        self.read = Read::Reading { _task: task };
    }

    fn header(&self, palette: &Palette, cx: &Context<Self>) -> Div {
        let subtitle = match &self.read {
            Read::Reading { .. } => "Reading what this Mac knows…".to_owned(),
            Read::Failed(why) => why.to_string(),
            Read::Ready(ready) => {
                let environments = ready.compared.len();
                let replicas = ready.members.len() - environments;
                let differ = match ready.drift.len() {
                    0 => "no tables differ".to_owned(),
                    1 => "1 table differs".to_owned(),
                    n => format!("{n} tables differ"),
                };
                let replicas = match replicas {
                    0 => String::new(),
                    1 => ", 1 replica".to_owned(),
                    n => format!(", {n} replicas"),
                };
                format!("{environments} environments{replicas} · {differ}")
            }
        };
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
                            .child(match self.page {
                                Page::Environments => "Database · Environments",
                                Page::Knowledge => "Database · Knowledge",
                            }),
                    )
                    .child(div().mono_headline().truncate().child(self.group.1.clone()))
                    .child(
                        div()
                            .body()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(subtitle),
                    ),
            )
            .child(segmented(
                palette,
                "database-page",
                [
                    (Page::Environments, "Environments", None),
                    (Page::Knowledge, "Knowledge", None),
                ],
                self.page,
                cx,
                |view: &mut Self, page, _, cx| view.show(page, cx),
            ))
            .child(
                Button::new("refresh-database", "Refresh")
                    .kind(Kind::Quiet)
                    .small()
                    .render(palette)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.load(cx);
                        cx.notify();
                    })),
            )
    }

    fn members_card(&self, ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let rows = ready.members.iter().enumerate().map(|(at, member)| {
            let saved = &member.saved;
            let here = saved.id == self.here;
            let read = match member.tables {
                None => "Not opened on this Mac yet".to_owned(),
                Some(1) => "1 table".to_owned(),
                Some(n) => format!("{n} tables"),
            };
            div()
                .h(px(CARD_ROW + 12.))
                .px(px(S4))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(dot(palette.hue(saved.environment.hue), 8.))
                .child(
                    div()
                        .w(px(150.))
                        .flex()
                        .gap(px(S1))
                        .items_baseline()
                        .child(div().semibold().child(saved.environment.name.to_string()))
                        .when(saved.replica, |d| {
                            d.child(
                                div()
                                    .small()
                                    .text_color(rgb(palette.muted))
                                    .child("replica"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().child(saved.name.to_string()))
                        .child(
                            div()
                                .small()
                                .mono()
                                .truncate()
                                .text_color(rgb(palette.muted))
                                .child(format!("{}:{}/{}", saved.host, saved.port, saved.database)),
                        ),
                )
                .child(
                    div()
                        .w(px(180.))
                        .small()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(read),
                )
                .child(div().w(px(120.)).flex().justify_end().child(if here {
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child("This window")
                        .into_any_element()
                } else {
                    let id = saved.id;
                    Button::new(("open-environment", at), "Open")
                        .small()
                        .render(palette)
                        .on_click(cx.listener(move |view, _, _, cx| view.open(id, cx)))
                        .into_any_element()
                }))
        });
        card(palette)
            .child(head(
                "Environments",
                "In pipeline order, from Settings › Environments",
                palette,
            ))
            .children(rows)
    }

    /// Opens (or brings forward) member `id`'s window.
    fn open(&self, id: i64, cx: &Context<Self>) {
        let Read::Ready(ready) = &self.read else {
            return;
        };
        if let Some(member) = ready.members.iter().find(|m| m.saved.id == id) {
            // The window keeps its own copy of the settings.
            let saved = member.saved.clone();
            windows::open_saved(saved, None, cx);
        }
    }

    fn drift_card(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let names: Vec<&SavedConnection> = ready
            .compared
            .iter()
            .filter_map(|&i| ready.members.get(i).map(|m| &m.saved))
            .collect();
        let last = names
            .last()
            .map_or_else(String::new, |s| s.environment.name.to_string());
        let header = div()
            .h(px(CARD_ROW + 4.))
            .px(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .border_t_1()
            .border_color(rgb(palette.line))
            .small()
            .text_color(rgb(palette.muted))
            .child(div().flex_1().child("Table"))
            .children(names.iter().map(|s| {
                div()
                    .w(px(CELL))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(dot(palette.hue(s.environment.hue), 6.))
                    .child(div().truncate().child(s.environment.name.to_string()))
            }))
            .child(div().w(px(STANDING)));
        let rows = ready.drift.iter().enumerate().map(|(at, row)| {
            let (standing, color) = match row.standing {
                Standing::OnItsWay => ("On its way".to_owned(), palette.warning),
                Standing::OnlyOnLast => (format!("Only on {last}"), palette.accent),
            };
            let Name { schema, table, .. } = &row.table;
            let (schema, table) = (Box::clone(schema), Box::clone(table));
            div()
                .id(("drift", at))
                .min_h(px(CARD_ROW + 8.))
                .px(px(S4))
                .py(px(S1))
                .flex()
                .items_center()
                .gap(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette.hover)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mono()
                        .truncate()
                        .child(row.table.to_string()),
                )
                .children(row.cells.iter().map(|cell| cell_text(cell, palette)))
                .child(
                    div()
                        .w(px(STANDING))
                        .small()
                        .semibold()
                        .text_color(rgb(color))
                        .child(standing),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(DatabaseEvent::OpenTable {
                        schema: Box::clone(&schema),
                        name: Box::clone(&table),
                    });
                }))
        });
        let body = if ready.drift.is_empty() {
            div()
                .px(px(S4))
                .py(px(S4))
                .border_t_1()
                .border_color(rgb(palette.line))
                .text_color(rgb(palette.muted))
                .child(if ready.compared.len() < 2 {
                    "One environment so far: nothing to compare with."
                } else {
                    "Every environment read has the same tables and columns."
                })
                .into_any_element()
        } else {
            div().child(header).children(rows).into_any_element()
        };
        card(palette)
            .child(head(
                "Tables that differ",
                "From the catalog last read on each, on this Mac",
                palette,
            ))
            .child(body)
    }
}

/// A drift cell's width, and the standing column's.
const CELL: f32 = 150.;
const STANDING: f32 = 140.;

fn cell_text(cell: &Cell, palette: &Palette) -> Div {
    let (text, color) = match cell {
        Cell::Same => ("Same".to_owned(), palette.muted),
        Cell::Missing => ("Not there".to_owned(), palette.muted),
        Cell::Added => ("Added".to_owned(), palette.warning),
        Cell::Altered(change) => (altered(change), palette.warning),
        Cell::Unknown => ("Not read".to_owned(), palette.muted),
    };
    div()
        .w(px(CELL))
        .small()
        .truncate()
        .text_color(rgb(color))
        .child(text)
}

/// "currency added": a change's columns without its table's name.
fn altered(change: &sequelizer_context::Change) -> String {
    let text = change.to_string();
    match text.split_once(": ") {
        Some((_, columns)) => columns.to_owned(),
        None => text,
    }
}

fn head(title: &'static str, note: &'static str, palette: &Palette) -> Div {
    div()
        .h(px(CARD_ROW + 12.))
        .px(px(S4))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(S3))
        .child(div().body().semibold().child(title))
        .child(
            div()
                .caption()
                .truncate()
                .text_color(rgb(palette.muted))
                .child(note),
        )
}

impl Render for DatabaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.read, Read::Ready(_))
            && let Some(schema) = self.wanted_schema.take()
        {
            self.edit_schema(&schema, window, cx);
        }
        let palette = self.appearance.palette();
        let base = div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.tabs))
            .text_color(rgb(palette.work_text))
            .child(self.header(palette, cx));
        let Read::Ready(ready) = &self.read else {
            return base;
        };
        base.child(
            div()
                .id("database-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(S6))
                .pb(px(S6))
                .flex()
                .flex_col()
                .gap(px(S4))
                .map(|body| match self.page {
                    Page::Environments => body
                        .child(self.members_card(ready, palette, cx))
                        .child(Self::drift_card(ready, palette, cx)),
                    Page::Knowledge => body
                        .child(self.about_card(ready, palette, cx))
                        .child(self.schemas_card(ready, palette, cx))
                        .child(self.try_card(ready, palette, cx))
                        .child(Self::tables_card(ready, palette, cx)),
                })
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(
                            "Compared with the catalog last read on each environment, on this Mac. \
                             It is read each time an environment's window opens; open one to bring it up to date.",
                        ),
                ),
        )
    }
}
