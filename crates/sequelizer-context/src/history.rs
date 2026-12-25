//! What is known about a database, over time: its kept versions told as
//! the steps a person would recognise ("Described by AI", "You said: …"),
//! each with the lines it changed, and a step taken back without losing
//! what was said since. No IO: the store has the versions.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

use crate::Name;
use crate::facts::{self, DatabaseFacts, Facts, Field, SchemaFacts, Term};
use crate::meaning::term_key;

/// One description writes many texts; those written this close together
/// are one step.
const TOGETHER: Duration = Duration::from_mins(15);

/// One kept version of one text.
#[derive(Debug, Clone, Copy)]
pub struct Version<'a> {
    pub id: i64,
    /// The table it is about; a schema's has no table name, the
    /// database's own is `None`.
    pub about: Option<&'a Name>,
    pub text: &'a str,
    pub by_ai: bool,
    pub what: &'a str,
    pub at: SystemTime,
}

/// A text, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Known {
    Table(Facts),
    Schema(SchemaFacts),
    Database(DatabaseFacts),
    /// Written before facts existed, or by a newer Sequelizer: only ever
    /// taken whole.
    Prose(Box<str>),
}

/// One line of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What its mark is kept under.
    pub key: String,
    /// What it is about, as a person reads it: "amount: unit".
    pub label: String,
    pub words: String,
}

/// One line a step changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    pub key: String,
    pub label: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Known {
    #[must_use]
    pub fn read(about: Option<&Name>, text: &str) -> Self {
        let read = match about {
            _ if text.trim().is_empty() => Some(Self::empty(about)),
            None => facts::read_database(text).ok().map(Self::Database),
            Some(name) if name.table.is_empty() => facts::read_schema(text).ok().map(Self::Schema),
            Some(_) => facts::read_table(text).ok().map(Self::Table),
        };
        read.unwrap_or_else(|| Self::Prose(text.into()))
    }

    fn empty(about: Option<&Name>) -> Self {
        match about {
            None => Self::Database(DatabaseFacts::default()),
            Some(name) if name.table.is_empty() => Self::Schema(SchemaFacts::default()),
            Some(_) => Self::Table(Facts::default()),
        }
    }

    /// As it is kept: nothing at all once it says nothing.
    #[must_use]
    pub fn to_text(&self) -> String {
        match self {
            Self::Table(facts) if !facts.is_empty() => facts.to_yaml(),
            Self::Schema(facts) if !facts.is_empty() => facts.to_yaml(),
            Self::Database(facts) if !facts.is_empty() => facts.to_yaml(),
            Self::Prose(text) => text.to_string(),
            _ => String::new(),
        }
    }

    /// Its lines, in the order they are shown.
    #[must_use]
    pub fn entries(&self) -> Vec<Entry> {
        let entry = |key: &str, label: &str, words: String| Entry {
            key: key.to_owned(),
            label: label.to_owned(),
            words,
        };
        let joined = |lines: &[facts::Line]| {
            let lines: Vec<&str> = lines.iter().map(facts::Line::as_str).collect();
            lines.join(" ")
        };
        match self {
            Self::Table(facts) => facts::fields(facts)
                .into_iter()
                .map(|(field, words)| Entry {
                    key: field.key(),
                    label: field.label(),
                    // A warning is all in its field.
                    words: match &field {
                        Field::Watch(watch) => watch.line.to_string(),
                        _ => words,
                    },
                })
                .collect(),
            Self::Schema(facts) => {
                let holds = facts.holds.as_ref().map(ToString::to_string);
                let notes = (!facts.notes.is_empty()).then(|| joined(&facts.notes));
                [
                    holds.map(|words| entry("holds", "What it holds", words)),
                    facts
                        .leave_out
                        .then(|| entry("leave-out", "Left out of answers", "yes".to_owned())),
                    notes.map(|words| entry("notes", "Notes", words)),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            Self::Database(facts) => database_entries(facts),
            Self::Prose(text) => vec![entry("text", "Text", text.to_string())],
        }
    }

    /// `self` with the step from `was` to `then` taken back, but for what
    /// was said since.
    #[must_use]
    pub fn undone(&self, was: &Self, then: &Self) -> Self {
        match (self, was, then) {
            (Self::Table(now), Self::Table(was), Self::Table(then)) => {
                Self::Table(facts::undone(now, was, then))
            }
            (Self::Schema(now), Self::Schema(was), Self::Schema(then)) => {
                Self::Schema(SchemaFacts {
                    holds: back(&now.holds, &was.holds, &then.holds),
                    leave_out: back(&now.leave_out, &was.leave_out, &then.leave_out),
                    notes: back(&now.notes, &was.notes, &then.notes),
                })
            }
            (Self::Database(now), Self::Database(was), Self::Database(then)) => {
                Self::Database(DatabaseFacts {
                    about: back(&now.about, &was.about, &then.about),
                    time: back(&now.time, &was.time, &then.time),
                    money: back(&now.money, &was.money, &then.money),
                    test_data: back(&now.test_data, &was.test_data, &then.test_data),
                    terms: terms_back(&now.terms, &was.terms, &then.terms),
                    year_starts: back(&now.year_starts, &was.year_starts, &then.year_starts),
                    rules: back(&now.rules, &was.rules, &then.rules),
                })
            }
            // Prose on either side: whole, or not at all.
            _ => back(self, was, then),
        }
    }

    /// `self` with only those of the lines `to` changes whose key `picked`
    /// says.
    #[must_use]
    pub fn taking(&self, to: &Self, picked: impl Fn(&str) -> bool) -> Self {
        match (self, to) {
            (Self::Table(now), Self::Table(to)) => {
                let kept: Vec<bool> = facts::changes(now, to)
                    .iter()
                    .map(|change| picked(&change.field.key()))
                    .collect();
                Self::Table(facts::apply(now, to, &kept))
            }
            (Self::Schema(now), Self::Schema(to)) => {
                let from = |key: &str| if picked(key) { to } else { now };
                Self::Schema(SchemaFacts {
                    holds: from("holds").holds.clone(),
                    leave_out: from("leave-out").leave_out,
                    notes: from("notes").notes.clone(),
                })
            }
            (Self::Database(now), Self::Database(to)) => {
                let from = |key: &str| if picked(key) { to } else { now };
                Self::Database(DatabaseFacts {
                    about: from("about").about.clone(),
                    time: from("time").time.clone(),
                    money: from("money").money,
                    test_data: each(&now.test_data, &to.test_data, test_key, &picked),
                    terms: each(&now.terms, &to.terms, term_key, &picked),
                    year_starts: from("year").year_starts,
                    rules: from("rules").rules.clone(),
                })
            }
            _ => if picked("text") { to } else { self }.clone(),
        }
    }
}

/// Each of a list's things as `to` has it where its key is `picked`, else
/// as it is `now`.
fn each<T: Clone>(
    now: &[T],
    to: &[T],
    key: impl Fn(&T) -> String,
    picked: impl Fn(&str) -> bool,
) -> Vec<T> {
    let find = |list: &[T], wanted: &str| list.iter().find(|one| key(one) == wanted).cloned();
    let new = to
        .iter()
        .map(&key)
        .filter(|wanted| find(now, wanted).is_none());
    now.iter()
        .map(&key)
        .chain(new)
        .filter_map(|wanted| find(if picked(&wanted) { to } else { now }, &wanted))
        .collect()
}

fn test_key(test: &facts::TestData) -> String {
    format!("test:{}:{}", test.table, test.filter.keep)
}

/// What a value goes back to: `was`, if it still says what the step made
/// it say.
fn back<T: Clone + PartialEq>(now: &T, was: &T, then: &T) -> T {
    if now == then { was } else { now }.clone()
}

fn terms_back(now: &[Term], was: &[Term], then: &[Term]) -> Vec<Term> {
    let named = |terms: &[Term], name: &str| {
        terms
            .iter()
            .find(|t| t.name.as_str() == name)
            // Copied out: the text put together owns its terms.
            .cloned()
    };
    let gone = was
        .iter()
        .filter(|t| named(now, t.name.as_str()).is_none())
        .map(|t| t.name.as_str());
    now.iter()
        .map(|t| t.name.as_str())
        .chain(gone)
        .filter_map(|name| back(&named(now, name), &named(was, name), &named(then, name)))
        .collect()
}

fn database_entries(facts: &DatabaseFacts) -> Vec<Entry> {
    let lines = |lines: &[facts::Line]| {
        let lines: Vec<&str> = lines.iter().map(facts::Line::as_str).collect();
        lines.join(" ")
    };
    let one = |key: &str, label: &str, words: Option<String>| {
        words.map(|words| Entry {
            key: key.to_owned(),
            label: label.to_owned(),
            words,
        })
    };
    let settings = [
        one(
            "about",
            "What it is",
            (!facts.about.is_empty()).then(|| lines(&facts.about)),
        ),
        one(
            "time",
            "Times",
            facts.time.as_ref().map(|time| match &time.reported {
                Some(reported) => format!("stored {}, reported {reported}", time.stored),
                None => format!("stored {}", time.stored),
            }),
        ),
        one(
            "money",
            "Money",
            facts.money.map(|(unit, currency)| match currency {
                Some(currency) => format!("{}, {currency}", unit.key()),
                None => unit.key().to_owned(),
            }),
        ),
        one(
            "year",
            "The year starts in",
            facts
                .year_starts
                .and_then(facts::month_name)
                .map(str::to_owned),
        ),
        one(
            "rules",
            "Rules",
            (!facts.rules.is_empty()).then(|| lines(&facts.rules)),
        ),
    ];
    let tests = facts.test_data.iter().map(|test| Entry {
        key: test_key(test),
        label: format!("{}: test data", test.table),
        words: format!("{}, {}", test.filter.keep, test.filter.why),
    });
    let terms = facts.terms.iter().map(|term| Entry {
        key: term_key(term),
        label: term.name.to_string(),
        words: format!("{}: {}", term.means, term.sql),
    });
    settings
        .into_iter()
        .flatten()
        .chain(tests)
        .chain(terms)
        .collect()
}

/// The lines that differ from `before` to `after`.
#[must_use]
pub fn between(before: &Known, after: &Known) -> Vec<LineChange> {
    let was = before.entries();
    let now = after.entries();
    let words = |entries: &[Entry], key: &str| {
        entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.words.clone())
    };
    let gone = was.iter().filter(|e| !now.iter().any(|n| n.key == e.key));
    now.iter()
        .chain(gone)
        .map(|entry| LineChange {
            key: entry.key.clone(),
            label: entry.label.clone(),
            before: words(&was, &entry.key),
            after: words(&now, &entry.key),
        })
        .filter(|change| change.before != change.after)
        .collect()
}

/// What a step did to one text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub about: Option<Name>,
    /// The version before it, if there was one, and the one it made.
    pub was: Option<i64>,
    pub then: i64,
    pub lines: Vec<LineChange>,
}

/// One change to what is known, as a person would name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub what: Box<str>,
    pub by_ai: bool,
    /// When its last text was written.
    pub at: SystemTime,
    pub parts: Vec<Part>,
    /// How many of its lines still say what it made them say.
    pub live: usize,
}

impl Step {
    #[must_use]
    pub fn lines(&self) -> usize {
        self.parts.iter().map(|part| part.lines.len()).sum()
    }

    /// Whether it only wrote lines that weren't there.
    #[must_use]
    pub fn only_added(&self) -> bool {
        self.parts
            .iter()
            .flat_map(|part| &part.lines)
            .all(|line| line.before.is_none())
    }
}

/// The steps `versions` tell, newest first. A text's oldest version in
/// `cut` had earlier ones that weren't kept: what it changed isn't known,
/// so it is no step, and can't be undone.
#[must_use]
pub fn steps(versions: &[Version<'_>], cut: &BTreeSet<Option<Name>>) -> Vec<Step> {
    let mut oldest_first: Vec<&Version<'_>> = versions.iter().collect();
    oldest_first.sort_by_key(|version| version.id);
    let mut last: BTreeMap<Option<&Name>, (i64, Known)> = BTreeMap::new();
    let mut steps: Vec<Step> = Vec::new();
    for version in oldest_first {
        let then = Known::read(version.about, version.text);
        let before = last.remove(&version.about);
        let lines = match &before {
            Some((_, was)) => between(was, &then),
            // The key owns its name.
            None if cut.contains(&version.about.cloned()) => Vec::new(),
            None => between(&Known::empty(version.about), &then),
        };
        let was = before.map(|(id, _)| id);
        last.insert(version.about, (version.id, then));
        if lines.is_empty() {
            continue;
        }
        let part = Part {
            // The step keeps its own copy of the name.
            about: version.about.cloned(),
            was,
            then: version.id,
            lines,
        };
        let same = steps.iter_mut().rev().find(|step| {
            step.by_ai == version.by_ai
                && *step.what == *version.what
                && version
                    .at
                    .duration_since(step.at)
                    .is_ok_and(|since| since <= TOGETHER)
        });
        match same.filter(|step| step.parts.iter().all(|p| p.about != part.about)) {
            Some(step) => {
                step.at = version.at;
                step.parts.push(part);
            }
            None => steps.push(Step {
                what: version.what.into(),
                by_ai: version.by_ai,
                at: version.at,
                parts: vec![part],
                live: 0,
            }),
        }
    }
    let today: BTreeMap<Option<&Name>, BTreeMap<String, String>> = last
        .iter()
        .map(|(about, (_, known))| {
            let entries = known.entries().into_iter();
            (*about, entries.map(|e| (e.key, e.words)).collect())
        })
        .collect();
    for step in &mut steps {
        step.live = step
            .parts
            .iter()
            .flat_map(|part| part.lines.iter().map(move |line| (part, line)))
            .filter(|(part, line)| {
                let says = today
                    .get(&part.about.as_ref())
                    .and_then(|entries| entries.get(&line.key));
                says == line.after.as_ref()
            })
            .count();
    }
    // When it ended places it.
    steps.sort_by_key(|step| std::cmp::Reverse((step.at, step.parts.last().map(|p| p.then))));
    steps
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;
    use crate::facts::Line;

    fn at(s: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000 + s)
    }

    fn table(note: &str, amount: Option<&str>) -> String {
        let more = amount.map_or_default(|a| format!("  amount:\n    means: \"{a}\"\n"));
        let text = format!("row: \"One order\"\ncolumns:\n  note:\n    means: \"{note}\"\n{more}");
        facts::read_table(&text).unwrap().to_yaml()
    }

    fn version<'a>(id: i64, about: &'a Name, text: &'a str, what: &'a str) -> Version<'a> {
        Version {
            id,
            about: Some(about),
            text,
            by_ai: what.starts_with("Described"),
            what,
            at: at(u64::try_from(id).unwrap() * 60),
        }
    }

    #[test]
    fn a_description_of_many_tables_is_one_step_and_a_second_another() {
        let (orders, refunds) = (Name::new("s", "orders"), Name::new("s", "refunds"));
        let texts = [table("a", None), table("b", None), table("mine", None)];
        let [first, second, mine] = &texts;
        let versions = [
            version(1, &orders, first, "Described by AI"),
            version(2, &orders, mine, "You said: mine"),
            version(3, &refunds, first, "Described by AI"),
            version(4, &refunds, second, "Described by AI"),
        ];
        let steps = steps(&versions, &BTreeSet::new());
        let told: Vec<(&str, usize, usize, bool)> = steps
            .iter()
            .map(|s| (&*s.what, s.lines(), s.live, s.only_added()))
            .collect();
        assert_eq!(
            told,
            [
                ("Described by AI", 1, 1, false),
                // Of four lines, both notes were written over since.
                ("Described by AI", 4, 2, true),
                ("You said: mine", 1, 1, false),
            ]
        );
    }

    #[test]
    fn a_text_with_older_versions_gone_starts_no_step() {
        let orders = Name::new("s", "orders");
        let (first, second) = (table("a", None), table("b", None));
        let versions = [
            version(8, &orders, &first, "You edited"),
            version(9, &orders, &second, "You edited"),
        ];
        let steps = steps(&versions, &BTreeSet::from([Some(orders.clone())]));
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].parts[0].was, Some(8));
    }

    #[test]
    fn undoing_leaves_what_was_said_since() {
        let name = Name::new("s", "orders");
        let read = |text: &str| Known::read(Some(&name), text);
        let was = read(&table("a", None));
        let then = read(&table("b", Some("paid")));
        // Only the note was changed again.
        let now = read(&table("c", Some("paid")));
        assert_eq!(now.undone(&was, &then), read(&table("c", None)));
        assert_eq!(then.undone(&was, &then), was);
        // And an undo is taken back the same way.
        assert_eq!(was.undone(&then, &was), then);
        // The first description undone says nothing, and is kept as that.
        let nothing = read("");
        assert_eq!(then.undone(&nothing, &then).to_text(), "");
    }

    #[test]
    fn a_databases_words_go_back_one_at_a_time() {
        let term = |name: &str, sql: &str| Term {
            name: Line::new(name).unwrap(),
            also: Vec::new(),
            sql: sql.into(),
            means: Line::new("what it is").unwrap(),
        };
        let with = |terms: Vec<Term>| {
            Known::Database(DatabaseFacts {
                terms,
                ..DatabaseFacts::default()
            })
        };
        let was = with(vec![term("Revenue", "1")]);
        let then = with(vec![term("Revenue", "2"), term("Late", "x")]);
        let now = with(vec![term("Revenue", "3"), term("Late", "x")]);
        assert_eq!(
            now.undone(&was, &then),
            with(vec![term("Revenue", "3")]),
            "changed since, so left"
        );
        let changes = between(&was, &then);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].before.as_deref(), Some("what it is: 1"));
    }

    #[test]
    fn prose_goes_back_whole_or_not_at_all() {
        let name = Name::new("s", "orders");
        let read = |text: &str| Known::read(Some(&name), text);
        let (was, then) = (read("## Notes\n- old"), read(&table("a", None)));
        assert_eq!(then.undone(&was, &then), was);
        let since = read(&table("b", None));
        assert_eq!(since.undone(&was, &then), since);
    }

    #[test]
    fn only_the_lines_picked_are_taken() {
        let read = |text: &str| Known::read(None, &format!("# sequelizer facts 1\n{text}"));
        let now = read(
            "about:\n  - \"A shop\"\nterms:\n  - name: \"Sales\"\n    means: \"Paid\"\n    \
             sql: \"sum(a)\"\n",
        );
        let to = read(
            "about:\n  - \"A web shop\"\nterms:\n  - name: \"Sales\"\n    means: \"Paid in\"\n    \
             sql: \"sum(a)\"\n  - name: \"Refunds\"\n    means: \"Back\"\n    sql: \"sum(b)\"\n",
        );
        assert_eq!(between(&now, &to).len(), 3);
        let some = now.taking(&to, |key| key == "term:Refunds");
        let left: Vec<String> = between(&some, &to).into_iter().map(|l| l.key).collect();
        assert_eq!(left, ["about", "term:Sales"]);
        assert_eq!(now.taking(&to, |_| true), to);
        assert_eq!(now.taking(&to, |_| false), now);
    }
}
