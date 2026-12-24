//! An answer as its rows: the columns' names over the rows in view,
//! figures at the right of their column.

use std::rc::Rc;

use gpui::{
    AnyElement, Div, Hsla, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
    uniform_list,
};
use sequelizer_engine::chart::{Holds, Row, Rows};

use crate::theme::size::FLAT_ROW;
use crate::theme::ty::Type as _;
use crate::theme::{self, Palette};

/// The least a column takes, and the space inside a cell.
const COLUMN: f32 = 132.;
const CELL: f32 = 10.;

/// An answer's rows, shared with the list that draws them.
#[derive(Debug)]
pub struct Listed {
    pub columns: Vec<Box<str>>,
    pub rows: Vec<Row>,
    /// Which columns hold numbers.
    figures: Vec<bool>,
}

impl Listed {
    pub fn new(columns: Vec<Box<str>>, rows: Vec<Row>) -> Self {
        let read = Rows::new(&columns, &rows);
        let figures = (0..columns.len())
            .map(|at| read.holds(at) == Holds::Number)
            .collect();
        Self {
            columns,
            rows,
            figures,
        }
    }
}

fn line(palette: &Palette) -> Div {
    div()
        .w_full()
        .h(px(FLAT_ROW))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(rgb(palette.line))
}

fn cell(figure: bool) -> Div {
    div()
        .flex_1()
        .min_w(px(COLUMN))
        .px(px(CELL))
        .flex()
        .when(figure, Styled::justify_end)
}

/// The rows, filling what holds them.
pub fn table(id: &str, listed: &Rc<Listed>, palette: &Palette) -> AnyElement {
    let count = u16::try_from(listed.columns.len()).unwrap_or(u16::MAX);
    let least = COLUMN * f32::from(count);
    let head = line(palette)
        .flex_none()
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .text_color(rgb(palette.muted))
        .children(
            listed
                .columns
                .iter()
                .zip(&listed.figures)
                .map(|(name, figure)| {
                    cell(*figure).child(div().truncate().child(name.to_string()))
                }),
        );
    let rows = Rc::clone(listed);
    div()
        .id(SharedString::from(format!("{id}-across")))
        .size_full()
        .overflow_x_scroll()
        .child(
            div()
                .h_full()
                .min_w(px(least))
                .flex()
                .flex_col()
                .child(head)
                .child(
                    uniform_list(
                        SharedString::from(format!("{id}-rows")),
                        listed.rows.len(),
                        move |range, _, cx| {
                            let palette = theme::palette(cx);
                            rows.rows
                                .get(range)
                                .unwrap_or_default()
                                .iter()
                                .map(|row| drawn(row, &rows.figures, palette))
                                .collect::<Vec<_>>()
                        },
                    )
                    .flex_1(),
                ),
        )
        .into_any_element()
}

fn drawn(row: &Row, figures: &[bool], palette: &Palette) -> Div {
    let faint: Hsla = rgb(palette.muted).into();
    line(palette)
        .mono()
        .children(row.iter().zip(figures).map(|(value, figure)| {
            let text = div().truncate();
            cell(*figure).child(match value {
                Some(value) => text.child(value.to_string()),
                None => text.text_color(faint).child("NULL"),
            })
        }))
}
