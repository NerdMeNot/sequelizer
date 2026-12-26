//! Importing a file's records, so one bad row never stops the others and
//! each says what was wrong with it, in few trips.
//!
//! Records go in many to a statement, all inside one transaction of the
//! server's. Where one of them breaks a rule the server undoes that
//! statement alone, and its records are sent again one by one, to learn
//! which. A check does all of it and rolls back.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};

use rusqlite::types::Value;
use sequelizer_engine::import::{Imported, Plan, Progress, Record, Source};
use sequelizer_sqlite::import::{
    Rule, Tally, against, create_sql, insert_sql, kept, key_of, met_before, places, updates,
};
use sequelizer_sqlite::sql::name;
use sequelizer_sqlite::{Error, Result};

use crate::line::Whose;
use crate::wire::{Gave, Step, When, garbled};
use crate::{Turso, step};

/// Values in one statement: the most `SQLite` takes is 32,766.
const VALUES: usize = 30_000;

/// Records in one statement.
const TOGETHER: usize = 1_000;

/// A record on its way, its values as its columns keep them.
struct Sent<'r> {
    at: u64,
    record: &'r Record,
    values: Vec<Value>,
}

/// What an import has met so far.
struct State<'p> {
    plan: &'p Plan<'p>,
    tally: Tally,
    /// The keys met in the file, each as two hashes: text of any length
    /// takes 16 bytes.
    met: HashSet<(u64, u64)>,
    sent: u64,
}

impl Turso {
    /// Imports `source`'s records as `plan` says, telling `progress` how
    /// far it has got; it stops, leaving nothing, once that says `false`.
    /// Without `commit` it is only checked.
    pub fn import(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
        commit: bool,
    ) -> Result<Imported> {
        if self.transaction().is_open() {
            return Ok(Imported::InTransaction);
        }
        self.server().one("BEGIN IMMEDIATE")?;
        let imported = self.import_each(plan, source, progress);
        if commit && matches!(imported, Ok(Imported::Done(_))) {
            let kept = self.server().one("COMMIT");
            self.undo();
            kept?;
        } else {
            self.undo();
        }
        imported
    }

    fn undo(&self) {
        if self.transaction().is_open() {
            // The server does it by itself soon after, were this to fail.
            self.server().one("ROLLBACK").ok();
        }
    }

    fn import_each(
        &self,
        plan: &Plan<'_>,
        source: &mut Source<'_>,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<Imported> {
        if plan.create {
            self.server().one(&create_sql(plan))?;
        }
        let mut state = State {
            plan,
            tally: Tally::default(),
            met: HashSet::new(),
            sent: 0,
        };
        let together = (VALUES / plan.columns.len().max(1)).clamp(1, TOGETHER);
        while let Some(batch) = source() {
            let records = match batch {
                Ok(records) => records,
                Err(why) => return Ok(Imported::Unreadable(why)),
            };
            for records in records.chunks(together) {
                self.put(&mut state, records)?;
                if !progress(Progress::Sent(state.sent)) {
                    return Ok(Imported::Stopped);
                }
            }
        }
        let done = state.sent;
        if !progress(Progress::Tried { done, of: done }) {
            return Ok(Imported::Stopped);
        }
        Ok(Imported::Done(state.tally.done()))
    }

    /// Some records in, or set aside with why. An error is one that ends
    /// the whole import.
    fn put(&self, state: &mut State<'_>, records: &[Record]) -> Result<()> {
        let good = state.good(records);
        if good.is_empty() {
            return Ok(());
        }
        let plan = state.plan;
        let count = u64::try_from(good.len()).unwrap_or(u64::MAX);
        let there = there_sql(plan, good.len());
        let insert = insert_sql(plan, good.len());
        let all = Step {
            sql: &insert,
            args: good.iter().flat_map(|sent| &sent.values).cloned().collect(),
            when: When::Always,
        };
        let mut did = self.asked(&[there_step(plan, &there, &good), all])?;
        let updated = found(&step(&mut did)?);
        match step(&mut did) {
            Ok(_) => {
                state.tally.report.updated += updated;
                state.tally.report.inserted += count.saturating_sub(updated);
                Ok(())
            }
            Err(error) if Rule::said(&error.to_string()).is_some() => self.put_apart(state, &good),
            Err(error) => Err(error),
        }
    }

    /// The same, a statement a record.
    fn put_apart(&self, state: &mut State<'_>, good: &[Sent<'_>]) -> Result<()> {
        let plan = state.plan;
        let there = there_sql(plan, 1);
        let insert = insert_sql(plan, 1);
        let steps: Vec<Step<'_>> = good
            .iter()
            .flat_map(|sent| {
                [
                    there_step(plan, &there, std::slice::from_ref(sent)),
                    Step {
                        sql: &insert,
                        // Sent a second time, with a statement of its own.
                        args: sent.values.clone(),
                        when: When::Always,
                    },
                ]
            })
            .collect();
        let mut did = self.asked(&steps)?;
        for sent in good {
            let updated = found(&step(&mut did)?);
            match step(&mut did) {
                Ok(_) => {
                    state.tally.report.updated += updated;
                    state.tally.report.inserted += 1 - updated.min(1);
                }
                Err(error) => {
                    let message = error.to_string();
                    let Some(rule) = Rule::said(&message) else {
                        return Err(error);
                    };
                    let why = against(plan, sent.record, rule, &message);
                    state.tally.refuse(sent.at, why);
                }
            }
        }
        Ok(())
    }

    /// Runs steps inside the import's transaction.
    fn asked(&self, steps: &[Step<'_>]) -> Result<std::vec::IntoIter<Option<Result<Gave>>>> {
        let did = self.server().together(steps, Whose::Theirs, None)?;
        if !self.transaction().is_open() {
            return Err(Error::Unexpected(
                "the table undoes everything where a row breaks its rules, so nothing was imported"
                    .into(),
            ));
        }
        Ok(did.ok_or_else(garbled)?.into_iter())
    }
}

impl State<'_> {
    /// The records that may go in, the others set aside.
    fn good<'r>(&mut self, records: &'r [Record]) -> Vec<Sent<'r>> {
        let mut good = Vec::with_capacity(records.len());
        for record in records {
            let at = self.sent;
            self.sent += 1;
            let values = match kept(self.plan, record) {
                Ok(values) => values,
                Err(rejected) => {
                    self.tally.refuse(at, rejected);
                    continue;
                }
            };
            if updates(self.plan) && !self.met.insert(hashed(&key_of(self.plan, &values))) {
                self.tally.refuse(at, met_before(self.plan, record));
                continue;
            }
            good.push(Sent { at, record, values });
        }
        good
    }
}

/// Every value apart from the next, whatever is in it.
fn hashed(key: &[&Value]) -> (u64, u64) {
    let text = format!("{key:?}");
    let of = |start: u8| {
        let mut hasher = DefaultHasher::new();
        start.hash(&mut hasher);
        text.hash(&mut hasher);
        hasher.finish()
    };
    (of(0), of(1))
}

/// Counts the rows there already with the keys of `records` records.
fn there_sql(plan: &Plan<'_>, records: usize) -> String {
    if !updates(plan) {
        return "SELECT 0".to_owned();
    }
    let key: Vec<String> = plan.key.iter().map(|column| name(column)).collect();
    format!(
        "SELECT count(*) FROM {} WHERE ({}) IN (VALUES {})",
        name(plan.table),
        key.join(", "),
        places(key.len(), records)
    )
}

fn there_step<'s>(plan: &Plan<'_>, sql: &'s str, good: &[Sent<'_>]) -> Step<'s> {
    let args = if updates(plan) {
        good.iter()
            .flat_map(|sent| key_of(plan, &sent.values))
            // The insert has its own.
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    Step {
        sql,
        args,
        when: When::Always,
    }
}

fn found(gave: &Gave) -> u64 {
    match gave.rows.first().and_then(|row| row.0.first()) {
        Some(Value::Integer(rows)) => u64::try_from(*rows).unwrap_or(0),
        _ => 0,
    }
}
