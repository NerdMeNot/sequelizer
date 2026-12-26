//! Why an answer found nothing, once the data was asked: a value no row
//! holds, a time with no rows in it, or conditions that are never met
//! together. Only what a read showed is said; nothing is guessed.

use super::period::{Day, Period};
use crate::Name;

/// The most values said beside one that isn't there.
pub const BESIDE: usize = 3;

/// Why nothing was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// No row holds the value the person's words stand for, in any case.
    NoValue {
        table: Name,
        column: Box<str>,
        /// The person's words: "in Norway".
        words: Box<str>,
        /// The value looked for: "NO".
        value: Box<str>,
        /// Some it does hold, the most common first.
        held: Vec<Box<str>>,
        /// It holds others too.
        more: bool,
    },
    /// Every row is before the time asked about, or every one after.
    NoTime {
        table: Name,
        /// The person's words: "in November".
        words: Box<str>,
        /// The first and last days there are rows for.
        first: Day,
        last: Day,
        /// The rows end before the time asked about.
        ended: bool,
    },
    /// Each of these has rows, in the person's words, and none has all.
    Apart(Vec<Box<str>>),
}

/// Where the rows are, when the time asked about has none.
#[must_use]
pub fn outside(period: &Period, first: Day, last: Day) -> Option<bool> {
    if last < period.from {
        Some(true)
    } else if first >= period.until {
        Some(false)
    } else {
        None
    }
}

impl Why {
    /// The answer, as the person reads it.
    #[must_use]
    pub fn said(&self) -> String {
        match self {
            Self::NoValue {
                table,
                column,
                words,
                value,
                ..
            } => {
                let word = bare(words);
                let taken = if word.eq_ignore_ascii_case(value) {
                    String::new()
                } else {
                    format!(", which is how I read “{word}”")
                };
                format!(
                    "None, because **nothing in {} has {column} “{value}”**{taken}.",
                    table.table
                )
            }
            Self::NoTime {
                table,
                words,
                ended,
                ..
            } => format!(
                "None, because **{} {} {}**.",
                table.table,
                if *ended {
                    "has no rows as late as"
                } else {
                    "has no rows as early as"
                },
                bare(words)
            ),
            Self::Apart(words) => {
                let each: Vec<String> = words
                    .iter()
                    .map(|words| format!("“{}”", bare(words)))
                    .collect();
                format!(
                    "None. There are rows for {}, but **none this query counts has {}**.",
                    listed(&each),
                    if each.len() == 2 {
                        "both"
                    } else {
                        "all of them"
                    }
                )
            }
        }
    }

    /// As a follow-up is told it, and the thread keeps it: in the person's
    /// own words, never a value of the data.
    #[must_use]
    pub fn told(&self) -> String {
        match self {
            Self::NoValue {
                table,
                column,
                words,
                ..
            } => format!(
                "None: nothing in {} has {column} “{}”.",
                table.table,
                bare(words)
            ),
            Self::NoTime { .. } | Self::Apart(_) => self.said().replace("**", ""),
        }
    }

    /// What is there instead, read from the data: for the person alone.
    #[must_use]
    pub fn beside(&self) -> Option<String> {
        match self {
            Self::NoValue { held, more, .. } => (!held.is_empty()).then(|| {
                let held: Vec<String> = held.iter().map(ToString::to_string).collect();
                let others = if *more { ", among others" } else { "" };
                format!("It has {}{others}.", listed(&held))
            }),
            Self::NoTime {
                first, last, ended, ..
            } => Some(if *ended {
                format!("The newest is from {} {}.", last.short(), last.year)
            } else {
                format!("The oldest is from {} {}.", first.short(), first.year)
            }),
            Self::Apart(_) => None,
        }
    }

    /// What to ask instead: `question` with what is there in place of
    /// what isn't, or for what there is.
    #[must_use]
    pub fn next(&self, question: &str) -> Vec<Box<str>> {
        match self {
            Self::NoValue {
                table,
                column,
                words,
                held,
                more,
                ..
            } => {
                let instead = held
                    .iter()
                    .take(2)
                    .filter_map(|value| swapped(question, bare(words), value));
                let which =
                    more.then(|| format!("Which values does {}.{column} hold?", table.table));
                instead.chain(which).map(Into::into).collect()
            }
            Self::NoTime {
                words,
                first,
                last,
                ended,
                ..
            } => {
                let day = if *ended { last } else { first };
                let month = format!("in {} {}", day.month_name(), day.year);
                swapped(question, words, &month)
                    .map(|asked| asked.replace("in in ", "in "))
                    .into_iter()
                    .map(Into::into)
                    .collect()
            }
            Self::Apart(_) => Vec::new(),
        }
    }
}

/// `words` without the small word they start with: "in Norway" → "Norway".
#[must_use]
pub fn bare(words: &str) -> &str {
    let words = words.trim();
    match words.split_once(' ') {
        Some((first, rest))
            if ["in", "from", "to", "for", "of", "at", "with", "by", "on"]
                .iter()
                .any(|small| first.eq_ignore_ascii_case(small)) =>
        {
            rest.trim()
        }
        _ => words,
    }
}

/// `question` with `words` in it, whatever their case, made `instead`.
/// `None` where it doesn't have them as whole words.
fn swapped(question: &str, words: &str, instead: &str) -> Option<String> {
    if words.is_empty() {
        return None;
    }
    // ASCII letters alone change, so every place stays where it was.
    let (low, sought) = (question.to_ascii_lowercase(), words.to_ascii_lowercase());
    let at = low.find(&sought)?;
    let (before, rest) = (question.get(..at)?, question.get(at..)?);
    let after = rest.get(words.len()..)?;
    let whole =
        !before.ends_with(char::is_alphanumeric) && !after.starts_with(char::is_alphanumeric);
    whole.then(|| format!("{before}{instead}{after}"))
}

/// "a", "a and b", "a, b and c".
fn listed(each: &[String]) -> String {
    match each {
        [] => String::new(),
        [one] => one.clone(), // returned owned
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norway(held: &[&str], more: bool) -> Why {
        Why::NoValue {
            table: Name::new("sales", "customers"),
            column: "country".into(),
            words: "in Norway".into(),
            value: "Norway".into(),
            held: held.iter().map(|&v| v.into()).collect(),
            more,
        }
    }

    #[test]
    fn a_value_nobody_has_is_said_with_what_there_is() {
        let why = norway(&["Sweden", "Denmark", "Germany"], true);
        assert_eq!(
            why.said(),
            "None, because **nothing in customers has country “Norway”**."
        );
        assert_eq!(
            why.beside().unwrap(),
            "It has Sweden, Denmark and Germany, among others."
        );
        assert_eq!(
            why.next("How many refunds in norway?"),
            [
                "How many refunds in Sweden?".into(),
                "How many refunds in Denmark?".into(),
                Box::from("Which values does customers.country hold?"),
            ]
        );
        assert_eq!(norway(&[], false).beside(), None);
    }

    #[test]
    fn what_goes_to_a_model_names_no_value_of_the_data() {
        let mut why = norway(&["Sweden"], false);
        if let Why::NoValue { value, .. } = &mut why {
            *value = "NO-1".into();
        }
        let told = why.told();
        assert_eq!(told, "None: nothing in customers has country “Norway”.");
    }

    #[test]
    fn a_value_read_from_other_words_says_so() {
        let Why::NoValue {
            table,
            column,
            words,
            held,
            more,
            ..
        } = norway(&[], false)
        else {
            unreachable!()
        };
        let why = Why::NoValue {
            table,
            column,
            words,
            value: "NO".into(),
            held,
            more,
        };
        assert!(
            why.said()
                .ends_with("“NO”**, which is how I read “Norway”.")
        );
    }

    #[test]
    fn a_time_past_the_newest_row_offers_that_month() {
        let day = |y, m, d| Day::new(y, m, d).unwrap();
        let november = Period {
            from: day(2026, 11, 1),
            until: day(2026, 12, 1),
            so_far: false,
        };
        let (first, last) = (day(2025, 1, 4), day(2026, 10, 3));
        assert_eq!(outside(&november, first, last), Some(true));
        assert_eq!(outside(&november, first, day(2026, 11, 1)), None);
        assert_eq!(
            outside(&november, day(2026, 12, 1), day(2026, 12, 9)),
            Some(false)
        );
        let why = Why::NoTime {
            table: Name::new("sales", "orders"),
            words: "November".into(),
            first,
            last,
            ended: true,
        };
        assert_eq!(
            why.said(),
            "None, because **orders has no rows as late as November**."
        );
        assert_eq!(why.beside().unwrap(), "The newest is from 3 Oct 2026.");
        assert_eq!(
            why.next("Orders in November by country"),
            [Box::from("Orders in October 2026 by country")]
        );
    }

    #[test]
    fn conditions_that_never_meet_are_named() {
        let why = Why::Apart(vec!["in Norway".into(), "in November".into()]);
        assert_eq!(
            why.said(),
            "None. There are rows for “Norway” and “November”, but **none this query counts has both**."
        );
        assert_eq!(why.next("anything").len(), 0);
    }

    #[test]
    fn only_whole_words_are_swapped() {
        assert_eq!(swapped("Sales in Omani shops", "Oman", "Chad"), None);
        assert_eq!(swapped("Sales", "", "Chad"), None);
    }
}
