//! What people (and the AI, with their say) know about a table and its
//! database, as facts rather than prose: what a row is, what to leave out,
//! what each unclear column means and in what unit, what its codes mean,
//! what to watch out for, and joins the catalog doesn't declare. A
//! database has its own: where times and money are kept, its test data,
//! and terms written as SQL.
//!
//! Every fact names the columns it is about, so a change to the table
//! marks only the facts it reaches ([`check`]), a question takes only the
//! facts of the columns it touches ([`render`]), and two versions differ a
//! field at a time, each kept or undone on its own ([`diff`]).
//!
//! Text is bounded: a fact's words are one [`Line`] of at most
//! [`LINE_CHARS`] characters. The facts are kept, exported and drafted by
//! the model as a strict YAML ([`yaml`]), which this module both writes and
//! reads; nothing else is accepted.

mod check;
mod diff;
pub mod form;
mod read;
mod render;
mod whole;
pub mod yaml;

use std::fmt;

pub use check::{Finding, Problem, check, check_database, holds_number, holds_time, holds_truth};
pub use diff::{Field, FieldChange, apply, changes, fields, undone};
pub use read::{ReadError, read_database, read_draft, read_schema, read_table};
pub use render::{
    Touch, render, render_answering, render_database, render_schema, terms_in, touched,
};
pub use whole::{Ask, Choice, Reply, Whole, WholeFrom, read_whole, whole_preamble};

use crate::Name;

/// The most characters one line of a fact may hold.
pub const LINE_CHARS: usize = 140;

/// The most characters a term's name may hold.
pub const TERM_NAME_CHARS: usize = 40;

/// The most characters of SQL a filter or a term may hold.
pub const SQL_CHARS: usize = 600;

/// What the store keeps first in a text that is facts, so a text written
/// before facts existed (prose) is told apart.
pub const MARK: &str = "# sequelizer facts 1";

/// Whether `text` is facts, rather than prose written before them.
#[must_use]
pub fn is_facts(text: &str) -> bool {
    text.starts_with(MARK)
}

/// One line of a fact's words: not empty, on one line, at most
/// [`LINE_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Line(Box<str>);

/// Why a line was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineError {
    Empty,
    /// More than the limit, which is given.
    TooLong(usize),
    /// It breaks a line, or holds a control character.
    NotOneLine,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("it is empty"),
            Self::TooLong(limit) => write!(f, "it is longer than {limit} characters"),
            Self::NotOneLine => f.write_str("it is more than one line"),
        }
    }
}

impl Line {
    /// `text`, trimmed, if it is one line of at most [`LINE_CHARS`].
    ///
    /// # Errors
    /// Why it isn't a line.
    pub fn new(text: &str) -> Result<Self, LineError> {
        Self::within(text, LINE_CHARS)
    }

    /// `text`, trimmed, if it is one line of at most `limit` characters.
    ///
    /// # Errors
    /// Why it isn't such a line.
    pub fn within(text: &str, limit: usize) -> Result<Self, LineError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(LineError::Empty);
        }
        if text.chars().any(char::is_control) {
            return Err(LineError::NotOneLine);
        }
        if text.chars().count() > limit {
            return Err(LineError::TooLong(limit));
        }
        Ok(Self(text.into()))
    }

    /// `text` on one line, cut at a word to fit [`LINE_CHARS`] with `…`
    /// where it was cut; `None` when nothing is left.
    #[must_use]
    pub fn cut(text: &str) -> Option<Self> {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.chars().count() <= LINE_CHARS {
            return Self::new(&flat).ok();
        }
        let room: String = flat.chars().take(LINE_CHARS - 1).collect();
        let head = room
            .rsplit_once(' ')
            .map_or(room.as_str(), |(head, _)| head);
        Self::new(&format!("{}…", head.trim_end_matches([',', ';', ':', '.']))).ok()
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a number counts, for a column that holds one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Unit {
    /// Hundredths of a currency's unit.
    Cents,
    /// Whole units of a currency, with decimals.
    Money,
    Seconds,
    Milliseconds,
    Microseconds,
    Days,
    Bytes,
    Grams,
    Metres,
    /// 0 to 100.
    Percent,
    /// 0 to 1.
    Fraction,
    /// A count of things.
    Count,
}

impl Unit {
    pub const ALL: [Self; 12] = [
        Self::Cents,
        Self::Money,
        Self::Seconds,
        Self::Milliseconds,
        Self::Microseconds,
        Self::Days,
        Self::Bytes,
        Self::Grams,
        Self::Metres,
        Self::Percent,
        Self::Fraction,
        Self::Count,
    ];

    /// As the YAML writes it.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Cents => "cents",
            Self::Money => "money",
            Self::Seconds => "seconds",
            Self::Milliseconds => "milliseconds",
            Self::Microseconds => "microseconds",
            Self::Days => "days",
            Self::Bytes => "bytes",
            Self::Grams => "grams",
            Self::Metres => "metres",
            Self::Percent => "percent",
            Self::Fraction => "fraction",
            Self::Count => "count",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|unit| unit.key() == key)
    }

    /// Whether it is an amount of money, which takes a currency.
    #[must_use]
    pub const fn is_money(self) -> bool {
        matches!(self, Self::Cents | Self::Money)
    }
}

/// A currency's three-letter code, upper case: `EUR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Currency([u8; 3]);

impl Currency {
    #[must_use]
    pub fn new(code: &str) -> Option<Self> {
        match code.as_bytes() {
            &[a, b, c] if [a, b, c].iter().all(u8::is_ascii_uppercase) => Some(Self([a, b, c])),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        // Three ASCII upper-case letters, checked in `new`.
        std::str::from_utf8(&self.0).unwrap_or("XXX")
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A time zone's name as the tz database spells it (`UTC`,
/// `Europe/Berlin`): letters, digits, `/`, `_`, `+` and `-`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Zone(Box<str>);

impl Zone {
    #[must_use]
    pub fn new(name: &str) -> Option<Self> {
        let fits = !name.is_empty()
            && name.len() <= 40
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-'));
        fits.then(|| Self(name.into()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// How a time is kept: the zone it is stored in, and the one the business
/// reports in when that differs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    pub stored: Zone,
    pub reported: Option<Zone>,
}

/// What one value of a column stands for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code {
    pub value: Box<str>,
    pub means: Line,
}

/// What is known about one column. Only what was said is set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnFacts {
    pub name: Box<str>,
    pub means: Option<Line>,
    pub unit: Option<Unit>,
    pub currency: Option<Currency>,
    pub time: Option<Time>,
    pub codes: Vec<Code>,
    /// It holds something about a person: a name, an address, a number.
    pub personal: bool,
    /// Kept for history; nothing should read it.
    pub avoid: bool,
    /// What other environments call it: it was renamed ([`crate::renamed`]).
    pub also: Vec<Box<str>>,
}

impl ColumnFacts {
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Whether nothing is said about it; another name says nothing by
    /// itself.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.means.is_none()
            && self.unit.is_none()
            && self.currency.is_none()
            && self.time.is_none()
            && self.codes.is_empty()
            && !self.personal
            && !self.avoid
    }
}

/// Rows to leave out of any answer unless the question asks for them: a
/// condition that keeps the rest, and why.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Filter {
    /// SQL that is true for the rows to keep: `customer_id > 50`.
    pub keep: Box<str>,
    pub why: Line,
}

/// The kinds of warning a table can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The same thing appears more than once, or spelt two ways.
    Duplicates,
    /// An empty value (or a particular one) means something.
    MeansSomething,
    /// It meant something else before a date.
    History,
    /// How to count it right.
    Counting,
    /// A way of reading it that is slow, and the way that isn't.
    Slow,
    /// It holds something about people beyond the columns marked.
    Personal,
    Other,
}

impl Kind {
    pub const ALL: [Self; 7] = [
        Self::Duplicates,
        Self::MeansSomething,
        Self::History,
        Self::Counting,
        Self::Slow,
        Self::Personal,
        Self::Other,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Duplicates => "duplicates",
            Self::MeansSomething => "means-something",
            Self::History => "history",
            Self::Counting => "counting",
            Self::Slow => "slow",
            Self::Personal => "personal",
            Self::Other => "other",
        }
    }

    /// As a person reads it.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Duplicates => "Duplicates",
            Self::MeansSomething => "Means something",
            Self::History => "History",
            Self::Counting => "Counting",
            Self::Slow => "Slow",
            Self::Personal => "Personal",
            Self::Other => "Other",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }
}

/// Something to watch out for, about some of the table's columns (or the
/// whole table, when it names none).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Watch {
    pub kind: Kind,
    pub columns: Vec<Box<str>>,
    pub line: Line,
}

impl Watch {
    /// A person's own words about `table` as a warning: the columns they
    /// name, the words cut to one line.
    #[must_use]
    pub fn from_words(words: &str, table: &crate::Table) -> Option<Self> {
        let said: Vec<String> = words
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .map(str::to_lowercase)
            .collect();
        let columns = table
            .columns
            .iter()
            .filter(|c| said.iter().any(|w| *w == c.name.to_lowercase()))
            .map(|c| c.name.clone())
            .collect();
        Some(Self {
            kind: Kind::Other,
            columns,
            line: Line::cut(words)?,
        })
    }
}

/// A join the catalog doesn't declare: this table's column to another
/// table's.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Join {
    pub column: Box<str>,
    pub to: Name,
    pub to_column: Box<str>,
    pub note: Option<Line>,
}

/// Everything known about one table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    /// What one row is.
    pub row: Option<Line>,
    /// The columns that make a row unique, when the catalog's key doesn't
    /// say it (or says it differently).
    pub per: Vec<Box<str>>,
    /// No longer in use: what to use instead, if anything was said.
    pub deprecated: Option<Option<Line>>,
    pub leave_out: Vec<Filter>,
    pub columns: Vec<ColumnFacts>,
    pub watch: Vec<Watch>,
    pub joins: Vec<Join>,
}

impl Facts {
    /// Whether nothing is said.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.row.is_none()
            && self.per.is_empty()
            && self.deprecated.is_none()
            && self.leave_out.is_empty()
            && self.columns.iter().all(ColumnFacts::is_empty)
            && self.watch.is_empty()
            && self.joins.is_empty()
    }

    /// The facts with `watch` added, unless they already say it.
    #[must_use]
    pub fn with_watch(&self, watch: Watch) -> Self {
        let mut facts = self.clone();
        if !facts.watch.contains(&watch) {
            facts.watch.push(watch);
        }
        facts
    }

    /// The facts about `column`, if any were given.
    #[must_use]
    pub fn column(&self, column: &str) -> Option<&ColumnFacts> {
        self.columns.iter().find(|c| &*c.name == column)
    }

    /// The same, with `column` marked personal.
    #[must_use]
    pub fn marked_personal(self, column: &str) -> Self {
        let mut facts = self;
        if let Some(said) = facts.columns.iter_mut().find(|c| &*c.name == column) {
            said.personal = true;
        } else {
            facts.columns.push(ColumnFacts {
                personal: true,
                ..ColumnFacts::named(column)
            });
        }
        facts
    }

    /// Its words a question is matched against: what a row is, what the
    /// columns mean, their codes, the warnings.
    #[must_use]
    pub fn words(&self) -> String {
        let lines = self
            .row
            .iter()
            .chain(self.deprecated.iter().flatten())
            .chain(self.columns.iter().filter_map(|c| c.means.as_ref()))
            .chain(
                self.columns
                    .iter()
                    .flat_map(|c| c.codes.iter().map(|code| &code.means)),
            )
            .chain(self.watch.iter().map(|w| &w.line))
            .map(Line::as_str);
        let codes = self
            .columns
            .iter()
            .flat_map(|c| c.codes.iter().map(|code| &*code.value));
        lines.chain(codes).collect::<Vec<_>>().join(" ")
    }

    /// The facts as the store keeps them and the export writes them.
    #[must_use]
    pub fn to_yaml(&self) -> String {
        yaml::write_table(self)
    }
}

/// Rows of one table that are test data, left out wherever it is read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TestData {
    pub table: Name,
    pub filter: Filter,
}

/// What a team means by a word: SQL that computes it, and what it covers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Term {
    pub name: Line,
    /// Other words the team uses for it: "sales" for revenue. Each at
    /// most [`TERM_NAME_CHARS`].
    pub also: Vec<Line>,
    pub sql: Box<str>,
    pub means: Line,
}

/// At most this many lines on what a database is.
pub const ABOUT: usize = 3;

/// At most this many rules for a database.
pub const RULES: usize = 10;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// A month's name, lower case, for its number (1 to 12).
#[must_use]
pub fn month_name(month: u8) -> Option<&'static str> {
    MONTHS.get(usize::from(month).checked_sub(1)?).copied()
}

/// A month's number (1 to 12) for its name or its first three letters,
/// in any case.
#[must_use]
pub fn month_number(name: &str) -> Option<u8> {
    let name = name.trim().to_lowercase();
    if name.chars().count() < 3 {
        return None;
    }
    MONTHS
        .iter()
        .position(|month| month.starts_with(&name))
        .and_then(|at| u8::try_from(at + 1).ok())
}

/// What is known about the whole database, for every table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseFacts {
    /// What the database is, a sentence each, at most [`ABOUT`]: "A web
    /// shop. A customer places an order for one or more products."
    pub about: Vec<Line>,
    /// Where times are kept, unless a column says otherwise.
    pub time: Option<Time>,
    /// How money is kept, unless a column says otherwise.
    pub money: Option<(Unit, Option<Currency>)>,
    pub test_data: Vec<TestData>,
    pub terms: Vec<Term>,
    /// The month (1 to 12) the business's year starts in, when it was
    /// said: "this quarter" and "this year" follow it.
    pub year_starts: Option<u8>,
    /// What every answer must respect that no other fact says, a line
    /// each, at most [`RULES`]: "Void invoices never count as revenue".
    pub rules: Vec<Line>,
}

impl DatabaseFacts {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.about.is_empty()
            && self.time.is_none()
            && self.money.is_none()
            && self.test_data.is_empty()
            && self.terms.is_empty()
            && self.year_starts.is_none()
            && self.rules.is_empty()
    }

    #[must_use]
    pub fn to_yaml(&self) -> String {
        yaml::write_database(self)
    }
}

/// At most this many notes on a schema.
pub const SCHEMA_NOTES: usize = 5;

/// What is known about one schema, for every table in it. Kept as the
/// knowledge of the schema's name with no table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SchemaFacts {
    /// What the schema holds, in a line: "the shop's orders and payments".
    pub holds: Option<Line>,
    /// Its tables are left out of answers unless a question names them:
    /// copies, archives, another team's tables.
    pub leave_out: bool,
    /// What else to know about it, a line each, at most [`SCHEMA_NOTES`].
    pub notes: Vec<Line>,
}

impl SchemaFacts {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.holds.is_none() && !self.leave_out && self.notes.is_empty()
    }

    #[must_use]
    pub fn to_yaml(&self) -> String {
        yaml::write_schema(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Table};

    #[test]
    fn a_persons_words_become_one_warning_on_the_columns_they_name() {
        let table = Table::new(
            Name::new("public", "shipments"),
            vec![
                Column::new("delivered_at", "timestamptz"),
                Column::new("carrier", "text"),
            ],
        );
        let watch = Watch::from_words("No, delivered_at  empty\nafter 30 days means lost.", &table)
            .unwrap();
        assert_eq!(watch.columns, vec![Box::from("delivered_at")]);
        assert_eq!(
            watch.line.as_str(),
            "No, delivered_at empty after 30 days means lost."
        );
        let long = "word ".repeat(60);
        let cut = Line::cut(&long).unwrap();
        assert!(cut.as_str().ends_with("word…") && cut.as_str().chars().count() <= LINE_CHARS);
        assert!(Watch::from_words("  ", &table).is_none());
        let facts = Facts::default().with_watch(watch.clone()).with_watch(watch);
        assert_eq!(facts.watch.len(), 1, "said once");
    }

    #[test]
    fn a_schemas_facts_are_written_and_read_back() {
        let facts = SchemaFacts {
            holds: Line::new("The shop's orders, payments and refunds").ok(),
            leave_out: true,
            notes: vec![
                Line::new("Copied from production every night at 02:00").unwrap(),
                Line::new("Amounts: \"cents\", not dollars").unwrap(),
            ],
        };
        let text = facts.to_yaml();
        assert!(is_facts(&text));
        assert_eq!(read_schema(&text).unwrap(), facts);
        assert_eq!(
            read_schema(&SchemaFacts::default().to_yaml()).unwrap(),
            SchemaFacts::default()
        );
        assert!(
            read_schema("holds: x\ncolumns: y\n").is_err(),
            "a table's field"
        );
        let many = format!("notes:\n{}", "  - a note\n".repeat(SCHEMA_NOTES + 1));
        assert!(read_schema(&many).is_err(), "too many notes");
        let said = render_schema("shop", &facts);
        assert!(
            said.contains("shop") && said.contains("orders, payments") && said.contains("02:00")
        );
        assert!(said.contains("Leave"), "{said}");
    }
}
