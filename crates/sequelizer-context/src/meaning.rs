//! What the AI writes about a database is used at once, so what is kept
//! is decided here rather than by a person's review: what a person said
//! is never written over ([`described`]), a unit or a join the data
//! refutes is dropped ([`settle`]), and each column's line says how sure
//! it is ([`lines`]).

use crate::atlas::{Check, Ledger, Planned, Probe, Seen, Source, judge, merged, without};
use crate::facts::{
    ColumnFacts, DatabaseFacts, Facts, Field, Join, Line, Term, Unit, Whole, fields,
};
use crate::{Catalog, Name, Table, TableKind};

/// Why a schema is left out of a description unless it is ticked: its
/// name says it holds raw files, or copies.
#[must_use]
pub fn set_aside(schema: &str) -> Option<&'static str> {
    const RAW: [&str; 9] = [
        "raw", "import", "imports", "landing", "staging", "stg", "etl", "dump", "dumps",
    ];
    const COPIES: [&str; 8] = [
        "tmp", "temp", "backup", "backups", "archive", "archived", "old", "scratch",
    ];
    let lower = schema.to_lowercase();
    let says = |words: &[&str]| lower.split('_').any(|part| words.contains(&part));
    if says(&RAW) {
        Some("Looks like raw files, so it is left out")
    } else if says(&COPIES) {
        Some("Looks like copies, so it is left out")
    } else {
        None
    }
}

/// Whether the AI wrote `key` of `table`. A fact with no mark was kept
/// before marks were, by a person.
fn by_ai(ledger: &Ledger, table: &Name, key: &str) -> bool {
    ledger
        .mark(table, key)
        .is_some_and(|mark| mark.source == Source::Drafted)
}

/// `table`'s facts once the AI has written `draft`: what a person said
/// stays word for word, what the AI wrote before gives way, and what a
/// person dropped doesn't come back.
#[must_use]
pub fn described(table: &Table, before: &Facts, draft: &Facts, ledger: &Ledger) -> Facts {
    let name = &table.name;
    let yours = fields(before)
        .into_iter()
        // Only a person takes a personal mark away, whoever made it.
        .filter(|(field, _)| !matches!(field, Field::Personal(_)))
        .filter(|(field, _)| by_ai(ledger, name, &field.key()))
        .fold(before.clone(), |facts, (field, _)| without(&facts, &field));
    let fresh = fields(draft)
        .into_iter()
        .filter(|(field, _)| {
            ledger
                .mark(name, &format!("dropped:{}", field.key()))
                .is_some()
        })
        .fold(draft.clone(), |facts, (field, _)| without(&facts, &field));
    let mut after = merged(&yours, &fresh);
    // A view shows its tables' columns: a mark on it would keep nothing.
    if table.kind == TableKind::View {
        for column in &mut after.columns {
            column.personal &= before.column(&column.name).is_some_and(|c| c.personal);
        }
    }
    // A column written again is still the one with the other names.
    for said in before.columns.iter().filter(|c| !c.also.is_empty()) {
        if let Some(column) = after.columns.iter_mut().find(|c| c.name == said.name) {
            column.also.clone_from(&said.also);
        }
    }
    after
}

/// `table`'s facts once the AI has worked a person's words into `draft`:
/// the draft wins where it says something, and nothing it left out is
/// lost.
#[must_use]
pub fn reworded(before: &Facts, draft: &Facts) -> Facts {
    merged(draft, before)
}

/// The key a term's mark is kept under, with the database's own.
#[must_use]
pub fn term_key(term: &Term) -> String {
    format!("term:{}", term.name)
}

/// The database's facts once the AI has said `whole` of it. What a
/// person said stays, unless these are a person's words (`told`).
#[must_use]
pub fn whole_kept(
    before: &DatabaseFacts,
    whole: &Whole,
    ledger: &Ledger,
    told: bool,
) -> DatabaseFacts {
    let database = Ledger::database();
    let free = |key: &str| told || by_ai(ledger, &database, key);
    let mut after = before.clone();
    if !whole.about.is_empty() && (before.about.is_empty() || free("about")) {
        after.about.clone_from(&whole.about);
    }
    for term in &whole.terms {
        let same = |t: &Term| t.name.as_str().eq_ignore_ascii_case(term.name.as_str());
        match after.terms.iter_mut().find(|t| same(t)) {
            // The word stays as it was written: "Sales" and "sales" are one.
            Some(kept) if free(&term_key(kept)) => {
                let name = std::mem::replace(kept, term.clone()).name;
                kept.name = name;
            }
            Some(_) => {}
            None if ledger
                .mark(&database, &format!("dropped:{}", term_key(term)))
                .is_some() => {}
            None => after.terms.push(term.clone()),
        }
    }
    after
}

/// What one check of a table's facts says to do.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settled {
    /// Facts the data bears out, and what was seen, in a line.
    pub held: Vec<(Field, String)>,
    /// Facts the data refutes: not kept.
    pub refuted: Vec<Field>,
    /// What was seen that the facts don't explain.
    pub unexplained: Option<String>,
}

/// The most values named when they aren't explained, and how long each
/// may be.
const NAMED: usize = 5;
const NAMED_CHARS: usize = 24;

/// What `seen` says of the facts `planned` checks on `table`. With no
/// rows, nothing: they stay unchecked.
#[must_use]
pub fn settle(table: &Name, facts: &Facts, planned: &Planned, seen: &Seen) -> Settled {
    let judged = || judge(planned, facts, seen);
    let all_hold = || Settled {
        held: judged().into_iter().map(|(f, _, note)| (f, note)).collect(),
        ..Settled::default()
    };
    match (&planned.probe, seen) {
        (
            _,
            Seen::Range { rows: 0, .. }
            | Seen::Values { rows: 0, .. }
            | Seen::Matches { checked: 0, .. },
        ) => Settled::default(),
        (Probe::Range { column }, Seen::Range { .. }) => {
            if judged().iter().all(|(_, ok, _)| *ok) {
                all_hold()
            } else {
                Settled {
                    refuted: vec![Field::Unit(column.clone()), Field::Currency(column.clone())],
                    ..Settled::default()
                }
            }
        }
        // A few rows pointing nowhere is ordinary; most of them isn't a join.
        (Probe::Matches { .. }, Seen::Matches { checked, missing }) => {
            if missing.saturating_mul(10) <= *checked {
                all_hold()
            } else if missing.saturating_mul(2) > *checked {
                Settled {
                    refuted: planned.fields.clone(),
                    ..Settled::default()
                }
            } else {
                Settled::default()
            }
        }
        (Probe::Values { column }, Seen::Values { values, .. }) => {
            let was_seen = |field: &Field| matches!(field, Field::Code(_, code) if values.iter().any(|(v, _)| v == code));
            let listed = |value: &str| {
                planned
                    .fields
                    .iter()
                    .any(|f| matches!(f, Field::Code(_, code) if **code == *value))
            };
            let unlisted: Vec<&str> = values
                .iter()
                .map(|(value, _)| &**value)
                .filter(|v| !listed(v) && v.chars().count() <= NAMED_CHARS)
                .take(NAMED)
                .collect();
            Settled {
                held: judged()
                    .into_iter()
                    .filter(|(field, ..)| was_seen(field))
                    .map(|(field, _, note)| (field, note))
                    .collect(),
                refuted: Vec::new(),
                unexplained: (!unlisted.is_empty())
                    .then(|| format!("{table}.{column} also holds {}", unlisted.join(", "))),
            }
        }
        _ => Settled::default(),
    }
}

/// How sure a line is, as its mark says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// A person said it.
    You,
    /// The AI wrote it, and the data or a key bears it out.
    Checked,
    /// The AI wrote it; there is nothing to check it against.
    Written,
    /// The AI wasn't sure, or the unit it gave can't be checked.
    Guess,
    /// Nobody said: the database's own comment on it is shown.
    Comment,
    /// Nobody said: its foreign key says where it points.
    Key,
    Nothing,
}

impl Standing {
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::You => "You",
            Self::Checked => "AI, checked",
            Self::Written => "AI",
            Self::Guess => "AI's guess",
            Self::Comment => "A comment",
            Self::Key => "Its key",
            Self::Nothing => "",
        }
    }
}

/// The database's own comment on `column`, where what is known says
/// something else: both are shown.
#[must_use]
pub fn other_comment(table: &Table, facts: &Facts, column: &str) -> Option<String> {
    let comment = table
        .columns
        .iter()
        .find(|c| *c.name == *column)?
        .comment
        .as_deref()?;
    let means = facts.column(column)?.means.as_ref()?.as_str();
    let words = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let unmarked = without_mark(comment);
    let (said, known) = (words(&unmarked), words(means));
    // One written into the other says nothing else: "Paid back, in EUR".
    let within = |all: &[String], some: &[String]| {
        some.is_empty() || all.windows(some.len()).any(|part| part == some)
    };
    (!within(&said, &known) && !within(&known, &said)).then_some(unmarked)
}

/// `comment` but for the mark that keeps a column from the AI.
fn without_mark(comment: &str) -> String {
    // Lower case keeps every byte in its place.
    match comment.to_ascii_lowercase().find(PII) {
        Some(at) => {
            let (before, after) = (comment.get(..at), comment.get(at + PII.len()..));
            let (before, after) = (before.unwrap_or(comment), after.unwrap_or_default());
            format!("{} {}", before.trim(), after.trim())
                .trim()
                .to_owned()
        }
        None => comment.trim().to_owned(),
    }
}

/// What the chip of a personal column says.
pub const PERSONAL: &str = "personal";

/// One column as it is shown: what it holds and how sure that is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnLine {
    pub column: Box<str>,
    pub type_name: Box<str>,
    pub means: Option<Box<str>>,
    /// Its codes ("1: asked"), and its unit where it has one.
    pub chips: Vec<Box<str>>,
    pub standing: Standing,
}

/// Whether the words say they are a guess.
#[must_use]
pub fn hedged(words: &str) -> bool {
    words.split(|c: char| !c.is_alphabetic()).any(|word| {
        [
            "probably",
            "perhaps",
            "maybe",
            "likely",
            "possibly",
            "presumably",
        ]
        .iter()
        .any(|hedge| word.eq_ignore_ascii_case(hedge))
    })
}

/// The columns of `table` that `facts` says something about, in the
/// table's order.
#[must_use]
pub fn lines(table: &Table, facts: &Facts, ledger: &Ledger) -> Vec<ColumnLine> {
    let name = &table.name;
    table
        .columns
        .iter()
        .filter_map(|column| {
            let said = facts.column(&column.name).filter(|c| !c.is_empty())?;
            let own: Vec<Field> = fields(facts)
                .into_iter()
                .map(|(field, _)| field)
                .filter(|field| !matches!(field, Field::Also(_)))
                .filter(|field| {
                    field.column() == Some(&*column.name)
                        || matches!(field, Field::Join(c, ..) if *c == column.name)
                })
                .collect();
            let passed = |field: &Field| {
                ledger
                    .checks(name, &field.key())
                    .iter()
                    .max_by_key(|check: &&Check| check.at)
                    .is_some_and(|check| check.ok)
            };
            let keyed = table
                .references
                .iter()
                .any(|reference| reference.columns.contains(&column.name));
            let money = said.currency.is_some() || said.unit.is_some_and(Unit::is_money);
            let standing = if own.iter().any(|field| !by_ai(ledger, name, &field.key())) {
                Standing::You
            } else if said.means.as_ref().is_some_and(|m| hedged(m.as_str())) {
                Standing::Guess
            } else if own.iter().any(passed) || keyed {
                Standing::Checked
            } else if money {
                Standing::Guess
            } else {
                Standing::Written
            };
            let unit = said.unit.map(|unit| {
                said.currency.map_or_else(
                    || Box::from(unit.key()),
                    |currency| format!("{}, {currency}", unit.key()).into(),
                )
            });
            let codes = said
                .codes
                .iter()
                .map(|code| format!("{}: {}", code.value, code.means).into());
            Some(ColumnLine {
                column: column.name.clone(),
                type_name: column.type_name.clone(),
                means: said.means.as_ref().map(|m| m.as_str().into()),
                chips: unit
                    .into_iter()
                    .chain(codes)
                    .chain(said.personal.then(|| Box::from(PERSONAL)))
                    .collect(),
                standing,
            })
        })
        .collect()
}

/// How sure what is said of a table's columns is, in a word: as sure as
/// its least sure line of the AI's; the person's where all is theirs.
#[must_use]
pub fn overall(lines: &[ColumnLine]) -> Standing {
    use Standing::{Checked, Comment, Guess, Nothing, Written, You};
    [Guess, Checked, Written, You, Comment]
        .into_iter()
        .find(|standing| lines.iter().any(|line| line.standing == *standing))
        .unwrap_or(Nothing)
}

/// Every column of `table`, in its order: what `facts` says of it, else
/// the database's own comment, else where its key points, else nothing.
#[must_use]
pub fn every_column(table: &Table, facts: &Facts, ledger: &Ledger) -> Vec<ColumnLine> {
    let mut said = lines(table, facts, ledger).into_iter().peekable();
    table
        .columns
        .iter()
        .map(|column| {
            said.next_if(|line| line.column == column.name)
                .unwrap_or_else(|| {
                    let keys = table.references.iter();
                    let key = keys
                        .filter(|key| matches!(&*key.columns, [one] if *one == column.name))
                        .map(|key| format!("Points to {}", key.target.beside(&table.name)).into())
                        .next();
                    let (means, standing) = match (&column.comment, key) {
                        (Some(comment), _) => (Some(comment.clone()), Standing::Comment),
                        (None, Some(key)) => (Some(key), Standing::Key),
                        (None, None) => (None, Standing::Nothing),
                    };
                    ColumnLine {
                        column: column.name.clone(),
                        type_name: column.type_name.clone(),
                        means,
                        chips: Vec::new(),
                        standing,
                    }
                })
        })
        .collect()
}

/// What is known of a table, worded as the database's own comments, for
/// what they don't say already.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comments {
    pub table: Option<String>,
    /// Each column, and its comment.
    pub columns: Vec<(Box<str>, String)>,
    /// What the comments are on.
    pub kind: TableKind,
}

impl Comments {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.table.is_none() && self.columns.is_empty()
    }
}

/// The mark in a comment that keeps a column from the AI.
const PII: &str = "[pii]";

/// What `facts` says of `table` as comments. A column marked personal, in
/// the facts or by the comment it has, says so in the new one: writing
/// what it means must never unmark it.
#[must_use]
pub fn comments(table: &Table, facts: &Facts) -> Comments {
    let row = facts.row.as_ref().map(Line::as_str);
    let columns = table.columns.iter().filter_map(|column| {
        let said = facts.column(&column.name).filter(|c| !c.is_empty())?;
        let now = column.comment.as_deref().unwrap_or_default();
        // Lower case keeps every byte in its place.
        let mark = now.to_ascii_lowercase().find(PII);
        let means = said.means.as_ref().map(Line::as_str);
        if means.is_none() && said.unit.is_none() && (mark.is_some() || !said.personal) {
            return None;
        }
        // The mark goes back at the end.
        let unmarked = without_mark(now);
        let mut words = means.unwrap_or(&unmarked).trim().to_owned();
        if let Some(unit) = said.unit {
            let counted = said.currency.map_or_else(
                || format!(", in {}", unit.key()),
                |currency| match unit {
                    Unit::Money => format!(", in {currency}"),
                    unit => format!(", in {} ({currency})", unit.key()),
                },
            );
            if !words.is_empty() && !words.ends_with(&counted) {
                words.push_str(&counted);
            }
        }
        if !said.codes.is_empty() && means.is_some() {
            let codes = said.codes.iter();
            let codes: Vec<_> = codes.map(|c| format!("{} {}", c.value, c.means)).collect();
            words.push_str(": ");
            words.push_str(&codes.join(", "));
        }
        if (mark.is_some() || said.personal) && !words.to_ascii_lowercase().contains(PII) {
            if !words.is_empty() {
                words.push(' ');
            }
            words.push_str(PII);
        }
        (!words.is_empty() && words != now).then(|| (column.name.clone(), words))
    });
    Comments {
        kind: table.kind,
        table: row
            .filter(|row| table.comment.as_deref() != Some(*row))
            .map(str::to_owned),
        columns: columns.collect(),
    }
}

/// A column in a few words, for a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown<'a> {
    pub column: &'a str,
    pub type_name: &'a str,
    pub means: Option<String>,
}

/// The at most `most` columns of `table` to show beside an answer in
/// `words`, in the table's order: the one its link names, those it names,
/// then those something is known of, then the first.
#[must_use]
pub fn worth_showing<'a>(
    table: &'a Table,
    facts: Option<&Facts>,
    linked: Option<&str>,
    words: &str,
    most: usize,
) -> Vec<Shown<'a>> {
    let named = |name: &str| {
        words
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word.eq_ignore_ascii_case(name))
    };
    let means = |column: &crate::Column| {
        let said = facts
            .and_then(|facts| facts.column(&column.name))
            .and_then(|said| said.means.as_ref())
            .map(|means| means.as_str().to_owned())
            .or_else(|| column.comment.as_deref().map(str::to_owned));
        let to = table
            .references
            .iter()
            .find(|reference| matches!(&*reference.columns, [one] if *one == column.name))
            .map(|reference| reference.target.beside(&table.name));
        match (said, to) {
            (Some(said), Some(to)) => Some(format!("{said}, to {to}")),
            (Some(said), None) => Some(said),
            (None, Some(to)) => Some(format!("Points to {to}")),
            (None, None) => None,
        }
    };
    let mut ranked: Vec<(u8, usize, Shown<'a>)> = table
        .columns
        .iter()
        .enumerate()
        .map(|(at, column)| {
            let shown = Shown {
                column: &column.name,
                type_name: &column.type_name,
                means: means(column),
            };
            let rank = if linked.is_some_and(|linked| *column.name == *linked) {
                0
            } else if named(&column.name) {
                1
            } else if shown.means.is_some() {
                2
            } else {
                3
            };
            (rank, at, shown)
        })
        .collect();
    ranked.sort_by_key(|(rank, at, _)| (*rank, *at));
    ranked.truncate(most);
    ranked.sort_by_key(|(_, at, _)| *at);
    ranked.into_iter().map(|(_, _, shown)| shown).collect()
}

/// What `facts` says of columns `table` doesn't have here: its name and
/// what it meant.
#[must_use]
pub fn not_here<'a>(table: &Table, facts: &'a Facts) -> Vec<(&'a str, &'a str)> {
    facts
        .columns
        .iter()
        .filter(|said| !said.is_empty() && !table.columns.iter().any(|c| c.name == said.name))
        .map(|said| (&*said.name, said.means.as_ref().map_or("", |m| m.as_str())))
        .collect()
}

/// `words` as a sentence.
fn sentence(words: &str) -> String {
    let words = words.trim();
    if words.ends_with(['.', '!', '?']) {
        words.to_owned()
    } else {
        format!("{words}.")
    }
}

/// `words` to go on a sentence with.
fn lower_first(words: &str) -> String {
    let mut chars = words.chars();
    let first = chars.next().map(char::to_lowercase);
    first.into_iter().flatten().chain(chars).collect()
}

/// What is known of the table itself, in sentences.
#[must_use]
pub fn prose(facts: &Facts) -> String {
    let row = facts.row.iter().map(|row| sentence(row.as_str()));
    let per = (!facts.per.is_empty()).then(|| format!("One row per {}.", facts.per.join(", ")));
    let old = facts.deprecated.as_ref().map(|instead| match instead {
        Some(instead) => format!("No longer in use: {}", sentence(instead.as_str())),
        None => "No longer in use.".to_owned(),
    });
    let kept = facts.leave_out.iter().map(|filter| {
        format!(
            "Answers keep only {}: {}",
            filter.keep,
            sentence(filter.why.as_str())
        )
    });
    let watch = facts.watch.iter().map(|w| sentence(w.line.as_str()));
    let all: Vec<String> = row.chain(per).chain(old).chain(kept).chain(watch).collect();
    all.join(" ")
}

/// Why what is said of `column` is believed, a line each: what the data
/// showed, the keys it is part of, who said it.
#[must_use]
pub fn why(table: &Table, facts: &Facts, ledger: &Ledger, column: &str) -> Vec<String> {
    let name = &table.name;
    let own: Vec<Field> = fields(facts)
        .into_iter()
        .map(|(field, _)| field)
        .filter(|field| !matches!(field, Field::Also(_)))
        .filter(|field| {
            field.column() == Some(column) || matches!(field, Field::Join(c, ..) if **c == *column)
        })
        .collect();
    let seen = own.iter().flat_map(|field| {
        ledger
            .checks(name, &field.key())
            .iter()
            .filter(|check| check.ok && !check.note.is_empty())
            .map(|check| format!("On {}: {}", check.environment, sentence(&check.note)))
    });
    let keys = table
        .references
        .iter()
        .filter(|reference| reference.columns.iter().any(|c| **c == *column))
        .map(|reference| format!("It is a key to {}.", reference.target.beside(&table.name)));
    let told = own
        .iter()
        .any(|field| !by_ai(ledger, name, &field.key()))
        .then(|| "You said so.".to_owned());
    let written = own
        .iter()
        .filter_map(|field| ledger.mark(name, &field.key()))
        .filter(|mark| mark.source == Source::Drafted)
        .flat_map(|mark| &mark.evidence)
        .map(|from| format!("Written from {}", sentence(&lower_first(from))));
    let mut all: Vec<String> = Vec::new();
    for line in seen.chain(keys).chain(told).chain(written) {
        if !all.contains(&line) {
            all.push(line);
        }
    }
    all
}

/// A column as a person edits it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnEdit {
    pub means: String,
    /// The column it points to: `sales.orders.id`; empty for none.
    pub points_to: String,
    /// Marked personal, or unmarked, by this edit. Where the person changed
    /// neither, a mark made meanwhile stays.
    pub personal: Option<bool>,
}

/// Where `column` points: what was said, else its foreign key.
fn pointed(table: &Table, facts: &Facts, column: &str) -> Option<(Name, Box<str>)> {
    let said = facts
        .joins
        .iter()
        .find(|join| *join.column == *column)
        .map(|join| (join.to.clone(), join.to_column.clone()));
    said.or_else(|| keyed_to(table, column))
}

/// The one column `column` is a foreign key to.
fn keyed_to(table: &Table, column: &str) -> Option<(Name, Box<str>)> {
    table.references.iter().find_map(|reference| {
        match (&*reference.columns, &*reference.target_columns) {
            ([own], [target]) if **own == *column => {
                Some((reference.target.clone(), target.clone()))
            }
            _ => None,
        }
    })
}

impl ColumnEdit {
    /// `column` as it is known now.
    #[must_use]
    pub fn of(table: &Table, facts: &Facts, column: &str) -> Self {
        let said = facts.column(column);
        Self {
            means: said
                .and_then(|s| s.means.as_ref())
                .map_or_default(ToString::to_string),
            points_to: pointed(table, facts, column)
                .map_or_default(|(to, target)| format!("{to}.{target}")),
            personal: None,
        }
    }

    /// `facts` with this kept of `column`.
    ///
    /// # Errors
    /// What is wrong with it, as the person reads it.
    pub fn kept(
        &self,
        table: &Table,
        facts: &Facts,
        column: &str,
        catalog: &Catalog,
    ) -> Result<Facts, String> {
        let means = match self.means.trim() {
            "" => None,
            words => Some(Line::new(words).map_err(|error| format!("What it means: {error}"))?),
        };
        let to = match self.points_to.trim() {
            "" => None,
            words => Some(
                target(words, table, catalog)
                    .ok_or_else(|| format!("There is no column {words} here"))?,
            ),
        };
        let mut after = facts.clone();
        if let Some(said) = after.columns.iter_mut().find(|c| *c.name == *column) {
            said.means = means;
            said.personal = self.personal.unwrap_or(said.personal);
        } else {
            after.columns.push(ColumnFacts {
                means,
                personal: self.personal == Some(true),
                ..ColumnFacts::named(column)
            });
        }
        after.columns.retain(|c| !c.is_empty());
        if to != pointed(table, facts, column) {
            after.joins.retain(|join| *join.column != *column);
            // A foreign key says it already.
            if let Some((to, to_column)) =
                to.filter(|to| Some(to) != keyed_to(table, column).as_ref())
            {
                after.joins.push(Join {
                    column: column.into(),
                    to,
                    to_column,
                    note: None,
                });
            }
        }
        Ok(after)
    }
}

/// The column `words` name: `schema.table.column`, or `table.column` in
/// `table`'s own schema.
fn target(words: &str, table: &Table, catalog: &Catalog) -> Option<(Name, Box<str>)> {
    let (at, column) = words.rsplit_once('.')?;
    let name = match at.split_once('.') {
        Some((schema, table)) => Name::new(schema, table),
        None => Name::new(&table.name.schema, at),
    };
    let found = catalog.get(&name)?;
    let column = found.columns.iter().find(|c| *c.name == *column)?;
    // The join owns its copy of the name.
    Some((name, column.name.clone()))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::atlas::{Mark, probes};
    use crate::facts::{Code, Currency};
    use crate::{Column, Reference};

    fn column(name: &str, means: &str) -> ColumnFacts {
        ColumnFacts {
            means: Line::cut(means),
            ..ColumnFacts::named(name)
        }
    }

    fn of(columns: Vec<ColumnFacts>) -> Facts {
        Facts {
            columns,
            ..Facts::default()
        }
    }

    fn refunds() -> Name {
        Name::new("sales", "refunds")
    }

    /// Marks each of `keys` as the AI's.
    fn ai(keys: &[&str]) -> Ledger {
        let mut ledger = Ledger::default();
        for key in keys {
            ledger.mark_fact(
                refunds(),
                key,
                Mark::new(Source::Drafted, SystemTime::now()),
            );
        }
        ledger
    }

    #[test]
    fn what_is_known_reads_as_comments_and_never_unmarks_a_column() {
        let commented = |name: &str, comment: &str| Column::new(name, "text").with_comment(comment);
        let table = Table::new(
            refunds(),
            vec![
                Column::new("status", "int"),
                commented("amount", "Paid back [PII]"),
                commented("note", "What support wrote"),
                commented("email", "Where to write [pii]"),
                commented("reason", "Why it came back"),
                Column::new("raw", "text"),
            ],
        );
        let facts = Facts {
            row: Line::cut("One refund"),
            ..of(vec![
                ColumnFacts {
                    codes: vec![Code {
                        value: "1".into(),
                        means: Line::cut("asked").unwrap(),
                    }],
                    ..column("status", "How far it is")
                },
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    currency: Currency::new("EUR"),
                    ..ColumnFacts::named("amount")
                },
                ColumnFacts {
                    personal: true,
                    ..ColumnFacts::named("note")
                },
                column("email", "The customer's address"),
                column("reason", "Why it came back"),
            ])
        };
        let written = comments(&table, &facts);
        assert_eq!(written.table.as_deref(), Some("One refund"));
        let words: Vec<_> = written.columns.iter().map(|(c, w)| (&**c, &**w)).collect();
        assert_eq!(
            words,
            [
                ("status", "How far it is: 1 asked"),
                ("amount", "Paid back, in cents (EUR) [pii]"),
                ("note", "What support wrote [pii]"),
                ("email", "The customer's address [pii]"),
            ]
        );
        // Once they are the comments, there is nothing left to write.
        let columns = table.columns.iter().map(|c| {
            let said = written.columns.iter().find(|(name, _)| *name == c.name);
            said.map_or_else(|| c.clone(), |(name, words)| commented(name, words))
        });
        let mut after = Table::new(refunds(), columns.collect());
        after.comment = Some("One refund".into());
        assert!(comments(&after, &facts).is_empty());
    }

    #[test]
    fn a_table_is_as_sure_as_its_least_sure_line() {
        use Standing::{Checked, Comment, Guess, Key, Nothing, Written, You};

        let of = |standings: &[Standing]| {
            let line = |standing: &Standing| ColumnLine {
                column: "a".into(),
                type_name: "text".into(),
                means: None,
                chips: Vec::new(),
                standing: *standing,
            };
            overall(&standings.iter().map(line).collect::<Vec<_>>())
        };
        assert_eq!(of(&[You, Checked, Guess, Nothing]), Guess);
        assert_eq!(of(&[You, Written, Checked]), Checked);
        assert_eq!(of(&[Comment, You, Key]), You);
        assert_eq!(of(&[Key, Nothing]), Nothing);
        assert_eq!(of(&[]), Nothing);
    }

    #[test]
    fn raw_files_and_copies_are_set_aside_by_name() {
        assert!(set_aside("import").is_some());
        assert!(set_aside("stg_shopify").is_some());
        assert!(set_aside("orders_backup").is_some());
        assert_eq!(set_aside("important"), None);
        assert_eq!(set_aside("sales"), None);
    }

    #[test]
    fn what_a_person_said_outlives_every_description() {
        let before = of(vec![
            column("status", "said by a person"),
            column("reason", "an old draft"),
        ]);
        let draft = of(vec![
            column("status", "a new draft"),
            column("reason", "a better draft"),
            column("amount", "dropped before"),
        ]);
        let ledger = ai(&["means:reason", "dropped:means:amount"]);
        let after = described(&Table::new(refunds(), Vec::new()), &before, &draft, &ledger);
        let means = |name: &str| Some(after.column(name)?.means.as_ref()?.as_str().to_owned());
        assert_eq!(means("status").as_deref(), Some("said by a person"));
        assert_eq!(means("reason").as_deref(), Some("a better draft"));
        assert_eq!(means("amount"), None);
    }

    #[test]
    fn a_comment_that_says_otherwise_is_shown_beside_the_line() {
        let commented = |comment: &str| {
            let column = Column {
                comment: Some(comment.into()),
                ..Column::new("amount", "numeric")
            };
            Table::new(refunds(), vec![column])
        };
        let facts = of(vec![column("amount", "Paid back, without tax")]);
        let other = |comment| other_comment(&commented(comment), &facts, "amount");
        assert_eq!(other("With tax [pii]").as_deref(), Some("With tax"));
        assert_eq!(other("paid back, without tax."), None);
        assert_eq!(other("Paid back, without tax, in EUR"), None);
        assert_eq!(other("[PII]"), None);
        assert_eq!(
            other_comment(&commented("With tax"), &of(vec![]), "amount"),
            None
        );
    }

    #[test]
    fn a_new_description_takes_no_personal_mark_away() {
        let before = of(vec![column("email", "an old draft")]).marked_personal("email");
        let draft = of(vec![column("email", "a better draft")]);
        let ledger = ai(&["means:email", "personal:email"]);
        let after = described(&Table::new(refunds(), Vec::new()), &before, &draft, &ledger);
        let email = after.column("email").unwrap();
        assert_eq!(email.means.as_ref().unwrap().as_str(), "a better draft");
        assert!(email.personal);
    }

    /// A plain view shows its tables' columns, so a mark on it keeps
    /// nothing from the AI: a description makes none there. A kept view
    /// holds rows of its own.
    #[test]
    fn a_plain_view_gets_no_personal_mark() {
        let draft = of(vec![column("email", "who")]).marked_personal("email");
        let marked = |kind: TableKind| {
            let view = Table::new(refunds(), Vec::new()).with_kind(kind);
            let after = described(&view, &Facts::default(), &draft, &Ledger::default());
            after.column("email").unwrap().personal
        };
        assert!(!marked(TableKind::View));
        assert!(marked(TableKind::Kept));
        assert!(marked(TableKind::Table));
    }

    #[test]
    fn a_persons_words_for_the_database_give_way_only_to_a_person() {
        let term = |name: &str, means: &str| Term {
            name: Line::new(name).unwrap(),
            also: Vec::new(),
            sql: "count(*)".into(),
            means: Line::new(means).unwrap(),
        };
        let before = DatabaseFacts {
            about: vec![Line::new("Ours").unwrap()],
            terms: vec![term("Revenue", "ours"), term("Late", "old")],
            ..DatabaseFacts::default()
        };
        let whole = Whole {
            about: vec![Line::new("Theirs").unwrap()],
            terms: vec![
                term("revenue", "theirs"),
                term("Late", "new"),
                term("Churn", "x"),
            ],
            ..Whole::default()
        };
        let mut ledger = Ledger::default();
        ledger.mark_fact(
            Ledger::database(),
            "term:Late",
            Mark::new(Source::Drafted, SystemTime::now()),
        );
        let means = |facts: &DatabaseFacts| -> Vec<String> {
            facts.terms.iter().map(|t| t.means.to_string()).collect()
        };
        let after = whole_kept(&before, &whole, &ledger, false);
        assert_eq!(after.about, before.about);
        assert_eq!(means(&after), ["ours", "new", "x"]);
        let told = whole_kept(&before, &whole, &ledger, true);
        assert_eq!(told.about, whole.about);
        assert_eq!(means(&told), ["theirs", "new", "x"]);

        let kept = reworded(
            &of(vec![column("status", "old"), column("note", "stays")]),
            &of(vec![column("status", "new")]),
        );
        assert_eq!(kept.columns.len(), 2, "what the words don't touch stays");
        assert_eq!(
            kept.column("status")
                .unwrap()
                .means
                .as_ref()
                .unwrap()
                .as_str(),
            "new"
        );
    }

    fn one(facts: &Facts, seen: &Seen) -> Settled {
        settle(&refunds(), facts, probes(facts).first().unwrap(), seen)
    }

    #[test]
    fn a_unit_the_values_refute_is_dropped_and_an_empty_table_settles_nothing() {
        let cents = of(vec![ColumnFacts {
            unit: Some(Unit::Cents),
            ..ColumnFacts::named("amount")
        }]);
        let range = |rows, fractional| Seen::Range {
            rows,
            fractional,
            min: Some(1.0),
            max: Some(9.5),
        };
        assert_eq!(
            one(&cents, &range(10, 3)).refuted,
            [
                Field::Unit("amount".into()),
                Field::Currency("amount".into())
            ]
        );
        assert_eq!(one(&cents, &range(10, 0)).held.len(), 1);
        assert_eq!(one(&cents, &range(0, 0)), Settled::default());
    }

    #[test]
    fn a_join_stands_with_a_few_strays_and_falls_when_most_find_nothing() {
        let joined = Facts {
            joins: vec![Join {
                column: "order_id".into(),
                to: Name::new("sales", "orders"),
                to_column: "id".into(),
                note: None,
            }],
            ..Facts::default()
        };
        let matches = |missing| Seen::Matches {
            checked: 100,
            missing,
        };
        assert_eq!(one(&joined, &matches(3)).held.len(), 1);
        assert_eq!(one(&joined, &matches(80)).refuted.len(), 1);
        assert_eq!(one(&joined, &matches(30)), Settled::default());
    }

    #[test]
    fn a_value_no_code_explains_is_said_and_long_ones_are_not_repeated() {
        let code = |value: &str| Code {
            value: value.into(),
            means: Line::cut("x").unwrap(),
        };
        let coded = of(vec![ColumnFacts {
            codes: vec![code("1"), code("2")],
            ..ColumnFacts::named("status")
        }]);
        let seen = Seen::Values {
            rows: 9,
            values: vec![
                ("1".into(), 5),
                ("9".into(), 3),
                ("someone wrote a whole sentence here".into(), 1),
            ],
        };
        let settled = one(&coded, &seen);
        assert_eq!(settled.held.len(), 1, "2 was never seen");
        assert_eq!(
            settled.unexplained.as_deref(),
            Some("sales.refunds.status also holds 9")
        );
    }

    #[test]
    fn each_column_says_how_sure_it_is() {
        let table = Table::new(
            refunds(),
            ["order_id", "amount", "reason", "note", "status"]
                .iter()
                .map(|name| Column::new(name, "text"))
                .collect(),
        )
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("sales", "orders"),
            &["id"],
        )]);
        let facts = of(vec![
            column("status", "said by a person"),
            column("order_id", "The order"),
            ColumnFacts {
                unit: Some(Unit::Money),
                currency: Currency::new("EUR"),
                ..column("amount", "What was paid back")
            },
            column("reason", "Probably why"),
            column("note", "Free text"),
        ]);
        let ledger = ai(&[
            "means:order_id",
            "means:amount",
            "unit:amount",
            "currency:amount",
            "means:reason",
            "means:note",
        ]);
        let lines = lines(&table, &facts, &ledger);
        let standings: Vec<(&str, Standing)> =
            lines.iter().map(|l| (&*l.column, l.standing)).collect();
        assert_eq!(
            standings,
            [
                ("order_id", Standing::Checked),
                ("amount", Standing::Guess),
                ("reason", Standing::Guess),
                ("note", Standing::Written),
                ("status", Standing::You),
            ]
        );
        assert_eq!(lines.get(1).unwrap().chips, [Box::from("money, EUR")]);
    }

    fn refunds_here() -> Table {
        Table {
            references: Box::new([Reference::new(
                &["order_id"],
                Name::new("sales", "orders"),
                &["id"],
            )]),
            ..Table::new(
                Name::new("sales", "refunds"),
                vec![
                    Column::new("id", "int"),
                    Column::new("order_id", "int"),
                    Column::new("note", "text").with_comment("What support wrote"),
                    Column::new("by", "int"),
                ],
            )
        }
    }

    #[test]
    fn a_table_is_said_with_its_schema_only_beside_another_one() {
        let orders = Name::new("sales", "orders");
        let beside = |schema| orders.beside(&Name::new(schema, "log"));
        assert_eq!(
            (&*beside("sales"), &*beside("audit")),
            ("orders", "sales.orders")
        );
    }

    #[test]
    fn every_column_has_a_line_and_a_comment_stands_in_for_a_fact() {
        let facts = crate::facts::read_table(
            "columns:\n  id:\n    means: \"Its number\"\n  gone:\n    means: \"The old one\"\n",
        )
        .unwrap();
        let table = refunds_here();
        let lines = every_column(&table, &facts, &Ledger::default());
        let told: Vec<Standing> = lines.iter().map(|l| l.standing).collect();
        assert_eq!(
            told,
            [
                Standing::You,
                Standing::Key,
                Standing::Comment,
                Standing::Nothing
            ]
        );
        assert_eq!(lines[1].means.as_deref(), Some("Points to orders"));
        assert_eq!(lines[2].means.as_deref(), Some("What support wrote"));
        assert_eq!(not_here(&table, &facts), [("gone", "The old one")]);
        assert_eq!(
            why(&table, &facts, &Ledger::default(), "order_id"),
            ["It is a key to orders."]
        );

        let at = SystemTime::UNIX_EPOCH;
        let mark = Mark::new(Source::Drafted, at)
            .with_evidence(vec!["Its columns and a few rows on staging".into()]);
        let check = Check {
            environment: "staging".into(),
            at,
            ok: true,
            note: "range 1–20".into(),
        };
        let mut ledger = Ledger::default();
        ledger.mark_fact(table.name.clone(), "means:id", mark);
        ledger.check_fact(table.name.clone(), "means:id", check);
        assert_eq!(
            why(&table, &facts, &ledger, "id"),
            [
                "On staging: range 1–20.",
                "Written from its columns and a few rows on staging."
            ]
        );
    }

    #[test]
    fn a_column_edited_keeps_what_the_form_doesnt_show() {
        let table = refunds_here();
        let staff = Table::new(Name::new("sales", "staff"), vec![Column::new("id", "int")]);
        let orders = Table::new(Name::new("sales", "orders"), vec![Column::new("id", "int")]);
        let catalog = Catalog::new(vec![table.clone(), staff, orders]);
        let facts = crate::facts::read_table(
            "columns:\n  by:\n    means: \"Who\"\n    codes:\n      \"0\": \"nobody\"\n",
        )
        .unwrap();
        let edit = ColumnEdit {
            means: "Who said yes".to_owned(),
            points_to: "staff.id".to_owned(),
            personal: Some(true),
        };
        let after = edit.kept(&table, &facts, "by", &catalog).unwrap();
        let by = after.column("by").unwrap();
        assert_eq!(by.means.as_ref().unwrap().as_str(), "Who said yes");
        assert!(by.personal);
        assert_eq!(by.codes.len(), 1);
        assert_eq!(after.joins.len(), 1);
        let again = ColumnEdit::of(&table, &after, "by");
        assert_eq!(again.points_to, "sales.staff.id");
        // Marked personal by someone else meanwhile, it stays marked.
        assert_eq!(again.kept(&table, &after, "by", &catalog).unwrap(), after);
        let unmarked = ColumnEdit {
            personal: Some(false),
            ..again
        };
        let unmarked = unmarked.kept(&table, &after, "by", &catalog).unwrap();
        assert!(!unmarked.column("by").unwrap().personal);

        // A foreign key is shown, and never written down again.
        let key = ColumnEdit::of(&table, &facts, "order_id");
        assert_eq!(key.points_to, "sales.orders.id");
        assert_eq!(
            key.kept(&table, &facts, "order_id", &catalog).unwrap(),
            facts
        );

        let wrong = ColumnEdit {
            points_to: "sales.nowhere.id".to_owned(),
            ..edit.clone()
        };
        assert!(wrong.kept(&table, &facts, "by", &catalog).is_err());
        let long = ColumnEdit {
            means: "x".repeat(200),
            ..edit
        };
        assert!(long.kept(&table, &facts, "by", &catalog).is_err());
    }

    #[test]
    fn a_card_shows_the_columns_an_answer_is_about_first() {
        let table = Table {
            references: Box::new([Reference::new(
                &["order_id"],
                Name::new("sales", "orders"),
                &["id"],
            )]),
            ..Table::new(
                Name::new("sales", "shipments"),
                ["id", "order_id", "weight", "carrier", "packed_at"]
                    .map(|name| Column::new(name, "text"))
                    .into(),
            )
        };
        let facts = Facts {
            columns: vec![column("carrier", "Who delivers")],
            ..Facts::default()
        };
        let shown = |linked, words, most| {
            worth_showing(&table, Some(&facts), linked, words, most)
                .into_iter()
                .map(|shown| shown.column)
                .collect::<Vec<_>>()
        };
        // What the link and the words name, in the table's own order.
        assert_eq!(
            shown(Some("packed_at"), "By its weight.", 2),
            ["weight", "packed_at"]
        );
        // Then what something is known of, then the first.
        assert_eq!(shown(None, "Here.", 3), ["id", "order_id", "carrier"]);
        let all = worth_showing(&table, Some(&facts), None, "", 5);
        let means = |at: usize| all.get(at).and_then(|shown| shown.means.as_deref());
        assert_eq!(means(1), Some("Points to orders"));
        assert_eq!(means(3), Some("Who delivers"));
        assert_eq!(means(4), None);
    }
}
