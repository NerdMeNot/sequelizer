//! An answer's rows drawn in their shape: a figure large, a breakdown as
//! bars with the largest marked, a series as columns against a ruled scale
//! with its unusual points marked and named. The rest are the accent's
//! paler twin. Every value is a hover away; the rows and the query are the
//! card's other faces.

use gpui::{Div, ParentElement, SharedString, Styled, div, prelude::*, px, relative, rgb};
use sequelizer_context::ask::axis::{Axis, moments};
use sequelizer_context::ask::shape::Shape;

use crate::shell::assistant::ask::Ran;
use crate::theme::size::{RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type;
use crate::theme::{Appearance, Palette};
use crate::ui::tip;
use crate::units::{figure, fraction_of};

/// How tall a series' columns are drawn, and the room for its labels.
const PLOT: f32 = 128.;
const LABELS: f32 = 22.;
/// The room for the scale's figures, left of the columns.
const SCALE: f32 = 56.;
/// The widest a column is.
const COLUMN: f32 = 26.;
/// The most labels under a series.
const NAMED: usize = 9;

/// The shape's drawing, or `None` for rows that stay a table.
pub(super) fn shape_view(
    index: usize,
    ran: &Ran,
    palette: &Palette,
    appearance: Appearance,
) -> Option<Div> {
    match &ran.shape {
        Shape::Figures(shown) => Some(figures(shown, (ran, palette))),
        Shape::Bars { items, .. } => Some(bars(items, palette)),
        Shape::Series {
            points, unusual, ..
        } => Some(series(index, (points, unusual), palette, appearance)),
        Shape::Rows => None,
    }
}

/// One to three figures, large, each with its change since the period
/// before when that was read.
fn figures(figures: &[(Box<str>, Box<str>)], (ran, palette): (&Ran, &Palette)) -> Div {
    let changes = ran.changes();
    let before = ran.before.as_ref().map(|b| &*b.said);
    div()
        .px(px(S4))
        .pt(px(S1))
        .pb(px(S4))
        .flex()
        .gap(px(S4 * 2.))
        .children(figures.iter().enumerate().map(|(at, (name, value))| {
            let change = changes
                .get(at)
                .copied()
                .flatten()
                .zip(before)
                .map(|(change, before)| change_said(change, before));
            let shown = value
                .trim()
                .parse::<f64>()
                .map_or_else(|_| value.to_string(), figure);
            div()
                .flex()
                .flex_col()
                .child(div().headline().tabular().child(shown))
                .child(heading(&said(name), palette))
                .children(change.map(|c| heading(&c, palette).tabular()))
        }))
}

/// "up 8.2 % on 1 Oct – 31 Oct": said plainly, as up isn't always good.
fn change_said(change: f64, before: &str) -> String {
    let way = if change >= 0. { "up" } else { "down" };
    format!("{way} {:.1} % on {before}", change.abs())
}

/// A breakdown as bars, each against the largest, which is marked.
fn bars(items: &[(Box<str>, f64)], palette: &Palette) -> Div {
    let most = items.iter().map(|(_, v)| *v).fold(0., f64::max);
    div()
        .px(px(S4))
        .pt(px(S1))
        .pb(px(S3))
        .flex()
        .flex_col()
        .gap(px(S2))
        .children(items.iter().map(|(name, value)| {
            let marked = *value >= most;
            div()
                .flex()
                .items_center()
                .gap(px(S2))
                .small()
                .child(div().w(relative(0.26)).truncate().child(name.to_string()))
                .child(
                    div().flex_1().h(px(12.)).child(
                        div()
                            .h_full()
                            .w(relative(fraction_of(*value, most).max(0.004)))
                            .rounded_r(px(RADIUS_SMALL))
                            .bg(rgb(if marked { palette.accent } else { palette.bar })),
                    ),
                )
                .child(
                    div()
                        .min_w(px(72.))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .tabular()
                        .child(figure(*value)),
                )
        }))
}

/// A series as columns, oldest on the left, over a ruled scale. Where some
/// points stand far from the rest they are marked and named; where none
/// does, every column is the same.
fn series(
    index: usize,
    (points, unusual): (&[(Box<str>, f64)], &[usize]),
    palette: &Palette,
    appearance: Appearance,
) -> Div {
    let axis = Axis::of(points.iter().map(|(_, v)| *v));
    let labels = moments(points.iter().map(|(when, _)| &**when));
    let zero = share(axis.place(0.));
    let ruled = axis.ticks().map(|(value, place)| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(relative(share(place)))
            .h(px(1.))
            .bg(rgb(if value == 0. {
                palette.border
            } else {
                palette.line
            }))
            .child(
                div()
                    .absolute()
                    .right(relative(1.))
                    .mr(px(S2))
                    .top(px(-7.))
                    .whitespace_nowrap()
                    .caption()
                    .tabular()
                    .text_color(rgb(palette.muted))
                    .child(figure(value)),
            )
    });
    let columns = points
        .iter()
        .zip(&labels)
        .enumerate()
        .map(|(at, ((_, value), label))| {
            let marked = unusual.contains(&at);
            let ink = if marked || unusual.is_empty() {
                palette.accent
            } else {
                palette.bar
            };
            let end = share(axis.place(*value));
            let (low, high) = (zero.min(end), zero.max(end));
            let said = SharedString::from(format!("{label} · {}", figure(*value)));
            div()
                // The whole slot answers the pointer, not only its column.
                .id(("ask-column", index * 10_000 + at))
                .flex_1()
                .h_full()
                .relative()
                .flex()
                .justify_center()
                .tooltip(tip(said, None, appearance))
                .child(
                    div()
                        .absolute()
                        .bottom(relative(low))
                        .h(relative((high - low).max(0.004)))
                        .w(relative(if points.len() > 40 { 0.9 } else { 0.6 }))
                        .max_w(px(COLUMN))
                        .when(*value >= 0., |d| d.rounded_t(px(RADIUS_SMALL - 1.)))
                        .when(*value < 0., |d| d.rounded_b(px(RADIUS_SMALL - 1.)))
                        .bg(rgb(ink)),
                )
                .when(marked && points.len() <= 40, |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(relative(high))
                            .mb(px(2.))
                            .whitespace_nowrap()
                            .caption()
                            .semibold()
                            .tabular()
                            .child(figure(*value)),
                    )
                })
        });
    div()
        .pl(px(SCALE))
        .pr(px(S4))
        .pt(px(S3))
        .pb(px(S1))
        .child(
            div()
                .relative()
                .h(px(PLOT))
                .children(ruled)
                .child(div().size_full().flex().children(columns)),
        )
        .child(moments_row(labels, palette))
}

/// The moments under the columns: one of every few, so names never touch.
fn moments_row(labels: Vec<String>, palette: &Palette) -> Div {
    let every = labels.len().div_ceil(NAMED).max(1);
    let named = labels.into_iter().enumerate().map(|(at, label)| {
        div()
            .flex_1()
            .h_full()
            .relative()
            .flex()
            .justify_center()
            .when(at.is_multiple_of(every), |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(S1 + 2.))
                        .whitespace_nowrap()
                        .child(label),
                )
            })
    });
    div()
        .h(px(LABELS))
        .flex()
        .caption()
        .tabular()
        .text_color(rgb(palette.muted))
        .children(named)
}

/// A place on the scale, between 0 and 1, as a length.
fn share(place: f64) -> f32 {
    fraction_of(place, 1.)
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
