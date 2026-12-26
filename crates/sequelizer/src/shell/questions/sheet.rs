//! A question as it stands on its page: what it asks, the values its
//! filters hold just now, the filters added only for now, and the SQL
//! that comes of them. No drawing and nothing read.

use gpui::SharedString;
use sequelizer_context::ask::bounds::{Bound, Bounds};
use sequelizer_context::ask::period::{Day, Stretch};
use sequelizer_context::{Catalog, Name};
use sequelizer_engine::chart::Look;
use sequelizer_engine::filter::{Family, Test};
use sequelizer_engine::question::{
    Accepts, Against, Asks, Blank, Built, Col, Holds, Joined, Only, Step, called,
};
use sequelizer_sql::behind::{self, Behind};
use sequelizer_sql::blanks::{self, Filled, Given, Unfilled};
use sequelizer_sql::{Dialect, build, quote_name_in};

use crate::editor::Source;

/// What a filter holds just now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::shell) enum Value {
    #[default]
    Any,
    /// As typed; a day may be said from today: `30 days ago`.
    One(Box<str>),
    Many(Vec<Box<str>>),
    /// Anything but these.
    AllBut(Vec<Box<str>>),
    /// Any whose text holds this.
    Holds(Box<str>),
    /// The numbers in this range, as [`Bounds::said`] reads it.
    Range(Box<str>),
}

impl Value {
    /// On one line, as it is kept in a dashboard's view.
    pub(in crate::shell) fn as_text(&self) -> String {
        let kept = |text: &str| {
            let text = text.replace('\\', "\\\\");
            text.replace('\t', "\\t").replace('\n', "\\n")
        };
        let (kind, held) = match self {
            Self::Any => ("any", Vec::new()),
            Self::One(one) => ("one", vec![kept(one)]),
            Self::Many(many) => ("many", many.iter().map(|one| kept(one)).collect()),
            Self::AllBut(many) => ("but", many.iter().map(|one| kept(one)).collect()),
            Self::Holds(part) => ("holds", vec![kept(part)]),
            Self::Range(range) => ("range", vec![kept(range)]),
        };
        std::iter::once(kind.to_owned())
            .chain(held)
            .collect::<Vec<_>>()
            .join("\t")
    }

    /// What [`Self::as_text`] wrote; `None` for a newer build's.
    pub(in crate::shell) fn of_text(text: &str) -> Option<Self> {
        let read = |text: &str| -> Box<str> {
            let mut letters = text.chars();
            let letters = std::iter::from_fn(|| match letters.next()? {
                '\\' => match letters.next()? {
                    't' => Some('\t'),
                    'n' => Some('\n'),
                    other => Some(other),
                },
                letter => Some(letter),
            });
            letters.collect::<String>().into()
        };
        let mut parts = text.split('\t');
        let kind = parts.next()?;
        let mut held = parts.map(read);
        Some(match kind {
            "any" => Self::Any,
            "one" => Self::One(held.next()?),
            "many" => Self::Many(held.collect()),
            "but" => Self::AllBut(held.collect()),
            "holds" => Self::Holds(held.next()?),
            "range" => Self::Range(held.next()?),
            _ => return None,
        })
    }

    /// What `blank` starts at.
    fn start(blank: &Blank) -> Self {
        let starts = blank.starts.trim();
        if starts.is_empty() {
            Self::Any
        } else if blank.accepts == Accepts::List {
            Self::Many(vec![starts.into()])
        } else {
            Self::One(starts.into())
        }
    }

    /// The values themselves, however many.
    pub(in crate::shell) fn all(&self) -> &[Box<str>] {
        match self {
            Self::Any => &[],
            Self::One(one) | Self::Holds(one) | Self::Range(one) => std::slice::from_ref(one),
            Self::Many(many) | Self::AllBut(many) => many,
        }
    }
}

/// What filters hold just now, where a person said so; the others are
/// where they start.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::shell) struct Values(Vec<(Box<str>, Value)>);

impl Values {
    /// What `blank` holds: what the person set, or where it starts.
    pub(in crate::shell) fn of(&self, blank: &Blank) -> Value {
        let set = self.0.iter().find(|(name, _)| *name == blank.name);
        // Fixed, it is always its start.
        match set.filter(|_| blank.changes) {
            Some((_, value)) => value.clone(), // kept here, drawn there
            None => Value::start(blank),
        }
    }

    pub(in crate::shell) fn set(&mut self, name: &str, value: Value) {
        self.restart(name);
        self.0.push((name.into(), value));
    }

    /// Whether `blank` holds what it starts at.
    pub(in crate::shell) fn is_at_start(&self, blank: &Blank) -> bool {
        self.of(blank) == Value::start(blank)
    }

    /// Goes back to where it starts.
    pub(in crate::shell) fn restart(&mut self, name: &str) {
        self.0.retain(|(known, _)| **known != *name);
    }
}

/// A filter added for now: the question itself doesn't have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Extra {
    /// What the query calls the table it is on, or reaches it from.
    pub handle: Box<str>,
    /// The step to the column's own table, when it is one away.
    pub through: Option<Joined>,
    pub only: Only,
}

impl Extra {
    /// "Product", and what it holds.
    pub(in crate::shell) fn said(&self) -> (String, String) {
        let value = match &self.only.holds {
            Holds::Fixed(test) => test_said(test, Family::of(&self.only.col.type_name)),
            Holds::Asked(_, name) => name.to_string(),
        };
        (called(&self.only.col.name), value)
    }

    fn condition(&self, dialect: Dialect) -> Option<String> {
        if let Some(join) = &self.through {
            return build::through(dialect, &self.handle, join, &self.only);
        }
        let column = format!(
            "{}.{}",
            quote_name_in(dialect, &self.handle),
            quote_name_in(dialect, &self.only.col.name)
        );
        build::condition(dialect, &column, &self.only)
    }
}

/// A test's values as people read them: "damaged, late", "over 40".
pub(in crate::shell) fn test_said(test: &Test, family: Family) -> String {
    let timely = family == Family::Time;
    match test {
        Test::Equals(v) => v.to_string(),
        Test::NotEquals(v) => format!("not {v}"),
        Test::OneOf(values) => values.join(", "),
        Test::Contains(v) => format!("holds {v}"),
        Test::Above(v) => format!("{} {v}", if timely { "after" } else { "over" }),
        Test::Below(v) => format!("{} {v}", if timely { "before" } else { "under" }),
        Test::AtLeast(v) => format!("{} {v}", if timely { "from" } else { "at least" }),
        Test::AtMost(v) => format!("{} {v}", if timely { "up to" } else { "at most" }),
        Test::IsNull => "is empty".to_owned(),
        Test::IsNotNull => "is not empty".to_owned(),
        Test::InLast { amount: 1, unit } => format!("in the last {}", unit.word(1)),
        Test::InLast { amount, unit } => format!("in the last {amount} {}", unit.word(*amount)),
        Test::PathEquals { value, .. } => value.to_string(),
    }
}

/// A column a query's rows can be held on, and the way to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct Reach {
    pub handle: Box<str>,
    pub through: Option<Joined>,
    pub col: Col,
    /// Held to that day and before, not from it on.
    pub until: bool,
}

/// Why a question can't be answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) enum Missing {
    /// Nothing is asked yet.
    Nothing,
    /// This filter needs a value.
    Value(SharedString),
    /// It can't be asked as it is, in a sentence.
    Wrong(SharedString),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::shell) struct Sheet {
    pub asks: Asks,
    pub look: Look,
    values: Values,
    pub extras: Vec<Extra>,
    /// The stretch of time its rows are gathered by, for now.
    pub by: Option<Step>,
    /// The column its rows are in the order of, for now, and whether from
    /// the largest.
    pub sorted: Option<(usize, bool)>,
}

/// A value ready to be written.
enum Ready<'a> {
    Nothing,
    Number(&'a str),
    Text(&'a str),
    Day(String),
    /// From the first, up to but not on the second.
    Within(Option<String>, String),
    Each(&'a [Box<str>]),
    AllBut(&'a [Box<str>]),
    Holds(&'a str),
    Between(Bounds),
}

impl Sheet {
    pub(in crate::shell) fn new(asks: Asks, look: Look) -> Self {
        Self {
            asks,
            look,
            ..Self::default()
        }
    }

    pub(in crate::shell) fn blank(&self, name: &str) -> Option<&Blank> {
        self.asks.blanks.iter().find(|b| &*b.name == name)
    }

    /// What `blank` holds: what the person set, or where it starts.
    pub(in crate::shell) fn value(&self, blank: &Blank) -> Value {
        self.values.of(blank)
    }

    pub(in crate::shell) fn set_value(&mut self, name: &str, value: Value) {
        self.values.set(name, value);
    }

    /// Goes back to where the filters start.
    pub(in crate::shell) fn restart(&mut self, name: &str) {
        self.values.restart(name);
    }

    /// The question's SQL with what was added for now, its blanks still
    /// blank.
    pub(in crate::shell) fn narrowed(&self, dialect: Dialect) -> Result<String, Missing> {
        if self.asks.sql.trim().is_empty() {
            return Err(Missing::Nothing);
        }
        let sql = self
            .extras
            .iter()
            .try_fold(self.asks.sql.to_string(), |sql, extra| {
                extra
                    .condition(dialect)
                    .and_then(|condition| blanks::narrowed(dialect, &sql, &condition))
                    .ok_or_else(|| {
                        Missing::Wrong(
                            format!("{} can\u{2019}t be added to this query.", extra.said().0)
                                .into(),
                        )
                    })
            })?;
        let Some(step) = self.by else {
            return Ok(sql);
        };
        stepped(dialect, &sql, step).ok_or_else(|| {
            Missing::Wrong(format!("This query can\u{2019}t be read by {}.", step.word()).into())
        })
    }

    /// Held to `value` and still gathered by a stretch as long: gathered by
    /// one that shows what happened within it.
    pub(in crate::shell) fn look_closer(&mut self, dialect: Dialect, value: &Value, today: Day) {
        let Value::One(text) = value else {
            return;
        };
        let days = Stretch::said(text, today).and_then(|held| {
            let until = held.until.unwrap_or_else(|| today.plus_days(1));
            Some(until.days_since(held.from?))
        });
        let closer = days
            .filter(|days| *days > 0)
            .and_then(|days| step_of(dialect, &self.asks.sql)?.for_a_stretch_of(days));
        if closer.is_some() {
            self.by = closer;
            // One that can't be read so is as it is.
            if self.narrowed(dialect).is_err() {
                self.by = None;
            }
        }
    }

    /// The SQL that answers it, every value in its place.
    pub(in crate::shell) fn sql(&self, dialect: Dialect, today: Day) -> Result<String, Missing> {
        let sql = self.narrowed(dialect)?;
        let sql = match self.sorted {
            Some((at, down)) => behind::sorted(dialect, &sql, at, down),
            None => sql,
        };
        self.fill(dialect, &sql, today, None)
    }

    /// The same question asking `sql` instead, its filters holding what
    /// they do.
    pub(in crate::shell) fn asking(&self, sql: &str) -> Self {
        Self {
            asks: Asks {
                sql: sql.into(),
                blanks: self.asks.blanks.clone(), // the new one's own
                built: None,
            },
            // The rest stands, but for the order: its columns may be others.
            look: self.look.clone(),
            values: self.values.clone(),
            extras: self.extras.clone(),
            by: self.by,
            sorted: None,
        }
    }

    /// Another statement over what this one reads, with the same filters
    /// holding the same values.
    pub(in crate::shell) fn over(
        &self,
        sql: String,
        look: Look,
        dialect: Dialect,
        catalog: &Catalog,
        search_path: &[&str],
    ) -> Self {
        let mut sheet = Self {
            asks: Asks {
                sql: sql.into(),
                // The new sheet's own: this one is gone back to.
                blanks: self.asks.blanks.clone(),
                built: None,
            },
            look,
            values: self.values.clone(),
            ..Self::default()
        };
        sheet.read_blanks(dialect, catalog, search_path);
        sheet
    }

    /// `sql` with the filters' values, the blank `moved` names holding that
    /// stretch instead.
    fn fill(
        &self,
        dialect: Dialect,
        sql: &str,
        today: Day,
        moved: Option<(&str, &Stretch)>,
    ) -> Result<String, Missing> {
        let (sql, _) = self.fill_noting(dialect, sql, today, moved)?;
        Ok(sql)
    }

    /// The question's own SQL, filled in, and where its filters are; as it
    /// is written while one of them needs a value. `None` with anything
    /// added to it for now, which isn't the question's.
    pub(in crate::shell) fn as_kept(
        &self,
        dialect: Dialect,
        today: Day,
    ) -> Option<(String, Box<[Filled]>)> {
        let plain = self.extras.is_empty() && self.by.is_none() && self.sorted.is_none();
        plain.then(|| {
            self.fill_noting(dialect, &self.asks.sql, today, None)
                .unwrap_or_else(|_| (self.asks.sql.to_string(), Box::default()))
        })
    }

    fn fill_noting(
        &self,
        dialect: Dialect,
        sql: &str,
        today: Day,
        moved: Option<(&str, &Stretch)>,
    ) -> Result<(String, Box<[Filled]>), Missing> {
        let values: Vec<(&Blank, Value)> = self
            .asks
            .blanks
            .iter()
            .map(|blank| (blank, self.value(blank)))
            .collect();
        let ready: Vec<(&str, Ready<'_>)> = values
            .iter()
            .map(|(blank, value)| {
                let ready = match moved {
                    Some((name, to)) if *blank.name == *name => days_of(to),
                    _ => ready(blank, value, today)?,
                };
                Ok((&*blank.name, ready))
            })
            .collect::<Result<_, Missing>>()?;
        let given = |name: &str| {
            let (_, ready) = ready.iter().find(|(known, _)| *known == name)?;
            Some(match ready {
                Ready::Nothing => Given::Nothing,
                Ready::Number(text) => Given::Number(text),
                Ready::Text(text) => Given::Text(text),
                Ready::Day(iso) => Given::Day(iso),
                Ready::Within(from, until) => Given::Within(from.as_deref(), until),
                Ready::Each(values) => Given::Each(values),
                Ready::AllBut(values) => Given::AllBut(values),
                Ready::Holds(text) => Given::Holds(text),
                Ready::Between(range) => {
                    Given::Between(range.low.as_ref().map(edge), range.high.as_ref().map(edge))
                }
            })
        };
        blanks::fill_noting(dialect, sql, given).map_err(|wrong| {
            let named = |name: &str| {
                let blank = self.blank(name);
                SharedString::from(
                    blank.map_or_else(|| format!(":{name}"), |b| b.called.to_string()),
                )
            };
            match &wrong {
                Unfilled::Needed(name) | Unfilled::Unknown(name) => Missing::Value(named(name)),
                Unfilled::OnlyOne(name) => {
                    Missing::Wrong(format!("{} takes one value here.", named(name)).into())
                }
                Unfilled::NotLeftOut(name) => Missing::Wrong(
                    format!("Nothing can be left out by {} here.", named(name)).into(),
                ),
                Unfilled::NotANumber(name) => {
                    Missing::Wrong(format!("{} takes a number.", named(name)).into())
                }
            }
        })
    }

    /// The SQL for the period before the one shown: as many days, just
    /// before the date it starts from. `None` where the question has no
    /// such date, or can't be held to end there.
    pub(in crate::shell) fn before(
        &self,
        dialect: Dialect,
        catalog: &Catalog,
        search_path: &[&str],
        today: Day,
    ) -> Option<String> {
        let sql = self.narrowed(dialect).ok()?;
        let found = blanks::blanks(dialect, &sql, catalog, search_path);
        let (blank, table, column) = found.iter().filter(|f| !f.picks).find_map(|f| {
            let blank = self.blank(&f.name)?;
            let (table, column) = f.column?;
            (blank.accepts == Accepts::Date).then_some((blank, table, column))
        })?;
        let holds = match self.value(blank) {
            Value::One(text) => Stretch::said(&text, today)?,
            _ => return None,
        };
        if let Some(before) = holds.before() {
            let before = Stretch::from(before);
            return self
                .fill(dialect, &sql, today, Some((&blank.name, &before)))
                .ok();
        }
        let since = holds.from?;
        // Whole weeks, so a week's days stand against the same days.
        let days = (today.days_since(since) + 1).max(1);
        let days = days + (7 - days % 7) % 7;
        let handle = blanks::reads(dialect, &sql, catalog, search_path)
            .into_iter()
            .find(|read| read.table.name == table.name)?
            .handle;
        let ends = Extra {
            handle,
            through: None,
            only: Only {
                col: Col {
                    table: 0,
                    // The condition's own copies.
                    name: column.name.clone(),
                    type_name: column.type_name.clone(),
                },
                holds: Holds::Fixed(Test::Below(since.iso().into())),
            },
        };
        let ended = blanks::narrowed(dialect, &sql, &ends.condition(dialect)?)?;
        let from = Stretch::since(since.plus_days(-days));
        self.fill(dialect, &ended, today, Some((&blank.name, &from)))
            .ok()
    }

    /// Reads the blanks of `sql` into the question: those it had keep what
    /// was said of them, new ones are read from the column each is held
    /// against, and those gone go.
    pub(in crate::shell) fn read_blanks(
        &mut self,
        dialect: Dialect,
        catalog: &Catalog,
        search_path: &[&str],
    ) {
        let found = blanks::blanks(dialect, &self.asks.sql, catalog, search_path);
        let blanks = found
            .iter()
            .map(|found| match self.blank(&found.name) {
                Some(known) => known.clone(), // moves to its new place in the list
                None => blank_of(found),
            })
            .collect();
        self.asks.blanks = blanks;
    }

    /// Keeps the filters added for now as the question's own: each asks
    /// for the value it holds.
    pub(in crate::shell) fn keep_extras(&mut self, dialect: Dialect) -> Result<(), Missing> {
        if let Some(step) = self.by.take() {
            self.keep_step(dialect, step)?;
        }
        for extra in std::mem::take(&mut self.extras) {
            self.keep_extra(dialect, &extra)?;
        }
        Ok(())
    }

    /// Has the question gather its rows by `step` from here on.
    fn keep_step(&mut self, dialect: Dialect, step: Step) -> Result<(), Missing> {
        let built = self.asks.built.as_ref().and_then(|built| {
            let mut built = built.clone(); // kept as it was, should it not do
            built.each.iter_mut().find(|each| each.by.is_some())?.by = Some(step);
            Some(built)
        });
        let sql = match &built {
            Some(built) => build::write(dialect, built),
            None => stepped(dialect, &self.asks.sql, step),
        };
        let cannot =
            || Missing::Wrong(format!("It can\u{2019}t be kept by {}.", step.word()).into());
        self.asks.sql = sql.ok_or_else(cannot)?.into();
        self.asks.built = built;
        Ok(())
    }

    fn keep_extra(&mut self, dialect: Dialect, extra: &Extra) -> Result<(), Missing> {
        let cannot = || {
            Missing::Wrong(
                format!("{} can\u{2019}t be kept on this question.", extra.said().0).into(),
            )
        };
        let asked = asked_of(&extra.only);
        let Some((value, against)) = asked else {
            // Nothing in it to ask for: it stays as it is.
            let condition = extra.condition(dialect).ok_or_else(cannot)?;
            self.asks.sql = blanks::narrowed(dialect, &self.asks.sql, &condition)
                .ok_or_else(cannot)?
                .into();
            self.asks.built = None;
            return Ok(());
        };
        let name = self.free_name(&extra.only.col.name);
        let only = Only {
            col: extra.only.col.clone(), // the filter's words still read it
            holds: Holds::Asked(against, name.as_str().into()),
        };
        let built = self
            .asks
            .built
            .as_ref()
            .and_then(|built| with_only(built, extra, &only));
        let sql = match &built {
            Some(built) => build::write(dialect, built),
            None => Extra {
                only,
                handle: extra.handle.clone(),
                through: extra.through.clone(),
            }
            .condition(dialect)
            .and_then(|condition| blanks::narrowed(dialect, &self.asks.sql, &condition)),
        };
        self.asks.sql = sql.ok_or_else(cannot)?.into();
        self.asks.built = built;
        let many = matches!(value, Value::Many(_));
        self.asks.blanks.push(Blank {
            accepts: Accepts::of_column(&extra.only.col.type_name, many),
            many,
            may_be_empty: true,
            ..Blank::named(&name)
        });
        self.set_value(&name, value);
        Ok(())
    }

    /// Holds its rows to `value` on `reach`'s column, as `filter`, which it
    /// has no blank for; whether it could.
    pub(in crate::shell) fn held_to(
        &mut self,
        dialect: Dialect,
        reach: Reach,
        filter: &Blank,
        value: Value,
        today: Day,
    ) -> bool {
        let timely = filter.accepts == Accepts::Date;
        // The day it goes up to is one of them.
        let past = || match &value {
            Value::One(day) => {
                let held = Stretch::said(day, today)?;
                let after = held.until.or_else(|| Some(held.from?.plus_days(1)))?;
                Some(after.iso())
            }
            _ => None,
        };
        let name = self.free_name(&filter.name);
        let holds = if reach.until {
            let Some(day) = past() else {
                return false;
            };
            Holds::Fixed(Test::Below(day.into()))
        } else {
            let against = if timely { Against::From } else { Against::Is };
            Holds::Asked(against, name.as_str().into())
        };
        let extra = Extra {
            handle: reach.handle,
            through: reach.through,
            only: Only {
                col: reach.col,
                holds,
            },
        };
        let sql = extra
            .condition(dialect)
            .and_then(|condition| blanks::narrowed(dialect, &self.asks.sql, &condition));
        let Some(sql) = sql else {
            return false;
        };
        self.asks.sql = sql.into();
        self.asks.built = None;
        if !reach.until {
            self.asks.blanks.push(Blank {
                name: name.as_str().into(),
                may_be_empty: true,
                changes: true,
                ..filter.clone() // its own: the dashboard's stays there
            });
            self.set_value(&name, value);
        }
        true
    }

    /// `name` as a blank no other has, in letters SQL reads back.
    pub(in crate::shell) fn free_name(&self, name: &str) -> String {
        let plain: String = name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let base = if plain.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            plain.to_lowercase()
        } else {
            format!("n{plain}")
        };
        blanks::numbered(&base, |tried| self.blank(tried).is_some())
    }
}

/// `asks` with `sql` in place of its own, each filter where `places` has
/// it filled in (at its start, where nobody noted), and what the filters
/// that have no place in it any more are called.
pub(in crate::shell) fn asking_instead(
    asks: Asks,
    sql: &str,
    places: Option<Box<[Filled]>>,
    source: &Source,
    today: Day,
) -> (Asks, Box<[Filled]>, Vec<String>) {
    let mut sheet = Sheet::new(asks, Look::default());
    let places = places
        .or_else(|| Some(sheet.as_kept(source.dialect, today)?.1))
        .unwrap_or_default();
    let had: Vec<(Box<str>, String)> = sheet
        .asks
        .blanks
        .iter()
        .map(|blank| (blank.name.clone(), blank.called.to_string())) // told after it is gone
        .collect();
    let (back, _) = blanks::with_blanks_back(source.dialect, sql, &places);
    sheet.asks.sql = back.into();
    // What was picked no longer writes this SQL.
    sheet.asks.built = None;
    let path: Vec<&str> = source.search_path.iter().map(|schema| &**schema).collect();
    sheet.read_blanks(source.dialect, &source.catalog, &path);
    let lost = had
        .into_iter()
        .filter(|(name, _)| sheet.blank(name).is_none())
        .map(|(_, called)| called)
        .collect();
    let left = places.into_iter();
    let left = left
        .filter(|place| sheet.blank(&place.name).is_some())
        .collect();
    (sheet.asks, left, lost)
}

/// `sql` with the time its rows are gathered by cut to `step` instead.
pub(in crate::shell) fn stepped(dialect: Dialect, sql: &str, step: Step) -> Option<String> {
    let behind = Behind::of(dialect, sql)?;
    let at = (0..behind.shown.len()).find(|at| behind.step(*at).is_some())?;
    behind.stepped(at, step, &[])
}

/// The stretch of time `sql` gathers its rows by, if it does.
fn step_of(dialect: Dialect, sql: &str) -> Option<Step> {
    let behind = Behind::of(dialect, sql)?;
    (0..behind.shown.len()).find_map(|at| behind.step(at))
}

/// The value a fixed condition would ask for, and how it is held.
fn asked_of(only: &Only) -> Option<(Value, Against)> {
    // The value moves from the filter to the blank: its own copy.
    match &only.holds {
        Holds::Fixed(Test::Equals(v)) => Some((Value::One(v.clone()), Against::Is)),
        Holds::Fixed(Test::OneOf(values)) => Some((Value::Many(values.to_vec()), Against::Is)),
        Holds::Fixed(Test::InLast { amount, unit })
            if *unit != sequelizer_engine::filter::Unit::Minute
                && *unit != sequelizer_engine::filter::Unit::Hour =>
        {
            let ago = format!("{amount} {} ago", unit.word(*amount));
            Some((Value::One(ago.into()), Against::From))
        }
        Holds::Fixed(_) | Holds::Asked(..) => None,
    }
}

/// `built` with `only` on the column `extra` reaches, joined to its table
/// where it isn't yet; `None` where the filter starts from a joined table.
fn with_only(built: &Built, extra: &Extra, only: &Only) -> Option<Built> {
    if extra.handle != built.table {
        return None;
    }
    let mut built = built.clone(); // the question's own stays as it was
    let table = match &extra.through {
        None => 0,
        Some(join) => join_place(&mut built, join),
    };
    let col = Col {
        table,
        name: only.col.name.clone(),
        type_name: only.col.type_name.clone(),
    };
    built.only.push(Only {
        col,
        holds: only.holds.clone(),
    });
    Some(built)
}

/// Where `join` stands among `built`'s tables, added if it isn't there.
pub(in crate::shell) fn join_place(built: &mut Built, join: &Joined) -> usize {
    if let Some(at) = built.joins.iter().position(|known| known == join) {
        return at + 1;
    }
    built.joins.push(join.clone()); // the picker keeps offering it
    built.joins.len()
}

/// A blank as its first sight in the SQL suggests.
fn blank_of(found: &blanks::Found<'_>) -> Blank {
    let blank = Blank::named(&found.name);
    if found.counts {
        return Blank {
            accepts: Accepts::Number,
            starts: "10".into(),
            ..blank
        };
    }
    let Some((table, column)) = found.column else {
        return Blank {
            may_be_empty: found.empties,
            ..blank
        };
    };
    // Compared whole, text is one of the values its column holds.
    let listed = found.picks
        && matches!(
            Family::of(&column.type_name),
            Family::Text | Family::Boolean | Family::Other
        );
    let accepts = Accepts::of_column(&column.type_name, listed);
    let from = (accepts == Accepts::List).then(|| source_of(&table.name, &column.name).into());
    Blank {
        accepts,
        from,
        many: accepts == Accepts::List && !found.empties,
        starts: if accepts == Accepts::Date {
            "30 days ago".into()
        } else {
            Box::default()
        },
        may_be_empty: accepts != Accepts::Date || found.empties,
        ..blank
    }
}

/// `schema.table.column`, as a list's source is kept.
pub(in crate::shell) fn source_of(table: &Name, column: &str) -> String {
    format!("{}.{}.{column}", table.schema, table.table)
}

/// The schema, table and column of a list's source, against the catalog:
/// a name may hold a dot.
pub(in crate::shell) fn source_in(catalog: &Catalog, source: &str) -> Option<(Name, Box<str>)> {
    catalog.tables().iter().find_map(|table| {
        let column = source
            .strip_prefix(&*table.name.schema)?
            .strip_prefix('.')?
            .strip_prefix(&*table.name.table)?
            .strip_prefix('.')?;
        let known = table.columns.iter().find(|c| *c.name == *column)?;
        // The caller's own: the catalog may be read again meanwhile.
        Some((table.name.clone(), known.name.clone()))
    })
}

/// A list's source as typed, whole: the schema may be left out where only
/// one table has the name.
pub(in crate::shell) fn source_typed(catalog: &Catalog, typed: &str) -> Option<String> {
    if let Some((table, column)) = source_in(catalog, typed) {
        return Some(source_of(&table, &column));
    }
    let mut found = catalog.tables().iter().filter_map(|table| {
        let column = typed.strip_prefix(&*table.name.table)?.strip_prefix('.')?;
        let known = table.columns.iter().any(|c| *c.name == *column);
        known.then(|| source_of(&table.name, column))
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn edge(bound: &Bound) -> (&str, bool) {
    (&bound.number, bound.with)
}

/// A stretch as its blank takes it.
fn days_of(held: &Stretch) -> Ready<'static> {
    match (held.from, held.until) {
        (from, Some(until)) => Ready::Within(from.map(Day::iso), until.iso()),
        (Some(from), None) => Ready::Day(from.iso()),
        (None, None) => Ready::Nothing,
    }
}

fn ready<'v>(blank: &Blank, value: &'v Value, today: Day) -> Result<Ready<'v>, Missing> {
    // Drawn words own their text.
    let called = || SharedString::from(blank.called.to_string());
    let all = value.all();
    let empty = all.iter().all(|v| v.trim().is_empty());
    if empty {
        return if blank.may_be_empty {
            Ok(Ready::Nothing)
        } else {
            Err(Missing::Value(called()))
        };
    }
    let first = all.first().map_or("", |v| &**v);
    match value {
        Value::AllBut(_) => return Ok(Ready::AllBut(all)),
        Value::Holds(_) => return Ok(Ready::Holds(first)),
        Value::Range(_) => {
            let range = Bounds::said(first).map(Ready::Between);
            let wrong = || format!("{} takes a range, such as 10 to 50.", called());
            return range.ok_or_else(|| Missing::Wrong(wrong().into()));
        }
        Value::Any | Value::One(_) | Value::Many(_) => {}
    }
    Ok(match blank.accepts {
        Accepts::Number => Ready::Number(first),
        Accepts::Text => Ready::Text(first),
        Accepts::Date => days_of(&Stretch::said(first, today).ok_or_else(|| {
            Missing::Wrong(
                format!(
                    "{} takes a time, such as last month, 2025 or 2026-10-05.",
                    called()
                )
                .into(),
            )
        })?),
        Accepts::List => Ready::Each(all),
    })
}

/// What a filter's pill says it holds.
pub(in crate::shell) fn value_said(blank: &Blank, value: &Value, today: Day) -> String {
    let left_out = matches!(value, Value::AllBut(_));
    match (value.all(), blank.accepts) {
        ([], _) if blank.may_be_empty => "Any".to_owned(),
        ([], _) => "Needed".to_owned(),
        ([typed], Accepts::Date) => match (Day::said(typed, today), Stretch::said(typed, today)) {
            (Some(day), _) if &**typed != "yesterday" => format!("{} {}", day.short(), day.year),
            // Two dates are said as dates; the rest in the words typed.
            (_, Some(held)) if typed.matches('-').count() > 1 => held.days(today),
            _ => called(typed),
        },
        ([part], _) if matches!(value, Value::Holds(_)) => format!("holds \u{201c}{part}\u{201d}"),
        ([one], _) if left_out => format!("not {one}"),
        ([one], _) => one.to_string(),
        ([first, rest @ ..], _) if left_out => format!("not {first} or {} more", rest.len()),
        ([first, rest @ ..], _) => format!("{first} and {} more", rest.len()),
    }
}

#[cfg(test)]
#[path = "sheet_tests.rs"]
mod tests;
