//! An answer drawn: the thirteen charts, each worked out once as its rows
//! arrive ([`Drawn`]) and then only painted. Bars and columns are plain
//! boxes, lines and areas one path each; every mark answers the pointer
//! with its figures, and nothing moves by itself.

mod echo;
pub mod events;
mod marks;
mod parts;
mod pivot;
mod table;
mod times;

use pivot::Turned;
pub use pivot::turning;
pub use table::{Listed, Ways, first_rows, table};
pub use times::over_time;

use std::rc::Rc;

use gpui::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement, Pixels, Point,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled, Window, div, px, rgb,
};
use sequelizer_context::ask::period::{Day, Stretches, still_going};
use sequelizer_engine::chart::axis::{Axis, moments};
use sequelizer_engine::chart::{Chart, Held, Look, OTHER, Plot, Rows, Series};

use crate::theme::Palette;
use crate::theme::size::{S1, S2, S3};
use crate::theme::ty::Type as _;
use crate::ui::dot;
use crate::units::{figure, grouped, index_of, today};

/// What was pressed on an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    /// A mark, and which of its series where it has several.
    Mark { at: usize, part: Option<usize> },
    /// A cell of the rows, both from 0.
    Cell { row: usize, column: usize },
    /// A column's name.
    Head(usize),
}

/// What a press on an answer does, told where it was.
pub type Press = Rc<dyn Fn(Pressed, Point<Pixels>, &mut Window, &mut App)>;

/// Has `of` answer a press as `pressed`, where anything does.
pub fn pressable(of: Stateful<Div>, pressed: Pressed, press: Option<&Press>) -> Stateful<Div> {
    let Some(press) = press.map(Rc::clone) else {
        return of;
    };
    let named = of.debug_selector(move || match pressed {
        Pressed::Mark { at, part } => format!("mark-{at}-{}", part.unwrap_or_default()),
        Pressed::Cell { row, column } => format!("cell-{row}-{column}"),
        Pressed::Head(column) => format!("head-{column}"),
    });
    named.cursor_pointer().on_click(move |event, window, cx| {
        cx.stop_propagation();
        press(pressed, event.position(), window, cx);
    })
}

/// A chart ready to paint.
#[derive(Debug, Clone)]
pub struct Drawn {
    chart: Chart,
    plot: Plot,
    /// The scale of what is measured, and for pairs the one across.
    up: Axis,
    across: Option<Axis>,
    /// Under each mark.
    labels: Vec<SharedString>,
    /// The marks that stand out.
    marked: Vec<usize>,
    line: Option<(f64, Box<str>)>,
    /// The period before, drawn behind.
    before: Option<Vec<Option<f64>>>,
    /// The stretches of time its marks are, where they are.
    along: Option<Rc<Stretches>>,
    /// Each mark's figure over them, where there is one of each.
    figures: Rc<[SharedString]>,
    /// The mark over time farthest from the rest, and whether above it.
    outlier: Option<(usize, bool)>,
    /// The last stretch of time isn't over yet.
    so_far: bool,
    /// What a ranking's marks add up to, each a part of it.
    whole: Option<f64>,
    /// The rows turned, for a pivot table.
    turned: Option<Rc<Turned>>,
    /// The answer in a figure: "519 refunds".
    pub headline: Option<SharedString>,
}

impl Drawn {
    /// `rows` as `look` has them drawn, with the period `before` behind.
    pub fn of(listed: &Listed, look: &Look, before: Option<Vec<Option<f64>>>) -> Self {
        Self::on(listed, look, before, today())
    }

    fn on(listed: &Listed, look: &Look, before: Option<Vec<Option<f64>>>, today: Day) -> Self {
        let read = Rows::new(&listed.columns, &listed.rows);
        let plot = read.plot(look.chart);
        // Rows the chart picked no longer suits are listed, not refused.
        let chart = if plot == Plot::Table {
            Chart::Table
        } else {
            read.drawn_as(look.chart)
        };
        let turned = matches!(plot, Plot::Turned)
            .then(|| Turned::of(listed, &look.turn))
            .flatten();
        let one = match &plot {
            Plot::Along { series, .. } => match series.as_slice() {
                [one] => Some(one),
                _ => None,
            },
            _ => None,
        };
        let marked = one.map_or_else(Vec::new, |one| match chart {
            // What leads a ranking is what is looked for.
            Chart::Bars if look.stands_above.is_none() => largest(&one.values),
            _ => look.standing_out(&one.values),
        });
        let measure = read.measure();
        let adds = |name: &str| listed.adds_up(measure.as_deref().unwrap_or(name));
        let so_far = match &plot {
            // A fall that is only a stretch not over yet isn't one.
            Plot::Along { series, .. } => series.iter().all(|one| adds(&one.name)),
            Plot::Figure { name, .. } => adds(name),
            Plot::Crossed { .. } | Plot::Pairs { .. } | Plot::Table | Plot::Turned => false,
        } && still_going(read.times(), today);
        let stretches = matches!(plot, Plot::Along { .. })
            .then(|| Stretches::of(read.times()))
            .flatten();
        let labels = match &plot {
            Plot::Along { marks, .. } => moments(marks.iter().map(|m| &**m)),
            _ => Vec::new(),
        };
        // The line and the period before are drawn on the same scale.
        let line = look.line.clone(); // drawn after the look may have changed
        let held = line.iter().map(|(at, _)| *at);
        let behind = before.iter().flatten().flatten().copied();
        let up = Axis::of(heights(&plot, chart).into_iter().chain(held).chain(behind));
        let across = match &plot {
            Plot::Pairs { points, .. } => Some(Axis::of(points.iter().map(|(x, ..)| *x))),
            _ => None,
        };
        let figures = one
            .iter()
            .filter(|_| along_time(chart))
            .flat_map(|one| &one.values)
            .map(|value| value.map_or_else(SharedString::default, |v| figure(v).into()))
            .collect();
        let outlier = one
            .filter(|_| along_time(chart))
            .and_then(|one| look.farthest(&one.values));
        Self {
            figures,
            outlier,
            headline: headline(&plot, chart, measure.as_deref(), &adds)
                .filter(|_| !listed.cut)
                .or_else(|| turned.as_ref()?.headline().map(SharedString::from)),
            whole: whole(&plot, chart, &adds).filter(|_| !listed.cut),
            labels: labels.into_iter().map(SharedString::from).collect(),
            chart,
            plot,
            turned: turned.map(Rc::new),
            along: stretches.filter(|_| along_time(chart)).map(Rc::new),
            up,
            across,
            marked,
            line,
            before,
            so_far,
        }
    }

    pub const fn chart(&self) -> Chart {
        self.chart
    }

    /// The stretches of time its marks are, where they are.
    pub fn along_time(&self) -> Option<&Stretches> {
        self.along.as_deref()
    }

    /// The stretch of time far from the rest, and that it is, in words.
    pub fn outlier(&self) -> Option<(usize, String)> {
        let (at, above) = self.outlier?;
        let called = self.along.as_ref()?.called(at)?;
        let mut letters = called.chars();
        let first = letters.next()?.to_uppercase();
        let way = if above { "above" } else { "below" };
        let said = self.figures.get(at)?;
        Some((
            at,
            format!("{first}{} is far {way} the rest: {said}.", letters.as_str()),
        ))
    }

    /// How many series it tells apart by colour.
    pub const fn series(&self) -> usize {
        match &self.plot {
            Plot::Along { series, .. } => series.len(),
            _ => 1,
        }
    }

    /// How much of the whole a mark's `value` is, in percent, where the
    /// marks are parts of one.
    pub fn part_of_whole(&self, value: f64) -> Option<f64> {
        self.whole.map(|whole| value / whole * 100.)
    }

    /// What tells the rows a mark is made of from the others, and the
    /// mark's figure.
    pub fn held(
        &self,
        listed: &Listed,
        at: usize,
        part: Option<usize>,
    ) -> Option<(Held, Option<f64>)> {
        let held = Rows::new(&listed.columns, &listed.rows).held(&self.plot, at, part)?;
        let value = match &self.plot {
            Plot::Along { series, .. } => match (part, series.as_slice()) {
                (Some(part), series) => value_at(series.get(part)?, at),
                (None, [one]) => value_at(one, at),
                _ => None,
            },
            Plot::Crossed { values, .. } => *values.get(part?)?.get(at)?,
            Plot::Figure { now, .. } => Some(*now),
            Plot::Pairs { .. } | Plot::Table | Plot::Turned => None,
        };
        Some((held, value))
    }

    /// The chart, `height` tall where it has a height of its own; `None`
    /// for a table, whose rows are listed by whoever holds them. A mark
    /// answers a press where `press` is given.
    pub fn view(
        &self,
        id: &str,
        height: f32,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        let drawn = match (&self.plot, self.chart) {
            (Plot::Table, _) => return None,
            (Plot::Turned, _) => {
                let turned = self.turned.as_ref()?;
                div()
                    .h(px(height.min(turned.tall(usize::MAX))))
                    .child(Turned::view(turned, id, usize::MAX, press, palette))
            }
            (Plot::Along { marks, series }, Chart::Bars) => parts::bars(
                id,
                (marks, series),
                &self.marked,
                usize::MAX,
                press,
                palette,
            ),
            (Plot::Along { marks, series }, Chart::Share) => {
                parts::share(id, (marks, series), press, palette)
            }
            (Plot::Along { marks, series }, Chart::Funnel) => {
                parts::funnel(id, (marks, series), height, press, palette)
            }
            (Plot::Along { series, .. }, _) => self.along(id, series, height, press, palette),
            (Plot::Figure { name, now, .. }, Chart::Goal) => {
                parts::goal(name, *now, self.line.as_ref(), palette)
            }
            (
                Plot::Figure {
                    name,
                    now,
                    before,
                    way,
                },
                _,
            ) => {
                let figure =
                    parts::figure_view((name, *now, self.so_far), before.as_ref(), way, palette);
                return Some(pressed_whole(id, figure, press).into_any_element());
            }
            (
                Plot::Crossed {
                    across,
                    down,
                    values,
                },
                _,
            ) => parts::heatmap(id, (across, down), values, height, press, palette),
            (Plot::Pairs { across, up, points }, _) => {
                self.scatter(id, (across, up), points, height, press, palette)
            }
        };
        Some(drawn.into_any_element())
    }

    /// A pivot table, filling what holds it; `None` for any other chart.
    pub fn filling(
        &self,
        id: &str,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        let turned = self.turned.as_ref()?;
        Some(
            div()
                .size_full()
                .max_h(px(turned.tall(usize::MAX)))
                .child(Turned::view(turned, id, usize::MAX, press, palette))
                .into_any_element(),
        )
    }

    /// How many bars a ranking has, or lines a pivot table; `None` for any
    /// other chart.
    pub fn ranked(&self) -> Option<usize> {
        match (&self.plot, self.chart) {
            (Plot::Along { marks, .. }, Chart::Bars) => Some(marks.len()),
            _ => self.turned.as_ref().map(|turned| turned.lines()),
        }
    }

    /// A ranking's first `shown` bars or a pivot table's first lines, where
    /// that is what it is, as tall as they are.
    pub fn leading(
        &self,
        id: &str,
        shown: usize,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        if let (Plot::Along { marks, series }, Chart::Bars) = (&self.plot, self.chart) {
            let bars = parts::bars(id, (marks, series), &self.marked, shown, press, palette);
            return Some(bars.into_any_element());
        }
        let turned = self.turned.as_ref()?;
        Some(
            div()
                .h(px(turned.tall(shown)))
                .child(Turned::view(turned, id, shown, press, palette))
                .into_any_element(),
        )
    }

    /// The chart on a tile of a dashboard: a figure's way there is beside
    /// it, a name the tile already has isn't said again, and a ranking takes
    /// the whole height.
    pub fn on_tile(
        &self,
        id: &str,
        called: &str,
        height: f32,
        press: Option<&Press>,
        palette: &Palette,
    ) -> Option<AnyElement> {
        match (&self.plot, self.chart) {
            (_, Chart::Goal) => self.view(id, height, press, palette),
            (
                Plot::Figure {
                    name,
                    now,
                    before,
                    way,
                },
                _,
            ) => {
                let figure = parts::figure_tile(
                    (name, *now, self.so_far),
                    called,
                    before.as_ref(),
                    way,
                    palette,
                );
                Some(
                    pressed_whole(id, figure, press)
                        .size_full()
                        .into_any_element(),
                )
            }
            (Plot::Along { marks, series }, Chart::Bars) => {
                let shown = bars_in(height, marks.len());
                let bars = parts::bars(id, (marks, series), &self.marked, shown, press, palette);
                let more = marks.len().saturating_sub(shown);
                Some(
                    bars.size_full()
                        .justify_around()
                        // The rest are said, never cut off without a word.
                        .children((more > 0).then(|| {
                            div().small().text_color(rgb(palette.muted)).child(format!(
                                "{} more",
                                grouped(u64::try_from(more).unwrap_or(u64::MAX))
                            ))
                        }))
                        .into_any_element(),
                )
            }
            _ => self.view(id, height, press, palette),
        }
    }
}

/// How many of a ranking's `all` bars fit in `height`, with room for how
/// many more there are where they don't.
fn bars_in(height: f32, all: usize) -> usize {
    let fit = index_of(height / parts::BAR_ROW, all.saturating_add(1));
    if fit >= all {
        all
    } else {
        fit.saturating_sub(1).max(1)
    }
}

/// A figure, pressed anywhere on it.
fn pressed_whole(id: &str, figure: Div, press: Option<&Press>) -> Stateful<Div> {
    let mark = Pressed::Mark { at: 0, part: None };
    let id = SharedString::from(format!("{id}-figure"));
    pressable(div().id(id).child(figure), mark, press)
}

/// Every value the scale must hold: a stack's are its totals.
fn heights(plot: &Plot, chart: Chart) -> Vec<f64> {
    match plot {
        Plot::Along { marks, series } if chart == Chart::Stacked => (0..marks.len())
            .map(|at| series.iter().filter_map(|s| value_at(s, at)).sum())
            .collect(),
        Plot::Along { series, .. } => series
            .iter()
            .flat_map(|s| s.values.iter().flatten().copied())
            .collect(),
        Plot::Pairs { points, .. } => points.iter().map(|(_, y, _)| *y).collect(),
        Plot::Figure { .. } | Plot::Crossed { .. } | Plot::Table | Plot::Turned => Vec::new(),
    }
}

/// Whether `chart` has time run along its bottom.
const fn along_time(chart: Chart) -> bool {
    matches!(
        chart,
        Chart::Columns | Chart::Line | Chart::Area | Chart::Stacked
    )
}

/// The place of the largest value, the first of equals: months go in their
/// own order, so it isn't always the bar on top.
fn largest(values: &[Option<f64>]) -> Vec<usize> {
    let most = values.iter().flatten().copied().fold(f64::MIN, f64::max);
    let at = values.iter().position(|v| v.is_some_and(|v| v >= most));
    at.into_iter().collect()
}

fn value_at(series: &Series, at: usize) -> Option<f64> {
    series.values.get(at).copied().flatten()
}

/// The charts likeliest to be wanted of these rows, `now` among them: what
/// a switch over the chart offers.
pub fn likely(listed: &Listed, now: Chart) -> Vec<Chart> {
    let rows = Rows::new(&listed.columns, &listed.rows);
    let first = [
        rows.pick(),
        Chart::Columns,
        Chart::Line,
        Chart::Table,
        Chart::Pivot,
        Chart::Figure,
    ];
    let mut shown = Vec::with_capacity(7);
    for chart in first {
        if !shown.contains(&chart) && (chart == Chart::Table || rows.fits(chart)) {
            shown.push(chart);
        }
    }
    if !shown.contains(&now) {
        shown.push(now);
    }
    shown
}

/// What a ranking's marks add up to, where each is a part of it.
fn whole(plot: &Plot, chart: Chart, adds: &dyn Fn(&str) -> bool) -> Option<f64> {
    let Plot::Along { series, .. } = plot else {
        return None;
    };
    let [one] = series.as_slice() else {
        return None;
    };
    let parts = matches!(chart, Chart::Bars | Chart::Share) && one.values.len() > 1;
    let below = one.values.iter().flatten().any(|value| *value < 0.);
    let total: f64 = one.values.iter().flatten().sum();
    (parts && !below && total > 0. && adds(&one.name)).then_some(total)
}

/// The whole of a chart in one figure, where adding it up says something:
/// one measure, over time or by name; `measure` names it where it is told
/// apart into several series, whose parts make the whole. A funnel's steps
/// are the same people again: how many of the first are left at the last.
fn headline(
    plot: &Plot,
    chart: Chart,
    measure: Option<&str>,
    adds: &dyn Fn(&str) -> bool,
) -> Option<SharedString> {
    let Plot::Along { series, .. } = plot else {
        return None;
    };
    // A series may be called by what it is of: "JFK", not "flights".
    let name = match (measure, series.as_slice()) {
        (Some(measure), _) => measure,
        (None, [one]) => &*one.name,
        (None, _) => return None,
    };
    if !adds(name) {
        return None;
    }
    if chart == Chart::Funnel {
        let steps = &series.first()?.values;
        let (first, last) = (steps.first().copied()??, steps.last().copied()??);
        let name = if name == "count" {
            String::new()
        } else {
            format!(" {}", said(name))
        };
        return Some(format!("{} of {}{name}", figure(last), figure(first)).into());
    }
    let total: f64 = series.iter().flat_map(|s| s.values.iter().flatten()).sum();
    let name = match name {
        // What the server calls a figure nobody named.
        "count" | "sum" | "?column?" => "in all".to_owned(),
        name => said(name),
    };
    Some(format!("{} {name}", figure(total)).into())
}

/// A column's name as words.
pub fn said(column: &str) -> String {
    column.replace('_', " ")
}

/// The colour of the `at`th series; the rest, together, are grey.
fn ink(at: usize, name: &str, palette: &Palette) -> u32 {
    if name == OTHER {
        return palette.quiet_ink;
    }
    palette.chart.get(at).copied().unwrap_or(palette.accent)
}

/// Which colour is which, over a chart of two series or more.
fn legend(series: &[Series], palette: &Palette) -> Option<Div> {
    (series.len() > 1).then(|| {
        div()
            .flex()
            .flex_wrap()
            .gap_x(px(S3 + S1))
            .gap_y(px(S1))
            .pb(px(S3))
            .small()
            .text_color(rgb(palette.muted))
            .children(series.iter().enumerate().map(|(at, one)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(S2 - 2.))
                    .child(dot(ink(at, &one.name, palette), 8.))
                    .child(said(&one.name))
            }))
    })
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::chart::Row;
    use sequelizer_sql::behind::Made;

    use super::*;

    fn december() -> Day {
        Day::new(2026, 12, 2).unwrap()
    }

    fn drawn(names: &[&str], cells: &[&[&str]], look: &Look) -> Drawn {
        let columns: Vec<Box<str>> = names.iter().map(|n| Box::from(*n)).collect();
        let rows: Vec<Row> = cells
            .iter()
            .map(|row| row.iter().map(|c| Some(Box::from(*c))).collect())
            .collect();
        Drawn::on(&Listed::new(columns, rows), look, None, december())
    }

    #[test]
    fn the_largest_bar_stands_out_wherever_it_is() {
        let bars = Look::of(Chart::Bars);
        let months: &[&[&str]] = &[
            &["2013", "Jan", "521"],
            &["2013", "Feb", "1261"],
            &["2013", "Mar", "861"],
        ];
        let by_month = drawn(&["year", "month", "cancelled"], months, &bars);
        assert_eq!(by_month.marked, [1]);
        let reasons: &[&[&str]] = &[&["late", "2"], &["damaged", "9"]];
        assert_eq!(drawn(&["reason", "refunds"], reasons, &bars).marked, [0]);
    }

    #[test]
    fn a_ranking_on_a_tile_is_cut_to_what_fits_and_says_so() {
        // Four fit: all of them, or three and how many more.
        let height = parts::BAR_ROW * 4.5;
        assert_eq!(bars_in(height, 4), 4);
        assert_eq!(bars_in(height, 105), 3);
        assert_eq!(bars_in(1., 105), 1);
    }

    #[test]
    fn the_headline_adds_up_only_what_can_be() {
        let weeks: &[&[&str]] = &[&["2026-10-05", "41"], &["2026-10-12", "478"]];
        let columns = Look::of(Chart::Columns);
        assert_eq!(
            drawn(&["week", "refunds"], weeks, &columns).headline,
            Some("519 refunds".into())
        );
        assert_eq!(
            drawn(&["week", "average_basket"], weeks, &columns).headline,
            None
        );
        let steps: &[&[&str]] = &[&["Basket", "3410"], &["Address", "2006"], &["Paid", "1204"]];
        assert_eq!(
            drawn(&["step", "people"], steps, &Look::of(Chart::Funnel)).headline,
            Some("1,204 of 3,410 people".into())
        );
        // Of one reason alone, they are still refunds.
        let late: &[&[&str]] = &[&["2026-10-05", "late", "40"], &["2026-10-12", "late", "2"]];
        let names = ["week", "reason", "refunds"];
        assert_eq!(
            drawn(&names, late, &columns).headline,
            Some("42 refunds".into())
        );
        // Told apart by reason, the parts make the same whole.
        let parts: &[&[&str]] = &[
            &["2026-10-05", "late", "40"],
            &["2026-10-05", "damaged", "2"],
            &["2026-10-12", "late", "470"],
            &["2026-10-12", "damaged", "8"],
        ];
        assert_eq!(
            drawn(
                &["week", "reason", "refunds"],
                parts,
                &Look::of(Chart::Stacked)
            )
            .headline,
            Some("520 refunds".into())
        );
    }

    /// The rows of a query whose second column adds up as `adds` says.
    fn listed(cells: &[(&str, &str)], adds: bool, cut: bool) -> Listed {
        let rows = cells
            .iter()
            .map(|(name, value)| [name, value].map(|c| Some(Box::from(*c))).into())
            .collect();
        let columns = vec!["reason".into(), "people".into()];
        Listed::new(columns, rows).made(
            Some(vec![
                Made::Kept,
                if adds { Made::Sum } else { Made::Figure },
            ]),
            cut,
        )
    }

    #[test]
    fn only_what_adds_up_is_added() {
        let cells = [("late", "30"), ("damaged", "10")];
        let ranked = |adds, cut| {
            let look = Look::of(Chart::Bars);
            Drawn::on(&listed(&cells, adds, cut), &look, None, december())
        };
        let sums = ranked(true, false);
        assert_eq!(sums.headline, Some("40 people".into()));
        assert_eq!(sums.part_of_whole(10.), Some(25.));
        // People told apart are counted again on every row they are in, and
        // the first rows of many aren't all of them.
        for (adds, cut) in [(false, false), (true, true)] {
            let shown = ranked(adds, cut);
            assert_eq!(shown.headline, None);
            assert_eq!(shown.part_of_whole(10.), None);
        }
    }

    #[test]
    fn a_month_not_over_yet_is_drawn_as_such() {
        let months = |last: &'static str| {
            [("2026-09-01", "9"), ("2026-10-01", "8"), (last, "1")].map(|(when, n)| [when, n])
        };
        let going = |last, name: &str| {
            let months = months(last);
            let cells: Vec<&[&str]> = months.iter().map(<[&str; 2]>::as_slice).collect();
            drawn(&["month", name], &cells, &Look::of(Chart::Columns)).so_far
        };
        assert!(going("2026-12-01", "refunds"));
        assert!(!going("2026-11-01", "refunds"), "over");
        assert!(!going("2026-12-01", "average_basket"), "an average is one");
    }

    #[test]
    fn rows_a_chart_no_longer_suits_are_a_table() {
        let shown = drawn(&["name"], &[&["a"], &["b"]], &Look::of(Chart::Line));
        assert_eq!(shown.chart(), Chart::Table);
        assert!(
            shown
                .view("x", 100., None, crate::theme::Appearance::Light.palette())
                .is_none()
        );
    }

    #[test]
    fn the_scale_holds_a_line_set_above_every_value() {
        let look = Look {
            line: Some((900., "usual".into())),
            ..Look::of(Chart::Columns)
        };
        let shown = drawn(
            &["week", "refunds"],
            &[&["2026-10-05", "41"], &["2026-10-12", "47"]],
            &look,
        );
        assert!(shown.up.to >= 900.);
    }
}
