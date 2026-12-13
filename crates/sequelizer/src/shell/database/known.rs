//! Database › Knowledge: what is known about the database and each of its
//! tables (one set of facts for every environment), how many of each
//! table's columns are described, and how the facts stand against every
//! environment's columns, from the catalogs last read on each. Read from
//! Sequelizer's own file only.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Div, ParentElement as _, Styled as _, div, prelude::*, px, rgb};
use sequelizer_context::facts::{self, DatabaseFacts};
use sequelizer_context::knowledge::since;
use sequelizer_context::{Catalog, Name};
use sequelizer_store::Written;

use super::{DatabaseEvent, DatabaseView, Ready};
use crate::shell::table::card;
use crate::theme::Palette;
use crate::theme::size::{CARD_ROW, S1, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::dot;
use crate::units;

/// How a table's text stands against one environment's columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stands {
    /// The columns it was written against.
    Matches,
    /// Other columns: what changed since it was written.
    Differs(String),
    /// The environment has no such table.
    Missing,
    /// Nothing read there yet, or the text keeps no columns.
    Unknown,
}

/// One table with a text.
pub(super) struct Known {
    pub(super) table: Name,
    pub(super) at: Option<SystemTime>,
    pub(super) waiting: bool,
    /// Columns described, of the table's columns, when the text is facts
    /// and a catalog has the table.
    pub(super) described: Option<(usize, usize)>,
    /// Its facts as words, for Try a question; empty for prose.
    pub(super) words: String,
    pub(super) facts: Option<facts::Facts>,
    /// A cell per compared environment.
    pub(super) stands: Vec<Stands>,
}

/// One schema: its tables in the largest catalog read, and what is known
/// about it.
pub(super) struct Schema {
    pub(super) name: Box<str>,
    pub(super) tables: usize,
    /// Its facts; `None` when nothing is kept, or the text doesn't read.
    pub(super) facts: Option<facts::SchemaFacts>,
}

/// The page's facts, worked out on the store's thread.
#[derive(Default)]
pub(super) struct Knowledge {
    /// The database's own text, if any.
    pub(super) about: Option<Box<str>>,
    /// The same, read as facts, when it is facts.
    pub(super) about_facts: Option<DatabaseFacts>,
    pub(super) tables: Vec<Known>,
    /// Every schema a catalog has or a text is kept for, by name.
    pub(super) schemas: Vec<Schema>,
    /// Tables in the largest catalog read: how many could have a text.
    pub(super) of: usize,
}

/// Each written text against each compared environment's catalog.
pub(super) fn knowledge(written: Vec<Written>, catalogs: &[Option<&Catalog>]) -> Knowledge {
    let of = catalogs
        .iter()
        .flatten()
        .map(|c| c.len())
        .max()
        .unwrap_or(0);
    let (about, written): (Vec<Written>, Vec<Written>) =
        written.into_iter().partition(|w| w.table.is_none());
    // A schema's text is kept under its name with no table.
    let (schema_texts, tables): (Vec<Written>, Vec<Written>) = written
        .into_iter()
        .partition(|w| w.table.as_ref().is_some_and(|t| t.table.is_empty()));
    let schemas = schemas(&schema_texts, catalogs);
    let tables = tables
        .into_iter()
        .filter_map(|w| {
            let table = w.table?;
            let stands = catalogs
                .iter()
                .map(|catalog| match (catalog, w.shape.as_deref()) {
                    (None, _) | (Some(_), None) => Stands::Unknown,
                    (Some(catalog), Some(shape)) => match catalog.get(&table) {
                        None => Stands::Missing,
                        Some(now) => since(shape, now).map_or(Stands::Matches, |change| {
                            Stands::Differs(columns_of(&change.to_string()).to_owned())
                        }),
                    },
                })
                .collect();
            let read = facts::is_facts(&w.text)
                .then(|| facts::read_table(&w.text).ok())
                .flatten();
            let now = catalogs.iter().flatten().find_map(|c| c.get(&table));
            let described = read.as_ref().zip(now).map(|(f, now)| {
                let total = now.columns.len();
                (total - f.undescribed(now).len(), total)
            });
            Some(Known {
                described,
                words: read.as_ref().map_or_else(String::new, facts::Facts::words),
                facts: read,
                at: w.at,
                waiting: w.waiting,
                stands,
                table,
            })
        })
        .collect();
    let about = about
        .into_iter()
        .next()
        .map(|w| w.text)
        .filter(|t| !t.trim().is_empty());
    Knowledge {
        about_facts: about
            .as_deref()
            .filter(|t| facts::is_facts(t))
            .and_then(|t| facts::read_database(t).ok()),
        about,
        tables,
        schemas,
        of,
    }
}

/// Every schema in the largest catalog read, and any other a text is kept
/// for, by name, with what is known about each.
fn schemas(texts: &[Written], catalogs: &[Option<&Catalog>]) -> Vec<Schema> {
    let largest = catalogs.iter().flatten().max_by_key(|c| c.len());
    let mut names: Vec<&str> =
        largest.map_or_default(|c| c.tables().iter().map(|t| &*t.name.schema).collect());
    names.extend(
        texts
            .iter()
            .filter_map(|w| w.table.as_ref())
            .map(|t| &*t.schema),
    );
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| Schema {
            name: name.into(),
            tables: largest.map_or(0, |c| {
                c.tables()
                    .iter()
                    .filter(|t| *t.name.schema == *name)
                    .count()
            }),
            facts: texts
                .iter()
                .find(|w| w.table.as_ref().is_some_and(|t| *t.schema == *name))
                .filter(|w| facts::is_facts(&w.text))
                .and_then(|w| facts::read_schema(&w.text).ok()),
        })
        .collect()
}

/// "currency added" of "public.orders: currency added".
fn columns_of(change: &str) -> &str {
    change
        .split_once(": ")
        .map_or(change, |(_, columns)| columns)
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A cell's width.
const CELL: f32 = 150.;

impl DatabaseView {
    pub(super) fn tables_card(ready: &Ready, palette: &Palette, cx: &Context<Self>) -> Div {
        let known = &ready.known;
        let now = seconds(SystemTime::now());
        let environments: Vec<_> = ready
            .compared
            .iter()
            .filter_map(|&i| ready.members.get(i).map(|m| &m.saved.environment))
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
            .child(div().w(px(170.)).child("Described"))
            .children(environments.iter().map(|e| {
                div()
                    .w(px(CELL))
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(dot(palette.hue(e.hue), 6.))
                    .child(div().truncate().child(e.name.to_string()))
            }));
        let rows = known
            .tables
            .iter()
            .enumerate()
            .map(|(at, row)| Self::known_row(at, row, now, palette, cx));
        let note = format!(
            "{} of {} tables described",
            known.tables.len(),
            known.of.max(known.tables.len())
        );
        let body = if known.tables.is_empty() {
            div()
                .px(px(S4))
                .py(px(S4))
                .border_t_1()
                .border_color(rgb(palette.line))
                .text_color(rgb(palette.muted))
                .child(
                    "No table is described yet. Open a table: its Knowledge tab is the first one.",
                )
                .into_any_element()
        } else {
            div().child(header).children(rows).into_any_element()
        };
        card(palette)
            .child(
                div()
                    .h(px(CARD_ROW + 12.))
                    .px(px(S4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().body().semibold().child("Tables"))
                    .child(
                        div()
                            .caption()
                            .tabular()
                            .text_color(rgb(palette.muted))
                            .child(note),
                    ),
            )
            .child(body)
    }

    fn known_row(
        at: usize,
        row: &Known,
        now: u64,
        palette: &Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (schema, table) = (Box::clone(&row.table.schema), Box::clone(&row.table.table));
        let written = match (row.at, row.described) {
            (Some(at), Some((described, total))) => format!(
                "{described} of {total} columns · {}",
                units::ago(now, seconds(at)),
            ),
            (Some(at), None) => format!("Prose · {}", units::ago(now, seconds(at))),
            (None, _) => "Not kept yet".to_owned(),
        };
        div()
            .id(("known", at))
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
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .child(div().mono().truncate().child(row.table.to_string()))
                    .when(row.waiting, |d| {
                        d.child(
                            div()
                                .small()
                                .text_color(rgb(palette.accent))
                                .child("· a proposal waits"),
                        )
                    }),
            )
            .child(
                div()
                    .w(px(170.))
                    .small()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(written),
            )
            .children(row.stands.iter().map(|stands| {
                let (text, color) = match stands {
                    Stands::Matches => ("Matches".to_owned(), palette.muted),
                    Stands::Differs(change) => (change.clone(), palette.warning),
                    Stands::Missing => ("No such table".to_owned(), palette.muted),
                    Stands::Unknown => ("Not read".to_owned(), palette.muted),
                };
                div()
                    .w(px(CELL))
                    .small()
                    .truncate()
                    .text_color(rgb(color))
                    .child(text)
            }))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(DatabaseEvent::OpenTable {
                    schema: Box::clone(&schema),
                    name: Box::clone(&table),
                });
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::{Column, Table};

    fn written(table: Option<Name>, shape: Option<&str>) -> Written {
        Written {
            table,
            text: "One row per order.".into(),
            shape: shape.map(Into::into),
            at: None,
            waiting: false,
        }
    }

    #[test]
    fn each_text_is_set_against_each_environments_columns() {
        let orders = Name::new("public", "orders");
        let staging = Catalog::new(vec![Table::new(
            orders.clone(),
            vec![Column::new("id", "bigint"), Column::new("currency", "text")],
        )]);
        let production = Catalog::new(vec![Table::new(
            orders.clone(),
            vec![Column::new("id", "bigint")],
        )]);
        let empty = Catalog::new(Vec::new());
        let known = knowledge(
            vec![
                written(None, None),
                written(Some(orders), Some("id\tbigint\n")),
                Written {
                    text: "# sequelizer facts 1\nholds: Checkouts\n".into(),
                    ..written(Some(Name::new("sales", "")), None)
                },
            ],
            &[None, Some(&empty), Some(&staging), Some(&production)],
        );
        assert_eq!(known.about.as_deref(), Some("One row per order."));
        assert_eq!(known.tables.len(), 1, "a schema's text is no table");
        let names: Vec<&str> = known.schemas.iter().map(|s| &*s.name).collect();
        assert_eq!(names, ["public", "sales"]);
        assert_eq!(known.schemas[0].tables, 1);
        assert_eq!(
            known.schemas[1]
                .facts
                .as_ref()
                .and_then(|f| f.holds.as_ref())
                .map(facts::Line::as_str),
            Some("Checkouts")
        );
        assert_eq!(known.about_facts, None, "prose isn't facts");
        assert_eq!(known.of, 1);
        let stands = &known.tables[0].stands;
        assert_eq!(
            stands,
            &[
                Stands::Unknown,
                Stands::Missing,
                Stands::Differs("currency added".to_owned()),
                Stands::Matches,
            ]
        );
    }
}
