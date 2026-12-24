//! "The data says otherwise": what a person says of a table, held against
//! the rows before it is kept. Only strong evidence counts ([`refutes`]):
//! decimals in what is said to be cents, a rule that would leave out most
//! of the rows, "one row per order" where orders repeat, a join most
//! values don't follow, a code said to mean cancelled whose rows were
//! never cancelled. What can't be read or can't be told is kept as said.
//! The reads are the driver's, bounded, as the AI's read-only session.

use std::collections::BTreeSet;

use crate::atlas::{Probe, Seen, count, merged, number, only};
use crate::facts::{Facts, Field, FieldChange, Unit, apply, changes};
use crate::fits::{self, Keep};
use crate::{Name, Table};

/// Fewer rows than this say nothing of what a code means.
const ENOUGH: u64 = 20;

/// Something said, and the read that could speak against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub field: Field,
    pub probe: Probe,
}

/// What a person said that the data speaks against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Objection {
    pub table: Name,
    /// What isn't kept because of it.
    pub fields: Vec<Field>,
    /// The key it is kept under for one environment alone
    /// ([`fits::Choices`]).
    pub key: Box<str>,
    /// What was said: "status 7 means cancelled".
    pub line: Box<str>,
    /// What the rows say, a sentence each.
    pub why: Vec<Box<str>>,
    /// What was said, as facts.
    pub mine: Facts,
}

/// The reads that could speak against what `after` newly says of `table`.
/// Personal columns are never read.
#[must_use]
pub fn looks(table: &Table, before: &Facts, after: &Facts) -> Vec<Look> {
    let readable = |column: &str| {
        table.columns.iter().any(|c| *c.name == *column)
            && !after.column(column).is_some_and(|c| c.personal)
    };
    changes(before, after)
        .into_iter()
        .filter(|change| change.after.is_some())
        .filter_map(|change| {
            let new = change.before.is_none();
            let probe = match &change.field {
                Field::Unit(column) if readable(column) => {
                    let checks = matches!(
                        after.column(column)?.unit?,
                        Unit::Cents | Unit::Count | Unit::Percent | Unit::Fraction
                    );
                    checks.then(|| Probe::Range {
                        column: column.clone(),
                    })
                }
                Field::Per if after.per.iter().all(|c| readable(c)) => Some(Probe::Repeats {
                    columns: after.per.clone(),
                }),
                Field::LeaveOut(keep) if new => {
                    let keep = Keep::read(keep).filter(|keep| readable(keep.column))?;
                    Some(Probe::LeftOut {
                        column: keep.column.into(),
                        values: keep.values.into_iter().map(Into::into).collect(),
                        leaves_out: keep.leaves_out,
                        sample: crate::ask::overview::sample(table),
                    })
                }
                Field::Join(column, to, to_column) if new && readable(column) => {
                    Some(Probe::Matches {
                        column: column.clone(),
                        to: to.clone(),
                        to_column: to_column.clone(),
                    })
                }
                Field::Code(column, value) if readable(column) => {
                    let stages = Stages::of(&change);
                    let times: Vec<Box<str>> = table
                        .columns
                        .iter()
                        .filter(|c| fits::is_time(&c.type_name) && readable(&c.name))
                        .filter(|c| stages.concern(after, &c.name))
                        .map(|c| c.name.clone())
                        .collect();
                    (!times.is_empty()).then(|| Probe::Filled {
                        column: column.clone(),
                        value: value.clone(),
                        times,
                    })
                }
                _ => None,
            }?;
            Some(Look {
                field: change.field,
                probe,
            })
        })
        .collect()
}

/// What `seen` says against what `look` was read for, a sentence each;
/// nothing where it bears it out or can't tell.
#[must_use]
pub fn refutes(look: &Look, before: &Facts, after: &Facts, seen: &Seen) -> Vec<Box<str>> {
    let said = match (&look.probe, seen) {
        (
            Probe::Range { column },
            Seen::Range {
                rows,
                fractional,
                min: Some(min),
                max: Some(max),
            },
        ) => {
            let between = || format!("Its values go from {} to {}.", number(*min), number(*max));
            match after.column(column).and_then(|c| c.unit) {
                Some(Unit::Cents | Unit::Count) if *fractional > 0 => Some(format!(
                    "{} of the {} values looked at have decimals.",
                    count(*fractional),
                    count(*rows)
                )),
                Some(Unit::Count) if *min < 0.0 => Some(between()),
                Some(Unit::Percent) if *min < 0.0 || *max > 100.0 => Some(between()),
                Some(Unit::Fraction) if *min < 0.0 || *max > 1.0 => Some(between()),
                _ => None,
            }
        }
        (Probe::LeftOut { sample, .. }, Seen::LeftOut { rows, dropped }) => {
            let most = *rows > 0 && dropped.saturating_mul(2) > *rows;
            most.then(|| {
                if dropped == rows {
                    "It would leave out every row.".to_owned()
                } else if sample.is_some() {
                    let share = dropped.saturating_mul(100) / rows;
                    format!("It would leave out about {share}% of the rows.")
                } else {
                    format!(
                        "It would leave out {} of the {} rows.",
                        count(*dropped),
                        count(*rows)
                    )
                }
            })
        }
        // A stray copy or two is a slip in the data, not in the words.
        (Probe::Repeats { columns }, Seen::Repeats { rows, distinct })
            if distinct.saturating_mul(100) < rows.saturating_mul(99) =>
        {
            Some(format!(
                "The {} rows looked at have {} different {}.",
                count(*rows),
                count(*distinct),
                columns.join(", ")
            ))
        }
        (Probe::Matches { to, to_column, .. }, Seen::Matches { checked, missing })
            if missing.saturating_mul(2) > *checked =>
        {
            Some(format!(
                "{} of the {} values looked at aren't in {to}.{to_column}.",
                count(*missing),
                count(*checked)
            ))
        }
        (
            Probe::Filled {
                column,
                value,
                times,
            },
            Seen::Filled { rows, filled },
        ) if *rows >= ENOUGH => {
            let change = changes(before, after)
                .into_iter()
                .find(|change| change.field == look.field);
            let filled: Vec<(&str, u64)> = times
                .iter()
                .map(|t| &**t)
                .zip(filled.iter().copied())
                .collect();
            return change.map_or_else(Vec::new, |change| {
                Stages::of(&change).refuted(after, (column, value), *rows, &filled)
            });
        }
        _ => None,
    };
    said.map(Into::into).into_iter().collect()
}

/// The objections to what `after` newly says, from what each read said
/// against it: those of one line together.
#[must_use]
pub fn objections(
    table: &Name,
    (before, after): (&Facts, &Facts),
    found: Vec<(Field, Vec<Box<str>>)>,
) -> Vec<Objection> {
    let changed = changes(before, after);
    let mut all: Vec<Objection> = Vec::new();
    for (field, why) in found {
        let Some((key, change)) = fits::key_of(&field)
            .zip(changed.iter().find(|c| c.field == field))
            .filter(|_| !why.is_empty())
        else {
            continue;
        };
        let line = says(change, after);
        // An amount's currency goes with its unit.
        let with = match &field {
            Field::Unit(column) => changed
                .iter()
                .map(|c| &c.field)
                .find(|f| matches!(f, Field::Currency(c) if c == column))
                .cloned(),
            _ => None,
        };
        if let Some(same) = all.iter_mut().find(|o| *o.key == *key) {
            same.line = format!("{}, {line}", same.line).into();
            same.why.extend(why);
            same.fields.push(field);
            continue;
        }
        let mine = fits::fields_of(&key, after)
            .iter()
            .chain(&with)
            .fold(Facts::default(), |facts, field| {
                merged(&facts, &only(after, field))
            });
        all.push(Objection {
            table: table.clone(),
            fields: std::iter::once(field).chain(with).collect(),
            key: key.into(),
            line: line.into(),
            why,
            mine,
        });
    }
    all
}

/// `after`, but for the fields `held` back: those stay as `before` has
/// them.
#[must_use]
pub fn kept(before: &Facts, after: &Facts, held: &[Field]) -> Facts {
    let flags: Vec<bool> = changes(before, after)
        .iter()
        .map(|change| !held.contains(&change.field))
        .collect();
    apply(before, after, &flags)
}

/// A line newly said, as a sentence's words: "status 7 means
/// cancelled".
#[must_use]
pub fn says(change: &FieldChange, facts: &Facts) -> String {
    let now = change.after.as_deref().unwrap_or_default();
    match &change.field {
        Field::Code(column, value) => format!("{column} {value} means {now}"),
        Field::LeaveOut(keep) => format!("only rows with {keep} count"),
        Field::Per => format!("there is one row per {}", facts.per.join(", ")),
        Field::Join(column, to, to_column) => format!("{column} points to {to}.{to_column}"),
        Field::Unit(column) => match facts.column(column).and_then(|c| c.unit) {
            Some(Unit::Percent) => format!("{column} is a percentage"),
            Some(Unit::Fraction) => format!("{column} is a share, 0 to 1"),
            Some(Unit::Count) => format!("{column} is a count"),
            _ => format!("{column} is in {now}"),
        },
        field => format!("{}, {now}", field.label()),
    }
}

/// What `instead` says on one environment that `facts` doesn't:
/// "status 7 means cancelled".
#[must_use]
pub fn said_instead(facts: &Facts, key: &str, instead: &Facts) -> String {
    let used = fits::instead(facts, key, instead);
    let lines: Vec<String> = changes(facts, &used)
        .iter()
        .filter(|change| change.after.is_some())
        .filter(|change| !matches!(change.field, Field::Currency(_)))
        .map(|change| says(change, &used))
        .collect();
    lines.join(", ")
}

/// The stages a code's meaning names, now and as it was.
struct Stages {
    now: BTreeSet<String>,
    was: BTreeSet<String>,
}

/// Words that say a stage isn't reached: "not paid yet" has no paid date.
const NOT_YET: [&str; 28] = [
    "not",
    "never",
    "no",
    "yet",
    "until",
    "before",
    "awaiting",
    "waiting",
    "wait",
    "pending",
    "due",
    "ready",
    "failed",
    "refused",
    "declined",
    "to",
    "for",
    "without",
    "partly",
    "partially",
    "soon",
    "will",
    "should",
    "expected",
    "asked",
    "requested",
    "unpaid",
    "or",
];
/// Words, as stems, that say a thing didn't go through.
const UNDONE: [&str; 14] = [
    "cancel", "refus", "reject", "fail", "declin", "void", "draft", "delet", "abandon", "expir",
    "open", "start", "pend", "wait",
];
/// Parts of a time column's name that name no stage.
const PLAIN: [&str; 12] = [
    "at", "on", "date", "time", "ts", "when", "last", "first", "is", "was", "utc", "day",
];

/// A word as what it is about: "cancelled", "canceled" and "cancel" are
/// one, as are "paid" and "payment".
fn stem(word: &str) -> String {
    let lower = word.to_lowercase();
    let known = match &*lower {
        "paid" | "pays" | "payment" | "payments" => Some("pay"),
        "sent" => Some("send"),
        _ => None,
    };
    if let Some(known) = known {
        return known.to_owned();
    }
    let bare = ["ing", "ed", "es", "e", "s"]
        .iter()
        .find_map(|end| lower.strip_suffix(end))
        .filter(|bare| bare.chars().count() >= 3)
        .unwrap_or(&lower);
    let mut letters = bare.chars().rev();
    match (letters.next(), letters.next()) {
        // "shipp" and "cancell", not "less".
        (Some(a), Some(b)) if a == b && a != 's' && bare != lower => {
            bare.chars().take(bare.chars().count() - 1).collect()
        }
        _ => bare.to_owned(),
    }
}

fn stems(words: &str) -> BTreeSet<String> {
    words
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3)
        .map(stem)
        .collect()
}

impl Stages {
    fn of(change: &FieldChange) -> Self {
        let read = |words: Option<&String>| {
            let words = words.map_or("", String::as_str);
            let unsure = words
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| NOT_YET.contains(&word));
            if unsure {
                BTreeSet::new()
            } else {
                stems(words)
            }
        };
        Self {
            now: read(change.after.as_ref()),
            was: read(change.before.as_ref()),
        }
    }

    /// Whether `column`'s own name says one of `stages`.
    fn names(stages: &BTreeSet<String>, column: &str) -> bool {
        column
            .split('_')
            .filter(|part| !PLAIN.contains(part))
            .any(|part| stages.contains(&stem(part)))
    }

    /// Whether what `column` is known to mean says one of `stages`.
    fn meant(stages: &BTreeSet<String>, facts: &Facts, column: &str) -> bool {
        facts
            .column(column)
            .and_then(|c| c.means.as_ref())
            .is_some_and(|means| !stems(means.as_str()).is_disjoint(stages))
    }

    /// Whether it went through before, and is now said not to have.
    fn undone(&self) -> bool {
        let says = |stages: &BTreeSet<String>| UNDONE.iter().any(|word| stages.contains(*word));
        says(&self.now) && !says(&self.was)
    }

    /// Whether a time column could speak against the change.
    fn concern(&self, facts: &Facts, column: &str) -> bool {
        Self::names(&self.now, column)
            || (self.undone()
                && (Self::names(&self.was, column) || Self::meant(&self.was, facts, column)))
    }

    /// What the times filled in on a code's rows say against it.
    fn refuted(
        &self,
        facts: &Facts,
        (column, value): (&str, &str),
        rows: u64,
        filled: &[(&str, u64)],
    ) -> Vec<Box<str>> {
        let all = count(rows);
        let (own, others): (Vec<_>, Vec<_>) = filled
            .iter()
            .partition(|(time, _)| Self::names(&self.now, time));
        // Its own date is there: the words hold.
        if own.iter().any(|(_, n)| n.saturating_mul(50) > rows) {
            return Vec::new();
        }
        let empty = own.into_iter().map(|(time, n)| {
            if n == 0 {
                format!("None of the {all} rows with {column} {value} has a {time}.")
            } else {
                format!(
                    "Only {} of the {all} rows with {column} {value} have a {time}.",
                    count(n)
                )
            }
        });
        let done = others
            .into_iter()
            .filter(|(time, _)| {
                self.undone()
                    && (Self::names(&self.was, time) || Self::meant(&self.was, facts, time))
            })
            .filter(|(_, n)| n.saturating_mul(50) >= rows.saturating_mul(49))
            .map(|(time, n)| {
                if n == rows {
                    format!("All {all} rows with {column} {value} have a {time}.")
                } else {
                    format!(
                        "{} of the {all} rows with {column} {value} have a {time}.",
                        count(n)
                    )
                }
            });
        empty.chain(done).map(Into::into).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Column;
    use crate::facts::read_table;

    fn table() -> Table {
        Table::new(
            Name::new("sales", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("order_id", "bigint"),
                Column::new("amount", "numeric(10,2)"),
                Column::new("status", "smallint"),
                Column::new("refunded_at", "timestamp with time zone"),
                Column::new("cancelled_at", "timestamp with time zone"),
                Column::new("email", "text"),
            ],
        )
    }

    const NOTHING: [&str; 0] = [];

    const BEFORE: &str = "columns:\n  amount:\n    means: \"Paid back\"\n  status:\n    means: \"How far\"\n    codes:\n      \"1\": \"asked\"\n      \"7\": \"paid\"\n  refunded_at:\n    means: \"When it was paid back\"\n  email:\n    means: \"Where it goes\"\n    personal: yes\n";

    fn before() -> Facts {
        read_table(BEFORE).unwrap()
    }

    /// What was read for `after`, and what `seen` says against it.
    fn against(after: &Facts, seen: &Seen) -> Vec<String> {
        let looks = looks(&table(), &before(), after);
        let look = looks.first().unwrap();
        let why = refutes(look, &before(), after, seen);
        why.iter().map(ToString::to_string).collect()
    }

    fn with(from: &str, to: &str) -> Facts {
        assert!(BEFORE.contains(from));
        read_table(&BEFORE.replace(from, to)).unwrap()
    }

    #[test]
    fn a_code_is_held_against_the_dates_its_rows_have() {
        let cancelled = with("\"7\": \"paid\"", "\"7\": \"cancelled\"");
        let looks = looks(&table(), &before(), &cancelled);
        assert_eq!(
            looks.first().unwrap().probe,
            Probe::Filled {
                column: "status".into(),
                value: "7".into(),
                times: vec!["refunded_at".into(), "cancelled_at".into()],
            }
        );
        let filled = |rows, filled: &[u64]| Seen::Filled {
            rows,
            filled: filled.to_vec(),
        };
        assert_eq!(
            against(&cancelled, &filled(19_204, &[19_204, 0])),
            [
                "None of the 19,204 rows with status 7 has a cancelled_at.",
                "All 19,204 rows with status 7 have a refunded_at."
            ]
        );
        // Paid once and cancelled since: its own date is there.
        assert_eq!(against(&cancelled, &filled(900, &[900, 900])), NOTHING);
        assert!(
            against(&cancelled, &filled(3, &[3, 0])).is_empty(),
            "too few"
        );
    }

    #[test]
    fn words_that_only_say_it_another_way_ask_for_nothing() {
        for words in ["settled", "sent back to the customer", "not cancelled yet"] {
            let after = with("\"7\": \"paid\"", &format!("\"7\": \"{words}\""));
            assert_eq!(looks(&table(), &before(), &after), [], "{words}");
        }
        assert_eq!(looks(&table(), &before(), &before()), []);
    }

    #[test]
    fn a_rule_is_held_against_how_many_rows_it_drops() {
        let after = read_table(&format!(
            "leave_out:\n  - keep: \"status <> 7\"\n    why: \"Tests\"\n{BEFORE}"
        ))
        .unwrap();
        let dropped = |rows, dropped| Seen::LeftOut { rows, dropped };
        assert_eq!(
            against(&after, &dropped(21_000, 19_204)),
            ["It would leave out 19,204 of the 21,000 rows."]
        );
        assert_eq!(
            against(&after, &dropped(40, 40)),
            ["It would leave out every row."]
        );
        assert_eq!(against(&after, &dropped(21_000, 1_900)), NOTHING);
        assert_eq!(against(&after, &dropped(0, 0)), NOTHING);
        // On a sample, only the share is known.
        let mut big = table();
        big.row_estimate = Some(40_000_000);
        let looks = looks(&big, &before(), &after);
        let why = refutes(looks.first().unwrap(), &before(), &after, &dropped(100, 91));
        assert_eq!(*why[0], *"It would leave out about 91% of the rows.");
    }

    #[test]
    fn units_rows_and_joins_are_held_against_the_values() {
        let cents = with("\"Paid back\"\n", "\"Paid back\"\n    unit: cents\n");
        let range = |fractional| Seen::Range {
            rows: 100,
            fractional,
            min: Some(1.5),
            max: Some(90.0),
        };
        assert_eq!(
            against(&cents, &range(97)),
            ["97 of the 100 values looked at have decimals."]
        );
        assert_eq!(against(&cents, &range(0)), NOTHING);

        let per = read_table(&format!("per: [order_id]\n{BEFORE}")).unwrap();
        let repeats = |distinct| Seen::Repeats {
            rows: 1_000,
            distinct,
        };
        assert_eq!(
            against(&per, &repeats(880)),
            ["The 1,000 rows looked at have 880 different order_id."]
        );
        assert_eq!(against(&per, &repeats(998)), NOTHING);

        let join = read_table(&format!(
            "{BEFORE}joins:\n  - column: order_id\n    to: sales.orders.id\n"
        ))
        .unwrap();
        let missing = |missing| Seen::Matches {
            checked: 1_000,
            missing,
        };
        assert_eq!(
            against(&join, &missing(990)),
            ["990 of the 1,000 values looked at aren't in sales.orders.id."]
        );
        assert_eq!(against(&join, &missing(40)), NOTHING);
    }

    #[test]
    fn a_personal_column_is_never_read_for_it() {
        let after = read_table(&format!(
            "per: [email]\nleave_out:\n  - keep: \"email <> 'x'\"\n    why: \"Tests\"\n{BEFORE}"
        ))
        .unwrap();
        assert_eq!(looks(&table(), &before(), &after), []);
    }

    /// Only what the data speaks against is held back, and it can be kept
    /// for one environment without touching the line all of them share.
    #[test]
    fn the_rest_of_a_sentence_is_kept_and_the_line_can_be_kept_here_alone() {
        let after = read_table(
            &BEFORE
                .replace("\"7\": \"paid\"", "\"7\": \"cancelled\"")
                .replace("\"1\": \"asked\"", "\"1\": \"asked for\""),
        )
        .unwrap();
        let seven = Field::Code("status".into(), "7".into());
        let found = vec![(
            seven.clone(),
            vec!["All of them have a refunded_at.".into()],
        )];
        let all = objections(&table().name, (&before(), &after), found);
        let [objection] = &*all else {
            panic!("{all:?}")
        };
        assert_eq!(
            (&*objection.key, &*objection.line, &*objection.fields),
            ("codes:status", "status 7 means cancelled", &[seven][..])
        );
        let kept = kept(&before(), &after, &objection.fields);
        let codes = |facts: &Facts| -> Vec<String> {
            let codes = &facts.column("status").unwrap().codes;
            codes.iter().map(|c| c.means.to_string()).collect()
        };
        assert_eq!(codes(&kept), ["asked for", "paid"]);
        let here = fits::instead(&kept, &objection.key, &objection.mine);
        assert_eq!(codes(&here), ["asked for", "cancelled"]);
        assert_eq!(
            said_instead(&kept, &objection.key, &objection.mine),
            "status 7 means cancelled"
        );
    }

    #[test]
    fn a_word_is_known_by_its_stem() {
        for (one, other) in [
            ("cancelled", "canceled"),
            ("paid", "payment"),
            ("shipped", "ships"),
            ("approved", "approve"),
        ] {
            assert_eq!(stem(one), stem(other), "{one}");
        }
        assert_ne!(stem("paid"), stem("placed"));
    }
}
