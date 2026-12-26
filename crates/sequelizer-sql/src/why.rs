//! Why a figure changed: the statement behind it, read for two stretches
//! of time and told apart every way its rows can be, in one read. What the
//! rows say is `sequelizer-engine`'s `why`.

use std::fmt::Write as _;

use sequelizer_context::ask::overview::kinds;
use sequelizer_context::ask::period::Day;
use sequelizer_context::facts::Facts;
use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_engine::question::Step;

use crate::begin::PEOPLE;
use crate::behind::{Behind, Held};
use crate::blanks::Reads;
use crate::dialect::rules;
use crate::listed::things;
use crate::{Dialect, path_in, quote_name_in};

/// The most ways the rows are told apart.
const WAYS: usize = 8;
/// Of them, those by a kind of what a key points at.
const BEYOND: usize = 3;
/// Following a key for each row is only worth it for so many.
const FOLLOWED: u64 = 2_000_000;
/// The most values of each way read: the rest is the whole less these.
pub const VALUES: usize = 40;
/// The most rows a written read gives: every way's values, and the whole.
pub const MOST: u32 = 400;
/// More things than this, and naming them says little.
const THINGS: u64 = 2_000;

/// One way the rows are told apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Way {
    /// As it is said: "carrier", "customer country".
    pub said: Box<str>,
    /// As the statement can write it.
    sql: String,
    /// What a value of it is called: a query for one, held against `value`.
    called: Option<String>,
    /// The column of a table the statement reads, for a filter on it.
    pub column: Option<(Box<str>, Box<str>, Box<str>)>,
}

fn is_of_people(table: &Table) -> bool {
    let words = table.name.table.to_ascii_lowercase();
    words.split('_').any(|word| PEOPLE.contains(&word))
}

/// What a table's rows are, for a column of another's: "customer country".
fn one(table: &str) -> String {
    let words = table.replace('_', " ").to_lowercase();
    match words.strip_suffix("ies") {
        Some(stem) => format!("{stem}y"),
        None if words.ends_with("ss") => words,
        None => words
            .strip_suffix('s')
            .map_or_else(|| words.clone(), str::to_owned),
    }
}

/// The ways the rows behind a statement that reads `reads` can be told
/// apart: what its keys point at by name, its own kinds, then the kinds of
/// what its keys point at. Nothing personal, and nobody by name.
#[must_use]
pub fn ways<'f>(
    dialect: Dialect,
    reads: &[Reads<'_>],
    catalog: &Catalog,
    known: impl Fn(&Name) -> Option<&'f Facts>,
) -> Vec<Way> {
    let quoted = |name: &str| quote_name_in(dialect, name).into_owned();
    let path = |name: &Name| path_in(dialect, name);
    let as_text = rules(dialect).writes.as_text;
    let few = |table: &Table| table.row_estimate.is_none_or(|rows| rows <= THINGS);
    let (mut named, mut own, mut beyond) = (Vec::new(), Vec::new(), Vec::new());
    for read in reads {
        let table = read.table;
        let handle = quoted(&read.handle);
        let column = |name: &str, type_name: &str| {
            Some((read.handle.clone(), Box::from(name), Box::from(type_name)))
        };
        for reference in &table.references {
            let ([here], [there]) = (&*reference.columns, &*reference.target_columns) else {
                continue;
            };
            let Some(target) = catalog.get(&reference.target) else {
                continue;
            };
            let key = format!("{handle}.{}", quoted(here));
            let called = things(catalog, table, here).filter(|_| !is_of_people(target));
            if let Some(things) = called.filter(|_| few(target)) {
                let type_name = table.columns.iter().find(|c| c.name == *here);
                named.push(Way {
                    said: here.trim_end_matches("_id").replace('_', " ").into(),
                    called: Some(format!(
                        "SELECT {} FROM {} n WHERE {} = s.value",
                        as_text(&format!("n.{}", quoted(things.called))),
                        path(things.table),
                        as_text(&format!("n.{}", quoted(things.key))),
                    )),
                    column: type_name.and_then(|c| column(here, &c.type_name)),
                    sql: key.clone(),
                });
            }
            let small = table.row_estimate.is_none_or(|rows| rows <= FOLLOWED);
            // One the statement joins already is told apart as its own.
            if !small || reads.iter().any(|read| read.table.name == target.name) {
                continue;
            }
            // What it is known by says no more than the key itself.
            let more =
                |c: &&Column| c.name != *there && called.is_none_or(|t| *c.name != *t.called);
            let kinds = kinds(target, known(&target.name)).into_iter();
            for kind in kinds.filter(more).take(2) {
                beyond.push(Way {
                    said: format!(
                        "{} {}",
                        one(&target.name.table),
                        kind.name.replace('_', " ")
                    )
                    .into(),
                    sql: format!(
                        "(SELECT b.{} FROM {} b WHERE b.{} = {key})",
                        quoted(&kind.name),
                        path(&target.name),
                        quoted(there),
                    ),
                    called: None,
                    column: None,
                });
            }
        }
        let points = |name: &str| {
            table
                .references
                .iter()
                .any(|r| r.columns.iter().any(|c| **c == *name))
        };
        for kind in kinds(table, known(&table.name)) {
            if !points(&kind.name) {
                own.push(Way {
                    said: kind.name.replace('_', " ").into(),
                    sql: format!("{handle}.{}", quoted(&kind.name)),
                    called: None,
                    column: column(&kind.name, &kind.type_name),
                });
            }
        }
    }
    beyond.truncate(BEYOND);
    let first = WAYS - beyond.len();
    let ways = named.into_iter().chain(own).take(first).chain(beyond);
    ways.fold(Vec::new(), |mut all: Vec<Way>, way| {
        // Two references of one table read alike.
        if all
            .iter()
            .all(|known| known.sql != way.sql && known.said != way.said)
        {
            all.push(way);
        }
        all
    })
}

/// The stretch of time one mark is, and the one it is held against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretches {
    pub now: (Day, Day),
    pub before: (Day, Day),
    /// The one it is isn't over: both are cut to as many days.
    pub so_far: bool,
    /// How many stretches `before` is.
    pub many: i32,
}

/// What a stretch is held against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Against {
    /// The one before.
    #[default]
    Before,
    /// The same one a year earlier; of days, the same weekday a week
    /// earlier.
    Longer,
    /// A usual one: as many of those before it as are known, averaged.
    Usual,
}

/// How many of the stretches before make a usual one: whole weeks of days,
/// so its weekdays are all there; `None` where there are never enough.
const fn usual(step: Step) -> Option<i32> {
    match step {
        Step::Day => Some(28),
        Step::Week => Some(8),
        Step::Month => Some(6),
        Step::Quarter => Some(4),
        Step::Hour | Step::Year => None,
    }
}

/// The fewest that make one.
const FEWEST: i32 = 3;

/// The first day after the stretch of `step` that `from` starts.
fn end_of(step: Step, from: Day, times: i32) -> Option<Day> {
    Some(match step {
        Step::Hour => return None,
        Step::Day => from.plus_days(i64::from(times)),
        Step::Week => from.plus_days(7 * i64::from(times)),
        Step::Month => from.plus_months(times),
        Step::Quarter => from.plus_months(3 * times),
        Step::Year => from.plus_months(12 * times),
    })
}

impl Stretches {
    /// The stretch of `step` from `from`, against another; `None` where it
    /// has only begun, or for an hour.
    #[must_use]
    pub fn of(step: Step, from: Day, against: Against, today: Day) -> Option<Self> {
        let until = end_of(step, from, 1)?;
        let before = match (against, step) {
            (Against::Before, _) => end_of(step, from, -1)?,
            (Against::Longer, Step::Day) => from.plus_days(-7),
            // Weeks keep their weekdays.
            (Against::Longer, Step::Week) => from.plus_days(-364),
            (Against::Longer, _) => from.plus_months(-12),
            (Against::Usual, _) => return None,
        };
        let so_far = until > today;
        let whole = (before, end_of(step, before, 1)?);
        if !so_far {
            return Some(Self {
                now: (from, until),
                before: whole,
                so_far,
                many: 1,
            });
        }
        // Today isn't over either.
        let days = today.days_since(from);
        (days > 0).then(|| Self {
            now: (from, today),
            before: (before, before.plus_days(days).min(whole.1)),
            so_far,
            many: 1,
        })
    }

    /// The stretch of `step` from `from`, against a usual one of those
    /// before it, `first` the first known; `None` where too few are, or it
    /// isn't over.
    #[must_use]
    pub fn against_usual(step: Step, from: Day, first: Day, today: Day) -> Option<Self> {
        let until = end_of(step, from, 1).filter(|until| *until <= today)?;
        let known = (FEWEST..=usual(step)?).rev();
        // Of days, whole weeks where there is one.
        let known = known.filter(|many| step != Step::Day || *many < 7 || many % 7 == 0);
        let mut known = known.filter_map(|many| Some((many, end_of(step, from, -many)?)));
        let (many, begins) = known.find(|(_, begins)| *begins >= first)?;
        Some(Self {
            now: (from, until),
            before: (begins, from),
            so_far: false,
            many,
        })
    }

    /// How many days each has.
    #[must_use]
    pub fn days(&self) -> (i64, i64) {
        let days = |(from, until): (Day, Day)| until.days_since(from);
        (days(self.now), days(self.before))
    }
}

/// One side: the statement, the values of the rows meant, and its time
/// where a column of the answer says it.
#[derive(Debug, Clone, Copy)]
pub struct Side<'s, 'a> {
    pub behind: &'s Behind<'a>,
    pub held: &'s [Held<'s>],
    pub within: Option<(usize, Day, Day)>,
}

/// The figure at `figure` on both sides, whole and each way: a row a value,
/// as `sequelizer-engine`'s `why` reads them (way from 1 or 0 for the whole,
/// value, its name, the figure and what it weighs now, then before, and how
/// many values the way has).
#[must_use]
pub fn write(
    dialect: Dialect,
    figure: usize,
    now: Side<'_, '_>,
    before: Side<'_, '_>,
    ways: &[Way],
) -> Option<String> {
    let now = side(dialect, figure, now, ways)?;
    let before = side(dialect, figure, before, ways)?;
    let names = ways
        .iter()
        .enumerate()
        .fold(String::new(), |mut out, (at, way)| {
            if let Some(called) = &way.called {
                // Writing to a String can't fail.
                write!(out, " WHEN s.way = {} THEN ({called})", at + 1).ok();
            }
            out
        });
    let called = if names.is_empty() {
        "NULL".to_owned()
    } else {
        format!("CASE{names} END")
    };
    Some(format!(
        "SELECT s.way, s.value, {called} AS called, s.is_now, s.now_of, s.was, s.was_of, s.many\n\
         FROM (\n\
         SELECT way, value,\n       \
           max(CASE WHEN side = 1 THEN figure END) AS is_now, max(CASE WHEN side = 1 THEN weight END) AS now_of,\n       \
           max(CASE WHEN side = 0 THEN figure END) AS was, max(CASE WHEN side = 0 THEN weight END) AS was_of,\n       \
           row_number() OVER (PARTITION BY way ORDER BY sum(weight) DESC) AS nth,\n       \
           count(*) OVER (PARTITION BY way) AS many\n\
         FROM (\nSELECT 1 AS side, n.* FROM (\n{now}\n) n\nUNION ALL\nSELECT 0 AS side, b.* FROM (\n{before}\n) b\n) both_sides\n\
         GROUP BY way, value\n) s\nWHERE s.nth <= {VALUES}\nORDER BY s.way, s.nth"
    ))
}

fn side(dialect: Dialect, figure: usize, side: Side<'_, '_>, ways: &[Way]) -> Option<String> {
    let shown = side.behind.shown.get(figure).filter(|shown| shown.figure)?;
    let weight = match side.behind.averaged(shown.sql) {
        // An average is of the rows that have one.
        Some(of) => format!("count({of})"),
        None => "count(*)".to_owned(),
    };
    let (opening, over) = side.behind.over(side.held, side.within)?;
    let figure = shown.sql;
    if !rules(dialect).writes.sets {
        let one = |at: usize, value: &str, group: &str| {
            format!(
                "SELECT * FROM (\n{opening}SELECT {at} AS way, {value} AS value, {figure} AS figure, \
                 {weight} AS weight\n{over}{group}\n) w{at}"
            )
        };
        let whole = std::iter::once(one(0, "NULL", ""));
        let each = ways.iter().enumerate().map(|(at, way)| {
            one(
                at + 1,
                &(rules(dialect).writes.as_text)(&way.sql),
                " GROUP BY 2",
            )
        });
        return Some(whole.chain(each).collect::<Vec<_>>().join("\nUNION ALL\n"));
    }
    if ways.is_empty() {
        return Some(format!(
            "{opening}SELECT 0 AS way, CAST(NULL AS text) AS value, {figure} AS figure, {weight} AS weight\n{over}"
        ));
    }
    let (mut which, mut value) = (String::new(), String::new());
    for (at, way) in ways.iter().enumerate() {
        // Writing to a String can't fail.
        write!(which, " WHEN grouping({}) = 0 THEN {}", way.sql, at + 1).ok();
        write!(
            value,
            " WHEN grouping({0}) = 0 THEN CAST({0} AS text)",
            way.sql
        )
        .ok();
    }
    let sets: Vec<String> = ways.iter().map(|way| format!("({})", way.sql)).collect();
    Some(format!(
        "{opening}SELECT CASE{which} ELSE 0 END AS way, CASE{value} END AS value, {figure} AS figure, \
         {weight} AS weight\n{over}\nGROUP BY GROUPING SETS ((), {})",
        sets.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use sequelizer_context::Reference;

    use super::*;
    use crate::blanks::reads;

    fn catalog() -> Catalog {
        let text = |name: &str| Column::new(name, "text");
        let carriers = Table::new(
            Name::new("air", "carriers"),
            vec![text("code"), text("name"), text("alliance")],
        );
        let customers = Table::new(
            Name::new("air", "customers"),
            vec![
                Column::new("id", "bigint"),
                text("name"),
                text("email"),
                text("country"),
            ],
        );
        let flights = Table::new(
            Name::new("air", "flights"),
            vec![
                Column::new("id", "bigint"),
                Column::new("at", "timestamp with time zone"),
                text("carrier"),
                text("origin"),
                text("notes"),
                Column::new("customer_id", "bigint"),
                Column::new("delay", "integer"),
            ],
        )
        .with_references(vec![
            Reference::new(&["carrier"], Name::new("air", "carriers"), &["code"]),
            Reference::new(&["customer_id"], Name::new("air", "customers"), &["id"]),
        ]);
        Catalog::new(vec![carriers, customers, flights])
    }

    const MONTHLY: &str = "SELECT date_trunc('month', at) AS month, count(*) AS flights \
        FROM air.flights WHERE delay > 0 GROUP BY 1 ORDER BY 1";

    fn day(text: &str) -> Day {
        Day::said(
            text,
            Day {
                year: 2026,
                month: 12,
                day: 26,
            },
        )
        .unwrap()
    }

    #[test]
    fn rows_are_told_apart_by_things_and_kinds_and_never_by_people() {
        let catalog = catalog();
        let reads = reads(Dialect::Postgres, MONTHLY, &catalog, &["air"]);
        let ways = ways(Dialect::Postgres, &reads, &catalog, |_| None);
        let said: Vec<&str> = ways.iter().map(|way| &*way.said).collect();
        assert_eq!(
            said,
            ["carrier", "origin", "carrier alliance", "customer country"]
        );
        assert!(ways[0].called.as_ref().unwrap().contains("n.name"));
    }

    #[test]
    fn both_stretches_are_read_at_once_by_every_way() {
        let catalog = catalog();
        let reads = reads(Dialect::Postgres, MONTHLY, &catalog, &["air"]);
        for dialect in [Dialect::Postgres, Dialect::DuckDb, Dialect::Sqlite] {
            let ways = ways(dialect, &reads, &catalog, |_| None);
            let behind = Behind::of(Dialect::Postgres, MONTHLY).unwrap();
            let two = Stretches::of(
                Step::Month,
                day("2026-03-01"),
                Against::Before,
                day("2026-12-26"),
            )
            .unwrap();
            let side = |(from, until)| Side {
                behind: &behind,
                held: &[],
                within: Some((0, from, until)),
            };
            let sql = write(dialect, 1, side(two.now), side(two.before), &ways).unwrap();
            assert!(
                sql.contains("at >= DATE '2026-02-01' AND at < DATE '2026-03-01'"),
                "{sql}"
            );
            assert!(
                sql.contains("delay > 0 AND at >= DATE '2026-03-01' AND at < DATE '2026-04-01'"),
                "{sql}"
            );
            assert_eq!(sql.contains("GROUPING SETS"), dialect != Dialect::Sqlite);
        }
        // What isn't a figure hasn't changed.
        let behind = Behind::of(Dialect::Postgres, MONTHLY).unwrap();
        let side = Side {
            behind: &behind,
            held: &[],
            within: None,
        };
        assert_eq!(write(Dialect::Postgres, 0, side, side, &[]), None);
    }

    #[test]
    fn a_stretch_not_over_is_held_against_as_many_days() {
        let today = day("2026-12-26");
        let of = |step, from, against| Stretches::of(step, day(from), against, today);
        let now = of(Step::Month, "2026-12-01", Against::Before).unwrap();
        assert!(now.so_far);
        assert_eq!(now.now.1, today);
        assert_eq!(now.before, (day("2026-11-01"), day("2026-11-26")));
        // February has fewer days than any stretch longer than it.
        let march = Stretches::of(
            Step::Month,
            day("2026-03-01"),
            Against::Before,
            day("2026-03-31"),
        )
        .unwrap();
        assert_eq!(march.before.1, day("2026-03-01"));
        let year = of(Step::Quarter, "2026-07-01", Against::Longer).unwrap();
        assert_eq!(year.before, (day("2025-07-01"), day("2025-10-01")));
        let usual = |step, from, first| {
            let two = Stretches::against_usual(step, day(from), day(first), today)?;
            Some((two.many, two.before.0.iso()))
        };
        let many = |many, day: &str| Some((many, day.to_owned()));
        assert_eq!(
            usual(Step::Day, "2026-12-08", "2026-01-01"),
            many(28, "2026-11-10")
        );
        assert_eq!(
            usual(Step::Day, "2026-12-15", "2026-12-01"),
            many(14, "2026-12-01"),
            "whole weeks"
        );
        assert_eq!(
            usual(Step::Month, "2026-05-01", "2026-01-01"),
            many(4, "2026-01-01")
        );
        assert_eq!(
            usual(Step::Month, "2026-03-01", "2026-01-01"),
            None,
            "too few"
        );
        assert_eq!(
            usual(Step::Month, "2026-12-01", "2026-01-01"),
            None,
            "not over"
        );
        // Begun today, there is nothing to hold against anything.
        assert_eq!(of(Step::Day, "2026-12-26", Against::Before), None);
        assert_eq!(of(Step::Hour, "2026-12-01", Against::Before), None);
    }

    #[test]
    fn an_average_weighs_what_it_was_worked_out_of() {
        let sql = "SELECT avg(delay), round(avg(delay), 1) AS a, avg(a) / avg(b) AS c, \
                   sum(delay) AS d, round(avg(x)::numeric, 2) AS e FROM air.flights";
        let behind = Behind::of(Dialect::Postgres, sql).unwrap();
        let of = |at: usize| behind.averaged(behind.shown[at].sql);
        assert_eq!(
            [of(0), of(1), of(2), of(3), of(4)],
            [Some("delay"), Some("delay"), None, None, Some("x")]
        );
    }
}
