//! Charts without a ruled scale: bars, a share, a funnel, a heatmap, a
//! figure and a goal.

use gpui::{Div, ParentElement, SharedString, Styled, div, prelude::*, px, relative, rgb, rgba};
use sequelizer_engine::chart::Series;
use sequelizer_engine::chart::axis::{Axis, moments};

use super::marks::faint;
use super::{ink, said};
use crate::theme::Palette;
use crate::theme::size::{RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::Type as _;
use crate::ui::{dot, tip};
use crate::units::{figure, fraction_of, px_of};

/// A bar's thickness, and the room for its figure.
const BAR: f32 = 16.;
const FIGURE: f32 = 88.;
/// A heatmap's row, and the room for its name.
const CELL: f32 = 28.;
const NAME: f32 = 96.;
/// The way there, under a figure.
const WAY: f32 = 48.;

type Along<'a> = (&'a [Box<str>], &'a [Series]);

/// Each mark's name and value in the first series.
fn values((marks, series): Along<'_>) -> impl Iterator<Item = (&str, f64)> {
    let first = series.first();
    marks.iter().enumerate().map(move |(at, name)| {
        let value = first.and_then(|s| s.values.get(at).copied().flatten());
        (&**name, value.unwrap_or(0.))
    })
}

/// A ranking: each against the largest.
pub(super) fn bars(along: Along<'_>, marked: &[usize], palette: &Palette) -> Div {
    let most = values(along).map(|(_, v)| v.abs()).fold(0., f64::max);
    div()
        .flex()
        .flex_col()
        .gap(px(S2 + 2.))
        .children(values(along).enumerate().map(|(at, (name, value))| {
            let color = if marked.contains(&at) {
                palette.accent
            } else {
                palette.bar
            };
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .small()
                .child(
                    div()
                        .w(relative(0.24))
                        .flex_none()
                        .truncate()
                        .child(name.to_owned()),
                )
                .child(
                    div().flex_1().h(px(BAR)).child(
                        div()
                            .h_full()
                            .w(relative(fraction_of(value.abs(), most).max(0.004)))
                            .rounded_r(px(RADIUS_SMALL))
                            .bg(rgb(color)),
                    ),
                )
                .child(
                    div()
                        .w(px(FIGURE))
                        .flex_none()
                        .text_right()
                        .tabular()
                        .child(figure(value)),
                )
        }))
}

/// A part of a whole as people say it: "34%".
fn percent(part: f64, whole: f64) -> String {
    if whole <= 0. {
        return "0%".to_owned();
    }
    let share = part / whole * 100.;
    if share > 0. && share < 1. {
        "<1%".to_owned()
    } else {
        format!("{share:.0}%")
    }
}

/// A whole split into its parts, one bar, with each part's share said.
pub(super) fn share(along: Along<'_>, palette: &Palette) -> Div {
    let whole: f64 = values(along).map(|(_, v)| v).sum();
    let color = |at, name: &str| ink(at, name, palette);
    div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .child(
            div()
                .h(px(28.))
                .flex()
                .gap(px(2.))
                .rounded(px(RADIUS_SMALL))
                .overflow_hidden()
                .children(
                    values(along)
                        .enumerate()
                        .filter(|(_, (_, value))| *value > 0.)
                        .map(|(at, (name, value))| {
                            div()
                                .h_full()
                                .w(relative(fraction_of(value, whole)))
                                .min_w(px(2.))
                                .bg(rgb(color(at, name)))
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(S2))
                .children(values(along).enumerate().map(|(at, (name, value))| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .small()
                        .child(dot(color(at, name), 8.))
                        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                        .child(
                            div()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .child(figure(value)),
                        )
                        .child(
                            div()
                                .w(px(48.))
                                .text_right()
                                .tabular()
                                .medium()
                                .child(percent(value, whole)),
                        )
                })),
        )
}

/// Steps in their order, each against the first, and how many went on
/// from the one before.
pub(super) fn funnel(along: Along<'_>, palette: &Palette) -> Div {
    let steps: Vec<(&str, f64)> = values(along).collect();
    let first = steps.first().map_or(0., |(_, v)| *v);
    let before = std::iter::once(None).chain(steps.iter().map(|(_, v)| Some(*v)));
    div()
        .flex()
        .flex_col()
        .gap(px(S3))
        .children(steps.iter().zip(before).map(|((name, value), before)| {
            let on = before.map_or_else(String::new, |before| {
                format!("{} went on", percent(*value, before))
            });
            div()
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(S2))
                        .small()
                        .child(div().medium().child((*name).to_owned()))
                        .child(div().tabular().child(figure(*value)))
                        .child(div().flex_1())
                        .child(div().text_color(rgb(palette.muted)).child(on)),
                )
                .child(
                    div()
                        .h(px(BAR))
                        .w(relative(fraction_of(*value, first).max(0.004)))
                        .rounded_r(px(RADIUS_SMALL))
                        .bg(rgb(palette.accent)),
                )
        }))
}

/// Two things crossed: the darker the cell, the larger its number.
pub(super) fn heatmap(
    id: &str,
    (across, down): (&[Box<str>], &[Box<str>]),
    cells: &[Vec<Option<f64>>],
    palette: &Palette,
) -> Div {
    let known = || cells.iter().flatten().flatten().copied();
    let most = known().fold(f64::MIN, f64::max);
    let least = known().fold(f64::MAX, f64::min).min(0.);
    let names = moments(across.iter().map(|a| &**a));
    let every = names.len().div_ceil(12).max(1);
    let row = |name: String| {
        div().flex().items_center().gap(px(2.)).child(
            div()
                .w(px(NAME))
                .flex_none()
                .pr(px(S2))
                .truncate()
                .caption()
                .text_color(rgb(palette.muted))
                .child(name),
        )
    };
    let body = down.iter().zip(cells).enumerate().map(|(y, (name, line))| {
        let names = &names;
        row(name.to_string()).children(line.iter().enumerate().map(move |(x, value)| {
            let strength = value.map_or(0., |v| fraction_of(v - least, most - least));
            // Never so pale that a small number looks like none.
            let alpha = strength.mul_add(220., 28.).round();
            let said = value.map(|value| {
                let across = names.get(x).map_or("", String::as_str);
                format!("{name}, {across}: {}", figure(value))
            });
            div()
                .id(SharedString::from(format!("{id}-{y}-{x}")))
                .flex_1()
                .h(px(CELL))
                .rounded(px(2.))
                .map(|d| match value {
                    Some(_) => d.bg(rgba(faint(palette.accent, whole(alpha)))),
                    None => d.bg(rgb(palette.stripe)),
                })
                .when_some(said, |d, said| {
                    d.tooltip(tip(SharedString::from(said), None))
                })
        }))
    });
    div().flex().flex_col().gap(px(2.)).children(body).child(
        row(String::new())
            .pt(px(S1))
            .children(names.iter().enumerate().map(|(at, name)| {
                div()
                    .flex_1()
                    .h(px(18.))
                    .relative()
                    .flex()
                    .justify_center()
                    .caption()
                    .text_color(rgb(palette.muted))
                    .when(at.is_multiple_of(every), |d| {
                        d.child(div().absolute().whitespace_nowrap().child(name.clone()))
                    })
            })),
    )
}

/// A colour's strength, 0 to 255.
fn whole(alpha: f32) -> u32 {
    u32::try_from(crate::units::index_of(alpha, 255)).unwrap_or(255)
}

/// One number, what it was before, and its way there.
pub(super) fn figure_view(
    (name, now): (&str, f64),
    before: Option<&(Box<str>, f64)>,
    way: &[f64],
    palette: &Palette,
) -> Div {
    let change = before.map(|(when, was)| {
        let label = moments([&**when]).pop().unwrap_or_default();
        if *was == 0. {
            format!("{} on {label}", figure(*was))
        } else {
            let by = (now - was) / was.abs() * 100.;
            let way = if by >= 0. { "Up" } else { "Down" };
            format!("{way} {:.0}% on {label}", by.abs())
        }
    });
    div()
        .flex()
        .flex_col()
        .gap(px(S1))
        .child(div().headline().tabular().child(figure(now)))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(match change {
                    Some(change) if name.is_empty() => change,
                    Some(change) => format!("{}. {change}", capital(&said(name))),
                    None => capital(&said(name)),
                }),
        )
        .children((way.len() > 2).then(|| {
            let wide = px_of(way.len()).mul_add(14., 0.).min(360.);
            way_there(way, palette)
                .pt(px(S3))
                .h(px(WAY + S3))
                .max_w(px(wide))
        }))
}

/// A figure on a tile: the way there is beside it, not under.
pub(super) fn figure_tile(
    (name, now): (&str, f64),
    called: &str,
    before: Option<&(Box<str>, f64)>,
    way: &[f64],
    palette: &Palette,
) -> Div {
    let same = said(name).eq_ignore_ascii_case(called.trim());
    let name = if same { "" } else { name };
    div()
        .size_full()
        .flex()
        .items_center()
        .gap(px(S3))
        .child(
            figure_view((name, now), before, &[], palette)
                .flex_1()
                .min_w_0(),
        )
        .children((way.len() > 2).then(|| {
            way_there(way, palette)
                .flex_none()
                .h(px(28.))
                .w(px(px_of(way.len()).mul_add(8., 0.).min(80.)))
        }))
}

/// The figures that led to the last one, as small bars.
fn way_there(way: &[f64], palette: &Palette) -> Div {
    let axis = Axis::of(way.iter().copied());
    let last = way.len().saturating_sub(1);
    div()
        .flex()
        .items_end()
        .gap(px(2.))
        .children(way.iter().enumerate().map(|(at, value)| {
            div()
                .flex_1()
                .h(relative(fraction_of(axis.place(*value), 1.).max(0.03)))
                .rounded_t(px(2.))
                .bg(rgb(if at == last {
                    palette.accent
                } else {
                    palette.bar
                }))
        }))
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// How far a number has come towards the one set for it.
pub(super) fn goal(name: &str, now: f64, goal: Option<&(f64, Box<str>)>, palette: &Palette) -> Div {
    let far = goal.filter(|(aim, _)| *aim > 0.);
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(S2))
                .child(div().headline().tabular().child(figure(now)))
                .child(
                    div()
                        .small()
                        .text_color(rgb(palette.muted))
                        .child(said(name)),
                ),
        )
        .child(
            div()
                .h(px(10.))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(palette.line))
                .child(
                    div()
                        .h_full()
                        .w(relative(far.map_or(0., |(aim, _)| fraction_of(now, *aim))))
                        .rounded_full()
                        .bg(rgb(palette.accent)),
                ),
        )
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(match far {
                    Some((aim, word)) if word.is_empty() => {
                        format!("{} of {}", percent(now, *aim), figure(*aim))
                    }
                    Some((aim, word)) => {
                        format!("{} of {}, {word}", percent(now, *aim), figure(*aim))
                    }
                    None => "Set the goal under All charts.".to_owned(),
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_said_without_a_false_nought() {
        assert_eq!(percent(1., 1000.), "<1%");
        assert_eq!(percent(0., 1000.), "0%");
        assert_eq!(percent(79., 100.), "79%");
        assert_eq!(percent(1., 0.), "0%");
    }
}
