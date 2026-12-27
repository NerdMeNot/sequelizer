//! Charts on a ruled scale: columns, stacked columns, lines, areas and
//! pairs of numbers.

use std::rc::Rc;

use gpui::{
    App, Bounds, Div, ParentElement, PathBuilder, Pixels, Point, SharedString, Styled, TextAlign,
    Window, canvas, div, point, prelude::*, px, relative, rgb, rgba,
};
use sequelizer_engine::chart::axis::{Axis, fitting};
use sequelizer_engine::chart::{Chart, Series};

use super::echo::{Pointed, SameTime, pointing};
use super::events::{Marks, Room};
use super::{Drawn, Press, Pressed, ink, legend, pressable, said, value_at};
use crate::theme::Palette;
use crate::theme::size::{HAIR, RADIUS_SMALL, S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::tip;
use crate::units::{figure, figure_of, fraction_of, px_of, scaled};

/// The room under the marks for their names.
const LABELS: f32 = 26.;
/// The widest a column is.
const COLUMN: f32 = 28.;
/// The most words under a chart, each under its mark.
const NAMED: usize = 10;
/// The most marks whose own figures are written over them.
const WRITTEN: usize = 40;
/// How strongly a stretch of time that isn't over yet is drawn.
const GOING: f32 = 0.45;
const LINE: f32 = 2.;
const POINT: f32 = 8.;

/// A place on a scale, between 0 and 1, as a length.
pub(super) fn share(place: f64) -> f32 {
    fraction_of(place, 1.)
}

/// The room the scale's figures take, left of the marks.
pub(super) fn scale_width(axis: &Axis) -> f32 {
    let longest = axis
        .ticks()
        .map(|(value, _)| scaled(value).chars().count())
        .max()
        .unwrap_or(1);
    px_of(longest).mul_add(7., S3)
}

/// The scale's lines, each with its figure at the left.
pub(super) fn ruled(axis: Axis, palette: &Palette) -> impl Iterator<Item = Div> + use<> {
    let (base, line, ink) = (palette.strong, palette.line, palette.muted);
    let ticks: Vec<(f64, f64)> = axis.ticks().collect();
    ticks.into_iter().map(move |(value, place)| {
        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(relative(share(place)))
            .h(px(1.))
            .bg(rgb(if value == 0. { base } else { line }))
            .child(
                div()
                    .absolute()
                    .right(relative(1.))
                    .mr(px(S2))
                    .top(px(-8.))
                    .whitespace_nowrap()
                    .caption()
                    .tabular()
                    .text_color(rgb(ink))
                    .child(scaled(value)),
            )
    })
}

/// A point as shares of the plot, from its bottom left.
type Place = (f32, f32);

/// The runs of points with nothing missing between them.
fn runs(values: &[Option<f64>], axis: &Axis) -> Vec<Vec<Place>> {
    let across = px_of(values.len().max(1));
    values
        .iter()
        .enumerate()
        .fold(vec![Vec::new()], |mut runs, (at, value)| {
            match (value, runs.last_mut()) {
                (Some(value), Some(run)) => {
                    run.push(((px_of(at) + 0.5) / across, share(axis.place(*value))));
                }
                _ => runs.push(Vec::new()),
            }
            runs
        })
}

/// The runs less their last step, which is a run of its own: to a stretch
/// of time that isn't over yet.
fn parted(mut runs: Vec<Vec<Place>>) -> (Vec<Vec<Place>>, Option<Vec<Place>>) {
    let last = runs.last_mut().filter(|run| run.len() > 1);
    let going = last.and_then(|run| {
        let to = run.pop()?;
        Some(vec![*run.last()?, to])
    });
    (runs, going)
}

fn on(bounds: Bounds<Pixels>, (x, y): Place) -> Point<Pixels> {
    point(
        bounds.origin.x + bounds.size.width * x,
        bounds.origin.y + bounds.size.height * (1. - y),
    )
}

/// How a run of points is painted.
pub(super) struct Stroke {
    pub runs: Vec<Vec<Place>>,
    pub color: u32,
    /// The ground under it, filled in this.
    pub under: Option<(u32, f32)>,
    pub dashed: bool,
}

fn paint(strokes: &[Stroke], bounds: Bounds<Pixels>, window: &mut Window) {
    for stroke in strokes {
        for run in stroke.runs.iter().filter(|run| run.len() > 1) {
            let points: Vec<Point<Pixels>> = run.iter().map(|p| on(bounds, *p)).collect();
            let (Some(first), Some(last)) = (run.first(), run.last()) else {
                continue;
            };
            if let Some((color, base)) = stroke.under {
                let mut ground = PathBuilder::fill();
                ground.move_to(on(bounds, (first.0, base)));
                for at in &points {
                    ground.line_to(*at);
                }
                ground.line_to(on(bounds, (last.0, base)));
                ground.close();
                // A path too small to fill is only not painted.
                if let Ok(path) = ground.build() {
                    window.paint_path(path, rgba(color));
                }
            }
            let line = PathBuilder::stroke(px(LINE));
            let mut line = if stroke.dashed {
                line.dash_array(&[px(4.), px(4.)])
            } else {
                line
            };
            for (at, place) in points.iter().enumerate() {
                if at == 0 {
                    line.move_to(*place);
                } else {
                    line.line_to(*place);
                }
            }
            if let Ok(path) = line.build() {
                window.paint_path(path, rgb(stroke.color));
            }
        }
    }
}

/// The paths, over the whole plot.
pub(super) fn painted(strokes: Vec<Stroke>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| paint(&strokes, bounds, window),
    )
    .absolute()
    .size_full()
}

/// Names along the bottom, as many as the width they are drawn in holds,
/// each under the middle of its mark, in the text style around them.
pub(super) fn named(names: Vec<SharedString>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| write(&names, bounds, window, cx),
    )
    .size_full()
}

fn write(names: &[SharedString], bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let tall = window.line_height();
    let room = f32::from(bounds.size.width);
    let slot = room / px_of(names.len().max(1));
    // Near enough to choose by, with nothing shaped that isn't drawn.
    let wide = |name: &str| px_of(name.chars().count()) * f32::from(size) * 0.58;
    for (at, name) in fitting(names, room, wide) {
        let run = style.to_run(name.len());
        let line = window.text_system().shape_line(
            SharedString::from(name.to_owned()), // a part of the name
            size,
            &[run],
            None,
        );
        let drawn = f32::from(line.width());
        let left = (px_of(at) + 0.5).mul_add(slot, -drawn / 2.);
        let left = left.min(room - drawn).max(0.);
        // A name that can't be painted is only left out.
        line.paint(
            bounds.origin + point(px(left), px(0.)),
            tall,
            TextAlign::Left,
            None,
            window,
            cx,
        )
        .ok();
    }
}

/// A colour at a share of itself, over whatever is behind.
pub(super) const fn faint(color: u32, alpha: u32) -> u32 {
    (color << 8) | alpha
}

impl Drawn {
    /// Series over marks along the bottom.
    pub(super) fn along(
        &self,
        id: &str,
        series: &[Series],
        height: f32,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Div {
        let left = scale_width(&self.up);
        let drawn_as_line = matches!(self.chart, Chart::Line | Chart::Area);
        let behind = self.before.as_ref().map(|values| Stroke {
            runs: runs(values, &self.up),
            color: palette.quiet_ink,
            under: None,
            dashed: false,
        });
        let zero = share(self.up.place(0.));
        let lines = series
            .iter()
            .enumerate()
            .filter(|_| drawn_as_line)
            .flat_map(|(at, one)| {
                let color = ink(at, &one.name, palette);
                let whole = runs(&one.values, &self.up);
                let (whole, going) = if self.so_far {
                    parted(whole)
                } else {
                    (whole, None)
                };
                let line = Stroke {
                    runs: whole,
                    color,
                    under: (self.chart == Chart::Area).then(|| (faint(color, 0x2e), zero)),
                    dashed: false,
                };
                let going = going.map(|run| Stroke {
                    runs: vec![run],
                    color,
                    under: None,
                    dashed: true,
                });
                std::iter::once(line).chain(going)
            });
        let strokes: Vec<Stroke> = behind.into_iter().chain(lines).collect();
        let slots = (0..self.labels.len()).map(|at| {
            // One series is what is pressed wherever its mark is; of several,
            // the part under the pointer, or all of them beside it.
            let part = (series.len() == 1).then_some(0);
            let mark = Pressed::Mark { at, part };
            let slot = pressable(self.slot(id, at, series, palette), mark, press);
            let days = self.along.as_ref().and_then(|along| along.days(at));
            let slot = pointing(slot, id, days.map(|(from, last)| Pointed::Time(from, last)));
            match self.chart {
                Chart::Stacked => slot.children(self.stack(id, at, series, press, palette)),
                Chart::Line | Chart::Area => slot.children(self.dots(at, series, palette)),
                _ => slot.child(self.columns(id, at, series, press, palette)),
            }
        });
        div()
            .flex()
            .flex_col()
            .children(legend(series, palette))
            .child(
                div()
                    .pl(px(left))
                    // The top line's figure stands half over it.
                    .pt(px(S2))
                    .child(
                        div()
                            .h(px(height))
                            .flex()
                            .flex_col()
                            .child(Room(self.along.as_ref().map(Rc::clone)))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .children(ruled(self.up, palette))
                                    .when(!strokes.is_empty(), |d| d.child(painted(strokes)))
                                    .child(div().relative().size_full().flex().children(slots))
                                    .children(self.set_line(palette))
                                    .children(self.along.as_ref().map(|along| SameTime {
                                        chart: SharedString::from(id.to_owned()),
                                        along: Rc::clone(along),
                                        said: Rc::clone(&self.figures),
                                    }))
                                    .children(self.along.as_ref().map(|along| Marks {
                                        id: SharedString::from(id.to_owned()),
                                        along: Rc::clone(along),
                                    })),
                            ),
                    )
                    .child(self.names(palette)),
            )
    }

    /// Whether the mark at `at` is a stretch of time not over yet.
    const fn is_going(&self, at: usize) -> bool {
        self.so_far && at + 1 == self.labels.len()
    }

    /// The whole height over one mark answers the pointer.
    fn slot(
        &self,
        id: &str,
        at: usize,
        series: &[Series],
        palette: &Palette,
    ) -> gpui::Stateful<Div> {
        let label = self.labels.get(at).cloned().unwrap_or_default();
        let label = if self.is_going(at) {
            SharedString::from(format!("{label}, so far"))
        } else {
            label
        };
        let figures: Vec<String> = series
            .iter()
            .filter_map(|one| {
                let value = figure(value_at(one, at)?);
                Some(if series.len() == 1 {
                    value
                } else {
                    format!("{} {value}", said(&one.name))
                })
            })
            .collect();
        let before = self
            .before
            .as_ref()
            .and_then(|b| b.get(at).copied().flatten())
            .map(|value| format!("before: {}", figure(value)));
        let said: Vec<String> = figures.into_iter().chain(before).collect();
        let hover = faint(palette.muted, 0x14);
        div()
            .id(SharedString::from(format!("{id}-{at}")))
            .group("mark")
            .flex_1()
            .h_full()
            .relative()
            .flex()
            .justify_center()
            .hover(move |s| s.bg(rgba(hover)))
            .when(!said.is_empty(), |d| {
                d.tooltip(tip(
                    SharedString::from(format!("{label}: {}", said.join(", "))),
                    None,
                ))
            })
    }

    /// One mark's columns, side by side where there are several measures.
    fn columns(
        &self,
        id: &str,
        at: usize,
        series: &[Series],
        press: Option<&Press>,
        palette: &Palette,
    ) -> Div {
        let zero = share(self.up.place(0.));
        let many = series.len() > 1;
        let crowded = self.labels.len() > WRITTEN;
        let columns = series.iter().enumerate().map(|(nth, one)| {
            let value = value_at(one, at);
            let marked = self.marked.contains(&at);
            let color = if many {
                ink(nth, &one.name, palette)
            } else if marked || self.marked.is_empty() {
                palette.accent
            } else {
                palette.bar
            };
            let end = share(self.up.place(value.unwrap_or(0.)));
            let (low, high) = (zero.min(end), zero.max(end));
            let up = value.is_none_or(|v| v >= 0.);
            let mark = Pressed::Mark {
                at,
                part: Some(nth),
            };
            let one = div().id(SharedString::from(format!("{id}-{at}-{nth}")));
            pressable(one, mark, press)
                .flex_1()
                .max_w(px(COLUMN))
                .h_full()
                .relative()
                .when(value.is_some(), |d| {
                    d.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom(relative(low))
                            .h(relative((high - low).max(0.003)))
                            .when(up, |d| d.rounded_t(px(RADIUS_SMALL)))
                            .when(!up, |d| d.rounded_b(px(RADIUS_SMALL)))
                            .bg(rgb(color))
                            .when(self.is_going(at), |d| d.opacity(GOING)),
                    )
                })
                .when(marked && !crowded && !many, |d| {
                    d.child(
                        div()
                            .absolute()
                            .left(px(-S3))
                            .right(px(-S3))
                            .bottom(relative(high))
                            .mb(px(HAIR))
                            .flex()
                            .justify_center()
                            .whitespace_nowrap()
                            .caption()
                            .semibold()
                            .tabular()
                            .child(value.map_or_else(String::new, figure)),
                    )
                })
        });
        div()
            .h_full()
            .w(relative(if crowded { 0.86 } else { 0.62 }))
            .flex()
            .justify_center()
            .gap(px(if many { 2. } else { 0. }))
            .children(columns)
    }

    /// One mark's parts, the first at the bottom, a gap between them.
    fn stack(
        &self,
        id: &str,
        at: usize,
        series: &[Series],
        press: Option<&Press>,
        palette: &Palette,
    ) -> Option<Div> {
        let total: f64 = series.iter().filter_map(|s| value_at(s, at)).sum();
        let parts: Vec<(usize, f64, u32)> = series
            .iter()
            .enumerate()
            .filter_map(|(nth, one)| {
                let value = value_at(one, at).filter(|v| *v > 0.)?;
                Some((nth, value, ink(nth, &one.name, palette)))
            })
            .collect();
        let top = parts.len().checked_sub(1)?;
        Some(
            div()
                .absolute()
                .bottom_0()
                .h(relative(share(self.up.place(total))))
                .w(relative(0.62))
                .max_w(px(COLUMN))
                .when(self.is_going(at), |d| d.opacity(GOING))
                .flex()
                .flex_col_reverse()
                .gap(px(HAIR))
                .children(
                    parts
                        .into_iter()
                        .enumerate()
                        .map(|(up, (nth, value, color))| {
                            let mark = Pressed::Mark {
                                at,
                                part: Some(nth),
                            };
                            let one = div().id(SharedString::from(format!("{id}-{at}-{nth}")));
                            pressable(one, mark, press)
                                .w_full()
                                .h(relative(fraction_of(value, total)))
                                .flex_shrink(1.)
                                .min_h(px(1.))
                                .bg(rgb(color))
                                .when(up == top, |d| d.rounded_t(px(RADIUS_SMALL)))
                        }),
                ),
        )
    }

    /// Where the lines pass this mark, shown while it is pointed at; the
    /// marks that stand out always.
    fn dots(&self, at: usize, series: &[Series], palette: &Palette) -> Vec<Div> {
        let marked = self.marked.contains(&at) && self.labels.len() <= WRITTEN;
        series
            .iter()
            .enumerate()
            .filter_map(|(nth, one)| {
                let value = value_at(one, at)?;
                Some(
                    div()
                        .absolute()
                        .bottom(relative(share(self.up.place(value))))
                        .mb(px(-POINT / 2.))
                        .size(px(POINT))
                        .rounded_full()
                        .bg(rgb(ink(nth, &one.name, palette)))
                        .border_2()
                        .border_color(rgb(palette.work))
                        .when(!marked, |d| {
                            d.invisible().group_hover("mark", Styled::visible)
                        })
                        .when(marked, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .bottom(px(POINT))
                                    .left(px(-S2))
                                    .whitespace_nowrap()
                                    .caption()
                                    .semibold()
                                    .tabular()
                                    .child(figure(value)),
                            )
                        }),
                )
            })
            .collect()
    }

    /// The line the person set, with its word at the right.
    fn set_line(&self, palette: &Palette) -> Option<Div> {
        let (value, word) = self.line.as_ref()?;
        let place = share(self.up.place(*value));
        let stroke = Stroke {
            runs: vec![vec![(0., 0.5), (1., 0.5)]],
            color: palette.muted,
            under: None,
            dashed: true,
        };
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(relative(place))
                .h(px(LINE))
                .child(painted(vec![stroke]))
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .bottom(px(S1))
                        .whitespace_nowrap()
                        .caption()
                        .text_color(rgb(palette.muted))
                        .child(if word.is_empty() {
                            figure(*value)
                        } else {
                            format!("{word} {}", figure(*value))
                        }),
                ),
        )
    }

    /// The marks' names. A few words each have their own mark's width;
    /// days and numbers in order are named one of every few.
    fn names(&self, palette: &Palette) -> Div {
        let row = div()
            .h(px(LABELS))
            .pt(px(S2))
            .caption()
            .tabular()
            .text_color(rgb(palette.muted));
        let in_order = |name: &SharedString| name.starts_with(|c: char| c.is_ascii_digit());
        if self.labels.len() > NAMED || self.labels.iter().any(in_order) {
            // Shared strings, kept by what paints them.
            return row.child(named(self.labels.clone()));
        }
        row.flex().children(self.labels.iter().map(|label| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(S1 / 2.))
                .truncate()
                .text_center()
                .child(label.clone())
        }))
    }

    /// Two numbers a row, one across and one up.
    pub(super) fn scatter(
        &self,
        id: &str,
        (across, up): (&str, &str),
        points: &[(f64, f64, Option<Box<str>>)],
        height: f32,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Div {
        let Some(axis) = self.across else {
            return div();
        };
        let color = palette.accent;
        let dots = points.iter().enumerate().map(|(at, (x, y, name))| {
            let told = format!(
                "{}{} {}, {} {}",
                name.as_ref().map_or_else(String::new, |n| format!("{n}: ")),
                said(across),
                figure_of(across, *x),
                said(up),
                figure_of(up, *y)
            );
            let dot = div().id(SharedString::from(format!("{id}-{at}")));
            // A point with no name is no row that can be found again.
            let press = press.filter(|_| name.is_some());
            pressable(dot, Pressed::Mark { at, part: None }, press)
                .absolute()
                .left(relative(share(axis.place(*x))))
                .bottom(relative(share(self.up.place(*y))))
                .ml(px(-POINT / 2.))
                .mb(px(-POINT / 2.))
                .size(px(POINT))
                .rounded_full()
                .bg(rgba(faint(color, 0x99)))
                .hover(move |s| s.bg(rgb(color)))
                .tooltip(tip(SharedString::from(told), None))
        });
        let ticks = axis.ticks().map(|(value, place)| {
            div()
                .absolute()
                .top(px(S2))
                .left(relative(share(place)))
                .child(
                    // Centred under its place, whatever its width.
                    div()
                        .w(px(80.))
                        .ml(px(-40.))
                        .flex()
                        .justify_center()
                        .child(scaled(value)),
                )
        });
        let named = |text: &str| {
            div()
                .caption()
                .text_color(rgb(palette.muted))
                .child(said(text))
        };
        div().flex().flex_col().child(named(up).pb(px(S1))).child(
            div()
                .pl(px(scale_width(&self.up)))
                .pr(px(S3))
                .pt(px(S2))
                .child(
                    div()
                        .relative()
                        .h(px(height))
                        .children(ruled(self.up, palette))
                        .children(dots),
                )
                .child(
                    div()
                        .relative()
                        .h(px(LABELS))
                        .caption()
                        .tabular()
                        .text_color(rgb(palette.muted))
                        .children(ticks),
                )
                .child(div().flex().justify_end().child(named(across))),
        )
    }
}
