//! Writing the query once a question is read: the model is sent the
//! reading and the facts of the tables it touches, and nothing else. The
//! values the reading matched are named `:v1`, `:v2`…; they are filled in
//! here, after the model answers, so they never travel. A query the
//! planner refuses goes back with the planner's words, a few times at most.

use std::fmt::Write as _;

use super::propose::read_proposals;
use super::reading::{Ground, Meaning, Reading};
use crate::card::Card;
use crate::facts::{render, touched};
use crate::{Name, Table};

/// The most tables sent: those the reading touches, then those they
/// refer to, for joins.
const TABLES: usize = 6;

/// What the model is told when it writes the query.
pub const WRITE_RULES: &str = "\
Write one read-only query that answers the person's question as it was read. \
Use only the tables and columns given, or that you looked up. Use the team's terms' SQL as written. \
A value the reading gives a name (:v1, :v2 and so on) is written as that name, never as a literal: it is filled in afterwards. \
There are no other names: dates, numbers and anything else are written out as literals. \
Leave out the rows the facts say to leave out. \
A list of rows ends in LIMIT 100, or in the number the person names (the 20 newest: LIMIT 20); a total or a summary has no LIMIT. \
Figures over time are in time's order. \
Name each result column plainly, in a few words. \
Answer with the query alone, in one ```sql block.";

/// What the model is sent to write the query.
#[must_use]
pub fn write_request(
    question: &str,
    reading: &Reading,
    ground: &Ground<'_>,
    (engine, earlier): (&str, &str),
) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    write!(out, "The database is {engine}.\n\n").ok();
    if !earlier.trim().is_empty() {
        write!(out, "Earlier in this conversation (build on its query when the question follows from it):\n{}\n", earlier.trim_end()).ok();
    }
    write!(
        out,
        "The question: {question}\n\nHow it was read:\n{}\n\n",
        reading.lines()
    )
    .ok();
    let guesses = reading.guesses();
    if !guesses.is_empty() {
        out.push_str("Guessed, as nothing here is called that:\n");
        for (at, part) in guesses {
            if let Some(taken) = part.meaning().and_then(|meaning| meaning.source.place()) {
                writeln!(out, "{}: {}, taken as {taken}", at + 1, part.words).ok();
            }
        }
        out.push('\n');
    }
    out.push_str("The tables:\n");
    let texts = [question, &reading.lines()];
    for table in tables(reading, ground) {
        write!(out, "{}", Card(table)).ok();
        if let Some(facts) = ground
            .facts
            .iter()
            .find(|(name, _)| *name == table.name)
            .map(|(_, f)| f)
        {
            let touch = touched(facts, &texts);
            let said = render(&table.name, facts, &touch);
            if !said.trim().is_empty() {
                writeln!(out, "{said}").ok();
            }
        }
    }
    if let Some(about) = ground.about {
        for test in about
            .test_data
            .iter()
            .filter(|t| reading.tables().contains(&&t.table))
        {
            writeln!(
                out,
                "Leave out test data in {}: keep only rows where {}",
                test.table, test.filter.keep
            )
            .ok();
        }
    }
    out
}

/// The guesses the model's answer puts right, said before its query:
/// each part's place and its better meaning, checked against the catalog.
#[must_use]
pub fn corrections(answer: &str, reading: &Reading, ground: &Ground<'_>) -> Vec<(usize, Meaning)> {
    let said = answer.split("```").next().unwrap_or_default();
    let guesses = reading.guesses();
    let mut found: Vec<(usize, Meaning)> = Vec::new();
    for proposal in read_proposals(said, &guesses, ground) {
        let Some((_, part)) = guesses.iter().find(|(at, _)| *at == proposal.part) else {
            continue;
        };
        let better = proposal.meaning(&part.words, true);
        let new = proposal.value.is_none()
            && part
                .meaning()
                .is_some_and(|old| old.source != better.source)
            && found.iter().all(|(at, _)| *at != proposal.part);
        if new {
            found.push((proposal.part, better));
        }
    }
    found
}

/// The tables sent: the ones the reading touches, then the tables they
/// refer to and that refer to them, up to [`TABLES`].
fn tables<'g>(reading: &Reading, ground: &Ground<'g>) -> Vec<&'g Table> {
    let touched: Vec<&Name> = reading.tables();
    let mut chosen: Vec<&'g Table> = touched
        .iter()
        .filter_map(|name| ground.catalog.get(name))
        .collect();
    let near: Vec<&'g Table> = ground
        .catalog
        .tables()
        .iter()
        .filter(|table| {
            table
                .references
                .iter()
                .any(|r| touched.contains(&&r.target))
                || chosen
                    .iter()
                    .any(|c| c.references.iter().any(|r| r.target == table.name))
        })
        .collect();
    for table in near {
        if chosen.len() >= TABLES {
            break;
        }
        if !chosen.iter().any(|c| c.name == table.name) {
            chosen.push(table);
        }
    }
    chosen
}

/// The query in the model's answer: its first fenced `sql` block, or the whole
/// answer when it is plainly a query.
#[must_use]
pub fn sql_of(answer: &str) -> Option<String> {
    let fenced = answer.split("```").nth(1).map(|block| {
        let block = block.trim_start();
        block
            .strip_prefix("sql")
            .or_else(|| block.strip_prefix("SQL"))
            .unwrap_or(block)
    });
    let sql = fenced.unwrap_or(answer).trim().trim_end_matches(';').trim();
    let first = sql.split_whitespace().next()?.to_ascii_lowercase();
    matches!(first.as_str(), "select" | "with").then(|| sql.to_owned())
}

/// Why a query's values couldn't be filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfilled {
    /// It names `:vN` past the values there are.
    Unknown(usize),
    /// It wrote a value it was given as a literal instead of its name.
    Literal(Box<str>),
}

impl std::fmt::Display for Unfilled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(n) => write!(f, "it names :v{n}, but there is no such value"),
            Self::Literal(value) => {
                write!(f, "it wrote the value {value} itself instead of its name")
            }
        }
    }
}

impl Unfilled {
    /// What the model is told to do about it, where the reading named
    /// `count` values: a question with none is never told to name some.
    #[must_use]
    pub fn told(&self, count: usize) -> String {
        let names = match count {
            0 => "The reading names no values, so use no :v at all".to_owned(),
            1 => "The only name is :v1".to_owned(),
            count => format!("The only names are :v1 to :v{count}"),
        };
        format!(
            "That can't be used: {self}. {names}. Write dates, numbers and anything else out as \
             literals, as the reading gives them: '2026-10-01'. Answer with the query alone, in \
             one ```sql block."
        )
    }
}

/// `sql` with each `:vN` outside quotes and comments replaced by value N
/// (from 1) as a quoted SQL literal.
pub fn fill(sql: &str, values: &[&str]) -> Result<String, Unfilled> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        match c {
            '\'' | '"' => {
                let end = (at + 1..chars.len())
                    .find(|&i| chars.get(i) == Some(&c))
                    .unwrap_or(chars.len() - 1);
                out.extend(chars.get(at..=end).unwrap_or_default());
                at = end + 1;
            }
            '-' if chars.get(at + 1) == Some(&'-') => {
                let end = (at..chars.len())
                    .find(|&i| chars.get(i) == Some(&'\n'))
                    .unwrap_or(chars.len());
                out.extend(chars.get(at..end).unwrap_or_default());
                at = end;
            }
            ':' if chars.get(at + 1) == Some(&'v')
                && chars.get(at.wrapping_sub(1)) != Some(&':')
                && chars.get(at + 2).is_some_and(char::is_ascii_digit) =>
            {
                let digits: String = chars
                    .get(at + 2..)
                    .unwrap_or_default()
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                let after = chars.get(at + 2 + digits.len());
                if after.is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                    out.push(c);
                    at += 1;
                    continue;
                }
                let n: usize = digits.parse().map_err(|_| Unfilled::Unknown(0))?;
                let value = n
                    .checked_sub(1)
                    .and_then(|i| values.get(i))
                    .ok_or(Unfilled::Unknown(n))?;
                out.push('\'');
                out.push_str(&value.replace('\'', "''"));
                out.push('\'');
                at += 2 + digits.len();
            }
            _ => {
                out.push(c);
                at += 1;
            }
        }
    }
    // A value written out by the model, not named, went to it some other
    // way: it can't have, so the query is wrong.
    if let Some(value) = values
        .iter()
        .find(|v| v.len() > 2 && sql.contains(&format!("'{v}'")))
    {
        return Err(Unfilled::Literal((*value).into()));
    }
    Ok(out)
}

/// `text` with each value written as a literal replaced by its name: a
/// query asked about may hold one the question names, and [`fill`] takes
/// a value written out as a mistake.
#[must_use]
pub fn named(text: &str, values: &[&str]) -> String {
    values
        .iter()
        .enumerate()
        .filter(|(_, value)| !value.is_empty())
        .fold(text.to_owned(), |said, (at, value)| {
            let literal = format!("'{}'", value.replace('\'', "''"));
            said.replace(&literal, &format!(":v{}", at + 1))
        })
}

/// What the model is sent when the planner refused its query.
#[must_use]
pub fn fix_request(sql: &str, error: &str) -> String {
    format!(
        "The database refused this query:\n```sql\n{sql}\n```\nIt said: {error}\n\
         Write it again, correctly, with the same rules. Answer with the query alone, in one ```sql block."
    )
}

/// What the model is told when it says what the rows answer.
/// The planner's words with each value replaced by its name (`:v1`…), so
/// what goes back to the model never quotes one. Only whole words are
/// replaced: a value `DE` leaves `DESC` alone.
#[must_use]
pub fn redact(text: &str, values: &[&str]) -> String {
    values
        .iter()
        .enumerate()
        .filter(|(_, value)| !value.is_empty())
        .fold(text.to_owned(), |said, (at, value)| {
            let name = format!(":v{}", at + 1);
            let mut out = String::with_capacity(said.len());
            let mut rest = said.as_str();
            let mut before: Option<char> = None;
            while let Some(found) = rest.find(value) {
                let (head, tail) = rest.split_at(found);
                let after = tail.get(value.len()..).unwrap_or_default();
                let left = head.chars().next_back().or(before);
                let whole = !left.is_some_and(char::is_alphanumeric)
                    && !after.chars().next().is_some_and(char::is_alphanumeric);
                out.push_str(head);
                out.push_str(if whole { &name } else { value });
                before = value.chars().next_back();
                rest = after;
            }
            out.push_str(rest);
            out
        })
}

pub const SUMMARY_RULES: &str = "\
Answer the question from these rows, as an analyst would, in at most three short sentences of plain text. \
Lead with the answer itself: the figure that answers it, said plainly with its unit. \
Then, only if the rows show it, one sentence of context: how it changed, what dominates, \
or a point code noticed as unusual. Then one caveat only if the rows suggest one \
(a period not over yet, very few rows, values left out). \
No lists, no headings, no SQL, no advice, no guesses at causes, nothing the rows don't show.";

#[cfg(test)]
mod tests {
    use super::*;

    /// "The 20 newest flights" came back as a hundred.
    #[test]
    fn a_list_is_as_long_as_the_person_asked() {
        assert!(WRITE_RULES.contains("LIMIT 100, or in the number the person names"));
    }

    #[test]
    fn a_value_the_question_names_is_named_in_the_query_it_is_about() {
        let sql =
            "SELECT 1 WHERE reason = 'damaged' AND who = 'O''Neil' AND other = 'damaged goods'";
        assert_eq!(
            named(sql, &["damaged", "O'Neil", ""]),
            "SELECT 1 WHERE reason = :v1 AND who = :v2 AND other = 'damaged goods'"
        );
    }

    #[test]
    fn values_are_filled_in_outside_quotes_and_comments() {
        let sql = "select x::text from t where a = :v1 and b = ':v2' -- :v1\n and c in (:v2)";
        assert_eq!(
            fill(sql, &["Kids' Clothing", "Shoes"]).unwrap(),
            "select x::text from t where a = 'Kids'' Clothing' and b = ':v2' -- :v1\n and c in ('Shoes')"
        );
        assert_eq!(fill("select :v3", &["a"]), Err(Unfilled::Unknown(3)));
        assert_eq!(fill("select :v1x", &["a"]).unwrap(), "select :v1x");
        assert!(matches!(
            fill("where n = 'Clothing'", &["Clothing"]),
            Err(Unfilled::Literal(_))
        ));
    }

    /// "How many flights a day this month?" has a date and no named value.
    /// Told to write its values as `:v1`, the model did, three times.
    #[test]
    fn a_question_with_no_named_value_is_never_told_to_name_one() {
        let why = fill("select 1 where day >= :v1", &[]).unwrap_err();
        let told = why.told(0);
        assert!(told.contains("use no :v at all"), "{told}");
        assert!(told.contains("Write dates"), "{told}");
        assert!(Unfilled::Unknown(3).told(2).contains(":v1 to :v2"));
        assert!(WRITE_RULES.contains("dates, numbers and anything else are written out"));
    }

    #[test]
    fn the_query_is_taken_from_its_block() {
        assert_eq!(
            sql_of("Here:\n```sql\nSELECT 1;\n```\n").as_deref(),
            Some("SELECT 1")
        );
        assert_eq!(
            sql_of("with a as (select 1) select * from a").as_deref(),
            Some("with a as (select 1) select * from a")
        );
        assert!(sql_of("```sql\nDELETE FROM t\n```").is_none());
        assert!(sql_of("I can't answer that.").is_none());
    }

    #[test]
    fn planner_words_never_quote_a_value() {
        let said = redact(
            r#"invalid input syntax: "DE" near DESC, key (country)=(DE)"#,
            &["DE"],
        );
        assert_eq!(
            said,
            r#"invalid input syntax: ":v1" near DESC, key (country)=(:v1)"#
        );
        assert_eq!(redact("DEDE", &["DE"]), "DEDE");
        assert_eq!(redact("x", &[""]), "x");
    }
}
