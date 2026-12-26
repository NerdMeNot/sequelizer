//! How a question was read: each thing the model decided its words mean,
//! checked against what is here. What the person may change it to is worked
//! out on this Mac ([`others`]): the team's terms, the tables and columns,
//! the facts' codes, the values kept for questions, and the calendar.

use super::period::{Day, Period, When, when};
use super::text::{normal, words};
use super::understand::Known;
use super::values::{How, Values};
use crate::facts::{DatabaseFacts, Facts, holds_number, holds_truth};
use crate::{Catalog, Name, Table};

/// What a question is read against.
#[derive(Debug, Clone, Copy)]
pub struct Ground<'g> {
    pub catalog: &'g Catalog,
    /// Each table's facts, fitted to its columns today.
    pub facts: &'g [(Name, Facts)],
    pub about: Option<&'g DatabaseFacts>,
    pub values: &'g Values,
    pub today: Day,
}

impl Ground<'_> {
    fn facts(&self, table: &Name) -> Option<&Facts> {
        self.facts
            .iter()
            .find(|(name, _)| name == table)
            .map(|(_, f)| f)
    }
}

/// The part of a question a reading's part is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Measure,
    Filter,
    Time,
    By,
}

impl Role {
    /// The part a line's first word says it is.
    pub(super) fn called(word: &str) -> Option<Self> {
        [Self::Measure, Self::Filter, Self::Time, Self::By]
            .into_iter()
            .find(|role| role.key() == word)
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Measure => "measure",
            Self::Filter => "filter",
            Self::Time => "time",
            Self::By => "by",
        }
    }
}

/// A span of time to split an answer by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Grain {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Grain {
    pub(super) fn of(word: &str) -> Option<Self> {
        Some(match word {
            "day" | "daily" | "date" => Self::Day,
            "week" | "weekly" => Self::Week,
            "month" | "monthly" => Self::Month,
            "quarter" | "quarterly" => Self::Quarter,
            "year" | "yearly" | "annual" => Self::Year,
            _ => return None,
        })
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }
}

/// What a part was matched to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// One of the team's terms, with its SQL.
    Term {
        name: Box<str>,
        sql: Box<str>,
    },
    Column {
        table: Name,
        column: Box<str>,
    },
    /// A value kept for questions.
    Value {
        table: Name,
        column: Box<str>,
        value: Box<str>,
        how: How,
    },
    /// A code the table's facts explain.
    Code {
        table: Name,
        column: Box<str>,
        value: Box<str>,
    },
    Period(Period),
    /// Offered beside the calendar's quarter or year: the person says
    /// when their year starts, and it is kept.
    YearStart,
    Table(Name),
    Grain(Grain),
    /// The model's own words, to be changed if they are wrong.
    Words,
}

impl Source {
    /// The column or table it is, as a query names it; `None` for a value,
    /// a time and what isn't a place.
    #[must_use]
    pub fn place(&self) -> Option<String> {
        match self {
            Self::Column { table, column } => Some(format!("{table}.{column}")),
            Self::Table(table) => Some(format!("rows of {table}")),
            _ => None,
        }
    }
}

/// One way a part may be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meaning {
    /// A few words, as the chip says it.
    pub chip: Box<str>,
    /// Where it came from, for the chip's tooltip.
    pub tip: Box<str>,
    pub source: Source,
}

/// How matching came out for one part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    One(Meaning),
    /// The person picks one.
    Several(Vec<Meaning>),
    /// Nothing here matches its words: nothing is guessed.
    Missing,
    /// Someone could have meant something else: taken, and shown as an
    /// assumption the person can change to one of `others`, or to their
    /// own words.
    Assumed {
        meaning: Meaning,
        others: Vec<Meaning>,
    },
}

/// One part of the question and how it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub role: Role,
    /// The person's words, as the model split them out.
    pub words: Box<str>,
    pub outcome: Outcome,
}

impl Part {
    /// The reading this part settled on, if it did.
    #[must_use]
    pub const fn meaning(&self) -> Option<&Meaning> {
        match &self.outcome {
            Outcome::One(meaning) | Outcome::Assumed { meaning, .. } => Some(meaning),
            Outcome::Several(_) | Outcome::Missing => None,
        }
    }

    /// Whether `other` is the same part of a question.
    #[must_use]
    pub fn same_words(&self, other: &Self) -> bool {
        self.role == other.role && normal(&self.words) == normal(&other.words)
    }

    /// As the model says it and is told it: `filter: late | …`. A value
    /// goes by its name in `known`; one it wrote itself, as it wrote it.
    #[must_use]
    pub fn line(&self, known: &[Known]) -> String {
        let named = |table: &Name, column: &str, value: &str| {
            known
                .iter()
                .position(|k| k.table == *table && *k.column == *column && *k.value == *value)
                .map(|at| format!("{table}.{column} = :v{}", at + 1))
        };
        let what = self.meaning().map(|meaning| match &meaning.source {
            Source::Term { name, .. } => format!("term {name}"),
            Source::Column { table, column } => format!("{table}.{column}"),
            Source::Value {
                table,
                column,
                value,
                how,
            } => named(table, column, value).unwrap_or_else(|| match how {
                How::Proposed => format!("{table}.{column} = {value}"),
                // Found here, and not to be sent.
                _ => format!("{table}.{column}"),
            }),
            Source::Code {
                table,
                column,
                value,
            } => {
                named(table, column, value).unwrap_or_else(|| format!("{table}.{column} = {value}"))
            }
            Source::Period(period) => {
                format!("{} to {}", period.from, period.until.plus_days(-1))
            }
            Source::Table(table) => table.to_string(),
            Source::Grain(grain) => grain.key().to_owned(),
            Source::YearStart | Source::Words => {
                let chip = &*meaning.chip;
                chip.split_once(" → ")
                    .map_or(chip, |(_, taken)| taken)
                    .to_owned()
            }
        });
        let role = self.role.key();
        match what {
            Some(what) => format!("{role}: {} | {what}", self.words),
            None => format!("{role}: {}", self.words),
        }
    }
}

/// A question, read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reading {
    pub parts: Vec<Part>,
}

/// The most readings offered for one part.
const OFFERED: usize = 4;

impl Reading {
    /// Every part has one reading: the query can be written.
    #[must_use]
    pub fn settled(&self) -> bool {
        self.parts.iter().all(|part| part.meaning().is_some())
    }

    /// Something matched nothing: the person is told, and nothing is guessed.
    #[must_use]
    pub fn missing(&self) -> Vec<&Part> {
        self.parts
            .iter()
            .filter(|p| p.outcome == Outcome::Missing)
            .collect()
    }

    /// The person picked reading `pick` of part `part`.
    pub fn choose(&mut self, part: usize, pick: usize) {
        if let Some(part) = self.parts.get_mut(part)
            && let Outcome::Several(meanings) = &part.outcome
            && let Some(meaning) = meanings.get(pick)
        {
            part.outcome = Outcome::One(meaning.clone());
        }
    }

    /// The person doubts the assumption made for part `part`: what was
    /// assumed and the other proposals are offered to pick from, or, with
    /// none, their own words are asked for. Whether it was an assumption.
    pub fn doubt(&mut self, part: usize) -> bool {
        let Some(part) = self.parts.get_mut(part) else {
            return false;
        };
        let Outcome::Assumed { meaning, others } = &part.outcome else {
            return false;
        };
        // What was assumed stays first, so one press confirms it.
        part.outcome = Outcome::Several(std::iter::once(meaning).chain(others).cloned().collect());
        true
    }

    /// The first part whose meaning was guessed, and is still a guess.
    #[must_use]
    pub fn guessed(&self) -> Option<(usize, &Part, &Meaning)> {
        self.parts
            .iter()
            .enumerate()
            .find_map(|(at, part)| match &part.outcome {
                Outcome::Assumed { meaning, .. } => Some((at, part, meaning)),
                _ => None,
            })
    }

    /// The person says the guess made for part `part` is right: it is one
    /// no more. The part as it reads now, if it was a guess.
    pub fn agree(&mut self, part: usize) -> Option<&Part> {
        let part = self.parts.get_mut(part)?;
        let Outcome::Assumed { meaning, .. } = &part.outcome else {
            return None;
        };
        part.outcome = Outcome::One(meaning.clone());
        Some(part)
    }

    /// None of part `part`'s readings is it: the person's own words are
    /// asked for.
    pub fn unsure(&mut self, part: usize) {
        if let Some(part) = self.parts.get_mut(part) {
            part.outcome = Outcome::Missing;
        }
    }

    /// The person said in their own words what part `part` means: the
    /// model places it.
    pub fn say(&mut self, part: usize, said: &str) {
        if let Some(part) = self.parts.get_mut(part) {
            part.outcome = Outcome::One(Meaning {
                chip: said.into(),
                tip: format!("“{}” → {said}, as you said", part.words).into(),
                source: Source::Words,
            });
        }
    }

    /// Part `part` read again on this Mac, once the calendar it is read by
    /// has changed.
    pub fn reword(&mut self, part: usize, words: &str, ground: &Ground<'_>) {
        if let Some(part) = self.parts.get_mut(part) {
            part.words = words.into();
            part.outcome = match_part(part.role, words, ground);
        }
    }

    /// The tables the reading touches.
    #[must_use]
    pub fn tables(&self) -> Vec<&Name> {
        let mut tables: Vec<&Name> = Vec::new();
        for meaning in self.parts.iter().filter_map(Part::meaning) {
            let (Source::Column { table, .. }
            | Source::Value { table, .. }
            | Source::Code { table, .. }
            | Source::Table(table)) = &meaning.source
            else {
                continue;
            };
            if !tables.contains(&table) {
                tables.push(table);
            }
        }
        tables
    }

    /// The values the query uses, in order: the first is `:v1`.
    #[must_use]
    pub fn values(&self) -> Vec<&str> {
        self.parts
            .iter()
            .filter_map(Part::meaning)
            .filter_map(|m| match &m.source {
                Source::Value { value, .. } | Source::Code { value, .. } => Some(&**value),
                _ => None,
            })
            .collect()
    }

    /// The values the query uses, with whose words they are, in the same
    /// order: what the next question may go on using.
    #[must_use]
    pub fn known(&self) -> Vec<Known> {
        self.parts
            .iter()
            .filter_map(|part| match &part.meaning()?.source {
                Source::Value {
                    table,
                    column,
                    value,
                    ..
                }
                | Source::Code {
                    table,
                    column,
                    value,
                } => Some(Known {
                    words: part.words.clone(),
                    table: table.clone(),
                    column: column.clone(),
                    value: value.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    /// The reading as the model is told it, a line a part, its values by
    /// their names in `known`.
    #[must_use]
    pub fn lines(&self, known: &[Known]) -> String {
        self.parts
            .iter()
            .map(|part| part.line(known))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// This reading with what the person settled themselves: theirs
    /// stands where the model reads the same words another way. Their own
    /// words for a meaning stay the model's to place.
    #[must_use]
    pub fn settle(self, settled: &[Part]) -> Self {
        let mut parts = self.parts;
        for theirs in settled {
            let words = theirs
                .meaning()
                .is_some_and(|meaning| meaning.source == Source::Words);
            match parts.iter_mut().find(|part| part.same_words(theirs)) {
                Some(part) if words => {
                    if let Some(meaning) = part.meaning() {
                        part.outcome = Outcome::One(meaning.clone());
                    }
                }
                Some(part) => part.outcome = theirs.outcome.clone(),
                None => parts.push(theirs.clone()),
            }
        }
        Self { parts }
    }
}

/// What else `words` could mean here, beside what they were `taken` as.
pub(super) fn others(role: Role, words: &str, ground: &Ground<'_>, taken: &Source) -> Vec<Meaning> {
    let here = match named(role, words, ground) {
        Outcome::One(meaning) => vec![meaning],
        Outcome::Several(meanings) => meanings,
        Outcome::Assumed { .. } | Outcome::Missing => Vec::new(),
    };
    let mut other: Vec<Meaning> = Vec::new();
    for meaning in here
        .into_iter()
        .chain(super::propose::propose(role, words, ground))
    {
        let new = meaning.source != *taken && other.iter().all(|o| o.source != meaning.source);
        if new && other.len() < OFFERED {
            other.push(meaning);
        }
    }
    other
}

fn match_part(role: Role, words: &str, ground: &Ground<'_>) -> Outcome {
    match named(role, words, ground) {
        Outcome::Missing => {
            let mut proposed = super::propose::propose(role, words, ground).into_iter();
            proposed
                .next()
                .map_or(Outcome::Missing, |meaning| Outcome::Assumed {
                    meaning,
                    others: proposed.collect(),
                })
        }
        found => found,
    }
}

/// How a part's own words match what is named here.
fn named(role: Role, words: &str, ground: &Ground<'_>) -> Outcome {
    let found = match role {
        Role::Measure => measures(words, ground),
        Role::Filter => filters(words, ground),
        Role::Time => return time(words, ground),
        Role::By => by(words, ground),
    };
    outcome(found)
}

fn outcome(mut found: Vec<Meaning>) -> Outcome {
    found.dedup();
    found.truncate(OFFERED);
    match found.len() {
        0 => Outcome::Missing,
        1 => found.pop().map_or(Outcome::Missing, Outcome::One),
        _ => Outcome::Several(found),
    }
}

/// Whether the normal words `said` and a name's normal words share a word,
/// or one holds the other.
fn names(said: &[String], name: &str) -> bool {
    let name_words = words(&name.replace('_', " "));
    !name_words.is_empty()
        && (said.iter().any(|w| name_words.contains(w)) || normal(name) == said.join(" "))
}

/// A measure: the team's terms first; else the table the words are the
/// name of, its rows counted ("how many orders"); else number columns
/// whose name or meaning has its words, never a key, which adds up to
/// nothing; else tables named by some of them.
fn measures(words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    let said = words(words_said);
    let terms: Vec<Meaning> = ground.about.map_or_else(Vec::new, |about| {
        let exact = about
            .terms
            .iter()
            .filter(|t| normal(t.name.as_str()) == said.join(" "));
        let named: Vec<_> = exact.collect();
        let chosen = if named.is_empty() {
            about
                .terms
                .iter()
                .filter(|t| names(&said, t.name.as_str()))
                .collect()
        } else {
            named
        };
        chosen
            .into_iter()
            .map(|t| Meaning {
                chip: t.name.as_str().into(),
                tip: format!("“{words_said}” → the term {}: {}", t.name, t.sql).into(),
                source: Source::Term {
                    name: t.name.as_str().into(),
                    sql: t.sql.clone(),
                },
            })
            .collect()
    });
    if !terms.is_empty() {
        return terms;
    }
    let whole = said.join(" ");
    let mut called = tables_named(&said, ground, words_said);
    called.retain(|meaning| normal(&meaning.chip.replace('_', " ")) == whole);
    if !called.is_empty() {
        return called;
    }
    let columns = columns_where(ground, |table, column| {
        holds_number(&column.type_name)
            && !is_key(table, &column.name)
            && !said.iter().any(|w| w == "id")
            && (names(&said, &column.name)
                || ground
                    .facts(&table.name)
                    .and_then(|f| f.column(&column.name))
                    .and_then(|c| c.means.as_ref())
                    .is_some_and(|means| names(&said, means.as_str())))
    });
    if !columns.is_empty() {
        return columns;
    }
    tables_named(&said, ground, words_said)
}

/// A filter: values kept for questions, then codes the facts explain,
/// then yes-or-no columns named by its words.
fn filters(words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    let hits = ground.values.find(words_said, OFFERED);
    if !hits.is_empty() {
        return hits
            .into_iter()
            .map(|hit| Meaning {
                chip: hit.value.into(),
                tip: match hit.how {
                    How::Same => format!(
                        "“{words_said}” → {}.{} = {}",
                        hit.table.table, hit.column, hit.value
                    ),
                    How::Also => format!(
                        "“{words_said}” is another word for {} ({}.{})",
                        hit.value, hit.table.table, hit.column
                    ),
                    How::Close => format!(
                        "“{words_said}” is spelt like {} ({}.{})",
                        hit.value, hit.table.table, hit.column
                    ),
                    How::Proposed => format!(
                        "“{words_said}” → {}.{} = {}, as proposed",
                        hit.table.table, hit.column, hit.value
                    ),
                }
                .into(),
                source: Source::Value {
                    table: hit.table.clone(),
                    column: hit.column.into(),
                    value: hit.value.into(),
                    how: hit.how,
                },
            })
            .collect();
    }
    let said = words(words_said);
    let codes: Vec<Meaning> = ground
        .facts
        .iter()
        .flat_map(|(table, facts)| {
            facts
                .columns
                .iter()
                .flat_map(move |column| column.codes.iter().map(move |code| (table, column, code)))
        })
        .filter(|(_, _, code)| {
            said.contains(&normal(&code.value)) || names(&said, code.means.as_str())
        })
        .map(|(table, column, code)| Meaning {
            chip: format!("{} = {}", column.name, code.value).into(),
            tip: format!(
                "“{words_said}” → {}.{} = {}: {}",
                table.table, column.name, code.value, code.means
            )
            .into(),
            source: Source::Code {
                table: table.clone(),
                column: column.name.clone(),
                value: code.value.clone(),
            },
        })
        .collect();
    if !codes.is_empty() {
        return codes;
    }
    columns_where(ground, |_, column| {
        holds_truth(&column.type_name) && names(&said, &column.name)
    })
}

fn time(words_said: &str, ground: &Ground<'_>) -> Outcome {
    let year_starts = ground.about.and_then(|about| about.year_starts);
    match when(words_said, ground.today, year_starts) {
        Some(When::Settled(period)) => Outcome::One(Meaning {
            chip: period.said(ground.today).into(),
            tip: format!(
                "“{words_said}” → {} up to {}{}",
                period.from,
                period.until,
                if year_starts.is_some() {
                    ", following your year"
                } else {
                    ""
                }
            )
            .into(),
            source: Source::Period(period),
        }),
        Some(When::YearUnknown(period)) => Outcome::Several(vec![
            Meaning {
                chip: format!("Calendar: {}", period.said(ground.today)).into(),
                tip: "The calendar's year, starting in January".into(),
                source: Source::Period(period),
            },
            Meaning {
                chip: "Our year starts in…".into(),
                tip: "Say the month, and it is kept as a fact of this database".into(),
                source: Source::YearStart,
            },
        ]),
        None => Outcome::Missing,
    }
}

/// What to split by: a span of time, or columns and tables its words name.
fn by(words_said: &str, ground: &Ground<'_>) -> Vec<Meaning> {
    let said = words(words_said);
    if let Some(grain) = said.iter().find_map(|w| Grain::of(w)) {
        return vec![Meaning {
            chip: format!("by {}", grain.key()).into(),
            tip: format!("“{words_said}” → each {}", grain.key()).into(),
            source: Source::Grain(grain),
        }];
    }
    let columns = columns_where(ground, |_, column| {
        !holds_number(&column.type_name) && names(&said, &column.name)
    });
    if columns.is_empty() {
        tables_named(&said, ground, words_said)
    } else {
        columns
    }
}

fn columns_where(
    ground: &Ground<'_>,
    wanted: impl Fn(&Table, &crate::Column) -> bool,
) -> Vec<Meaning> {
    ground
        .catalog
        .tables()
        .iter()
        .flat_map(|table| table.columns.iter().map(move |column| (table, column)))
        .filter(|(table, column)| {
            let avoided = ground
                .facts(&table.name)
                .and_then(|f| f.column(&column.name))
                .is_some_and(|c| c.avoid);
            !avoided && wanted(table, column)
        })
        .take(OFFERED + 1)
        .map(|(table, column)| Meaning {
            chip: format!("{}.{}", table.name.table, column.name).into(),
            tip: format!("{}.{} ({})", table.name, column.name, column.type_name).into(),
            source: Source::Column {
                table: table.name.clone(),
                column: column.name.clone(),
            },
        })
        .collect()
}

/// Whether a column only says which row, here or in another table.
fn is_key(table: &Table, column: &str) -> bool {
    column.eq_ignore_ascii_case("id")
        || column.to_ascii_lowercase().ends_with("_id")
        || table
            .references
            .iter()
            .any(|reference| reference.columns.iter().any(|c| **c == *column))
}

fn tables_named(said: &[String], ground: &Ground<'_>, words_said: &str) -> Vec<Meaning> {
    ground
        .catalog
        .tables()
        .iter()
        .filter(|table| names(said, &table.name.table))
        .map(|table| Meaning {
            chip: table.name.table.clone(),
            tip: format!("“{words_said}” → rows of {}", table.name).into(),
            source: Source::Table(table.name.clone()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::values::Indexed;
    use super::*;
    use crate::Column;
    use crate::facts::{Line, Term};

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("total_cents", "bigint"),
                    Column::new("status", "text"),
                    Column::new("placed_at", "timestamptz"),
                    Column::new("channel", "text"),
                ],
            ),
            Table::new(
                Name::new("public", "product_categories"),
                vec![Column::new("id", "int"), Column::new("name", "text")],
            ),
        ])
    }

    fn about() -> DatabaseFacts {
        DatabaseFacts {
            terms: vec![Term {
                name: Line::new("Item sales").unwrap(),
                also: Vec::new(),
                sql: "SUM(oi.price_cents * oi.quantity)".into(),
                means: Line::new("What items sold for.").unwrap(),
            }],
            ..DatabaseFacts::default()
        }
    }

    fn values() -> Values {
        Values::new(vec![Indexed {
            table: Name::new("public", "product_categories"),
            column: "name".into(),
            values: vec!["Clothing".into(), "Shoes".into()],
            also: Vec::new(),
            complete: false,
        }])
    }

    /// Each part of a question matched on this Mac.
    fn read(measure: &str, filter: &str, time: &str, ground: &Ground<'_>) -> Reading {
        let parts = [
            (Role::Measure, measure),
            (Role::Filter, filter),
            (Role::Time, time),
        ];
        Reading {
            parts: parts
                .into_iter()
                .map(|(role, words)| Part {
                    role,
                    words: words.into(),
                    outcome: match_part(role, words, ground),
                })
                .collect(),
        }
    }

    /// "How many orders" counts orders: it isn't a choice among the keys
    /// that point at them.
    #[test]
    fn a_table_the_words_name_is_counted_and_keys_never_are() {
        let table = |name: &str, columns: &[(&str, &str)]| {
            let columns = columns.iter().map(|(n, t)| Column::new(n, t));
            Table::new(Name::new("sales", name), columns.collect())
        };
        let catalog = Catalog::new(vec![
            table("orders", &[("id", "bigint"), ("total", "numeric")]),
            table(
                "order_items",
                &[("order_id", "bigint"), ("quantity", "int")],
            ),
            table("refunds", &[("order_id", "bigint"), ("amount", "numeric")]),
        ]);
        let values = Values::new(Vec::new());
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: None,
            values: &values,
            today: Day::new(2026, 12, 25).unwrap(),
        };
        let chips = |words: &str| -> Vec<String> {
            let found = measures(words, &ground);
            found.iter().map(|m| m.chip.to_string()).collect()
        };
        assert_eq!(chips("orders"), ["orders"]);
        assert_eq!(chips("order items"), ["order_items"]);
        assert_eq!(chips("amount"), ["refunds.amount"]);
    }

    #[test]
    fn a_clear_question_settles_and_names_its_values() {
        let (catalog, about, values) = (catalog(), about(), values());
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: Some(&about),
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let mut reading = read("sales", "the clothing category", "this quarter", &ground);
        // The quarter is asked about: nobody said when the year starts.
        assert!(!reading.settled());
        let time = reading
            .parts
            .iter()
            .position(|p| p.role == Role::Time)
            .unwrap();
        reading.choose(time, 0);
        assert!(reading.settled());
        assert_eq!(reading.values(), vec!["Clothing"]);
        let lines = reading.lines(&reading.known());
        assert!(lines.contains("measure: sales | term Item sales"));
        assert!(
            lines.contains("the clothing category | public.product_categories.name = :v1"),
            "{lines}"
        );
        assert!(lines.contains("time: this quarter | 2026-10-01 to 2026-12-13"));
        assert!(!lines.contains("Clothing"), "values never go in the lines");
        assert_eq!(
            reading.tables(),
            vec![&Name::new("public", "product_categories")]
        );
    }

    #[test]
    fn words_that_match_nothing_are_missing_not_guessed() {
        let (catalog, about, values) = (catalog(), about(), values());
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: Some(&about),
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let reading = read("sales", "athleisure", "last month", &ground);
        assert_eq!(reading.missing().len(), 1);
        assert_eq!(&*reading.missing()[0].words, "athleisure");
        // A measure with no term falls back to number columns it names.
        let total = read("order total", "clothing", "last month", &ground);
        assert!(matches!(
            &total.parts[0].outcome,
            Outcome::One(Meaning { source: Source::Column { column, .. }, .. }) if &**column == "total_cents"
        ));
    }

    #[test]
    fn a_word_named_nowhere_is_given_a_likely_meaning_to_change() {
        // "sales" was refused although the orders hold the money.
        let (catalog, values) = (catalog(), values());
        let ground = Ground {
            catalog: &catalog,
            facts: &[],
            about: None,
            values: &values,
            today: Day::new(2026, 12, 13).unwrap(),
        };
        let mut reading = read("sales", "clothing", "last month", &ground);
        assert_eq!(reading.missing(), Vec::<&Part>::new());
        assert!(reading.settled(), "an assumption settles the part");
        assert!(matches!(
            &reading.parts[0].outcome,
            Outcome::Assumed { meaning: Meaning { source: Source::Column { column, .. }, chip, .. }, others }
                if &**column == "total_cents" && &**chip == "sales → orders.total_cents" && others.is_empty()
        ));
        assert!(
            reading
                .lines(&[])
                .contains("measure: sales | public.orders.total_cents")
        );
        // Doubted, what was assumed is offered to confirm; none of it, and
        // the person's words are asked for.
        assert!(reading.doubt(0));
        assert!(matches!(&reading.parts[0].outcome, Outcome::Several(m) if m.len() == 1));
        assert!(!reading.doubt(0), "only an assumption is doubted");
        reading.unsure(0);
        assert_eq!(reading.missing().len(), 1);
        // People are counted from the table that holds them, if there is one.
        let people = read("customers", "clothing", "last month", &ground);
        assert_eq!(people.parts[0].outcome, Outcome::Missing);
    }

    /// What the person settled stands, whatever the model reads next; in
    /// their own words, it is the model's to place.
    #[test]
    fn what_the_person_settled_stands() {
        let part = |words: &str, chip: &str, source: Source| Part {
            role: Role::Filter,
            words: words.into(),
            outcome: Outcome::One(Meaning {
                chip: chip.into(),
                tip: "".into(),
                source,
            }),
        };
        let column = |name: &str| Source::Column {
            table: Name::new("public", "orders"),
            column: name.into(),
        };
        let guess = |mut part: Part| {
            if let Outcome::One(meaning) = part.outcome {
                part.outcome = Outcome::Assumed {
                    meaning,
                    others: Vec::new(),
                };
            }
            part
        };
        let read = Reading {
            parts: vec![
                guess(part("big", "total", column("total_cents"))),
                guess(part("Late ones", "placed_at", column("placed_at"))),
            ],
        };
        let settled = [
            part("big", "channel", column("channel")),
            part("late ones", "after a week", Source::Words),
            part("open", "status", column("status")),
        ];
        let read = read.settle(&settled);
        let sources: Vec<&Source> = read
            .parts
            .iter()
            .map(|part| &part.meaning().unwrap().source)
            .collect();
        assert_eq!(
            sources,
            [&column("channel"), &column("placed_at"), &column("status")]
        );
        assert!(read.guessed().is_none(), "none is a guess any more");
    }
}
