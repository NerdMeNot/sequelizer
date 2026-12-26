//! Charts without a ruled scale: bars, a share, a funnel, a heatmap, a
//! figure and a goal.

use gpui::{
    Div, ParentElement, SharedString, Stateful, Styled, div, prelude::*, px, relative, rgb, rgba,
};
use sequelizer_engine::chart::axis::{Axis, moments};
use sequelizer_engine::chart::{OTHER, Series};

use super::echo::{Pointed, SameName, pointing};
use super::marks::{Stroke, faint, named, painted, share as height_of};
use super::{Press, Pressed, ink, pressable, said};
use crate::theme::Palette;
use crate::theme::size::{HAIR, RADIUS_SMALL, S1, S2, S3, S4};
use crate::theme::ty::{LH_SMALL, Type as _};
use crate::ui::{dot, tip};
use crate::units::{figure, figure_of, fraction_of, index_of, px_of};

/// A bar's thickness, and its line's height with the space after it.
const BAR: f32 = 14.;
pub(super) const BAR_ROW: f32 = LH_SMALL + S2;
/// A letter's width, near enough to give a column of them one width.
const LETTER: f32 = 7.;
/// A heatmap's row, and the most room for its name.
const CELL: f32 = 28.;
const NAME: f32 = 96.;
/// The way there, under a figure.
const WAY: f32 = 48.;
/// The dot where a figure is now.
const NOW: f32 = 6.;

type Along<'a> = (&'a [Box<str>], &'a [Series]);

/// Each mark's name and value in the first series.
fn values((marks, series): Along<'_>) -> impl Iterator<Item = (&str, f64)> {
    let first = series.first();
    marks.iter().enumerate().map(move |(at, name)| {
        let value = first.and_then(|s| s.values.get(at).copied().flatten());
        (&**name, value.unwrap_or(0.))
    })
}

/// How wide `text` is drawn, near enough to choose by with nothing shaped,
/// where most letters take `letter`: a capital, an M or a W above all, is
/// wider than the rest.
pub(super) fn wide(text: &str, letter: f32) -> f32 {
    text.chars()
        .map(|c| match c {
            'M' | 'W' | 'm' | 'w' | '%' | '@' => letter * 1.7,
            c if c.is_uppercase() => letter * 1.3,
            // Written in squares, as Chinese and Japanese are.
            c if c >= '\u{2e80}' => letter * 1.8,
            _ => letter,
        })
        .sum()
}

/// The width that holds each of `texts`.
fn holding<'a>(texts: impl Iterator<Item = &'a str>) -> f32 {
    texts.map(|text| wide(text, LETTER)).fold(LETTER, f32::max) + S1
}

/// A named row that answers a press as its mark, tinted under the pointer.
/// The same name is lit on the window's other charts.
fn row(
    id: &str,
    (at, name): (usize, &str),
    press: Option<&Press>,
    palette: &Palette,
) -> Stateful<Div> {
    let hover = palette.hover;
    let row = div().id(SharedString::from(format!("{id}-{at}")));
    let row = pressable(row, Pressed::Mark { at, part: Some(0) }, press);
    let name = SharedString::from(name.to_owned());
    // The rest together are other things on each.
    let one = *name != *OTHER;
    pointing(row, id, one.then(|| Pointed::Named(name.clone()))) // a cheap copy
        .relative()
        .when(press.is_some(), |d| {
            d.rounded(px(RADIUS_SMALL)).hover(move |s| s.bg(rgb(hover)))
        })
        .children(one.then(|| SameName {
            chart: SharedString::from(id.to_owned()),
            name,
        }))
}

/// A ranking's first `shown`: each against the largest.
pub(super) fn bars(
    id: &str,
    along: Along<'_>,
    marked: &[usize],
    shown: usize,
    press: Option<&Press>,
    palette: &Palette,
) -> Div {
    // Sized by them all, so showing the rest moves none.
    let most = values(along).map(|(_, v)| v.abs()).fold(0., f64::max);
    let names = holding(values(along).map(|(name, _)| name));
    let said: Vec<String> = values(along).map(|(_, v)| figure(v)).collect();
    let figures = holding(said.iter().map(String::as_str));
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .children(
            values(along)
                .enumerate()
                .take(shown)
                .map(|(at, (name, value))| {
                    let color = if marked.contains(&at) {
                        palette.accent
                    } else {
                        palette.bar
                    };
                    row(id, (at, name), press, palette)
                        .flex()
                        .items_center()
                        .gap(px(S3))
                        .small()
                        .child(
                            div()
                                .w(px(names))
                                .max_w(relative(0.36))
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
                                .w(px(figures))
                                .flex_none()
                                .text_right()
                                .tabular()
                                .child(figure(value)),
                        )
                }),
        )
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
pub(super) fn share(id: &str, along: Along<'_>, press: Option<&Press>, palette: &Palette) -> Div {
    let whole: f64 = values(along).map(|(_, v)| v).sum();
    let said: Vec<String> = values(along).map(|(_, v)| figure(v)).collect();
    let figures = holding(said.iter().map(String::as_str));
    let color = |at, name: &str| ink(at, name, palette);
    div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .child(
            div()
                .h(px(BAR))
                .flex()
                .gap(px(HAIR))
                .rounded_full()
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
                    row(id, (at, name), press, palette)
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .small()
                        .child(dot(color(at, name), 8.))
                        .child(div().flex_1().min_w_0().truncate().child(name.to_owned()))
                        .child(div().tabular().semibold().child(percent(value, whole)))
                        .child(
                            div()
                                .w(px(figures + S2))
                                .flex_none()
                                .text_right()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .child(figure(value)),
                        )
                })),
        )
}

/// Steps in their order, each against the first: how many are left.
pub(super) fn funnel(
    id: &str,
    along: Along<'_>,
    height: f32,
    press: Option<&Press>,
    palette: &Palette,
) -> Div {
    let steps: Vec<(&str, f64)> = values(along).collect();
    let bar = share_of(height, steps.len(), LH_SMALL + S1 + S2).clamp(BAR / 3., BAR);
    let first = steps.first().map_or(0., |(_, v)| *v);
    div()
        .flex()
        .flex_col()
        .gap(px(S2))
        .children(steps.iter().enumerate().map(|(at, (name, value))| {
            row(id, (at, name), press, palette)
                .flex()
                .flex_col()
                .gap(px(S1))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(S2))
                        .small()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child((*name).to_owned()),
                        )
                        .child(div().tabular().semibold().child(figure(*value)))
                        .child(
                            div()
                                .w(px(5. * LETTER))
                                .flex_none()
                                .whitespace_nowrap()
                                .text_right()
                                .tabular()
                                .text_color(rgb(palette.muted))
                                .child(percent(*value, first)),
                        ),
                )
                .child(
                    div().h(px(bar)).bg(rgb(palette.line)).child(
                        div()
                            .h_full()
                            .w(relative(fraction_of(*value, first).max(0.004)))
                            .rounded_r(px(RADIUS_SMALL))
                            .bg(rgb(palette.accent)),
                    ),
                )
        }))
}

/// What each of `count` lines may take of `height`, but for `besides`.
fn share_of(height: f32, count: usize, besides: f32) -> f32 {
    height / px_of(count.max(1)) - besides
}

/// Two things crossed: the darker the cell, the larger its number.
pub(super) fn heatmap(
    id: &str,
    (across, down): (&[Box<str>], &[Box<str>]),
    cells: &[Vec<Option<f64>>],
    height: f32,
    press: Option<&Press>,
    palette: &Palette,
) -> Div {
    let known = || cells.iter().flatten().flatten().copied();
    let most = known().fold(f64::MIN, f64::max);
    let least = known().fold(f64::MAX, f64::min).min(0.);
    let names = moments(across.iter().map(|a| &**a));
    let room = holding(down.iter().map(|name| &**name)).min(NAME) + S2;
    let tall = share_of(height, down.len(), 2.).clamp(CELL / 3., CELL);
    let line = |name: String| {
        div().flex().items_center().gap(px(HAIR)).child(
            div()
                .w(px(room))
                .flex_none()
                .pr(px(S2))
                .truncate()
                .caption()
                .text_color(rgb(palette.muted))
                .child(name),
        )
    };
    let body = down
        .iter()
        .zip(cells)
        .enumerate()
        .map(|(y, (name, cells))| {
            let names = &names;
            line(name.to_string()).children(cells.iter().enumerate().map(move |(x, value)| {
                let strength = value.map_or(0., |v| fraction_of(v - least, most - least));
                // Never so pale that a small number looks like none.
                let alpha = strength.mul_add(220., 28.).round();
                let said = value.map(|value| {
                    let across = names.get(x).map_or("", String::as_str);
                    format!("{name}, {across}: {}", figure(value))
                });
                let cell = div().id(SharedString::from(format!("{id}-{y}-{x}")));
                let mark = Pressed::Mark {
                    at: x,
                    part: Some(y),
                };
                pressable(cell, mark, press.filter(|_| value.is_some()))
                    .flex_1()
                    .h(px(tall))
                    .rounded(px(RADIUS_SMALL))
                    .map(|d| match value {
                        Some(_) => d.bg(rgba(faint(palette.accent, whole(alpha)))),
                        None => d.bg(rgb(palette.stripe)),
                    })
                    .when_some(said, |d, said| {
                        d.tooltip(tip(SharedString::from(said), None))
                    })
            }))
        });
    let under = names.iter().map(SharedString::from).collect();
    div().flex().flex_col().gap(px(HAIR)).children(body).child(
        line(String::new()).pt(px(S1)).child(
            div()
                .flex_1()
                .h(px(18.))
                .caption()
                .tabular()
                .text_color(rgb(palette.muted))
                .child(named(under)),
        ),
    )
}

/// A colour's strength, 0 to 255.
fn whole(alpha: f32) -> u32 {
    u32::try_from(index_of(alpha, 255)).unwrap_or(255)
}

/// One number, what it was before, and its way there.
pub(super) fn figure_view(
    (name, now, so_far): (&str, f64, bool),
    before: Option<&(Box<str>, f64)>,
    way: &[f64],
    palette: &Palette,
) -> Div {
    let change = before.map(|(when, was)| {
        let label = moments([&**when]).pop().unwrap_or_default();
        if so_far {
            // Half a month is no fall on a whole one.
            format!("{label} was {}", figure(*was))
        } else if *was == 0. {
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
        .child(div().figure().child(figure_of(name, now)))
        .child(
            div()
                .small()
                .text_color(rgb(palette.muted))
                .child(match change {
                    Some(change) if so_far => format!("{} so far. {change}", capital(&said(name)))
                        .trim_start()
                        .to_owned(),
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
    (name, now, so_far): (&str, f64, bool),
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
            figure_view((name, now, so_far), before, &[], palette)
                .flex_1()
                .min_w_0(),
        )
        .children(
            (way.len() > 2).then(|| way_there(way, palette).flex_none().h(px(28.)).w(px(80.))),
        )
}

/// The figures that led to the last one: a line, and a dot where it is now.
fn way_there(way: &[f64], palette: &Palette) -> Div {
    let axis = Axis::of(way.iter().copied());
    let last = px_of(way.len().saturating_sub(1).max(1));
    let run: Vec<(f32, f32)> = way
        .iter()
        .enumerate()
        .map(|(at, value)| (px_of(at) / last, height_of(axis.place(*value))))
        .collect();
    let now = run.last().map(|(_, up)| *up);
    let line = Stroke {
        runs: vec![run],
        color: palette.bar,
        under: None,
        dashed: false,
    };
    // The dot goes past the line's end, never past the figure's edge.
    div().px(px(NOW / 2.)).child(
        div()
            .relative()
            .size_full()
            .child(painted(vec![line]))
            .children(now.map(|up| {
                div()
                    .absolute()
                    .right(px(-NOW / 2.))
                    .bottom(relative(up))
                    .mb(px(-NOW / 2.))
                    .size(px(NOW))
                    .rounded_full()
                    .bg(rgb(palette.accent))
            })),
    )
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
                .child(div().figure().child(figure_of(name, now)))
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

    /// Airlines by their two letters: MQ and WN were cut to "…" in room
    /// measured for narrower ones.
    #[test]
    fn names_in_capitals_have_room() {
        // As Inter draws them at 12 px, a little over.
        for (name, drawn) in [("UA", 17.), ("MQ", 20.5), ("WN", 21.), ("WWW", 36.)] {
            assert!(holding([name].into_iter()) >= drawn, "{name}");
        }
        assert!(holding(["9E", "MQ"].into_iter()) >= holding(["MQ"].into_iter()));
    }

    #[test]
    fn a_share_is_said_without_a_false_nought() {
        assert_eq!(percent(1., 1000.), "<1%");
        assert_eq!(percent(0., 1000.), "0%");
        assert_eq!(percent(79., 100.), "79%");
        assert_eq!(percent(1., 0.), "0%");
    }
}
