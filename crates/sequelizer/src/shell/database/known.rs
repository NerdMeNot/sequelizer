//! Database › Knowledge: what is written about the database and each of
//! its tables (one text for every environment), and how each text stands
//! against every environment's columns, from the catalogs last read on
//! each. Read from Sequelizer's own file only.

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{Context, Div, ParentElement as _, Styled as _, div, prelude::*, px, rgb};
use sequelizer_context::knowledge::{self, since};
use sequelizer_context::{Catalog, Name};
use sequelizer_store::Written;

use super::{DatabaseEvent, DatabaseView, Ready, head};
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
    pub(super) tokens: usize,
    pub(super) at: Option<SystemTime>,
    pub(super) waiting: bool,
    /// A cell per compared environment.
    pub(super) stands: Vec<Stands>,
}

/// The page's facts, worked out on the store's thread.
#[derive(Default)]
pub(super) struct Knowledge {
    /// The database's own text, if any.
    pub(super) about: Option<Box<str>>,
    pub(super) tables: Vec<Known>,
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
    let (about, tables): (Vec<Written>, Vec<Written>) =
        written.into_iter().partition(|w| w.table.is_none());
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
            Some(Known {
                tokens: knowledge::tokens(&w.text),
                at: w.at,
                waiting: w.waiting,
                stands,
                table,
            })
        })
        .collect();
    Knowledge {
        about: about
            .into_iter()
            .next()
            .map(|w| w.text)
            .filter(|t| !t.trim().is_empty()),
        tables,
        of,
    }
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
    pub(super) fn about_card(ready: &Ready, palette: &Palette) -> Div {
        let body = match &ready.known.about {
            Some(text) => div()
                .px(px(S4))
                .py(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .child(crate::markdown::view(text, 0, palette)),
            None => div()
                .px(px(S4))
                .py(px(S3))
                .border_t_1()
                .border_color(rgb(palette.line))
                .text_color(rgb(palette.muted))
                .child("Nothing written about the database as a whole yet: what it is for, its words, what to leave out. The assistant reads it with every question."),
        };
        card(palette)
            .child(head("The database", "Goes with every question", palette))
            .child(body)
    }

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
            .child(div().w(px(130.)).child("Written"))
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
            "{} of {} tables have a text",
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
                .child("No table has a text yet. Open a table: its Knowledge tab is the first one.")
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
        let written = match row.at {
            Some(at) => format!(
                "{} · {} tokens",
                units::ago(now, seconds(at)),
                units::compact(u64::try_from(row.tokens).unwrap_or(u64::MAX))
            ),
            None => "Not kept yet".to_owned(),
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
                    .w(px(130.))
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
            ],
            &[None, Some(&empty), Some(&staging), Some(&production)],
        );
        assert_eq!(known.about.as_deref(), Some("One row per order."));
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
