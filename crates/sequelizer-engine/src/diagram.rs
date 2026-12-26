//! Where a schema's tables go in a diagram of it. Each stands left of the
//! tables its keys point to, so every line runs the way its key points;
//! tables joined to each other are kept together, and those joined to none
//! stand in rows under the rest. Nothing here knows how a card is drawn:
//! it is given their heights and gives back their places.

use std::collections::VecDeque;

pub mod entity;
mod written;

pub use entity::{Diagram, Entity, Field, Key, Lists};
pub use written::Inks;

/// The room between two cards of a column, between columns, and between
/// groups of tables that have nothing to do with each other.
pub const BETWEEN: f32 = 22.;
pub const ACROSS: f32 = 84.;
pub const APART: f32 = 56.;
/// A column is split past this, or past what makes the group as wide as
/// tall.
const TALL: f32 = 900.;
/// Times the columns are put in order by their neighbours.
const SWEEPS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Placed {
    /// Each card's top left, in the order they were given.
    pub spots: Vec<Spot>,
    pub width: f32,
    pub height: f32,
    /// Where the tables joined to none begin, where there are some beside
    /// others that are.
    pub alone: Option<f32>,
}

/// The cards of `heights`, all `width` wide, with a line for each of
/// `keys` from the table that holds it to the one it points to, in about
/// `room` across.
#[must_use]
pub fn place(heights: &[f32], width: f32, keys: &[(usize, usize)], room: f32) -> Placed {
    let near = Near::of(heights.len(), keys);
    let mut placed = Placed {
        spots: vec![Spot::default(); heights.len()],
        ..Placed::default()
    };
    let mut groups = near.groups();
    let alone: Vec<usize> = groups
        .iter()
        .filter(|group| group.len() == 1)
        .flatten()
        .copied()
        .collect();
    groups.retain(|group| group.len() > 1);
    // The largest first: it is what the schema is about.
    groups.sort_by_key(|group| std::cmp::Reverse(group.len()));

    let mut shelf = Shelf::new(room);
    for group in &groups {
        let columns = near.columns(group, heights);
        let (spots, size) = stand(&columns, &near, heights, width);
        let at = shelf.take(size, APART);
        for (table, spot) in spots {
            set(&mut placed.spots, table, at.x + spot.x, at.y + spot.y);
        }
    }
    if !alone.is_empty() {
        let from = if groups.is_empty() {
            0.
        } else {
            shelf.under(APART)
        };
        placed.alone = (!groups.is_empty()).then_some(from);
        for table in alone {
            let at = shelf.take((width, height(heights, table)), BETWEEN);
            set(&mut placed.spots, table, at.x, at.y);
        }
    }
    placed.width = shelf.widest;
    placed.height = shelf.top + shelf.tallest;
    placed
}

fn set(spots: &mut [Spot], table: usize, x: f32, y: f32) {
    if let Some(spot) = spots.get_mut(table) {
        *spot = Spot { x, y };
    }
}

fn height(heights: &[f32], table: usize) -> f32 {
    heights.get(table).copied().unwrap_or_default()
}

/// Things set side by side, on a new line where the last is full.
struct Shelf {
    room: f32,
    left: f32,
    top: f32,
    tallest: f32,
    widest: f32,
}

impl Shelf {
    const fn new(room: f32) -> Self {
        Self {
            room,
            left: 0.,
            top: 0.,
            tallest: 0.,
            widest: 0.,
        }
    }

    /// Room for something of that size, `gap` from the one before.
    fn take(&mut self, (width, height): (f32, f32), gap: f32) -> Spot {
        if self.left > 0. && self.left + width > self.room {
            self.under(gap);
        }
        let spot = Spot {
            x: self.left,
            y: self.top,
        };
        self.widest = self.widest.max(self.left + width);
        self.left += width + gap;
        self.tallest = self.tallest.max(height);
        spot
    }

    /// A new line, `gap` under the last; where it begins.
    fn under(&mut self, gap: f32) -> f32 {
        self.top += self.tallest + gap;
        self.left = 0.;
        self.tallest = 0.;
        self.top
    }
}

/// Who points to whom, each once and never to itself.
struct Near {
    points_to: Vec<Vec<usize>>,
    pointed_from: Vec<Vec<usize>>,
}

impl Near {
    fn of(tables: usize, keys: &[(usize, usize)]) -> Self {
        let mut near = Self {
            points_to: vec![Vec::new(); tables],
            pointed_from: vec![Vec::new(); tables],
        };
        for &(from, to) in keys {
            if from == to || from >= tables || to >= tables {
                continue;
            }
            if let Some(targets) = near.points_to.get_mut(from)
                && !targets.contains(&to)
            {
                targets.push(to);
                if let Some(holders) = near.pointed_from.get_mut(to) {
                    holders.push(from);
                }
            }
        }
        near
    }

    fn targets(&self, table: usize) -> &[usize] {
        self.points_to.get(table).map_or(&[], Vec::as_slice)
    }

    fn holders(&self, table: usize) -> &[usize] {
        self.pointed_from.get(table).map_or(&[], Vec::as_slice)
    }

    /// Everything `table` is joined to, either way.
    fn joined(&self, table: usize) -> impl Iterator<Item = usize> + '_ {
        let (targets, holders) = (self.targets(table), self.holders(table));
        targets.iter().chain(holders).copied()
    }

    /// The tables that can be reached from each other, together.
    fn groups(&self) -> Vec<Vec<usize>> {
        let mut seen = vec![false; self.points_to.len()];
        let mut groups = Vec::new();
        for first in 0..self.points_to.len() {
            let mut group = Vec::new();
            let mut next = VecDeque::from([first]);
            while let Some(table) = next.pop_front() {
                match seen.get_mut(table) {
                    Some(seen) if !*seen => *seen = true,
                    _ => continue,
                }
                group.push(table);
                next.extend(self.joined(table));
            }
            if !group.is_empty() {
                groups.push(group);
            }
        }
        groups
    }

    /// How many keys are followed from each table before one points
    /// nowhere; a key that comes back round isn't followed.
    fn depths(&self, group: &[usize]) -> Vec<usize> {
        let mut depths: Vec<Option<usize>> = vec![None; self.points_to.len()];
        let mut open = vec![false; self.points_to.len()];
        for &first in group {
            // A table, and how many of its keys were followed: no
            // recursion, as a chain may be as long as the schema.
            let mut path = vec![(first, 0)];
            while let Some(&(table, followed)) = path.last() {
                if depths.get(table).copied().flatten().is_some() {
                    path.pop();
                    continue;
                }
                if let Some(open) = open.get_mut(table) {
                    *open = true;
                }
                if let Some(&target) = self.targets(table).get(followed) {
                    if let Some(last) = path.last_mut() {
                        last.1 += 1;
                    }
                    if !open.get(target).copied().unwrap_or(true) {
                        path.push((target, 0));
                    }
                    continue;
                }
                let depth = self
                    .targets(table)
                    .iter()
                    .filter_map(|&target| depths.get(target).copied().flatten())
                    .map(|depth| depth + 1)
                    .max()
                    .unwrap_or(0);
                if let Some(slot) = depths.get_mut(table) {
                    *slot = Some(depth);
                }
                path.pop();
            }
        }
        depths.into_iter().map(Option::unwrap_or_default).collect()
    }

    /// The same with each table as near as may be to those that point to
    /// it: one only the leftmost points to needn't stand at the far right,
    /// its line under every card between.
    fn nearer(&self, group: &[usize], depths: Vec<usize>) -> Vec<usize> {
        let mut depths = depths;
        let mut order = group.to_vec(); // sorted here
        let depth = |depths: &[usize], table: usize| depths.get(table).copied().unwrap_or(0);
        order.sort_by_key(|&table| std::cmp::Reverse(depth(&depths, table)));
        for table in order {
            let own = depth(&depths, table);
            // A key that comes back round points the other way.
            let holders = self.holders(table).iter().map(|&t| depth(&depths, t));
            let nearest = holders.filter(|&holder| holder > own).min();
            if let (Some(nearest), Some(slot)) = (nearest, depths.get_mut(table)) {
                *slot = nearest - 1;
            }
        }
        depths
    }

    /// The group's columns from left to right, each in an order that
    /// crosses few lines.
    fn columns(&self, group: &[usize], heights: &[f32]) -> Vec<Vec<usize>> {
        let depths = self.nearer(group, self.depths(group));
        let depth = |table: usize| depths.get(table).copied().unwrap_or_default();
        let deepest = group.iter().map(|&table| depth(table)).max().unwrap_or(0);
        let mut columns: Vec<Vec<usize>> = (0..=deepest)
            .rev()
            .map(|at| {
                let tables = group.iter().copied();
                tables.filter(|&table| depth(table) == at).collect()
            })
            .collect();
        for sweep in 0..SWEEPS {
            let mut order = vec![0_f32; self.points_to.len()];
            let forth = sweep % 2 == 0;
            let count = columns.len();
            number(&columns, &mut order);
            for step in 0..count {
                let at = if forth { step } else { count - 1 - step };
                if let Some(column) = columns.get_mut(at) {
                    self.sort(column, &order, forth);
                    number(std::slice::from_ref(column), &mut order);
                }
            }
        }
        let area: f32 = group.iter().map(|&t| height(heights, t) + BETWEEN).sum();
        let tall = TALL.max((area * 240.).sqrt());
        columns
            .into_iter()
            .flat_map(|column| split(column, heights, tall))
            .collect()
    }

    /// Puts a column in the order of what each is joined to on the side
    /// just put in order.
    fn sort(&self, column: &mut [usize], order: &[f32], forth: bool) {
        let middle = |table: usize| {
            let joined = if forth {
                self.holders(table)
            } else {
                self.targets(table)
            };
            let places = joined.iter().filter_map(|&t| order.get(t));
            let own = order.get(table).copied().unwrap_or_default();
            mean(places.copied()).unwrap_or(own)
        };
        column.sort_by(|&a, &b| middle(a).total_cmp(&middle(b)));
    }
}

/// Notes how far down its column each table is, from 0 to 1.
fn number(columns: &[Vec<usize>], order: &mut [f32]) {
    for column in columns {
        let mut share = 0.5;
        let step = 1. / column.iter().fold(0., |count, _| count + 1.);
        for &table in column {
            if let Some(slot) = order.get_mut(table) {
                *slot = share * step;
            }
            share += 1.;
        }
    }
}

fn mean(values: impl Iterator<Item = f32>) -> Option<f32> {
    let (sum, count) = values.fold((0., 0.), |(sum, count), v| (sum + v, count + 1.));
    (count > 0.).then(|| sum / count)
}

/// A column no taller than `tall`: several where it would be.
fn split(column: Vec<usize>, heights: &[f32], tall: f32) -> Vec<Vec<usize>> {
    let mut parts: Vec<Vec<usize>> = Vec::new();
    let mut filled = 0.;
    for table in column {
        let takes = height(heights, table) + BETWEEN;
        match parts.last_mut() {
            Some(part) if filled + takes <= tall => {
                part.push(table);
                filled += takes;
            }
            _ => {
                parts.push(vec![table]);
                filled = takes;
            }
        }
    }
    parts
}

type Stood = (Vec<(usize, Spot)>, (f32, f32));

/// Each table of `columns` as near as may be to the height of what it is
/// joined to, and the room they take together.
fn stand(columns: &[Vec<usize>], near: &Near, heights: &[f32], width: f32) -> Stood {
    let mut tops: Vec<Option<f32>> = vec![None; heights.len()];
    let centre = |tops: &[Option<f32>], table: usize| {
        let top = tops.get(table).copied().flatten()?;
        Some(top + height(heights, table) / 2.)
    };
    for sweep in 0..SWEEPS {
        let count = columns.len();
        for step in 0..count {
            let at = if sweep % 2 == 0 {
                step
            } else {
                count - 1 - step
            };
            let Some(column) = columns.get(at) else {
                continue;
            };
            let wanted: Vec<Option<f32>> = column
                .iter()
                .map(|&table| {
                    let centres = near.joined(table).filter_map(|t| centre(&tops, t));
                    mean(centres).map(|middle| middle - height(heights, table) / 2.)
                })
                .collect();
            for (&table, top) in column.iter().zip(settle(column, &wanted, heights)) {
                if let Some(slot) = tops.get_mut(table) {
                    *slot = Some(top);
                }
            }
        }
    }
    let top = |table: usize| tops.get(table).copied().flatten().unwrap_or_default();
    let every = || columns.iter().flatten().copied();
    let highest = every().map(top).fold(f32::INFINITY, f32::min);
    let lowest = every()
        .map(|table| top(table) + height(heights, table))
        .fold(f32::NEG_INFINITY, f32::max);
    let mut left = 0.;
    let mut spots = Vec::new();
    for column in columns {
        spots.extend(column.iter().map(|&table| {
            let spot = Spot {
                x: left,
                y: top(table) - highest,
            };
            (table, spot)
        }));
        left += width + ACROSS;
    }
    (spots, (left - ACROSS, lowest - highest))
}

/// The tops of a column's cards in their order, none over another, each
/// near where it is wanted.
fn settle(column: &[usize], wanted: &[Option<f32>], heights: &[f32]) -> Vec<f32> {
    let mut under = f32::NEG_INFINITY;
    let mut tops: Vec<f32> = Vec::with_capacity(column.len());
    for (&table, wanted) in column.iter().zip(wanted) {
        let free = if under.is_finite() { under } else { 0. };
        let top = wanted.unwrap_or(free).max(under);
        under = top + height(heights, table) + BETWEEN;
        tops.push(top);
    }
    // Pushed down by the ones above, the whole column goes back up.
    let off = tops
        .iter()
        .zip(wanted)
        .filter_map(|(top, wanted)| Some(top - (*wanted)?));
    let off = mean(off).unwrap_or_default();
    tops.iter().map(|top| top - off).collect()
}

/// A card's place and size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    pub at: Spot,
    pub width: f32,
    pub height: f32,
}

/// A key's line: where it leaves and arrives, and what it bends towards
/// on its way from and to each.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub from: Spot,
    pub from_bend: Spot,
    pub to_bend: Spot,
    pub to: Spot,
}

/// The line from `from_y` down one card to `to_y` down the other: out of
/// the side that faces it, and round where neither does.
#[must_use]
pub fn line((from, from_y): (Card, f32), (to, to_y): (Card, f32)) -> Line {
    let right = |card: Card| card.at.x + card.width;
    let (start, end, out, back) = if right(from) <= to.at.x {
        (right(from), to.at.x, 1., -1.)
    } else if right(to) <= from.at.x {
        (from.at.x, right(to), -1., 1.)
    } else {
        (right(from), right(to), 1., 1.)
    };
    let bend = ((end - start).abs() / 2.).clamp(ACROSS / 2., 3. * ACROSS);
    let (from_y, to_y) = (from.at.y + from_y, to.at.y + to_y);
    let spot = |x, y| Spot { x, y };
    Line {
        from: spot(start, from_y),
        from_bend: spot(start + out * bend, from_y),
        to_bend: spot(end + back * bend, to_y),
        to: spot(end, to_y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: f32 = 200.;

    fn over(placed: &Placed, heights: &[f32]) -> bool {
        let cards: Vec<_> = placed.spots.iter().zip(heights).collect();
        cards.iter().enumerate().any(|(at, (a, a_tall))| {
            cards.iter().skip(at + 1).any(|(b, b_tall)| {
                a.x < b.x + WIDE && b.x < a.x + WIDE && a.y < b.y + **b_tall && b.y < a.y + **a_tall
            })
        })
    }

    #[test]
    fn a_table_stands_left_of_what_its_keys_point_to() {
        // lines -> orders -> customers, lines -> products
        let keys = [(0, 1), (1, 2), (0, 3)];
        let heights = [80., 60., 60., 40.];
        let placed = place(&heights, WIDE, &keys, 1_000.);
        for (from, to) in keys {
            assert!(placed.spots[from].x < placed.spots[to].x, "{placed:?}");
        }
        assert!(!over(&placed, &heights));
        assert_eq!(placed.alone, None);
    }

    #[test]
    fn a_table_stands_beside_the_one_that_points_to_it() {
        // orders -> customers -> people -> countries, orders -> coupons
        let placed = place(&[50.; 5], WIDE, &[(0, 1), (1, 2), (2, 3), (0, 4)], 2_000.);
        assert_eq!(placed.spots[4].x, placed.spots[1].x);
        assert!(placed.spots[3].x > placed.spots[2].x);
    }

    #[test]
    fn keys_that_go_round_and_one_to_itself_still_place_every_table() {
        let keys = [(0, 1), (1, 2), (2, 0), (1, 1), (2, 1)];
        let heights = [50.; 3];
        let placed = place(&heights, WIDE, &keys, 1_000.);
        assert!(!over(&placed, &heights));
        assert!(placed.spots.iter().all(|spot| spot.x >= 0. && spot.y >= 0.));
    }

    #[test]
    fn tables_joined_to_none_stand_in_rows_under_the_rest() {
        let heights = [50.; 8];
        let placed = place(&heights, WIDE, &[(0, 1)], 700.);
        let from = placed.alone.unwrap();
        assert!(placed.spots[2..].iter().all(|spot| spot.y >= from));
        assert!(placed.spots[..2].iter().all(|spot| spot.y + 50. < from));
        assert_eq!(placed.spots[2].y, placed.spots[4].y);
        assert!(placed.spots[5].y > placed.spots[4].y, "{placed:?}");
        assert!(!over(&placed, &heights));
        // With nothing joined there is nothing to stand under.
        assert_eq!(place(&heights, WIDE, &[], 700.).alone, None);
    }

    #[test]
    fn lines_that_need_not_cross_do_not() {
        // Two tables point at each of two, given the other way round.
        let keys = [(0, 5), (1, 4), (2, 5), (3, 4), (0, 4)];
        let placed = place(&[50.; 6], WIDE, &keys, 1_000.);
        let y = |t: usize| placed.spots[t].y;
        let above = y(5) < y(4);
        assert_eq!(y(2) < y(1), above);
        assert_eq!(y(2) < y(3), above);
    }

    #[test]
    fn a_hub_of_a_hundred_is_no_tower() {
        let keys: Vec<_> = (1..=100).map(|table| (table, 0)).collect();
        let heights = [60.; 101];
        let placed = place(&heights, WIDE, &keys, 1_200.);
        assert!(!over(&placed, &heights));
        assert!(
            placed.height < 3. * placed.width,
            "{} by {}",
            placed.width,
            placed.height
        );
    }

    #[test]
    fn a_large_schema_is_placed_at_once() {
        let keys: Vec<_> = (1..2_000)
            .map(|t| (t, t / 3))
            .chain((9..1_999).map(|t| (t, t + 1)))
            .collect();
        let heights = vec![60.; 2_000];
        let began = std::time::Instant::now();
        let placed = place(&heights, WIDE, &keys, 2_000.);
        assert_eq!(placed.spots.len(), 2_000);
        assert!(began.elapsed().as_secs() < 2, "{:?}", began.elapsed());
    }

    #[test]
    fn a_line_leaves_by_the_side_that_faces_the_other() {
        let card = |x| Card {
            at: Spot { x, y: 0. },
            width: WIDE,
            height: 60.,
        };
        let across = line((card(0.), 10.), (card(400.), 20.));
        assert_eq!((across.from.x, across.to.x), (200., 400.));
        let back = line((card(400.), 10.), (card(0.), 20.));
        assert_eq!((back.from.x, back.to.x), (400., 200.));
        let round = line((card(0.), 10.), (card(20.), 20.));
        assert!(round.from_bend.x > round.from.x && round.to_bend.x > round.to.x);
    }
}
