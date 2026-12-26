//! Where to begin with a table: what is worth looking at first in it, as
//! a dashboard's first questions and as questions in plain words. Decided
//! from its columns, its references and what is known of them, with
//! nothing read: a table that gives nothing to look at gives nothing.

use sequelizer_context::ask::overview::plan;
use sequelizer_context::ask::period::Day;
use sequelizer_context::facts::{Facts, Unit};
use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::chart::{Chart, Look, written_plain};
use sequelizer_engine::filter::Family;
use sequelizer_engine::question::{
    Accepts, Asks, Blank, Built, Col, Each, Joined, Keeps, Measure, Step, Sum, called,
};

use crate::listed::called_by;
use crate::{Dialect, build, quote_name_in};

/// Tables whose rows are people: nobody is singled out unasked.
pub(crate) const PEOPLE: &[&str] = &[
    "user",
    "users",
    "customer",
    "customers",
    "person",
    "people",
    "employee",
    "employees",
    "contact",
    "contacts",
    "patient",
    "patients",
    "member",
    "members",
    "client",
    "clients",
    "account",
    "accounts",
    "student",
    "students",
    "staff",
    "profile",
    "profiles",
];
/// More things than this in a referenced table, and a ranking of them says
/// little.
const THINGS: u64 = 2_000;
/// Words of a column that is worth adding up, the most telling first, and
/// of one worth an average.
const TOTALS: &[&str] = &[
    "revenue", "amount", "total", "sales", "paid", "cost", "fee", "quantity", "qty", "units",
];
const AVERAGES: &[&str] = &[
    "price", "delay", "duration", "latency", "rating", "score", "rate", "age", "distance",
    "weight", "size",
];
/// The most breakdowns looked at.
const GROUPS: usize = 2;
/// The fewest answers that make a dashboard.
const LEAST: usize = 3;
/// The longest a column's meaning may be to stand for its name.
const WORDS: usize = 3;

/// What rows are told apart by: a column of the table's own, or the name of
/// what a reference points at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    col: Col,
    join: Option<Joined>,
    /// One of them: "airline".
    one: String,
}

/// What is worth looking at in one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Begin {
    table: Name,
    keeps: Vec<Keeps>,
    time: Option<Col>,
    measure: Option<(Measure, String)>,
    groups: Vec<Group>,
}

/// One question of a new dashboard.
#[derive(Debug, Clone, PartialEq)]
pub struct Starts {
    pub name: String,
    pub asks: Asks,
    pub look: Look,
}

/// What is worth looking at in `table`; `None` where that is too little to
/// begin with.
#[must_use]
pub fn begin(table: &Table, catalog: &Catalog, facts: Option<&Facts>) -> Option<Begin> {
    let planned = plan(table, facts);
    let own = |column: &Column| Col {
        table: 0,
        name: column.name.clone(),
        type_name: column.type_name.clone(),
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut things: Vec<(u64, Group)> = table
        .references
        .iter()
        .filter_map(|reference| named(reference, catalog))
        .collect();
    things.sort_by_key(|(rows, _)| *rows);
    let things = things.into_iter().map(|(_, group)| group);
    // Of what a reference already tells apart, its names say more.
    let pointing = |column: &Column| {
        let mut points = table.references.iter();
        points.any(|r| r.columns.contains(&column.name) && named(r, catalog).is_some())
    };
    let kinds = planned
        .groups
        .iter()
        .filter(|c| !pointing(c))
        .map(|column| Group {
            col: own(column),
            join: None,
            one: spoken(column, facts),
        });
    for group in things.chain(kinds) {
        // Two references to one table read alike: the first is enough.
        if groups.len() < GROUPS && groups.iter().all(|known| known.one != group.one) {
            groups.push(group);
        }
    }
    let begin = Begin {
        table: table.name.clone(),
        keeps: facts.map_or_default(|facts| {
            let left_out = facts.leave_out.iter();
            left_out
                .map(|left| Keeps {
                    said: left.why.to_string().into(),
                    sql: left.keep.clone(),
                })
                .collect()
        }),
        time: planned.time.map(own),
        measure: measure(table, &planned.counted, facts).map(|(column, sum)| {
            let measure = Measure {
                sum,
                col: Some(own(column)),
            };
            (measure, spoken(column, facts))
        }),
        groups,
    };
    (begin.questions(Step::Month).len() >= LEAST).then_some(begin)
}

/// What a reference points at, where its rows have names, aren't people and
/// are few enough to rank; and how many there are.
fn named(reference: &Reference, catalog: &Catalog) -> Option<(u64, Group)> {
    let [_] = &*reference.columns else {
        return None;
    };
    let target = catalog.get(&reference.target)?;
    let rows = target
        .row_estimate
        .filter(|rows| (2..=THINGS).contains(rows))?;
    let words = target.name.table.to_ascii_lowercase();
    if words.split('_').any(|word| PEOPLE.contains(&word)) {
        return None;
    }
    let column = called_by(target)?;
    if column
        .comment
        .as_deref()
        .is_some_and(|c| c.contains("[pii]"))
    {
        return None;
    }
    let group = Group {
        col: Col {
            table: 1,
            name: column.name.clone(),
            type_name: column.type_name.clone(),
        },
        join: Some(Joined {
            columns: reference.columns.to_vec(),
            schema: target.name.schema.clone(),
            table: target.name.table.clone(),
            target_columns: reference.target_columns.to_vec(),
        }),
        one: one_of(&target.name.table),
    };
    Some((rows, group))
}

/// The figure most worth knowing, and whether it adds up. None is guessed
/// at: a number whose name and meaning say neither isn't one.
fn measure<'t>(
    table: &Table,
    usable: &[&'t Column],
    facts: Option<&Facts>,
) -> Option<(&'t Column, Sum)> {
    let points = |column: &Column| {
        table
            .references
            .iter()
            .any(|r| r.columns.contains(&column.name))
    };
    // Money in several currencies doesn't add up.
    let currencies = table
        .columns
        .iter()
        .any(|c| c.name.to_ascii_lowercase().contains("currency"));
    let telling = |column: &Column| -> Option<(usize, Sum)> {
        let lower = column.name.to_ascii_lowercase();
        let place = |list: &[&str]| {
            list.iter()
                .position(|word| lower.split('_').any(|part| part == *word))
        };
        let known = facts.and_then(|facts| facts.column(&column.name));
        if known.is_some_and(|known| !known.codes.is_empty() || known.time.is_some()) {
            return None;
        }
        let money = known.is_some_and(|k| matches!(k.unit, Some(Unit::Money | Unit::Cents)));
        // A price each isn't to be added up, whatever its unit.
        let (rank, sum) = place(AVERAGES)
            .map(|at| (TOTALS.len() + at, Sum::Average))
            .or_else(|| place(TOTALS).map(|at| (at, Sum::Total)))
            .or_else(|| money.then_some((TOTALS.len(), Sum::Total)))?;
        (sum == Sum::Average || !currencies).then_some((rank, sum))
    };
    usable
        .iter()
        .filter(|column| Family::of(&column.type_name) == Family::Number)
        .filter(|column| !points(column) && !written_plain(&column.name, 1.))
        .filter_map(|column| Some((telling(column)?, *column)))
        .min_by_key(|((rank, _), _)| *rank)
        .map(|((_, sum), column)| (column, sum))
}

/// What a column is called when it is spoken of: the first words of what it
/// means where they are few, else its name.
fn spoken(column: &Column, facts: Option<&Facts>) -> String {
    let means = facts
        .and_then(|facts| facts.column(&column.name))
        .and_then(|known| known.means.as_ref())
        .map(ToString::to_string);
    means
        .as_deref()
        .and_then(|means| means.split([';', ',', '.', '(', ':']).next())
        .and_then(|first| first.split(" in ").next())
        .map(|first| first.trim().to_lowercase())
        .filter(|first| !first.is_empty() && first.split(' ').count() <= WORDS)
        .unwrap_or_else(|| column.name.replace('_', " ").to_lowercase())
}

/// One of a table's rows: "airlines" holds an airline.
fn one_of(table: &str) -> String {
    let words = table.replace('_', " ").to_lowercase();
    if let Some(stem) = words.strip_suffix("ies") {
        return format!("{stem}y");
    }
    for ending in ["sses", "tuses", "xes", "ches", "shes"] {
        if words.ends_with(ending) {
            return words.strip_suffix("es").unwrap_or(&words).to_owned();
        }
    }
    let kept = words.ends_with("ss") || words.ends_with("us") || words.ends_with("is");
    match words.strip_suffix('s') {
        Some(stem) if !kept => stem.to_owned(),
        _ => words,
    }
}

impl Begin {
    /// The filters a dashboard of it starts with, and the column each is
    /// on: when, and what its rows are told apart by.
    #[must_use]
    pub fn filters(&self) -> Vec<(Blank, Box<str>)> {
        let source = |column: &str| -> Box<str> {
            format!("{}.{}.{column}", self.table.schema, self.table.table).into()
        };
        let time = self.time.as_ref().map(|time| {
            let filter = Blank {
                accepts: Accepts::Date,
                may_be_empty: true,
                ..Blank::named("when")
            };
            (filter, source(&time.name))
        });
        let groups = self.groups.iter().filter_map(|group| {
            let column = match &group.join {
                Some(join) => join.columns.first()?,
                None => &group.col.name,
            };
            let name = group.one.replace(|c: char| !c.is_alphanumeric(), "_");
            let filter = Blank {
                accepts: Accepts::List,
                from: Some(source(column)),
                many: true,
                may_be_empty: true,
                ..Blank::named(&name)
            };
            Some((filter, source(column)))
        });
        time.into_iter().chain(groups).collect()
    }

    /// The table it looks at.
    #[must_use]
    pub const fn table(&self) -> &Name {
        &self.table
    }

    /// One row to read before a dashboard is made: from when to when its
    /// rows are, and how many each rule on what never counts keeps. `None`
    /// where there is nothing to look at.
    #[must_use]
    pub fn look(&self, dialect: Dialect) -> Option<String> {
        if self.time.is_none() && self.keeps.is_empty() {
            return None;
        }
        let time = self
            .time
            .as_ref()
            .map_or_else(|| "NULL".into(), |col| quote_name_in(dialect, &col.name));
        let kept = self.keeps.iter().fold(String::new(), |mut sql, keeps| {
            sql.push_str(", count(CASE WHEN ");
            sql.push_str(&keeps.sql);
            sql.push_str(" THEN 1 END)");
            sql
        });
        Some(format!(
            "SELECT min({time}), max({time}), count(*){kept} FROM {}.{}",
            quote_name_in(dialect, &self.table.schema),
            quote_name_in(dialect, &self.table.table),
        ))
    }

    /// With what [`look`](Self::look) gave (`None` where it wasn't read),
    /// and the stretch of time that suits its rows. A rule that would leave
    /// out half of them or more says what a word means (late is over 15
    /// minutes), not which rows never count; nor is one held to unseen.
    #[must_use]
    pub fn looked(mut self, row: Option<&[Option<Box<str>>]>, today: Day) -> (Self, Step) {
        let cell = |at: usize| row?.get(at)?.as_deref();
        let day = |at: usize| Day::said(cell(at)?.get(..10)?, today);
        let count = |at: usize| cell(at)?.parse::<u64>().ok();
        let step = day(0)
            .zip(day(1))
            .map(|(first, last)| step_over(first, last));
        let all = count(2);
        self.keeps = self
            .keeps
            .into_iter()
            .enumerate()
            .filter(|(at, _)| {
                all.zip(count(at + 3))
                    .is_some_and(|(all, kept)| kept > all / 2)
            })
            .map(|(_, keeps)| keeps)
            .collect();
        (self, step.unwrap_or(Step::Month))
    }

    fn rows(&self) -> String {
        self.table.table.replace('_', " ").to_lowercase()
    }

    fn built(&self, show: Measure, each: Option<Each>, group: Option<&Group>) -> Built {
        Built {
            keeps: self.keeps.clone(),
            joins: group
                .and_then(|group| group.join.clone())
                .into_iter()
                .collect(),
            show: vec![show],
            each: each.into_iter().collect(),
            ..Built::from(&self.table.schema, &self.table.table)
        }
    }

    /// What a dashboard of it asks: how many, the figure that matters, both
    /// over time, and by what tells its rows apart.
    fn questions(&self, step: Step) -> Vec<(String, Built, Chart)> {
        let rows = called(&self.rows());
        let measured = self.measure.as_ref().map(|(measure, said)| {
            let name = match measure.sum {
                Sum::Average => format!("Average {said}"),
                _ => format!("Total {said}"),
            };
            (measure, name)
        });
        let by_time = |show: Measure| {
            let each = self.time.clone().map(|col| Each {
                col,
                by: Some(step),
            })?;
            Some(self.built(show, Some(each), None))
        };
        let by = |show: Measure, group: &Group| {
            let each = Each {
                col: group.col.clone(),
                by: None,
            };
            self.built(show, Some(each), Some(group))
        };
        let mut asked = vec![(
            rows.clone(),
            self.built(Measure::rows(), None, None),
            Chart::Figure,
        )];
        if let Some((measure, name)) = &measured {
            let figure = self.built((*measure).clone(), None, None);
            asked.push((name.clone(), figure, Chart::Figure));
        }
        if let Some(built) = by_time(Measure::rows()) {
            asked.push((format!("{rows} per {}", step.word()), built, Chart::Columns));
        }
        for (at, group) in self.groups.iter().enumerate() {
            let one = &group.one;
            asked.push((
                format!("{rows} by {one}"),
                by(Measure::rows(), group),
                Chart::Bars,
            ));
            // Once is enough: a second ranking of it says little more.
            if let Some((measure, name)) = measured.as_ref().filter(|_| at == 0) {
                let built = by((*measure).clone(), group);
                asked.push((format!("{name} by {one}"), built, Chart::Bars));
            }
        }
        if let Some((measure, name)) = &measured
            && let Some(built) = by_time((*measure).clone())
        {
            asked.push((format!("{name} per {}", step.word()), built, Chart::Line));
        }
        asked
    }

    /// The questions of a dashboard about it, its time gathered by `step`.
    #[must_use]
    pub fn dashboard(&self, dialect: Dialect, step: Step) -> Vec<Starts> {
        self.questions(step)
            .into_iter()
            .filter_map(|(name, built, chart)| {
                Some(Starts {
                    name,
                    asks: Asks {
                        sql: build::write(dialect, &built)?.into(),
                        blanks: Vec::new(),
                        built: Some(built),
                    },
                    look: Look::of(chart),
                })
            })
            .collect()
    }

    /// Questions to begin a conversation with, the most telling first. None
    /// names a time: the data may have ended long ago.
    #[must_use]
    pub fn asked(&self) -> Vec<String> {
        let rows = self.rows();
        let first = self.groups.first();
        let measured = first
            .zip(self.measure.as_ref())
            .map(|(group, (measure, said))| {
                let one = &group.one;
                match measure.sum {
                    Sum::Average => format!("Which {one} has the highest average {said}?"),
                    _ => format!("Which {one} has the highest total {said}?"),
                }
            });
        let time = self
            .time
            .as_ref()
            .map(|_| format!("How have {rows} changed month by month?"));
        let most = self.groups.last();
        let most = most.map(|group| format!("Which {} has the most {rows}?", group.one));
        measured.into_iter().chain(time).chain(most).collect()
    }
}

/// The stretch of time that draws rows from `first` to `last` best: enough
/// marks to see a shape, few enough to read.
fn step_over(first: Day, last: Day) -> Step {
    match last.days_since(first) {
        ..=3 => Step::Hour,
        4..=62 => Step::Day,
        63..=200 => Step::Week,
        201..=2_000 => Step::Month,
        2_001..=7_300 => Step::Quarter,
        _ => Step::Year,
    }
}

#[cfg(test)]
mod tests {
    use sequelizer_context::facts::{Filter, Line};

    use super::*;

    fn table(name: &str, columns: &[(&str, &str)]) -> Table {
        let columns = columns.iter().map(|(n, t)| Column::new(n, t)).collect();
        Table::new(Name::new("public", name), columns).with_rows(337_000)
    }

    fn flights() -> Catalog {
        let to = |column: &str, target: &str, key: &str| {
            Reference::new(&[column], Name::new("public", target), &[key])
        };
        Catalog::new(vec![
            table(
                "flights",
                &[
                    ("id", "integer"),
                    ("year", "integer"),
                    ("dep_time", "integer"),
                    ("dep_delay", "integer"),
                    ("carrier", "text"),
                    ("origin", "text"),
                    ("time_hour", "timestamp with time zone"),
                ],
            )
            .with_references(vec![
                to("origin", "airports", "faa"),
                to("carrier", "airlines", "carrier"),
            ]),
            table("airlines", &[("carrier", "text"), ("name", "text")]).with_rows(16),
            table("airports", &[("faa", "text"), ("name", "text")]).with_rows(1_458),
        ])
    }

    fn begun(catalog: &Catalog, name: &str) -> Option<Begin> {
        let table = catalog.get(&Name::new("public", name)).unwrap();
        begin(table, catalog, None)
    }

    #[test]
    fn a_dashboard_begins_with_what_the_table_is_about() {
        let catalog = flights();
        let made = begun(&catalog, "flights").unwrap();
        let tiles = made.dashboard(Dialect::Postgres, Step::Month);
        let names: Vec<&str> = tiles.iter().map(|tile| tile.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Flights",
                "Average dep delay",
                "Flights per month",
                "Flights by airline",
                "Average dep delay by airline",
                "Flights by airport",
                "Average dep delay per month",
            ]
        );
        // The fewest things first, by their names and not their codes.
        assert!(
            tiles[3].asks.sql.contains("airlines.name"),
            "{}",
            tiles[3].asks.sql
        );
        assert!(tiles[2].asks.sql.contains("time_hour"));
        assert_eq!(
            made.asked(),
            [
                "Which airline has the highest average dep delay?",
                "How have flights changed month by month?",
                "Which airport has the most flights?",
            ]
        );
    }

    /// A list of codes, people, and money in several currencies.
    #[test]
    fn nothing_is_made_of_what_says_nothing() {
        let catalog = flights();
        assert_eq!(begun(&catalog, "airlines"), None);
        let orders = table(
            "orders",
            &[
                ("id", "bigint"),
                ("customer_id", "bigint"),
                ("status", "text"),
                ("total", "numeric"),
                ("currency", "text"),
                ("placed_at", "timestamp without time zone"),
            ],
        )
        .with_references(vec![Reference::new(
            &["customer_id"],
            Name::new("public", "customers"),
            &["id"],
        )]);
        let customers = table("customers", &[("id", "bigint"), ("name", "text")]).with_rows(90);
        let catalog = Catalog::new(vec![orders, customers]);
        let made = begun(&catalog, "orders").unwrap();
        assert_eq!(made.measure, None);
        assert!(made.groups.iter().all(|group| group.join.is_none()));
        assert_eq!(
            made.asked(),
            [
                "How have orders changed month by month?",
                "Which currency has the most orders?"
            ]
        );
    }

    /// "Late means over 15 minutes" was kept as rows to leave out: a
    /// dashboard said there were 70,774 flights of 336,776.
    #[test]
    fn a_rule_that_leaves_out_most_rows_is_a_definition() {
        let catalog = flights();
        let table = catalog.get(&Name::new("public", "flights")).unwrap();
        let rule = |keep: &str, why: &str| Filter {
            keep: keep.into(),
            why: Line::new(why).unwrap(),
        };
        let facts = Facts {
            leave_out: vec![rule("dep_delay > 15", "Late"), rule("id > 50", "Tests")],
            ..Facts::default()
        };
        let made = begin(table, &catalog, Some(&facts)).unwrap();
        assert_eq!(
            made.look(Dialect::Postgres).as_deref(),
            Some(
                "SELECT min(time_hour), max(time_hour), count(*), \
                 count(CASE WHEN dep_delay > 15 THEN 1 END), \
                 count(CASE WHEN id > 50 THEN 1 END) FROM public.flights"
            )
        );
        let today = Day::new(2026, 12, 26).unwrap();
        let row = [
            "2013-01-01 05:00:00-05",
            "2013-12-31 23:00:00-05",
            "336776",
            "70774",
            "336726",
        ]
        .map(|cell| Some(Box::from(cell)));
        let (seen, step) = made.clone().looked(Some(&row), today);
        assert_eq!(step, Step::Month);
        let kept: Vec<&str> = seen.keeps.iter().map(|k| &*k.sql).collect();
        assert_eq!(kept, ["id > 50"]);
        // Not looked at, or an empty table: every row there is.
        assert_eq!(
            made.clone().looked(None, today).0.keeps,
            Vec::<Keeps>::new()
        );
        let empty = [
            None,
            None,
            Some(Box::from("0")),
            Some(Box::from("0")),
            Some(Box::from("0")),
        ];
        assert_eq!(made.looked(Some(&empty), today).1, Step::Month);
    }

    #[test]
    fn what_a_table_holds_is_said_one_at_a_time() {
        for (table, one) in [
            ("airlines", "airline"),
            ("countries", "country"),
            ("statuses", "status"),
            ("addresses", "address"),
            ("boxes", "box"),
            ("status", "status"),
            ("staff", "staff"),
        ] {
            assert_eq!(one_of(table), one);
        }
    }

    #[test]
    fn a_time_is_gathered_so_its_shape_shows() {
        let day = |y, m, d| Day::new(y, m, d).unwrap();
        assert_eq!(step_over(day(2013, 1, 1), day(2013, 12, 31)), Step::Month);
        assert_eq!(step_over(day(2026, 1, 1), day(2026, 1, 30)), Step::Day);
        assert_eq!(step_over(day(1990, 1, 1), day(2026, 1, 30)), Step::Year);
    }
}
