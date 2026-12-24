//! Two versions of a table's facts, a field at a time: each change can be
//! kept or undone on its own ([`apply`]), and shown as before and after.
//!
//! Facts are taken apart into fields (a column's meaning, one of its
//! codes, one warning…). A field is matched between versions by what it
//! is about: a column's unit by the column, a code by its column and
//! value, a filter by its condition, a join by its columns. A warning is
//! matched by all of it, so a reworded warning is one removed and one
//! added.

use super::{Code, ColumnFacts, Currency, Facts, Filter, Join, Line, Time, Unit, Watch};
use crate::Name;

/// What one field is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Field {
    Row,
    Per,
    Deprecated,
    /// A filter, by its condition.
    LeaveOut(Box<str>),
    Means(Box<str>),
    Unit(Box<str>),
    Currency(Box<str>),
    Time(Box<str>),
    /// A column's code, by its value.
    Code(Box<str>, Box<str>),
    Personal(Box<str>),
    Avoid(Box<str>),
    /// Its other names.
    Also(Box<str>),
    Watch(Watch),
    /// A join, by this table's column and the one it reaches.
    Join(Box<str>, Name, Box<str>),
}

impl Field {
    /// The column it is about, for a column's own fields.
    #[must_use]
    pub fn column(&self) -> Option<&str> {
        match self {
            Self::Means(c)
            | Self::Unit(c)
            | Self::Currency(c)
            | Self::Time(c)
            | Self::Code(c, _)
            | Self::Personal(c)
            | Self::Avoid(c)
            | Self::Also(c) => Some(c),
            _ => None,
        }
    }

    /// A stable key for it, to keep what is said about the field (where
    /// it came from, where it was checked) beside the facts: `means:status`,
    /// `code:status:4`, `join:order_id:public.orders:id`.
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Row => "row".into(),
            Self::Per => "per".into(),
            Self::Deprecated => "deprecated".into(),
            Self::LeaveOut(keep) => format!("leave-out:{keep}"),
            Self::Means(c) => format!("means:{c}"),
            Self::Unit(c) => format!("unit:{c}"),
            Self::Currency(c) => format!("currency:{c}"),
            Self::Time(c) => format!("time:{c}"),
            Self::Code(c, v) => format!("code:{c}:{v}"),
            Self::Personal(c) => format!("personal:{c}"),
            Self::Avoid(c) => format!("avoid:{c}"),
            Self::Also(c) => format!("also:{c}"),
            Self::Watch(w) => format!("watch:{}", w.line),
            Self::Join(c, to, to_c) => format!("join:{c}:{to}:{to_c}"),
        }
    }

    /// What it is, as a person reads it: "status's meaning".
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Row => "What a row is".into(),
            Self::Per => "One row per".into(),
            Self::Deprecated => "No longer in use".into(),
            Self::LeaveOut(_) => "Leave out".into(),
            Self::Means(c) => format!("{c}: what it means"),
            Self::Unit(c) => format!("{c}: unit"),
            Self::Currency(c) => format!("{c}: currency"),
            Self::Time(c) => format!("{c}: time zone"),
            Self::Code(c, v) => format!("{c}: code {v}"),
            Self::Personal(c) => format!("{c}: personal"),
            Self::Avoid(c) => format!("{c}: not to be read"),
            Self::Also(c) => format!("{c}: also named"),
            Self::Watch(w) => format!("Watch out: {}", w.kind.words()),
            Self::Join(c, to, to_c) => format!("Join {c} = {to}.{to_c}"),
        }
    }
}

/// A field's value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Line(Line),
    Names(Vec<Box<str>>),
    Deprecated(Option<Line>),
    Unit(Unit),
    Currency(Currency),
    Time(Time),
    Note(Option<Line>),
    /// Its field says it all: a flag, a warning.
    Set,
}

impl Value {
    fn words(&self) -> String {
        match self {
            Self::Line(line) => line.to_string(),
            Self::Names(names) => names.join(", "),
            Self::Deprecated(Some(instead)) => instead.to_string(),
            Self::Unit(unit) => unit.key().into(),
            Self::Currency(currency) => currency.to_string(),
            Self::Time(Time {
                stored,
                reported: Some(reported),
            }) => {
                format!("stored {stored}, reported {reported}")
            }
            Self::Time(Time {
                stored,
                reported: None,
            }) => format!("stored {stored}"),
            Self::Note(Some(note)) => note.to_string(),
            Self::Deprecated(None) | Self::Note(None) | Self::Set => "yes".into(),
        }
    }
}

type Atom = (Field, Value);

/// The fields of one column's facts.
pub(super) fn fields_of_column(column: &ColumnFacts) -> Vec<Field> {
    let mut atoms = Vec::new();
    column_atoms(column, &mut atoms);
    atoms.into_iter().map(|(field, _)| field).collect()
}

fn column_atoms(column: &ColumnFacts, atoms: &mut Vec<Atom>) {
    let name = &column.name;
    if let Some(means) = &column.means {
        atoms.push((Field::Means(name.clone()), Value::Line(means.clone())));
    }
    if let Some(unit) = column.unit {
        atoms.push((Field::Unit(name.clone()), Value::Unit(unit)));
    }
    if let Some(currency) = column.currency {
        atoms.push((Field::Currency(name.clone()), Value::Currency(currency)));
    }
    if let Some(time) = &column.time {
        atoms.push((Field::Time(name.clone()), Value::Time(time.clone())));
    }
    for Code { value, means } in &column.codes {
        atoms.push((
            Field::Code(name.clone(), value.clone()),
            Value::Line(means.clone()),
        ));
    }
    if column.personal {
        atoms.push((Field::Personal(name.clone()), Value::Set));
    }
    if column.avoid {
        atoms.push((Field::Avoid(name.clone()), Value::Set));
    }
    if !column.also.is_empty() {
        atoms.push((Field::Also(name.clone()), Value::Names(column.also.clone())));
    }
}

/// The facts as fields, in the order they are shown.
fn atoms(facts: &Facts) -> Vec<Atom> {
    let mut atoms = Vec::new();
    if let Some(row) = &facts.row {
        atoms.push((Field::Row, Value::Line(row.clone())));
    }
    if !facts.per.is_empty() {
        atoms.push((Field::Per, Value::Names(facts.per.clone())));
    }
    if let Some(deprecated) = &facts.deprecated {
        atoms.push((Field::Deprecated, Value::Deprecated(deprecated.clone())));
    }
    for Filter { keep, why } in &facts.leave_out {
        atoms.push((Field::LeaveOut(keep.clone()), Value::Line(why.clone())));
    }
    for column in &facts.columns {
        column_atoms(column, &mut atoms);
    }
    for watch in &facts.watch {
        atoms.push((Field::Watch(watch.clone()), Value::Set));
    }
    for join in &facts.joins {
        atoms.push((
            Field::Join(join.column.clone(), join.to.clone(), join.to_column.clone()),
            Value::Note(join.note.clone()),
        ));
    }
    atoms
}

/// Facts put back together from fields; columns in the order they first
/// appear.
fn facts_of(atoms: Vec<Atom>) -> Facts {
    let mut facts = Facts::default();
    let column = |facts: &mut Facts, name: &str| -> usize {
        if let Some(at) = facts.columns.iter().position(|c| &*c.name == name) {
            return at;
        }
        facts.columns.push(ColumnFacts::named(name));
        facts.columns.len() - 1
    };
    for (field, value) in atoms {
        let at = field.column().map(|name| column(&mut facts, name));
        let slot = at.and_then(|at| facts.columns.get_mut(at));
        match (field, value, slot) {
            (Field::Row, Value::Line(line), _) => facts.row = Some(line),
            (Field::Per, Value::Names(names), _) => facts.per = names,
            (Field::Deprecated, Value::Deprecated(instead), _) => facts.deprecated = Some(instead),
            (Field::LeaveOut(keep), Value::Line(why), _) => {
                facts.leave_out.push(Filter { keep, why });
            }
            (Field::Means(_), Value::Line(line), Some(c)) => c.means = Some(line),
            (Field::Unit(_), Value::Unit(unit), Some(c)) => c.unit = Some(unit),
            (Field::Currency(_), Value::Currency(cur), Some(c)) => c.currency = Some(cur),
            (Field::Time(_), Value::Time(time), Some(c)) => c.time = Some(time),
            (Field::Code(_, value), Value::Line(means), Some(c)) => {
                c.codes.push(Code { value, means });
            }
            (Field::Personal(_), Value::Set, Some(c)) => c.personal = true,
            (Field::Avoid(_), Value::Set, Some(c)) => c.avoid = true,
            (Field::Also(_), Value::Names(names), Some(c)) => c.also = names,
            (Field::Watch(watch), Value::Set, _) => facts.watch.push(watch),
            (Field::Join(column, to, to_column), Value::Note(note), _) => facts.joins.push(Join {
                column,
                to,
                to_column,
                note,
            }),
            // A field and value that don't go together aren't made by
            // `atoms`.
            _ => {}
        }
    }
    facts
}

/// One field that differs between two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldChange {
    pub field: Field,
    /// As the first version says it; `None` if it had no such field.
    pub before: Option<String>,
    /// As the second says it; `None` if the second dropped it.
    pub after: Option<String>,
}

/// Every field of either version, paired: the second's order first,
/// then what only the first had.
fn paired(before: &Facts, after: &Facts) -> Vec<(Field, Option<Value>, Option<Value>)> {
    let old = atoms(before);
    let new = atoms(after);
    let mut pairs: Vec<(Field, Option<Value>, Option<Value>)> = new
        .into_iter()
        .map(|(field, value)| {
            let was = old
                .iter()
                .find(|(f, _)| *f == field)
                .map(|(_, v)| v.clone());
            (field, was, Some(value))
        })
        .collect();
    for (field, value) in old {
        if !pairs.iter().any(|(f, _, _)| *f == field) {
            pairs.push((field, Some(value), None));
        }
    }
    pairs
}

/// Every field the facts say, with its value as a person reads it, in
/// the order they are shown.
#[must_use]
pub fn fields(facts: &Facts) -> Vec<(Field, String)> {
    atoms(facts)
        .into_iter()
        .map(|(field, value)| {
            let words = value.words();
            (field, words)
        })
        .collect()
}

/// The fields that differ from `before` to `after`.
#[must_use]
pub fn changes(before: &Facts, after: &Facts) -> Vec<FieldChange> {
    paired(before, after)
        .into_iter()
        .filter(|(_, was, now)| was != now)
        .map(|(field, was, now)| FieldChange {
            field,
            before: was.map(|v| v.words()),
            after: now.map(|v| v.words()),
        })
        .collect()
}

/// `before` with those of [`changes`]`(before, after)` kept that `kept`
/// says (by position; a missing flag is undone).
#[must_use]
pub fn apply(before: &Facts, after: &Facts, kept: &[bool]) -> Facts {
    let mut change = 0;
    let atoms = paired(before, after)
        .into_iter()
        .filter_map(|(field, was, now)| {
            if was == now {
                return now.map(|v| (field, v));
            }
            let keep = kept.get(change).copied().unwrap_or(false);
            change += 1;
            if keep { now } else { was }.map(|v| (field, v))
        })
        .collect();
    facts_of(atoms)
}

/// `now` with the step from `was` to `then` taken back, a field at a
/// time: a field the step changed goes back only while it still says what
/// the step made it say, so nothing said since is lost.
#[must_use]
pub fn undone(now: &Facts, was: &Facts, then: &Facts) -> Facts {
    let mut kept = atoms(now);
    for (field, before, after) in paired(was, then) {
        let at = kept.iter().position(|(f, _)| *f == field);
        let says = at.and_then(|at| kept.get(at)).map(|(_, value)| value);
        if before == after || says != after.as_ref() {
            continue;
        }
        match (at, before) {
            (Some(at), Some(value)) => {
                if let Some(slot) = kept.get_mut(at) {
                    slot.1 = value;
                }
            }
            (Some(at), None) => {
                kept.remove(at);
            }
            (None, Some(value)) => kept.push((field, value)),
            (None, None) => {}
        }
    }
    facts_of(kept)
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::*;

    fn line(text: &str) -> Line {
        Line::new(text).unwrap()
    }

    fn before() -> Facts {
        Facts {
            row: Some(line("One checkout.")),
            columns: vec![
                ColumnFacts {
                    means: Some(line("Total.")),
                    unit: Some(Unit::Cents),
                    ..ColumnFacts::named("total_cents")
                },
                ColumnFacts {
                    codes: vec![Code {
                        value: "pending".into(),
                        means: line("Not paid."),
                    }],
                    ..ColumnFacts::named("status")
                },
            ],
            watch: vec![Watch {
                kind: Kind::History,
                columns: vec!["channel".into()],
                line: line("Empty before 2022."),
            }],
            ..Facts::default()
        }
    }

    fn after() -> Facts {
        let mut facts = before();
        facts.row = Some(line("One checkout by a customer."));
        if let Some(status) = facts.columns.get_mut(1) {
            status.codes.push(Code {
                value: "refunded".into(),
                means: line("Money returned."),
            });
        }
        facts.watch.clear();
        facts.columns.push(ColumnFacts {
            personal: true,
            ..ColumnFacts::named("email")
        });
        facts
    }

    #[test]
    fn changes_are_fields_paired_by_what_they_are_about() {
        let found = changes(&before(), &after());
        let fields: Vec<&Field> = found.iter().map(|c| &c.field).collect();
        assert_eq!(fields.len(), 4, "{found:?}");
        assert_eq!(found[0].field, Field::Row);
        assert_eq!(found[0].before.as_deref(), Some("One checkout."));
        assert_eq!(
            found[1].field,
            Field::Code("status".into(), "refunded".into())
        );
        assert_eq!(found[1].before, None);
        assert_eq!(found[2].field, Field::Personal("email".into()));
        assert!(matches!(found[3].field, Field::Watch(_)));
        assert_eq!(found[3].after, None);
        assert_eq!(changes(&after(), &after()), []);
    }

    #[test]
    fn each_change_is_kept_or_undone_on_its_own() {
        assert_eq!(apply(&before(), &after(), &[true; 4]), after());
        assert_eq!(apply(&before(), &after(), &[]), before());
        let some = apply(&before(), &after(), &[false, true, false, true]);
        assert_eq!(some.row, before().row);
        assert_eq!(some.column("status").unwrap().codes.len(), 2);
        assert!(some.column("email").is_none());
        assert_eq!(some.watch, []);
    }
}
