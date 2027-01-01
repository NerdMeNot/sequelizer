//! What a press on an answer offers: the rows a figure was made of, the
//! same by a shorter stretch of time or by something else, a value alone
//! or left out, another order, the record a key points at. Worked out from
//! the SQL (`sequelizer-sql`'s `behind`), so it is the same however the
//! question was made. No drawing and nothing read.

use sequelizer_context::ask::period::Day;
use sequelizer_context::facts::Facts;
use sequelizer_context::{Name, Table};
use sequelizer_engine::chart::{Chart, Held, Look};
use sequelizer_engine::filter::{Family, Test};
use sequelizer_engine::question::{Col, Holds, Only, Step, called};
use sequelizer_sql::behind::{Behind, Made};
use sequelizer_sql::blanks::{self, Reads};
use sequelizer_sql::why::{Against, Side, Stretches, ways, write};
use sequelizer_sql::{Dialect, quote_name_in};

use super::sheet::{Extra, Sheet, test_said};
use super::today;
use crate::charts::{Drawn, Listed, Pressed};
use crate::editor::Source;
use crate::shell::why::{Other, WhyAsked};
use crate::units::{figure, grouped};

/// The most tables pointing at a record that are offered.
const POINTING: usize = 5;
/// The longest a value is said in a menu.
const SAID: usize = 28;

/// An answer looked into, for a page of its own.
#[derive(Debug, Clone)]
pub(in crate::shell) struct Closer {
    pub name: String,
    pub sheet: Sheet,
    /// How it is drawn is settled; otherwise its rows say.
    pub drawn: bool,
    /// Why a figure of it changed, looked into at once.
    pub why: Option<Box<WhyAsked>>,
}

/// What an offer does.
#[derive(Debug, Clone)]
pub(in crate::shell) enum Does {
    Look(Box<Closer>),
    /// Told apart by a column picked next, over the rows with these
    /// values, which are called so.
    Break(Held, String),
    /// A filter for now.
    Keep(Box<Extra>),
    Sort(Option<(usize, bool)>),
    Copy(Box<str>),
    /// This filter of the dashboard holds this from here on; empty again
    /// where it does already.
    Filter(Box<str>, Option<Box<str>>),
    /// Why the figure is another than the time before.
    Why(Box<WhyAsked>),
    /// Something that happened then is marked, on every chart.
    Mark(Day),
    /// In a conversation: drawn as this from here on.
    Draw(Chart),
    /// In a conversation: these words in the question box, to go on from.
    Ask(String),
}

#[derive(Debug, Clone)]
pub(in crate::shell) struct Offer {
    pub said: String,
    pub does: Does,
}

impl Offer {
    fn new(said: impl Into<String>, does: Does) -> Self {
        Self {
            said: said.into(),
            does,
        }
    }

    fn look(said: impl Into<String>, closer: Closer) -> Self {
        Self::new(said, Does::Look(Box::new(closer)))
    }
}

/// What was pressed, and what can be done with it, in groups.
#[derive(Debug, Clone)]
pub(in crate::shell) struct Offers {
    pub title: String,
    pub said: Option<String>,
    pub groups: Vec<Vec<Offer>>,
}

impl Offers {
    /// What asks why it changed, where that is offered.
    pub(in crate::shell) fn why(self) -> Option<WhyAsked> {
        let mut offers = self.groups.into_iter().flatten();
        offers.find_map(|offer| match offer.does {
            Does::Why(asked) => Some(*asked),
            _ => None,
        })
    }
}

/// A share as people say one: "36%", "0.4%".
fn percent(part: f64) -> String {
    if part > 0. && part < 1. {
        format!("{part:.1}%")
    } else {
        format!("{part:.0}%")
    }
}

/// A question as it is asked, whatever came of it.
#[derive(Clone, Copy)]
pub(in crate::shell) struct Asking<'a> {
    pub name: &'a str,
    pub sheet: &'a Sheet,
    pub source: &'a Source,
}

/// The same figures over the stretch of time before: how it is asked, what
/// that stretch and this one are called, and how many days each has.
pub(in crate::shell) struct Earlier {
    pub sql: String,
    pub said: String,
    pub now: String,
    pub days: Option<(i64, i64)>,
}

/// An answer, and the question it is to.
pub(in crate::shell) struct Looked<'a> {
    /// What is known of a table.
    pub known: &'a dyn Fn(&Name) -> Option<&'a Facts>,
    /// Where the answer has a time of its own but no column says it.
    pub earlier: Option<Earlier>,
    pub to: Asking<'a>,
    pub listed: &'a Listed,
    pub drawn: &'a Drawn,
}

/// The statement in its parts, and the tables it reads.
struct Read<'a> {
    behind: Behind<'a>,
    reads: Vec<Reads<'a>>,
}

impl Asking<'_> {
    /// The figure for the period before, where the question shows it.
    pub(in crate::shell) fn earlier(&self) -> Option<Earlier> {
        let before = || {
            let catalog = &self.source.catalog;
            self.sheet
                .before(self.dialect(), catalog, &self.path(), today())
        };
        let sql = self.sheet.look.before.then(before).flatten()?;
        Some(Earlier {
            sql,
            said: "the period before".to_owned(),
            now: self.name.to_owned(),
            days: None,
        })
    }

    const fn dialect(&self) -> Dialect {
        self.source.dialect
    }

    fn path(&self) -> Vec<&str> {
        self.source.search_path.iter().map(|s| &**s).collect()
    }

    /// The same told apart by `column` alone, over the rows with these
    /// values: what "By something else" comes to.
    pub(in crate::shell) fn broken_by(
        &self,
        (handle, column): (&str, &str),
        step: Option<Step>,
        (held, which): (&Held, &str),
    ) -> Option<Closer> {
        let sql = self.sheet.narrowed(self.dialect()).ok()?;
        let behind = Behind::of(self.dialect(), &sql)?;
        let quoted = |name| quote_name_in(self.dialect(), name);
        let written = format!("{}.{}", quoted(handle), quoted(column));
        let sql = behind.broken_by(&written, column, step, &values_of(held))?;
        let by = step.map_or_else(|| column.replace('_', " "), |step| step.word().to_owned());
        let name = if which.is_empty() {
            format!("{} by {by}", self.name)
        } else {
            format!("{}, {which}, by {by}", self.name)
        };
        Some(self.over(name, sql, None))
    }

    fn over(&self, name: String, sql: String, chart: Option<Chart>) -> Closer {
        let look = chart.map_or_else(Look::default, Look::of);
        Closer {
            name,
            sheet: self.sheet.over(
                sql,
                look,
                self.dialect(),
                &self.source.catalog,
                &self.path(),
            ),
            drawn: chart.is_some(),
            why: None,
        }
    }
}

impl Looked<'_> {
    fn read<'s>(&'s self, sql: &'s str) -> Option<Read<'s>> {
        let behind = Behind::of(self.to.dialect(), sql)?;
        // A statement read otherwise than the server did is no guide.
        let shown = self.listed.columns.len();
        let as_answered = if behind.sums_up {
            behind.shown.len() == shown
        } else {
            behind.shown.len() <= shown
        };
        as_answered.then(|| Read {
            reads: blanks::reads(
                self.to.dialect(),
                sql,
                &self.to.source.catalog,
                &self.to.path(),
            ),
            behind,
        })
    }

    /// What a press offers; `None` where there is nothing to do.
    pub(in crate::shell) fn offers(&self, pressed: Pressed) -> Option<Offers> {
        let sql = self.to.sheet.narrowed(self.to.dialect()).ok()?;
        let read = self.read(&sql);
        let offers = match pressed {
            Pressed::Mark { at, part } => self.of_mark(&read?, at, part)?,
            Pressed::Cell { row, column } => self.of_cell(read.as_ref(), row, column)?,
            Pressed::Head(column) => self.of_head(read.as_ref(), column)?,
        };
        let groups: Vec<Vec<Offer>> = offers
            .groups
            .into_iter()
            .filter(|group| !group.is_empty())
            .collect();
        groups.first()?;
        Some(Offers { groups, ..offers })
    }

    // ---- A mark ----

    fn of_mark(&self, read: &Read<'_>, at: usize, part: Option<usize>) -> Option<Offers> {
        let (held, value) = self.drawn.held(self.listed, at, part)?;
        // A mark that stands for several of the query's own groups, but for
        // the series it is made of, is no one thing to look into.
        let shown = read.behind.shown.iter();
        let told = shown.filter(|shown| !shown.figure).count();
        let of_series = usize::from(part.is_none() && self.drawn.series() > 1);
        if read.behind.sums_up && told > held.len() + of_series {
            return None;
        }
        let title = self.said(&read.behind, &held);
        let one = match held.as_slice() {
            // The series, where a mark is a part of one.
            [.., (column, value)] => self.only(read, *column, value.as_deref()),
            [] => Vec::new(),
        };
        let measure = self.measure(&read.behind);
        let said = value.map(|value| match measure {
            Some(name) => format!("{} {name}", figure(value)),
            None => figure(value),
        });
        let said = said.zip(value).map(|(said, value)| {
            let part = self.drawn.part_of_whole(value).filter(|_| !held.is_empty());
            part.map_or_else(
                || said.clone(),
                |part| format!("{said}, {} of all", percent(part)),
            )
        });
        Some(Offers {
            title: title.unwrap_or_else(|| self.to.name.to_owned()),
            said,
            groups: vec![
                self.why(read, &held, None).into_iter().collect(),
                self.closer(read, &held),
                one,
                self.mark(at).into_iter().collect(),
            ],
        })
    }

    /// Marking what happened in the stretch of time at `at`.
    fn mark(&self, at: usize) -> Option<Offer> {
        let day = self.drawn.along_time()?.begins(at)?;
        Some(Offer::new("Mark an event here\u{2026}", Does::Mark(day)))
    }

    /// Why the figure at `figure` (the only one, else) isn't what it was
    /// the stretch of time before.
    fn why(&self, read: &Read<'_>, held: &Held, figure: Option<usize>) -> Option<Offer> {
        let behind = &read.behind;
        let mut figures = (0..behind.shown.len()).filter(|at| {
            let shown = behind.shown.get(*at);
            shown.is_some_and(|shown| shown.figure)
        });
        let figure = match figure {
            Some(at) => figures.find(|known| *known == at)?,
            None => figures.next().filter(|_| figures.next().is_none())?,
        };
        let dialect = self.to.dialect();
        let ways = ways(dialect, &read.reads, &self.to.source.catalog, self.known);
        let sums = matches!(behind.made().get(figure), Some(Made::Sum));
        let asked = |sql: String| {
            let closer = self.to.over(String::new(), sql, None);
            closer.sheet.sql(dialect, today()).ok()
        };
        let values = values_of(held);
        let timed = held.iter().find_map(|(at, value)| {
            let day = value.as_ref()?.get(..10)?;
            Some((*at, behind.step(*at)?, Day::said(day, today())?))
        });
        let mut within = None;
        let (title, so_far, others) = if let Some((at, step, from)) = timed {
            let rest: Vec<(usize, Option<&str>)> = values
                .iter()
                .filter(|(held, _)| *held != at)
                .copied()
                .collect();
            // Before the first stretch shown nothing is known: it would only
            // seem to have had none.
            let first = (self.listed.rows.iter())
                .filter_map(|row| Day::said(row.get(at)?.as_deref()?.get(..10)?, today()))
                .min()?;
            let side = |(from, until)| Side {
                behind,
                held: &rest,
                within: Some((at, from, until)),
            };
            let mut so_far = false;
            within = Stretches::of(step, from, Against::Before, today())
                .map(|two| (two.now.0, two.now.1.plus_days(-1)));
            let others = [Against::Before, Against::Longer, Against::Usual]
                .into_iter()
                .filter_map(|against| {
                    let two = match against {
                        Against::Usual => Stretches::against_usual(step, from, first, today()),
                        _ => Stretches::of(step, from, against, today()),
                    }?;
                    if two.before.0 < first {
                        return None;
                    }
                    let day = two.before.0.iso();
                    so_far |= two.so_far;
                    let sql = write(dialect, figure, side(two.now), side(two.before), &ways)?;
                    Some(Other {
                        against,
                        said: against_said(against, step, (&day, two.many)),
                        sql: asked(sql)?,
                        days: (against != Against::Usual).then(|| two.days()),
                        many: two.many,
                    })
                });
            let others: Vec<Other> = others.collect();
            (self.said(behind, held)?, so_far, others)
        } else {
            let earlier = self.earlier.as_ref().filter(|_| held.is_empty())?;
            let before = Behind::of(dialect, &earlier.sql)?;
            let side = |behind| Side {
                behind,
                held: &[],
                within: None,
            };
            let sql = write(dialect, figure, side(behind), side(&before), &ways)?;
            let other = Other {
                against: Against::Before,
                said: earlier.said.clone(),
                sql: asked(sql)?,
                days: earlier.days,
                many: 1,
            };
            (earlier.now.clone(), false, vec![other])
        };
        others.first()?;
        let name = self.listed.columns.get(figure).map_or("", |name| &**name);
        let told = !matches!(name, "count" | "sum" | "avg" | "min" | "max");
        let asked = WhyAsked {
            title,
            measure: if told {
                name.replace('_', " ")
            } else {
                String::new()
            },
            sums,
            so_far,
            within,
            others,
            ways: ways.into_iter().map(|way| (way.said, way.column)).collect(),
        };
        Some(Offer::new("Why did it change?", Does::Why(Box::new(asked))))
    }

    /// The name of the one figure the answer has.
    fn measure(&self, behind: &Behind<'_>) -> Option<String> {
        let figures = behind.shown.iter().zip(&self.listed.columns);
        let mut names = figures.filter(|(shown, _)| shown.figure);
        let (_, name) = names.next()?;
        let told = !matches!(&**name, "count" | "sum" | "avg" | "min" | "max");
        (names.next().is_none() && told).then(|| name.replace('_', " "))
    }

    /// The rows with these values, the same by a shorter time, and by
    /// something else.
    fn closer(&self, read: &Read<'_>, held: &Held) -> Vec<Offer> {
        let behind = &read.behind;
        let values: Vec<(usize, Option<&str>)> = held
            .iter()
            .map(|(at, value)| (*at, value.as_deref()))
            .collect();
        let which = self.said(behind, held);
        let named = |what: &str| match &which {
            Some(which) => format!("{what}, {which}"),
            None => what.to_owned(),
        };
        let rows = behind.rows(&values).map(|sql| {
            let what = read
                .reads
                .first()
                .map_or_else(|| "Rows".to_owned(), |read| called(&read.table.name.table));
            let closer = self.to.over(named(&what), sql, Some(Chart::Table));
            Offer::look("See the rows", closer)
        });
        if !behind.sums_up {
            return rows.into_iter().collect();
        }
        let cut = held
            .iter()
            .find_map(|(at, value)| Some((*at, behind.step(*at)?, value.as_ref()?)));
        let shorter = cut.into_iter().flat_map(|(at, step, _)| {
            let whole_days = self.whole_days(read, at);
            finer(step, whole_days)
                .iter()
                .filter_map(move |step| Some((*step, behind.stepped(at, *step, &values_of(held))?)))
        });
        let shorter = shorter.map(|(step, sql)| {
            let chart = match self.to.sheet.look.chart {
                // Of one part, there is nothing to stack.
                Chart::Stacked if held.len() > 1 => Some(Chart::Columns),
                chart @ (Chart::Columns | Chart::Line | Chart::Area | Chart::Stacked) => {
                    Some(chart)
                }
                _ => None,
            };
            let closer = self.to.over(named(self.to.name), sql, chart);
            Offer::look(format!("By {}", step.word()), closer)
        });
        let broken = (!read.reads.is_empty()).then(|| {
            // The picker's own copy of what was pressed.
            let which = which.clone().unwrap_or_default();
            Offer::new(
                "By something else\u{2026}",
                Does::Break(held.clone(), which),
            )
        });
        rows.into_iter().chain(shorter).chain(broken).collect()
    }

    /// The stretch of time the answer's rows are gathered by, and whether
    /// it could be by the hour too.
    pub(in crate::shell) fn gathered(&self) -> Option<(Step, bool)> {
        let sql = self.to.sheet.narrowed(self.to.dialect()).ok()?;
        let read = self.read(&sql)?;
        if !read.behind.sums_up {
            return None;
        }
        let shown = 0..read.behind.shown.len();
        shown.into_iter().find_map(|at| {
            let step = read.behind.step(at)?;
            // One made of its year and month has no days to go to.
            read.behind.stepped(at, Step::Day, &[])?;
            Some((step, !self.whole_days(&read, at)))
        })
    }

    /// A column of dates has no hours in it.
    fn whole_days(&self, read: &Read<'_>, at: usize) -> bool {
        let name = self.listed.columns.get(at).map_or("", |name| &**name);
        let column = read.behind.column(at, name, &read.reads);
        column.is_none_or(|(_, column)| column.type_name.eq_ignore_ascii_case("date"))
    }

    // ---- A cell ----

    fn of_cell(&self, read: Option<&Read<'_>>, row: usize, column: usize) -> Option<Offers> {
        let value = self.listed.rows.get(row)?.get(column)?.as_deref();
        let name = self.listed.columns.get(column)?;
        let step = read.and_then(|read| read.behind.step(column));
        let said = value.map_or_else(|| "empty".to_owned(), |value| moment_said(value, step));
        let copy = value.map(|value| Offer::new("Copy", Does::Copy(value.into())));
        let Some(read) = read else {
            return Some(Offers {
                title: said,
                said: None,
                groups: vec![copy.into_iter().collect()],
            });
        };
        let told = |at: &usize| !read.behind.shown.get(*at).is_some_and(|shown| shown.figure);
        let mut groups = Vec::new();
        if read.behind.sums_up {
            let held: Held = (0..self.listed.columns.len())
                .filter(told)
                .map(|at| {
                    let value = self.listed.rows.get(row).and_then(|row| row.get(at));
                    (at, value.cloned().flatten()) // what is held is kept apart
                })
                .collect();
            let figure = (!told(&column)).then_some(column);
            groups.push(self.why(read, &held, figure).into_iter().collect());
            groups.push(self.closer(read, &held));
        } else {
            groups.push(self.records(read, column, value));
        }
        if told(&column) && step.is_none() {
            groups.push(self.only(read, column, value));
        }
        groups.push(copy.into_iter().collect());
        Some(Offers {
            title: said,
            said: Some(called(name)),
            groups,
        })
    }

    /// The record a key points at, and those that point at this one.
    fn records(&self, read: &Read<'_>, at: usize, value: Option<&str>) -> Vec<Offer> {
        let name = self.listed.columns.get(at).map_or("", |name| &**name);
        let (Some(value), Some((from, column))) =
            (value, read.behind.column(at, name, &read.reads))
        else {
            return Vec::new();
        };
        let alone = |columns: &[Box<str>]| matches!(columns, [one] if *one == column.name);
        let to = from.table.references.iter().filter_map(|reference| {
            let [key] = &*reference.target_columns else {
                return None;
            };
            alone(&reference.columns).then(|| {
                let said = format!("Open it in {}", reference.target.table);
                Offer::look(said, self.with_value(&reference.target, key, value))
            })
        });
        let pointing = |table: &Table| {
            let pointing = table.references.iter().find_map(|reference| {
                let [key] = &*reference.columns else {
                    return None;
                };
                let here = reference.target == from.table.name && alone(&reference.target_columns);
                here.then_some(key)
            })?;
            let said = format!("Its {}", table.name.table.replace('_', " "));
            Some(Offer::look(
                said,
                self.with_value(&table.name, pointing, value),
            ))
        };
        let tables = self.to.source.catalog.tables().iter();
        to.chain(tables.filter_map(pointing).take(POINTING))
            .collect()
    }

    /// The rows of `table` whose `column` is `value`.
    fn with_value(&self, table: &Name, column: &str, value: &str) -> Closer {
        let quoted = |name| quote_name_in(self.to.dialect(), name);
        let from = format!(
            "SELECT *\nFROM {}.{}",
            quoted(&table.schema),
            quoted(&table.table)
        );
        let only = Only {
            col: Col {
                table: 0,
                name: column.into(),
                type_name: Box::default(),
            },
            holds: Holds::Fixed(Test::Equals(value.into())),
        };
        let sql = sequelizer_sql::build::condition(self.to.dialect(), &quoted(column), &only)
            .map(|held| format!("{from}\nWHERE {held}"));
        let name = format!(
            "{}, {} {}",
            called(&table.table),
            column.replace('_', " "),
            short(value)
        );
        Closer {
            name,
            sheet: Sheet::default().over(
                sql.unwrap_or(from),
                Look::of(Chart::Table),
                self.to.dialect(),
                &self.to.source.catalog,
                &self.to.path(),
            ),
            drawn: true,
            why: None,
        }
    }

    // ---- One value ----

    /// Only this value, or everything but it, where its column is a
    /// table's own.
    fn only(&self, read: &Read<'_>, at: usize, value: Option<&str>) -> Vec<Offer> {
        let name = self.listed.columns.get(at).map_or("", |name| &**name);
        if read.behind.step(at).is_some() {
            return Vec::new();
        }
        let Some((from, column)) = read.behind.column(at, name, &read.reads) else {
            return Vec::new();
        };
        let family = Family::of(&column.type_name);
        let keep = |test: Test| {
            Does::Keep(Box::new(Extra {
                // The filter's own copies: it outlives the menu.
                handle: from.handle.clone(),
                through: None,
                only: Only {
                    col: Col {
                        table: 0,
                        name: column.name.clone(),
                        type_name: column.type_name.clone(),
                    },
                    holds: Holds::Fixed(test),
                },
            }))
        };
        let Some(value) = value else {
            return vec![
                Offer::new("Only empty ones", keep(Test::IsNull)),
                Offer::new("Leave out empty ones", keep(Test::IsNotNull)),
            ];
        };
        let mut offers = Vec::new();
        // A code or a key is a name: nothing is over one.
        let measured = family == Family::Number && self.listed.is_figure(at);
        if measured || family == Family::Time {
            for test in [Test::Above(value.into()), Test::Below(value.into())] {
                let said = test_said(&test, family).replace(value, &moment_said(value, None));
                offers.push(Offer::new(format!("Only {said}"), keep(test)));
            }
        }
        if !matches!(family, Family::Time | Family::Json) {
            let said = short(value);
            offers.push(Offer::new(
                format!("Only {said}"),
                keep(Test::Equals(value.into())),
            ));
            offers.push(Offer::new(
                format!("Leave out {said}"),
                keep(Test::NotEquals(value.into())),
            ));
        }
        offers
    }

    /// The values pressed, each with the columns it is one of, for a
    /// filter to be matched to: its own, and the one its key points at.
    pub(in crate::shell) fn values(&self, pressed: Pressed) -> Vec<(Vec<String>, Box<str>)> {
        let Ok(sql) = self.to.sheet.narrowed(self.to.dialect()) else {
            return Vec::new();
        };
        let Some(read) = self.read(&sql) else {
            return Vec::new();
        };
        let held = match pressed {
            Pressed::Mark { at, part } => self.drawn.held(self.listed, at, part),
            Pressed::Cell { row, column } => {
                let value = self.listed.rows.get(row).and_then(|row| row.get(column));
                // Held apart from the rows, as a mark's are.
                value.map(|value| (vec![(column, value.clone())], None))
            }
            Pressed::Head(_) => None,
        };
        let one = |(at, value): (usize, Option<Box<str>>)| {
            let name = self.listed.columns.get(at)?;
            let (from, column) = read.behind.column(at, name, &read.reads)?;
            if read.behind.step(at).is_some() {
                return None;
            }
            let own = format!("{}.{}", from.table.name, column.name);
            let pointed = from.table.references.iter().filter_map(|reference| {
                match (&*reference.columns, &*reference.target_columns) {
                    ([here], [there]) if *here == column.name => {
                        Some(format!("{}.{there}", reference.target))
                    }
                    _ => None,
                }
            });
            Some((std::iter::once(own).chain(pointed).collect(), value?))
        };
        held.map_or_default(|(held, _)| held.into_iter().filter_map(one).collect())
    }

    // ---- A column ----

    fn of_head(&self, read: Option<&Read<'_>>, at: usize) -> Option<Offers> {
        let name = self.listed.columns.get(at)?;
        let column = read.and_then(|read| read.behind.column(at, name, &read.reads));
        let (up, down) = match column.map(|(_, column)| Family::of(&column.type_name)) {
            Some(Family::Text) => ("A to Z", "Z to A"),
            Some(Family::Time) => ("Oldest first", "Newest first"),
            _ => ("Smallest first", "Largest first"),
        };
        let sort = [(up, false), (down, true)].map(|(said, down)| {
            let way = Some((at, down));
            (said, way)
        });
        let sorted = self.to.sheet.sorted;
        let sort = sort
            .into_iter()
            .filter(|(_, way)| *way != sorted)
            .map(|(said, way)| Offer::new(said, Does::Sort(way)))
            .chain(
                sorted
                    .filter(|(by, _)| *by == at)
                    .map(|_| Offer::new("As it was", Does::Sort(None))),
            )
            .collect();
        let told = read.map(|read| self.of_column(read, at, name));
        Some(Offers {
            title: called(name),
            said: column.map(|(_, column)| column.type_name.to_string()),
            groups: vec![sort, told.unwrap_or_default()],
        })
    }

    /// What a listing's column holds, in all.
    fn of_column(&self, read: &Read<'_>, at: usize, name: &str) -> Vec<Offer> {
        let column = read.behind.column(at, name, &read.reads);
        let family = column.map_or(Family::Other, |(_, column)| Family::of(&column.type_name));
        let words = name.replace('_', " ");
        let counted = |step: Option<Step>| read.behind.counted_by(at, name, step);
        match family {
            Family::Time => counted(Some(Step::Month))
                .map(|sql| {
                    let name = format!("{} by month", self.to.name);
                    Offer::look("How many over time", self.to.over(name, sql, None))
                })
                .into_iter()
                .collect(),
            // A document is no one value.
            Family::Json => Vec::new(),
            _ => {
                let each = counted(None).map(|sql| {
                    let name = format!("{} by {words}", self.to.name);
                    Offer::look("How many of each", self.to.over(name, sql, None))
                });
                let summed = (family == Family::Number)
                    .then(|| read.behind.summed(at, name))
                    .flatten()
                    .map(|sql| {
                        let name = format!("{}, {words} summed up", self.to.name);
                        Offer::look(
                            "Total, average, smallest, largest",
                            self.to.over(name, sql, Some(Chart::Table)),
                        )
                    });
                each.into_iter().chain(summed).collect()
            }
        }
    }

    // ---- Said ----

    /// The values held, as people say them: "October 2026, late".
    fn said(&self, behind: &Behind<'_>, held: &Held) -> Option<String> {
        let said: Vec<String> = held
            .iter()
            .map(|(at, value)| {
                if let Some(value) = value {
                    return moment_said(value, behind.step(*at));
                }
                let name = self.listed.columns.get(*at).map_or("", |name| &**name);
                format!("no {}", name.replace('_', " "))
            })
            .collect();
        (!said.is_empty()).then(|| said.join(", "))
    }
}

fn values_of(held: &Held) -> Vec<(usize, Option<&str>)> {
    held.iter()
        .map(|(at, value)| (*at, value.as_deref()))
        .collect()
}

/// The shorter stretches worth seeing one of `step` by.
const fn finer(step: Step, whole_days: bool) -> &'static [Step] {
    match (step, whole_days) {
        (Step::Year, _) => &[Step::Quarter, Step::Month],
        (Step::Quarter, _) => &[Step::Month, Step::Week],
        (Step::Month, _) => &[Step::Week, Step::Day],
        (Step::Week, _) => &[Step::Day],
        (Step::Day, false) => &[Step::Hour],
        (Step::Day, true) | (Step::Hour, _) => &[],
    }
}

/// A value as a menu says it: a moment by the stretch it starts, a number
/// with its thousands apart, a long text by its start.
/// What a stretch is held against: "1 Mar 2013", or "the usual day (28
/// before it)".
fn against_said(against: Against, step: Step, (day, many): (&str, i32)) -> String {
    match against {
        Against::Usual => format!("the usual {} ({many} before it)", step.word()),
        _ => moment_said(day, Some(step)),
    }
}

fn moment_said(value: &str, step: Option<Step>) -> String {
    let day = value.get(..10).and_then(|day| Day::said(day, today()));
    let (Some(step), Some(day)) = (step, day) else {
        // A number that names something is left as it is written.
        return short(value);
    };
    match step {
        Step::Year => day.year.to_string(),
        Step::Quarter => format!("Q{} {}", (day.month - 1) / 3 + 1, day.year),
        Step::Month => format!("{} {}", day.month_name(), day.year),
        Step::Week => format!("the week of {} {}", day.short(), day.year),
        Step::Day => format!("{} {}", day.short(), day.year),
        Step::Hour => {
            let time = value.get(11..16).unwrap_or("00:00");
            format!("{} {}, {time}", day.short(), day.year)
        }
    }
}

pub(in crate::shell) fn short(value: &str) -> String {
    let line = value.lines().next().unwrap_or_default();
    if line.chars().count() <= SAID && line.len() == value.len() {
        return line.to_owned();
    }
    let start: String = line.chars().take(SAID).collect();
    format!("{}\u{2026}", start.trim_end())
}

/// "First 2,000 rows".
pub(in crate::shell) fn first_said(rows: usize) -> String {
    let rows = u64::try_from(rows).unwrap_or(u64::MAX);
    format!("First {} rows", grouped(rows))
}

#[cfg(test)]
#[path = "drill_tests.rs"]
mod tests;
