//! The query in the model's answer. The values found on this Mac are
//! named `:v1`, `:v2`…; they are filled in here, after the model answers,
//! so they never travel. A query the planner refuses goes back with the
//! planner's words, a few times at most; then the rows are said in words.

use super::understand::AGAIN;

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
            0 => "No value has a name here, so use no :v at all".to_owned(),
            1 => "The only name is :v1".to_owned(),
            count => format!("The only names are :v1 to :v{count}"),
        };
        format!(
            "That can't be used: {self}. {names}. Write dates, numbers and anything else out as \
             literals: '2026-10-01'. {AGAIN}"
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
         Put it right, with the same rules. {AGAIN}"
    )
}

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

/// What the model is told when it says what the rows answer.
pub const SUMMARY_RULES: &str = "\
Answer the question from these rows, as an analyst would, in at most three short sentences of plain text. \
Lead with the answer itself: the figure that answers it, said plainly with its unit. \
Then, only if the rows show it, one sentence of context: how it changed, what dominates, \
or a point code noticed as unusual. Then one caveat only if the rows suggest one \
(a period not over yet, very few rows, values left out); with none, say nothing of it. \
The person has read the note, if there is one: don't repeat or mention it, and answer for the time it says. \
Never say what the rows don't hold or can't show, or how the query works. \
No lists, no headings, no SQL, no advice, no guesses at causes, nothing the rows don't show.";

/// What follows the rows where the person asks why a figure changed, and
/// code told the change apart.
#[must_use]
pub fn why_said(told: &str) -> String {
    format!(
        "\n\nThey ask why it changed. Code held it against the stretch before, and told the change apart \
         (where it is, never what caused it):\n{told}\n\
         Answer with the change, then the parts that made most of it, by name; say plainly where no part did."
    )
}

/// Said after [`SUMMARY_RULES`] where the query may still be put right.
pub const CHECK_RULES: &str = "\
\n\nFirst hold the query against the question. If its rows don't answer what was asked \
(another thing is counted, a condition nobody asked for, a part of the question left out, \
another time than the one asked for that the note doesn't explain), don't answer from them: say only \
wrong: and in one sentence what is wrong. Few rows or a surprising figure isn't wrong. \
If they do answer it, just answer: say nothing of having checked.";

/// Said after [`SUMMARY_RULES`]: what to ask next.
pub const NEXT_RULES: &str = "\
\n\nAfter the answer, on lines of their own, two or three questions the person would most likely ask next, each as\n\
next: Which publishers have the heaviest heroes?\n\
Short and in their kind of words, at most ten words each, standing on their own, each about something else that these rows raise. \
Only what the tables given can answer. None where nothing worth asking follows.";

/// How a line that asks something next starts.
const NEXT: &str = "next:";
/// The most questions offered next, and the longest one.
const NEXTS: usize = 3;
const NEXT_LONG: usize = 90;

/// An answer's own words, and the questions to ask next that end them.
/// Read while it still arrives too: a line that may become one is held.
#[must_use]
pub fn split_next(said: &str) -> (&str, Vec<&str>) {
    fn next(line: &str) -> Option<&str> {
        let line = line.trim_start_matches(['-', '*', ' ']);
        let start = line.get(..NEXT.len())?;
        start
            .eq_ignore_ascii_case(NEXT)
            .then(|| line.get(NEXT.len()..).unwrap_or_default().trim())
    }
    let mut at = 0;
    let mut ends = None;
    let mut asked = Vec::new();
    for line in said.split_inclusive('\n') {
        let open = !line.ends_with('\n');
        let begun = line.trim().to_ascii_lowercase();
        if let Some(question) = next(line) {
            ends.get_or_insert(at);
            let whole = (1..=NEXT_LONG).contains(&question.chars().count());
            if whole && asked.len() < NEXTS && !asked.contains(&question) {
                asked.push(question);
            }
        } else if open && !begun.is_empty() && NEXT.starts_with(&*begun) {
            ends.get_or_insert(at);
        }
        at += line.len();
    }
    (
        said.get(..ends.unwrap_or(at)).unwrap_or(said).trim_end(),
        asked,
    )
}

/// How an answer that is no answer starts.
const WRONG: &str = "wrong:";

/// What is wrong with the query, where that is what the model answered
/// instead of from its rows.
#[must_use]
pub fn wrong_in(said: &str) -> Option<&str> {
    let said = said.trim_start();
    let start = said.get(..WRONG.len())?;
    (start.eq_ignore_ascii_case(WRONG)).then(|| said.get(WRONG.len()..).unwrap_or_default().trim())
}

/// Whether words that have begun to arrive may still turn out to be
/// [`wrong_in`]'s: they aren't shown until that is known.
#[must_use]
pub fn may_be_wrong(said: &str) -> bool {
    let said = said.trim_start();
    let start = said.get(..WRONG.len()).unwrap_or(said);
    !start.is_empty()
        && WRONG
            .get(..start.len())
            .is_some_and(|wrong| start.eq_ignore_ascii_case(wrong))
}

#[cfg(test)]
mod tests {
    use super::super::understand::UNDERSTAND_RULES;
    use super::*;

    #[test]
    fn what_to_ask_next_is_told_from_the_answer_as_it_arrives() {
        let said = "Marvel made 387.\nnext: Who is heaviest?\n- Next: Who is heaviest?\nnext: \nnext: By year?";
        let (words, next) = split_next(said);
        assert_eq!(words, "Marvel made 387.");
        assert_eq!(next, ["Who is heaviest?", "By year?"]);
        // Never drawn as part of the answer, not even its first letters.
        assert_eq!(split_next("Marvel made 387.\nne").0, "Marvel made 387.");
        assert_eq!(
            split_next("Marvel made 387.\nNew ones").0,
            "Marvel made 387.\nNew ones"
        );
        assert_eq!(split_next("Next to none.").0, "Next to none.");
        assert_eq!(split_next(""), ("", Vec::new()));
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
        assert!(UNDERSTAND_RULES.contains("dates, numbers and anything else are written out"));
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

    #[test]
    fn an_answer_that_finds_the_query_wrong_is_told_from_one() {
        assert_eq!(
            wrong_in("Wrong: it counts late flights only."),
            Some("it counts late flights only.")
        );
        assert_eq!(wrong_in("Wrong airports aren't in it."), None);
        assert_eq!(wrong_in("né: 5"), None);
        for begun in ["w", "Wron", "wrong: it"] {
            assert!(may_be_wrong(begun), "{begun}");
        }
        for answer in ["", "With 12", "Wrong airports", "12"] {
            assert!(!may_be_wrong(answer), "{answer}");
        }
    }
}
