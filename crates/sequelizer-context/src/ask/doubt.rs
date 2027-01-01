//! What code doubts about a written query and its rows, so the model
//! looks again before the person sees an answer: a total a join counts
//! more than once, no rows at all, a figure that is empty, a stretch of
//! time that is missing, the same day twice. Only what the query or the
//! rows show; whether it is wrong is the model's to say.

use super::period::Day;
use super::shape::Shape;
use super::understand::AGAIN;

/// What the model is told of the tools it has while it writes the query.
pub const LOOK_RULES: &str = "\
\n\nYou may look before you answer, with the tools given. Most questions need no looking: \
when what is given is enough, answer at once. \
Look when a table, a column or a join you need isn't given or isn't clear.";

/// Said after [`LOOK_RULES`] where it may run queries of its own.
pub const TRY_RULES: &str = "\
\n\nrun_query runs a query of yours, read-only. Use it to see how a column's values are written, \
or to try a query you aren't sure of; the names :v1 and so on work there too. \
Its rows may be cut short: never add up from them. \
Your answer is run for the person afterwards: don't run it only to see the figures.";

/// Said once to an answer in words that came after a look: often it is
/// what the model noted for itself, not an answer.
pub const WORDS_CHECK: &str = "\
The person sees only that, and never what you looked at. If it answers their question whole, say it again. \
If they still wait for a figure or for rows, answer with the lines and the query instead, in the form given.";

/// Said with the last look there is.
pub const LAST_LOOK: &str = "That was the last look: answer now, with what you have.";

/// Whether the server stopped a query for taking too long.
#[must_use]
pub fn too_slow(error: &str) -> bool {
    // PostgreSQL's words, then a lake's.
    error.contains("statement timeout") || error.contains("seconds and was stopped")
}

/// What the model is sent when its query was stopped for that.
#[must_use]
pub fn slow_request(request: &str, written: &str) -> String {
    format!(
        "{request}\n\nYou answered with this query:\n```sql\n{written}\n```\n\
         It means the right thing, but it took too long and was stopped. Write one that gives the \
         same rows with far less work: read each large table once, gather or join its rows as a \
         set rather than looking them up again for every row, and leave out what isn't needed. {AGAIN}"
    )
}

/// What is doubted about an answer that is nought: it may well be so.
const ZERO: &str = "It comes to 0. That may be right, but as often a value is written another way \
in the data (c, not C) or another column holds it: see how the columns the query compares write theirs";

/// The most missing stretches for their place to be a gap, as a share of
/// the rows there are: one in so many. More, and things just happen seldom.
const SELDOM: i64 = 3;

/// What code doubts about an answer's rows.
#[must_use]
pub fn doubts<R: AsRef<[Option<Box<str>>]>>(
    columns: &[Box<str>],
    rows: &[R],
    shape: &Shape,
) -> Vec<String> {
    if rows.is_empty() {
        return vec!["No rows came back".to_owned()];
    }
    match shape {
        Shape::Figures(_) => {
            let row = rows.first().map_or_default(AsRef::as_ref);
            let zero = |cell: &Option<Box<str>>| {
                cell.as_deref()
                    .is_some_and(|text| text.trim().parse::<f64>().is_ok_and(|n| n == 0.))
            };
            if !row.is_empty() && row.iter().all(zero) {
                return vec![ZERO.to_owned()];
            }
            columns
                .iter()
                .zip(row)
                .filter(|(_, cell)| cell.is_none())
                .map(|(column, _)| format!("{column} came back empty (NULL)"))
                .collect()
        }
        Shape::Series { points, .. } => {
            let twice = (columns.len() == 2)
                .then(|| {
                    points
                        .iter()
                        .enumerate()
                        .find(|(at, (when, _))| points.iter().take(*at).any(|(w, _)| w == when))
                })
                .flatten()
                .map(|(_, (when, _))| {
                    format!("{when} comes back more than once, with nothing to tell its rows apart")
                });
            twice.or_else(|| gap(points)).into_iter().collect()
        }
        Shape::Bars { .. } | Shape::Rows => Vec::new(),
    }
}

/// The stretches of time missing between the first and the last, where
/// the rest are regular.
fn gap(points: &[(Box<str>, f64)]) -> Option<String> {
    let mut days: Vec<Day> = points
        .iter()
        .map(|(when, _)| day(when))
        .collect::<Option<_>>()?;
    days.sort_by_key(|day| (day.year, day.month, day.day));
    let first = *days.first()?;
    // Months (and quarters, years) start on a first; the rest go by days.
    let monthly = days.iter().all(|day| day.day == 1);
    let at = |day: &Day| {
        if monthly {
            i64::from(day.year) * 12 + i64::from(day.month)
        } else {
            day.days_since(first)
        }
    };
    let steps: Vec<i64> = days
        .windows(2)
        .filter_map(|pair| Some(at(pair.get(1)?) - at(pair.first()?)))
        .collect();
    let step = steps.iter().copied().fold(0, divisor);
    if step == 0 {
        return None;
    }
    let missing: i64 = steps.iter().map(|s| s / step - 1).sum();
    let there = i64::try_from(points.len()).ok()?;
    if missing <= 0 || missing * SELDOM > there {
        return None;
    }
    let before = steps.iter().position(|s| *s > step)?;
    let before = days.get(before)?;
    let last = days.last()?;
    let many = if missing == 1 {
        "one is".to_owned()
    } else {
        format!("{missing} are")
    };
    Some(format!(
        "Between {} and {} {many} missing, the first right after {}: if nothing happened then, \
         the answer should show it as 0; if something did, the query leaves it out",
        first.iso(),
        last.iso(),
        before.iso()
    ))
}

/// The day a time starts with, `2026-11` being its first; `None` for a
/// time of day other than midnight.
pub(super) fn day(when: &str) -> Option<Day> {
    let mut parts = when.get(..10).unwrap_or(when).splitn(3, '-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next().map_or(Some(1), |day| day.parse().ok())?;
    let midnight = when
        .get(10..)
        .and_then(|rest| rest.get(1..9))
        .is_none_or(|time| time == "00:00:00");
    midnight.then(|| Day::new(year, month, day)).flatten()
}

/// The largest number both can be divided by.
fn divisor(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs() } else { divisor(b, a % b) }
}

/// What the model is sent when code doubts a query it wrote, before it is run.
#[must_use]
pub fn doubt_request(doubts: &[String]) -> String {
    format!(
        "The database accepts it, but:\n- {}\nIf the query is right all the same, answer with it \
         again as it is; if not, with the right one. {AGAIN}",
        doubts.join("\n- ")
    )
}

/// What the model is sent when code doubts the rows of the query written
/// for `request`.
#[must_use]
pub fn again_request(request: &str, written: &str, doubts: &[String]) -> String {
    format!(
        "{request}\n\nThis query was written for it and run:\n```sql\n{written}\n```\nIts rows:\n- {}\n\
         Find out why. If the query is right all the same, answer with it again as it is; if not, \
         with the right one. {AGAIN}",
        doubts.join("\n- ")
    )
}

/// What the model is sent when the query written for `request` was found
/// not to answer it, once its rows were read.
#[must_use]
pub fn wrong_request(request: &str, written: &str, wrong: &str) -> String {
    format!(
        "{request}\n\nThis query was written for it and run:\n```sql\n{written}\n```\n\
         Read again, it doesn't answer the question: {wrong}\nWrite the one that does. {AGAIN}"
    )
}

/// Whether two queries are the same but for their spacing.
#[must_use]
pub fn same_query(one: &str, other: &str) -> bool {
    let words = |sql| str::split_whitespace(str::trim_end_matches(sql, ';'));
    words(one).eq(words(other))
}

#[cfg(test)]
mod tests {
    use super::super::shape::shape;
    use super::*;

    const NONE: [&str; 0] = [];

    fn doubted(columns: &[&str], rows: &[&[Option<&str>]]) -> Vec<String> {
        let columns: Vec<Box<str>> = columns.iter().map(|&c| c.into()).collect();
        let rows: Vec<Vec<Option<Box<str>>>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.map(Box::from)).collect())
            .collect();
        doubts(&columns, &rows, &shape(&columns, &rows))
    }

    fn over(times: &[&str]) -> Vec<String> {
        let rows: Vec<[Option<&str>; 2]> = times.iter().map(|t| [Some(*t), Some("3")]).collect();
        let rows: Vec<&[Option<&str>]> = rows.iter().map(<[_; 2]>::as_slice).collect();
        doubted(&["when", "n"], &rows)
    }

    #[test]
    fn a_query_stopped_for_time_is_told_from_one_that_is_wrong() {
        assert!(too_slow("canceling statement due to statement timeout"));
        assert!(too_slow(
            "the query took more than 30 seconds and was stopped"
        ));
        assert!(!too_slow("column \"at\" does not exist"));
        assert!(slow_request("Q", "SELECT 1").contains("```sql\nSELECT 1\n```"));
    }

    #[test]
    fn nothing_and_an_empty_figure_are_doubted() {
        assert_eq!(doubted(&["n"], &[]), ["No rows came back"]);
        assert_eq!(
            doubted(&["orders", "sales"], &[&[Some("0"), None]]),
            ["sales came back empty (NULL)"]
        );
        // "None: no row has both", for carbon asked for as C where it is c.
        assert_eq!(doubted(&["bonds"], &[&[Some("0")]]), [ZERO]);
        assert_eq!(doubted(&["bonds"], &[&[Some("0.00")]]), [ZERO]);
        assert_eq!(doubted(&["bonds"], &[&[Some("12")]]), NONE);
    }

    #[test]
    fn a_missing_stretch_is_doubted_where_the_rest_are_regular() {
        let months = over(&["2026-01", "2026-02", "2026-04", "2026-05"]);
        assert!(months[0].contains("one is missing"), "{months:?}");
        assert!(months[0].contains("right after 2026-02-01"), "{months:?}");
        let days = over(&[
            "2026-02-26",
            "2026-02-27",
            "2026-02-28",
            "2026-03-02",
            "2026-03-03",
        ]);
        assert!(days[0].contains("right after 2026-02-28"), "{days:?}");
        // Whole months, quarters and weeks, however the server writes them.
        assert_eq!(
            over(&[
                "2025-11-01 00:00:00+00",
                "2025-12-01 00:00:00+00",
                "2026-01-01"
            ]),
            NONE
        );
        assert_eq!(over(&["2025-01-01", "2025-04-01", "2025-07-01"]), NONE);
        assert_eq!(over(&["2026-03-02", "2026-03-09", "2026-03-16"]), NONE);
        // Weekdays, and what happens now and then, aren't gaps.
        assert_eq!(
            over(&["2026-03-05", "2026-03-06", "2026-03-09", "2026-03-10"]),
            NONE
        );
        assert_eq!(
            over(&[
                "2026-03-01 10:00:00",
                "2026-03-01 12:00:00",
                "2026-03-01 13:00:00"
            ]),
            NONE
        );
    }

    #[test]
    fn the_same_day_twice_is_doubted_unless_a_column_tells_them_apart() {
        let twice = over(&["2026-03-01", "2026-03-01", "2026-03-02"]);
        assert!(twice[0].contains("more than once"), "{twice:?}");
        let by: &[&[Option<&str>]] = &[
            &[Some("2026-03-01"), Some("3"), Some("web")],
            &[Some("2026-03-01"), Some("4"), Some("shop")],
        ];
        assert_eq!(doubted(&["day", "n", "channel"], by), NONE);
    }

    #[test]
    fn a_query_set_another_way_is_the_same() {
        assert!(same_query("SELECT  1;", "SELECT\n1"));
        assert!(!same_query("SELECT 2", "SELECT 1"));
    }
}
