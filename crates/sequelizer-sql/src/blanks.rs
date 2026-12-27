//! What changes in a question's SQL: each `:name`, the column it is held
//! against, and its value written in its place before the SQL runs.
//!
//! A blank left empty lets everything through: the comparison it is in
//! becomes true. Several values turn `=` into `IN`. Where neither can be
//! done safely it is refused with the blank's name, never guessed.

use std::ops::Range;

use sequelizer_context::{Catalog, Column, Table};

use crate::Dialect;
use crate::dialect::{Rules, rules};
use crate::learn::{column_at, owner};
use crate::lex::{TokenKind, tokens};
use crate::scope::{Sig, Statement};

/// A blank as the SQL uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<'c> {
    /// Without its colon.
    pub name: Box<str>,
    /// The column it is first held against, where that can be told.
    pub column: Option<(&'c Table, &'c Column)>,
    /// It counts rows (`LIMIT :n`): a number.
    pub counts: bool,
    /// It is compared with `=` or `IN`, so one of a list suits it; a
    /// bound (`>=`) doesn't.
    pub picks: bool,
    /// The SQL says itself what an empty one does: `:name IS NULL`.
    pub empties: bool,
}

/// A value for a blank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Given<'a> {
    /// Left empty.
    Nothing,
    Text(&'a str),
    Number(&'a str),
    /// `2026-10-05`, or a moment in it.
    Day(&'a str),
    /// A stretch of days: from the first on, up to but not on the second.
    Within(Option<&'a str>, &'a str),
    /// One or more of a list.
    Each(&'a [Box<str>]),
    /// Everything but these, a row with none among them.
    AllBut(&'a [Box<str>]),
    /// Any whose text holds this, ignoring case.
    Holds(&'a str),
    /// From one number to another, an end left open where there is none.
    Between(Option<Edge<'a>>, Option<Edge<'a>>),
}

/// An end of a range: the number, and whether it is in it.
pub type Edge<'a> = (&'a str, bool);

/// Why a blank couldn't be filled in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfilled {
    /// The SQL has a blank nobody gave a value for.
    Unknown(Box<str>),
    /// It can't be empty where it stands.
    Needed(Box<str>),
    /// It takes one value where it stands.
    OnlyOne(Box<str>),
    /// Leaving values out means nothing where it stands.
    NotLeftOut(Box<str>),
    /// It takes a number, and this isn't one.
    NotANumber(Box<str>),
}

impl std::fmt::Display for Unfilled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown(name) => write!(f, ":{name} has no value"),
            Self::Needed(name) => write!(f, ":{name} needs a value"),
            Self::OnlyOne(name) => write!(f, ":{name} takes one value where it stands"),
            Self::NotLeftOut(name) => write!(f, "nothing can be left out by :{name} here"),
            Self::NotANumber(name) => write!(f, ":{name} takes a number"),
        }
    }
}

impl std::error::Error for Unfilled {}

/// `text`'s tokens but its spaces and comments, each `:name` as one.
pub(crate) fn with_blanks(dialect: Dialect, text: &str) -> Vec<Sig<'_>> {
    let rules = rules(dialect);
    let all = tokens(dialect, text)
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    // Inside `[…]` a colon parts a slice.
    let mut brackets = 0_usize;
    all.fold(Vec::new(), |mut sigs: Vec<Sig<'_>>, token| {
        let sig = Sig::new(rules, text, &token);
        if sig.is("[") {
            brackets += 1;
        } else if sig.is("]") {
            brackets = brackets.saturating_sub(1);
        }
        let named = matches!(token.kind, TokenKind::Identifier | TokenKind::Keyword);
        let colon = sigs
            .last()
            .filter(|last| last.is(":") && last.range.end == token.range.start)
            .map(|last| last.range.start);
        match colon.filter(|_| named && brackets == 0) {
            Some(start) => {
                sigs.pop();
                sigs.push(sig.into_blank(text, start));
            }
            None => sigs.push(sig),
        }
        sigs
    })
}

/// The blank at `sig`, by name.
fn blank<'a>(sig: &Sig<'a>) -> Option<&'a str> {
    (sig.kind == TokenKind::Parameter)
        .then(|| sig.text.strip_prefix(':'))
        .flatten()
        .filter(|name| !name.is_empty())
}

/// The comparison a blank stands in.
struct Compared {
    /// Its first token, the operator, and the one past the last.
    from: usize,
    operator: Range<usize>,
    until: usize,
    /// `=` or `IN`, or their opposite.
    picks: bool,
    not: bool,
}

/// The comparison `column operator :blank` (or `column IN (:blank)`) that
/// the blank at `at` ends.
fn compared(sigs: &[Sig<'_>], at: usize) -> Option<Compared> {
    let sig = |i: usize| sigs.get(i);
    let is_kw = |i: Option<usize>, word| i.and_then(sig).is_some_and(|s| s.is_kw(word));
    let before = at.checked_sub(1)?;
    let within = sig(before).is_some_and(|s| s.is("("))
        && sig(at + 1).is_some_and(|s| s.is(")"))
        && is_kw(before.checked_sub(1), "in");
    let (operator, until, picks, not) = if within {
        let word = before - 1;
        let not = is_kw(word.checked_sub(1), "not");
        (word - usize::from(not)..before, at + 2, true, not)
    } else {
        let operator = sig(before)?;
        let text = operator.text;
        let known = ["=", "<>", "!=", "<", ">", "<=", ">="].contains(&text)
            || operator.is_kw("like")
            || operator.is_kw("ilike");
        known.then_some(())?;
        let not = matches!(text, "<>" | "!=");
        // `NOT LIKE` is one operator.
        let start = if is_kw(before.checked_sub(1), "not") {
            before - 1
        } else {
            before
        };
        (start..at, at + 1, text == "=" || not, not)
    };
    let from = column_ending(sigs, operator.start)?;
    Some(Compared {
        from,
        operator,
        until,
        picks,
        not,
    })
}

/// Where the column that ends just before `end` starts: a name, with its
/// table and schema.
fn column_ending(sigs: &[Sig<'_>], end: usize) -> Option<usize> {
    let mut from = end.checked_sub(1)?;
    sigs.get(from).filter(|s| s.is_name())?;
    while from >= 2
        && sigs.get(from - 1).is_some_and(|s| s.is("."))
        && sigs.get(from - 2).is_some_and(Sig::is_name)
    {
        from -= 2;
    }
    Some(from)
}

/// Whether the comparison is all of what it compares: in `a - b = :x` the
/// column is only the end of a longer expression, and written over by
/// itself the rest would bind to something else.
fn is_whole(sigs: &[Sig<'_>], c: &Compared) -> bool {
    let ends = |sig: Option<&Sig<'_>>, marks: [&str; 3]| {
        sig.is_none_or(|s| s.kind == TokenKind::Keyword || marks.iter().any(|m| s.is(m)))
    };
    ends(
        c.from.checked_sub(1).and_then(|i| sigs.get(i)),
        ["(", ",", ";"],
    ) && ends(sigs.get(c.until), [")", ",", ";"])
}

/// Whether tokens `from..until` are a whole condition that may become
/// true: nothing binds to them more tightly than AND and OR do, and no
/// NOT around them turns "everything" into "nothing".
fn stands_alone(sigs: &[Sig<'_>], from: usize, until: usize) -> bool {
    let opens = from.checked_sub(1).and_then(|i| sigs.get(i));
    let opens = opens.is_some_and(|s| {
        s.is("(")
            || ["where", "and", "or", "on", "having", "when"]
                .iter()
                .any(|w| s.is_kw(w))
    });
    let closes = sigs.get(until).is_none_or(|s| {
        s.is(")")
            || s.is(";")
            || [
                "and",
                "or",
                "group",
                "order",
                "having",
                "limit",
                "offset",
                "fetch",
                "union",
                "intersect",
                "except",
                "then",
                "window",
                "join",
                "left",
                "right",
                "inner",
                "full",
                "cross",
                "where",
                "for",
                "returning",
            ]
            .iter()
            .any(|w| s.is_kw(w))
    });
    opens && closes && !turned_round(sigs, from)
}

/// Whether a bracket around token `at` has a NOT before it.
fn turned_round(sigs: &[Sig<'_>], at: usize) -> bool {
    let mut closed = 0_usize;
    for i in (0..at).rev() {
        let Some(sig) = sigs.get(i) else { break };
        if sig.is(")") {
            closed += 1;
        } else if sig.is("(") {
            let not = |i: usize| sigs.get(i).is_some_and(|s| s.is_kw("not"));
            match closed.checked_sub(1) {
                Some(left) => closed = left,
                None if i.checked_sub(1).is_some_and(not) => return true,
                // `NOT EXISTS (`, `NOT IN (`: the same, a word further.
                None if i.checked_sub(2).is_some_and(not) => return true,
                None => {}
            }
        }
    }
    false
}

/// Each blank in `sql`, once, in the order they come.
#[must_use]
pub fn blanks<'c>(
    dialect: Dialect,
    sql: &str,
    catalog: &'c Catalog,
    search_path: &[&str],
) -> Vec<Found<'c>> {
    let rules = rules(dialect);
    let statement = Statement::new(rules, with_blanks(dialect, sql), catalog, search_path);
    let sigs = &statement.sigs;
    let named = sigs
        .iter()
        .enumerate()
        .filter_map(|(at, sig)| Some((at, blank(sig)?)));
    named.fold(Vec::new(), |mut found: Vec<Found<'c>>, (at, name)| {
        let compared = compared(sigs, at);
        let column = compared
            .as_ref()
            .map(|c| c.from)
            // `:since <= refunded_at`, or `BETWEEN :from AND :until`.
            .or_else(|| beside(sigs, at))
            .and_then(|from| column_named(&statement, from))
            // The catalog's own, which outlives the statement read here.
            .and_then(|(table, column)| {
                let table = catalog.get(&table.name)?;
                let mut columns = table.columns.iter();
                Some((table, columns.find(|c| c.name == column.name)?))
            });
        let before = at.checked_sub(1).and_then(|i| sigs.get(i));
        let counts = before.is_some_and(|s| s.is_kw("limit") || s.is_kw("offset"));
        let empties = sigs.get(at + 1).is_some_and(|s| s.is_kw("is"))
            && sigs.get(at + 2).is_some_and(|s| s.is_kw("null"));
        let picks = compared.is_some_and(|c| c.picks);
        match found.iter_mut().find(|f| &*f.name == name) {
            Some(known) => {
                known.column = known.column.or(column);
                known.counts |= counts;
                known.empties |= empties;
                known.picks |= picks;
            }
            None => found.push(Found {
                name: name.into(),
                column,
                counts,
                picks,
                empties,
            }),
        }
        found
    })
}

/// The column a blank is held against when it isn't the comparison's end.
fn beside(sigs: &[Sig<'_>], at: usize) -> Option<usize> {
    let sig = |i: usize| sigs.get(i);
    if sig(at + 1).is_some_and(|s| ["=", "<", ">", "<=", ">=", "<>"].contains(&s.text)) {
        return sig(at + 2).filter(|s| s.is_name()).map(|_| at + 2);
    }
    let word = at.checked_sub(1)?;
    if sig(word)?.is_kw("between") {
        return column_ending(sigs, word);
    }
    // `… BETWEEN :from AND :until`, from its end.
    let between = at.checked_sub(3)?;
    (sig(word)?.is_kw("and") && sig(between)?.is_kw("between"))
        .then(|| column_ending(sigs, between))
        .flatten()
}

/// The catalog's column named at token `from`.
fn column_named<'c>(statement: &Statement<'c>, from: usize) -> Option<(&'c Table, &'c Column)> {
    let (qualifier, name, _) = column_at(&statement.sigs, from)?;
    let table = owner(statement, from, qualifier, name)?;
    let rules = statement.rules();
    let column = table.columns.iter().find(|c| rules.same(&c.name, name))?;
    Some((table, column))
}

/// A place a blank was filled in, as it was and as it was written, so the
/// blank can go back there once the SQL around it has changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filled {
    pub name: Box<str>,
    /// `refunded_at >= :since`.
    was: Box<str>,
    /// The tokens written there, between those just before and after.
    wrote: Box<[Box<str>]>,
    lead: bool,
    tail: bool,
}

/// `sql` with each blank's value written in its place; `given` answers
/// for each by its name.
pub fn fill<'g>(
    dialect: Dialect,
    sql: &str,
    given: impl Fn(&str) -> Option<Given<'g>>,
) -> Result<String, Unfilled> {
    Ok(replaced(sql, &written(dialect, sql, given)?))
}

/// [`fill`], and where each blank was.
pub fn fill_noting<'g>(
    dialect: Dialect,
    sql: &str,
    given: impl Fn(&str) -> Option<Given<'g>>,
) -> Result<(String, Box<[Filled]>), Unfilled> {
    let written = written(dialect, sql, given)?;
    let sigs = with_blanks(dialect, sql);
    let texts = |text: &str| -> Vec<Box<str>> {
        let sigs = with_blanks(dialect, text);
        sigs.iter().map(|sig| sig.text.into()).collect()
    };
    let filled = written.iter().filter_map(|(range, new)| {
        let within = |sig: &&Sig<'_>| range.start <= sig.range.start && sig.range.end <= range.end;
        let name = sigs.iter().filter(within).find_map(blank)?;
        // The rest of its comparison, so a value found twice is told apart.
        let at = sigs
            .iter()
            .position(|sig| within(&sig) && blank(sig).is_some())?;
        let place = compared(&sigs, at);
        let start = place
            .as_ref()
            .and_then(|c| sigs.get(c.from))
            .map_or(range.start, |sig| sig.range.start.min(range.start));
        let end = place
            .and_then(|c| sigs.get(c.until.checked_sub(1)?))
            .map_or(range.end, |sig| sig.range.end.max(range.end));
        // A neighbour that is a blank too is written over itself.
        let known = |sig: &&Sig<'_>| blank(sig).is_none();
        let before = sigs
            .iter()
            .rfind(|sig| sig.range.end <= start)
            .filter(known);
        let after = sigs.iter().find(|sig| sig.range.start >= end).filter(known);
        let around = |from: usize, until: usize| sql.get(from..until).unwrap_or_default();
        let inner = format!(
            "{}{new}{}",
            around(start, range.start),
            around(range.end, end)
        );
        let lead = before.map(|sig| Box::from(sig.text));
        let tail = after.map(|sig| Box::from(sig.text));
        Some(Filled {
            name: name.into(),
            was: around(start, end).into(),
            lead: lead.is_some(),
            tail: tail.is_some(),
            wrote: lead.into_iter().chain(texts(&inner)).chain(tail).collect(),
        })
    });
    let filled = filled.collect();
    Ok((replaced(sql, &written), filled))
}

/// `sql`, changed since its blanks were filled in, with each blank where
/// it was; and the names of those whose place is no longer there, or could
/// be more than one.
#[must_use]
pub fn with_blanks_back<'f>(
    dialect: Dialect,
    sql: &str,
    filled: &'f [Filled],
) -> (String, Vec<&'f str>) {
    let sigs = with_blanks(dialect, sql);
    let same = |sig: &Sig<'_>, text: &str| {
        sig.text == text || (sig.kind != TokenKind::String && sig.text.eq_ignore_ascii_case(text))
    };
    let mut lost = Vec::new();
    let mut back: Vec<(Range<usize>, String)> = Vec::new();
    for (index, one) in filled.iter().enumerate() {
        let places: Vec<&[Sig<'_>]> = sigs
            .windows(one.wrote.len().max(1))
            .filter(|sigs| {
                sigs.iter()
                    .zip(&one.wrote)
                    .all(|(sig, text)| same(sig, text))
            })
            .collect();
        // Several left empty read alike: they are in the order they were.
        let alike = |other: &&Filled| other.wrote == one.wrote;
        let all = filled.iter().filter(alike).count();
        let nth = filled.iter().take(index).filter(alike).count();
        let place = places.get(nth).filter(|_| places.len() == all);
        let inner = place.and_then(|sigs| {
            let from = sigs.get(usize::from(one.lead))?.range.start;
            let end = sigs.len().checked_sub(1 + usize::from(one.tail))?;
            Some(from..sigs.get(end)?.range.end)
        });
        match inner {
            Some(range) => back.push((range, one.was.to_string())),
            None if lost.contains(&&*one.name) => {}
            None => lost.push(&*one.name),
        }
    }
    back.sort_by_key(|(range, _)| range.start);
    (replaced(sql, &back), lost)
}

/// What is written where, for each blank in `sql`, in order.
fn written<'g>(
    dialect: Dialect,
    sql: &str,
    given: impl Fn(&str) -> Option<Given<'g>>,
) -> Result<Vec<(Range<usize>, String)>, Unfilled> {
    let rules = rules(dialect);
    let sigs = with_blanks(dialect, sql);
    let mut written: Vec<(Range<usize>, String)> = Vec::new();
    for (at, sig) in sigs.iter().enumerate() {
        let Some(name) = blank(sig) else { continue };
        let value = given(name).ok_or_else(|| Unfilled::Unknown(name.into()))?;
        let asks_null = sigs.get(at + 1).is_some_and(|s| s.is_kw("is"));
        let place = compared(&sigs, at);
        let span = |from: usize, until: usize| {
            let start = sigs.get(from).map_or(0, |s| s.range.start);
            let end = until.checked_sub(1).and_then(|i| sigs.get(i));
            start..end.map_or(start, |s| s.range.end)
        };
        let one = |value: Given<'_>| literal(rules, name, value);
        let change = match (value, place) {
            (Given::Nothing, _) if asks_null => (sig.range.clone(), "NULL".to_owned()),
            (Given::Nothing, Some(c)) if stands_alone(&sigs, c.from, c.until) => {
                (span(c.from, c.until), "TRUE".to_owned())
            }
            (Given::Nothing | Given::Each([]) | Given::AllBut([]), _) => {
                return Err(Unfilled::Needed(name.into()));
            }
            (Given::Each([value]), _) => (sig.range.clone(), one(Given::Text(value))?),
            // Whether it is empty is all that is asked: any one will do.
            (Given::Each([first, ..]) | Given::AllBut([first, ..]), _) if asks_null => {
                (sig.range.clone(), one(Given::Text(first))?)
            }
            (Given::Each(values), Some(c)) if c.picks => {
                let listed: Vec<String> = values.iter().map(|v| (rules.writes.text)(v)).collect();
                let word = if c.not { "NOT IN" } else { "IN" };
                (
                    span(c.operator.start, c.until),
                    format!("{word} ({})", listed.join(", ")),
                )
            }
            (Given::AllBut(values), Some(c)) if c.picks && is_whole(&sigs, &c) => {
                let listed: Vec<String> = values.iter().map(|v| (rules.writes.text)(v)).collect();
                let listed = listed.join(", ");
                let column = span(c.from, c.operator.start);
                let column = sql.get(column).unwrap_or_default().trim_end();
                let all_but = if c.not {
                    format!("{column} IN ({listed})")
                } else {
                    // An empty one isn't it either: `NOT IN` alone would
                    // lose those rows without a word.
                    format!("({column} IS NULL OR {column} NOT IN ({listed}))")
                };
                (span(c.from, c.until), all_but)
            }
            (Given::AllBut(_), _) => return Err(Unfilled::NotLeftOut(name.into())),
            // Whether it is empty is all that is asked here too.
            (Given::Holds(text), _) if asks_null => (sig.range.clone(), one(Given::Text(text))?),
            (Given::Between(Some((edge, _)), _) | Given::Between(_, Some((edge, _))), _)
                if asks_null =>
            {
                (sig.range.clone(), one(Given::Number(edge))?)
            }
            (Given::Holds(_) | Given::Between(..), Some(c)) if c.picks && is_whole(&sigs, &c) => {
                let column = span(c.from, c.operator.start);
                let column = sql.get(column).unwrap_or_default().trim_end();
                let held = held_so(rules, name, column, value)?;
                let not = if c.not { "NOT " } else { "" };
                (span(c.from, c.until), format!("{not}({held})"))
            }
            (Given::Within(from, until), Some(c)) if is_whole(&sigs, &c) => {
                let column = span(c.from, c.operator.start);
                let column = sql.get(column).unwrap_or_default();
                let operator = sigs.get(c.operator.start).map_or("", |s| s.text);
                let day = |day: &str| one(Given::Day(day));
                let under = format!("{column} < {}", day(until)?);
                let within = match (operator, from) {
                    // `<= :until`: how far it goes is all it is asked.
                    ("<" | "<=", _) | (">=" | "=", None) => under,
                    (">=" | "=", Some(from)) => {
                        format!("({column} >= {} AND {under})", day(from)?)
                    }
                    _ => return Err(Unfilled::OnlyOne(name.into())),
                };
                (span(c.from, c.until), within)
            }
            (Given::Each(_) | Given::Within(..) | Given::Holds(_) | Given::Between(..), _) => {
                return Err(Unfilled::OnlyOne(name.into()));
            }
            (value, _) => (sig.range.clone(), one(value)?),
        };
        written.push(change);
    }
    Ok(written)
}

/// `column` held to part of a text, or to a range.
fn held_so(rules: &Rules, name: &str, column: &str, value: Given<'_>) -> Result<String, Unfilled> {
    match value {
        Given::Holds(text) => Ok((rules.writes.contains)(column, &(rules.writes.text)(text))),
        Given::Between(low, high) => {
            let edge = |edge: Option<Edge<'_>>, sign: &str| {
                edge.map(|(number, with)| {
                    let same = if with { "=" } else { "" };
                    let number = literal(rules, name, Given::Number(number))?;
                    Ok(format!("{column} {sign}{same} {number}"))
                })
                .transpose()
            };
            let edges = [edge(low, ">")?, edge(high, "<")?];
            let edges: Vec<String> = edges.into_iter().flatten().collect();
            if edges.is_empty() {
                return Err(Unfilled::Needed(name.into()));
            }
            Ok(edges.join(" AND "))
        }
        _ => Err(Unfilled::OnlyOne(name.into())),
    }
}

/// `text` with each range written over, in order.
fn replaced(text: &str, written: &[(Range<usize>, String)]) -> String {
    let (out, end) = written
        .iter()
        .fold((String::new(), 0), |(mut out, at), (range, new)| {
            out.push_str(text.get(at..range.start).unwrap_or_default());
            out.push_str(new);
            (out, range.end)
        });
    out + text.get(end..).unwrap_or_default()
}

/// A value as SQL: numbers bare, days as days, the rest quoted.
fn literal(rules: &Rules, name: &str, value: Given<'_>) -> Result<String, Unfilled> {
    Ok(match value {
        Given::Number(text) => {
            let bare = text.trim();
            let plain = bare.parse::<f64>().is_ok_and(f64::is_finite)
                && bare
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b));
            if !plain {
                return Err(Unfilled::NotANumber(name.into()));
            }
            // Never `a -:n` read as a comment: `a --5`.
            if bare.starts_with(['-', '+']) {
                format!("({bare})")
            } else {
                bare.to_owned()
            }
        }
        Given::Day(text) if text.trim().len() == "2026-10-05".len() => {
            (rules.writes.day)(&(rules.writes.text)(text.trim()))
        }
        Given::Day(text) | Given::Text(text) => (rules.writes.text)(text),
        Given::Nothing
        | Given::Each(_)
        | Given::AllBut(_)
        | Given::Within(..)
        | Given::Holds(_)
        | Given::Between(..) => "NULL".to_owned(),
    })
}

/// The values written out in `sql` that could be asked for instead: each
/// literal a column is compared with, and the name it would have.
#[must_use]
pub fn could_change(
    dialect: Dialect,
    sql: &str,
    catalog: &Catalog,
    search_path: &[&str],
) -> Vec<(Range<usize>, String)> {
    let statement = Statement::new(
        rules(dialect),
        with_blanks(dialect, sql),
        catalog,
        search_path,
    );
    let sigs = &statement.sigs;
    let taken: Vec<&str> = sigs.iter().filter_map(blank).collect();
    let values = sigs
        .iter()
        .enumerate()
        .filter(|(_, s)| matches!(s.kind, TokenKind::String | TokenKind::Number));
    values.fold(Vec::new(), |mut found, (at, sig)| {
        // A typed literal (`DATE '2026-12-01'`) goes whole.
        let typed = at.checked_sub(1).and_then(|i| sigs.get(i)).filter(|s| {
            sig.kind == TokenKind::String
                && ["date", "timestamp", "timestamptz"]
                    .iter()
                    .any(|w| s.text.eq_ignore_ascii_case(w))
        });
        let first = if typed.is_some() { at - 1 } else { at };
        let Some(place) = compared(sigs, first).filter(|c| c.until == first + 1) else {
            return found;
        };
        let Some((_, column)) = column_named(&statement, place.from) else {
            return found;
        };
        let operator = sigs.get(place.operator.start).map_or("", |s| s.text);
        let time = matches!(
            sequelizer_engine::filter::Family::of(&column.type_name),
            sequelizer_engine::filter::Family::Time
        );
        let base = match operator {
            ">" | ">=" if time => "since",
            "<" | "<=" if time => "until",
            ">" | ">=" => "at_least",
            "<" | "<=" => "at_most",
            _ => &*column.name,
        };
        let used = |name: &str| {
            taken.contains(&name) || found.iter().any(|(_, n): &(_, String)| n == name)
        };
        let name = numbered(base, used);
        // A name SQL can read back: letters, digits and underscores.
        let plain = |c: char| c.is_alphanumeric() || c == '_';
        if name.chars().all(plain) && name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            let start = typed.map_or(sig.range.start, |t| t.range.start);
            found.push((start..sig.range.end, name));
        }
        found
    })
}

/// The column `sql` holds the text literal `value` against, where it does.
#[must_use]
pub fn held_against<'c>(
    dialect: Dialect,
    sql: &str,
    value: &str,
    catalog: &'c Catalog,
    search_path: &[&str],
) -> Option<(&'c Table, &'c Column)> {
    let written = (rules(dialect).writes.text)(value);
    let change = could_change(dialect, sql, catalog, search_path)
        .into_iter()
        .find(|(range, _)| {
            sql.get(range.clone())
                .is_some_and(|s| s.ends_with(&written))
        })?;
    let asked = with_names(sql, std::slice::from_ref(&change));
    blanks(dialect, &asked, catalog, search_path)
        .into_iter()
        .find(|found| *found.name == *change.1)?
        .column
}

/// `name`, or the first of `name_2`, `name_3`… that isn't `taken`.
#[must_use]
pub fn numbered(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    let mut n = 2_u32;
    while taken(&free) {
        free = format!("{name}_{n}");
        n += 1;
    }
    free
}

/// `sql` with each of these ranges asked for by name instead.
#[must_use]
pub fn with_names(sql: &str, changes: &[(Range<usize>, String)]) -> String {
    let named: Vec<(Range<usize>, String)> = changes
        .iter()
        .map(|(range, name)| (range.clone(), format!(":{name}")))
        .collect();
    replaced(sql, &named)
}

/// Whether tokens past `sigs[at]` at its own level hold one of `words`,
/// and where.
pub(crate) fn next_clause(sigs: &[Sig<'_>], from: usize, words: &[&str]) -> Option<usize> {
    let mut depth = 0_usize;
    for (at, sig) in sigs.iter().enumerate().skip(from) {
        if sig.is("(") {
            depth += 1;
        } else if sig.is(")") {
            depth = depth.checked_sub(1)?;
        } else if depth == 0 && words.iter().any(|w| sig.is_kw(w)) {
            return Some(at);
        }
    }
    None
}

/// A table the query's own FROM reads, and what the query calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reads<'c> {
    pub handle: Box<str>,
    pub table: &'c Table,
}

/// The tables `sql` itself reads (not its subqueries), which a condition
/// can be added on: none for one that joins results together (`UNION`).
#[must_use]
pub fn reads<'c>(
    dialect: Dialect,
    sql: &str,
    catalog: &'c Catalog,
    search_path: &[&str],
) -> Vec<Reads<'c>> {
    let statement = Statement::new(
        rules(dialect),
        with_blanks(dialect, sql),
        catalog,
        search_path,
    );
    let whole = 0..statement.sigs.len();
    if next_clause(&statement.sigs, 0, &["union", "intersect", "except"]).is_some() {
        return Vec::new();
    }
    let ctes = statement.ctes(&whole, &[]);
    statement
        .refs(&whole, &ctes)
        .iter()
        // A name a WITH defines hides the table called the same.
        .filter(|r| {
            r.schema.is_some() || !ctes.iter().any(|c| r.table.as_deref() == Some(&*c.name))
        })
        .filter_map(|r| {
            Some(Reads {
                handle: r.handle()?.into(),
                table: catalog.get(
                    &statement
                        .table(r.schema.as_deref(), r.table.as_deref()?)?
                        .name,
                )?,
            })
        })
        .collect()
}

/// `sql` keeping only rows that also meet `condition`: added to its WHERE,
/// or as one. `None` for SQL it can't be added to safely.
#[must_use]
pub fn narrowed(dialect: Dialect, sql: &str, condition: &str) -> Option<String> {
    const AFTER: [&str; 8] = [
        "group", "having", "window", "order", "limit", "offset", "fetch", "for",
    ];
    let sigs = with_blanks(dialect, sql);
    if next_clause(&sigs, 0, &["union", "intersect", "except"]).is_some() {
        return None;
    }
    let select = next_clause(&sigs, 0, &["select"])?;
    let from = next_clause(&sigs, select, &["from"])?;
    let ends = next_clause(&sigs, from, &AFTER)
        .or_else(|| {
            sigs.iter()
                .enumerate()
                .skip(from)
                .find(|(_, s)| s.is(";"))
                .map(|(at, _)| at)
        })
        .unwrap_or(sigs.len());
    let end_of = |at: usize| Some(sigs.get(at.checked_sub(1)?)?.range.end);
    let last = end_of(ends)?;
    let clause = next_clause(&sigs, from, &["where"]).filter(|at| *at < ends);
    Some(match clause {
        Some(at) => {
            let start = sigs.get(at + 1)?.range.start;
            let held = sql.get(start..last)?;
            // An OR would let rows past the new condition.
            let held = if next_clause(sigs.get(..ends)?, at, &["or"]).is_some() {
                format!("({held})")
            } else {
                held.to_owned()
            };
            replaced(sql, &[(start..last, format!("{held}\n  AND {condition}"))])
        }
        None => replaced(sql, &[(last..last, format!("\nWHERE {condition}"))]),
    })
}

#[cfg(test)]
#[path = "blanks_tests.rs"]
mod tests;
