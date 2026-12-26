//! What is worth changing on a server, worked out from its own
//! statistics: the driver reads the facts ([`Facts`]), [`findings`] says
//! what they add up to. Nothing here runs anything or guesses past the
//! numbers: a saving is an estimate until it is tried, and says so.
//!
//! An index is worth making when a query that takes real time reads a
//! whole table to keep a few of its rows. What it would save is the share
//! of the query's time its plan puts on that read, less what reading the
//! few rows through an index costs by the same measure.

use std::collections::HashSet;

mod said;
#[cfg(test)]
mod tests;
mod trial;

pub use said::{span_said, time_said};
pub use trial::{
    CantTry, Change, Comparison, Day, Made, Same, Trial, TrialStep, Tried, by_day, compared,
    median, since,
};

/// Reading one page through an index, and one row, in the planner's own
/// units (its defaults).
const PAGE_COST: f64 = 4.0;
const ROW_COST: f64 = 0.015;
/// The pages an index is walked down through before its first row.
const DEPTH: f64 = 2.0;
/// Less time given back in a day than this isn't worth a person's.
const LEAST_MS: f64 = 5_000.0;
/// Nor is a query made less than this much faster.
const LEAST_SHARE: f64 = 0.3;
/// A table smaller than this is quick to read whole.
const LEAST_ROWS: u64 = 1_000;
/// More of a table than this is read faster whole than through an index.
const FEW: f64 = 0.1;
/// The columns an index is made of, at most.
const WIDEST: usize = 3;
/// How long an index goes unread before it is called unused, in days, and
/// how large it is before that matters.
const UNREAD_DAYS: f64 = 14.0;
const UNREAD_BYTES: u64 = 1 << 20;
/// A table is worth a vacuum from this share and count of dead rows.
const DEAD_SHARE: f64 = 0.1;
const DEAD_ROWS: u64 = 10_000;

const DAY_SECS: f64 = 86_400.0;

/// Everything the findings are worked out from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    /// The seconds the queries' calls and times cover.
    pub span: f64,
    /// The time every query took over that span, in milliseconds.
    pub busy_ms: f64,
    pub queries: Vec<Query>,
    pub tables: Vec<Table>,
    /// The seconds the server has counted what its indexes are read for.
    pub counted: Option<f64>,
}

/// A query as the server counted it, and how it would be planned for any
/// values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub id: i64,
    pub login: Box<str>,
    /// Its constants replaced by `$1`, `$2`, ….
    pub sql: Box<str>,
    pub calls: u64,
    pub total_ms: f64,
    /// The whole plan's cost.
    pub cost: f64,
    pub scans: Vec<Scan>,
    /// What a person said a parameter stands for, by its number: a
    /// constant the server's statistics left out.
    pub given: Vec<(u32, Box<str>)>,
}

/// One step of a plan that reads a table.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scan {
    pub schema: Box<str>,
    pub table: Box<str>,
    /// It reads every row: no index takes it to the ones it wants.
    pub whole: bool,
    pub cost: f64,
    /// The rows it keeps.
    pub kept: f64,
    /// How often the plan runs it: once, but for what is asked again for
    /// every row of something else.
    pub times: f64,
    /// The columns it holds against one value.
    pub equals: Vec<Bound>,
    /// Those it holds against a lowest or highest one.
    pub ranges: Vec<Bound>,
    /// How its rows are sorted right after.
    pub order: Vec<Sorted>,
    /// The index it reads through, and whether from its end.
    pub through: Option<Box<str>>,
    pub backward: bool,
    /// A column inside a function or a cast, which hides it from an
    /// index.
    pub hidden: Vec<Hidden>,
}

/// A column a scan compares, and the parameter with the value, if that is
/// all there is on the other side.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bound {
    pub column: Box<str>,
    pub parameter: Option<u32>,
    pub side: Side,
}

/// Which side of its value a column is held to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Equal,
    From,
    To,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sorted {
    pub column: Box<str>,
    pub descending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hidden {
    pub column: Box<str>,
    /// As the server writes it: `to_char(placed_at, 'YYYY-MM'::text)`.
    pub expression: Box<str>,
    pub parameter: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub schema: Box<str>,
    pub name: Box<str>,
    pub rows: u64,
    pub dead: u64,
    pub bytes: u64,
    pub pages: u64,
    /// The share of dead rows at which the server vacuums it by itself.
    pub vacuums_at: Option<f64>,
    pub indexes: Vec<Index>,
    /// Each column's average width in bytes, where it is known.
    pub widths: Vec<(Box<str>, u32)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Index {
    pub name: Box<str>,
    /// Its key columns in order, up to the first that is an expression.
    pub columns: Vec<Box<str>>,
    /// It holds every row, and is ready to use.
    pub whole: bool,
    pub bytes: u64,
    pub reads: u64,
    /// A key or a rule stands on it: it is there whether read or not.
    pub rule: bool,
    /// What makes it again.
    pub definition: Box<str>,
}

/// A thing worth doing.
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub schema: Box<str>,
    pub table: Box<str>,
    pub what: What,
    /// The time it would give back each day, in milliseconds.
    pub saves_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    /// Make an index.
    Index(NewIndex),
    /// A function around a column hides it from the index there is.
    Hidden { hidden: Hidden, helped: Helped },
    /// Drop indexes nothing reads.
    Drop { indexes: Vec<Index>, days: f64 },
    Vacuum {
        /// Of a hundred rows, how many are dead.
        share: f64,
        by_itself_at: Option<f64>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewIndex {
    pub columns: Vec<Sorted>,
    /// The columns held against one value come first; this many.
    pub equals: usize,
    pub bytes: u64,
    /// The queries it helps, most time given back first.
    pub helped: Vec<Helped>,
}

/// A query, and what a change does for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Helped {
    pub query: i64,
    /// Milliseconds each time, now and as estimated.
    pub now_ms: f64,
    pub then_ms: f64,
    pub calls_a_day: f64,
}

impl Helped {
    #[must_use]
    pub fn saves_ms(&self) -> f64 {
        (self.now_ms - self.then_ms) * self.calls_a_day
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "counts and sizes for an estimate: past 2^52 the last digits don't matter"
)]
const fn float(count: u64) -> f64 {
    count as f64
}

impl Facts {
    #[must_use]
    pub fn table(&self, schema: &str, name: &str) -> Option<&Table> {
        self.tables
            .iter()
            .find(|table| *table.schema == *schema && *table.name == *name)
    }

    #[must_use]
    pub fn query(&self, id: i64) -> Option<&Query> {
        self.queries.iter().find(|query| query.id == id)
    }

    /// How many days the calls and times cover; never less than an hour,
    /// so a moment's work isn't called a day's.
    #[must_use]
    pub fn days(&self) -> f64 {
        self.span.max(3_600.0) / DAY_SECS
    }

    /// The time queries take each day, in milliseconds.
    #[must_use]
    pub fn busy_a_day(&self) -> f64 {
        self.busy_ms / self.days()
    }
}

impl Query {
    #[must_use]
    pub fn mean_ms(&self) -> f64 {
        if self.calls == 0 {
            0.0
        } else {
            self.total_ms / float(self.calls)
        }
    }
}

impl Table {
    /// About how large an index on `columns` would be: each row's key and
    /// where the row is, pages nine tenths full.
    fn index_bytes(&self, columns: &[Sorted]) -> u64 {
        let wide: u64 = columns
            .iter()
            .map(|column| {
                let known = self.widths.iter().find(|(name, _)| *name == column.column);
                known.map_or(8, |(_, width)| u64::from(*width))
            })
            .sum();
        // Keys are padded to eight bytes, after eight for the row's place
        // and four for the entry's own.
        let entry = wide.div_ceil(8) * 8 + 12;
        self.rows.saturating_mul(entry) / 9 * 10
    }

    /// Whether an index there is already starts with all of `equals`.
    fn indexed(&self, equals: &[&str]) -> bool {
        self.indexes
            .iter()
            .filter(|index| index.whole)
            .any(|index| {
                let first = index.columns.get(..equals.len());
                first.is_some_and(|first| equals.iter().all(|c| first.iter().any(|f| **f == **c)))
            })
    }
}

/// What reading `kept` rows of `table` through an index costs.
fn through_an_index(table: &Table, kept: f64) -> f64 {
    kept.min(float(table.pages))
        .mul_add(PAGE_COST, DEPTH * PAGE_COST)
        + kept * ROW_COST
}

/// What `query` takes each time if `scan` went through an index, if that
/// is worth anything.
fn helped(facts: &Facts, table: &Table, query: &Query, scan: &Scan) -> Option<Helped> {
    let few = scan.kept <= float(table.rows) * FEW;
    if query.calls == 0 || query.cost <= 0. || table.rows < LEAST_ROWS || !few {
        return None;
    }
    let now_ms = query.mean_ms();
    // A plan can say one step costs more than the whole, under a limit.
    let times = scan.times.max(1.);
    let spared = times.mul_add(
        -through_an_index(table, scan.kept),
        (scan.cost * times).min(query.cost),
    );
    let share = (spared / query.cost).clamp(0., 1.);
    let helped = Helped {
        query: query.id,
        now_ms,
        then_ms: now_ms * (1. - share),
        calls_a_day: float(query.calls) / facts.days(),
    };
    (share >= LEAST_SHARE).then_some(helped)
}

/// The index one scan would want: the columns held against one value,
/// then the first range, or the order its rows are wanted in.
fn wanted(table: &Table, scan: &Scan) -> Option<(Vec<Sorted>, usize)> {
    let mut columns: Vec<Sorted> = Vec::new();
    let add = |columns: &mut Vec<Sorted>, column: &str, descending| {
        if columns.len() < WIDEST && columns.iter().all(|c| *c.column != *column) {
            columns.push(Sorted {
                column: column.into(),
                descending,
            });
        }
    };
    // An index read from end to end is read for its order.
    let through = scan.through.as_ref();
    let through = through.and_then(|name| table.indexes.iter().find(|index| index.name == *name));
    let order: Vec<(&str, bool)> = match through {
        Some(index) => index
            .columns
            .iter()
            .map(|c| (&**c, scan.backward))
            .collect(),
        None => scan
            .order
            .iter()
            .map(|o| (&*o.column, o.descending))
            .collect(),
    };
    for bound in &scan.equals {
        add(&mut columns, &bound.column, false);
    }
    let equals = columns.len();
    if let Some(range) = scan.ranges.first() {
        // Sorted the way its rows are wanted, where that is the column.
        let first = order
            .first()
            .filter(|(column, _)| **column == *range.column);
        let descending = first.is_some_and(|(_, descending)| *descending);
        add(&mut columns, &range.column, descending);
    } else if equals > 0 {
        for (column, descending) in order {
            add(&mut columns, column, descending);
        }
    }
    (!columns.is_empty()).then_some((columns, equals))
}

struct Candidate<'a> {
    table: &'a Table,
    columns: Vec<Sorted>,
    equals: usize,
    helped: Helped,
}

impl Candidate<'_> {
    fn equal_columns(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().take(self.equals).map(|c| &*c.column)
    }
}

/// The indexes worth making, one for every query it helps.
fn indexes(facts: &Facts, least_ms: f64) -> Vec<Finding> {
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    for query in &facts.queries {
        for scan in query.scans.iter().filter(|scan| scan.whole) {
            let Some(table) = facts.table(&scan.schema, &scan.table) else {
                continue;
            };
            let Some((columns, equals)) = wanted(table, scan) else {
                continue;
            };
            let first: Vec<&str> = columns
                .iter()
                .take(equals.max(1))
                .map(|c| &*c.column)
                .collect();
            // The server has that index, and has its reasons not to use it.
            if table.indexed(&first) {
                continue;
            }
            if let Some(helped) = helped(facts, table, query, scan) {
                candidates.push(Candidate {
                    table,
                    columns,
                    equals,
                    helped,
                });
            }
        }
    }
    candidates.sort_by(|a, b| b.helped.saves_ms().total_cmp(&a.helped.saves_ms()));
    let mut made: Vec<(Candidate<'_>, Vec<Helped>)> = Vec::new();
    for candidate in candidates {
        let same = made.iter_mut().find(|(index, _)| {
            let table = std::ptr::eq(index.table, candidate.table);
            // One index does for both when the columns held against one
            // value are the same ones.
            let ours: HashSet<&str> = index.equal_columns().collect();
            let theirs: HashSet<&str> = candidate.equal_columns().collect();
            let ranges = index.equals > 0 || index.columns == candidate.columns;
            table && ranges && ours == theirs
        });
        match same {
            // A query that reads the table twice is helped once.
            Some((_, helped)) if helped.iter().any(|h| h.query == candidate.helped.query) => {}
            Some((_, helped)) => helped.push(candidate.helped),
            None => {
                let first = candidate.helped.clone(); // both keep it: the index, and the list
                made.push((candidate, vec![first]));
            }
        }
    }
    made.into_iter()
        .map(|(index, helped)| Finding {
            schema: index.table.schema.clone(), // a finding outlives the facts
            table: index.table.name.clone(),
            saves_ms: helped.iter().map(Helped::saves_ms).sum(),
            what: What::Index(NewIndex {
                bytes: index.table.index_bytes(&index.columns),
                equals: index.equals,
                columns: index.columns,
                helped,
            }),
        })
        .filter(|finding| finding.saves_ms >= least_ms)
        .collect()
}

/// The queries a function hides from an index there is.
fn hidden(facts: &Facts, least_ms: f64) -> Vec<Finding> {
    let mut found: Vec<Finding> = Vec::new();
    for query in &facts.queries {
        for scan in query.scans.iter().filter(|scan| scan.whole) {
            let Some(table) = facts.table(&scan.schema, &scan.table) else {
                continue;
            };
            // Only where nothing else would bring it to a few rows.
            let by_itself = scan.hidden.iter().find(|h| table.indexed(&[&h.column]));
            let Some((hidden, helped)) = by_itself.zip(helped(facts, table, query, scan)) else {
                continue;
            };
            if helped.saves_ms() >= least_ms {
                found.push(Finding {
                    schema: table.schema.clone(), // a finding outlives the facts
                    table: table.name.clone(),
                    saves_ms: helped.saves_ms(),
                    what: What::Hidden {
                        hidden: hidden.clone(),
                        helped,
                    },
                });
                break;
            }
        }
    }
    found
}

fn unread(facts: &Facts) -> Vec<Finding> {
    let days = facts.counted.unwrap_or(0.) / DAY_SECS;
    if days < UNREAD_DAYS {
        return Vec::new();
    }
    facts
        .tables
        .iter()
        .filter_map(|table| {
            let unread = |index: &&Index| {
                index.reads == 0 && !index.rule && index.whole && index.bytes >= UNREAD_BYTES
            };
            // A finding outlives the facts.
            let indexes: Vec<Index> = table.indexes.iter().filter(unread).cloned().collect();
            (!indexes.is_empty()).then(|| Finding {
                schema: table.schema.clone(),
                table: table.name.clone(),
                what: What::Drop { indexes, days },
                saves_ms: 0.,
            })
        })
        .collect()
}

fn vacuums(facts: &Facts) -> Vec<Finding> {
    facts
        .tables
        .iter()
        .filter_map(|table| {
            let share = float(table.dead) / float(table.rows + table.dead).max(1.);
            (table.dead >= DEAD_ROWS && share >= DEAD_SHARE).then(|| Finding {
                schema: table.schema.clone(), // a finding outlives the facts
                table: table.name.clone(),
                what: What::Vacuum {
                    share: share * 100.,
                    by_itself_at: table.vacuums_at.map(|at| at * 100.),
                },
                saves_ms: 0.,
            })
        })
        .collect()
}

/// Everything worth doing: most time given back first, then the most
/// space, then the vacuums.
#[must_use]
pub fn findings(facts: &Facts) -> Vec<Finding> {
    let mut found = faster(facts, LEAST_MS);
    let mut unread = unread(facts);
    unread.sort_by_key(|finding| std::cmp::Reverse(finding.gives_back()));
    let mut vacuums = vacuums(facts);
    vacuums.sort_by(|a, b| b.dead_share().total_cmp(&a.dead_share()));
    found.extend(unread);
    found.extend(vacuums);
    found
}

/// What would make the one query asked about faster, however seldom it is
/// run.
#[must_use]
pub fn check(facts: &Facts) -> Vec<Finding> {
    faster(facts, 0.)
}

fn faster(facts: &Facts, least_ms: f64) -> Vec<Finding> {
    let mut found = indexes(facts, least_ms);
    let by_index: HashSet<i64> = found
        .iter()
        .filter_map(|f| match &f.what {
            What::Index(index) => Some(index.helped.iter().map(|h| h.query)),
            _ => None,
        })
        .flatten()
        .collect();
    // A query an index helps isn't told to be rewritten as well.
    found.extend(hidden(facts, least_ms).into_iter().filter(|finding| {
        !matches!(&finding.what, What::Hidden { helped, .. } if by_index.contains(&helped.query))
    }));
    found.sort_by(|a, b| b.saves_ms.total_cmp(&a.saves_ms));
    found
}

impl Finding {
    /// What it is known by, the same each time it is found: one set aside
    /// stays set aside, one done is known when it has been.
    #[must_use]
    pub fn key(&self) -> String {
        let on = format!("{}.{}", self.schema, self.table);
        match &self.what {
            What::Index(index) => {
                let mut columns: Vec<&str> = index
                    .columns
                    .iter()
                    .take(index.equals.max(1))
                    .map(|c| &*c.column)
                    .collect();
                columns.sort_unstable();
                format!("index:{on}:{}", columns.join(","))
            }
            What::Hidden { hidden, helped } => {
                format!("hidden:{on}:{}:{}", hidden.column, helped.query)
            }
            What::Drop { .. } => format!("drop:{on}"),
            What::Vacuum { .. } => format!("vacuum:{on}"),
        }
    }

    /// The query it does most for.
    #[must_use]
    pub fn helps(&self) -> Option<&Helped> {
        match &self.what {
            What::Index(index) => index.helped.first(),
            What::Hidden { helped, .. } => Some(helped),
            What::Drop { .. } | What::Vacuum { .. } => None,
        }
    }

    /// The space dropping gives back.
    #[must_use]
    pub fn gives_back(&self) -> u64 {
        match &self.what {
            What::Drop { indexes, .. } => indexes.iter().map(|index| index.bytes).sum(),
            _ => 0,
        }
    }

    fn dead_share(&self) -> f64 {
        match &self.what {
            What::Vacuum { share, .. } => *share,
            _ => 0.,
        }
    }
}
