//! Understanding a question: the model reads what the person actually
//! asked, beside the tables, what is known of them and the team's words,
//! and decides what was meant. It answers with a line for each thing it
//! decided and the query ([`Answer`]); those lines become the reading the
//! person sees and can change. Code never decides what was meant: it
//! checks that what the lines name is here, and fills in the values it
//! gave a name (`:v1`), which are never sent.

use std::fmt::Write as _;

use super::period::{Day, Period, When, when};
use super::propose::{found, plain, table_called};
use super::reading::{Grain, Ground, How, Meaning, Outcome, Part, Reading, Role, Source, others};
use super::saved::{self, Saved};
use super::text::normal;
use super::write::sql_of;
use crate::facts::{Touch, holds_number, holds_truth, month_name, render, render_answering};
use crate::{Budget, Name, select_with};

/// The most tokens of tables and facts sent with a question.
const TOKENS: usize = 3_000;
/// The most tables sent.
const TABLES: usize = 12;
/// The longest a line's parts may be, in characters.
const WORDS: usize = 80;
const WHAT: usize = 160;
/// The most readings a question back offers.
const OPTIONS: usize = 4;

/// What the model is told when it answers a question.
pub const UNDERSTAND_RULES: &str = "\
You are a careful data analyst. A person asks about their database in their own words, loosely, as people talk. \
Work out what they actually ask, with the conversation before it, and answer it with one read-only query.

Deciding what they mean:
- Go by their words, the conversation, and the tables. Take the plain, everyday reading, no narrower and no wider.
- The team's words are definitions, for when the person asks for that very thing. A question that only shares a word with one isn't asking for it: \
\"loans\" are all the loans, though \"Overdue loan\" is a word of theirs.
- Every condition in the query comes from the person's words, from the conversation, or from something known that says rows never count (tests, deleted rows, duplicates). \
Where what is known keeps only some rows because of a definition (only those over a size, say), that isn't a rule: use it only when the person asks for that.
- A follow-up goes on from the question before: keep what it doesn't change, and answer the whole of what it asks now. When it asks for something else, start afresh.
- Data often ends long before today. When a time is relative (this month, lately) or comes without its year, make sure of when the data is from. \
When it has nothing for that time, answer for the latest such time it has, and say so in the note.

Answer in this form and nothing else: what a list of conversations would call it, in two to six words; a line for each thing you decided, with their words first and then what that is here; then the query in one ```sql block.
title: Overdue loans up north by month
measure: loans | public.loans
filter: overdue | public.loans.returned_at is empty
filter: from the north branch | public.branches.name = North
time: this month | 2019-06-01 to 2019-06-30 | guess
by: per month | month
chart: columns
note: The loans end on 30 June 2019, so this is June 2019.
What it is here is one of: a table, for its rows; schema.table.column; schema.table.column = value; term and its name; \
two dates, both included; or a few plain words. \
End a line with | guess only when someone could well have meant something else by their words. \
Write a note only when the person must know it to read the answer rightly, as when the time was moved: one short sentence, never of what you left out or didn't use.

Why a figure changed, or what drove it, is asked so: the query is that figure alone over time, in the stretch they speak of (by month, for a month), \
from well before the change to after it, split by nothing else; and beside the other lines goes the first day of the stretch that changed:
why: 2019-06-01
Which parts of the rows made the change is then worked out from your query: don't look for it yourself.

The chart line says how the answer is best seen. The one they ask for (a pie is a share), else the one that shows what the question is really about:
- columns, line: a figure over time; line for many points, or several names compared over time.
- area: how much there is of one thing over time.
- stacked: what a figure is made of, for each time or each name: how a mix changed, orders of each region by status.
- bars: names ranked by a figure.
- share: the parts of one whole, twelve at most.
- heatmap: two things crossed, many of each: when it is busiest, by weekday and hour.
- pivot: several figures, or three things, told apart at once.
- scatter: two figures of each of many things, held against each other: whether the one goes with the other.
- funnel: steps in their order, each reached by fewer.
- goal 50000: a figure against a target they name.
- figure: one number. table: a list of records, or what no drawing helps with.
Write the query to give the chart its rows: what they are told apart by first, the figures last, and for stacked and heatmap a row for each pair. \
Two things are crossed only where the question is about both. When they ask only to see the answer before in another way, its query stays as it was, unless that chart needs other rows.

Three other answers are possible:
- When it isn't a question about what the data holds (how to do something, help with SQL, an error, the server, chat), answer only: data: no
- When what you were given or have looked up already answers it without a query (what a column means, which years there are), answer in a sentence or two of plain words. Never a figure you haven't seen.
- When two readings would give clearly different answers and nothing tells which, ask, in place of the query, about one thing at most: \
measure: sales | ask | public.orders.total | public.invoices.amount
Ask seldom. Usually one reading is likelier: take it and mark it as a guess.

The query:
- Use only the tables and columns given, or that you looked up. A term's SQL is used as written.
- A value given a name (:v1, :v2 and so on) is written as that name, in the lines and in the query, never as a literal: it is filled in afterwards. \
There are no other names: dates, numbers and anything else are written out as literals.
- Show what people read: a name rather than its code or id where a table given has it, a month as its first day rather than its number, unless they ask otherwise.
- A list of rows ends in LIMIT 100, or in the number the person names (the 20 newest: LIMIT 20); a total or a summary has no LIMIT.
- Group by what they asked for and nothing more: a column put beside a name must never split its row in two.
- Which is the most, the best or the worst is answered with the first ten, that one on top: it says more beside the next ones.
- An average, a ratio, a smallest or a largest is of what was really recorded. Some columns write \"not known\" as 0, -1 or a blank (a weight of 0, a price of -1): \
where that value can't be a real one, leave it out, and say so in the note.
- Beside an average for each of several groups, show how many it is of: one of a single row says little.
- Counting for each name there is, rows that have none are a group of their own, said as such (No publisher): don't let a join drop them without a word. \
Which one is the most is asked of those that have a name.
- Money kept in cents (a column called cents or price_cents, or one said to be in cents) is shown in whole units, as people speak of it: \
divide by 100.0, last of all, and name the column for what it is (revenue, never revenue_cents). An amount they name is in whole units too: \
over 50 is cents > 5000. Only when they ask for cents do cents stay cents.
- Two things crossed (a pivot table, one thing by another) are a row for each pair, never a column for each value: they are turned when they are shown.
- Figures over time are in time's order. Name each result column plainly, in a few words.
Before you answer, hold the query against the question once more: would its rows answer exactly what was asked?";

/// Whether the question asks for its answer as a pivot table.
#[must_use]
pub fn asks_pivot(question: &str) -> bool {
    let words = question.to_lowercase();
    ["pivot", "crosstab", "cross tab", "cross-tab"]
        .iter()
        .any(|word| words.contains(word))
}

/// Said after the rules where it may look when a table's rows are from.
pub const SPAN_RULES: &str = "\
\n\ntime_span says when a table's oldest and newest rows are from. Use it before you settle a relative time or one without its year, \
unless the conversation already shows it.";

/// A value the conversation has settled: the model is told where it is and gets its name (`:v1`, from its place), never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// The person's words for it.
    pub words: Box<str>,
    pub table: Name,
    pub column: Box<str>,
    pub value: Box<str>,
}

/// What a question is sent with.
#[derive(Debug, Clone, Copy)]
pub struct Asks<'a> {
    pub question: &'a str,
    pub engine: &'a str,
    /// What the conversation settled before it.
    pub earlier: &'a str,
    pub known: &'a [Known],
    /// The team's saved queries nearest the question.
    pub saved: &'a [Saved],
    /// How it was read, once the person has changed something about it.
    pub reading: Option<&'a Reading>,
    /// The parts of that reading the person settled themselves.
    pub settled: &'a [Part],
    /// Words the person took out of the question.
    pub without: &'a [Box<str>],
}

/// What the model is sent: the tables and what is known first, the
/// question last.
#[must_use]
pub fn understand_request(asks: &Asks<'_>, ground: &Ground<'_>) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    asks.write(&mut out, ground).ok();
    out
}

impl Asks<'_> {
    fn write(&self, out: &mut String, ground: &Ground<'_>) -> std::fmt::Result {
        let today = ground.today;
        writeln!(
            out,
            "The database is {}. Today is {} {}.",
            self.engine,
            today.weekday_name(),
            today.iso()
        )?;
        if let Some(starts) = ground.about.and_then(|about| about.year_starts) {
            let month = month_name(starts).unwrap_or("January");
            writeln!(out, "The team's year and its quarters start in {month}.")?;
        }
        if let Some(about) = ground.about {
            out.push_str(&render_answering(about));
        }
        self.tables(out, ground)?;
        if let Some(about) = ground.about.filter(|about| !about.terms.is_empty()) {
            out.push_str("\nThe team's words, for when the question asks for that very thing:\n");
            for term in &about.terms {
                writeln!(out, "- {}: {} — {}", term.name, term.means, term.sql)?;
            }
        }
        if !self.known.is_empty() {
            out.push_str("\nWords that are values here, by name:\n");
            for (at, known) in self.known.iter().enumerate() {
                writeln!(
                    out,
                    ":v{}: “{}”, in {}.{}",
                    at + 1,
                    known.words,
                    known.table,
                    known.column
                )?;
            }
        }
        out.push_str(&saved::told(self.saved));
        if !self.earlier.trim().is_empty() {
            write!(
                out,
                "\nThe conversation before:\n{}\n",
                self.earlier.trim_end()
            )?;
        }
        write!(out, "\nThe question: {}\n", self.question)?;
        self.said(out)
    }

    /// The tables the question's words reach, with what is known of each;
    /// all there are where they fit.
    fn tables(&self, out: &mut String, ground: &Ground<'_>) -> std::fmt::Result {
        let facts: Vec<(&Name, String)> = ground
            .facts
            .iter()
            .map(|(name, facts)| (name, render(name, facts, &Touch::All)))
            .collect();
        let described: Vec<(&Name, &str)> = facts
            .iter()
            .map(|(name, said)| (*name, said.as_str()))
            .collect();
        let mut words = format!("{} {}", self.question, self.earlier);
        for known in self.known {
            write!(words, " {}", known.table)?;
        }
        for table in self.reading.iter().flat_map(|reading| reading.tables()) {
            write!(words, " {table}")?;
        }
        let budget = Budget::default()
            .with_tokens(TOKENS)
            .with_max_tables(TABLES);
        let picked = select_with(ground.catalog, &words, budget, &described).tables;
        let rest = ground
            .catalog
            .tables()
            .iter()
            .filter(|table| picked.iter().all(|p| p.name != table.name));
        out.push_str("\nThe tables:\n");
        let (from, most) = (out.len(), TOKENS * 4);
        let mut sent = 0;
        for table in picked.iter().copied().chain(rest).take(TABLES) {
            let card = crate::card::Card(table).to_string();
            let about = described
                .iter()
                .find(|(name, _)| **name == table.name)
                .map_or("", |(_, said)| *said);
            // The best match goes whatever its size.
            if sent > 0 && out.len() - from + card.len() + about.len() > most {
                continue;
            }
            writeln!(out, "{card}{}", about.trim_end())?;
            sent += 1;
        }
        let left = ground.catalog.readable().count().saturating_sub(sent);
        if left > 0 {
            writeln!(out, "({left} more tables and views aren't shown.)")?;
        }
        Ok(())
    }

    /// What the person has said of its reading.
    fn said(&self, out: &mut String) -> std::fmt::Result {
        let Some(reading) = self.reading else {
            return Ok(());
        };
        let (theirs, mine): (Vec<&Part>, Vec<&Part>) = reading
            .parts
            .iter()
            .partition(|part| self.settled.iter().any(|said| said.same_words(part)));
        if !theirs.is_empty() {
            out.push_str("\nThe person said what these mean. Hold to it exactly:\n");
            for part in theirs {
                writeln!(out, "{}", part.line(self.known))?;
            }
        }
        if !self.without.is_empty() {
            writeln!(
                out,
                "\nThe person took this out of the question: {}",
                self.without.join("; ")
            )?;
        }
        if !mine.is_empty() {
            out.push_str("\nYou read the rest so before:\n");
            for part in mine {
                writeln!(out, "{}", part.line(self.known))?;
            }
        }
        Ok(())
    }
}

/// What the model answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// It isn't a question about what the data holds.
    Elsewhere,
    /// The whole answer, in words.
    Words(String),
    /// It needs the person to say which of a few readings is meant.
    Asks(Reading),
    /// How it was read, and the query.
    Query {
        reading: Reading,
        /// What the person must know to read the answer rightly.
        note: Option<Box<str>>,
        /// What the conversation is called, if it began with this.
        title: Option<Box<str>>,
        /// The chart that answers best, where it said one.
        chart: Option<Box<str>>,
        /// The person asks why the figure of the stretch that starts this
        /// day is another than before.
        why: Option<Day>,
        sql: String,
    },
}

/// Reads the model's answer; `None` when it is none of them: lines with
/// no query, or a block that isn't one read-only query.
#[must_use]
pub fn read_answer(answer: &str, ground: &Ground<'_>, known: &[Known]) -> Option<Answer> {
    let mut parts: Vec<Part> = Vec::new();
    let mut note: Option<Box<str>> = None;
    let mut title: Option<Box<str>> = None;
    let mut why = None;
    let mut chart: Option<Box<str>> = None;
    let said = answer.split("```").next().unwrap_or_default();
    for line in said.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ', '`']);
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let rest = rest.trim().trim_matches('`');
        match key.trim().to_ascii_lowercase().as_str() {
            "data" if rest.to_ascii_lowercase().starts_with("no") => {
                return Some(Answer::Elsewhere);
            }
            "title" if !rest.is_empty() => {
                title = Some(cut(rest.trim_matches(['"', '.']), WORDS).into());
            }
            "chart" if !rest.is_empty() => chart = Some(cut(rest, WORDS).into()),
            "why" => why = rest.get(..10).and_then(|day| Day::said(day, ground.today)),
            "note" if !rest.is_empty() => note = Some(cut(rest, WHAT * 2).into()),
            key => {
                if let Some(role) = Role::called(key)
                    && let Some(part) = read_part(role, rest, ground, known)
                {
                    add_part(&mut parts, part, known);
                }
            }
        }
    }
    let asks = |part: &Part| matches!(part.outcome, Outcome::Several(_));
    if let Some(sql) = sql_of(answer) {
        for part in &mut parts {
            // It wrote the query all the same: its first reading is a guess.
            if let Outcome::Several(meanings) = &part.outcome
                && let [first, rest @ ..] = meanings.as_slice()
            {
                part.outcome = Outcome::Assumed {
                    meaning: first.clone(),
                    others: rest.to_vec(),
                };
            }
        }
        return Some(Answer::Query {
            reading: Reading { parts },
            note,
            title,
            chart,
            why,
            sql,
        });
    }
    if parts.iter().any(asks) {
        return Some(Answer::Asks(Reading { parts }));
    }
    let words = answer.trim();
    (parts.is_empty() && note.is_none() && !words.is_empty() && !answer.contains("```"))
        .then(|| Answer::Words(words.to_owned()))
}

/// Adds what a line decided, unless one before it decided the same of the
/// same words ("last month" as a filter, then as the time): that is one
/// thing to the person, a guess if either was, and a time if either was.
fn add_part(parts: &mut Vec<Part>, part: Part, known: &[Known]) {
    let decided = |part: &Part| {
        let line = part.line(known);
        line.split_once(": ").map(|(_, what)| what.to_lowercase())
    };
    let now = decided(&part);
    let same = parts
        .iter_mut()
        .find(|said| said.meaning().is_some() && decided(said) == now);
    let Some(said) = same else {
        parts.push(part);
        return;
    };
    if part.role == Role::Time {
        said.role = part.role;
    }
    if matches!(part.outcome, Outcome::Assumed { .. }) {
        said.outcome = part.outcome;
    }
}

/// One line: `their words | what it is`, `… | guess`, or
/// `their words | ask | one | another`.
fn read_part(role: Role, rest: &str, ground: &Ground<'_>, known: &[Known]) -> Option<Part> {
    let mut fields = rest.split('|').map(str::trim).filter(|f| !f.is_empty());
    let words = cut(
        fields.next()?.trim_matches(['"', '\u{201c}', '\u{201d}']),
        WORDS,
    );
    let fields: Vec<&str> = fields.collect();
    let outcome = match fields.as_slice() {
        [] => Outcome::One(plain_words(words, words)),
        [ask, options @ ..] if ask.eq_ignore_ascii_case("ask") => {
            let options: Vec<Meaning> = options
                .iter()
                .take(OPTIONS)
                .map(|what| meaning(role, (words, what), ground, known))
                .collect();
            match options.len() {
                0 => return None,
                1 => Outcome::One(options.into_iter().next()?),
                _ => Outcome::Several(options),
            }
        }
        [what, rest @ ..] => {
            let taken = meaning(role, (words, what), ground, known);
            let guessed = rest.iter().any(|f| f.eq_ignore_ascii_case("guess"))
                || (role == Role::Time && year_unsaid(words, ground));
            if guessed {
                Outcome::Assumed {
                    others: others(role, words, ground, &taken.source),
                    meaning: Meaning {
                        chip: format!("{words} → {}", taken.chip).into(),
                        tip: format!(
                            "“{words}” could mean something else: taken as {}. Press to change it.",
                            taken.chip
                        )
                        .into(),
                        source: taken.source,
                    },
                }
            } else {
                Outcome::One(taken)
            }
        }
    };
    Some(Part {
        role,
        words: words.into(),
        outcome,
    })
}

/// Whether `words` name a quarter, or this or last year, and nobody has
/// said when the team's year starts. A year by its number is itself.
fn year_unsaid(words: &str, ground: &Ground<'_>) -> bool {
    let starts = ground.about.and_then(|about| about.year_starts);
    let numbered = normal(words)
        .trim_start_matches("in ")
        .chars()
        .all(|c| c.is_ascii_digit());
    !numbered
        && matches!(
            when(words, ground.today, starts),
            Some(When::YearUnknown(_))
        )
}

/// What a line's right side is, checked against what is here: anything
/// that isn't a place, a value, a time or a term stays the model's words.
fn meaning(
    role: Role,
    (words, what): (&str, &str),
    ground: &Ground<'_>,
    known: &[Known],
) -> Meaning {
    let what = cut(what.trim_matches(['`', '"']), WHAT);
    term(words, what, ground)
        .or_else(|| period(words, what, ground.today))
        .or_else(|| value(words, what, ground, known))
        .or_else(|| place(words, what, ground))
        .or_else(|| grain(role, words, what))
        .unwrap_or_else(|| plain_words(words, what))
}

fn plain_words(words: &str, what: &str) -> Meaning {
    Meaning {
        chip: what.into(),
        tip: format!("“{words}” → {what}").into(),
        source: Source::Words,
    }
}

fn term(words: &str, what: &str, ground: &Ground<'_>) -> Option<Meaning> {
    let bare = what.strip_prefix("the ").unwrap_or(what);
    let (first, name) = bare.split_once(' ')?;
    if !first.trim_end_matches(':').eq_ignore_ascii_case("term") {
        return None;
    }
    let name = normal(name);
    let term = ground
        .about?
        .terms
        .iter()
        .find(|term| normal(term.name.as_str()) == name)?;
    Some(Meaning {
        chip: term.name.as_str().into(),
        tip: format!("“{words}” → the term {}: {}", term.name, term.sql).into(),
        source: Source::Term {
            name: term.name.as_str().into(),
            sql: term.sql.clone(),
        },
    })
}

/// `2019-06-01 to 2019-06-30`, both days included, or one day.
fn period(words: &str, what: &str, today: Day) -> Option<Meaning> {
    let day = |text: &str| Day::said(text.trim(), today).filter(|_| text.trim().len() == 10);
    let (from, last) = match what.split_once(" to ") {
        Some((from, last)) => (day(from)?, day(last)?),
        None => (day(what)?, day(what)?),
    };
    if last < from {
        return None;
    }
    let until = last.plus_days(1);
    let period = Period {
        from,
        until,
        so_far: until > today && from <= today,
    };
    Some(Meaning {
        chip: period.said(today).into(),
        tip: format!("“{words}” → {from} up to {last}").into(),
        source: Source::Period(period),
    })
}

/// `schema.table.column = value`, or `= :v1`. A number's or a yes-or-no
/// column's isn't a value to look for: it stays as it is said.
fn value(words: &str, what: &str, ground: &Ground<'_>, known: &[Known]) -> Option<Meaning> {
    let (left, right) = what.split_once(" = ")?;
    let (table, column) = found(left.trim(), ground)?;
    let named = right
        .trim()
        .strip_prefix(":v")
        .and_then(|n| n.parse::<usize>().ok()?.checked_sub(1))
        .and_then(|at| known.get(at));
    let (value, how) = match named {
        Some(known) => (known.value.clone(), How::Named), // the reading's own
        None if right.trim().starts_with(':') => return None,
        None => (plain(right)?, How::Proposed),
    };
    let texts = !holds_number(&column.type_name) && !holds_truth(&column.type_name);
    texts.then(|| Meaning {
        chip: format!("{} = {value}", column.name).into(),
        tip: format!("“{words}” → {}.{} = {value}", table.name, column.name).into(),
        source: Source::Value {
            table: table.name.clone(),
            column: column.name.clone(),
            value,
            how,
        },
    })
}

/// A column, or a table for its rows.
fn place(words: &str, what: &str, ground: &Ground<'_>) -> Option<Meaning> {
    if let Some((table, column)) = found(what, ground) {
        return Some(Meaning {
            chip: format!("{}.{}", table.name.table, column.name).into(),
            tip: format!("“{words}” → {}.{}", table.name, column.name).into(),
            source: Source::Column {
                table: table.name.clone(),
                column: column.name.clone(),
            },
        });
    }
    let table = table_called(what, ground)?;
    Some(Meaning {
        chip: table.name.table.clone(),
        tip: format!("“{words}” → rows of {}", table.name).into(),
        source: Source::Table(table.name.clone()),
    })
}

fn grain(role: Role, words: &str, what: &str) -> Option<Meaning> {
    let of = |text: &str| normal(text).split(' ').find_map(Grain::of);
    let grain = (role == Role::By).then(|| of(what).or_else(|| of(words)))??;
    Some(Meaning {
        chip: format!("by {}", grain.key()).into(),
        tip: format!("“{words}” → each {}", grain.key()).into(),
        source: Source::Grain(grain),
    })
}

/// `text` cut to `most` characters.
fn cut(text: &str, most: usize) -> &str {
    text.char_indices()
        .nth(most)
        .map_or(text, |(at, _)| text.get(..at).unwrap_or(text))
}

/// The texts `sql` holds `column` against (`forename = 'Lewis'`), as they
/// are quoted there, and whether each is only where a range begins or ends
/// (`placed_at >= '2026-11-01'`).
fn asked_of<'s>(sql: &'s str, column: &str) -> impl Iterator<Item = (&'s str, bool)> {
    // Between quotes is every second piece; a doubled quote only splits one
    // that then matches nothing, which is safe here.
    let mut held = None;
    sql.split('\'').enumerate().filter_map(move |(at, piece)| {
        if at % 2 == 0 {
            // The next of a list is held against the same column.
            if piece.trim() != "," {
                held = compared(piece);
            }
            return None;
        }
        let (name, ranged) = held?;
        name.eq_ignore_ascii_case(column).then_some((piece, ranged))
    })
}

/// The column named last in `before`, where a comparison follows it, and
/// whether that is with a range's end.
fn compared(before: &str) -> Option<(&str, bool)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let before = before.trim_end();
    // `lower('…')`: what is compared stands before the function's name.
    let before = match before.strip_suffix('(').map(str::trim_end) {
        Some(called) => {
            let outside = called.trim_end_matches(word);
            let name = called.get(outside.len()..).unwrap_or_default();
            if name.eq_ignore_ascii_case("in") {
                called
            } else {
                outside.trim_end()
            }
        }
        None => before,
    };
    let left = before.trim_end_matches(['=', '<', '>', '!', '~', '*']);
    let sign = before.get(left.len()..).unwrap_or_default();
    let ranged = matches!(sign, "<" | "<=" | ">" | ">=");
    let left = if left.len() < before.len() {
        left
    } else {
        // `like`, `ilike`, `in`, with `not` before them or without.
        let (left, last) = before.rsplit_once(char::is_whitespace)?;
        if !["like", "ilike", "in"].contains(&&*last.to_ascii_lowercase()) {
            return None;
        }
        let left = left.trim_end();
        left.rsplit_once(char::is_whitespace)
            .filter(|(_, last)| last.eq_ignore_ascii_case("not"))
            .map_or(left, |(left, _)| left)
    };
    let left = left.trim_end().trim_end_matches([')', '"']);
    let name = left.rsplit(|c: char| !word(c)).next()?;
    (!name.is_empty()).then_some((name, ranged))
}

/// Whether `value` is only where a range of `column` begins or ends in
/// `sql`: no row need have it, and that none does says nothing.
#[must_use]
pub fn ends_a_range(sql: &str, column: &str, value: &str) -> bool {
    let value = value.replace('\'', "''");
    !holds_against(sql, column, &value) && asked_of(sql, column).any(|(text, _)| text == value)
}

/// Whether `sql` holds `column` against `value` itself: only then does it
/// say anything that no row has it. "Lewis Hamilton" is two columns, and
/// `at >= '2026-11-01'` asks for no row at that very moment.
#[must_use]
pub fn holds_against(sql: &str, column: &str, value: &str) -> bool {
    let value = value.replace('\'', "''");
    asked_of(sql, column).any(|(text, ranged)| text == value && !ranged) || {
        // One with a quote of its own is in pieces above.
        value.contains('\'') && sql.contains(&format!("'{value}'"))
    }
}

/// Each value a line says as the query writes it: a line may explain it
/// (`carrier = AA (American Airlines)`) where only `'AA'` is asked of the
/// data, and the next question goes on from what was asked. One the query
/// asks for some other way is only words.
fn as_written(reading: &mut Reading, sql: &str) {
    for part in &mut reading.parts {
        let (Outcome::One(meaning) | Outcome::Assumed { meaning, .. }) = &mut part.outcome else {
            continue;
        };
        let Source::Value {
            column,
            value,
            how: How::Proposed,
            ..
        } = &mut meaning.source
        else {
            continue;
        };
        let explained = |literal: &&str| {
            value.match_indices(literal).any(|(at, _)| {
                let edge = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
                let (before, rest) = value.split_at(at);
                edge(before.chars().next_back())
                    && edge(rest.get(literal.len()..).and_then(|r| r.chars().next()))
            })
        };
        if holds_against(sql, column, value) {
            continue;
        }
        let asked = asked_of(sql, column)
            .map(|(literal, _)| literal)
            .filter(|literal| !literal.trim().is_empty())
            .filter(explained)
            .max_by_key(|literal| literal.len());
        if let Some(asked) = asked {
            meaning.chip = meaning.chip.replace(&**value, asked).into();
            *value = asked.into();
        } else {
            // The query asks for it some other way: what the line says is
            // the model's words, never a value the next question goes on from.
            meaning.source = Source::Words;
        }
    }
}

/// `reading` held against its query: its values as `sql` writes them, and
/// a part for each value `sql` names that its lines didn't say, so the
/// person sees every condition and none is sent on unnamed.
#[must_use]
pub fn with_named(mut reading: Reading, sql: &str, known: &[Known]) -> Reading {
    as_written(&mut reading, sql);
    let told = reading.known();
    for (at, value) in known.iter().enumerate() {
        let name = format!(":v{}", at + 1);
        let used = sql
            .match_indices(&name)
            .any(|(from, _)| !next_is_digit(sql, from + name.len()));
        let said = told
            .iter()
            .any(|t| t.table == value.table && t.column == value.column && t.value == value.value);
        if used && !said {
            reading.parts.push(Part {
                role: Role::Filter,
                words: value.words.clone(),
                outcome: Outcome::One(Meaning {
                    chip: format!("{} = {}", value.column, value.value).into(),
                    tip: format!(
                        "“{}” → {}.{} = {}",
                        value.words, value.table, value.column, value.value
                    )
                    .into(),
                    source: Source::Value {
                        table: value.table.clone(),
                        column: value.column.clone(),
                        value: value.value.clone(),
                        how: How::Named,
                    },
                }),
            });
        }
    }
    reading
}

fn next_is_digit(sql: &str, at: usize) -> bool {
    sql.get(at..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_digit())
}

/// What the model is sent when a value it wrote is in no row. `held` is some
/// of what the column does hold: only that they are short codes is said, as
/// PostgreSQL's `char(2)` would say and a lake's type doesn't, never one of
/// them.
#[must_use]
pub fn absent_request(table: &Name, column: &str, value: &str, held: &[Box<str>]) -> String {
    let codes = code_length(held).map_or_else(String::new, |letters| {
        let s = if letters == 1 { "" } else { "s" };
        format!(" It holds codes of {letters} letter{s}.")
    });
    format!(
        "No row of {table} has {column} = '{value}', in any case.{codes} Look for where it is or how \
         it is written, in this table or one it joins. If nothing here can be it, answer again as \
         you did. {AGAIN}"
    )
}

/// How many letters each of `held` has, where all are codes of one length:
/// `DE`, `FR`. A word as short in small letters is no code.
fn code_length(held: &[Box<str>]) -> Option<usize> {
    let length = held.first()?.len();
    let code = |value: &str| {
        value.len() == length && value.bytes().all(|letter| letter.is_ascii_uppercase())
    };
    (length <= 3 && held.len() > 1 && held.iter().all(|value| code(value))).then_some(length)
}

/// How an answer that goes back is to come again.
pub(super) const AGAIN: &str =
    "Answer in the same form as before: the lines, then the whole query in one ```sql block.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facts::{DatabaseFacts, Facts, Filter, Line, Term};
    use crate::{Catalog, Column, Table};

    #[test]
    fn a_value_not_found_says_the_column_holds_codes_and_never_which() {
        let table = Name::new("main", "customers");
        let told = |held: &[&str]| {
            let held: Vec<Box<str>> = held.iter().map(|&value| value.into()).collect();
            absent_request(&table, "country", "French", &held)
        };
        let codes = told(&["DE", "FR", "GB"]);
        assert!(codes.contains("holds codes of 2 letters."), "{codes}");
        assert!(!codes.contains("DE") && !codes.contains("GB"), "{codes}");
        for held in [
            &["Germany", "France"][..],
            &["paid", "sent"],
            &["DE", "FRA"],
            &["DE"],
            &[],
        ] {
            assert!(!told(held).contains("codes"), "{held:?}");
        }
    }

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "flights"),
                vec![
                    Column::new("carrier", "text"),
                    Column::new("dep_time", "integer"),
                    Column::new("dep_delay", "numeric"),
                    Column::new("month", "integer"),
                    Column::new("time_hour", "timestamptz"),
                ],
            ),
            Table::new(
                Name::new("public", "airlines"),
                vec![Column::new("carrier", "text"), Column::new("name", "text")],
            ),
        ])
    }

    fn about() -> DatabaseFacts {
        DatabaseFacts {
            terms: vec![Term {
                name: Line::new("Cancelled flight").unwrap(),
                also: Vec::new(),
                sql: "COUNT(*) FILTER (WHERE flights.dep_time IS NULL)".into(),
                means: Line::new("A flight that never left.").unwrap(),
            }],
            ..DatabaseFacts::default()
        }
    }

    fn with<T>(test: impl FnOnce(&Ground<'_>) -> T) -> T {
        let (catalog, about) = (catalog(), about());
        test(&Ground {
            catalog: &catalog,
            facts: &[],
            about: Some(&about),
            today: Day::new(2026, 12, 26).unwrap(),
        })
    }

    fn asks(question: &str) -> Asks<'_> {
        Asks {
            question,
            engine: "PostgreSQL 17",
            earlier: "",
            known: &[],
            saved: &[],
            reading: None,
            settled: &[],
            without: &[],
        }
    }

    /// "How many flights" counted cancelled ones, as the team's word for
    /// those has "flight" in it. The word goes as a definition, and the
    /// model's own reading is what holds.
    #[test]
    fn a_word_shared_with_a_term_is_not_that_term() {
        with(|ground| {
            let request = understand_request(&asks("How many flights a day?"), ground);
            assert!(request.contains("asks for that very thing:\n- Cancelled flight:"));
            assert!(request.contains("Today is Saturday 2026-12-26"));
            assert!(request.trim_end().ends_with("How many flights a day?"));
            assert!(UNDERSTAND_RULES.contains("only shares a word with one isn't asking for it"));
            let answer = "measure: flights | public.flights\nby: a day | day\n\
                          ```sql\nSELECT count(*) FROM public.flights\n```";
            let Some(Answer::Query { reading, .. }) = read_answer(answer, ground, &[]) else {
                panic!("a query");
            };
            assert!(reading.settled() && reading.guessed().is_none());
            assert_eq!(
                reading.parts[0].meaning().unwrap().source,
                Source::Table(Name::new("public", "flights"))
            );
            assert_eq!(&*reading.parts[1].meaning().unwrap().chip, "by day");
        });
    }

    /// "And in july?" looked for a carrier called "AA (American Airlines
    /// Inc.)": the line had explained the value the query asked for.
    #[test]
    fn the_chart_the_model_picked_is_read_and_may_be_left_out() {
        with(|ground| {
            let chart = |line: &str| {
                let answer =
                    format!("measure: flights | public.flights\n{line}```sql\nSELECT 1\n```");
                match read_answer(&answer, ground, &[]) {
                    Some(Answer::Query { chart, .. }) => chart,
                    _ => panic!("a query"),
                }
            };
            assert_eq!(chart("chart: stacked\n").as_deref(), Some("stacked"));
            assert_eq!(chart("Chart: heatmap\n").as_deref(), Some("heatmap"));
            assert_eq!(chart("chart:\n"), None);
            assert_eq!(chart(""), None);
        });
    }

    #[test]
    fn a_value_is_kept_as_its_query_writes_it() {
        with(|ground| {
            let value = |line: &str, sql: &str| {
                let answer = format!("{line}\n```sql\n{sql}\n```");
                let Some(Answer::Query { reading, sql, .. }) = read_answer(&answer, ground, &[])
                else {
                    panic!("a query");
                };
                let known = with_named(reading, &sql, &[]).known();
                known
                    .first()
                    .map_or_else(String::new, |k| k.value.to_string())
            };
            let line = "filter: american | public.flights.carrier = AA (American Airlines Inc.)";
            let asks = |of: &str| format!("SELECT 1 FROM flights WHERE carrier = '{of}'");
            assert_eq!(value(line, &asks("AA")), "AA");
            // Not a piece of a word, nor something else the query says; and
            // what the line explains is no value to go on from either.
            assert_eq!(value(line, &asks("Ameri")), "");
            // "None: nothing has forename Lewis Hamilton", as the query
            // held his two names against two columns.
            let both =
                "SELECT 1 FROM a WHERE lower(a.carrier) = 'virgin' AND a.\"name\" ILIKE 'America'";
            let line_of = "filter: him | public.flights.carrier = Virgin America";
            assert_eq!(value(line_of, both), "", "never carried on");
            assert!(!holds_against(both, "carrier", "Virgin America"));
            let split = "SELECT 1 FROM a WHERE carrier = 'Virgin' AND name NOT IN ('America')";
            assert_eq!(value(line_of, split), "Virgin");
            assert!(holds_against(split, "name", "America"));
            assert!(!holds_against(split, "carrier", "America"));
            assert!(holds_against("where name = 'O''Neil'", "name", "O'Neil"));
            assert!(holds_against(
                "where lower(name) = lower('Al')",
                "name",
                "Al"
            ));
            assert!(holds_against("where name in ('Al', 'Bo')", "name", "Bo"));
            assert!(holds_against("where name <> 'Bo'", "name", "Bo"));
            // It said "None" of a month with 664 orders, as none was
            // placed at midnight on its first day.
            let month = "where at >= '2026-11-01' and at < '2026-12-01'";
            for end in ["2026-11-01", "2026-12-01"] {
                assert!(!holds_against(month, "at", end));
                assert!(ends_a_range(month, "at", end));
            }
            assert!(!ends_a_range("where at = '2026-11-01'", "at", "2026-11-01"));
            let whole = "filter: american | public.airlines.name = American Airlines Inc.";
            assert_eq!(
                value(
                    whole,
                    "SELECT 1 FROM airlines WHERE name = 'American Airlines Inc.'"
                ),
                "American Airlines Inc."
            );
        });
    }

    #[test]
    fn every_kind_of_line_is_read_against_what_is_here() {
        with(|ground| {
            let known = [Known {
                words: "jetblue".into(),
                table: Name::new("public", "airlines"),
                column: "name".into(),
                value: "JetBlue Airways".into(),
            }];
            let answer = "\
title: \"JetBlue cancellations\"
measure: cancelled flights | term Cancelled flight
filter: JetBlue | public.airlines.name = :v1
filter: united | public.flights.carrier = 'UA' | guess
filter: February | public.flights.month = 2
filter: late | public.flights.dep_delay > 15
time: this month | 2013-12-01 to 2013-12-31 | guess
by: airline | public.airlines.name
by: planet | public.planets.name
note: The flights end on 31 December 2013, so this is December 2013.
```sql
SELECT 1
```";
            let Some(Answer::Query {
                reading,
                note,
                title,
                chart: None,
                why: None,
                sql,
            }) = read_answer(answer, ground, &known)
            else {
                panic!("a query");
            };
            assert_eq!(sql, "SELECT 1");
            assert_eq!(title.as_deref(), Some("JetBlue cancellations"));
            assert!(note.unwrap().ends_with("December 2013."));
            let sources: Vec<&Source> = reading
                .parts
                .iter()
                .map(|part| &part.meaning().unwrap().source)
                .collect();
            assert!(matches!(sources[0], Source::Term { .. }));
            assert!(matches!(
                sources[1],
                Source::Value {
                    how: How::Named,
                    ..
                }
            ));
            assert!(
                matches!(sources[2], Source::Value { how: How::Proposed, value, .. } if &**value == "UA")
            );
            // A number isn't looked for as a value, a comparison isn't one.
            assert_eq!((sources[3], sources[4]), (&Source::Words, &Source::Words));
            let Source::Period(period) = sources[5] else {
                panic!("a time");
            };
            assert_eq!(period.until.iso(), "2014-01-01");
            assert!(!period.so_far);
            assert!(matches!(sources[6], Source::Column { .. }));
            // No such table: its words are shown, and nothing is claimed.
            assert_eq!(sources[7], &Source::Words);
            let guesses = reading
                .parts
                .iter()
                .filter(|part| matches!(part.outcome, Outcome::Assumed { .. }));
            assert_eq!(guesses.count(), 2);
            // What was found here is named when it is told again.
            let lines = reading.lines(&known);
            assert!(lines.contains("filter: JetBlue | public.airlines.name = :v1"));
            assert!(!lines.contains("JetBlue Airways"), "{lines}");
        });
    }

    /// "last month" stood twice beside an answer, as the model had said it
    /// as a filter and as the time.
    #[test]
    fn the_same_thing_decided_twice_is_said_once() {
        with(|ground| {
            let read = |lines: &str| {
                let answer = format!("{lines}\n```sql\nSELECT 1\n```");
                let Some(Answer::Query { reading, .. }) = read_answer(&answer, ground, &[]) else {
                    panic!("a query");
                };
                reading.parts
            };
            for lines in [
                "filter: last month | 2013-11-01 to 2013-11-30 | guess\n\
                 time: Last month | 2013-11-01 to 2013-11-30",
                "time: last month | 2013-11-01 to 2013-11-30\n\
                 time: last month | 2013-11-01 to 2013-11-30 | guess",
            ] {
                let parts = read(lines);
                assert_eq!(parts.len(), 1, "{parts:?}");
                assert_eq!(parts[0].role, Role::Time);
                assert!(matches!(parts[0].outcome, Outcome::Assumed { .. }));
            }
            // The same words for two things, and one thing in other words.
            assert_eq!(
                read("filter: late | public.flights.dep_delay > 15\nfilter: late | public.flights.arr_delay > 15").len(),
                2
            );
            assert_eq!(
                read("measure: flights | public.flights\nby: carrier | public.flights.carrier")
                    .len(),
                2
            );
        });
    }

    /// "2013" was asked about, as a team's year may start in another
    /// month. A year by its number is itself; "this quarter" is a guess.
    #[test]
    fn a_year_by_its_number_is_never_asked_about() {
        with(|ground| {
            let read = |line: &str| {
                let answer = format!("{line}\n```sql\nSELECT 1\n```");
                match read_answer(&answer, ground, &[]) {
                    Some(Answer::Query { reading, .. }) => reading.parts[0].outcome.clone(),
                    other => panic!("{other:?}"),
                }
            };
            assert!(matches!(
                read("time: in 2013 | 2013-01-01 to 2013-12-31"),
                Outcome::One(_)
            ));
            let Outcome::Assumed { others, .. } =
                read("time: this quarter | 2026-10-01 to 2026-12-26")
            else {
                panic!("a guess");
            };
            assert!(others.iter().any(|m| m.source == Source::YearStart));
        });
    }

    #[test]
    fn the_other_answers_are_told_apart() {
        with(|ground| {
            let read = |answer: &str| read_answer(answer, ground, &[]);
            assert_eq!(read("data: no"), Some(Answer::Elsewhere));
            let words = "Yes: the flights are all from 2013.";
            assert_eq!(read(words), Some(Answer::Words(words.to_owned())));
            let asked = read("measure: delay | ask | public.flights.dep_delay | public.flights");
            assert!(
                matches!(asked, Some(Answer::Asks(reading)) if matches!(&reading.parts[0].outcome, Outcome::Several(m) if m.len() == 2))
            );
            // Lines without a query, or one that writes, are no answer.
            assert_eq!(read("measure: flights | public.flights"), None);
            assert_eq!(read("```sql\nDELETE FROM flights\n```"), None);
            assert_eq!(read(""), None);
        });
    }

    /// A question asked back with the query written anyway isn't asked.
    #[test]
    fn a_query_that_came_with_a_question_is_used() {
        with(|ground| {
            let answer = "measure: delay | ask | public.flights.dep_delay | public.flights\n```sql\nSELECT 1\n```";
            let Some(Answer::Query { reading, .. }) = read_answer(answer, ground, &[]) else {
                panic!("a query");
            };
            assert!(
                matches!(&reading.parts[0].outcome, Outcome::Assumed { others, .. } if others.len() == 1)
            );
        });
    }

    #[test]
    fn a_value_settled_before_goes_by_name_and_is_never_sent() {
        with(|ground| {
            let known = [
                ("United", "United Air Lines Inc."),
                ("JetBlue", "JetBlue Airways"),
            ]
            .map(|(words, value)| Known {
                words: words.into(),
                table: Name::new("public", "airlines"),
                column: "name".into(),
                value: value.into(),
            });
            let asks = Asks {
                known: &known,
                ..asks("and JetBlue?")
            };
            let request = understand_request(&asks, ground);
            assert!(request.contains(":v2: “JetBlue”, in public.airlines.name"));
            assert!(!request.contains("JetBlue Airways") && !request.contains("Inc."));
        });
    }

    /// A value the query names is a condition the person sees, though the
    /// model's lines forgot it: unsaid, it would go on as it is written.
    #[test]
    fn a_value_used_and_not_said_is_said() {
        let known = |value: &str| Known {
            words: value.into(),
            table: Name::new("public", "airlines"),
            column: "name".into(),
            value: value.into(),
        };
        let all: Vec<Known> = ["a", "b"].map(known).into();
        let none = with_named(Reading::default(), "SELECT ':v'", &all);
        assert_eq!(none.parts, []);
        let read = with_named(Reading::default(), "WHERE name = :v2 OR x = :v12", &all);
        assert_eq!(read.values(), ["b"]);
        let again = with_named(read.clone(), "WHERE name = :v2", &all);
        assert_eq!(again, read, "said once");
    }

    #[test]
    fn what_the_person_settled_is_held_to() {
        with(|ground| {
            let settled = Part {
                role: Role::Filter,
                words: "late".into(),
                outcome: Outcome::One(plain_words("late", "more than an hour")),
            };
            let reading = Reading {
                parts: vec![
                    Part {
                        role: Role::Measure,
                        words: "flights".into(),
                        outcome: Outcome::One(place("flights", "public.flights", ground).unwrap()),
                    },
                    settled.clone(),
                ],
            };
            let asks = Asks {
                reading: Some(&reading),
                settled: std::slice::from_ref(&settled),
                without: &["at night".into()],
                ..asks("How many flights were late at night?")
            };
            let request = understand_request(&asks, ground);
            assert!(request.contains("Hold to it exactly:\nfilter: late | more than an hour"));
            assert!(request.contains("took this out of the question: at night"));
            assert!(
                request.contains("read the rest so before:\nmeasure: flights | public.flights")
            );
        });
    }

    /// A definition kept as rows to leave out ("late means over 15
    /// minutes") was put on every question.
    #[test]
    fn a_definition_among_the_rows_to_leave_out_is_told_from_a_rule() {
        let (catalog, about) = (catalog(), about());
        let facts = [(
            Name::new("public", "flights"),
            Facts {
                leave_out: vec![Filter {
                    keep: "dep_delay > 15".into(),
                    why: Line::new("Late means more than 15 minutes").unwrap(),
                }],
                ..Facts::default()
            },
        )];
        let ground = Ground {
            catalog: &catalog,
            facts: &facts,
            about: Some(&about),
            today: Day::new(2026, 12, 26).unwrap(),
        };
        let request = understand_request(&asks("Top destinations"), &ground);
        assert!(request.contains("dep_delay > 15 (Late means more than 15 minutes)"));
        assert!(UNDERSTAND_RULES.contains("because of a definition"));
    }

    #[test]
    fn why_it_changed_is_asked_of_a_day() {
        with(|ground| {
            let of = |line: &str| {
                let answer =
                    format!("measure: flights | public.flights\n{line}\n```sql\nSELECT 1\n```");
                match read_answer(&answer, ground, &[]) {
                    Some(Answer::Query { why, .. }) => why,
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(of("why: 2013-09-01"), Day::new(2013, 9, 1));
            assert_eq!(of("why: `2013-09-01`, September"), Day::new(2013, 9, 1));
            assert_eq!(of("why: because of the weather"), None);
            assert_eq!(of("by: month"), None);
        });
        assert!(UNDERSTAND_RULES.contains("why: 2019-06-01"));
    }

    #[test]
    fn a_pivot_table_is_asked_for_by_its_names() {
        assert!(asks_pivot("Pivot flights by carrier and month"));
        assert!(asks_pivot("a cross-tab of status by kind"));
        assert!(!asks_pivot("flights by carrier and month"));
    }

    #[test]
    fn a_list_is_as_long_as_the_person_asked() {
        assert!(UNDERSTAND_RULES.contains("LIMIT 100, or in the number the person names"));
    }
}
