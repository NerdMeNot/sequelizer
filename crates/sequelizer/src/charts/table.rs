//! An answer as its rows: the columns' names over the rows in view,
//! figures at the right of their column, and a bar beside each of the first
//! that can be compared.

use std::borrow::Cow;
use std::rc::Rc;

use gpui::{
    AnyElement, Div, Hsla, ParentElement, SharedString, Styled, div, prelude::*, px, relative, rgb,
    uniform_list,
};
use sequelizer_engine::chart::{Chart, Holds, Row, Rows, adds_up, written_plain};
use sequelizer_sql::behind::Made;

use super::parts::wide;
use super::{Press, Pressed, pressable};
use crate::assets::Icon;
use crate::sideways::across;
use crate::theme::size::{FLAT_ROW, ICON_SMALL, RADIUS_SMALL, S1, S2};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::icon;
use crate::units::{figure_of, fraction_of, px_of, separated};

/// The least and the most a column asks for, and the space inside a cell.
const NARROW: f32 = 64.;
const WIDE: f32 = 132.;
const CELL: f32 = 10.;
/// A letter's width, near enough to give a column of them one width.
const LETTER: f32 = 7.5;
/// The least room a bar has, and its thickness.
const ALONG: f32 = 40.;
const BAR: f32 = 10.;
/// The rows looked at for how wide their columns are.
const LOOKED_AT: usize = 200;

/// What the rows answer, and how they stand.
#[derive(Clone, Default)]
pub struct Ways {
    /// What a press on a cell or a name does.
    pub press: Option<Press>,
    /// The column they are in the order of, and whether from the largest.
    pub sorted: Option<(usize, bool)>,
}

/// How one column is drawn.
#[derive(Debug, Clone, Copy)]
struct Column {
    /// Its figures were worked out by the query: set apart by thousands.
    worked: bool,
    /// Whether it holds numbers.
    figure: bool,
    /// The least it takes.
    least: f32,
    bars: Option<Bars>,
}

/// The bars beside a column's figures: how far the longest goes, and the
/// room the figures take before them.
#[derive(Debug, Clone, Copy)]
struct Bars {
    most: f64,
    figures: f32,
}

/// An answer's rows, shared with the list that draws them.
#[derive(Debug)]
pub struct Listed {
    pub columns: Vec<Box<str>>,
    pub rows: Vec<Row>,
    drawn: Vec<Column>,
    /// What each column is, as the query works it out; `None` where it
    /// couldn't be read.
    made: Option<Vec<Made>>,
    /// The charts likeliest to be wanted of them, the likeliest first.
    likely: Box<[Chart]>,
    /// There are more rows than these: nothing said of them is the whole.
    pub cut: bool,
}

/// The charts likeliest to be wanted of `rows`.
fn likely(rows: &Rows<'_, Row>) -> Box<[Chart]> {
    let first = [
        rows.pick(),
        Chart::Columns,
        Chart::Line,
        Chart::Table,
        Chart::Pivot,
        Chart::Figure,
    ];
    let mut shown = Vec::with_capacity(first.len());
    for chart in first {
        if !shown.contains(&chart) && (chart == Chart::Table || rows.fits(chart)) {
            shown.push(chart);
        }
    }
    shown.into()
}

impl Listed {
    /// Whether the column at `at` holds figures, and not numbers that are
    /// names, as a code is.
    pub fn is_figure(&self, at: usize) -> bool {
        self.drawn.get(at).is_some_and(|column| column.figure)
    }

    pub fn new(columns: Vec<Box<str>>, rows: Vec<Row>) -> Self {
        let read = Rows::new(&columns, &rows);
        let holds: Vec<Holds> = (0..columns.len()).map(|at| read.holds(at)).collect();
        let barred = barred(&columns, &rows, &holds);
        let likely = likely(&read);
        let drawn = columns
            .iter()
            .zip(&holds)
            .enumerate()
            .map(|(at, (name, holds))| {
                // Figures are set in letters all one width; words aren't.
                let letters = |text: &str| match holds {
                    Holds::Number => px_of(text.chars().count()) * LETTER,
                    _ => wide(text, LETTER),
                };
                let widest = rows
                    .iter()
                    .take(LOOKED_AT)
                    .filter_map(|row| row.get(at)?.as_deref())
                    .map(letters)
                    .fold(0., f32::max);
                let bars = barred
                    .filter(|(column, _)| *column == at)
                    .map(|(_, most)| Bars {
                        most,
                        figures: widest,
                    });
                let along = if bars.is_some() { S2 + ALONG } else { 0. };
                let holds_it = widest.max(wide(name, LETTER)).max(widest + along);
                Column {
                    worked: false,
                    figure: *holds == Holds::Number,
                    least: 2_f32.mul_add(CELL, holds_it).clamp(NARROW, WIDE),
                    bars,
                }
            })
            .collect();
        Self {
            columns,
            rows,
            drawn,
            made: None,
            likely,
            cut: false,
        }
    }

    /// The charts likeliest to be wanted of these rows, `now` among them:
    /// what a switch over the chart offers.
    pub fn likely(&self, now: Chart) -> impl Iterator<Item = Chart> + '_ {
        let other = (!self.likely.contains(&now)).then_some(now);
        self.likely.iter().copied().chain(other)
    }

    /// These rows, of a query whose columns are what `made` says, `cut`
    /// where it has more.
    pub fn made(self, made: Option<Vec<Made>>, cut: bool) -> Self {
        let mut listed = Self { made, cut, ..self };
        let totals = listed.totals().unwrap_or_default();
        let made = listed.made.iter().flatten();
        for (at, (column, made)) in listed.drawn.iter_mut().zip(made).enumerate() {
            let name = listed.columns.get(at).map_or("", |name| &**name);
            column.worked = column.figure && *made != Made::Kept;
            if !column.worked {
                continue;
            }
            // Set apart by thousands, and a total under them, they are longer.
            let cells = listed.rows.iter().take(LOOKED_AT);
            let cells = cells.filter_map(|row| row.get(at)?.as_deref());
            let total = totals.get(at).copied().flatten();
            let total = total.map(|total| Cow::Owned(figure_of(name, total)));
            let widest = cells
                .map(|cell| written(name, cell))
                .chain(total)
                .map(|said| px_of(said.chars().count()) * LETTER)
                .fold(0., f32::max);
            let along = if column.bars.is_some() {
                S2 + ALONG
            } else {
                0.
            };
            column.least = column.least.max(2_f32.mul_add(CELL, widest + along));
            column.bars = column.bars.map(|bars| Bars {
                figures: bars.figures.max(widest),
                ..bars
            });
        }
        listed
    }

    /// Whether the figures of the column called `name` add up: as the
    /// query says, else as its name does.
    pub fn adds_up(&self, name: &str) -> bool {
        let at = self.columns.iter().position(|column| **column == *name);
        let said = self.made.as_ref().zip(at);
        said.map_or_else(
            || adds_up(name),
            |(made, at)| made.get(at) == Some(&Made::Sum),
        )
    }

    /// Each column's total, where there is one to say: every row is here,
    /// and the query itself says that the figures add up.
    fn totals(&self) -> Option<Vec<Option<f64>>> {
        let made = self.made.as_ref().filter(|_| !self.cut)?;
        let told_apart = self.rows.len() > 1 && made.first() == Some(&Made::Kept);
        let totals: Vec<Option<f64>> = made
            .iter()
            .enumerate()
            .map(|(at, made)| {
                let cells = self.rows.iter().filter_map(|row| row.get(at)?.as_deref());
                let figures: Option<Vec<f64>> = cells.map(|cell| value(Some(cell))).collect();
                figures
                    .filter(|figures| *made == Made::Sum && !figures.is_empty())
                    .map(|figures| figures.iter().sum())
            })
            .collect();
        (told_apart && totals.iter().any(Option::is_some)).then_some(totals)
    }
}

/// The column whose figures have bars, and its largest: the first that
/// counts something for the name or the day its row starts with. Never one
/// that goes below nothing, where a length would say the wrong thing.
fn barred(columns: &[Box<str>], rows: &[Row], holds: &[Holds]) -> Option<(usize, f64)> {
    if rows.len() < 2 || holds.first() == Some(&Holds::Number) {
        return None;
    }
    let at = holds.iter().position(|holds| *holds == Holds::Number)?;
    let name = columns.get(at).filter(|name| adds_up(name))?;
    if &**name == "id" || name.ends_with("_id") {
        return None;
    }
    let values = || {
        rows.iter()
            .filter_map(move |row| value(row.get(at)?.as_deref()))
    };
    let most = values().fold(0., f64::max);
    (most > 0. && values().all(|value| value >= 0.)).then_some((at, most))
}

fn value(cell: Option<&str>) -> Option<f64> {
    cell?.parse().ok().filter(|v: &f64| v.is_finite())
}

/// A figure the query worked out, set apart by thousands; one that is a
/// name, as a year is, as it is.
pub(super) fn written<'c>(name: &str, cell: &'c str) -> Cow<'c, str> {
    let plain = value(Some(cell)).is_none_or(|value| written_plain(name, value));
    let set = if plain { None } else { separated(cell) };
    set.map_or(Cow::Borrowed(cell), Cow::Owned)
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
fn cell(column: &Column, last: bool, palette: &Palette) -> Div {
    div()
        .flex_1()
        .h_full()
        .min_w(px(column.least))
        .px(px(CELL))
        .flex()
        .items_center()
        .when(!last, |d| d.border_r_1().border_color(rgb(palette.line)))
        .when(column.figure && column.bars.is_none(), Styled::justify_end)
}

/// The columns' names, over the rows.
fn head(id: &str, listed: &Listed, ways: &Ways, palette: &Palette) -> Div {
    let hover = palette.hover;
    line(palette)
        .flex_none()
        .bg(rgb(palette.stripe))
        .small()
        .medium()
        .children(listed.columns.iter().zip(&listed.drawn).enumerate().map(
            |(at, (name, column))| {
                let sorted = ways.sorted.filter(|(by, _)| *by == at);
                let one = cell(column, at + 1 == listed.columns.len(), palette)
                    .id(SharedString::from(format!("{id}-head-{at}")));
                pressable(one, Pressed::Head(at), ways.press.as_ref())
                    .when(ways.press.is_some(), |d| d.hover(move |s| s.bg(rgb(hover))))
                    .gap(px(S1))
                    .child(div().truncate().child(name.to_string()))
                    .children(sorted.map(|(_, down)| {
                        let way = if down { Icon::ArrowDown } else { Icon::ArrowUp };
                        icon(way, ICON_SMALL, palette.muted)
                    }))
            },
        ))
}

/// The rows added up, under them.
fn foot(listed: &Listed, palette: &Palette) -> Option<Div> {
    let totals = listed.totals()?;
    let columns = listed.columns.iter().zip(&listed.drawn).zip(totals);
    let cells = columns.enumerate().map(|(at, ((name, column), total))| {
        let last = at + 1 == listed.columns.len();
        let said = match total {
            Some(total) => figure_of(name, total),
            None if at == 0 => "Total".to_owned(),
            None => String::new(),
        };
        let text = div().truncate().semibold().child(said);
        let text = text.when(column.figure, Type::mono);
        let text = match column.bars {
            Some(bars) => text.w(px(bars.figures)).flex_none().text_right(),
            None => text,
        };
        cell(column, last, palette).child(text)
    });
    Some(
        line(palette)
            .flex_none()
            .bg(rgb(palette.stripe))
            .debug_selector(|| "rows-total".to_owned())
            .children(cells),
    )
}

/// How wide the columns are at the least.
fn least(listed: &Listed) -> f32 {
    listed.drawn.iter().map(|column| column.least).sum()
}

/// The first `most` rows, as tall as they are: for a card, where the rest
/// are a press away.
pub fn first_rows(
    id: &str,
    listed: &Listed,
    most: usize,
    ways: &Ways,
    palette: &Palette,
) -> AnyElement {
    let rows = listed.rows.iter().take(most);
    across(
        SharedString::from(format!("{id}-across")),
        div().child(
            div()
                .min_w(px(least(listed)))
                .child(head(id, listed, ways, palette))
                .children(
                    rows.enumerate().map(|(at, row)| {
                        drawn(id, (at, row), listed, ways.press.as_ref(), palette)
                    }),
                )
                .children(foot(listed, palette)),
        ),
    )
    .into_any_element()
}

/// The rows, filling what holds them.
pub fn table(id: &str, listed: &Rc<Listed>, ways: &Ways, palette: &Palette) -> AnyElement {
    let rows = Rc::clone(listed);
    let press = ways.press.as_ref().map(Rc::clone);
    let named = SharedString::from(id.to_owned());
    across(
        SharedString::from(format!("{id}-across")),
        div().size_full().child(
            div()
                .h_full()
                .min_w(px(least(listed)))
                .flex()
                .flex_col()
                .child(head(id, listed, ways, palette))
                .child(
                    uniform_list(
                        SharedString::from(format!("{id}-rows")),
                        listed.rows.len(),
                        move |range, _, cx| {
                            let palette = theme::palette(cx);
                            let first = range.start;
                            rows.rows
                                .get(range)
                                .unwrap_or_default()
                                .iter()
                                .enumerate()
                                .map(|(at, row)| {
                                    let row = (first + at, row);
                                    drawn(&named, row, &rows, press.as_ref(), palette)
                                })
                                .collect::<Vec<_>>()
                        },
                    )
                    .flex_1(),
                )
                .children(foot(listed, palette)),
        ),
    )
    .into_any_element()
}

fn drawn(
    id: &str,
    (nth, row): (usize, &Row),
    listed: &Listed,
    press: Option<&Press>,
    palette: &Palette,
) -> Div {
    let faint: Hsla = rgb(palette.muted).into();
    let hover = palette.hover;
    let cells = row.iter().zip(&listed.drawn).enumerate();
    line(palette).children(cells.map(|(at, (said, column))| {
        let name = listed.columns.get(at).map_or("", |name| &**name);
        let text = div().truncate().when(column.figure, Type::mono);
        let text = match said {
            Some(said) if column.worked => text.child(written(name, said).into_owned()),
            Some(said) => text.child(said.to_string()),
            None => text.text_color(faint).child("NULL"),
        };
        let cell = cell(column, at + 1 == row.len(), palette)
            .id(SharedString::from(format!("{id}-cell-{nth}-{at}")));
        let pressed = Pressed::Cell {
            row: nth,
            column: at,
        };
        let cell = pressable(cell, pressed, press)
            .when(press.is_some(), |d| d.hover(move |s| s.bg(rgb(hover))));
        let Some(bars) = column.bars else {
            return cell.child(text);
        };
        let along = fraction_of(value(said.as_deref()).unwrap_or(0.), bars.most);
        cell.gap(px(S2))
            .child(text.w(px(bars.figures)).flex_none().text_right())
            .child(
                div().flex_1().h(px(BAR)).child(
                    div()
                        .h_full()
                        .w(relative(along))
                        .rounded_r(px(RADIUS_SMALL))
                        .bg(rgb(palette.bar)),
                ),
            )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(columns: &[&str], rows: &[&[&str]]) -> Listed {
        let row = |row: &&[&str]| row.iter().map(|cell| Some((*cell).into())).collect();
        Listed::new(
            columns.iter().map(|name| (*name).into()).collect(),
            rows.iter().map(row).collect(),
        )
    }

    /// The column with bars, and how far the longest goes.
    fn bars(listed: &Listed) -> Option<(usize, f64)> {
        let with = |(at, column): (usize, &Column)| Some((at, column.bars?.most));
        listed.drawn.iter().enumerate().find_map(with)
    }

    #[test]
    fn the_first_figures_a_name_has_are_drawn_as_bars() {
        let two: &[&[&str]] = &[&["Mug", "61", "915.50"], &["Pan", "47", "2773.00"]];
        assert_eq!(
            bars(&listed(&["product", "refunds", "paid_back"], two)),
            Some((1, 61.))
        );
        let one = &two[..1];
        assert_eq!(bars(&listed(&["product", "refunds", "paid"], one)), None);
        let average = listed(&["product", "avg_price", "refunds"], two);
        assert_eq!(bars(&average), None, "an average isn't a length");
        let keys = listed(&["product", "order_id", "paid"], two);
        assert_eq!(bars(&keys), None, "nor is a key");
        let lost: &[&[&str]] = &[&["Mug", "61"], &["Pan", "-4"]];
        assert_eq!(bars(&listed(&["product", "change"], lost)), None);
    }

    #[test]
    fn a_total_is_said_only_of_what_adds_up_and_is_all_here() {
        let rows: &[&[&str]] = &[&["Mug", "61", "9.5"], &["Pan", "47", "27"]];
        let read = || listed(&["product", "refunds", "paid"], rows);
        let sums = vec![Made::Kept, Made::Sum, Made::Figure];
        let totals = |added, cut| read().made(added, cut).totals();
        assert_eq!(
            totals(Some(sums.clone()), false),
            Some(vec![None, Some(108.), None])
        );
        assert_eq!(totals(Some(sums), true), None, "there are more rows");
        assert_eq!(totals(None, false), None, "a name alone doesn't say");
        // Thousands are set apart in what was worked out, never in a name.
        assert_eq!(written("flights", "120835"), "120,835");
        assert_eq!(written("year", "2013"), "2013");
        assert_eq!(totals(Some(vec![Made::Kept; 3]), false), None);
        let one = listed(&["product", "refunds"], &[&["Mug", "61"]]);
        assert_eq!(
            one.made(Some(vec![Made::Kept, Made::Sum]), false).totals(),
            None
        );
    }

    #[test]
    fn a_column_takes_what_its_values_need() {
        let rows: &[&[&str]] = &[&["Cast iron pan 26 cm", "1"], &["Mug", "2"]];
        let listed = listed(&["product", "avg"], rows);
        let widths: Vec<f32> = listed.drawn.iter().map(|column| column.least).collect();
        assert_eq!(widths, [WIDE, NARROW]);
    }

    /// A plane's N3JXAA was cut to "N3JX…" in room measured for small letters.
    #[test]
    fn words_in_capitals_take_more_room_than_small_ones() {
        let least = |plane: &str| {
            let rows: &[&[&str]] = &[&[plane, "1"]];
            listed(&["no", "seats"], rows).drawn[0].least
        };
        assert!(least("N3JXAA") > least("n3jxaa"));
        // 52.5 was too little for it, with the space inside the cell.
        assert!(least("N3JXAA") >= 2_f32.mul_add(CELL, 55.));
    }
}
