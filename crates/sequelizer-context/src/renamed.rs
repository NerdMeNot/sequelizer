//! A column a migration renamed. A database is described once for all
//! its environments, so while Staging says `tracking_number` Production
//! still says `tracking`, and what is known has one line for both: it is
//! kept under one name, with the others beside it (`also_named`), and
//! read on each environment under the name it has there ([`Names`]).
//! What is kept for it goes back under its own name ([`kept`]).
//!
//! Nothing is taken for renamed without a person: a column that is gone
//! and a new one of the same type, in the same place or named alike, are
//! asked about once ([`likely`]).

use std::collections::BTreeMap;

use crate::atlas::{Ledger, Source};
use crate::facts::{ColumnFacts, DatabaseFacts, Facts, fields};
use crate::fits::{Choice, Choices, Everywhere};
use crate::{Catalog, Name, Table};

/// A column's name as it is kept, and as this environment has it.
type Pair = (Box<str>, Box<str>);

fn has(table: &Table, column: &str) -> bool {
    table.columns.iter().any(|c| *c.name == *column)
}

/// The columns of `table` that go by another name here than they are
/// kept under.
fn pairs(facts: &Facts, table: &Table) -> Vec<Pair> {
    facts
        .columns
        .iter()
        .filter(|said| !has(table, &said.name))
        .filter_map(|said| {
            let here = said
                .also
                .iter()
                .find(|name| has(table, name) && facts.column(name).is_none())?;
            Some((said.name.clone(), here.clone()))
        })
        .collect()
}

/// `facts` as `table` names its columns here.
#[must_use]
pub fn here(facts: &Facts, table: &Table) -> Facts {
    pairs(facts, table)
        .iter()
        .fold(facts.clone(), |facts, (kept, here)| {
            facts.renamed(kept, here)
        })
}

/// `after`, said under an environment's own names, as it is kept: each
/// column under the name `before` has it by.
#[must_use]
pub fn kept(before: &Facts, after: &Facts) -> Facts {
    before
        .columns
        .iter()
        .filter(|said| after.column(&said.name).is_none())
        .filter_map(|said| {
            let here = said.also.iter().find(|name| after.column(name).is_some())?;
            Some((here, &said.name))
        })
        .fold(after.clone(), |facts, (here, kept)| {
            facts.renamed(here, kept)
        })
}

/// `facts` once a person has said that `now` is what `was` was: one line
/// with both names. What was said of `now` on its own gives way.
#[must_use]
pub fn joined(facts: &Facts, was: &str, now: &str) -> Facts {
    let mut others = facts.clone();
    others.columns.retain(|c| *c.name != *now);
    let mut after = others.renamed(now, was);
    if let Some(said) = after.columns.iter_mut().find(|c| *c.name == *was)
        && !said.also.iter().any(|name| **name == *now)
    {
        said.also.push(now.into());
    }
    let mut joins = Vec::new();
    for join in after.joins {
        let same = |j: &crate::facts::Join| {
            j.column == join.column && j.to == join.to && j.to_column == join.to_column
        };
        if !joins.iter().any(same) {
            joins.push(join);
        }
    }
    after.joins = joins;
    let mut keeps = Vec::new();
    for filter in after.leave_out {
        if !keeps
            .iter()
            .any(|f: &crate::facts::Filter| f.keep == filter.keep)
        {
            keeps.push(filter);
        }
    }
    after.leave_out = keeps;
    after
}

/// `sql` with the column `from` called `to`: whole names only, never
/// inside a quoted value.
#[must_use]
pub fn in_sql(sql: &str, from: &str, to: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let plain = to
        .chars()
        .all(|c| c.is_lowercase() || c == '_' || c.is_numeric())
        && !to.starts_with(char::is_numeric);
    let mut out = String::with_capacity(sql.len());
    // The quote it is inside, if any.
    let mut quote = None;
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        if part(c) {
            let end = rest.find(|c| !part(c)).unwrap_or(rest.len());
            let (word, after) = rest.split_at(end);
            match quote {
                Some('\'') => out.push_str(word),
                None if word == from && !plain => {
                    out.push('"');
                    out.push_str(to);
                    out.push('"');
                }
                _ => out.push_str(if word == from { to } else { word }),
            }
            rest = after;
            continue;
        }
        quote = match quote {
            None if c == '\'' || c == '"' => Some(c),
            Some(open) if open == c => None,
            as_it_was => as_it_was,
        };
        out.push(c);
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
    }
    out
}

/// A field's key ([`crate::facts::Field::key`]), or a choice's, with the
/// column `from` called `to`.
fn rekeyed(key: &str, from: &str, to: &str) -> String {
    match key.split_once(':') {
        Some(("leave-out", keep)) => format!("leave-out:{}", in_sql(keep, from, to)),
        Some((kind @ ("dropped" | "proposed"), rest)) => {
            format!("{kind}:{}", rekeyed(rest, from, to))
        }
        Some((
            kind @ ("means" | "unit" | "currency" | "time" | "code" | "personal" | "avoid" | "also"
            | "join" | "codes" | "joins" | "type"),
            rest,
        )) => match rest.strip_prefix(from) {
            Some(tail) if tail.is_empty() || tail.starts_with(':') => format!("{kind}:{to}{tail}"),
            _ => key.to_owned(),
        },
        _ => key.to_owned(),
    }
}

/// Every table's columns that go by another name on this environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// The columns kept under another name than the one here.
    lines: BTreeMap<Name, Vec<Pair>>,
    /// Every other name of a column, with the one it has here: what
    /// other tables and the terms may call it by.
    reach: BTreeMap<Name, Vec<Pair>>,
}

/// Every other name of `table`'s columns, with the one each has here.
fn reach(facts: &Facts, table: &Table) -> Vec<Pair> {
    facts
        .columns
        .iter()
        .filter(|said| !said.also.is_empty())
        .filter_map(|said| {
            let all = || std::iter::once(&said.name).chain(&said.also);
            let here = all().find(|name| has(table, name))?;
            Some(
                all()
                    .filter(|name| !has(table, name))
                    .map(|name| (name.clone(), here.clone())),
            )
        })
        .flatten()
        .collect()
}

impl Names {
    #[must_use]
    pub fn of(facts: &BTreeMap<Name, Facts>, catalog: &Catalog) -> Self {
        let of = |pairs: fn(&Facts, &Table) -> Vec<Pair>| {
            facts
                .iter()
                .filter_map(|(name, facts)| {
                    let pairs = pairs(facts, catalog.get(name)?);
                    // The map owns its names.
                    (!pairs.is_empty()).then(|| (name.clone(), pairs))
                })
                .collect()
        };
        Self {
            lines: of(pairs),
            reach: of(reach),
        }
    }

    /// The names of one table's columns.
    #[must_use]
    pub fn of_table(facts: &Facts, table: &Table) -> Self {
        let one = |pairs: Vec<Pair>| [(table.name.clone(), pairs)].into();
        Self {
            lines: one(pairs(facts, table)),
            reach: one(reach(facts, table)),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.reach.is_empty()
    }

    fn pairs(&self, table: &Name) -> &[Pair] {
        self.lines.get(table).map_or(&[], Vec::as_slice)
    }

    /// `table`'s `facts` under the names here.
    #[must_use]
    pub fn facts(&self, table: &Name, facts: &Facts) -> Facts {
        self.pairs(table)
            .iter()
            .fold(facts.clone(), |facts, (kept, here)| {
                facts.renamed(kept, here)
            })
    }

    /// `facts` with each join that reaches a renamed column reaching it
    /// by its name here.
    #[must_use]
    pub fn reached(&self, facts: &Facts) -> Facts {
        let mut facts = facts.clone();
        for join in &mut facts.joins {
            let pairs = self.reach.get(&join.to).into_iter().flatten();
            let pair = pairs.into_iter().find(|(kept, _)| *kept == join.to_column);
            if let Some((_, here)) = pair {
                join.to_column.clone_from(here);
            }
        }
        facts
    }

    /// The database's terms, where one names a renamed column's table.
    #[must_use]
    pub fn terms(&self, facts: &DatabaseFacts) -> DatabaseFacts {
        let mut facts = facts.clone();
        for (table, pairs) in &self.reach {
            for term in &mut facts.terms {
                if !crate::knowledge::names(&term.sql, &table.table) {
                    continue;
                }
                for (kept, here) in pairs {
                    term.sql = in_sql(&term.sql, kept, here).into();
                }
            }
        }
        facts
    }

    /// Where each fact came from, under the names here.
    #[must_use]
    pub fn ledger(&self, ledger: &Ledger) -> Ledger {
        ledger.rekeyed(|table, key| self.key(table, key))
    }

    fn key(&self, table: &Name, key: &str) -> String {
        self.pairs(table)
            .iter()
            .fold(key.to_owned(), |key, (kept, here)| {
                rekeyed(&key, kept, here)
            })
    }

    /// The key a line's choice is kept under, from its key here.
    #[must_use]
    pub fn kept_key(&self, table: &Name, key: &str) -> String {
        self.pairs(table)
            .iter()
            .fold(key.to_owned(), |key, (kept, here)| {
                rekeyed(&key, here, kept)
            })
    }

    /// What a person said of a line here, as it is kept.
    #[must_use]
    pub fn kept_choice(&self, table: &Name, choice: &Choice) -> Choice {
        self.pairs(table)
            .iter()
            .fold(choice.clone(), |choice, (kept, here)| {
                choice_renamed(choice, here, kept)
            })
    }

    /// What a person said of `table`'s lines, under the names here.
    #[must_use]
    pub fn choices(&self, table: &Name, choices: Choices) -> Choices {
        let pairs = self.pairs(table);
        choices
            .into_iter()
            .map(|(key, choice)| {
                let choice = pairs.iter().fold(choice, |choice, (kept, here)| {
                    choice_renamed(choice, kept, here)
                });
                (self.key(table, &key).into(), choice)
            })
            .collect()
    }

    /// Lets each environment's statistics be found by the names here.
    pub fn statistics(&self, everywhere: &mut Everywhere) {
        for tables in everywhere.values_mut() {
            for (table, pairs) in &self.reach {
                let Some(stats) = tables.get_mut(table) else {
                    continue;
                };
                for (kept, here) in pairs {
                    if !stats.contains_key(here)
                        && let Some(stat) = stats.remove(kept)
                    {
                        stats.insert(here.clone(), stat);
                    }
                }
            }
        }
    }
}

fn choice_renamed(choice: Choice, from: &str, to: &str) -> Choice {
    match choice {
        Choice::Here(facts) => Choice::Here(Box::new(facts.renamed(from, to))),
        other => other,
    }
}

/// The name `column` of `table` here goes by in `there`, the same table
/// on another environment, when that is another one.
#[must_use]
pub fn elsewhere<'t>(facts: &Facts, column: &str, there: &'t Table) -> Option<&'t str> {
    if has(there, column) {
        return None;
    }
    let said = facts
        .columns
        .iter()
        .find(|c| *c.name == *column || c.also.iter().any(|name| **name == *column))?;
    there
        .columns
        .iter()
        .find(|c| c.name == said.name || said.also.contains(&c.name))
        .map(|c| &*c.name)
}

/// A column that looks like one that is gone, renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Likely {
    /// What the line is kept under; the table doesn't have it here.
    pub was: Box<str>,
    /// The column here.
    pub now: Box<str>,
    /// Between the same columns; else it is only named alike.
    pub in_place: bool,
}

impl Likely {
    /// The key a person's "Different things" is kept under.
    #[must_use]
    pub fn key(&self) -> String {
        format!("apart:{}>{}", self.was, self.now)
    }

    #[must_use]
    pub const fn why(&self) -> &'static str {
        if self.in_place {
            "Same type and same place in the table."
        } else {
            "Same type and a similar name."
        }
    }
}

/// Whether each part of the shorter name starts, or is started by, a
/// part of the longer: `tracking` and `tracking_number`, `cust_id` and
/// `customer_id`.
fn alike(one: &str, other: &str) -> bool {
    let parts = |name: &str| -> Vec<String> {
        name.split('_')
            .filter(|part| !part.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let (one, other) = (parts(one), parts(other));
    let (few, many) = if one.len() <= other.len() {
        (one, other)
    } else {
        (other, one)
    };
    // `id` alone is in half of all names.
    few.iter().any(|part| part.len() > 2)
        && few.iter().all(|a| {
            many.iter()
                .any(|b| a.starts_with(b.as_str()) || b.starts_with(a.as_str()))
        })
}

/// The columns around `column` in `table` that `other` has too.
fn around<'t>(table: &'t Table, column: &str, other: &Table) -> Option<[Option<&'t str>; 2]> {
    let at = table.columns.iter().position(|c| *c.name == *column)?;
    let (before, after) = table.columns.split_at(at);
    let shared = |c: &&crate::Column| has(other, &c.name);
    Some([
        before.iter().rev().find(shared).map(|c| &*c.name),
        after.iter().skip(1).find(shared).map(|c| &*c.name),
    ])
}

/// The described columns `table` doesn't have here that look renamed.
/// `had` is the same table as other environments have it, and as it was
/// when it was described. Nothing is said of a column with two that fit
/// it equally, of one a person described on its own, or of a pair they
/// said are different things.
#[must_use]
pub fn likely(facts: &Facts, table: &Table, had: &[Table], ledger: &Ledger) -> Vec<Likely> {
    let name = &table.name;
    let theirs = |column: &str| {
        fields(facts).iter().any(|(field, _)| {
            field.column() == Some(column)
                && ledger
                    .mark(name, &field.key())
                    .is_none_or(|mark| mark.source != Source::Drafted)
        })
    };
    let gone = facts
        .columns
        .iter()
        .filter(|said| !said.is_empty() && !has(table, &said.name));
    let found: Vec<Likely> = gone
        .filter_map(|said| {
            let old = had.iter().find(|old| has(old, &said.name))?;
            let was = old.columns.iter().find(|c| c.name == said.name)?;
            let place = around(old, &said.name, table)?;
            let fits = table.columns.iter().filter(|c| {
                c.type_name == was.type_name
                    && !had.iter().any(|t| has(t, &said.name) && has(t, &c.name))
                    && !facts.columns.iter().any(|f| f.also.contains(&c.name))
                    && !theirs(&c.name)
            });
            let mut ranked: Vec<(u8, Likely)> = fits
                .filter_map(|c| {
                    let in_place = around(table, &c.name, old) == Some(place);
                    let rank = u8::from(in_place) * 2 + u8::from(alike(&said.name, &c.name));
                    (rank > 0).then(|| {
                        let likely = Likely {
                            was: said.name.clone(),
                            now: c.name.clone(),
                            in_place,
                        };
                        (rank, likely)
                    })
                })
                .filter(|(_, likely)| ledger.mark(name, &likely.key()).is_none())
                .collect();
            ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
            let second = ranked.get(1).map(|(rank, _)| *rank);
            let (rank, best) = ranked.into_iter().next()?;
            (second != Some(rank)).then_some(best)
        })
        .collect();
    let times = |now: &str| found.iter().filter(|l| *l.now == *now).count();
    found
        .iter()
        .filter(|likely| times(&likely.now) == 1)
        .cloned()
        .collect()
}

/// `facts` (as they are here) with every column of `table` that is, or
/// looks like, a personal one or one not to be read marked as that too:
/// a new name never uncovers what the old one protected, asked or not.
#[must_use]
pub fn guarded(facts: &Facts, table: &Table, likely: &[Likely]) -> Facts {
    let mut out = facts.clone();
    for said in facts.columns.iter().filter(|c| c.personal || c.avoid) {
        let looks = likely.iter().filter(|l| l.was == said.name).map(|l| &l.now);
        for name in said.also.iter().chain(looks) {
            if *name == said.name || !has(table, name) {
                continue;
            }
            if let Some(column) = out.columns.iter_mut().find(|c| c.name == *name) {
                column.personal |= said.personal;
                column.avoid |= said.avoid;
            } else {
                out.columns.push(ColumnFacts {
                    personal: said.personal,
                    avoid: said.avoid,
                    ..ColumnFacts::named(name)
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::Column;
    use crate::atlas::Mark;
    use crate::facts::{changes, read_table, undone};

    fn shipments(columns: &[(&str, &str)]) -> Table {
        let columns = columns
            .iter()
            .map(|(name, type_name)| Column::new(name, type_name))
            .collect();
        Table::new(Name::new("sales", "shipments"), columns)
    }

    const OLD: [(&str, &str); 4] = [
        ("id", "bigint"),
        ("carrier", "text"),
        ("tracking", "text"),
        ("sent_at", "date"),
    ];

    fn described() -> Facts {
        read_table(
            "leave_out:\n  - keep: \"tracking <> 'tracking'\"\n    why: \"Tests\"\n\
             columns:\n  tracking:\n    means: \"The carrier's number for the box\"\n    personal: yes\n",
        )
        .unwrap()
    }

    fn new() -> Table {
        shipments(&[
            ("id", "bigint"),
            ("carrier", "text"),
            ("tracking_number", "text"),
            ("sent_at", "date"),
        ])
    }

    fn asked(table: &Table, ledger: &Ledger) -> Vec<Likely> {
        likely(&described(), table, &[shipments(&OLD)], ledger)
    }

    #[test]
    fn a_column_of_the_same_type_and_place_is_asked_about_once() {
        let found = asked(&new(), &Ledger::default());
        assert_eq!(found.len(), 1);
        assert_eq!(
            (&*found[0].now, found[0].in_place),
            ("tracking_number", true)
        );
        let mut ledger = Ledger::default();
        let said = Mark::new(Source::Told, SystemTime::now());
        ledger.mark_fact(new().name, &found[0].key(), said);
        assert_eq!(asked(&new(), &ledger), []);
    }

    #[test]
    fn added_at_the_end_a_similar_name_is_enough_and_another_type_never_is() {
        let end = |name, type_name| {
            shipments(&[OLD[0], OLD[1], OLD[3], ("note", "text"), (name, type_name)])
        };
        let found = asked(&end("tracking_no", "text"), &Ledger::default());
        assert_eq!(found.len(), 1);
        assert!(!found[0].in_place);
        assert_eq!(asked(&end("tracking_no", "bigint"), &Ledger::default()), []);
        assert_eq!(asked(&end("colour", "text"), &Ledger::default()), []);
    }

    #[test]
    fn two_that_fit_as_well_are_not_guessed_between() {
        let two = shipments(&[OLD[0], OLD[1], ("colour", "text"), ("size", "text"), OLD[3]]);
        assert_eq!(asked(&two, &Ledger::default()), []);
    }

    #[test]
    fn a_column_the_person_described_on_its_own_is_another_thing() {
        let mut facts = described();
        let said = read_table("columns:\n  tracking_number:\n    means: \"Ours\"\n").unwrap();
        facts.columns.extend(said.columns);
        let had = [shipments(&OLD)];
        assert_eq!(likely(&facts, &new(), &had, &Ledger::default()), []);
        // The AI's own words for it aren't the person's.
        let mut ledger = Ledger::default();
        let mark = Mark::new(Source::Drafted, SystemTime::now());
        ledger.mark_fact(new().name, "means:tracking_number", mark);
        assert_eq!(likely(&facts, &new(), &had, &ledger).len(), 1);
    }

    #[test]
    fn one_line_is_read_by_each_environments_name_and_kept_under_one() {
        let both = joined(&described(), "tracking", "tracking_number");
        let said = changes(&described(), &both);
        assert_eq!(said.len(), 1, "one thing to undo: {said:?}");
        assert_eq!(read_table(&both.to_yaml()).unwrap(), both);
        assert_eq!(undone(&both, &described(), &both), described());

        let there = here(&both, &new());
        assert_eq!(&*there.leave_out[0].keep, "tracking_number <> 'tracking'");
        assert!(there.column("tracking_number").unwrap().personal);
        assert_eq!(here(&both, &shipments(&OLD)), both);
        assert_eq!(kept(&both, &there), both);

        let names = Names::of(
            &[(new().name, both.clone())].into(),
            &Catalog::new(vec![new()]),
        );
        assert_eq!(names.facts(&new().name, &both), there);
        let key = names.kept_key(&new().name, "leave-out:tracking_number <> 'x'");
        assert_eq!(key, "leave-out:tracking <> 'x'");
        assert_eq!(
            names.kept_key(&new().name, "unit:tracking_number_2"),
            "unit:tracking_number_2"
        );
        assert_eq!(
            elsewhere(&there, "tracking_number", &shipments(&OLD)),
            Some("tracking")
        );
    }

    #[test]
    fn what_was_personal_stays_so_before_anyone_is_asked() {
        let found = asked(&new(), &Ledger::default());
        let guarded = guarded(&described(), &new(), &found);
        assert!(guarded.column("tracking_number").unwrap().personal);
    }

    #[test]
    fn sql_changes_names_and_never_values() {
        assert_eq!(
            in_sql("t.a = 'a' AND \"a\" > a_b", "a", "b"),
            "t.b = 'a' AND \"b\" > a_b"
        );
        assert_eq!(in_sql("a > 1", "a", "Order"), "\"Order\" > 1");
    }
}
