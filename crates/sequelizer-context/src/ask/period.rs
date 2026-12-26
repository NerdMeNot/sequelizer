//! The times a question names, as ranges of days: "this quarter", "last
//! month", "the last 30 days", "Q3 2025", "March". A quarter or a year
//! follows the month the business's year starts in; where nobody has said
//! it, the calendar's reading is offered and the person is asked.

use std::fmt;

/// A day of the Gregorian calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

/// Whether the stretch the last of `times` starts isn't over `today`:
/// `times` are when each day, week, month or year begins, as the server
/// writes them, oldest first. Moments of any other kind have no end to
/// wait for, and fewer than three don't say how long a stretch is.
#[must_use]
pub fn still_going<'a>(times: impl IntoIterator<Item = &'a str>, today: Day) -> bool {
    let Some(days) = begun(times) else {
        return false;
    };
    let [_, _, .., last] = days.as_slice() else {
        return false;
    };
    *last <= today && end_of_last(&days).is_some_and(|end| today < end)
}

/// The days `times` begin at, as the server writes them; `None` where one
/// is a moment within a day.
fn begun<'a>(times: impl IntoIterator<Item = &'a str>) -> Option<Vec<Day>> {
    let day = |text: &str| {
        let whole = text.get(11..16).is_none_or(|time| time == "00:00");
        let (year, month) = (text.get(..4)?, text.get(5..7)?);
        let day = text.get(8..10).map_or(Some(1), |day| day.parse().ok())?;
        Day::new(year.parse().ok()?, month.parse().ok()?, day).filter(|_| whole)
    };
    times.into_iter().map(day).collect()
}

/// The first day after the last of the stretches that begin on `days`.
fn end_of_last(days: &[Day]) -> Option<Day> {
    let last = *days.last()?;
    // The shortest gap is a whole stretch: one nothing happened in is left
    // out of most answers.
    let stretch = |of: fn(Day) -> i64| {
        let gaps = days.windows(2).map(|two| match two {
            [one, next] => of(*next) - of(*one),
            _ => 0,
        });
        let gaps: Vec<i64> = gaps.collect();
        let one = gaps.iter().copied().min().filter(|gap| *gap > 0)?;
        gaps.iter().all(|gap| gap % one == 0).then_some(one)
    };
    if days.iter().all(|day| day.day == 1) {
        let months = stretch(|day| i64::from(day.year) * 12 + i64::from(day.month));
        months
            .and_then(|months| i32::try_from(months).ok())
            .map(|months| last.plus_months(months))
    } else {
        stretch(Day::days).map(|days| last.plus_days(days))
    }
}

/// The stretches of time along a chart, each as wide as the next whatever
/// its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stretches {
    begin: Vec<Day>,
    end: Day,
}

impl Stretches {
    /// Those `times` begin, oldest first; `None` where they aren't days,
    /// weeks, months or years, or don't say how long one is.
    #[must_use]
    pub fn of<'a>(times: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let begin = begun(times)?;
        let end = end_of_last(&begin)?;
        Some(Self { begin, end })
    }

    /// The first day of the `at`th.
    #[must_use]
    pub fn begins(&self, at: usize) -> Option<Day> {
        self.begin.get(at).copied()
    }

    #[must_use]
    #[expect(clippy::len_without_is_empty, reason = "there is always one")]
    pub const fn len(&self) -> usize {
        self.begin.len()
    }

    /// The first and last day of the `at`th.
    #[must_use]
    pub fn days(&self, at: usize) -> Option<(Day, Day)> {
        let next = self.begin.get(at + 1).copied().unwrap_or(self.end);
        Some((self.begins(at)?, next.plus_days(-1)))
    }

    /// What the `at`th is called: "8 Feb 2013", "February 2013".
    #[must_use]
    pub fn called(&self, at: usize) -> Option<String> {
        let (from, last) = self.days(at)?;
        let year = from.year;
        Some(match last.days_since(from) {
            0 => format!("{} {year}", from.short()),
            1..=6 => format!("the week of {} {year}", from.short()),
            27..=30 => format!("{} {year}", from.month_name()),
            89..=91 => format!("Q{} {year}", (from.month - 1) / 3 + 1),
            364..=365 => year.to_string(),
            _ => format!("the days from {} {year}", from.short()),
        })
    }

    /// Those that hold any of the days from `from` to `last`.
    #[must_use]
    pub fn marks(&self, from: Day, last: Day) -> Option<std::ops::Range<usize>> {
        let until = self.begin.partition_point(|begin| *begin <= last);
        let first = self.begin.partition_point(|begin| *begin <= from);
        let first = first.saturating_sub(1);
        (first < until && from < self.end).then_some(first..until)
    }

    /// Where `day` is along them, as a share of the whole; `None` off
    /// either end.
    #[must_use]
    pub fn place(&self, day: Day) -> Option<f64> {
        let next = self.begin.partition_point(|begin| *begin <= day);
        let at = next.checked_sub(1)?;
        let from = *self.begin.get(at)?;
        let until = self.begin.get(next).copied().unwrap_or(self.end);
        if day >= until {
            return None;
        }
        let share = |days: i64| i32::try_from(days).map_or(0., f64::from);
        // The middle of the day: a day's own mark is under its middle.
        let within = (share(day.days() - from.days()) + 0.5) / share(until.days() - from.days());
        let whole = |places: usize| u32::try_from(places).map_or(0., f64::from);
        Some((whole(at) + within) / whole(self.begin.len()))
    }

    /// The part of them from `from` to `last`, both ends as shares of the
    /// whole; `None` where they hold none of it.
    #[must_use]
    pub fn span(&self, from: Day, last: Day) -> Option<(f64, f64)> {
        let first = *self.begin.first()?;
        let from = self.place(from.max(first))?;
        let last = self.place(last.min(self.end.plus_days(-1)))?;
        (from <= last).then_some((from, last))
    }
}

impl Day {
    /// The day, if it exists.
    #[must_use]
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        let made = Self { year, month, day };
        ((1..=12).contains(&month) && day >= 1 && day <= days_in(year, month)).then_some(made)
    }

    /// The day (in UTC) `secs` seconds after 1970 began.
    #[must_use]
    pub fn from_unix(secs: i64) -> Self {
        Self::from_days(secs.div_euclid(86_400))
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    fn days(self) -> i64 {
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let era = year.div_euclid(400);
        let of_era = year - era * 400;
        let month = i64::from(self.month);
        let of_year =
            (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(self.day) - 1;
        let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
        era * 146_097 + of_cycle - 719_468
    }

    /// The day `days` after 1970-01-01 (`civil_from_days`).
    fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let of_era = z - era * 146_097;
        let of_cycle = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * of_cycle + of_cycle / 4 - of_cycle / 100);
        let shifted = (5 * of_year + 2) / 153;
        let day = of_year - (153 * shifted + 2) / 5 + 1;
        let month = if shifted < 10 {
            shifted + 3
        } else {
            shifted - 9
        };
        let year = of_cycle + era * 400 + i64::from(month <= 2);
        Self {
            year: i32::try_from(year).unwrap_or(i32::MAX),
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }

    #[must_use]
    pub fn plus_days(self, days: i64) -> Self {
        Self::from_days(self.days() + days)
    }

    /// The first of the month `months` after this day's (before, if
    /// negative).
    #[must_use]
    pub fn plus_months(self, months: i32) -> Self {
        let index = self.year * 12 + i32::from(self.month) - 1 + months;
        Self {
            year: index.div_euclid(12),
            month: u8::try_from(index.rem_euclid(12) + 1).unwrap_or(1),
            day: 1,
        }
    }

    /// The day `text` says, from `today`: `2026-10-05`, `today`,
    /// `30 days ago`, `the start of this month`. What a question's date
    /// may start at, so it moves with the calendar.
    #[must_use]
    pub fn said(text: &str, today: Self) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        let words: Vec<&str> = text
            .split_whitespace()
            .filter(|w| *w != "the" && *w != "of")
            .collect();
        match words.as_slice() {
            ["today"] => Some(today),
            ["yesterday"] => Some(today.plus_days(-1)),
            ["start", "this", span] => match *span {
                "week" => Some(today.plus_days(-today.weekday())),
                "month" => Some(today.month_start()),
                "year" => Self::new(today.year, 1, 1),
                _ => None,
            },
            [count, unit, "ago"] => {
                // Four digits is further back than any question looks.
                let count = count.parse::<u16>().ok().filter(|n| *n < 10_000)?;
                match unit.trim_end_matches('s') {
                    "day" => Some(today.plus_days(-i64::from(count))),
                    "week" => Some(today.plus_days(-7 * i64::from(count))),
                    "month" => {
                        let month = today.plus_months(-i32::from(count));
                        // 31 March less a month is the end of February.
                        let day = today.day.min(days_in(month.year, month.month));
                        Self::new(month.year, month.month, day)
                    }
                    "year" => {
                        let year = today.year - i32::from(count);
                        let day = today.day.min(days_in(year, today.month));
                        Self::new(year, today.month, day)
                    }
                    _ => None,
                }
            }
            [iso] => {
                let mut parts = iso.splitn(3, '-');
                let year = parts.next().filter(|y| y.len() == 4)?.parse().ok()?;
                let month = parts.next()?.parse().ok()?;
                Self::new(year, month, parts.next()?.parse().ok()?)
            }
            _ => None,
        }
    }

    /// How many days `self` is after `other`.
    #[must_use]
    pub fn days_since(self, other: Self) -> i64 {
        self.days() - other.days()
    }

    const fn month_start(self) -> Self {
        Self { day: 1, ..self }
    }

    /// Monday is 0.
    fn weekday(self) -> i64 {
        // 1970-01-01 was a Thursday.
        (self.days() + 3).rem_euclid(7)
    }

    /// The day of the week it is: "Monday".
    #[must_use]
    pub fn weekday_name(self) -> &'static str {
        const DAYS: [&str; 7] = [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ];
        usize::try_from(self.weekday())
            .ok()
            .and_then(|day| DAYS.get(day).copied())
            .unwrap_or("Monday")
    }

    /// As SQL takes it: `2026-10-01`.
    #[must_use]
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Its month in full: "October".
    #[must_use]
    pub fn month_name(self) -> &'static str {
        const NAMES: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        NAMES.get(usize::from(self.month) - 1).unwrap_or(&"")
    }

    /// As a sentence has it: "1 Oct".
    #[must_use]
    pub fn short(self) -> String {
        format!(
            "{} {}",
            self.day,
            MONTHS.get(usize::from(self.month) - 1).unwrap_or(&"")
        )
    }
}

impl fmt::Display for Day {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.iso())
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn days_in(year: i32, month: u8) -> u8 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A range of days: from `from` up to, not including, `until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Period {
    pub from: Day,
    pub until: Day,
    /// It ends today because the period isn't over: "so far".
    pub so_far: bool,
}

impl Period {
    /// The period just before, to compare with: the months before for
    /// whole months, the same days of the month before for a month so
    /// far, else as many days just before.
    #[must_use]
    pub fn before(&self) -> Self {
        let days = self.until.days() - self.from.days();
        let months = (self.until.year - self.from.year) * 12 + i32::from(self.until.month)
            - i32::from(self.from.month);
        let (from, until) = if self.from.day == 1 && self.until.day == 1 && months > 0 {
            (self.from.plus_months(-months), self.from)
        } else if self.from.day == 1 && self.so_far {
            let from = self.from.plus_months(-1);
            (from, from.plus_days(days))
        } else {
            (self.from.plus_days(-days), self.from)
        };
        Self {
            from,
            until,
            so_far: false,
        }
    }

    /// `sql` asked about `other` instead: this period's dates, where the
    /// query has them quoted, moved to `other`'s. `None` unless both are
    /// there and no other date is, so a query that says its dates some
    /// other way, or asks about two times, is never half moved.
    #[must_use]
    pub fn moved_to(&self, other: &Self, sql: &str) -> Option<String> {
        let (from, until) = (
            format!("'{}'", self.from.iso()),
            format!("'{}'", self.until.iso()),
        );
        if !sql.contains(&from) || !sql.contains(&until) {
            return None;
        }
        // A query about another time too ("2010 against 2011") would be
        // moved by halves, and its figure compared with nonsense.
        let other_day = sql
            .split('\'')
            .skip(1)
            .step_by(2)
            .filter(|text| text.len() == 10 && Day::said(text, self.from).is_some())
            .any(|text| text != self.from.iso() && text != self.until.iso());
        if other_day {
            return None;
        }
        // Through markers, as the new start may be the old end.
        let marked = sql
            .replace(&from, "\u{0}FROM\u{0}")
            .replace(&until, "\u{0}UNTIL\u{0}");
        Some(
            marked
                .replace("\u{0}FROM\u{0}", &format!("'{}'", other.from.iso()))
                .replace("\u{0}UNTIL\u{0}", &format!("'{}'", other.until.iso())),
        )
    }

    /// As a chip has it: "1 Oct – 13 Dec", with the year where it isn't
    /// this one.
    #[must_use]
    pub fn said(&self, today: Day) -> String {
        let last = self.until.plus_days(-1);
        let with_year = |day: Day| {
            if day.year == today.year {
                day.short()
            } else {
                format!("{} {}", day.short(), day.year)
            }
        };
        if self.from == last {
            with_year(last)
        } else {
            format!("{} – {}", with_year(self.from), with_year(last))
        }
    }
}

/// What a time filter holds: from a day on, up to one, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stretch {
    pub from: Option<Day>,
    /// The first day after it.
    pub until: Option<Day>,
    so_far: bool,
}

impl From<Period> for Stretch {
    fn from(period: Period) -> Self {
        Self {
            from: Some(period.from),
            until: Some(period.until),
            so_far: period.so_far,
        }
    }
}

impl Stretch {
    /// From `day` on.
    #[must_use]
    pub const fn since(day: Day) -> Self {
        Self {
            from: Some(day),
            until: None,
            so_far: false,
        }
    }

    /// `last 30 days`, `last month`, `2013`, `2013-07`, `q2 2013`,
    /// `2025-01-01 to 2025-03-31`, `before 2020-01-01`. A day alone, however it
    /// is said, is from that day on, but for `yesterday`, which is over.
    #[must_use]
    pub fn said(text: &str, today: Day) -> Option<Self> {
        let text = text.trim().to_lowercase();
        let day = |text: &str| Day::said(text, today);
        let both = |from: Option<Day>, until: Option<Day>| Self {
            from,
            until,
            so_far: false,
        };
        let parted = [" to ", " \u{2013} ", " - ", "..", " until "];
        let ends = parted.iter().find_map(|by| text.split_once(by));
        if let Some((from, last)) = ends.and_then(|(a, b)| Some((day(a)?, day(b)?))) {
            return (from <= last).then(|| both(Some(from), Some(last.plus_days(1))));
        }
        if let Some(last) = ["until ", "up to "]
            .iter()
            .find_map(|w| text.strip_prefix(w))
        {
            return Some(both(None, Some(day(last)?.plus_days(1))));
        }
        if let Some(first) = text.strip_prefix("before ") {
            return Some(both(None, Some(day(first)?)));
        }
        if let Some(from) = text.strip_prefix("since ").and_then(day) {
            return Some(both(Some(from), None));
        }
        if let Some(from) = day(&text).filter(|_| text != "yesterday") {
            return Some(both(Some(from), None));
        }
        if let Some(from) = month_written(&text) {
            return Some(both(Some(from), Some(from.plus_months(1))));
        }
        let (When::Settled(period) | When::YearUnknown(period)) = when(&text, today, Some(1))?;
        Some(Self {
            from: Some(period.from),
            until: Some(period.until),
            so_far: period.so_far,
        })
    }

    /// The one just before, as long, where it has both ends.
    #[must_use]
    pub fn before(&self) -> Option<Period> {
        let whole = Period {
            from: self.from?,
            until: self.until?,
            so_far: self.so_far,
        };
        Some(whole.before())
    }

    /// The days it comes to: "1 Jan 2013 \u{2013} 31 Dec 2013".
    #[must_use]
    pub fn days(&self, today: Day) -> String {
        let one = |day: Day| format!("{} {}", day.short(), day.year);
        match (self.from, self.until) {
            (Some(from), Some(until)) => Period {
                from,
                until,
                so_far: self.so_far,
            }
            .said(today),
            (Some(from), None) => format!("Since {}", one(from)),
            (None, Some(until)) => format!("Until {}", one(until.plus_days(-1))),
            (None, None) => "Any".to_owned(),
        }
    }
}

/// `2013-07`, by its first day.
fn month_written(text: &str) -> Option<Day> {
    let (year, month) = text.split_once('-').filter(|(year, _)| is_year(year))?;
    Day::new(year.parse().ok()?, month.parse().ok()?, 1)
}

/// What a time in a question comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum When {
    Settled(Period),
    /// It names a quarter or a year and nobody has said when the year
    /// starts: the calendar's reading, to offer beside asking.
    YearUnknown(Period),
}

/// The time `words` name, as of `today`, with the year starting in
/// `year_starts` (1 to 12) where it was said.
#[must_use]
pub fn when(words: &str, today: Day, year_starts: Option<u8>) -> Option<When> {
    let said = super::text::normal(words);
    let w: Vec<&str> = said
        .split(' ')
        .filter(|w| !w.is_empty() && *w != "the")
        .collect();
    let start = year_starts.unwrap_or(1);
    let yearly = |period: Period| {
        if year_starts.is_some() {
            When::Settled(period)
        } else {
            When::YearUnknown(period)
        }
    };
    let settled = When::Settled;
    let tomorrow = today.plus_days(1);
    let so_far = |from: Day| Period {
        from,
        until: tomorrow,
        so_far: true,
    };
    let whole = |from: Day, until: Day| Period {
        from,
        until,
        so_far: false,
    };
    let year_start = fiscal_year_start(today, start);
    let quarter_start = year_start.plus_months(3 * (months_between(year_start, today) / 3));
    Some(match w.as_slice() {
        ["today"] => settled(so_far(today)),
        ["yesterday"] => settled(whole(today.plus_days(-1), today)),
        ["this", "week"] => settled(so_far(today.plus_days(-today.weekday()))),
        ["last", "week"] => {
            let monday = today.plus_days(-today.weekday());
            settled(whole(monday.plus_days(-7), monday))
        }
        ["this", "month"] => settled(so_far(today.month_start())),
        ["last", "month"] => settled(whole(today.plus_months(-1), today.month_start())),
        ["this", "quarter"] | ["quarter", "to", "date"] | ["qtd"] => yearly(so_far(quarter_start)),
        ["last", "quarter"] => yearly(whole(quarter_start.plus_months(-3), quarter_start)),
        ["this", "year"] | ["year", "to", "date"] | ["ytd"] => yearly(so_far(year_start)),
        ["last", "year"] => yearly(whole(year_start.plus_months(-12), year_start)),
        ["last" | "past", n, unit] => {
            let n: i64 = n.parse().ok().filter(|n| (1..=3_660).contains(n))?;
            let days = match *unit {
                "day" => n,
                "week" => n * 7,
                "month" => {
                    return Some(settled(so_far(
                        today.month_start().plus_months(-i32::try_from(n).ok()?),
                    )));
                }
                _ => return None,
            };
            settled(so_far(today.plus_days(1 - days)))
        }
        [q] if quarter_number(q).is_some() => {
            let number = quarter_number(q)?;
            yearly(quarter_of(year_start, number, today, None))
        }
        [q, year] if quarter_number(q).is_some() => {
            let number = quarter_number(q)?;
            yearly(quarter_of(
                year_start,
                number,
                today,
                Some(year.parse().ok()?),
            ))
        }
        ["in", year] | [year] if is_year(year) => {
            let year: i32 = year.parse().ok()?;
            let from = Day::new(year, start, 1)?;
            yearly(whole(from, from.plus_months(12)))
        }
        ["since", month] => settled(so_far(month_named(month, None, today)?)),
        ["since", month, year] => {
            settled(so_far(month_named(month, Some(year.parse().ok()?), today)?))
        }
        ["in", month] | [month] => {
            let from = month_named(month, None, today)?;
            settled(whole(from, from.plus_months(1)))
        }
        ["in", month, year] | [month, year] => {
            let from = month_named(month, Some(year.parse().ok()?), today)?;
            settled(whole(from, from.plus_months(1)))
        }
        _ => return None,
    })
}

/// The start of the business year `today` is in.
fn fiscal_year_start(today: Day, start: u8) -> Day {
    let this = Day {
        year: today.year,
        month: start,
        day: 1,
    };
    if this <= today {
        this
    } else {
        this.plus_months(-12)
    }
}

fn months_between(from: Day, to: Day) -> i32 {
    (to.year - from.year) * 12 + i32::from(to.month) - i32::from(from.month)
}

fn quarter_number(word: &str) -> Option<i32> {
    match word {
        "q1" => Some(1),
        "q2" => Some(2),
        "q3" => Some(3),
        "q4" => Some(4),
        _ => None,
    }
}

/// Quarter `number` of the business year named by `year` (the calendar
/// year it starts in), or of the latest year where it has begun.
fn quarter_of(this_year: Day, number: i32, today: Day, year: Option<i32>) -> Period {
    let start = match year {
        Some(year) => Day { year, ..this_year },
        None => this_year,
    };
    let from = start.plus_months(3 * (number - 1));
    let from = if year.is_none() && from > today {
        from.plus_months(-12)
    } else {
        from
    };
    let until = from.plus_months(3);
    if until > today && from <= today {
        Period {
            from,
            until: today.plus_days(1),
            so_far: true,
        }
    } else {
        Period {
            from,
            until,
            so_far: false,
        }
    }
}

fn is_year(word: &str) -> bool {
    word.len() == 4 && word.starts_with(['1', '2']) && word.chars().all(|c| c.is_ascii_digit())
}

/// The first of the month `name`d: in `year`, or the latest one that has
/// begun.
fn month_named(name: &str, year: Option<i32>, today: Day) -> Option<Day> {
    let month = crate::facts::month_number(name)?;
    let day = Day::new(year.unwrap_or(today.year), month, 1)?;
    Some(if year.is_none() && day > today {
        day.plus_months(-12)
    } else {
        day
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_day_has_its_place_along_stretches_of_time() {
        let day = |text| Day::said(text, Day::from_unix(0)).unwrap();
        let days = Stretches::of(["2026-10-01", "2026-10-02", "2026-10-03", "2026-10-04"]).unwrap();
        assert_eq!(
            days.place(day("2026-10-01")),
            Some(0.125),
            "under its own mark"
        );
        assert_eq!(days.place(day("2026-10-05")), None);
        assert_eq!(days.place(day("2026-09-30")), None);
        // February is as wide as any month; a month left out has no mark.
        let months = Stretches::of(["2026-01-01 00:00:00+00", "2026-02-01", "2026-04-01"]).unwrap();
        let middle = months.place(day("2026-02-15")).unwrap();
        assert!((1. / 3. ..0.5).contains(&middle), "{middle}");
        assert_eq!(months.begins(1), Some(day("2026-02-01")));
        assert!(months.place(day("2026-04-30")).is_some());
        assert_eq!(months.place(day("2026-05-01")), None);
        // A month pointed at is all its days, and a day the month it is in.
        assert_eq!(
            months.marks(day("2026-02-03"), day("2026-02-03")),
            Some(1..2)
        );
        assert_eq!(days.marks(day("2026-10-02"), day("2026-10-31")), Some(1..4));
        assert_eq!(days.marks(day("2026-11-01"), day("2026-11-30")), None);
        assert_eq!(days.marks(day("2026-09-01"), day("2026-09-30")), None);
        assert_eq!(months.called(0).as_deref(), Some("January 2026"));
        assert_eq!(days.called(0).as_deref(), Some("1 Oct 2026"));
        assert_eq!(months.days(0), Some((day("2026-01-01"), day("2026-01-31"))));
        // One that began before what is shown, and isn't over in it.
        let (from, last) = months.span(day("2025-06-01"), day("2027-01-01")).unwrap();
        assert!(from < 0.02 && last > 0.98, "{from} {last}");
        assert_eq!(months.span(day("2025-06-01"), day("2025-07-01")), None);
        assert_eq!(
            Stretches::of(["2026-10-01 08:30:00", "2026-10-01 09:30:00"]),
            None
        );
    }

    #[test]
    fn a_stretch_of_time_is_going_on_until_it_ends() {
        let going = |times: &[&str], today: (i32, u8, u8)| {
            let today = Day::new(today.0, today.1, today.2).unwrap();
            still_going(times.iter().copied(), today)
        };
        let months = ["2026-10-01 00:00:00+02", "2026-11-01", "2026-12-01"];
        assert!(going(&months, (2026, 12, 1)));
        assert!(going(&months, (2026, 12, 31)));
        assert!(!going(&months, (2027, 1, 1)), "over");
        assert!(!going(&months, (2026, 11, 30)), "not begun");
        let weeks = ["2026-11-02", "2026-11-16", "2026-11-23"];
        assert!(
            going(&weeks, (2026, 11, 29)),
            "one without rows is left out"
        );
        assert!(!going(&weeks, (2026, 11, 30)));
        assert!(going(
            &["2024-01-01", "2025-01-01", "2026-01-01"],
            (2026, 12, 2)
        ));
        // Moments, days of no one length, and too few to tell.
        assert!(!going(
            &["2026-12-02 09:10", "2026-12-02 09:20", "2026-12-02 09:30"],
            (2026, 12, 2)
        ));
        assert!(!going(
            &["2026-11-01", "2026-11-04", "2026-11-09"],
            (2026, 11, 9)
        ));
        assert!(!going(&months[1..], (2026, 12, 2)));
        assert!(!going(&["Oct", "Nov", "Dec"], (2026, 12, 2)));
    }

    #[test]
    fn a_stretch_of_time_is_said_in_any_way_people_do() {
        let today = Day::new(2026, 3, 31).unwrap();
        let said = |text: &str| {
            let found = Stretch::said(text, today)?;
            let iso = |day: Option<Day>| day.map_or_else(|| "\u{2026}".to_owned(), Day::iso);
            Some(format!("{}..{}", iso(found.from), iso(found.until)))
        };
        for (text, wanted) in [
            ("2013", "2013-01-01..2014-01-01"),
            ("2013-07", "2013-07-01..2013-08-01"),
            ("july 2013", "2013-07-01..2013-08-01"),
            ("Q2 2013", "2013-04-01..2013-07-01"),
            ("Last 7 days", "2026-03-25..2026-04-01"),
            ("last month", "2026-02-01..2026-03-01"),
            ("last year", "2025-01-01..2026-01-01"),
            ("2025-01-01 to 2025-03-31", "2025-01-01..2025-04-01"),
            ("yesterday", "2026-03-30..2026-03-31"),
            // As a date alone always was.
            ("2026-01-05", "2026-01-05..\u{2026}"),
            ("30 days ago", "2026-03-01..\u{2026}"),
            ("since 2026-01-05", "2026-01-05..\u{2026}"),
            ("until 2026-01-05", "\u{2026}..2026-01-06"),
            ("before 2026-01-05", "\u{2026}..2026-01-05"),
        ] {
            assert_eq!(said(text).as_deref(), Some(wanted), "{text}");
        }
        for text in [
            "",
            "soon",
            "2013-13",
            "2025-03-31 to 2025-01-01",
            "2025-01-01 to x",
        ] {
            assert_eq!(said(text), None, "{text}");
        }
        let year = Stretch::said("2013", today).unwrap();
        assert_eq!(year.before().unwrap().from.iso(), "2012-01-01");
        assert_eq!(year.days(today), "1 Jan 2013 \u{2013} 31 Dec 2013");
        assert!(
            Stretch::said("2013-01-01", today)
                .unwrap()
                .before()
                .is_none()
        );
    }

    #[test]
    fn a_day_is_said_from_today_or_written() {
        let today = Day::new(2026, 3, 31).unwrap();
        let iso = |text: &str| Day::said(text, today).map(Day::iso);
        for (text, wanted) in [
            ("2026-10-05", "2026-10-05"),
            ("today", "2026-03-31"),
            ("30 days ago", "2026-03-01"),
            ("1 week ago", "2026-03-24"),
            ("1 month ago", "2026-02-28"),
            ("2 years ago", "2024-03-31"),
            ("The start of this week", "2026-03-30"),
            ("start of this month", "2026-03-01"),
            ("the start of this year", "2026-01-01"),
        ] {
            assert_eq!(iso(text).as_deref(), Some(wanted), "{text}");
        }
        for text in [
            "",
            "2026-02-30",
            "soon",
            "-3 days ago",
            "99999 days ago",
            "26-1-1",
        ] {
            assert_eq!(iso(text), None, "{text}");
        }
    }

    #[test]
    fn the_period_before_is_like_for_like() {
        let day = |y, m, d| Day::new(y, m, d).unwrap();
        let period = |from, until, so_far| Period {
            from,
            until,
            so_far,
        };
        let november = period(day(2026, 11, 1), day(2026, 12, 1), false);
        assert_eq!(
            november.before(),
            period(day(2026, 10, 1), day(2026, 11, 1), false)
        );
        let quarter = period(day(2026, 7, 1), day(2026, 10, 1), false);
        assert_eq!(
            quarter.before(),
            period(day(2026, 4, 1), day(2026, 7, 1), false)
        );
        let so_far = period(day(2026, 12, 1), day(2026, 12, 14), true);
        assert_eq!(
            so_far.before(),
            period(day(2026, 11, 1), day(2026, 11, 14), false)
        );
        let week = period(day(2026, 12, 7), day(2026, 12, 14), false);
        assert_eq!(
            week.before(),
            period(day(2026, 11, 30), day(2026, 12, 7), false)
        );
        let sql = "where at >= '2026-11-01' and at < '2026-12-01'";
        assert_eq!(
            november.moved_to(&november.before(), sql).as_deref(),
            Some("where at >= '2026-10-01' and at < '2026-11-01'")
        );
        assert_eq!(
            november.moved_to(
                &november.before(),
                "count(*) filter (where at >= '2026-11-01' and at < '2026-12-01') \
                 - count(*) filter (where at < '2025-12-01')"
            ),
            None
        );
        assert_eq!(
            november.moved_to(&november.before(), "where at >= now()"),
            None
        );
    }

    use super::*;

    fn day(year: i32, month: u8, day: u8) -> Day {
        Day::new(year, month, day).unwrap()
    }

    fn settled(words: &str, year_starts: Option<u8>) -> Period {
        match when(words, day(2026, 12, 13), year_starts) {
            Some(When::Settled(p)) => p,
            other => panic!("{words}: {other:?}"),
        }
    }

    #[test]
    fn days_count_from_1970_both_ways() {
        assert_eq!(Day::from_unix(0), day(1970, 1, 1));
        assert_eq!(Day::from_unix(1_797_120_000), day(2026, 12, 13));
        assert_eq!(day(2024, 2, 28).plus_days(1), day(2024, 2, 29));
        assert_eq!(day(2026, 1, 15).plus_months(-1), day(2025, 12, 1));
        assert!(Day::new(2026, 2, 29).is_none());
        assert_eq!(day(2026, 12, 13).weekday(), 6);
    }

    #[test]
    fn this_quarter_follows_the_year_and_asks_without_it() {
        let today = day(2026, 12, 13);
        assert_eq!(
            when("this quarter", today, None),
            Some(When::YearUnknown(Period {
                from: day(2026, 10, 1),
                until: day(2026, 12, 14),
                so_far: true
            }))
        );
        // A year starting in February: Q4 is November to January.
        let quarter = settled("this quarter", Some(2));
        assert_eq!(quarter.from, day(2026, 11, 1));
        assert_eq!(quarter.said(today), "1 Nov – 13 Dec");
        let last = settled("last quarter", Some(2));
        assert_eq!((last.from, last.until), (day(2026, 8, 1), day(2026, 11, 1)));
        assert_eq!(settled("this year", Some(4)).from, day(2026, 4, 1));
    }

    #[test]
    fn common_times_come_to_their_days() {
        let today = day(2026, 12, 13);
        assert_eq!(settled("last month", None).from, day(2026, 11, 1));
        assert_eq!(settled("Last 30 days", None).from, day(2026, 11, 14));
        assert_eq!(settled("this week", None).from, day(2026, 12, 7));
        assert_eq!(settled("yesterday", None).said(today), "12 Dec");
        assert_eq!(settled("March", None).from, day(2026, 3, 1));
        assert_eq!(settled("since october", None).from, day(2026, 10, 1));
        assert_eq!(
            settled("Q3 2025", Some(1)).said(today),
            "1 Jul 2025 – 30 Sep 2025"
        );
        assert!(when("during the sale", today, None).is_none());
    }
}
