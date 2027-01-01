//! Whether two queries for one question came to the same answer, told
//! from their rows alone: two tries of a cheaper model are believed where
//! they do. The columns' names, their order and the rows' order don't
//! matter, nor one that only one of them brought along, nor how far a
//! figure was rounded.

use std::cmp::Ordering;

use super::doubt::day;
use super::period::Day;

/// A cell, as it is compared.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cell<'a> {
    Empty,
    Day(Day),
    /// A number, and how many places it was written to.
    Number(f64, usize),
    Text(&'a str),
}

impl<'a> Cell<'a> {
    fn read(cell: Option<&'a str>) -> Self {
        let Some(text) = cell.map(str::trim) else {
            return Self::Empty;
        };
        if let Ok(number) = text.parse::<f64>() {
            let places = text.split_once('.').map_or(0, |(_, after)| after.len());
            return Self::Number(number, places);
        }
        // A day and midnight of it are the same: only the cast differs.
        day(text).map_or(Self::Text(text), Self::Day)
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Empty => 0,
            Self::Day(_) => 1,
            Self::Number(..) => 2,
            Self::Text(_) => 3,
        }
    }

    fn order(self, other: Self) -> Ordering {
        match (self, other) {
            (Self::Number(a, _), Self::Number(b, _)) => a.total_cmp(&b),
            (Self::Day(a), Self::Day(b)) => a.cmp(&b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            _ => self.rank().cmp(&other.rank()),
        }
    }

    fn is(self, other: Self) -> bool {
        match (self, other) {
            (Self::Number(a, to), Self::Number(b, and)) => {
                // Half of the last place the shorter was written to.
                let places = i32::try_from(to.min(and)).unwrap_or(i32::MAX);
                let close = 0.5 * 10_f64.powi(places.saturating_neg());
                let slack = 1e-9 * a.abs().max(b.abs());
                // Whole numbers are counts: one more is another answer.
                let close = if to == and { slack } else { close + slack };
                (a - b).abs() <= close
            }
            (Self::Text(a), Self::Text(b)) => a.eq_ignore_ascii_case(b),
            _ => self == other,
        }
    }
}

fn columns<R: AsRef<[Option<Box<str>>]>>(rows: &[R]) -> Vec<Vec<Cell<'_>>> {
    let wide = rows.first().map_or(0, |row| row.as_ref().len());
    (0..wide)
        .map(|at| {
            let cells = rows.iter().map(|row| {
                let cell = row.as_ref().get(at).and_then(Option::as_deref);
                Cell::read(cell)
            });
            let mut cells: Vec<Cell<'_>> = cells.collect();
            cells.sort_by(|a, b| a.order(*b));
            cells
        })
        .collect()
}

/// Whether both hold the same answer: as many rows, and every column of
/// the narrower among the other's.
#[must_use]
pub fn same_rows<A, B>(one: &[A], other: &[B]) -> bool
where
    A: AsRef<[Option<Box<str>>]>,
    B: AsRef<[Option<Box<str>>]>,
{
    if one.len() != other.len() {
        return false;
    }
    let (one, other) = (columns(one), columns(other));
    let (few, many) = if one.len() <= other.len() {
        (one, other)
    } else {
        (other, one)
    };
    few.iter().all(|column| {
        many.iter()
            .any(|theirs| column.iter().zip(theirs).all(|(a, b)| a.is(*b)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(rows: &[&[&str]]) -> Vec<Vec<Option<Box<str>>>> {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|cell| (*cell != "NULL").then(|| (*cell).into()))
                    .collect()
            })
            .collect()
    }

    fn same(one: &[&[&str]], other: &[&[&str]]) -> bool {
        let (one, other) = (rows(one), rows(other));
        let both = same_rows(&one, &other);
        assert_eq!(both, same_rows(&other, &one), "either way round");
        both
    }

    #[test]
    fn order_names_and_an_extra_column_dont_matter() {
        assert!(same(
            &[&["Oslo", "3"], &["Bergen", "12"]],
            &[&["12", "bergen", "47.1"], &["3", "oslo", "9.0"]]
        ));
        assert!(same(&[], &[]));
        assert!(same(&[&["NULL"]], &[&["NULL"]]));
    }

    #[test]
    fn another_count_is_another_answer() {
        assert!(!same(&[&["336776"]], &[&["328521"]]));
        assert!(
            !same(&[&["100000"]], &[&["100001"]]),
            "one more row counted"
        );
        assert!(!same(&[&["a"], &["b"]], &[&["a"]]));
        assert!(!same(&[&["0"]], &[&["NULL"]]));
        assert!(!same(&[&["1", "x"]], &[&["1", "y"]]));
    }

    #[test]
    fn a_figure_rounded_further_is_the_same_one() {
        assert!(same(&[&["12.639"]], &[&["12.6390704508"]]));
        assert!(same(&[&["12.6"]], &[&["12.64"]]));
        assert!(!same(&[&["12.6"]], &[&["12.7"]]));
        assert!(same(&[&["39.0"]], &[&["39"]]));
        assert!(!same(&[&["12.61"]], &[&["12.64"]]));
    }

    #[test]
    fn a_day_is_its_midnight_and_no_other_time() {
        assert!(same(&[&["2026-03-01"]], &[&["2026-03-01 00:00:00+00"]]));
        assert!(same(&[&["2026-03-01"]], &[&["2026-03-01T00:00:00"]]));
        assert!(!same(&[&["2026-03-01"]], &[&["2026-03-01 10:00:00"]]));
        assert!(!same(&[&["2026-03-01"]], &[&["2026-04-01"]]));
    }
}
