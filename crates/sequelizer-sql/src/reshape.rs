//! A question's answer changed in the person's words: "by airline, as
//! bars". The plainest are read here with nobody asked. For the rest the
//! model is told what the question asks and the tables it reads, never a
//! row, and writes it again; code checks that what comes back only reads
//! and still has the question's filters. No IO.

use sequelizer_context::ask::Day;
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::chart::Chart;
use sequelizer_engine::question::{Blank, Step};

use crate::blanks::blanks;
use crate::{Dialect, changes_rows, changes_structure, is_sql, statements, tables_in};

/// A change that needs no model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plain {
    Chart(Chart),
    Step(Step),
}

/// `words` as a change that needs no model: a chart by its name, or a
/// stretch of time. Anything more is `None`, never half of it.
#[must_use]
pub fn plain(words: &str) -> Option<Plain> {
    let words = words.to_lowercase();
    let mut said: Vec<&str> = words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let small = ["as", "a", "an", "the", "show", "it", "in", "chart", "make"];
    let timed = said
        .iter()
        .any(|word| matches!(*word, "by" | "per" | "each" | "every"));
    said.retain(|word| !small.contains(word));
    match said.as_slice() {
        ["by" | "per" | "each" | "every", step] => step_called(step).map(Plain::Step),
        ["hourly"] => Some(Plain::Step(Step::Hour)),
        ["daily"] => Some(Plain::Step(Step::Day)),
        ["weekly"] => Some(Plain::Step(Step::Week)),
        ["monthly"] => Some(Plain::Step(Step::Month)),
        ["quarterly"] => Some(Plain::Step(Step::Quarter)),
        ["yearly"] => Some(Plain::Step(Step::Year)),
        [] => None,
        names if !timed => chart_called(&names.join(" ")).map(Plain::Chart),
        _ => None,
    }
}

fn step_called(word: &str) -> Option<Step> {
    Step::ALL.into_iter().find(|step| step.word() == word)
}

fn chart_called(name: &str) -> Option<Chart> {
    let chart = match name {
        "bar" => Chart::Bars,
        "column" => Chart::Columns,
        "lines" => Chart::Line,
        "pie" | "donut" | "doughnut" => Chart::Share,
        "stacked" | "stacked bars" => Chart::Stacked,
        "number" | "one number" => Chart::Figure,
        "pivot" => Chart::Pivot,
        "heat map" => Chart::Heatmap,
        "rows" => Chart::Table,
        name => {
            let mut all = Chart::ALL.into_iter();
            return all.find(|chart| chart.name().to_lowercase() == name);
        }
    };
    Some(chart)
}

/// What the model is told of a change.
#[derive(Debug, Clone, Copy)]
pub struct Asks<'a> {
    /// What the question is called.
    pub name: &'a str,
    /// What it asks, its filters as `:name`.
    pub sql: &'a str,
    pub blanks: &'a [Blank],
    pub chart: Chart,
    /// The charts its rows can be drawn as now.
    pub suits: &'a [Chart],
    /// The tables it reads, and what is known of them.
    pub about: &'a str,
    /// The database's own SQL, by name.
    pub engine: &'a str,
    pub today: Day,
}

/// The question, changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reshaped {
    /// What changed, in a few words: "By airline, as bars".
    pub said: Box<str>,
    pub chart: Option<Chart>,
    /// What it asks now, where that changed.
    pub sql: Option<Box<str>>,
    /// What this change can't do, in the person's words.
    pub left_out: Vec<Box<str>>,
}

/// Why the model's SQL isn't used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrong {
    /// It isn't one query that only reads.
    NotAQuery,
    /// It lost these filters.
    Lost(Vec<Box<str>>),
    /// It has a `:name` the question hasn't.
    Unknown(Box<str>),
    /// It reads this table, which nobody told it of.
    Elsewhere(Name),
}

impl Wrong {
    /// Said to the model, to put it right.
    #[must_use]
    pub fn told(&self) -> String {
        match self {
            Self::NotAQuery => "The SQL must be one query that only reads.".to_owned(),
            Self::Lost(names) => format!(
                "The SQL lost {}. Every filter must still hold what it held.",
                names.join(" and ")
            ),
            Self::Unknown(name) => format!(
                "The question has no filter {name}. Write the value itself, or leave it out."
            ),
            Self::Elsewhere(table) => {
                format!("{table} isn't one of the tables you were told of.")
            }
        }
    }
}

const RULES: &str = "\
You change how one saved question is answered, as a person asks. Change only what they ask for; keep every other column, condition, name and order as it is.
Answer in these lines and nothing else:

said: what changed, in at most eight words, as a person would say it
chart: one of the charts below, only if it should be drawn another way
not: what they asked that can't be done here, in their words alone
sql:
the whole query, only if it changes

- A change of drawing alone has no `sql:`, if the rows suit that chart as they are. If they don't, change the query too, to what the chart needs, and still tell rows apart by all they were: flights by airline as a line is flights by month and airline.
- Only for a share or a funnel of more than eight names: keep the seven largest and add up the rest as Other. Anywhere else leave every name in; the charts do that themselves.
- `:name` marks a filter people set. Keep each one, compared with the same column. Never add one: write a new value itself.
- Name every column plainly, in words people read. What rows are told apart by comes first, figures last.
- Use only the tables below. Use what is recorded about them, codes above all, before guessing.
- A join must not count a row twice.
- Words that ask for nothing that can be changed here get only a `not:` line.";

/// What the model is told before the words.
#[must_use]
pub fn preamble(asks: &Asks<'_>) -> String {
    let charts: Vec<String> = Chart::ALL
        .into_iter()
        .map(|chart| format!("{} ({})", chart.key(), chart.needs()))
        .collect();
    let suits: Vec<&str> = asks.suits.iter().map(|chart| chart.key()).collect();
    let filters: Vec<String> = asks
        .blanks
        .iter()
        .map(|blank| format!(":{} ({})", blank.name, blank.called))
        .collect();
    let filters = if filters.is_empty() {
        "It has no filters.".to_owned()
    } else {
        format!("Its filters: {}.", filters.join(", "))
    };
    format!(
        "{RULES}\n\nCharts, and what each needs: {}.\nIts rows suit these as they are: {}.\nToday is {}, a {}. The SQL is {}'s.\n\n\
         The question is \"{}\", drawn as {}. {filters}\n\n{}\n\n{}",
        charts.join(", "),
        suits.join(", "),
        asks.today.iso(),
        asks.today.weekday_name(),
        asks.engine,
        asks.name,
        asks.chart.key(),
        asks.sql.trim(),
        asks.about.trim()
    )
}

/// The words again, with what was wrong with the last answer.
#[must_use]
pub fn again(words: &str, sql: &str, wrong: &str) -> String {
    format!(
        "{words}\n\nYou answered with this, which can't be used:\n{}\n\n{}\nAnswer again, whole.",
        sql.trim(),
        wrong.trim()
    )
}

/// The model's answer; `None` where it says nothing that can be used.
#[must_use]
pub fn read(answer: &str) -> Option<Reshaped> {
    let mut found = Reshaped::default();
    let mut lines = answer.lines();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if let Some(said) = line.strip_prefix("said:") {
            found.said = said.trim().trim_end_matches('.').into();
        } else if let Some(chart) = line.strip_prefix("chart:") {
            found.chart = Chart::of_key(chart.trim().trim_matches('`'));
        } else if let Some(words) = line.strip_prefix("not:")
            && !words.trim().is_empty()
        {
            found.left_out.push(words.trim().into());
        } else if let Some(first) = line.strip_prefix("sql:") {
            // The rest is the query, fenced or not.
            let rest: Vec<&str> = std::iter::once(first)
                .chain(lines.by_ref())
                .filter(|line| !line.trim_start().starts_with("```"))
                .collect();
            let sql = rest.join("\n");
            let sql = sql.trim().trim_end_matches(';').trim_end();
            found.sql = (!sql.is_empty()).then(|| sql.into());
        }
    }
    let changes = found.chart.is_some() || found.sql.is_some();
    (changes || !found.left_out.is_empty()).then_some(found)
}

/// Whether `sql` can stand in the question's place: one query that only
/// reads the tables in `told`, with every filter it had and no other.
pub fn check(
    dialect: Dialect,
    sql: &str,
    had: &[Blank],
    told: &[Name],
    catalog: &Catalog,
    search_path: &[&str],
) -> Result<(), Wrong> {
    let reads = statements(dialect, sql).len() == 1
        && is_sql(dialect, sql, catalog, search_path)
        && !changes_rows(dialect, sql)
        && !changes_structure(dialect, sql);
    if !reads {
        return Err(Wrong::NotAQuery);
    }
    let has = blanks(dialect, sql, catalog, search_path);
    let lost: Vec<Box<str>> = had
        .iter()
        .filter(|blank| !has.iter().any(|found| *found.name == *blank.name))
        .map(|blank| format!(":{}", blank.name).into())
        .collect();
    if !lost.is_empty() {
        return Err(Wrong::Lost(lost));
    }
    if let Some(new) = has
        .iter()
        .find(|found| !had.iter().any(|blank| *blank.name == *found.name))
    {
        return Err(Wrong::Unknown(format!(":{}", new.name).into()));
    }
    tables_in(dialect, sql, catalog, search_path)
        .into_iter()
        .find(|table| !told.contains(table))
        .map_or(Ok(()), |table| Err(Wrong::Elsewhere(table)))
}

#[cfg(test)]
mod tests {
    use sequelizer_context::{Column, Table};

    use super::*;

    const PG: Dialect = Dialect::Postgres;

    #[test]
    fn plain_changes_need_no_model() {
        for (words, want) in [
            ("bars", Plain::Chart(Chart::Bars)),
            ("as a bar chart", Plain::Chart(Chart::Bars)),
            ("Show it as a line", Plain::Chart(Chart::Line)),
            ("pie", Plain::Chart(Chart::Share)),
            ("as a pivot table", Plain::Chart(Chart::Pivot)),
            ("by week", Plain::Step(Step::Week)),
            ("per month.", Plain::Step(Step::Month)),
            ("daily", Plain::Step(Step::Day)),
        ] {
            assert_eq!(plain(words), Some(want), "{words}");
        }
        // Half of what is asked is never done as if it were all.
        for words in [
            "",
            "by airline",
            "by week, as bars",
            "only bars",
            "weekly bars",
            "per week and airline",
            "without cancelled ones",
        ] {
            assert_eq!(plain(words), None, "{words}");
        }
    }

    #[test]
    fn an_answer_is_read_line_by_line() {
        let read = read(
            "said: By airline, as bars.\nchart: bars\nnot: in euros\nsql:\n```sql\n\
             SELECT carrier,\n  count(*) AS flights\nFROM flights;\n```",
        )
        .unwrap();
        assert_eq!(&*read.said, "By airline, as bars");
        assert_eq!(read.chart, Some(Chart::Bars));
        assert_eq!(
            read.sql.as_deref(),
            Some("SELECT carrier,\n  count(*) AS flights\nFROM flights")
        );
        assert_eq!(*read.left_out, ["in euros".into()]);
    }

    #[test]
    fn an_answer_that_changes_nothing_is_none() {
        for answer in ["", "I can't.", "said: Nothing", "chart: sparkles", "sql:\n"] {
            assert_eq!(read(answer), None, "{answer}");
        }
        assert!(read("not: from another planet").is_some());
    }

    fn table(name: &str, columns: &[&str]) -> Table {
        let columns = columns.iter().map(|column| Column::new(column, "text"));
        Table::new(Name::new("public", name), columns.collect())
    }

    #[test]
    fn only_a_reading_query_with_every_filter_is_used() {
        let catalog = Catalog::new(vec![
            table("flights", &["carrier", "at"]),
            table("staff", &["name"]),
        ]);
        let had = [Blank::named("since")];
        let told = [Name::new("public", "flights")];
        let check = |sql| check(PG, sql, &had, &told, &catalog, &["public"]);
        assert_eq!(
            check("SELECT carrier, count(*) FROM flights WHERE at >= :since GROUP BY 1"),
            Ok(())
        );
        assert_eq!(
            check("SELECT carrier FROM flights"),
            Err(Wrong::Lost(vec![":since".into()]))
        );
        assert_eq!(
            check("SELECT carrier FROM flights WHERE at >= :since AND carrier = :who"),
            Err(Wrong::Unknown(":who".into()))
        );
        assert_eq!(
            check("SELECT name FROM staff, flights WHERE at >= :since"),
            Err(Wrong::Elsewhere(Name::new("public", "staff")))
        );
        for sql in [
            "DELETE FROM flights WHERE at >= :since",
            "SELECT carrier FROM flights WHERE at >= :since; DROP TABLE flights",
            "WITH gone AS (DELETE FROM flights WHERE at >= :since RETURNING *) SELECT * FROM gone",
            "",
        ] {
            assert_eq!(check(sql), Err(Wrong::NotAQuery), "{sql}");
        }
    }
}
