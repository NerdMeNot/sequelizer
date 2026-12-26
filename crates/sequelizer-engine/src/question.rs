//! A question: a query worth keeping, with what changes in it left as
//! blanks (`:since`) to fill in, and how its answer is drawn. One built
//! by picking a table keeps what was picked, so it can be changed the
//! same way; its SQL is written from that.

mod kept;

pub use kept::{built_from, built_text};

use crate::filter::{Family, Test};

/// What a blank takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accepts {
    #[default]
    Text,
    Number,
    Date,
    /// One of a column's values, or more.
    List,
}

impl Accepts {
    pub const ALL: [Self; 4] = [Self::Text, Self::Number, Self::Date, Self::List];

    /// How it is kept in Sequelizer's file.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Number => "number",
            Self::Date => "date",
            Self::List => "list",
        }
    }

    #[must_use]
    pub fn of_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Number => "Number",
            Self::Date => "Date",
            Self::List => "A list",
        }
    }

    /// What suits a column of `type_name`, where its values are few enough
    /// to pick from (`few`) or not.
    #[must_use]
    pub fn of_column(type_name: &str, few: bool) -> Self {
        match Family::of(type_name) {
            Family::Time => Self::Date,
            _ if few => Self::List,
            Family::Number => Self::Number,
            _ => Self::Text,
        }
    }
}

/// A `:name` in a question's SQL, and what it takes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Blank {
    /// As the SQL has it, without its colon.
    pub name: Box<str>,
    /// What people see: "Since".
    pub called: Box<str>,
    pub accepts: Accepts,
    /// For a list: the column its values come from, `schema.table.column`.
    pub from: Option<Box<str>>,
    /// More than one of a list at once.
    pub many: bool,
    /// What it starts at: a value, or a day said from today (`30 days
    /// ago`). Empty for none.
    pub starts: Box<str>,
    /// Left empty it lets everything through; otherwise a value is needed.
    pub may_be_empty: bool,
    /// People may change it; fixed, it is not shown.
    pub changes: bool,
}

impl Blank {
    /// One called `name` in SQL, read as people would say it.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self {
            name: name.into(),
            called: called(name).into(),
            changes: true,
            ..Self::default()
        }
    }

    /// What it takes, in a line: "A date, needed".
    #[must_use]
    pub fn says(&self) -> String {
        let takes = match (self.accepts, self.many) {
            (Accepts::Text, _) => "Text",
            (Accepts::Number, _) => "A number",
            (Accepts::Date, _) => "A date",
            (Accepts::List, false) => "One, from the column",
            (Accepts::List, true) => "One or more, from the column",
        };
        if !self.changes {
            format!("{takes}, fixed")
        } else if self.may_be_empty {
            takes.to_owned()
        } else {
            format!("{takes}, needed")
        }
    }
}

/// `placed_since` → "Placed since".
#[must_use]
pub fn called(name: &str) -> String {
    let words = name.replace('_', " ");
    let mut chars = words.trim().chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Where a question came from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CameFrom {
    /// Made in Questions.
    #[default]
    Questions,
    Query,
    Explorer,
    /// A conversation, by its id while it is kept.
    Conversation(Option<i64>),
}

impl CameFrom {
    #[must_use]
    pub const fn key(&self) -> &'static str {
        match self {
            Self::Questions => "questions",
            Self::Query => "query",
            Self::Explorer => "explorer",
            Self::Conversation(_) => "conversation",
        }
    }

    #[must_use]
    pub fn of_key(key: &str, thread: Option<i64>) -> Self {
        match key {
            "query" => Self::Query,
            "explorer" => Self::Explorer,
            "conversation" => Self::Conversation(thread),
            _ => Self::Questions,
        }
    }

    #[must_use]
    pub const fn says(&self) -> &'static str {
        match self {
            Self::Questions => "Questions",
            Self::Query => "Query",
            Self::Explorer => "Explorer",
            Self::Conversation(_) => "A conversation",
        }
    }
}

/// What a version of a question holds: everything that decides its rows.
/// How they are drawn is the question's, whatever version answers it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Asks {
    pub sql: Box<str>,
    pub blanks: Vec<Blank>,
    /// What was picked, for one built without SQL.
    pub built: Option<Built>,
}

impl Asks {
    /// What differs from `before`, in a line for its versions; `None`
    /// where nothing does.
    #[must_use]
    pub fn changed_from(&self, before: &Self) -> Option<String> {
        let missing = |of: &Self, from: &Self| -> Vec<String> {
            of.blanks
                .iter()
                .filter(|b| !from.blanks.iter().any(|other| other.name == b.name))
                .map(|b| b.called.to_string())
                .collect()
        };
        let (added, gone) = (missing(self, before), missing(before, self));
        let altered = self.blanks.iter().any(|b| {
            let known = before.blanks.iter().find(|other| other.name == b.name);
            known.is_some_and(|known| known != b)
        });
        let said: Vec<String> = [
            (!added.is_empty()).then(|| format!("asks for {}", added.join(", "))),
            (!gone.is_empty()).then(|| format!("no longer asks for {}", gone.join(", "))),
            (added.is_empty() && gone.is_empty() && self.sql != before.sql)
                .then(|| "the query changed".to_owned()),
            altered.then(|| "a filter works differently".to_owned()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if said.is_empty() {
            return (self != before).then(|| "What was picked changed".to_owned());
        }
        Some(called(&said.join(", ")))
    }
}

/// A question built by picking.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Built {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub joins: Vec<Joined>,
    /// Rows always left out, from what is known of the table.
    pub keeps: Vec<Keeps>,
    pub show: Vec<Measure>,
    pub only: Vec<Only>,
    pub each: Vec<Each>,
}

/// A table joined through a reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    /// The columns pointing at it, of the table built from.
    pub columns: Vec<Box<str>>,
    pub schema: Box<str>,
    pub table: Box<str>,
    pub target_columns: Vec<Box<str>>,
}

/// A condition the kept rows meet, and how it is said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keeps {
    pub said: Box<str>,
    pub sql: Box<str>,
}

/// A column: of the table built from (0), or of the nth join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Col {
    pub table: usize,
    pub name: Box<str>,
    pub type_name: Box<str>,
}

/// How a column is summed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sum {
    /// How many rows; needs no column.
    Rows,
    Total,
    Average,
    Least,
    Most,
    Different,
}

impl Sum {
    pub const ALL: [Self; 6] = [
        Self::Rows,
        Self::Total,
        Self::Average,
        Self::Least,
        Self::Most,
        Self::Different,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Rows => "rows",
            Self::Total => "total",
            Self::Average => "average",
            Self::Least => "least",
            Self::Most => "most",
            Self::Different => "different",
        }
    }

    #[must_use]
    pub fn of_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// The ways a column of `family` can be summed up.
    #[must_use]
    pub const fn of(family: Family) -> &'static [Self] {
        match family {
            Family::Number => &[
                Self::Total,
                Self::Average,
                Self::Least,
                Self::Most,
                Self::Different,
            ],
            Family::Time => &[Self::Least, Self::Most, Self::Different],
            Family::Text | Family::Boolean | Family::Other => &[Self::Different],
            Family::Json => &[],
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rows => "How many rows",
            Self::Total => "Sum",
            Self::Average => "Average",
            Self::Least => "Smallest",
            Self::Most => "Largest",
            Self::Different => "How many different",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measure {
    pub sum: Sum,
    /// `None` only for how many rows.
    pub col: Option<Col>,
}

impl Measure {
    #[must_use]
    pub const fn rows() -> Self {
        Self {
            sum: Sum::Rows,
            col: None,
        }
    }

    /// "Sum of amount".
    #[must_use]
    pub fn says(&self) -> String {
        match &self.col {
            Some(col) if self.sum == Sum::Different => format!("How many different {}", col.name),
            Some(col) => format!("{} of {}", self.sum.name(), col.name),
            None => self.sum.name().to_owned(),
        }
    }
}

/// How an asked value is held against its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Against {
    /// The column is the value, or one of them.
    Is,
    /// The column is the value or past it.
    From,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Holds {
    Fixed(Test),
    /// Asked each time, by the blank of this name.
    Asked(Against, Box<str>),
}

/// A condition on a column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Only {
    pub col: Col,
    pub holds: Holds,
}

/// A stretch of time rows are gathered by, the shortest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Step {
    pub const ALL: [Self; 6] = [
        Self::Hour,
        Self::Day,
        Self::Week,
        Self::Month,
        Self::Quarter,
        Self::Year,
    ];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Quarter => "quarter",
            Self::Year => "year",
        }
    }

    /// About how many days one is long.
    #[must_use]
    pub const fn days(self) -> i64 {
        match self {
            Self::Hour | Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Quarter => 91,
            Self::Year => 365,
        }
    }

    /// The stretch that shows the shape of `days` days where this one, the
    /// one picked, leaves no more than two marks; `None` where it does well.
    #[must_use]
    pub const fn for_a_stretch_of(self, days: i64) -> Option<Self> {
        if matches!(self, Self::Hour) || days > 2 * self.days() {
            return None;
        }
        match days {
            ..=2 => Some(Self::Hour),
            3..=93 if !matches!(self, Self::Day) => Some(Self::Day),
            94.. => Some(Self::Month),
            _ => None,
        }
    }

    #[must_use]
    pub fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.word() == word)
    }
}

/// What the rows are gathered by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Each {
    pub col: Col,
    /// For a time.
    pub by: Option<Step>,
}

impl Each {
    /// "`refunded_at`, by week".
    #[must_use]
    pub fn says(&self) -> String {
        self.by.map_or_else(
            || self.col.name.to_string(),
            |step| format!("{}, by {}", self.col.name, step.word()),
        )
    }
}

impl Built {
    /// From one table, counting its rows.
    #[must_use]
    pub fn from(schema: &str, table: &str) -> Self {
        Self {
            schema: schema.into(),
            table: table.into(),
            show: vec![Measure::rows()],
            ..Self::default()
        }
    }

    /// Whether it shows the rows themselves: nothing is summed up.
    #[must_use]
    pub const fn lists_rows(&self) -> bool {
        self.show.is_empty() && self.each.is_empty()
    }

    /// A name for it: "Refunds per week", "Sum of amount by reason".
    #[must_use]
    pub fn suggests(&self) -> String {
        let what = match self.show.as_slice() {
            [one] if one.col.is_some() => one.says(),
            _ => called(&self.table),
        };
        let each: Vec<String> = self
            .each
            .iter()
            .map(|each| match each.by {
                Some(step) => format!("per {}", step.word()),
                None => format!("by {}", each.col.name.replace('_', " ")),
            })
            .collect();
        match each.as_slice() {
            [] => what,
            each => format!("{what} {}", each.join(", ")),
        }
    }

    /// Without its `at`th join (from 0) and all that was picked through it.
    #[must_use]
    pub fn without_join(self, at: usize) -> Self {
        let gone = at + 1;
        let kept = |col: &Col| col.table != gone;
        let moved = |col: Col| Col {
            table: if col.table > gone {
                col.table - 1
            } else {
                col.table
            },
            ..col
        };
        Self {
            joins: self
                .joins
                .into_iter()
                .enumerate()
                .filter(|(n, _)| *n != at)
                .map(|(_, join)| join)
                .collect(),
            show: self
                .show
                .into_iter()
                .filter(|m| m.col.as_ref().is_none_or(kept))
                .map(|m| Measure {
                    col: m.col.map(moved),
                    ..m
                })
                .collect(),
            only: self
                .only
                .into_iter()
                .filter(|o| kept(&o.col))
                .map(|o| Only {
                    col: moved(o.col),
                    ..o
                })
                .collect(),
            each: self
                .each
                .into_iter()
                .filter(|e| kept(&e.col))
                .map(|e| Each {
                    col: moved(e.col),
                    ..e
                })
                .collect(),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_period_is_looked_at_closer() {
        let closer = |step: Step, days| step.for_a_stretch_of(days);
        // Months over July: its days. Over a year they do well.
        assert_eq!(closer(Step::Month, 31), Some(Step::Day));
        assert_eq!(closer(Step::Month, 365), None);
        assert_eq!(closer(Step::Year, 365), Some(Step::Month));
        assert_eq!(closer(Step::Quarter, 90), Some(Step::Day));
        assert_eq!(closer(Step::Day, 1), Some(Step::Hour));
        assert_eq!(closer(Step::Day, 7), None);
        assert_eq!(closer(Step::Hour, 1), None);
    }

    #[test]
    fn a_built_question_suggests_its_name() {
        let col = |name: &str| Col {
            table: 0,
            name: name.into(),
            type_name: "text".into(),
        };
        let refunds = Built::from("sales", "refunds");
        assert_eq!(refunds.suggests(), "Refunds");
        let weekly = Built {
            each: vec![Each {
                col: col("refunded_at"),
                by: Some(Step::Week),
            }],
            ..refunds.clone()
        };
        assert_eq!(weekly.suggests(), "Refunds per week");
        let sums = Built {
            show: vec![Measure {
                sum: Sum::Total,
                col: Some(col("amount")),
            }],
            each: vec![Each {
                col: col("refund_reason"),
                by: None,
            }],
            ..refunds
        };
        assert_eq!(sums.suggests(), "Sum of amount by refund reason");
    }

    #[test]
    fn a_blank_says_what_it_takes() {
        let since = Blank {
            accepts: Accepts::Date,
            ..Blank::named("placed_since")
        };
        assert_eq!(&*since.called, "Placed since");
        assert_eq!(since.says(), "A date, needed");
        let reason = Blank {
            accepts: Accepts::List,
            many: true,
            may_be_empty: true,
            ..Blank::named("reason")
        };
        assert_eq!(reason.says(), "One or more, from the column");
    }

    #[test]
    fn a_version_says_what_changed() {
        let first = Asks {
            sql: "SELECT 1".into(),
            ..Asks::default()
        };
        assert_eq!(first.changed_from(&first), None);
        let second = Asks {
            sql: "SELECT :since".into(),
            blanks: vec![Blank::named("since")],
            ..Asks::default()
        };
        assert_eq!(
            second.changed_from(&first).as_deref(),
            Some("Asks for Since")
        );
        assert_eq!(
            first.changed_from(&second).as_deref(),
            Some("No longer asks for Since")
        );
        let third = Asks {
            sql: "SELECT 2, :since".into(),
            blanks: vec![Blank {
                may_be_empty: true,
                ..Blank::named("since")
            }],
            ..Asks::default()
        };
        assert_eq!(
            third.changed_from(&second).as_deref(),
            Some("The query changed, a filter works differently")
        );
    }

    #[test]
    fn a_join_taken_away_takes_what_came_through_it() {
        let col = |table, name: &str| Col {
            table,
            name: name.into(),
            type_name: "text".into(),
        };
        let join = |table: &str| Joined {
            columns: vec!["x_id".into()],
            schema: "s".into(),
            table: table.into(),
            target_columns: vec!["id".into()],
        };
        let built = Built {
            joins: vec![join("orders"), join("shipments")],
            each: vec![
                Each {
                    col: col(1, "country"),
                    by: None,
                },
                Each {
                    col: col(2, "carrier"),
                    by: None,
                },
            ],
            ..Built::from("s", "refunds")
        };
        let left = built.without_join(0);
        assert_eq!(left.joins, [join("shipments")]);
        assert_eq!(left.each.len(), 1);
        assert_eq!(left.each[0].col, col(1, "carrier"));
        assert_eq!(left.show, [Measure::rows()]);
    }

    #[test]
    fn what_suits_a_column_is_read_from_its_type() {
        assert_eq!(Accepts::of_column("date", true), Accepts::Date);
        assert_eq!(Accepts::of_column("bigint", false), Accepts::Number);
        assert_eq!(Accepts::of_column("text", true), Accepts::List);
        assert_eq!(Accepts::of_column("text", false), Accepts::Text);
    }
}
