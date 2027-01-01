//! Text that may be handed to someone else: with the values taken out that
//! can be told from the rest, as for a report on a conversation.

use std::collections::HashMap;

/// What stands where a value was.
const VALUE: &str = "\u{2039}value\u{203a}";
/// The shortest value looked for by its own words: one letter is a code,
/// and would be found everywhere.
const SHORTEST: usize = 2;

/// What a query may say in quotes that is no value: what a date is cut to.
const PARTS: [&str; 9] = [
    "year", "quarter", "month", "week", "day", "hour", "minute", "second", "isodow",
];

/// What is to be taken out of a text, by the words themselves: each with
/// what is said in its place.
#[derive(Debug, Default)]
pub struct Mask<'a> {
    /// By their first letter, the longest first.
    words: HashMap<char, Vec<(&'a str, &'a str)>>,
    values: bool,
}

impl<'a> Mask<'a> {
    /// Takes out `names` alone: a host, a login.
    #[must_use]
    pub fn names(names: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self::default().and(names)
    }

    /// Takes out `values` too, with whatever reads as one: text in single
    /// quotes, numbers, email addresses.
    #[must_use]
    pub fn and_values(self, values: impl IntoIterator<Item = &'a str>) -> Self {
        let values = values.into_iter().map(|value| (value, VALUE));
        Self {
            values: true,
            ..self.and(values)
        }
    }

    fn and(self, words: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut all = self.words;
        for (word, instead) in words {
            let word = word.trim();
            if let Some(first) = word.chars().next()
                && word.chars().count() >= SHORTEST
                && word.parse::<f64>().is_err()
            {
                let from = all.entry(lower(first)).or_default();
                from.push((word, instead));
            }
        }
        for from in all.values_mut() {
            from.sort_unstable_by(|(a, _), (b, _)| b.len().cmp(&a.len()).then(a.cmp(b)));
            from.dedup_by(|(a, _), (b, _)| a == b);
        }
        Self { words: all, ..self }
    }

    /// `text` without them.
    #[must_use]
    pub fn over(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        let mut before: Option<char> = None;
        while let Some(next) = rest.chars().next() {
            let begins = before.is_none_or(|before| !part_of_word(before));
            let found = begins.then(|| self.found(rest, before)).flatten();
            let (instead, len) = found.unwrap_or(("", 0));
            if len == 0 {
                out.push(next);
                before = Some(next);
                rest = rest.get(next.len_utf8()..).unwrap_or_default();
            } else {
                out.push_str(instead);
                let taken = rest.get(..len).unwrap_or_default();
                before = taken.chars().next_back();
                rest = rest.get(len..).unwrap_or_default();
            }
        }
        out
    }

    /// What begins `rest` and is to be taken out: what stands in its place,
    /// and how long it is.
    fn found(&self, rest: &str, before: Option<char>) -> Option<(&'a str, usize)> {
        let first = rest.chars().next()?;
        if self.values && first == '\'' {
            return quoted(rest)
                .filter(|len| {
                    let within = rest.get(1..len.saturating_sub(1)).unwrap_or_default();
                    !PARTS.iter().any(|part| within.eq_ignore_ascii_case(part))
                })
                .map(|len| ("'\u{2026}'", len));
        }
        if self.values
            && let Some(len) = address(rest)
        {
            return Some((VALUE, len));
        }
        let word = self.words.get(&lower(first)).and_then(|from| {
            from.iter().find(|(word, _)| {
                let same = rest.get(..word.len());
                let after = rest
                    .get(word.len()..)
                    .and_then(|after| after.chars().next());
                same.is_some_and(|same| same.to_lowercase() == word.to_lowercase())
                    && after.is_none_or(|after| !part_of_word(after))
            })
        });
        if let Some((word, instead)) = word {
            return Some((instead, word.len()));
        }
        // `$1` stands for a value already.
        (self.values && first.is_ascii_digit() && before != Some('$')).then(|| ("#", number(rest)))
    }
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn part_of_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// How long the text in single quotes at the start of `rest` is: `''` in
/// it is a quote of its own. `None` for an apostrophe, which closes none.
fn quoted(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c != '\'' {
            continue;
        }
        if chars.next_if(|(_, next)| *next == '\'').is_some() {
            continue;
        }
        if chars.peek().is_none_or(|(_, next)| !part_of_word(*next)) {
            return Some(at + 1);
        }
    }
    None
}

/// How long the number at the start of `rest` is, with a date's dashes, a
/// time's colons and a figure's commas and points.
fn number(rest: &str) -> usize {
    let joins = |c: char| matches!(c, '.' | ',' | '-' | ':' | '/');
    let run = rest
        .find(|c: char| !c.is_ascii_digit() && !joins(c))
        .unwrap_or(rest.len());
    let run = rest.get(..run).unwrap_or_default();
    run.trim_end_matches(joins).len()
}

/// How long the email address at the start of `rest` is.
fn address(rest: &str) -> Option<usize> {
    let ends = |c: char| c.is_whitespace() || "()<>[]{}'\"`,;|".contains(c);
    let len = rest.find(ends).unwrap_or(rest.len());
    let (who, at) = rest.get(..len)?.split_once('@')?;
    (!who.is_empty() && at.contains('.')).then_some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_reads_as_a_value_is_taken_out_and_the_rest_stays() {
        let mask = Mask::default().and_values([]);
        for (text, left) in [
            (
                "SELECT col_2 FROM t1 WHERE name = 'O''Brien' AND at >= '2026-12-01' LIMIT 50",
                "SELECT col_2 FROM t1 WHERE name = '\u{2026}' AND at >= '\u{2026}' LIMIT #",
            ),
            (
                "date_trunc('month', at) = 'May'",
                "date_trunc('month', at) = '\u{2026}'",
            ),
            (
                "It doesn't hold what isn't there",
                "It doesn't hold what isn't there",
            ),
            (
                "WHERE a = :v1 AND b = $2 AND c = -4,812.50.",
                "WHERE a = :v1 AND b = $2 AND c = -#.",
            ),
            (
                "Key (email)=(ada.l@example.com) already exists.",
                "Key (email)=(\u{2039}value\u{203a}) already exists.",
            ),
            ("2026-12-01 14:05:09, née 7", "# #, née #"),
        ] {
            assert_eq!(mask.over(text), left);
        }
    }

    #[test]
    fn a_value_known_is_found_however_it_is_written_and_never_inside_a_word() {
        let mask = Mask::default().and_values(["Ada", "Ada Lovelace", "é t é", "x", " ", "42"]);
        assert_eq!(
            mask.over("ada lovelace, ADA and Adam, x, É T É"),
            "\u{2039}value\u{203a}, \u{2039}value\u{203a} and Adam, x, \u{2039}value\u{203a}"
        );
    }

    #[test]
    fn a_host_and_a_login_go_while_values_stay() {
        let names = [("db.example.com", "<host>"), ("ada", "<login>")];
        let mask = Mask::names(names);
        assert_eq!(
            mask.over("no route to db.example.com for \"ada\", id 'x' 42"),
            "no route to <host> for \"<login>\", id 'x' 42"
        );
        assert_eq!(Mask::names([("", "<host>")]).over("as it is"), "as it is");
    }
}
