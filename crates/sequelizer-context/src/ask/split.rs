//! The one thing the model does before anything is matched: it splits a
//! question into its parts, in the person's own words, a line each. It is
//! sent the question alone (and, for a follow-up, the reading so far):
//! no tables, no facts, no values.

/// What the model is told to do with the question.
pub const SPLIT_RULES: &str = "\
Split the person's question about their database into its parts, in their own words. \
Answer with these lines only, one part per line, and nothing else:
data: yes or no. no when the question isn't asking for figures or rows from the data \
(it asks about the schema, SQL, an error, the server, or is chat).
measure: what is counted or added up
filter: one condition on the rows (a line for each)
time: the time they name
by: what to split the answer by
shape: what they want to see, in a few words: a total, a list, the top 10, a trend
Leave out a line with nothing on it. Never add words they didn't say. \
For a follow-up, what came before is given: answer with the whole new reading, \
keeping from the reading before whatever the follow-up doesn't change. \
A follow-up to figures (\"and by country?\", \"what about October?\") asks for data.";

/// A question in parts, as the model split it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Split {
    /// It asks for figures or rows; otherwise the assistant answers it
    /// the usual way.
    pub data: bool,
    pub measures: Vec<Box<str>>,
    pub filters: Vec<Box<str>>,
    pub times: Vec<Box<str>>,
    pub by: Vec<Box<str>>,
    pub shape: Option<Box<str>>,
}

/// The longest a part may be: anything longer isn't a part.
const PART_CHARS: usize = 80;

/// What is sent: the question, after the reading so far for a follow-up.
#[must_use]
pub fn split_request(question: &str, earlier: Option<&str>) -> String {
    match earlier {
        Some(earlier) => {
            format!("Earlier in this conversation:\n{earlier}\n\nThe follow-up: {question}")
        }
        None => format!("The question: {question}"),
    }
}

/// The model's lines as a split; `None` when they aren't one (it answered
/// in sentences, or said nothing usable).
#[must_use]
pub fn read_split(answer: &str) -> Option<Split> {
    let mut split = Split::default();
    let mut said_data = false;
    for line in answer.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ']);
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches(['"', '`', '.']).trim();
        if value.is_empty() || value.chars().count() > PART_CHARS {
            continue;
        }
        match key.trim().to_ascii_lowercase().as_str() {
            "data" => {
                said_data = true;
                split.data = value.eq_ignore_ascii_case("yes");
            }
            "measure" => split.measures.push(value.into()),
            "filter" => split.filters.push(value.into()),
            "time" => split.times.push(value.into()),
            "by" => split.by.push(value.into()),
            "shape" => split.shape = Some(value.into()),
            _ => {}
        }
    }
    said_data.then_some(split)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_lines_become_parts() {
        let split = read_split(
            "data: yes\nmeasure: sales\nfilter: the clothing category\n- time: this quarter\nshape: a total\n",
        )
        .unwrap();
        assert!(split.data);
        assert_eq!(&*split.measures[0], "sales");
        assert_eq!(&*split.filters[0], "the clothing category");
        assert_eq!(&*split.times[0], "this quarter");
        assert_eq!(split.shape.as_deref(), Some("a total"));
    }

    #[test]
    fn sentences_are_not_a_split() {
        assert!(read_split("Sure! Here is how I'd read it.").is_none());
        assert!(!read_split("data: no").unwrap().data);
        assert!(split_request("Shoes instead", Some("measure: sales")).contains("follow-up"));
    }
}
