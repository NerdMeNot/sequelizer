//! A database's own screen, across its environments: Environments lists
//! each saved connection that is one of them (and its replicas), and the
//! tables that differ between them: which lack one, and whose columns are
//! others. It says what is there, never why (the person asked, 2026-12-29:
//! a table missing from one isn't always on its way there).
//!
//! What is known about the database and its tables is Meaning's.
//!
//! Everything is read from Sequelizer's own file: the catalogs last read
//! on each environment. Nothing here connects to another environment's
//! server; opening one opens its window.

use gpui::{
    Context, Div, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render,
    SharedString, Styled, Task, Window, div, prelude::*, px, rgb,
};
use sequelizer_context::Change;
use sequelizer_context::Name;
use sequelizer_context::drift::{Cell, Drift, drift};
use sequelizer_engine::Dialect;
use sequelizer_store::{Error, SavedConnection, Scope, Store};

use super::flat::card;
use crate::local::Local;
use crate::motion::Refresh;
use crate::theme::size::{CARD_ROW, S1, S3, S4, S6};
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};
use crate::ui::{Button, dot};
use crate::windows::{self, Then};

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
    focus: FocusHandle,
    /// The database, and the saved connection this window is on.
    group: (i64, SharedString),
    here: i64,
    read: Read,
    /// Being read again, under what is shown.
    again: Option<Task<()>>,
}

impl EventEmitter<DatabaseEvent> for DatabaseView {}

impl Focusable for DatabaseView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        // A handle is a cheap reference to the focus id.
        self.focus.clone()
    }
}

/// Reads the database's members and compares their cached catalogs.
fn read(store: &Store, group: i64) -> Result<Ready, Error> {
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
    let tables: Vec<Option<usize>> = catalogs
        .iter()
        .map(|c| c.as_ref().map(sequelizer_context::Catalog::len))
        .collect();
    let members = members
        .into_iter()
        .zip(tables)
        .map(|(saved, tables)| Member { saved, tables })
        .collect();
    Ok(Ready {
        members,
        compared,
        drift,
    })
}

impl DatabaseView {
    /// Whether there is something to show: its details, or why not.
    pub(super) const fn is_read(&self) -> bool {
        !matches!(self.read, Read::Reading { .. })
    }

    pub(super) fn new(group: (i64, SharedString), here: i64, cx: &Context<Self>) -> Self {
        let mut view = Self {
            focus: cx.focus_handle(),
            group,
            here,
            read: Read::Failed("Not read yet.".into()),
            again: None,
        };
        view.load(cx);
        view
    }

    /// Reads it again: after a catalog is read, or on Refresh.
    pub(super) fn load(&mut self, cx: &Context<Self>) {
        let Some(local) = cx.try_global::<Local>() else {
            self.read = Read::Failed("Sequelizer's own file isn't open.".into());
            return;
        };
        let group = self.group.0;
        let asking = local.ask(move |store| read(store, group));
        let task = cx.spawn(async move |view, cx| {
            let read = asking.await;
            view.update(cx, |view, cx| {
                view.again = None;
                view.read = match read {
                    Some(Ok(ready)) => Read::Ready(Box::new(ready)),
                    Some(Err(error)) => Read::Failed(error.to_string().into()),
                    None => Read::Failed("Sequelizer's own file isn't open.".into()),
                };
                cx.notify();
            })
            .ok();
        });
        if matches!(self.read, Read::Ready(_)) {
            self.again = Some(task);
        } else {
            self.read = Read::Reading { _task: task };
        }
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
                            .child("Database · Environments"),
                    )
                    .child(div().heading().truncate().child(self.group.1.clone()))
                    .child(
                        div()
                            .body()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(subtitle),
                    ),
            )
            .child(
                Refresh::new("refresh-database", "Read it again")
                    .busy(self.again.is_some())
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
                        .child(
                            div()
                                .semibold()
                                .truncate()
                                .child(saved.environment.name.to_string()),
                        )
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
                    div().flex_1().min_w_0().flex().flex_col().child(
                        div()
                            .small()
                            .mono()
                            .truncate()
                            .text_color(rgb(palette.muted))
                            .child({
                                let place = windows::place_of(saved);
                                if saved.host.is_empty() {
                                    place
                                } else {
                                    format!("{place}/{}", saved.database)
                                }
                            }),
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
                        .on_click(cx.listener(move |_, event, _, cx| {
                            Self::open(id, windows::Place::pressed(event), cx);
                        }))
                        .into_any_element()
                }))
        });
        card(palette)
            .child(head(
                "Environments",
                "In the order set in Settings › Environments",
                palette,
            ))
            .children(rows)
    }

    /// Goes to member `id`, or brings its window forward.
    fn open(id: i64, place: windows::Place, cx: &mut Context<Self>) {
        cx.defer(move |cx| windows::open_saved(id, Then::AsLeft, place, cx));
    }

    fn drift_card(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let names: Vec<&SavedConnection> = ready
            .compared
            .iter()
            .filter_map(|&i| ready.members.get(i).map(|m| &m.saved))
            .collect();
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
            .child(div().w(px(DIFFERS)));
        let dialect = names
            .first()
            .map_or_else(Dialect::default, |s| s.engine.dialect());
        let rows = ready.drift.iter().enumerate().map(|(at, row)| {
            let differs = differs(row, &names);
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
                        .child(dialect.called(&row.table.schema, &row.table.table)),
                )
                .children(row.cells.iter().map(|cell| cell_text(cell, palette)))
                .child(div().w(px(DIFFERS)).small().truncate().child(differs))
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

/// The width of an environment's column, and of what differs.
const CELL: f32 = 150.;
const DIFFERS: f32 = 180.;

/// What differs about a table, in a few words: "Not on staging".
fn differs(row: &Drift, names: &[&SavedConnection]) -> String {
    let lacking: Vec<&str> = row
        .cells
        .iter()
        .zip(names)
        .filter(|(cell, _)| **cell == Cell::Missing)
        .map(|(_, saved)| &*saved.environment.name)
        .collect();
    lacks(&lacking)
}

fn lacks(environments: &[&str]) -> String {
    match environments {
        [] => "Columns differ".to_owned(),
        [one] => format!("Not on {one}"),
        [first, second] => format!("Not on {first} or {second}"),
        more => format!("Not on {} of them", more.len()),
    }
}

fn cell_text(cell: &Cell, palette: &Palette) -> Div {
    let (text, color) = match cell {
        Cell::There => ("There".to_owned(), palette.work_text),
        Cell::Missing => ("Not there".to_owned(), palette.muted),
        Cell::Altered(change) => (altered(change), palette.work_text),
        Cell::Unknown => ("Not read".to_owned(), palette.muted),
    };
    div()
        .w(px(CELL))
        .small()
        .truncate()
        .text_color(rgb(color))
        .child(text)
}

/// "Has currency, lacks note, total is int4": its columns against the last
/// environment's.
fn altered(change: &Change) -> String {
    let Change::Altered {
        added,
        dropped,
        retyped,
        ..
    } = change
    else {
        return String::new();
    };
    let named = |said: &str, columns: &[Box<str>]| {
        (!columns.is_empty()).then(|| format!("{said} {}", columns.join(", ")))
    };
    let parts: Vec<String> = named("has", added)
        .into_iter()
        .chain(named("lacks", dropped))
        .chain(retyped.iter().map(|(c, _, here)| format!("{c} is {here}")))
        .collect();
    let said = parts.join(", ");
    let mut letters = said.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = theme::palette(cx);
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
                .child(self.members_card(ready, palette, cx))
                .child(Self::drift_card(ready, palette, cx))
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

#[cfg(test)]
mod tests {
    use sequelizer_context::{Change, Name};

    use super::{altered, lacks};

    #[test]
    fn a_difference_says_what_is_there_and_never_what_is_coming() {
        assert_eq!(lacks(&["production"]), "Not on production");
        assert_eq!(lacks(&["dev", "staging"]), "Not on dev or staging");
        assert_eq!(lacks(&["dev", "qa", "staging"]), "Not on 3 of them");
        assert_eq!(lacks(&[]), "Columns differ");
        let change = |added: &[&str], dropped: &[&str]| Change::Altered {
            table: Name::new("public", "orders"),
            added: added.iter().map(|c| Box::from(*c)).collect(),
            dropped: dropped.iter().map(|c| Box::from(*c)).collect(),
            retyped: vec![("total".into(), "int8".into(), "int4".into())],
        };
        assert_eq!(
            altered(&change(&["currency"], &["note", "tag"])),
            "Has currency, lacks note, tag, total is int4"
        );
        assert_eq!(
            altered(&change(&[], &["note"])),
            "Lacks note, total is int4"
        );
    }
}
