//! A table's rows narrowed in the person's words: "unpaid, over 100, last
//! month". The model is told the table's columns, what is known of them
//! and the day it is, never a row, and answers with a line a filter. Code
//! checks each: a column must be the table's, its test one the column can
//! take, its value one the type reads. What no filter can say is said
//! back, never dropped in silence. No IO.

use sequelizer_engine::filter::{Family, Filter, Test, Unit};

use sequelizer_context::Name;
use sequelizer_context::ask::Day;

/// What the model is told of a request.
#[derive(Debug, Clone, Copy)]
pub struct Asks<'a> {
    pub table: &'a Name,
    /// The table as its catalog card, and what people recorded of it.
    pub about: &'a str,
    pub today: Day,
}

/// The values a column holds, told where data values may be sent.
#[derive(Debug, Clone, Copy)]
pub struct Held<'a> {
    pub column: &'a str,
    pub values: &'a [Box<str>],
}

/// The words as filters.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Narrowed {
    pub filters: Vec<Filter>,
    /// What no filter on this table can say, in the person's words.
    pub left_out: Vec<Box<str>>,
}

const RULES: &str = "\
You turn a person's words into filters on one table. Every filter must hold for a row to be shown.
Answer with one line for each filter and nothing else:

filter: column | test | value

Tests: is, is not, contains, over, under, at least, at most, from, before, in the last, is empty, is not empty.
- Several values for `is` mean any of them: filter: status | is | paid | sent
- `is empty` and `is not empty` take no value.
- `in the last` takes a whole number of minutes, hours, days or weeks: filter: placed_at | in the last | 7 days
- A calendar period is two lines, `from` its first day and `before` the day after its last, as YYYY-MM-DD.
- `contains` is for part of a text. Numbers are plain digits, in the column's own unit.
- Use only this table's columns. Use what is recorded about a column, its codes above all, before guessing a value.
- What the words ask that no filter here can say (another table's column, either-or over two columns, an order, a count) goes in a line of its own, the person's words alone with no reason: not: customers in Oslo
- Words that name nothing to filter by get only a `not:` line.";

/// What the model is told before the words.
#[must_use]
pub fn preamble(asks: &Asks<'_>) -> String {
    format!(
        "{RULES}\n\nToday is {}, a {}.\nThe table is {}.\n\n{}",
        asks.today.iso(),
        asks.today.weekday_name(),
        asks.table,
        asks.about.trim()
    )
}

/// The words again, with the values of the columns that lacked the one
/// asked for.
#[must_use]
pub fn again(words: &str, held: &[Held<'_>]) -> String {
    let columns: Vec<String> = held
        .iter()
        .map(|held| format!("{} holds: {}", held.column, held.values.join(" | ")))
        .collect();
    format!(
        "{words}\n\nThese columns hold only the values here. Use them exactly as written, \
         or a `not:` line where none is meant.\n{}",
        columns.join("\n")
    )
}

/// The model's answer as filters on `columns` (name and type); `None`
/// where it holds no line of either kind.
#[must_use]
pub fn read(answer: &str, columns: &[(Box<str>, Box<str>)]) -> Option<Narrowed> {
    let mut found = Narrowed::default();
    for line in answer.lines().map(|line| line.trim().trim_matches('`')) {
        let line = line.trim_start_matches("- ");
        if let Some(said) = line.strip_prefix("filter:") {
            match filters_of(said, columns) {
                Some(filters) => found.filters.extend(filters),
                None => found.left_out.push(said.trim().replace(" | ", " ").into()),
            }
        } else if let Some(words) = line.strip_prefix("not:")
            && !words.trim().is_empty()
        {
            found.left_out.push(words.trim().into());
        }
    }
    let is_empty = found.filters.is_empty() && found.left_out.is_empty();
    (!is_empty).then_some(found)
}

/// One line's filters: two for a day of a column that keeps the hour.
fn filters_of(said: &str, columns: &[(Box<str>, Box<str>)]) -> Option<Vec<Filter>> {
    let mut parts = said.split('|').map(str::trim);
    let column = parts.next()?.trim_matches('"');
    let test = parts.next()?.to_lowercase();
    let values: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    let (column, type_name) = columns
        .iter()
        .find(|(name, _)| **name == *column)
        .or_else(|| {
            let mut alike = columns
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case(column));
            alike.next().filter(|_| alike.next().is_none())
        })?;
    let tests = match Family::of(type_name) {
        Family::Time => times(&test, &values, type_name)?,
        family => vec![plain(&test, &values, family)?],
    };
    let filter = |test| Filter {
        // The filter's own copies.
        column: column.clone(),
        type_name: type_name.clone(),
        test,
    };
    Some(tests.into_iter().map(filter).collect())
}

fn plain(test: &str, values: &[&str], family: Family) -> Option<Test> {
    let read = |value: &str| -> Option<Box<str>> {
        if family == Family::Number {
            // As people write it: 1,000.
            let bare = value.replace(',', "");
            let is_number = bare.parse::<f64>().is_ok_and(f64::is_finite);
            return is_number.then(|| bare.into());
        }
        Some(value.into())
    };
    let one = || match values {
        [value] => read(value),
        _ => None,
    };
    let is_ordered = matches!(family, Family::Number | Family::Text);
    Some(match test {
        "is empty" if values.is_empty() => Test::IsNull,
        "is not empty" if values.is_empty() => Test::IsNotNull,
        // A whole document is never what a word is.
        "contains" if !matches!(family, Family::Number | Family::Boolean) => Test::Contains(one()?),
        _ if family == Family::Json => return None,
        "is" => match values {
            [] => return None,
            [value] => Test::Equals(read(value)?),
            several => Test::OneOf(several.iter().map(|v| read(v)).collect::<Option<_>>()?),
        },
        "is not" => Test::NotEquals(one()?),
        "over" if is_ordered => Test::Above(one()?),
        "under" | "before" if is_ordered => Test::Below(one()?),
        "at least" | "from" if is_ordered => Test::AtLeast(one()?),
        "at most" if is_ordered => Test::AtMost(one()?),
        _ => return None,
    })
}

/// Tests on a time. A day named on a column that keeps the hour is all of
/// that day, so "on the 5th" and "after the 5th" mean what they say.
fn times(test: &str, values: &[&str], type_name: &str) -> Option<Vec<Test>> {
    let one = match values {
        [value] => Some(*value),
        _ => None,
    };
    match test {
        "is empty" if values.is_empty() => return Some(vec![Test::IsNull]),
        "is not empty" if values.is_empty() => return Some(vec![Test::IsNotNull]),
        "in the last" => {
            let (amount, unit) = one?.split_once(' ')?;
            let amount = amount.parse().ok().filter(|n| *n > 0)?;
            let unit = unit.trim();
            let unit = Unit::ALL
                .into_iter()
                .find(|u| u.word(1) == unit || u.word(2) == unit)?;
            return Some(vec![Test::InLast { amount, unit }]);
        }
        _ => {}
    }
    let value = one?;
    let day = day_of(value.get(..10)?)?;
    let is_day = value.len() == 10;
    let keeps_hour = !type_name.trim().eq_ignore_ascii_case("date");
    let next = || Box::from(day.plus_days(1).iso());
    let given = || Box::from(value);
    Some(match test {
        "is" if is_day && keeps_hour => vec![Test::AtLeast(given()), Test::Below(next())],
        "is" => vec![Test::Equals(given())],
        "over" if is_day => vec![Test::AtLeast(next())],
        "over" => vec![Test::Above(given())],
        "at most" if is_day => vec![Test::Below(next())],
        "at most" => vec![Test::AtMost(given())],
        "from" | "at least" => vec![Test::AtLeast(given())],
        "before" | "under" => vec![Test::Below(given())],
        _ => return None,
    })
}

/// `2026-12-05`, a day there is.
fn day_of(text: &str) -> Option<Day> {
    let mut parts = text.split('-');
    let day = Day::new(
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    )?;
    (parts.next().is_none() && day.iso() == text).then_some(day)
}

/// The values a filter asks a column to hold, or not to.
#[must_use]
pub fn wanted(test: &Test) -> &[Box<str>] {
    match test {
        Test::Equals(value) | Test::NotEquals(value) => std::slice::from_ref(value),
        Test::OneOf(values) => values,
        _ => &[],
    }
}

/// `test` with its values spelled as the column has them, where only the
/// case differs, and whether every one is among `held`.
#[must_use]
pub fn spelled(test: Test, held: &[Box<str>]) -> (Test, bool) {
    let mut all = true;
    let mut spell = |value: Box<str>| {
        if held.contains(&value) {
            return value;
        }
        let lower = value.to_lowercase();
        let alike = held.iter().find(|one| one.to_lowercase() == lower);
        all &= alike.is_some();
        // The filter's own copy of the column's spelling.
        alike.cloned().unwrap_or(value)
    };
    let test = match test {
        Test::Equals(value) => Test::Equals(spell(value)),
        Test::NotEquals(value) => Test::NotEquals(spell(value)),
        Test::OneOf(values) => Test::OneOf(values.into_iter().map(spell).collect()),
        test => test,
    };
    (test, all)
}

/// `first` with what the words said of `columns` as `second` has it: asked
/// again for those alone, the rest stands. One `second` says nothing of
/// stays as it was.
#[must_use]
pub fn settled(first: Narrowed, second: Narrowed, columns: &[&str]) -> Narrowed {
    let said_again = |column: &str| {
        columns.contains(&column) && second.filters.iter().any(|one| *one.column == *column)
    };
    let mut filters: Vec<Filter> = first
        .filters
        .into_iter()
        .filter(|filter| !said_again(&filter.column))
        .collect();
    let again = second.filters.into_iter();
    filters.extend(again.filter(|filter| columns.contains(&&*filter.column)));
    Narrowed {
        filters,
        left_out: first.left_out,
    }
}

/// `before` with `new` too: a column said anew is held to that alone.
#[must_use]
pub fn joined(before: &[Filter], new: Vec<Filter>) -> Vec<Filter> {
    let said_anew = |filter: &&Filter| !new.iter().any(|one| one.column == filter.column);
    // The bar's new list: the old one stays for Undo.
    let kept: Vec<Filter> = before.iter().filter(said_anew).cloned().collect();
    kept.into_iter().chain(new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<(Box<str>, Box<str>)> {
        [
            ("id", "bigint"),
            ("Status", "text"),
            ("total", "numeric(10,2)"),
            ("placed_at", "timestamp with time zone"),
            ("due", "date"),
            ("paid", "boolean"),
            ("doc", "jsonb"),
        ]
        .map(|(name, type_name)| (name.into(), type_name.into()))
        .into()
    }

    fn said(answer: &str) -> (Vec<String>, Vec<Box<str>>) {
        let found = read(answer, &columns()).unwrap();
        let filters = found.filters.iter().map(Filter::describe).collect();
        (filters, found.left_out)
    }

    #[test]
    fn words_become_filters() {
        let (filters, left) = said(
            "filter: status | is | paid | sent\nfilter: total | over | 1,000\n\
             filter: placed_at | from | 2026-11-01\nfilter: placed_at | before | 2026-12-01\n\
             - filter: paid | is | false\nnot: customers in Oslo",
        );
        assert_eq!(
            filters,
            [
                "Status in (paid, sent)",
                "total > 1000",
                "placed_at from 2026-11-01",
                "placed_at before 2026-12-01",
                "paid = false"
            ]
        );
        assert_eq!(left, ["customers in Oslo".into()]);
    }

    #[test]
    fn a_day_is_all_of_it() {
        let one = |line: &str| said(line).0;
        assert_eq!(
            one("filter: placed_at | is | 2026-12-31"),
            ["placed_at from 2026-12-31", "placed_at before 2027-01-01"]
        );
        assert_eq!(one("filter: due | is | 2026-12-31"), ["due = 2026-12-31"]);
        assert_eq!(
            one("filter: placed_at | over | 2026-12-05"),
            ["placed_at from 2026-12-06"]
        );
        assert_eq!(
            one("filter: placed_at | at most | 2026-12-05"),
            ["placed_at before 2026-12-06"]
        );
        assert_eq!(
            one("filter: placed_at | in the last | 7 days"),
            ["placed_at in last 7 days"]
        );
    }

    #[test]
    fn what_cant_be_a_filter_is_said_not_dropped() {
        for line in [
            "filter: city | is | Oslo",
            "filter: total | over | a lot",
            "filter: total | over | inf",
            "filter: total | contains | 1",
            "filter: placed_at | from | last month",
            "filter: placed_at | from | 2026-02-30",
            "filter: placed_at | in the last | 3 months",
            "filter: doc | is | x",
            "filter: Status | is",
            "filter: id | sorted | 1",
            "filter: \u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9} | is | 1",
            "filter: placed_at | from | \u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
        ] {
            let (filters, left) = said(line);
            assert!(filters.is_empty(), "{line}: {filters:?}");
            assert_eq!(left.len(), 1, "{line}");
        }
        // No line at all is no answer.
        assert_eq!(read("Sure! Here you go.", &columns()), None);
        assert_eq!(read("not:", &columns()), None);
    }

    #[test]
    fn a_value_is_spelled_as_the_column_has_it() {
        let held: [Box<str>; 2] = ["Paid".into(), "pending".into()];
        assert_eq!(
            spelled(Test::Equals("paid".into()), &held),
            (Test::Equals("Paid".into()), true)
        );
        let (test, all) = spelled(Test::OneOf(["PENDING".into(), "gone".into()].into()), &held);
        assert_eq!(test, Test::OneOf(["pending".into(), "gone".into()].into()));
        assert!(!all);
    }

    #[test]
    fn a_column_asked_again_changes_no_other() {
        let of = |answer| read(answer, &columns()).unwrap();
        let first = || of("filter: status | is | unpaid\nfilter: total | over | 100");
        let said = |found: Narrowed| -> Vec<String> {
            found.filters.iter().map(Filter::describe).collect()
        };
        assert_eq!(
            said(settled(
                first(),
                of("filter: status | is | open"),
                &["Status"]
            )),
            ["total > 100", "Status = open"]
        );
        // None is meant, or another column is said: the first stands.
        for second in ["not: unpaid", "filter: id | is | 1"] {
            let settled = settled(first(), of(second), &["Status"]);
            assert_eq!(settled, first(), "{second}");
        }
    }

    #[test]
    fn a_column_said_anew_is_held_to_that_alone() {
        let before = read("filter: total | over | 5\nfilter: id | is | 1", &columns());
        let new = read("filter: total | under | 3", &columns());
        let joined = joined(&before.unwrap().filters, new.unwrap().filters);
        let said: Vec<String> = joined.iter().map(Filter::describe).collect();
        assert_eq!(said, ["id = 1", "total < 3"]);
    }

    #[test]
    fn the_model_is_told_the_day_and_the_table() {
        let table = Name::new("sales", "orders");
        let told = preamble(&Asks {
            table: &table,
            about: "id bigint",
            today: Day::new(2026, 12, 26).unwrap(),
        });
        assert!(told.contains("Today is 2026-12-26, a Saturday."), "{told}");
        assert!(told.contains("The table is sales.orders."), "{told}");
        let held = Held {
            column: "status",
            values: &["paid".into(), "sent".into()],
        };
        assert!(again("unpaid", &[held]).contains("status holds: paid | sent"));
    }
}
