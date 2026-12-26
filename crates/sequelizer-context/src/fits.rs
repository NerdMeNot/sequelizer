//! Whether what is known of a table fits the environment it is used on.
//! A database is described once, for all its environments, and Production
//! may hold amounts in cents where Staging holds euros. Each line is
//! compared with the server's own statistics, where it was written and
//! here: only evidence against a line makes it differ ([`differences`]);
//! one with nothing to compare is used as it is. A line that differs isn't
//! used here ([`in_use`]) until a person says, once, which it is
//! ([`Choice`]). No table is read for any of it and none of it is sent to
//! a model.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::atlas::{Ledger, merged, only, without};
use crate::facts::{ColumnFacts, Facts, Field, Kind, Line, Unit, Watch};
use crate::{Name, Table};

/// What the server's statistics say of a column.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ColumnStat {
    pub type_name: Box<str>,
    /// The statistics were asked for; they may still say nothing.
    pub read: bool,
    /// How many different values: below zero, a share of the rows (-1 is
    /// every row its own).
    pub distinct: Option<f64>,
    /// The share of rows that are NULL.
    pub nulls: Option<f64>,
    /// The commonest values, each with its share of the rows.
    pub common: Vec<(Box<str>, f64)>,
    pub low: Option<f64>,
    pub middle: Option<f64>,
    pub high: Option<f64>,
    /// Whether any number seen has decimals.
    pub decimals: Option<bool>,
}

/// A table's columns, as one environment has them.
pub type Stats = BTreeMap<Box<str>, ColumnStat>;

/// Each environment's statistics, by its id.
pub type Everywhere = BTreeMap<i64, BTreeMap<Name, Stats>>;

/// Below this share of rows a value is rare; at least this, common.
const RARE: f64 = 0.01;
const COMMON: f64 = 0.05;
/// Amounts this many times apart aren't in one unit.
const APART: f64 = 20.0;

/// One thing the statistics of two environments show side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub what: &'static str,
    pub there: Box<str>,
    pub here: Box<str>,
}

/// A line that doesn't fit this environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// What it is about: `unit:amount`, `type:note`, `time:sent_at`,
    /// `codes:status`, `per`, `leave-out:status <> 9`.
    pub key: Box<str>,
    /// The column it shows on.
    pub column: Box<str>,
    /// Why, to go on "Not used here: ".
    pub why: Box<str>,
    /// The environment it was written on, if that is known.
    pub written_on: Option<i64>,
    pub seen: Vec<Seen>,
}

/// A value a coded column holds that nobody has said the meaning of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCode {
    pub column: Box<str>,
    pub value: Box<str>,
    /// About how many rows hold it, when the table's size is known.
    pub rows: Option<u64>,
}

/// The values `table`'s coded columns hold here that their codes don't
/// know. A column none of whose codes are used here is left out: that is a
/// line that doesn't fit, not a new value; so is a personal one.
#[must_use]
pub fn unknown_codes(table: &Table, facts: &Facts, stats: &Stats) -> Vec<UnknownCode> {
    facts
        .columns
        .iter()
        .filter(|said| !said.personal && !said.codes.is_empty())
        .filter_map(|said| Some((said, stats.get(&said.name)?)))
        .flat_map(|(said, stat)| {
            let known = |value: &str| said.codes.iter().any(|code| *code.value == *value);
            let fits = stat.common.iter().any(|(value, _)| known(value));
            stat.common
                .iter()
                .filter(move |(value, _)| fits && !known(value))
                .map(|(value, share)| UnknownCode {
                    column: said.name.clone(),
                    value: value.clone(),
                    rows: table.row_estimate.and_then(|rows| rows_of(rows, *share)),
                })
        })
        .collect()
}

/// `share` of `rows`, to the nearest row and at least one.
fn rows_of(rows: u64, share: f64) -> Option<u64> {
    // As billionths: whole numbers from here on.
    const WHOLE: u128 = 1_000_000_000;
    let share = Duration::try_from_secs_f64(share).ok()?.as_nanos();
    let held = (share * u128::from(rows) + WHOLE / 2) / WHOLE;
    u64::try_from(held).ok().map(|held| held.max(1))
}

/// What a person said about a line on one environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// An answer has asked; nobody has said.
    Asked,
    /// The line holds here too.
    Same,
    /// It isn't known yet: not used, not asked again.
    Later,
    /// Here it is this instead; empty when it is only not used.
    Here(Box<Facts>),
    /// The column is marked personal, but isn't on this environment.
    NotPersonal,
}

/// The key a column's personal mark is kept under, and what a person says
/// of it on one environment.
#[must_use]
pub fn personal_key(column: &str) -> String {
    Field::Personal(column.into()).key()
}

/// Whether a person said `column`, marked personal, isn't on the
/// environment `choices` are of.
#[must_use]
pub fn not_personal(choices: &Choices, column: &str) -> bool {
    matches!(
        choices.get(personal_key(column).as_str()),
        Some(Choice::NotPersonal)
    )
}

impl Choice {
    /// Whether a difference is settled by it.
    #[must_use]
    pub const fn settles(&self) -> bool {
        matches!(self, Self::Same | Self::Here(_) | Self::NotPersonal)
    }
}

/// The choices kept for one table on one environment, by key.
pub type Choices = BTreeMap<Box<str>, Choice>;

/// The kinds of value a type holds: a line written for one says nothing
/// of another.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Holds {
    Number,
    Text,
    Time,
    Other,
}

impl Holds {
    /// Told by the type's name, as PostgreSQL writes it or as `DuckDB`
    /// does, in capitals.
    fn of(type_name: &str) -> Self {
        let bare = type_name
            .split(['(', '['])
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if type_name.ends_with(']') {
            return Self::Other;
        }
        match bare.as_str() {
            "smallint" | "integer" | "bigint" | "numeric" | "real" | "double precision"
            | "tinyint" | "hugeint" | "utinyint" | "usmallint" | "uinteger" | "ubigint"
            | "uhugeint" | "decimal" | "float" | "double" => Self::Number,
            "text" | "character varying" | "character" | "citext" | "varchar" => Self::Text,
            "date"
            | "timestamp without time zone"
            | "timestamp with time zone"
            | "timestamp"
            | "timestamp_s"
            | "timestamp_ms"
            | "timestamp_ns"
            | "datetime" => Self::Time,
            _ => Self::Other,
        }
    }
}

/// The columns whose statistics can say something against `facts`. A
/// personal column's are never asked for.
#[must_use]
pub fn comparable(facts: &Facts) -> Vec<Box<str>> {
    let personal = |name: &str| facts.column(name).is_some_and(|c| c.personal);
    let own = facts
        .columns
        .iter()
        .filter(|c| c.unit.is_some() || !c.codes.is_empty())
        .map(|c| c.name.clone());
    let per = match &*facts.per {
        [one] => Some(one.clone()),
        _ => None,
    };
    let filters = facts
        .leave_out
        .iter()
        .filter_map(|f| Keep::read(&f.keep))
        .map(|keep| keep.column.into());
    let mut all: Vec<Box<str>> = own
        .chain(per)
        .chain(filters)
        .filter(|name| !personal(name))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The facts `key` is about.
pub(crate) fn fields_of(key: &str, facts: &Facts) -> Vec<Field> {
    let codes = |column: &str| -> Vec<Field> {
        facts.column(column).map_or_else(Vec::new, |c| {
            c.codes
                .iter()
                .map(|code| Field::Code(column.into(), code.value.clone()))
                .collect()
        })
    };
    match key.split_once(':') {
        None if key == "per" => vec![Field::Per],
        Some(("means", c)) => vec![Field::Means(c.into())],
        Some(("unit", c)) => vec![Field::Unit(c.into())],
        Some(("time", c)) => vec![Field::Time(c.into())],
        Some(("codes", c)) => codes(c),
        Some(("joins", c)) => facts
            .joins
            .iter()
            .filter(|join| *join.column == *c)
            .map(|join| Field::Join(c.into(), join.to.clone(), join.to_column.clone()))
            .collect(),
        Some(("leave-out", keep)) => vec![Field::LeaveOut(keep.into())],
        // All it says but that it is personal or not to be read: those
        // only ever protect.
        Some(("type", c)) => {
            let mut all = vec![
                Field::Means(c.into()),
                Field::Unit(c.into()),
                Field::Currency(c.into()),
                Field::Time(c.into()),
            ];
            all.extend(codes(c));
            all
        }
        _ => Vec::new(),
    }
}

/// The key `field` is kept under for one environment alone; `None` for
/// one that is only ever shared.
pub(crate) fn key_of(field: &Field) -> Option<String> {
    match field {
        Field::Per | Field::LeaveOut(_) | Field::Unit(_) => Some(field.key()),
        Field::Code(column, _) => Some(format!("codes:{column}")),
        Field::Join(column, ..) => Some(format!("joins:{column}")),
        _ => None,
    }
}

/// The keys `column`'s words and where it points are kept under for one
/// environment alone.
#[must_use]
pub fn own_keys(column: &str) -> [String; 2] {
    [format!("means:{column}"), format!("joins:{column}")]
}

/// What `after` says `column` means, or points to, that `before` doesn't:
/// each with the key it is kept under for one environment alone.
#[must_use]
pub fn only_here(before: &Facts, after: &Facts, column: &str) -> Vec<(String, Facts)> {
    own_keys(column)
        .into_iter()
        .filter_map(|key| {
            let said = |facts: &Facts| {
                let all = fields_of(&key, facts);
                all.iter().fold(Facts::default(), |said, field| {
                    merged(&said, &only(facts, field))
                })
            };
            let now = said(after);
            (now != said(before)).then_some((key, now))
        })
        .collect()
}

/// Whether a column of this type says when.
pub(crate) fn is_time(type_name: &str) -> bool {
    Holds::of(type_name) == Holds::Time
}

/// `facts` with what a person said the line at `key` is here instead.
#[must_use]
pub fn instead(facts: &Facts, key: &str, instead: &Facts) -> Facts {
    let dropped = fields_of(key, facts)
        .iter()
        .fold(facts.clone(), |facts, field| without(&facts, field));
    merged(&dropped, instead)
}

/// What a person said is so on one environment alone, though nothing
/// there differs from the others: each line's key, the column it shows
/// on, and what was said.
#[must_use]
pub fn own<'c>(
    differences: &[Difference],
    choices: &'c Choices,
) -> Vec<(&'c str, Box<str>, &'c Facts)> {
    choices
        .iter()
        .filter(|(key, _)| !differences.iter().any(|d| d.key == **key))
        .filter_map(|(key, choice)| {
            let Choice::Here(said) = choice else {
                return None;
            };
            let column = match key.split_once(':') {
                None => said.per.first()?.clone(),
                Some(("leave-out", keep)) => Keep::read(keep)?.column.into(),
                Some((_, column)) => column.into(),
            };
            (!said.is_empty()).then_some((&**key, column, &**said))
        })
        .collect()
}

/// The keys a person's choices are kept under that the field kept at
/// `key` ([`Field::key`]) changing makes stale.
#[must_use]
pub fn stale(key: &str) -> Vec<String> {
    match key.split_once(':') {
        Some(("code", rest)) => {
            let column = rest.split(':').next().unwrap_or_default();
            vec![format!("codes:{column}"), format!("type:{column}")]
        }
        Some(("join", rest)) => {
            let column = rest.split(':').next().unwrap_or_default();
            vec![format!("joins:{column}")]
        }
        Some(("means" | "unit" | "currency" | "time", column)) => {
            vec![key.to_owned(), format!("type:{column}")]
        }
        _ => vec![key.to_owned()],
    }
}

/// A condition of one column, read to know what share of rows it leaves
/// out. Only the plain ones are; another isn't compared.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Keep<'a> {
    pub column: &'a str,
    /// The values it leaves out, or the ones it keeps.
    pub values: Vec<&'a str>,
    pub leaves_out: bool,
}

impl<'a> Keep<'a> {
    pub fn read(keep: &'a str) -> Option<Self> {
        let keep = keep.trim();
        let end = keep.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
        let (column, rest) = keep.split_at(end);
        let rest = rest.trim_start();
        let lower = rest.to_ascii_lowercase();
        let (leaves_out, values) =
            if let Some(rest) = rest.strip_prefix("<>").or_else(|| rest.strip_prefix("!=")) {
                (true, rest)
            } else if let Some(rest) = rest.strip_prefix('=') {
                (false, rest)
            } else if lower.starts_with("not in") {
                (true, rest.get(6..)?)
            } else if lower.starts_with("in") {
                (false, rest.get(2..)?)
            } else {
                return None;
            };
        let values = values.trim();
        let list = values.strip_prefix('(').and_then(|v| v.strip_suffix(')'));
        let values = match list {
            Some(list) => list.split(',').map(literal).collect::<Option<Vec<_>>>()?,
            None => vec![literal(values)?],
        };
        (!column.is_empty()).then_some(Self {
            column,
            values,
            leaves_out,
        })
    }

    /// The share of rows it leaves out; `None` when the statistics can't
    /// say.
    fn share_out(&self, stat: &ColumnStat) -> Option<f64> {
        if !stat.read || (stat.common.is_empty() && stat.distinct.is_none()) {
            return None;
        }
        let named: f64 = stat
            .common
            .iter()
            .filter(|(value, _)| self.values.contains(&&**value))
            .map(|(_, share)| share)
            .sum();
        Some(if self.leaves_out { named } else { 1.0 - named })
    }
}

/// A plain literal: a number, or text in quotes without one inside.
fn literal(text: &str) -> Option<&str> {
    let text = text.trim();
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return (!inner.contains('\'')).then_some(inner);
    }
    text.parse::<f64>().is_ok().then_some(text)
}

/// "8%", or "none" and "under 1%".
fn share(of: f64) -> Box<str> {
    if of <= 0.0 {
        "None".into()
    } else if of < RARE {
        "Under 1%".into()
    } else {
        format!("{:.0}%", of * 100.0).into()
    }
}

fn amount(value: Option<f64>) -> Box<str> {
    value.map_or_else(|| "Not known".into(), |v| crate::atlas::number(v).into())
}

fn decimals(stat: &ColumnStat) -> Box<str> {
    match stat.decimals {
        Some(true) => "Yes",
        Some(false) => "Never",
        None => "Not known",
    }
    .into()
}

/// One table on one environment, with what is compared.
#[derive(Debug)]
pub struct Here<'a> {
    pub table: &'a Table,
    pub environment: i64,
    /// Its name, as checks are kept under.
    pub name: &'a str,
    pub ledger: &'a Ledger,
    pub stats: &'a Everywhere,
}

impl Here<'_> {
    fn stat(&self, environment: i64, column: &str) -> Option<&ColumnStat> {
        self.stats
            .get(&environment)?
            .get(&self.table.name)?
            .get(column)
    }

    /// Where `field` was written, if another environment than this.
    fn written_on(&self, field: &Field) -> Option<i64> {
        let mark = self.ledger.mark(&self.table.name, &field.key())?;
        mark.environment.filter(|id| *id != self.environment)
    }

    /// Written here, or checked against this environment's own data:
    /// there is nothing to compare.
    fn is_from_here(&self, field: &Field) -> bool {
        let key = field.key();
        let mark = self.ledger.mark(&self.table.name, &key);
        mark.is_some_and(|m| m.environment == Some(self.environment))
            || self
                .ledger
                .checks(&self.table.name, &key)
                .iter()
                .any(|check| check.ok && *check.environment == *self.name)
    }

    fn unit(&self, said: &ColumnFacts, unit: Unit) -> Option<Difference> {
        let field = Field::Unit(said.name.clone());
        if self.is_from_here(&field) {
            return None;
        }
        let here = self.stat(self.environment, &said.name)?;
        let written_on = self.written_on(&field);
        let there = written_on.and_then(|id| self.stat(id, &said.name));
        let why = here_refutes(unit, here).or_else(|| amounts_apart(unit, there?, here))?;
        Some(Difference {
            key: format!("unit:{}", said.name).into(),
            column: said.name.clone(),
            why: why.into(),
            written_on,
            seen: there.map_or_else(Vec::new, |there| {
                vec![
                    Seen {
                        what: "Type",
                        there: there.type_name.clone(),
                        here: here.type_name.clone(),
                    },
                    Seen {
                        what: "Usual amount",
                        there: amount(there.middle),
                        here: amount(here.middle),
                    },
                    Seen {
                        what: "Has decimals",
                        there: decimals(there),
                        here: decimals(here),
                    },
                ]
            }),
        })
    }

    /// The column holds another kind of value here, or its times have no
    /// zone here.
    fn type_changed(&self, said: &ColumnFacts) -> Option<Difference> {
        let field = said.means.as_ref().map_or_else(
            || Field::Time(said.name.clone()),
            |_| Field::Means(said.name.clone()),
        );
        if self.is_from_here(&field) {
            return None;
        }
        let written_on = self.written_on(&field)?;
        let there = &*self.stat(written_on, &said.name)?.type_name;
        let here = &*self
            .table
            .columns
            .iter()
            .find(|c| c.name == said.name)?
            .type_name;
        let zoned = |name: &str| name.ends_with("with time zone");
        let (kind, why) = if Holds::of(there) != Holds::of(here) {
            ("type", format!("it is {here}"))
        } else if said.time.is_some() && zoned(there) && !zoned(here) {
            ("time", "the column has no time zone".to_owned())
        } else {
            return None;
        };
        Some(Difference {
            key: format!("{kind}:{}", said.name).into(),
            column: said.name.clone(),
            why: why.into(),
            written_on: Some(written_on),
            seen: vec![Seen {
                what: "Type",
                there: there.into(),
                here: here.into(),
            }],
        })
    }

    /// None of a column's codes are among the values it holds here.
    fn codes(&self, said: &ColumnFacts) -> Option<Difference> {
        let field = Field::Code(said.name.clone(), said.codes.first()?.value.clone());
        if self.is_from_here(&field) {
            return None;
        }
        let here = self.stat(self.environment, &said.name)?;
        let known = |value: &str| said.codes.iter().any(|code| *code.value == *value);
        let common = here.common.iter().any(|(_, share)| *share >= COMMON);
        if !common || here.common.iter().any(|(value, _)| known(value)) {
            return None;
        }
        let values = |stat: &ColumnStat| -> Box<str> {
            let some: Vec<&str> = stat.common.iter().take(4).map(|(v, _)| &**v).collect();
            some.join(", ").into()
        };
        let written_on = self.written_on(&field);
        let there = written_on.and_then(|id| self.stat(id, &said.name));
        Some(Difference {
            key: format!("codes:{}", said.name).into(),
            column: said.name.clone(),
            why: "none of these values are used".into(),
            written_on,
            seen: there.map_or_else(Vec::new, |there| {
                vec![Seen {
                    what: "Usual values",
                    there: values(there),
                    here: values(here),
                }]
            }),
        })
    }

    /// Rows left out there because they are few and odd, and common here.
    fn left_out(&self, keep: &str) -> Option<Difference> {
        let field = Field::LeaveOut(keep.into());
        if self.is_from_here(&field) {
            return None;
        }
        let read = Keep::read(keep)?;
        let written_on = self.written_on(&field)?;
        let dropped = read.share_out(self.stat(written_on, read.column)?)?;
        let drops_now = read.share_out(self.stat(self.environment, read.column)?)?;
        (drops_now >= COMMON && drops_now >= dropped * 5.0).then(|| Difference {
            key: format!("leave-out:{keep}").into(),
            column: read.column.into(),
            why: format!("it would leave out {} of the rows", share(drops_now)).into(),
            written_on: Some(written_on),
            seen: vec![Seen {
                what: "Rows left out",
                there: share(dropped),
                here: share(drops_now),
            }],
        })
    }

    /// One row per this column there, and it repeats here.
    fn repeats(&self, column: &str) -> Option<Difference> {
        if self.is_from_here(&Field::Per) {
            return None;
        }
        let written_on = self.written_on(&Field::Per)?;
        let there = self.stat(written_on, column)?.distinct?;
        let here = self.stat(self.environment, column)?.distinct?;
        // A share of the rows: a small sample is never quite exact.
        (there <= -0.95 && here > -0.8).then(|| Difference {
            key: "per".into(),
            column: column.into(),
            why: format!("{column} repeats").into(),
            written_on: Some(written_on),
            seen: vec![Seen {
                what: "One row each",
                there: "Yes".into(),
                here: "No".into(),
            }],
        })
    }
}

/// What this environment's values alone say against a unit.
fn here_refutes(unit: Unit, here: &ColumnStat) -> Option<&'static str> {
    let (low, high) = (here.low.unwrap_or(0.0), here.high.unwrap_or(0.0));
    match unit {
        Unit::Cents | Unit::Count if here.decimals == Some(true) => {
            Some("the amounts have decimals")
        }
        Unit::Percent if low < 0.0 || high > 100.0 => Some("values go outside 0 to 100"),
        Unit::Fraction if low < 0.0 || high > 1.0 => Some("values go outside 0 to 1"),
        _ => None,
    }
}

/// Amounts too far apart to be in one unit. Money needs its form changed
/// too: Production's customers may simply spend more.
fn amounts_apart(unit: Unit, there: &ColumnStat, here: &ColumnStat) -> Option<&'static str> {
    let (Some(was), Some(is)) = (there.middle, here.middle) else {
        return None;
    };
    if was <= 0.0 || is <= 0.0 {
        return None;
    }
    let times = is / was;
    let reshaped = there.decimals? != here.decimals?;
    match unit {
        Unit::Money if reshaped && times >= APART => Some("amounts look like cents"),
        Unit::Cents if times <= 1.0 / APART => Some("amounts look about 100 times smaller"),
        Unit::Seconds | Unit::Milliseconds | Unit::Microseconds
            if times >= 300.0 || times <= 1.0 / 300.0 =>
        {
            Some("times look about 1,000 times apart")
        }
        _ => None,
    }
}

/// The lines of `facts` that don't fit this environment, in the table's
/// column order; one a person settled is still one ([`unsettled`]).
#[must_use]
pub fn differences(here: &Here<'_>, facts: &Facts) -> Vec<Difference> {
    let columns = facts.columns.iter().flat_map(|said| {
        let changed = here.type_changed(said);
        // Another kind of value altogether: its unit and codes go with it.
        let whole = changed.as_ref().is_some_and(|d| d.key.starts_with("type:"));
        let rest = (!whole).then(|| {
            [
                said.unit.and_then(|unit| here.unit(said, unit)),
                here.codes(said),
            ]
        });
        changed
            .into_iter()
            .chain(rest.into_iter().flatten().flatten())
    });
    let filters = facts
        .leave_out
        .iter()
        .filter_map(|f| here.left_out(&f.keep));
    let per = match &*facts.per {
        [one] => here.repeats(one),
        _ => None,
    };
    let at = |column: &str| here.table.columns.iter().position(|c| *c.name == *column);
    let mut all: Vec<Difference> = columns
        .chain(filters)
        .chain(per)
        .filter(|d| at(&d.column).is_some())
        .collect();
    all.sort_by_key(|d| at(&d.column));
    all
}

/// Those of `differences` nobody has settled.
#[must_use]
pub fn unsettled<'d>(differences: &'d [Difference], choices: &Choices) -> Vec<&'d Difference> {
    differences
        .iter()
        .filter(|d| !choices.get(&d.key).is_some_and(Choice::settles))
        .collect()
}

/// `facts` as they are used here: without the lines that differ, with
/// what a person said they are here instead, and a warning naming what
/// isn't settled, so an answer that needs it says so.
#[must_use]
pub fn in_use(facts: &Facts, differences: &[Difference], choices: &Choices, name: &str) -> Facts {
    let drop = |facts: Facts, key: &str| -> Facts {
        fields_of(key, &facts)
            .iter()
            .fold(facts, |facts, field| without(&facts, field))
    };
    let open = unsettled(differences, choices);
    let used = open
        .iter()
        .fold(facts.clone(), |facts, d| drop(facts, &d.key));
    let used = choices
        .iter()
        .fold(used, |used, (key, choice)| match choice {
            Choice::Here(said) => instead(&used, key, said),
            Choice::NotPersonal => key
                .strip_prefix("personal:")
                .map(|column| without(&used, &Field::Personal(column.into())))
                .unwrap_or(used),
            _ => used,
        });
    open.iter()
        .filter_map(|d| {
            Line::cut(&format!(
                "On {name}, {} isn't settled: say so if the answer depends on it",
                about(&d.key)
            ))
            .map(|line| Watch {
                kind: Kind::Other,
                columns: vec![d.column.clone()],
                line,
            })
        })
        .fold(used, |used, watch| used.with_watch(watch))
}

/// What a difference is about, in a few words: "the unit of amount".
#[must_use]
pub fn about(key: &str) -> String {
    match key.split_once(':') {
        Some(("unit", c)) => format!("the unit of {c}"),
        Some(("time", c)) => format!("the time zone of {c}"),
        Some(("codes", c)) => format!("the codes of {c}"),
        Some(("type" | "means", c)) => format!("what {c} means"),
        Some(("joins", c)) => format!("what {c} points to"),
        Some(("leave-out", keep)) => format!("keeping only {keep}"),
        Some(("personal", c)) => format!("whether {c} is personal"),
        _ => "what a row is".to_owned(),
    }
}

/// What a person may say of a difference: the words, what follows from
/// them, and the choice. "I'll find out" is always last.
#[must_use]
pub fn answers(
    difference: &Difference,
    facts: &Facts,
    there: &str,
    here: &str,
) -> Vec<(String, String, Choice)> {
    let not_here = Choice::Here(Box::default());
    let key = &*difference.key;
    let first = match key.split_once(':') {
        Some(("unit", column)) => {
            let unit = facts.column(column).and_then(|c| c.unit);
            let other = match unit {
                Some(Unit::Money) => Some((Unit::Cents, "Cents", "whole amounts")),
                Some(Unit::Cents) => Some((Unit::Money, "Whole amounts", "cents")),
                _ => None,
            };
            other.map_or_else(
                || {
                    (
                        format!("Something else on {here}"),
                        "Its unit isn't used there".to_owned(),
                        not_here.clone(),
                    )
                },
                |(unit, is, was)| {
                    let instead = Facts {
                        columns: vec![ColumnFacts {
                            unit: Some(unit),
                            ..ColumnFacts::named(column)
                        }],
                        ..Facts::default()
                    };
                    (
                        format!("{is} on {here}, {was} on {there}"),
                        "One line, two units. Answers use the right one".to_owned(),
                        Choice::Here(Box::new(instead)),
                    )
                },
            )
        }
        Some(("leave-out", _)) => (
            format!("Count them on {here}"),
            format!("Still left out on {there}"),
            not_here,
        ),
        _ => (
            format!("Only true on {there}"),
            format!("Not used on {here}"),
            not_here,
        ),
    };
    let same = match key.split_once(':') {
        Some(("leave-out", _)) => (
            format!("Leave them out on {here} too"),
            "They are left out of every answer".to_owned(),
        ),
        _ => (
            "The same on both".to_owned(),
            format!("The line holds on {here} as it is"),
        ),
    };
    vec![
        first,
        (same.0, same.1, Choice::Same),
        (
            "I'll find out".to_owned(),
            "Answers go on saying it isn't known".to_owned(),
            Choice::Later,
        ),
    ]
}

/// The two answers that settle a difference, in a word or two each, as a
/// conversation asks: what this environment's values say first.
#[must_use]
pub fn in_short(difference: &Difference, facts: &Facts) -> [(String, Choice); 2] {
    let its = |unit: Unit| match unit {
        Unit::Money => "Whole amounts".to_owned(),
        unit => format!("It’s {}", unit.key()),
    };
    let (first, same) = match difference.key.split_once(':') {
        Some(("unit", column)) => match facts.column(column).and_then(|c| c.unit) {
            Some(Unit::Money) => (its(Unit::Cents), its(Unit::Money)),
            Some(Unit::Cents) => (its(Unit::Money), its(Unit::Cents)),
            Some(unit) => ("Something else".to_owned(), its(unit)),
            None => ("Something else".to_owned(), "The same".to_owned()),
        },
        Some(("leave-out", _)) => ("Count them".to_owned(), "Leave them out".to_owned()),
        _ => ("Not here".to_owned(), "The same here".to_owned()),
    };
    // The choice is the longer question's own: the two can't disagree.
    let choice = answers(difference, facts, "", "")
        .into_iter()
        .next()
        .map_or(Choice::Later, |(.., choice)| choice);
    [(first, choice), (same, Choice::Same)]
}

/// `words` as a sentence starts.
#[must_use]
pub fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// Whether `sql` reads what `difference` is about: its table, and its
/// column unless the line is about which rows count.
#[must_use]
pub fn touches(sql: &str, table: &Name, difference: &Difference) -> bool {
    let names = |wanted: &str| {
        sql.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| word.eq_ignore_ascii_case(wanted))
    };
    let rows = difference.key.starts_with("leave-out:") || &*difference.key == "per";
    names(&table.table) && (rows || names(&difference.column))
}

/// What is written that a difference speaks against, of `table`:
/// "orders.total is in cents".
#[must_use]
pub fn line(difference: &Difference, facts: &Facts, table: &Name) -> String {
    let of = &table.table;
    match difference.key.split_once(':') {
        Some(("unit", c)) => match facts.column(c).and_then(|c| c.unit) {
            Some(Unit::Money) => format!("{of}.{c} is in whole amounts"),
            Some(unit) => format!("{of}.{c} is in {}", unit.key()),
            None => format!("What {of}.{c} is counted in"),
        },
        Some(("time", c)) => match facts.column(c).and_then(|c| c.time.as_ref()) {
            Some(time) => format!("{of}.{c} is in {} time", time.stored),
            None => format!("Which time {of}.{c} is in"),
        },
        Some(("codes", c)) => format!("What the codes of {of}.{c} mean"),
        Some(("type", c)) => match facts.column(c).and_then(|c| c.means.as_ref()) {
            Some(means) => format!("{of}.{c}: {means}"),
            None => format!("What {of}.{c} is"),
        },
        Some(("leave-out", keep)) => format!("Only {of} with {keep} count"),
        _ => format!("One row of {of} per {}", difference.column),
    }
}

/// The question a difference comes to.
#[must_use]
pub fn question(difference: &Difference, facts: &Facts, here: &str) -> String {
    let key = &*difference.key;
    match key.split_once(':') {
        Some(("unit", c)) => match facts.column(c).and_then(|c| c.unit) {
            Some(Unit::Money) => format!("Is {c} in cents on {here}?"),
            Some(unit) => format!("Is {c} in {} on {here}?", unit.key()),
            None => format!("What is {c} counted in on {here}?"),
        },
        Some(("time", c)) => format!("Which time is {c} on {here}?"),
        Some(("codes", c)) => format!("Do the codes of {c} hold on {here}?"),
        Some(("type", c)) => format!("Is {c} the same thing on {here}?"),
        Some(("leave-out", keep)) => format!("On {here}, keep only {keep}?"),
        _ => format!("Is there one row per {} on {here}?", difference.column),
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::Column;
    use crate::atlas::{Check, Mark, Source};
    use crate::facts::read_table;

    const STAGING: i64 = 3;
    const PRODUCTION: i64 = 4;

    fn table() -> Table {
        Table::new(
            Name::new("sales", "refunds"),
            vec![
                Column::new("id", "bigint"),
                Column::new("amount", "bigint"),
                Column::new("status", "smallint"),
                Column::new("sent_at", "timestamp without time zone"),
                Column::new("note", "integer"),
            ],
        )
    }

    fn facts() -> Facts {
        read_table(
            "per: [id]\nleave_out:\n  - keep: \"status <> 9\"\n    why: \"Tests\"\ncolumns:\n  amount:\n    means: \"Paid back\"\n    unit: money\n    currency: EUR\n  status:\n    means: \"How far\"\n    codes:\n      \"1\": \"asked\"\n      \"2\": \"paid\"\n  sent_at:\n    means: \"When\"\n    time: UTC\n  note:\n    means: \"What support wrote\"\n    personal: yes\n",
        )
        .unwrap()
    }

    /// Every fact, written by the AI on staging.
    fn ledger() -> Ledger {
        let mut ledger = Ledger::default();
        for (field, _) in crate::facts::fields(&facts()) {
            let mark = Mark {
                environment: Some(STAGING),
                ..Mark::new(Source::Drafted, SystemTime::UNIX_EPOCH)
            };
            ledger.mark_fact(table().name, &field.key(), mark);
        }
        ledger
    }

    fn numbers(type_name: &str, low: f64, middle: f64, high: f64, decimals: bool) -> ColumnStat {
        ColumnStat {
            type_name: type_name.into(),
            read: true,
            distinct: Some(-0.5),
            low: Some(low),
            middle: Some(middle),
            high: Some(high),
            decimals: Some(decimals),
            ..ColumnStat::default()
        }
    }

    fn values(type_name: &str, common: &[(&str, f64)]) -> ColumnStat {
        ColumnStat {
            type_name: type_name.into(),
            read: true,
            distinct: Some(4.0),
            common: common.iter().map(|(v, s)| ((*v).into(), *s)).collect(),
            ..ColumnStat::default()
        }
    }

    fn unique(distinct: f64) -> ColumnStat {
        ColumnStat {
            type_name: "bigint".into(),
            read: true,
            distinct: Some(distinct),
            ..ColumnStat::default()
        }
    }

    fn staging() -> Stats {
        [
            ("id", unique(-1.0)),
            ("amount", numbers("numeric(10,2)", 1.5, 34.0, 210.25, true)),
            (
                "status",
                values("smallint", &[("1", 0.4), ("2", 0.59), ("9", 0.005)]),
            ),
            ("sent_at", values("timestamp with time zone", &[])),
            ("note", values("text", &[])),
        ]
        .into_iter()
        .map(|(c, s)| (Box::from(c), s))
        .collect()
    }

    fn compared(production: Stats, ledger: &Ledger) -> Vec<Difference> {
        let table = table();
        let stats: Everywhere = [(STAGING, staging()), (PRODUCTION, production)]
            .into_iter()
            .map(|(id, stats)| (id, BTreeMap::from([(table.name.clone(), stats)])))
            .collect();
        differences(
            &Here {
                table: &table,
                environment: PRODUCTION,
                name: "production",
                ledger,
                stats: &stats,
            },
            &facts(),
        )
    }

    fn odd() -> Stats {
        [
            ("id", unique(-0.4)),
            ("amount", numbers("bigint", 150.0, 3_400.0, 98_000.0, false)),
            ("status", values("smallint", &[("9", 0.3), ("2", 0.7)])),
        ]
        .into_iter()
        .map(|(c, s)| (Box::from(c), s))
        .collect()
    }

    #[test]
    fn each_kind_of_difference_is_found_with_what_shows_it() {
        let found = compared(odd(), &ledger());
        let keys: Vec<(&str, &str)> = found.iter().map(|d| (&*d.key, &*d.why)).collect();
        assert_eq!(
            keys,
            [
                ("per", "id repeats"),
                ("unit:amount", "amounts look like cents"),
                (
                    "leave-out:status <> 9",
                    "it would leave out 30% of the rows"
                ),
                ("time:sent_at", "the column has no time zone"),
                ("type:note", "it is integer"),
            ]
        );
        assert_eq!(found[1].seen[1].there.as_ref(), "34");
        assert_eq!(found[1].seen[1].here.as_ref(), "3,400");
        assert_eq!(found[1].written_on, Some(STAGING));
    }

    /// Bigger customers, more of one status, a table never analysed: none
    /// of it is evidence against a line.
    #[test]
    fn production_being_busier_is_not_a_difference() {
        let busier: Stats = [
            ("id", unique(-0.99)),
            (
                "amount",
                numbers("numeric(12,2)", 1.0, 900.0, 80_000.5, true),
            ),
            (
                "status",
                values("smallint", &[("2", 0.93), ("1", 0.04), ("9", 0.02)]),
            ),
        ]
        .into_iter()
        .map(|(c, s)| (Box::from(c), s))
        .collect();
        let keys: Vec<Box<str>> = compared(busier, &ledger())
            .into_iter()
            .map(|d| d.key)
            .collect();
        // Those come from the catalog, not the statistics.
        assert_eq!(keys, ["time:sent_at".into(), Box::from("type:note")]);

        let none = compared(Stats::new(), &ledger());
        assert_eq!(none.len(), 2, "nothing to compare is not a difference");
    }

    #[test]
    fn a_line_written_or_checked_here_is_never_doubted() {
        let mut ledger = ledger();
        let name = table().name;
        let here = Mark {
            environment: Some(PRODUCTION),
            ..Mark::new(Source::Told, SystemTime::UNIX_EPOCH)
        };
        ledger.mark_fact(name.clone(), "unit:amount", here);
        ledger.check_fact(
            name,
            "leave-out:status <> 9",
            Check {
                environment: "production".into(),
                at: SystemTime::UNIX_EPOCH,
                ok: true,
                note: "".into(),
            },
        );
        let found = compared(odd(), &ledger);
        assert!(!found.iter().any(|d| d.key.starts_with("unit")));
        assert!(!found.iter().any(|d| d.key.starts_with("leave-out")));
    }

    /// With nothing said of where a line was written, only what this
    /// environment's own values rule out counts.
    #[test]
    fn an_old_line_is_doubted_only_on_this_environments_own_evidence() {
        let found = compared(odd(), &Ledger::default());
        assert!(found.is_empty(), "{found:?}");
        let cents = read_table("columns:\n  amount:\n    unit: cents\n").unwrap();
        let table = table();
        let stats: Everywhere = BTreeMap::from([(
            PRODUCTION,
            BTreeMap::from([(table.name.clone(), staging())]),
        )]);
        let found = differences(
            &Here {
                table: &table,
                environment: PRODUCTION,
                name: "production",
                ledger: &Ledger::default(),
                stats: &stats,
            },
            &cents,
        );
        assert_eq!(found[0].why.as_ref(), "the amounts have decimals");
    }

    #[test]
    fn a_line_that_differs_isnt_used_until_a_person_says() {
        let found = compared(odd(), &ledger());
        let used = in_use(&facts(), &found, &Choices::new(), "production");
        let amount = used.column("amount").unwrap();
        assert_eq!(amount.unit, None);
        assert_eq!(amount.currency.unwrap().as_str(), "EUR");
        assert!(amount.means.is_some());
        assert_eq!(used.leave_out, []);
        assert_eq!(used.per, []);
        // What protects a person stays, whatever the column holds.
        let note = used.column("note").unwrap();
        assert!(note.personal && note.means.is_none());
        assert_eq!(used.watch.len(), found.len());
        assert!(used.watch[1].line.as_str().contains("the unit of amount"));

        // Said once: cents here, and the tests counted.
        let mut choices: Choices = found
            .iter()
            .map(|d| (d.key.clone(), Choice::Same))
            .collect();
        for d in &found[1..3] {
            let first = answers(d, &facts(), "staging", "production").remove(0);
            choices.insert(d.key.clone(), first.2);
        }
        // Asked in short, the two are the same choices as in full.
        let brief = found[1..3].iter().map(|d| in_short(d, &facts()));
        let brief: Vec<_> = brief.collect();
        for ([first, same], d) in brief.iter().zip(&found[1..3]) {
            let full = answers(d, &facts(), "staging", "production");
            assert_eq!((&first.1, &same.1), (&full[0].2, &full[1].2));
        }
        let mut words: Vec<_> = brief.iter().map(|b| (&*b[0].0, &*b[1].0)).collect();
        words.sort_unstable();
        assert_eq!(
            words,
            [
                ("Count them", "Leave them out"),
                ("It\u{2019}s cents", "Whole amounts")
            ]
        );
        let used = in_use(&facts(), &found, &choices, "production");
        assert_eq!(used.column("amount").unwrap().unit, Some(Unit::Cents));
        assert_eq!(used.leave_out, []);
        assert_eq!(used.per.len(), 1);
        assert!(used.column("note").unwrap().means.is_some());
        assert_eq!(used.watch, []);
        assert_eq!(unsettled(&found, &choices), Vec::<&Difference>::new());

        // Not known yet: still not used, still said.
        choices.insert("unit:amount".into(), Choice::Later);
        let used = in_use(&facts(), &found, &choices, "production");
        assert_eq!(used.column("amount").unwrap().unit, None);
        assert_eq!(used.watch.len(), 1);
    }

    #[test]
    fn an_answer_touches_a_line_only_when_its_query_reads_it() {
        let found = compared(odd(), &ledger());
        let (amount, tests) = (&found[1], &found[2]);
        let name = table().name;
        let sum = "SELECT sum(r.Amount) FROM sales.refunds r";
        assert!(touches(sum, &name, amount) && touches(sum, &name, tests));
        assert!(!touches(
            "SELECT count(*) FROM sales.refunds",
            &name,
            amount
        ));
        assert!(!touches(
            "SELECT sum(amount) FROM sales.orders",
            &name,
            amount
        ));
        assert!(!touches("SELECT amount_due FROM refunds", &name, amount));
    }

    /// Each difference's choice goes when any fact it is about changes.
    #[test]
    fn a_difference_says_the_line_it_speaks_against() {
        let orders = Name::new("sales", "orders");
        let facts = read_table(
            "# sequelizer facts 1\ncolumns:\n  total:\n    means: \"What was paid\"\n    unit: cents\n",
        )
        .unwrap();
        let said = |key: &str| {
            let difference = Difference {
                key: key.into(),
                column: "total".into(),
                why: "".into(),
                written_on: None,
                seen: Vec::new(),
            };
            line(&difference, &facts, &orders)
        };
        assert_eq!(said("unit:total"), "orders.total is in cents");
        assert_eq!(said("type:total"), "orders.total: What was paid");
        assert_eq!(
            said("leave-out:status <> 9"),
            "Only orders with status <> 9 count"
        );
        assert_eq!(said("per"), "One row of orders per total");
        // One the facts no longer say still has a name.
        assert_eq!(said("unit:gone"), "What orders.gone is counted in");
    }

    #[test]
    fn a_changed_line_lets_go_of_what_was_said_of_it() {
        for difference in [
            "per",
            "unit:amount",
            "leave-out:status <> 9",
            "time:sent_at",
            "type:note",
            "codes:status",
        ] {
            for field in fields_of(difference, &facts()) {
                let stale = stale(&field.key());
                assert!(
                    stale.iter().any(|k| k == difference),
                    "{difference}: {stale:?}"
                );
            }
        }
    }

    #[test]
    fn only_plain_conditions_are_read() {
        let read =
            |text| Keep::read(text).map(|k| (k.column.to_owned(), k.values.len(), k.leaves_out));
        assert_eq!(read("status <> 9"), Some(("status".into(), 1, true)));
        assert_eq!(read("kind = 'live'"), Some(("kind".into(), 1, false)));
        assert_eq!(
            read("status NOT IN (8, 9)"),
            Some(("status".into(), 2, true))
        );
        for odd in [
            "",
            "status",
            "a.status <> 9",
            "status <> 9 AND kind = 1",
            "lower(kind) = 'x'",
            "kind = 'it''s'",
            "status > 3",
            "interval <> now()",
        ] {
            assert_eq!(read(odd), None, "{odd}");
        }
    }

    #[test]
    fn personal_columns_are_never_asked_about() {
        let facts = read_table(
            "columns:\n  email:\n    personal: yes\n    codes:\n      \"a\": \"b\"\n  fee:\n    unit: cents\n",
        )
        .unwrap();
        assert_eq!(comparable(&facts), ["fee".into()]);
    }

    #[test]
    fn a_value_no_code_knows_is_told_with_its_rows() {
        let columns = ["status", "kind", "secret", "plain"].map(|c| Column::new(c, "text"));
        let table = Table::new(Name::new("sales", "refunds"), columns.to_vec()).with_rows(3_700);
        let facts = read_table(
            "columns:\n  status:\n    codes:\n      \"1\": \"asked\"\n      \"2\": \"paid\"\n  \
             kind:\n    codes:\n      \"x\": \"old\"\n  secret:\n    personal: yes\n    \
             codes:\n      \"1\": \"one\"\n  plain:\n    means: \"words\"\n",
        )
        .unwrap();
        let stat = |common: &[(&str, f64)]| ColumnStat {
            common: common
                .iter()
                .map(|(v, share)| ((*v).into(), *share))
                .collect(),
            ..ColumnStat::default()
        };
        let held = stat(&[("1", 0.6), ("2", 0.39), ("8", 0.01)]);
        let stats = Stats::from([
            ("status".into(), held.clone()),
            // None of its codes are here: it doesn't fit, nothing is new.
            ("kind".into(), stat(&[("y", 1.0)])),
            ("secret".into(), held.clone()),
            ("plain".into(), held),
        ]);
        assert_eq!(
            unknown_codes(&table, &facts, &stats),
            [UnknownCode {
                column: "status".into(),
                value: "8".into(),
                rows: Some(37),
            }]
        );
    }
}
