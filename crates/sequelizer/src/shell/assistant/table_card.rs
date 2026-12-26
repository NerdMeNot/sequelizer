//! A table an answer points at, as a card: the few columns the answer is
//! about and what they mean, over the ways on. Drawn from what is known
//! already: nothing is read.

use gpui::{Div, ParentElement, Styled, WeakEntity, div, prelude::*, px, rgb};
use sequelizer_context::meaning::worth_showing;
use sequelizer_context::{Name, Table};

use super::ask::view::{beside, card, foot, head};
use super::{Assistant, AssistantEvent, Going, Turn};
use crate::assets::Icon;
use crate::theme::Palette;
use crate::theme::size::{FLAT_ROW, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{Button, Kind};
use crate::units;

/// The columns shown: enough to see what the table is for.
const COLUMNS: usize = 4;
/// The widths of a column's name and of its type.
const NAME: f32 = 150.;
const TYPE: f32 = 190.;

impl Assistant {
    /// The table `going` leads to, if it is one here.
    pub(super) fn table_of(&self, going: &Going) -> Option<&Table> {
        let Going::Table { schema, table, .. } = going else {
            return None;
        };
        self.catalog.get(&Name::new(schema, table))
    }

    /// The first table the answer of `turn` points at.
    pub(super) fn points_at(&self, turn: &Turn) -> Option<&Table> {
        sequelizer_context::parts(&turn.answer)
            .into_iter()
            .find_map(|part| match part {
                sequelizer_context::Part::Go(place) => self.table_of(&self.going(place)?),
                _ => None,
            })
    }
}

/// `table`, which an answer in `words` points at with the link `going`.
pub(super) fn table_card(
    this: &WeakEntity<Assistant>,
    assistant: &Assistant,
    id: usize,
    (table, going, words): (&Table, Going, &str),
    palette: &Palette,
) -> Div {
    let facts = assistant.grounds.as_ref().and_then(|grounds| {
        let known = grounds.facts.iter().find(|(name, _)| *name == table.name);
        known.map(|(_, facts)| facts)
    });
    let linked = match &going {
        Going::Table { column, .. } => column.as_deref(),
        _ => None,
    };
    let row_is = facts
        .and_then(|facts| facts.row.as_ref())
        .map(|row| row.as_str().to_owned())
        .or_else(|| table.comment.as_deref().map(str::to_owned));
    let line = |name: Div, kind: Div, means: Div| {
        div()
            .min_h(px(FLAT_ROW))
            .px(px(S4))
            .flex()
            .items_center()
            .gap(px(S3))
            .child(name.w(px(NAME)).flex_none().truncate())
            .child(kind.w(px(TYPE)).flex_none().truncate())
            .child(means.flex_1().min_w_0().truncate())
    };
    let rows = worth_showing(table, facts, linked, words, COLUMNS)
        .into_iter()
        .map(|shown| {
            line(
                div().mono().child(shown.column.to_owned()),
                div()
                    .mono()
                    .text_color(rgb(palette.muted))
                    .child(shown.type_name.to_owned()),
                div().children(shown.means),
            )
            .border_t_1()
            .border_color(rgb(palette.line))
        });
    let columns = units::count(
        u64::try_from(table.columns.len()).unwrap_or(u64::MAX),
        "column",
        "columns",
    );
    let size = match table.row_estimate {
        Some(rows) => format!("{columns} · about {}", units::count(rows, "row", "rows")),
        None => columns,
    };
    let name = assistant.name_of(table);
    let (open, ask) = (WeakEntity::clone(this), WeakEntity::clone(this));
    card(palette)
        .debug_selector(|| "table-card".to_owned())
        .child(
            head(Icon::Table, name.clone(), palette).children(row_is.map(|is| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(palette.muted))
                    .child(is)
            })),
        )
        .child(
            line(
                div().child("column"),
                div().child("type"),
                div().child("what it means"),
            )
            .bg(rgb(palette.stripe))
            .small()
            .text_color(rgb(palette.muted)),
        )
        .children(rows)
        .child(
            foot(palette)
                .child(
                    Button::new(("table-open", id), "Open in Explorer")
                        .icon(Icon::Table)
                        .render(palette)
                        .debug_selector(|| "table-open".to_owned())
                        .on_click(move |_, _, cx| {
                            // Each press sends its own copy of where to go.
                            let going = going.clone();
                            open.update(cx, |_, cx| cx.emit(AssistantEvent::Go(going)))
                                // The window closed meanwhile.
                                .ok();
                        }),
                )
                .child(
                    Button::new(("table-ask", id), "Ask about a column")
                        .kind(Kind::Quiet)
                        .icon(Icon::At)
                        .render(palette)
                        .debug_selector(|| "table-ask".to_owned())
                        .on_click(move |_, _, cx| {
                            let table = name.as_str().into();
                            ask.update(cx, |_, cx| cx.emit(AssistantEvent::AskTable(table)))
                                // The window closed meanwhile.
                                .ok();
                        }),
                )
                .gap(px(S2))
                .child(beside(size, palette.muted)),
        )
}
