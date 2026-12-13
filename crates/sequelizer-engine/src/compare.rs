//! The same table read from two places (two environments of one
//! database), set side by side: the columns one has and the other lacks
//! or types differently, and the newest rows matched by key, each cell
//! that differs marked. No IO: the two reads come in from the drivers.

use std::cmp::Ordering;

/// A column as one place has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: Box<str>,
    /// As the engine writes it: `bigint`, `character varying(20)`.
    pub type_name: Box<str>,
}

/// How a column differs between the two places.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Differs {
    /// Only the left place has it, of this type.
    OnlyLeft(Box<str>),
    /// Only the right place has it, of this type.
    OnlyRight(Box<str>),
    /// Both have it, of different types.
    Type { left: Box<str>, right: Box<str> },
}

/// A column the comparison shows: where each place has it among its own
/// columns, if it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub name: Box<str>,
    pub left: Option<usize>,
    pub right: Option<usize>,
}

/// The two places' columns compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Columns {
    /// Every column either has: the left's in its order, then those only
    /// the right has, in the right's.
    pub shown: Vec<Shown>,
    /// Those that differ, in `shown`'s order.
    pub differ: Vec<(Box<str>, Differs)>,
    /// How many are the same on both, by name and type.
    pub matching: usize,
}

/// Compares two places' columns by name.
#[must_use]
pub fn columns(left: &[Column], right: &[Column]) -> Columns {
    let at = |columns: &[Column], name: &str| columns.iter().position(|c| *c.name == *name);
    let shown: Vec<Shown> = left
        .iter()
        .enumerate()
        .map(|(i, c)| Shown {
            // The comparison's own copy of the name.
            name: c.name.clone(),
            left: Some(i),
            right: at(right, &c.name),
        })
        .chain(
            right
                .iter()
                .enumerate()
                .filter(|(_, c)| at(left, &c.name).is_none())
                .map(|(i, c)| Shown {
                    // The comparison's own copy of the name.
                    name: c.name.clone(),
                    left: None,
                    right: Some(i),
                }),
        )
        .collect();
    let differ: Vec<(Box<str>, Differs)> = shown
        .iter()
        .filter_map(|s| {
            let left = s.left.and_then(|i| left.get(i));
            let right = s.right.and_then(|i| right.get(i));
            // Copies: the difference outlives both reads.
            let differs = match (left, right) {
                (Some(l), Some(r)) if l.type_name == r.type_name => return None,
                (Some(l), Some(r)) => Differs::Type {
                    left: l.type_name.clone(),
                    right: r.type_name.clone(),
                },
                (Some(l), None) => Differs::OnlyLeft(l.type_name.clone()),
                (None, Some(r)) => Differs::OnlyRight(r.type_name.clone()),
                (None, None) => return None,
            };
            Some((s.name.clone(), differs))
        })
        .collect();
    let matching = shown.len() - differ.len();
    Columns {
        shown,
        differ,
        matching,
    }
}

/// One row as a place read it: its key's values, and its cells in that
/// place's column order (`None` for null). A value cut short on the
/// server compares by what was read of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub key: Box<[Box<str>]>,
    pub cells: Box<[Option<Box<str>>]>,
}

/// One line of the comparison: the row each place has under one key (an
/// index into its rows), and for each shown column whether the two differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub left: Option<usize>,
    pub right: Option<usize>,
    pub differs: Box<[bool]>,
}

impl Line {
    /// Whether only one place has the row.
    #[must_use]
    pub const fn one_side(&self) -> bool {
        self.left.is_none() || self.right.is_none()
    }

    /// Whether both have it with some value different.
    #[must_use]
    pub fn differs(&self) -> bool {
        !self.one_side() && self.differs.iter().any(|d| *d)
    }
}

/// How a key's column orders: numbers by value, anything else by
/// its text's bytes (read with the "C" collation, so the server's order
/// is the same).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrder {
    Number,
    Bytes,
}

impl KeyOrder {
    /// How a key column of `type_name` (as the engine writes it) orders.
    #[must_use]
    pub fn of(type_name: &str) -> Self {
        match type_name {
            "smallint" | "integer" | "bigint" | "real" | "double precision" => Self::Number,
            numeric if numeric.starts_with("numeric") => Self::Number,
            _ => Self::Bytes,
        }
    }
}

/// For each shown column, whether `l` and `r` differ in it.
fn differs(columns: &Columns, l: &Row, r: &Row) -> Box<[bool]> {
    columns
        .shown
        .iter()
        .map(|s| match (s.left, s.right) {
            (Some(a), Some(b)) => l.cells.get(a) != r.cells.get(b),
            _ => false,
        })
        .collect()
}

/// Sets two places' rows side by side in the order each returned them (a
/// query's result, which has no key to match by): the first `count`.
#[must_use]
pub fn rows_in_order(columns: &Columns, left: &[Row], right: &[Row], count: usize) -> Vec<Line> {
    let none: Box<[bool]> = vec![false; columns.shown.len()].into();
    (0..left.len().max(right.len()).min(count))
        .map(|at| match (left.get(at), right.get(at)) {
            (Some(l), Some(r)) => Line {
                left: Some(at),
                right: Some(at),
                differs: differs(columns, l, r),
            },
            (l, r) => Line {
                left: l.map(|_| at),
                right: r.map(|_| at),
                // Copied: one per line.
                differs: none.clone(),
            },
        })
        .collect()
}

/// Lines up two places' newest rows by key, newest first: the `count`
/// newest keys either has. Each list must be its place's newest rows in
/// `order` (newest first, at least `count` unless the table has fewer),
/// so a key one list lacks is one that place lacks: every key kept is at
/// least as new as the oldest of both lists.
#[must_use]
pub fn rows(
    columns: &Columns,
    left: &[Row],
    right: &[Row],
    count: usize,
    order: &[KeyOrder],
) -> Vec<Line> {
    let none: Box<[bool]> = vec![false; columns.shown.len()].into();
    let mut lines = Vec::with_capacity(count);
    let (mut i, mut j) = (0, 0);
    while lines.len() < count {
        let line = match (left.get(i), right.get(j)) {
            (Some(l), Some(r)) => match key_order(&l.key, &r.key, order) {
                Ordering::Greater => Line {
                    left: Some(i),
                    right: None,
                    differs: none.clone(),
                },
                Ordering::Less => Line {
                    left: None,
                    right: Some(j),
                    differs: none.clone(),
                },
                Ordering::Equal => Line {
                    left: Some(i),
                    right: Some(j),
                    differs: differs(columns, l, r),
                },
            },
            (Some(_), None) => Line {
                left: Some(i),
                right: None,
                differs: none.clone(),
            },
            (None, Some(_)) => Line {
                left: None,
                right: Some(j),
                differs: none.clone(),
            },
            (None, None) => break,
        };
        i += usize::from(line.left.is_some());
        j += usize::from(line.right.is_some());
        lines.push(line);
    }
    lines
}

/// How the lines compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tally {
    pub only_left: usize,
    pub only_right: usize,
    pub differ: usize,
    pub same: usize,
}

/// Counts the lines on each side only, that differ, and that match.
#[must_use]
pub fn tally(lines: &[Line]) -> Tally {
    lines
        .iter()
        .fold(Tally::default(), |tally, line| match line {
            Line { right: None, .. } => Tally {
                only_left: tally.only_left + 1,
                ..tally
            },
            Line { left: None, .. } => Tally {
                only_right: tally.only_right + 1,
                ..tally
            },
            line if line.differs() => Tally {
                differ: tally.differ + 1,
                ..tally
            },
            _ => Tally {
                same: tally.same + 1,
                ..tally
            },
        })
}

/// Orders two keys as the server orders them when read as
/// [`KeyOrder`] says, one column after another. A column `order` doesn't
/// cover orders by its bytes.
#[must_use]
pub fn key_order(a: &[Box<str>], b: &[Box<str>], order: &[KeyOrder]) -> Ordering {
    a.iter()
        .zip(b)
        .enumerate()
        .map(|(at, (a, b))| {
            let bytes = || a.as_bytes().cmp(b.as_bytes());
            if order.get(at) != Some(&KeyOrder::Number) {
                return bytes();
            }
            // Whole numbers exactly; others (numeric's 10.5) as floats.
            match (a.parse::<i128>(), b.parse::<i128>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                _ => match (a.parse::<f64>(), b.parse::<f64>()) {
                    (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or_else(bytes),
                    _ => bytes(),
                },
            }
        })
        .find(|o| o.is_ne())
        .unwrap_or_else(|| a.len().cmp(&b.len()))
}
