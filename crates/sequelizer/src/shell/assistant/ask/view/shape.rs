//! An answer's rows drawn in their shape: a figure large, a breakdown as
//! bars, a series as columns with its unusual points marked. The table is
//! a query tab away; a series keeps its first rows below the chart.

use gpui::{Div, ParentElement, Styled, div, prelude::*, px, relative, rgb};
use sequelizer_context::ask::shape::Shape;

use crate::theme::Palette;
use crate::theme::size::{RADIUS_SMALL, S1, S2, S3};
use crate::theme::ty::Type;
use crate::units::{figure, fraction_of};

/// How tall a series' chart is.
const CHART: f32 = 72.;

/// The shape's drawing, or `None` for rows that stay a table.
pub(super) fn shape_view(shape: &Shape, palette: &Palette) -> Option<Div> {
    match shape {
        Shape::Figures(shown) => Some(figures(shown, palette)),
        Shape::Bars {
            label,
            measure,
            items,
        } => Some(bars((label, measure), items, palette)),
        Shape::Series {
            time,
            measure,
            points,
            unusual,
        } => Some(series((time, measure), points, unusual, palette)),
        Shape::Rows => None,
    }
}

/// One to three figures, large.
fn figures(figures: &[(Box<str>, Box<str>)], palette: &Palette) -> Div {
    div()
        .p(px(S3))
        .flex()
        .gap(px(S3 * 2.))
        .children(figures.iter().map(|(name, value)| {
            let shown = value
                .trim()
                .parse::<f64>()
                .map_or_else(|_| value.to_string(), figure);
            div()
                .flex()
                .flex_col()
                .child(div().title().semibold().tabular().child(shown))
                .child(heading(&said(name), palette))
        }))
}

/// A breakdown as bars, each against the largest.
fn bars((label, measure): (&str, &str), items: &[(Box<str>, f64)], palette: &Palette) -> Div {
    let most = items.iter().map(|(_, v)| *v).fold(0., f64::max);
    div()
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(heading(
            &format!("{} by {}", said(measure), said(label)),
            palette,
        ))
        .children(items.iter().map(|(name, value)| {
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .small()
                .child(div().w(relative(0.3)).truncate().child(name.to_string()))
                .child(
                    div()
                        .flex_1()
                        .h(px(8.))
                        .rounded(px(RADIUS_SMALL))
                        .bg(rgb(palette.input))
                        .child(
                            div()
                                .h_full()
                                .w(relative(fraction_of(*value, most).max(0.01)))
                                .rounded(px(RADIUS_SMALL))
                                .bg(rgb(palette.accent)),
                        ),
                )
                .child(
                    div()
                        .min_w(px(96.))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .child(figure(*value)),
                )
        }))
}

/// A series as columns, oldest on the left, the unusual ones marked.
fn series(
    (time, measure): (&str, &str),
    points: &[(Box<str>, f64)],
    unusual: &[usize],
    palette: &Palette,
) -> Div {
    let most = points.iter().map(|(_, v)| *v).fold(0., f64::max);
    let label = |at: usize| {
        points
            .get(at)
            .map_or_else(String::new, |(t, _)| t.to_string())
    };
    let last = points.len().saturating_sub(1);
    let columns = div()
        .h(px(CHART))
        .flex()
        .items_end()
        .gap(px(if points.len() > 60 { 0. } else { 1. }))
        .children(points.iter().enumerate().map(|(at, (_, value))| {
            let odd = unusual.contains(&at);
            div()
                .flex_1()
                .h(relative(fraction_of(*value, most).max(0.02)))
                .rounded_t(px(1.))
                .bg(rgb(if odd { palette.warning } else { palette.accent }))
        }));
    let far: Vec<String> = unusual
        .iter()
        .filter_map(|&at| points.get(at).map(|(t, _)| t.to_string()))
        .take(3)
        .collect();
    div()
        .p(px(S3))
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(
            div()
                .flex()
                .justify_between()
                .child(heading(
                    &format!("{} by {}", said(measure), said(time)),
                    palette,
                ))
                .child(heading(&format!("most {}", figure(most)), palette).tabular()),
        )
        .child(columns)
        .child(
            div()
                .flex()
                .justify_between()
                .caption()
                .text_color(rgb(palette.muted))
                .child(label(0))
                .child(label(last)),
        )
        .when(!far.is_empty(), |d| {
            d.child(
                div()
                    .caption()
                    .text_color(rgb(palette.warning))
                    .child(format!("Far from the rest: {}", far.join(", "))),
            )
        })
}

fn heading(text: &str, palette: &Palette) -> Div {
    div()
        .caption()
        .text_color(rgb(palette.muted))
        .child(text.to_owned())
}

fn said(column: &str) -> String {
    column.replace('_', " ")
}
