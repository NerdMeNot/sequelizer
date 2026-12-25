//! What a conversation has settled, carried into its next question: the
//! question before, how it was read, its query (values as `:v1`, never
//! written out) and what its answer said. The model reads a follow-up such
//! as "now by country" against it; the person sees it in one line.

use std::fmt::Write as _;

use super::reading::Reading;

/// The most characters of an earlier answer carried: its gist, not all of it.
const SAID_CHARS: usize = 600;

/// The turn before a new question, as it is carried.
#[derive(Debug, Clone, Copy, Default)]
pub struct Carried<'a> {
    /// The question before.
    pub question: &'a str,
    /// How it was read, when it was read in phases and settled.
    pub reading: Option<&'a Reading>,
    /// Its query, values as `:v1`.
    pub sql: Option<&'a str>,
    /// What its answer said, in words.
    pub said: Option<&'a str>,
}

impl Carried<'_> {
    /// Whether there is anything to carry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.question.trim().is_empty()
    }

    /// What the model is told, before the new question.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        if self.is_empty() {
            return out;
        }
        // Writing to a String can't fail.
        writeln!(out, "The question before: {}", self.question.trim()).ok();
        if let Some(reading) = self.reading.filter(|r| !r.parts.is_empty()) {
            let lines = reading.lines(&reading.known());
            writeln!(out, "How it was read:\n{lines}").ok();
        }
        if let Some(sql) = self.sql.map(str::trim).filter(|s| !s.is_empty()) {
            writeln!(
                out,
                "Its query (:v1, :v2… stand for its values):\n```sql\n{sql}\n```"
            )
            .ok();
        }
        if let Some(said) = self.said.map(str::trim).filter(|s| !s.is_empty()) {
            writeln!(out, "What its answer said: {}", gist(said)).ok();
        }
        out
    }

    /// The one line the person sees over the question box: what a
    /// follow-up builds on.
    #[must_use]
    pub fn line(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let chips: Vec<&str> = self.reading.map_or_else(Vec::new, |reading| {
            reading
                .parts
                .iter()
                .filter_map(|part| part.meaning().map(|m| &*m.chip))
                .collect()
        });
        Some(if chips.is_empty() {
            short(self.question.trim(), 60)
        } else {
            chips.join(" · ")
        })
    }
}

/// What the model is told of the query a question is about, called `said`
/// ("the question “Late deliveries”"); its SQL only where query text may
/// be sent.
#[must_use]
pub fn about_query(said: &str, sql: Option<&str>) -> String {
    match sql.map(str::trim).filter(|sql| !sql.is_empty()) {
        Some(sql) => format!(
            "The person is asking about {said}. \
             \u{201c}It\u{201d}, \u{201c}this\u{201d} and \u{201c}these\u{201d} are this query and its rows:\n```sql\n{sql}\n```\n"
        ),
        None => {
            format!("The person is asking about {said}. Its SQL isn't sent from this connection.\n")
        }
    }
}

/// An answer's words cut to its gist: whole sentences up to
/// [`SAID_CHARS`], else the first ones cut at a word.
fn gist(said: &str) -> String {
    let flat = said.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= SAID_CHARS {
        return flat;
    }
    short(&flat, SAID_CHARS)
}

/// `text` cut to `most` characters at a word, with an ellipsis.
fn short(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_owned();
    }
    let cut: String = text.chars().take(most).collect();
    let at_word = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    format!("{}…", at_word.trim_end_matches([',', ';', ':', '.']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::reading::{Meaning, Outcome, Part, Role, Source};

    fn reading() -> Reading {
        Reading {
            parts: vec![
                Part {
                    role: Role::Measure,
                    words: "sales".into(),
                    outcome: Outcome::One(Meaning {
                        chip: "Sales".into(),
                        tip: "".into(),
                        source: Source::Words,
                    }),
                },
                Part {
                    role: Role::Time,
                    words: "last month".into(),
                    outcome: Outcome::One(Meaning {
                        chip: "1 Nov – 30 Nov".into(),
                        tip: "".into(),
                        source: Source::Words,
                    }),
                },
            ],
        }
    }

    #[test]
    fn a_follow_up_is_told_the_question_before_and_its_query() {
        let read = reading();
        let carried = Carried {
            question: "What were sales last month?",
            reading: Some(&read),
            sql: Some("SELECT sum(total) FROM public.orders WHERE status = :v1"),
            said: Some("Sales were €41,380."),
        };
        let text = carried.text();
        assert!(text.contains("The question before: What were sales last month?"));
        assert!(text.contains("measure: sales | Sales\ntime: last month | 1 Nov – 30 Nov"));
        assert!(text.contains("status = :v1"));
        assert!(text.contains("€41,380"));
        assert_eq!(carried.line().as_deref(), Some("Sales · 1 Nov – 30 Nov"));
    }

    #[test]
    fn a_query_asked_about_is_told_with_its_sql_only_where_allowed() {
        let told = about_query("the tile “Reasons”", Some(" SELECT 1 "));
        assert!(told.contains("the tile “Reasons”") && told.contains("```sql\nSELECT 1\n```"));
        let withheld = about_query("the tile “Reasons”", None);
        assert!(withheld.contains("isn't sent") && !withheld.contains("```"));
        assert_eq!(about_query("it", Some("  ")), about_query("it", None));
    }

    #[test]
    fn an_answer_in_words_is_carried_by_its_question_and_gist() {
        let long = "word ".repeat(400);
        let carried = Carried {
            question: "Why is the orders table so large compared with what it holds today?",
            said: Some(&long),
            ..Carried::default()
        };
        let text = carried.text();
        assert!(!text.contains("How it was read"));
        assert!(text.chars().count() < 800, "{}", text.len());
        assert_eq!(
            carried.line().as_deref(),
            Some("Why is the orders table so large compared with what it…")
        );
        assert!(Carried::default().line().is_none());
        assert_eq!(Carried::default().text(), "");
    }
}
