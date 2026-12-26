//! A pivot table: the names down the side stay in place while the values
//! across scroll beside them, their totals at the end and under them. A
//! figure pressed is its row's own cell, so it offers what the rows do.

use std::rc::Rc;

use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString, Stateful, Styled,
    UniformListScrollHandle, div, prelude::*, px, rgb, rgba, uniform_list,
};
use sequelizer_engine::chart::pivot::{Cell, Foot, Line, Pivot, Turn};
use sequelizer_engine::chart::{Rows, called};

use super::marks::faint;
use super::parts::wide;
use super::table::{Listed, written};
use super::{Press, Pressed, moments, pressable, said};
use crate::sideways::across;
use crate::theme::size::{FLAT_ROW, RADIUS_SMALL, S1, S2, S4};
use crate::theme::ty::Type;
use crate::theme::{self, Palette};
use crate::ui::{Button, Kind, segmented};
use crate::units::{figure_of, fraction_of, index_of, px_of};

/// A letter's width, near enough, and the space inside a cell.
const LETTER: f32 = 7.5;
const CELL: f32 = 10.;
/// The least and the most a column takes.
const LEAST: f32 = 60.;
const FIGURE: f32 = 150.;
const NAME: f32 = 220.;

/// A pivot table ready to draw.
#[derive(Debug)]
pub struct Turned {
    pivot: Pivot,
    /// Over the columns down the side, and how wide each is.
    names: Vec<(SharedString, f32)>,
    /// What each value across is called.
    heads: Vec<SharedString>,
    /// Each figure's name in the answer, and how wide its columns are.
    figures: Vec<(Box<str>, f32)>,
    /// Each line's figures as they are said, from its first.
    cells: Vec<Vec<SharedString>>,
    shaded: bool,
    /// Both halves scroll as one.
    scroll: UniformListScrollHandle,
}

impl Turned {
    /// `listed` turned as `turn` says; `None` where its rows don't cross.
    pub fn of(listed: &Listed, turn: &Turn) -> Option<Self> {
        let adds: Vec<bool> = listed
            .columns
            .iter()
            .map(|name| !listed.cut && listed.adds_up(name))
            .collect();
        let pivot = Rows::new(&listed.columns, &listed.rows).pivot(turn, &adds)?;
        let column = |at: usize| listed.columns.get(at).map_or("", |name| &**name);
        let heads = moments(pivot.heads.iter().map(|(head, _)| called(head.as_deref())));
        let cells: Vec<Vec<SharedString>> = pivot
            .lines
            .iter()
            .map(|line| {
                let cells = line.cells.iter().enumerate();
                cells
                    .map(|(at, cell)| say(listed, &pivot, at, cell))
                    .collect()
            })
            .collect();
        let many = pivot.figures.len();
        let long = |text: &str| wide(text, LETTER);
        let widest_head = heads.iter().map(|head| long(head)).fold(0., f32::max);
        let figures = pivot
            .figures
            .iter()
            .enumerate()
            .map(|(nth, at)| {
                let name = column(*at);
                let sums = pivot.foot.iter().flat_map(|foot| {
                    let under = foot.columns.iter().skip(nth).step_by(many);
                    under.chain(foot.whole.get(nth)).flatten()
                });
                let sums = sums.map(|sum| px_of(figure_of(name, *sum).chars().count()));
                let said = cells
                    .iter()
                    .flat_map(|line| line.iter().skip(nth).step_by(many));
                let said = said.map(|said| px_of(said.chars().count()));
                let digits = said.chain(sums).fold(0., f32::max) * LETTER;
                // A name over several figures has room over all of them.
                let head = widest_head / px_of(many);
                let own = if many > 1 { long(name) } else { 0. };
                let holds = digits.max(head).max(own);
                (
                    Box::from(name),
                    2_f32.mul_add(CELL, holds).clamp(LEAST, FIGURE),
                )
            })
            .collect();
        let names = pivot
            .down
            .iter()
            .enumerate()
            .map(|(nth, at)| {
                let name = said(column(*at));
                let values = pivot.lines.iter().filter_map(|line| line.names.get(nth));
                let widest = values
                    .map(|name| long(called(name.as_deref())))
                    .fold(long(&name), f32::max);
                let width = 2_f32.mul_add(CELL, widest).clamp(LEAST, NAME);
                (SharedString::from(name), width)
            })
            .collect();
        Some(Self {
            names,
            heads: heads.into_iter().map(SharedString::from).collect(),
            figures,
            cells,
            shaded: turn.shaded,
            pivot,
            scroll: UniformListScrollHandle::new(),
        })
    }

    /// Each figure has a name of its own over it.
    const fn is_deep(&self) -> bool {
        self.pivot.figures.len() > 1
    }

    /// The figures with a total at the end of each line: those that add up.
    fn totalled(&self) -> impl Iterator<Item = usize> + '_ {
        let whole = self.pivot.foot.iter().flat_map(|foot| &foot.whole);
        let along = whole.enumerate().filter(|_| self.pivot.heads.len() > 1);
        along.filter_map(|(nth, total)| total.map(|_| nth))
    }

    /// How wide those totals are together.
    fn total_width(&self) -> f32 {
        self.totalled().map(|nth| self.figure(nth).1).sum()
    }

    /// What each figure is the whole of: "336,776 flights", where there is
    /// one figure and it adds up.
    pub fn headline(&self) -> Option<String> {
        let foot = self.pivot.foot.as_ref()?;
        let ([Some(whole)], [(name, _)]) = (&*foot.whole, &*self.figures) else {
            return None;
        };
        Some(format!("{} {}", figure_of(name, *whole), said(name)))
    }

    pub const fn lines(&self) -> usize {
        self.pivot.lines.len()
    }

    /// How tall its first `shown` lines are, with what stands over and
    /// under them.
    pub fn tall(&self, shown: usize) -> f32 {
        let heads = if self.is_deep() { 2 } else { 1 };
        let foot = usize::from(self.pivot.foot.is_some());
        px_of(self.lines().min(shown) + heads + foot) * FLAT_ROW + 2.
    }

    /// The least the values across take.
    fn least(&self) -> f32 {
        let each: f32 = self.figures.iter().map(|(_, width)| width).sum();
        px_of(self.heads.len()).mul_add(each, self.total_width())
    }

    /// The table's first `shown` lines, filling what holds it.
    pub fn view(
        this: &Rc<Self>,
        id: &str,
        shown: usize,
        press: Option<&Press>,
        palette: &Palette,
    ) -> AnyElement {
        let side = div()
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(rgb(palette.strong))
            .child(this.corner(palette))
            .child(Self::list(
                this,
                id,
                ("names", shown),
                press,
                |this, at, id, press, palette| this.named(at, id, press, palette),
            ))
            .children(
                this.pivot
                    .foot
                    .as_ref()
                    .map(|_| ground(palette).child(div().px(px(CELL)).semibold().child("Total"))),
            );
        let values = div()
            .h_full()
            .min_w(px(this.least()))
            .flex()
            .flex_col()
            .child(this.over(id, press, palette))
            .child(Self::list(
                this,
                id,
                ("values", shown),
                press,
                |this, at, id, press, palette| this.valued(at, id, press, palette),
            ))
            .children(this.under(palette));
        let wide: f32 = this.names.iter().map(|(_, width)| width).sum();
        div()
            .size_full()
            .flex()
            .debug_selector(|| "pivot".to_owned())
            .child(side.w(px(wide)))
            .child(div().flex_1().min_w_0().h_full().child(across(
                SharedString::from(format!("{id}-pivot")),
                div().size_full().child(values),
            )))
            .into_any_element()
    }

    /// One half's lines, those in view.
    fn list(
        this: &Rc<Self>,
        id: &str,
        (half, shown): (&'static str, usize),
        press: Option<&Press>,
        line: fn(&Self, usize, &str, Option<&Press>, &Palette) -> AnyElement,
    ) -> impl IntoElement + use<> {
        let turned = Rc::clone(this);
        let press = press.map(Rc::clone);
        let named = SharedString::from(id.to_owned());
        uniform_list(
            SharedString::from(format!("{id}-{half}")),
            this.lines().min(shown),
            move |range, _, cx| {
                let palette = theme::palette(cx);
                let press = press.as_ref();
                range
                    .map(|at| line(&turned, at, &named, press, palette))
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&this.scroll)
        .flex_1()
    }

    /// The names of the columns down the side.
    fn corner(&self, palette: &Palette) -> Div {
        let names = self.names.iter().map(|(name, width)| {
            // A name's own copy is a cheap shared string.
            place(*width)
                .medium()
                .child(div().truncate().child(name.clone()))
        });
        let one = ground(palette).small().children(names);
        div()
            .flex_none()
            .bg(rgb(palette.stripe))
            .when(self.is_deep(), |d| d.child(ground(palette)))
            .child(one)
    }

    /// The values across, over their figures.
    fn over(&self, id: &str, press: Option<&Press>, palette: &Palette) -> Div {
        let hover = palette.hover;
        let each: f32 = self.figures.iter().map(|(_, width)| width).sum();
        let deep = self.is_deep();
        let wide = self.total_width();
        let total = (wide > 0.).then(|| {
            spread(wide)
                .when(!deep, Styled::justify_end)
                .child(div().truncate().semibold().child("Total"))
        });
        let heads = self.heads.iter().zip(&self.pivot.heads).enumerate();
        let heads = heads.map(|(at, (name, (_, row)))| {
            let one = spread(each)
                .id(SharedString::from(format!("{id}-over-{at}")))
                .when(!deep, Styled::justify_end)
                .when(deep, |d| d.border_r_1().border_color(rgb(palette.line)))
                .child(div().truncate().child(name.clone())); // a cheap shared string
            let pressed = Pressed::Cell {
                row: *row,
                column: self.pivot.across,
            };
            pressable(one, pressed, press)
                .when(press.is_some(), |d| d.hover(move |s| s.bg(rgb(hover))))
        });
        let names = deep.then(|| {
            let across = (0..self.heads.len()).flat_map(|_| 0..self.figures.len());
            ground(palette)
                .small()
                .children(across.chain(self.totalled()).map(|nth| {
                    let (name, width) = self.figure(nth);
                    spread(width)
                        .justify_end()
                        .text_color(rgb(palette.muted))
                        .child(div().truncate().child(said(name)))
                }))
        });
        div()
            .flex_none()
            .bg(rgb(palette.stripe))
            .child(
                ground(palette)
                    .small()
                    .medium()
                    .children(heads)
                    .children(total),
            )
            .children(names)
    }

    /// What every column adds up to.
    fn under(&self, palette: &Palette) -> Option<Div> {
        let Foot { columns, whole } = self.pivot.foot.as_ref()?;
        let ends = self.totalled().map(|nth| (nth, whole.get(nth)));
        let sums = columns.iter().map(Some).enumerate().chain(ends);
        Some(ground(palette).children(sums.map(|(at, sum)| {
            let (name, width) = self.figure(at);
            total(name, sum.copied().flatten(), width)
        })))
    }

    /// The figure the `at`th place across shows, and how wide it is.
    fn figure(&self, at: usize) -> (&str, f32) {
        let figure = self.figures.get(at % self.figures.len().max(1));
        figure.map_or(("", LEAST), |(name, width)| (name, *width))
    }

    fn line_at(&self, at: usize) -> Option<&Line> {
        self.pivot.lines.get(at)
    }

    /// A line's names.
    fn named(&self, at: usize, id: &str, press: Option<&Press>, palette: &Palette) -> AnyElement {
        let Some(line) = self.line_at(at) else {
            return div().into_any_element();
        };
        let row = line.cells.iter().find_map(|cell| cell.row);
        let hover = palette.hover;
        let names = line.names.iter().zip(&self.names).zip(&self.pivot.down);
        let names = names
            .enumerate()
            .map(|(nth, ((name, (_, width)), column))| {
                // The first name is said once for all its lines.
                let again = nth == 0 && self.names.len() > 1 && !line.leads;
                let text = if again { "" } else { called(name.as_deref()) };
                let one = place(*width)
                    .id(SharedString::from(format!("{id}-named-{at}-{nth}")))
                    .child(div().truncate().child(text.to_owned()));
                match row.filter(|_| !again) {
                    Some(row) => pressable(
                        one,
                        Pressed::Cell {
                            row,
                            column: *column,
                        },
                        press,
                    )
                    .when(press.is_some(), |d| d.hover(move |s| s.bg(rgb(hover)))),
                    None => one,
                }
            });
        ground(palette)
            .when(line.sums, |d| d.semibold().bg(rgb(palette.stripe)))
            .children(names)
            .into_any_element()
    }

    /// A line's figures, and what they add up to.
    fn valued(&self, at: usize, id: &str, press: Option<&Press>, palette: &Palette) -> AnyElement {
        let (Some(line), Some(said)) = (self.line_at(at), self.cells.get(at)) else {
            return div().into_any_element();
        };
        let hover = palette.hover;
        let cells = line.cells.iter().zip(said).enumerate();
        let cells = cells.map(|(nth, (cell, said))| {
            let (_, width) = self.figure(nth);
            let one = spread(width)
                .id(SharedString::from(format!("{id}-valued-{at}-{nth}")))
                .justify_end()
                .mono()
                .when_some(self.shade(line, nth, cell, palette), Styled::bg)
                .child(div().truncate().child(said.clone())); // a cheap shared string
            self.pressed(one, nth, cell, press)
                .when(press.is_some() && cell.row.is_some(), |d| {
                    d.hover(move |s| s.bg(rgb(hover)))
                })
        });
        let totals = self.totalled().map(|nth| {
            let (name, width) = self.figure(nth);
            total(name, line.totals.get(nth).copied().flatten(), width)
        });
        ground(palette)
            .when(line.sums, |d| d.semibold().bg(rgb(palette.stripe)))
            .children(cells)
            .children(totals)
            .into_any_element()
    }

    fn pressed(
        &self,
        one: Stateful<Div>,
        nth: usize,
        cell: &Cell,
        press: Option<&Press>,
    ) -> Stateful<Div> {
        let column = self
            .pivot
            .figures
            .get(nth % self.pivot.figures.len().max(1));
        match cell.row.zip(column) {
            Some((row, column)) => pressable(
                one,
                Pressed::Cell {
                    row,
                    column: *column,
                },
                press,
            ),
            None => one,
        }
    }

    /// The ground of a figure where they are shaded: the deeper the
    /// larger, below nothing in the other colour.
    fn shade(&self, line: &Line, nth: usize, cell: &Cell, palette: &Palette) -> Option<gpui::Rgba> {
        let value = cell.value.filter(|_| self.shaded && !line.sums)?;
        let most = self.pivot.most.get(nth % self.pivot.most.len().max(1))?;
        let strength = fraction_of(value.abs(), *most);
        let alpha = index_of(strength * 110., 110);
        let ink = if value < 0. {
            palette.chart.get(1).copied().unwrap_or(palette.accent)
        } else {
            palette.accent
        };
        Some(rgba(faint(ink, u32::try_from(alpha).unwrap_or(0))))
    }
}

/// What a crossing says: as the rows say it, or what several add up to.
fn say(listed: &Listed, pivot: &Pivot, at: usize, cell: &Cell) -> SharedString {
    let column = pivot.figures.get(at % pivot.figures.len().max(1));
    let Some(column) = column.copied() else {
        return SharedString::default();
    };
    let name = listed.columns.get(column).map_or("", |name| &**name);
    let read = cell
        .row
        .and_then(|row| listed.rows.get(row)?.get(column)?.as_deref());
    match (read, cell.value) {
        (Some(read), _) => written(name, read).into_owned().into(),
        (None, Some(sum)) => figure_of(name, sum).into(),
        (None, None) => SharedString::default(),
    }
}

/// A line's ground, with a hairline under it.
fn ground(palette: &Palette) -> Div {
    div()
        .flex_none()
        .w_full()
        .h(px(FLAT_ROW))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(rgb(palette.line))
}

/// A cell of its own width.
fn place(width: f32) -> Div {
    div()
        .w(px(width))
        .flex_none()
        .h_full()
        .px(px(CELL))
        .flex()
        .items_center()
}

/// A cell that takes `least`, and of what room is left as much as it is
/// wide: names over several figures and the figures end up in line.
fn spread(least: f32) -> Div {
    let mut cell = div()
        .flex_none()
        .flex_basis(px(least))
        .min_w_0()
        .h_full()
        .px(px(CELL))
        .flex()
        .items_center();
    cell.style().flex_grow = Some(least);
    cell
}

/// What figures add up to, in a cell `width` wide.
fn total(name: &str, sum: Option<f64>, width: f32) -> Div {
    let said = sum.map_or_else(String::new, |sum| figure_of(name, sum));
    spread(width)
        .justify_end()
        .mono()
        .semibold()
        .child(div().truncate().child(said))
}

/// One thing changed about how a table is turned.
#[derive(Debug, Clone)]
pub enum Turning {
    Across(Box<str>),
    LargestFirst(bool),
    Shaded(bool),
}

impl Turning {
    pub fn on(self, turn: Turn) -> Turn {
        match self {
            Self::Across(name) => Turn {
                across: Some(name),
                ..turn
            },
            Self::LargestFirst(largest_first) => Turn {
                largest_first,
                ..turn
            },
            Self::Shaded(shaded) => Turn { shaded, ..turn },
        }
    }
}

/// How the table is turned, for the panel beside it: which column runs
/// across, the order of its lines, and whether its figures are shaded.
pub fn turning<V: 'static>(
    listed: &Listed,
    turn: &Turn,
    palette: &Palette,
    cx: &Context<V>,
    change: impl Fn(&mut V, Turning, &mut Context<V>) + Copy + 'static,
) -> Option<Div> {
    let rows = Rows::new(&listed.columns, &listed.rows);
    let now = rows.pivot(turn, &[])?.across;
    let label = |words: &'static str| div().medium().child(words);
    let across = rows.may_run_across().into_iter().filter_map(|at| {
        let name = listed.columns.get(at)?;
        let picked = name.clone(); // the button's own
        Some(
            Button::new(("pivot-across", at), said(name))
                .kind(if at == now {
                    Kind::Secondary
                } else {
                    Kind::Quiet
                })
                .small()
                .render(palette)
                .debug_selector(move || format!("pivot-across-{at}"))
                .on_click(cx.listener(move |view, _, _, cx| {
                    // Each press sets its own copy.
                    change(view, Turning::Across(picked.clone()), cx);
                })),
        )
    });
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(S4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S1))
                    .child(label("Runs across"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(S1))
                            .rounded(px(RADIUS_SMALL))
                            .children(across),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S2))
                    .child(label("Order"))
                    .child(segmented(
                        palette,
                        "pivot-order",
                        [(false, "As read", None), (true, "Largest first", None)],
                        turn.largest_first,
                        cx,
                        move |view, on, _, cx| change(view, Turning::LargestFirst(on), cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(S2))
                    .child(label("Shade by size"))
                    .child(segmented(
                        palette,
                        "pivot-shade",
                        [(true, "On", None), (false, "Off", None)],
                        turn.shaded,
                        cx,
                        move |view, on, _, cx| change(view, Turning::Shaded(on), cx),
                    )),
            ),
    )
}
