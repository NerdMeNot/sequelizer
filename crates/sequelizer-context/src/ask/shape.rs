//! What an answer's rows look like, decided by code: one figure (or a
//! few), a breakdown to draw as bars, a series over time to draw as a
//! chart with its unusual points marked, or rows that stay a table. What
//! code notices (the highest, the lowest, a point far from the rest) is
//! said to the model too, so its words lead with what the rows show.

use super::period::{Day, still_going};

/// The most bars drawn; more rows stay a table.
pub const BARS: usize = 30;
/// The most points in a series.
pub const POINTS: usize = 400;
/// The fewest points before any is called unusual.
const UNUSUAL_FROM: usize = 6;
/// How far from the median, in scaled deviations, a point is unusual.
const UNUSUAL_AT: f64 = 3.5;

/// The rows' shape.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// One row of one to three numbers: each column's name and value, as
    /// the server wrote it.
    Figures(Vec<(Box<str>, Box<str>)>),
    /// A label and a number a row, the numbers never below zero.
    Bars {
        label: Box<str>,
        measure: Box<str>,
        items: Vec<(Box<str>, f64)>,
    },
    /// A time and a number a row, in time order as read.
    Series {
        time: Box<str>,
        measure: Box<str>,
        points: Vec<(Box<str>, f64)>,
        /// The points far from the rest, by place.
        unusual: Vec<usize>,
    },
    /// Anything else: a table.
    Rows,
}

/// The shape of `rows` under `columns`.
#[must_use]
pub fn shape<R: AsRef<[Option<Box<str>>]>>(columns: &[Box<str>], rows: &[R]) -> Shape {
    let cell = cell::<R>;
    let numeric = |at: usize| {
        !rows.is_empty()
            && rows
                .iter()
                .all(|row| cell(row, at).is_none_or(|v| number(v).is_some()))
    };
    if let [row] = rows {
        let figures = (1..=3).contains(&columns.len()) && (0..columns.len()).all(numeric);
        if figures {
            return Shape::Figures(
                columns
                    .iter()
                    .enumerate()
                    .map(|(at, name)| (name.clone(), cell(row, at).unwrap_or("—").into()))
                    .collect(),
            );
        }
        return Shape::Rows;
    }
    if rows.len() < 2 || columns.len() < 2 || numeric(0) && !timely(rows, 0) {
        return Shape::Rows;
    }
    let Some(measure) = (1..columns.len()).find(|&at| numeric(at)) else {
        return Shape::Rows;
    };
    let pairs: Vec<(Box<str>, f64)> = rows
        .iter()
        .map(|row| {
            (
                called(cell(row, 0)).into(),
                cell(row, measure).and_then(number).unwrap_or(0.),
            )
        })
        .collect();
    let (label, measure) = (
        columns.first().cloned().unwrap_or_default(),
        columns.get(measure).cloned().unwrap_or_default(),
    );
    if timely(rows, 0) {
        if pairs.len() > POINTS {
            return Shape::Rows;
        }
        let unusual = unusual(&pairs);
        return Shape::Series {
            time: label,
            measure,
            points: pairs,
            unusual,
        };
    }
    if pairs.len() <= BARS && pairs.iter().all(|(_, v)| *v >= 0.) {
        return Shape::Bars {
            label,
            measure,
            items: pairs,
        };
    }
    Shape::Rows
}

/// Row `row`'s value in column `at`.
fn cell<R: AsRef<[Option<Box<str>>]>>(row: &R, at: usize) -> Option<&str> {
    row.as_ref().get(at).and_then(Option::as_deref)
}

/// A row's name as the chart has it, so its words and its bars agree.
fn called(name: Option<&str>) -> &str {
    match name {
        None => "(empty)",
        Some(name) if name.trim().is_empty() => "(blank)",
        Some(name) => name,
    }
}

/// A number as the server writes one.
fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Every value of column `at` starts like a date: `2026-11`, `2026-11-03`,
/// or a timestamp.
fn timely<R: AsRef<[Option<Box<str>>]>>(rows: &[R], at: usize) -> bool {
    rows.iter().all(|row| {
        row.as_ref()
            .get(at)
            .and_then(Option::as_deref)
            .is_some_and(|v| {
                let b = v.as_bytes();
                b.len() >= 7
                    && b.get(..4).is_some_and(|y| y.iter().all(u8::is_ascii_digit))
                    && b.get(4) == Some(&b'-')
                    && b.get(5..7)
                        .is_some_and(|m| m.iter().all(u8::is_ascii_digit))
            })
    })
}

/// Points far from the median (by the median absolute deviation, so one
/// spike doesn't hide another). The last point is never called unusually
/// low: its period may not be over.
fn unusual(points: &[(Box<str>, f64)]) -> Vec<usize> {
    if points.len() < UNUSUAL_FROM {
        return Vec::new();
    }
    let values: Vec<f64> = points.iter().map(|(_, v)| *v).collect();
    let middle = median(&values);
    let spread: Vec<f64> = values.iter().map(|v| (v - middle).abs()).collect();
    let scale = median(&spread) * 1.4826;
    if scale <= f64::EPSILON {
        return Vec::new();
    }
    let last = points.len() - 1;
    values
        .iter()
        .enumerate()
        .filter(|&(at, v)| {
            let far = (v - middle).abs() / scale > UNUSUAL_AT;
            far && !(at == last && *v < middle)
        })
        .map(|(at, _)| at)
        .collect()
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    match (sorted.get(n / 2), n % 2) {
        (Some(high), 1) => *high,
        (Some(high), _) => sorted.get(n / 2 - 1).map_or(*high, |low| (low + high) / 2.),
        (None, _) => 0.,
    }
}

impl Shape {
    /// What code noticed, told to the model with the rows: the highest
    /// and lowest, the share the first bar holds, the unusual points.
    /// A stretch of time that isn't over `today` is never the lowest, and
    /// nothing is compared with it.
    #[must_use]
    pub fn noticed(&self, today: Day) -> Vec<String> {
        match self {
            Self::Series {
                measure,
                points,
                unusual,
                ..
            } => {
                let times = points.iter().map(|(when, _)| &**when);
                let going = points
                    .split_last()
                    .filter(|_| adds_up(measure) && still_going(times, today));
                let over = going.map_or(points.as_slice(), |(_, over)| over);
                let mut out = extremes(measure, over);
                out.extend(total(measure, points));
                out.extend(going.map(|((when, value), _)| {
                    format!(
                        "{when} isn't over yet: {value} is {measure} so far, \
                         never a fall to be compared with whole ones"
                    )
                }));
                out.extend(unusual.iter().filter_map(|&at| {
                    let (when, value) = points.get(at)?;
                    Some(format!(
                        "Unusual: {measure} at {when} is {value}, far from the rest"
                    ))
                }));
                if let (Some((first, a)), Some((last, b))) = (over.first(), over.last())
                    && *a > 0.
                {
                    out.push(format!(
                        "From {first} to {last}, {measure} went from {a} to {b} ({:+.0} %)",
                        (b - a) / a * 100.
                    ));
                }
                out
            }
            Self::Bars { measure, items, .. } => {
                let mut out = extremes(measure, items);
                out.extend(total(measure, items));
                let total: f64 = items.iter().map(|(_, v)| v).sum();
                if let Some((top, value)) = items.iter().max_by(|a, b| a.1.total_cmp(&b.1))
                    && total > 0.
                {
                    out.push(format!(
                        "{top} holds {:.0} % of the total",
                        value / total * 100.
                    ));
                }
                out
            }
            Self::Figures(_) | Self::Rows => Vec::new(),
        }
    }
}

/// Whether a measure called so adds up: not an average, a rate or a share.
fn adds_up(measure: &str) -> bool {
    const NOT_ADDED: &[&str] = &[
        "avg", "average", "mean", "median", "rate", "ratio", "pct", "percent", "share", "min",
        "max",
    ];
    let lower = measure.to_ascii_lowercase();
    !NOT_ADDED.iter().any(|w| lower.contains(w))
}

/// The points' sum, where the measure adds up (not an average, a rate
/// or a share), so the model never adds figures itself.
fn total(measure: &str, points: &[(Box<str>, f64)]) -> Option<String> {
    if !adds_up(measure) {
        return None;
    }
    let sum: f64 = points.iter().map(|(_, v)| v).sum();
    let sum = format!("{sum:.2}");
    let sum = sum.trim_end_matches('0').trim_end_matches('.');
    Some(format!(
        "Total {measure}, all {} rows added: {sum}",
        points.len()
    ))
}

fn extremes(measure: &str, points: &[(Box<str>, f64)]) -> Vec<String> {
    let highest = points.iter().max_by(|a, b| a.1.total_cmp(&b.1));
    let lowest = points.iter().min_by(|a, b| a.1.total_cmp(&b.1));
    match (highest, lowest) {
        (Some((h, hv)), Some((l, lv))) if h != l => vec![
            format!("Highest {measure}: {h} ({hv})"),
            format!("Lowest {measure}: {l} ({lv})"),
        ],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(cells: &[&[&str]]) -> Vec<Box<[Option<Box<str>>]>> {
        cells
            .iter()
            .map(|row| row.iter().map(|c| Some(Box::from(*c))).collect())
            .collect()
    }

    fn columns(names: &[&str]) -> Vec<Box<str>> {
        names.iter().map(|n| Box::from(*n)).collect()
    }

    #[test]
    fn one_row_of_numbers_is_a_figure() {
        let shape = shape(&columns(&["sales_eur"]), &rows(&[&["12345.50"]]));
        assert_eq!(
            shape,
            Shape::Figures(vec![("sales_eur".into(), "12345.50".into())])
        );
        let words = super::shape(&columns(&["name"]), &rows(&[&["Ada"]]));
        assert_eq!(words, Shape::Rows);
    }

    #[test]
    fn labels_and_numbers_are_bars_and_say_what_dominates() {
        let shape = shape(
            &columns(&["status", "orders"]),
            &rows(&[&["paid", "300"], &["shipped", "100"]]),
        );
        assert!(matches!(&shape, Shape::Bars { items, .. } if items.len() == 2));
        assert!(
            shape
                .noticed(Day::new(2027, 1, 1).unwrap())
                .contains(&"paid holds 75 % of the total".to_owned())
        );
    }

    #[test]
    fn a_series_marks_the_point_far_from_the_rest_but_not_a_short_last_one() {
        let days: Vec<String> = (1..=10).map(|d| format!("2026-11-{d:02}")).collect();
        let values = [
            "100", "104", "98", "101", "420", "99", "103", "97", "102", "12",
        ];
        let cells: Vec<Vec<&str>> = days
            .iter()
            .zip(values)
            .map(|(d, v)| vec![d.as_str(), v])
            .collect();
        let refs: Vec<&[&str]> = cells.iter().map(Vec::as_slice).collect();
        let shape = shape(&columns(&["day", "sales"]), &rows(&refs));
        let Shape::Series { unusual, .. } = &shape else {
            panic!("not a series: {shape:?}");
        };
        assert_eq!(unusual, &[4]);
        let noticed = shape.noticed(Day::new(2027, 1, 1).unwrap());
        assert!(
            noticed
                .iter()
                .any(|n| n.starts_with("Unusual: sales at 2026-11-05"))
        );
        assert!(noticed.contains(&"Highest sales: 2026-11-05 (420)".to_owned()));
        assert!(noticed.contains(&"Total sales, all 10 rows added: 1236".to_owned()));
        let averaged = super::shape(&columns(&["day", "avg_sales"]), &rows(&refs));
        assert!(
            !averaged
                .noticed(Day::new(2027, 1, 1).unwrap())
                .iter()
                .any(|n| n.starts_with("Total"))
        );
    }

    #[test]
    fn a_month_not_over_yet_is_no_fall() {
        let refs: [&[&str]; 4] = [
            &["2026-09-01", "100"],
            &["2026-10-01", "90"],
            &["2026-11-01", "110"],
            &["2026-12-01", "7"],
        ];
        let noticed = |name: &str, day: u8, month: u8, year: i32| {
            let shape = shape(&columns(&["month", name]), &rows(&refs));
            shape
                .noticed(Day::new(year, month, day).unwrap())
                .join("; ")
        };
        let going = noticed("sales", 2, 12, 2026);
        assert!(going.contains("Lowest sales: 2026-10-01 (90)"), "{going}");
        assert!(going.contains("2026-12-01 isn't over yet: 7"), "{going}");
        assert!(going.contains("went from 100 to 110 (+10 %)"), "{going}");
        assert!(going.contains("all 4 rows added: 307"), "{going}");
        // Once it is, seven is what it was.
        let over = noticed("sales", 2, 1, 2027);
        assert!(over.contains("Lowest sales: 2026-12-01 (7)"), "{over}");
        // An average of half a month is an average.
        assert!(!noticed("avg_sales", 2, 12, 2026).contains("isn't over"));
    }

    #[test]
    fn a_numbered_first_column_is_a_table() {
        let shape = shape(
            &columns(&["id", "total"]),
            &rows(&[&["1", "5"], &["2", "6"]]),
        );
        assert_eq!(shape, Shape::Rows);
    }
}
