//! An answer as its rows: the columns' names over the rows in view,
//! figures at the right of their column.

use std::rc::Rc;

use gpui::{
    AnyElement, Div, Hsla, ParentElement, SharedString, Styled, div, prelude::*, px, rgb,
    uniform_list,
};
use sequelizer_engine::chart::{Holds, Row, Rows};

use crate::theme::size::FLAT_ROW;
use crate::theme::ty::Type;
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

/// A cell, with a hairline after it unless it is its row's last.
fn cell(figure: bool, last: bool, palette: &Palette) -> Div {
    div()
        .flex_1()
        .h_full()
        .min_w(px(COLUMN))
        .px(px(CELL))
        .flex()
        .items_center()
        .when(!last, |d| d.border_r_1().border_color(rgb(palette.line)))
        .when(figure, Styled::justify_end)
}

/// The columns' names, over the rows.
fn head(listed: &Listed, palette: &Palette) -> Div {
    line(palette)
        .flex_none()
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .children(listed.columns.iter().zip(&listed.figures).enumerate().map(
            |(at, (name, figure))| {
                cell(*figure, at + 1 == listed.columns.len(), palette)
                    .child(div().truncate().child(name.to_string()))
            },
        ))
}

/// How wide the columns are at the least.
fn least(listed: &Listed) -> f32 {
    COLUMN * f32::from(u16::try_from(listed.columns.len()).unwrap_or(u16::MAX))
}

/// The first `most` rows, as tall as they are: for a card, where the rest
/// are a press away.
pub fn first_rows(id: &str, listed: &Listed, most: usize, palette: &Palette) -> AnyElement {
    let rows = listed.rows.iter().take(most);
    div()
        .id(SharedString::from(format!("{id}-across")))
        .overflow_x_scroll()
        .child(
            div()
                .min_w(px(least(listed)))
                .child(head(listed, palette))
                .children(rows.map(|row| drawn(row, &listed.figures, palette))),
        )
        .into_any_element()
}

/// The rows, filling what holds them.
pub fn table(id: &str, listed: &Rc<Listed>, palette: &Palette) -> AnyElement {
    let rows = Rc::clone(listed);
    div()
        .id(SharedString::from(format!("{id}-across")))
        .size_full()
        .overflow_x_scroll()
        .child(
            div()
                .h_full()
                .min_w(px(least(listed)))
                .flex()
                .flex_col()
                .child(head(listed, palette))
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
    let cells = row.iter().zip(figures).enumerate();
    line(palette).children(cells.map(|(at, (value, figure))| {
        let text = div().truncate().when(*figure, Type::mono);
        cell(*figure, at + 1 == row.len(), palette).child(match value {
            Some(value) => text.child(value.to_string()),
            None => text.text_color(faint).child("NULL"),
        })
    }))
}
