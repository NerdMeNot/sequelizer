//! A pivot table: the rows of an answer told apart by two things or more,
//! one of them turned to run across. Worked out from the rows already
//! read; nothing is asked of the server. Totals are said only of figures
//! that add up, of rows that are all here.

use std::collections::HashMap;

use super::{Holds, Rows};

/// The most values that run across.
const ACROSS: usize = 60;
/// A stretch of time runs across up to this long: a month of days.
const TIMES: usize = 31;
/// The most figures at each crossing.
const FIGURES: usize = 6;

/// How a pivot table is turned, as the person set it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Turn {
    /// The column whose values run across; the one that suits it best
    /// while none is picked, or while the rows no longer have it.
    pub across: Option<Box<str>>,
    /// The largest totals first, not as they were read.
    pub largest_first: bool,
    /// The larger a figure, the deeper its ground.
    pub shaded: bool,
}

impl Turn {
    /// As it is kept in Sequelizer's file; empty for one nobody set.
    #[must_use]
    pub fn as_text(&self) -> String {
        let flags = [
            self.largest_first.then_some("largest"),
            self.shaded.then_some("shaded"),
        ];
        let across = self.across.as_ref().map(|name| format!("across {name}"));
        // The name goes last: it may hold anything.
        let words = flags.into_iter().flatten().map(str::to_owned);
        words.chain(across).collect::<Vec<_>>().join("\n")
    }

    #[must_use]
    pub fn of_text(text: &str) -> Self {
        text.lines().fold(Self::default(), |turn, line| match line {
            "largest" => Self {
                largest_first: true,
                ..turn
            },
            "shaded" => Self {
                shaded: true,
                ..turn
            },
            line => match line.strip_prefix("across ") {
                Some(name) => Self {
                    across: Some(name.into()),
                    ..turn
                },
                None => turn, // a newer build's
            },
        })
    }
}

/// A figure where two things cross: the row it was read from, and its
/// value. Neither where no row has both.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Cell {
    pub row: Option<usize>,
    pub value: Option<f64>,
}

/// A line of a pivot table.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Its value in each of the columns down the side; a total of several
    /// lines has only their first.
    pub names: Vec<Option<Box<str>>>,
    /// The first of those with its first name.
    pub leads: bool,
    /// It is what the lines with its first name add up to.
    pub sums: bool,
    /// Each value across in turn, with its figures side by side.
    pub cells: Vec<Cell>,
    /// What each figure adds up to along it.
    pub totals: Vec<Option<f64>>,
}

/// What the lines add up to.
#[derive(Debug, Clone, PartialEq)]
pub struct Foot {
    /// Each value across in turn, with its figures side by side.
    pub columns: Vec<Option<f64>>,
    /// All of each figure.
    pub whole: Vec<Option<f64>>,
}

/// An answer's rows, turned.
#[derive(Debug, Clone, PartialEq)]
pub struct Pivot {
    /// The columns down the side, the one across, and the figures: places
    /// among the answer's own.
    pub down: Vec<usize>,
    pub across: usize,
    pub figures: Vec<usize>,
    /// The values across, each with a row that has it.
    pub heads: Vec<(Option<Box<str>>, usize)>,
    pub lines: Vec<Line>,
    /// The line under them all; `None` where no figure adds up.
    pub foot: Option<Foot>,
    /// The largest of each figure, for how deep its ground is.
    pub most: Vec<f64>,
}

impl<R: AsRef<[Option<Box<str>>]>> Rows<'_, R> {
    /// The columns that could run across: more than one value, few enough
    /// to be read side by side.
    #[must_use]
    pub fn may_run_across(&self) -> Vec<usize> {
        let names = self.names();
        if names.len() < 2 {
            return Vec::new();
        }
        let few = |at: &usize| (2..=ACROSS).contains(&self.different(*at).len());
        names.into_iter().filter(few).collect()
    }

    fn names(&self) -> Vec<usize> {
        let mut names = self.of(Holds::Time);
        names.extend(self.of(Holds::Words));
        names.sort_unstable();
        names
    }

    /// A column's different values, NULL last.
    fn different(&self, at: usize) -> Vec<Option<Box<str>>> {
        let any = (0..self.rows.len()).any(|row| self.cell(row, at).is_none());
        let none = any.then_some(None);
        let known = self.distinct(at).into_iter().map(Some);
        known.chain(none).collect()
    }

    /// The column that runs across where nobody picked one: a time that
    /// isn't too long, else the one with the fewest values, the later of
    /// two alike.
    fn suits_across(&self) -> Option<usize> {
        let may = self.may_run_across();
        let values = |at: usize| self.different(at).len();
        let time = may
            .iter()
            .copied()
            .find(|at| self.holds(*at) == Holds::Time && values(*at) <= TIMES);
        time.or_else(|| may.into_iter().rev().min_by_key(|at| values(*at)))
    }

    /// Whether the rows can be turned: two names or more, a figure, each
    /// crossing read once, and fewer lines than rows.
    #[must_use]
    pub fn turns(&self) -> bool {
        self.pivot(&Turn::default(), &[]).is_some()
    }

    /// Every row put where its names cross; `None` where two are at one
    /// place.
    fn crossings(&self, across: usize, down: &[usize], figures: &[usize]) -> Option<Crossed> {
        let heads = self.different(across);
        let place: HashMap<Option<&str>, usize> = heads
            .iter()
            .enumerate()
            .map(|(at, head)| (head.as_deref(), at))
            .collect();
        // Each name's place in its column's order, so lines go by the
        // first, then the second.
        let orders: Vec<Vec<Option<Box<str>>>> =
            down.iter().map(|at| self.different(*at)).collect();
        let ranks: Vec<HashMap<Option<&str>, usize>> = orders
            .iter()
            .map(|order| {
                order
                    .iter()
                    .enumerate()
                    .map(|(at, name)| (name.as_deref(), at))
                    .collect()
            })
            .collect();
        let wide = heads.len() * figures.len();
        let mut lines: HashMap<Vec<usize>, Vec<Cell>> = HashMap::new();
        let mut seen: Vec<Option<usize>> = vec![None; heads.len()];
        for row in 0..self.rows.len() {
            let at = *place.get(&self.cell(row, across))?;
            let ranked = down.iter().zip(&ranks);
            let key: Option<Vec<usize>> = ranked
                .map(|(column, rank)| rank.get(&self.cell(row, *column)).copied())
                .collect();
            let cells = lines
                .entry(key?)
                .or_insert_with(|| vec![Cell::default(); wide]);
            for (nth, figure) in figures.iter().enumerate() {
                let slot = cells.get_mut(at * figures.len() + nth)?;
                if slot.row.is_some() {
                    return None; // two rows cross at one place
                }
                *slot = Cell {
                    row: Some(row),
                    value: self.cell(row, *figure).and_then(super::number),
                };
            }
            seen.get_mut(at)?.get_or_insert(row);
        }
        let heads: Vec<(Option<Box<str>>, usize)> = heads
            .into_iter()
            .zip(seen)
            .filter_map(|(head, row)| Some((head, row?)))
            .collect();
        Some(Crossed {
            heads,
            orders,
            lines,
        })
    }

    /// The rows turned as `turn` says. `adds` is which columns add up,
    /// none of them where these rows aren't all there are.
    #[must_use]
    pub fn pivot(&self, turn: &Turn, adds: &[bool]) -> Option<Pivot> {
        let figures = self.of(Holds::Number);
        if figures.is_empty() || figures.len() > FIGURES {
            return None;
        }
        let picked = turn.across.as_ref().and_then(|name| {
            let mut may = self.may_run_across().into_iter();
            may.find(|at| self.columns.get(*at) == Some(name))
        });
        let across = picked.or_else(|| self.suits_across())?;
        let down: Vec<usize> = self
            .names()
            .into_iter()
            .filter(|at| *at != across)
            .collect();
        let Crossed {
            heads,
            orders,
            lines,
        } = self.crossings(across, &down, &figures)?;
        if lines.len() >= self.rows.len() {
            return None;
        }
        let adds: Vec<bool> = figures
            .iter()
            .map(|at| adds.get(*at).copied().unwrap_or(false))
            .collect();
        let wide = heads.len() * figures.len();
        let mut keyed: Vec<(Vec<usize>, Vec<Cell>)> = lines.into_iter().collect();
        keyed.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        let grouped = down.len() > 1;
        let mut groups: Vec<Vec<Line>> = Vec::new();
        let mut last = None;
        for (key, cells) in keyed {
            let first = key.first().copied();
            let names = key.iter().zip(&orders);
            let line = Line {
                names: names.map(|(at, order)| order.get(*at)?.clone()).collect(), // the line's own
                leads: false,
                sums: false,
                totals: along(&cells, &adds),
                cells,
            };
            match groups.last_mut().filter(|_| grouped && last == first) {
                Some(group) => group.push(line),
                None => groups.push(vec![line]),
            }
            last = first;
        }
        if turn.largest_first {
            for group in &mut groups {
                group.sort_by(|a, b| size(b).total_cmp(&size(a)));
            }
            let whole = |group: &[Line]| group.iter().map(size).sum::<f64>();
            groups.sort_by(|a, b| whole(b).total_cmp(&whole(a)));
        }
        let each: Vec<&Line> = groups.iter().flatten().collect();
        let foot = (adds.contains(&true) && each.len() > 1).then(|| {
            let columns = added(each.iter().copied(), &adds, wide);
            let whole = along(&columns, &adds);
            Foot {
                columns: columns.iter().map(|cell| cell.value).collect(),
                whole,
            }
        });
        let most = most(&each, figures.len());
        let lines = groups
            .into_iter()
            .flat_map(|group| headed(group, &adds, (grouped, wide)))
            .collect();
        Some(Pivot {
            down,
            across,
            figures,
            heads,
            lines,
            foot,
            most,
        })
    }
}

/// The rows by where they cross.
struct Crossed {
    /// The values across, each with a row that has it.
    heads: Vec<(Option<Box<str>>, usize)>,
    /// Each column down the side, its values in their order.
    orders: Vec<Vec<Option<Box<str>>>>,
    /// Each line, by its names' places in those.
    lines: HashMap<Vec<usize>, Vec<Cell>>,
}

/// The largest of each figure, by its size.
fn most(lines: &[&Line], figures: usize) -> Vec<f64> {
    lines.iter().fold(vec![0.; figures], |mut most, line| {
        for (at, cell) in line.cells.iter().enumerate() {
            if let (Some(most), Some(value)) = (most.get_mut(at % figures), cell.value) {
                *most = f64::max(*most, value.abs());
            }
        }
        most
    })
}

/// A group's lines, the first of them marked, and what they add up to over
/// them where there are several.
fn headed(mut group: Vec<Line>, adds: &[bool], (grouped, wide): (bool, usize)) -> Vec<Line> {
    if let Some(first) = group.first_mut() {
        first.leads = true;
    }
    if !grouped || group.len() < 2 || !adds.contains(&true) {
        return group;
    }
    let cells = added(group.iter(), adds, wide);
    let sum = Line {
        names: group
            .first()
            .and_then(|line| line.names.first())
            .cloned() // the group's name, on a line of its own
            .into_iter()
            .collect(),
        leads: true,
        sums: true,
        totals: along(&cells, adds),
        cells,
    };
    if let Some(first) = group.first_mut() {
        first.leads = false;
    }
    std::iter::once(sum).chain(group).collect()
}

/// What each figure adds up to along `cells`.
fn along(cells: &[Cell], adds: &[bool]) -> Vec<Option<f64>> {
    let figures = adds.len().max(1);
    adds.iter()
        .enumerate()
        .map(|(nth, adds)| {
            let values = cells.iter().skip(nth).step_by(figures);
            let values = values.filter_map(|cell| cell.value);
            adds.then(|| values.reduce(|a, b| a + b)).flatten()
        })
        .collect()
}

/// What each column adds up to over `lines`.
fn added<'l>(lines: impl Iterator<Item = &'l Line>, adds: &[bool], wide: usize) -> Vec<Cell> {
    lines.fold(vec![Cell::default(); wide], |mut sums, line| {
        for (at, (sum, cell)) in sums.iter_mut().zip(&line.cells).enumerate() {
            let adds = adds.get(at % adds.len().max(1)) == Some(&true);
            if let Some(value) = cell.value.filter(|_| adds) {
                sum.value = Some(sum.value.unwrap_or(0.) + value);
            }
        }
        sums
    })
}

/// How large a line is: its first figure's total, or on average where
/// that doesn't add up.
fn size(line: &Line) -> f64 {
    if let Some(total) = line.totals.first().copied().flatten() {
        return total;
    }
    let figures = line.totals.len().max(1);
    let values = line.cells.iter().step_by(figures);
    let (sum, many) = values
        .filter_map(|cell| cell.value)
        .fold((0., 0.), |(sum, many), value| (sum + value, many + 1.));
    if many > 0. { sum / many } else { f64::MIN }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::{Chart, Row};

    fn turned(columns: &[&str], rows: &[&[&str]], turn: &Turn, adds: &[bool]) -> Option<Pivot> {
        let (columns, rows) = kept(columns, rows);
        Rows::new(&columns, &rows).pivot(turn, adds)
    }

    fn kept(columns: &[&str], rows: &[&[&str]]) -> (Vec<Box<str>>, Vec<Row>) {
        let cell = |cell: &&str| (*cell != "∅").then(|| Box::from(*cell));
        let rows = rows.iter().map(|row| row.iter().map(cell).collect());
        (
            columns.iter().map(|name| (*name).into()).collect(),
            rows.collect(),
        )
    }

    const BY: &[&str] = &["carrier", "month", "flights", "delay"];
    const ROWS: &[&[&str]] = &[
        &["UA", "2013-01-01", "10", "2.5"],
        &["AA", "2013-02-01", "7", "1"],
        &["UA", "2013-02-01", "20", "4.5"],
        &["∅", "2013-01-01", "1", "9"],
        &["AA", "2013-01-01", "30", "3"],
    ];
    const ADDS: &[bool] = &[false, false, true, false];

    fn values(cells: &[Cell]) -> Vec<Option<f64>> {
        cells.iter().map(|cell| cell.value).collect()
    }

    #[test]
    fn a_time_runs_across_and_only_what_adds_up_is_added() {
        let pivot = turned(BY, ROWS, &Turn::default(), ADDS).unwrap();
        assert_eq!(
            (pivot.across, &*pivot.down, &*pivot.figures),
            (1, &[0][..], &[2, 3][..])
        );
        let heads: Vec<&str> = pivot
            .heads
            .iter()
            .map(|(h, _)| h.as_deref().unwrap())
            .collect();
        assert_eq!(heads, ["2013-01-01", "2013-02-01"]);
        // As they were read, a row without a name last.
        let names: Vec<Option<&str>> = pivot.lines.iter().map(|l| l.names[0].as_deref()).collect();
        assert_eq!(names, [Some("UA"), Some("AA"), None]);
        assert_eq!(
            values(&pivot.lines[0].cells),
            [Some(10.), Some(2.5), Some(20.), Some(4.5)]
        );
        assert_eq!(
            pivot.lines[0].totals,
            [Some(30.), None],
            "delays don't add up"
        );
        assert_eq!(pivot.lines[2].cells[2], Cell::default());
        let Foot { columns, whole } = pivot.foot.unwrap();
        assert_eq!(columns, [Some(41.), None, Some(27.), None]);
        assert_eq!(whole, [Some(68.), None]);
        assert_eq!(pivot.most, [30., 9.]);
        // A press knows the row a figure was read from.
        assert_eq!(pivot.lines[1].cells[0].row, Some(4));
    }

    #[test]
    fn it_turns_the_other_way_and_the_largest_first() {
        let turn = Turn {
            across: Some("carrier".into()),
            largest_first: true,
            ..Turn::default()
        };
        let pivot = turned(BY, ROWS, &turn, ADDS).unwrap();
        assert_eq!(pivot.across, 0);
        let months: Vec<&str> = pivot
            .lines
            .iter()
            .map(|l| l.names[0].as_deref().unwrap())
            .collect();
        assert_eq!(months, ["2013-01-01", "2013-02-01"], "41 before 27");
        // A column these rows no longer have: as if none was picked.
        let gone = Turn {
            across: Some("origin".into()),
            ..Turn::default()
        };
        assert_eq!(turned(BY, ROWS, &gone, ADDS).unwrap().across, 1);
        // Not all the rows are here: nothing is said of the whole.
        assert_eq!(turned(BY, ROWS, &Turn::default(), &[]).unwrap().foot, None);
    }

    #[test]
    fn two_names_down_the_side_have_a_total_each() {
        let columns = &["region", "country", "kind", "orders"];
        let rows: &[&[&str]] = &[
            &["North", "NO", "web", "1"],
            &["North", "SE", "web", "2"],
            &["South", "IT", "shop", "4"],
            &["North", "NO", "shop", "8"],
        ];
        let turn = Turn {
            across: Some("kind".into()),
            ..Turn::default()
        };
        let pivot = turned(columns, rows, &turn, &[false, false, false, true]).unwrap();
        let said: Vec<(bool, bool, usize, Option<f64>)> = pivot
            .lines
            .iter()
            .map(|line| (line.sums, line.leads, line.names.len(), line.totals[0]))
            .collect();
        assert_eq!(
            said,
            [
                (true, true, 1, Some(11.)),
                (false, false, 2, Some(9.)),
                (false, false, 2, Some(2.)),
                // Alone, it is its own total.
                (false, true, 2, Some(4.)),
            ]
        );
    }

    #[test]
    fn rows_that_dont_cross_arent_turned() {
        let alone: &[&[&str]] = &[&["a", "x", "1"], &["b", "y", "2"], &["c", "z", "3"]];
        let names = &["one", "two", "n"];
        assert_eq!(turned(names, alone, &Turn::default(), &[]), None);
        let twice: &[&[&str]] = &[&["a", "x", "1"], &["a", "x", "2"], &["a", "y", "3"]];
        assert_eq!(turned(names, twice, &Turn::default(), &[]), None);
        let (columns, rows) = kept(&["name", "n"], &[&["a", "1"], &["b", "2"]]);
        let read = Rows::new(&columns, &rows);
        assert!(!read.fits(Chart::Pivot) && read.may_run_across().is_empty());
    }

    #[test]
    fn how_it_is_turned_is_kept_as_text() {
        let turn = Turn {
            across: Some("a\u{2009}b, across".into()),
            largest_first: true,
            shaded: true,
        };
        assert_eq!(Turn::of_text(&turn.as_text()), turn);
        assert_eq!(Turn::default().as_text(), "");
        assert_eq!(
            Turn::of_text("tilted\nshaded"),
            Turn {
                shaded: true,
                ..Turn::default()
            }
        );
    }
}
