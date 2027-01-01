//! The team's saved queries nearest a question, sent beside it: how people
//! here count a thing is often written down nowhere else. Picked by the
//! words of their names alone, so nothing is asked of a model to find them.

use std::fmt::Write as _;

use std::cmp::Reverse;

use super::overview::{marked, personal};
use crate::facts::Facts;
use crate::rank::{same, words};
use crate::{Catalog, Column, Name};

/// The most sent with one question, the nearest.
pub const MOST: usize = 3;
/// A longer query says too much for what it teaches.
const LONGEST: usize = 2_000;
/// Words most names and questions share, which bring nothing nearer.
const COMMON: &[&str] = &[
    "average",
    "daily",
    "data",
    "date",
    "day",
    "did",
    "do",
    "does",
    "have",
    "last",
    "latest",
    "month",
    "monthly",
    "new",
    "now",
    "old",
    "quarter",
    "query",
    "report",
    "test",
    "there",
    "today",
    "total",
    "use",
    "we",
    "week",
    "weekly",
    "year",
    "yearly",
    "yesterday",
];

/// A query the team keeps, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub name: Box<str>,
    pub sql: Box<str>,
}

/// Which of `names` share a word with `question`, the nearest first: a
/// word few of them have counts for more. One less than half as near as
/// the nearest is left out.
#[must_use]
pub fn nearest(question: &str, names: &[&str]) -> Vec<usize> {
    let names: Vec<Vec<Box<str>>> = names.iter().map(|name| words(name)).collect();
    let mut asked = words(question);
    asked.retain(|word| !COMMON.iter().any(|common| same(common, word)));
    asked.sort_unstable();
    asked.dedup_by(|a, b| same(a, b));
    let has = |name: &[Box<str>], word: &str| name.iter().any(|one| same(one, word));
    let mut near = vec![0_usize; names.len()];
    for word in &asked {
        let holding = names.iter().filter(|name| has(name, word)).count();
        for (name, near) in names.iter().zip(&mut near) {
            if has(name, word) {
                *near += 1_000 / holding;
            }
        }
    }
    let best = near.iter().copied().max().unwrap_or(0);
    let mut found: Vec<(usize, usize)> = near
        .into_iter()
        .enumerate()
        .filter(|(_, near)| *near > 0 && near * 2 >= best)
        .collect();
    found.sort_by_key(|(at, near)| (Reverse(*near), *at));
    found.into_iter().map(|(at, _)| at).collect()
}

/// Which queries stay here for the columns they name, as a value may
/// stand beside one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Care {
    /// Personal columns are sent as they are.
    None,
    /// Those with a column marked personal.
    Marked,
    /// Those with a column that only sounds personal too: no value of a
    /// table may be sent at all.
    Sounds,
}

/// Whether `sql` may be sent: it is short enough, names no table of `whole`
/// that `told`, what the model may know of, is without, and no column that
/// `care` keeps here.
#[must_use]
pub fn may_go(
    sql: &str,
    (whole, told): (&Catalog, &Catalog),
    facts: &[(Name, Facts)],
    care: Care,
) -> bool {
    if sql.len() > LONGEST {
        return false;
    }
    let names = |name: &str| {
        sql.split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word.eq_ignore_ascii_case(name))
    };
    whole.readable().all(|table| {
        if told.get(&table.name).is_none() && names(&table.name.table) {
            return false;
        }
        let known = facts
            .iter()
            .find(|(of, _)| *of == table.name)
            .map(|(_, facts)| facts);
        let kept = |column: &Column| match care {
            Care::None => false,
            Care::Marked => marked(column, known),
            Care::Sounds => personal(column, known),
        };
        !table
            .columns
            .iter()
            .any(|column| kept(column) && names(&column.name))
    })
}

/// What the model is told of them, before the question.
pub(super) fn told(saved: &[Saved]) -> String {
    let mut out = String::new();
    if saved.is_empty() {
        return out;
    }
    out.push_str(
        "\nThe team's saved queries nearest the question. Where the question asks for the thing \
         one is named after, that query says what the team means by it: keep its conditions and \
         sums, with the question's own time and grouping, and say in the note that it is counted \
         as in that query, by its name. Leave those about something else. A :name in one is a \
         filter people fill in.\n",
    );
    for one in saved {
        // Writing to a `String` can't fail.
        writeln!(out, "“{}”:\n```sql\n{}\n```", one.name, one.sql.trim()).ok();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Table;

    #[test]
    fn the_nearest_are_those_named_after_what_is_asked() {
        let names = [
            "Tickets without an agent",
            "MRR",
            "Net revenue by month (USD, no tax)",
            "customers in germany OLD",
            "Revenue per customer",
        ];
        let found = |question: &str| -> Vec<&str> {
            nearest(question, &names)
                .into_iter()
                .map(|at| names[at])
                .collect()
        };
        assert_eq!(found("What's our MRR by plan?"), ["MRR"]);
        assert_eq!(
            found("Net revenue in November 2026"),
            [names[2]],
            "two words of it, where the other has one they share"
        );
        assert_eq!(found("revenue?"), [names[2], names[4]]);
        assert_eq!(found("How many orders last month?"), [""; 0]);
        assert_eq!(found(""), [""; 0]);
        assert_eq!(nearest("MRR", &[]), [0; 0]);
    }

    fn catalog(tables: &[&str]) -> Catalog {
        let columns = || {
            vec![
                Column::new("id", "bigint"),
                Column::new("email", "text"),
                Column::new("salary", "integer").with_comment("Before tax [pii]"),
            ]
        };
        Catalog::new(
            tables
                .iter()
                .map(|name| Table::new(Name::new("public", name), columns()))
                .collect(),
        )
    }

    #[test]
    fn a_query_naming_what_may_not_be_sent_stays_here() {
        let (whole, told) = (catalog(&["orders", "payroll"]), catalog(&["orders"]));
        let goes = |sql: &str, care| may_go(sql, (&whole, &told), &[], care);
        let plain = "SELECT count(*) FROM orders WHERE id > 7";
        let paid = "SELECT id FROM orders WHERE Salary > 90000";
        let written = "SELECT id FROM orders WHERE email = 'a@b.c'";
        for care in [Care::None, Care::Marked, Care::Sounds] {
            assert!(goes(plain, care));
            assert!(!goes("SELECT count(*) FROM public.payroll", care));
            assert!(!goes(&" ".repeat(LONGEST + 1), care));
        }
        assert!(goes(paid, Care::None) && !goes(paid, Care::Marked));
        assert!(goes(written, Care::Marked) && !goes(written, Care::Sounds));
        let marked = Facts::default().marked_personal("email");
        let facts = [(Name::new("public", "orders"), marked)];
        assert!(!may_go(written, (&whole, &told), &facts, Care::Marked));
    }

    #[test]
    fn nothing_is_told_of_none() {
        assert_eq!(told(&[]), "");
        let one = Saved {
            name: "MRR".into(),
            sql: "SELECT 1\n".into(),
        };
        assert!(told(&[one]).ends_with("“MRR”:\n```sql\nSELECT 1\n```\n"));
    }
}
