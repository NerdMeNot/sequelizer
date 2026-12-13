//! How well a database is understood, worked out from what answers need
//! rather than from fields filled in: what one row is; for money, its
//! unit; for a time, its zone; for a column of codes, what they mean; for
//! the rest, what it means. Keys and foreign keys need nothing (the
//! catalog says them), nor do personal columns (never read). Each need
//! is weighed by how much answers lean on it, and its table by how often
//! statements touch it.

use super::mark::{Ledger, Level};
use crate::facts::{DatabaseFacts, Facts, Field, holds_number, holds_time};
use crate::{Catalog, Name, Table};

/// What an answer needs to know about a table.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Needed {
    Row,
    Means(Box<str>),
    Unit(Box<str>),
    Time(Box<str>),
    Codes(Box<str>),
}

impl Needed {
    /// The column it is about.
    #[must_use]
    pub fn column(&self) -> Option<&str> {
        match self {
            Self::Row => None,
            Self::Means(c) | Self::Unit(c) | Self::Time(c) | Self::Codes(c) => Some(c),
        }
    }

    /// As a person reads it: "status: what its codes mean".
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Row => "what one row is".into(),
            Self::Means(c) => format!("{c}: what it means"),
            Self::Unit(c) => format!("{c}: its unit"),
            Self::Time(c) => format!("{c}: its time zone"),
            Self::Codes(c) => format!("{c}: what its codes mean"),
        }
    }
}

/// One need and how much answers lean on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub needed: Needed,
    pub weight: u32,
}

/// Names of columns that hold a code: a few values that each mean
/// something.
fn holds_codes(name: &str, type_name: &str) -> bool {
    const NAMES: [&str; 12] = [
        "status", "state", "type", "kind", "reason", "category", "stage", "level", "priority",
        "tier", "role", "source",
    ];
    let name = name.to_lowercase();
    let named = NAMES.contains(&name.as_str())
        || NAMES.iter().any(|n| name.ends_with(&format!("_{n}")))
        || name.ends_with("_code");
    let ty = type_name.to_lowercase();
    let short = ty.contains("int")
        || ty.starts_with("char")
        || ty.starts_with("character(")
        || ty.starts_with("text")
        || ty.starts_with("character varying");
    named && short && !ty.contains("bigint")
}

/// Whether a number column holds money, by its name.
fn holds_money(name: &str) -> bool {
    const WORDS: [&str; 9] = [
        "cents", "amount", "price", "total", "cost", "fee", "balance", "revenue", "paid",
    ];
    let name = name.to_lowercase();
    name.split('_').any(|part| WORDS.contains(&part))
}

/// What answers need to know about `table`.
#[must_use]
pub fn needs(table: &Table, facts: Option<&Facts>) -> Vec<Need> {
    let referencing = |column: &str| {
        table
            .references
            .iter()
            .any(|r| r.columns.iter().any(|c| &**c == column))
    };
    let personal = |column: &str| {
        facts.is_some_and(|f| {
            f.columns
                .iter()
                .any(|c| &*c.name == column && (c.personal || c.avoid))
        })
    };
    let row = Need {
        needed: Needed::Row,
        weight: 2,
    };
    std::iter::once(row)
        .chain(table.columns.iter().filter_map(|column| {
            let name = &column.name;
            if &**name == "id" || referencing(name) || personal(name) {
                return None;
            }
            let ty = &column.type_name;
            let (needed, weight) = if holds_number(ty) && holds_money(name) {
                (Needed::Unit(name.clone()), 3)
            } else if holds_time(ty) {
                (Needed::Time(name.clone()), 2)
            } else if holds_codes(name, ty) {
                (Needed::Codes(name.clone()), 3)
            } else {
                (Needed::Means(name.clone()), 1)
            };
            Some(Need { needed, weight })
        }))
        .collect()
}

/// How well one table is understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableUnderstanding {
    pub name: Name,
    /// 0 to 100.
    pub percent: u8,
    pub level: Level,
    /// How much it counts in its area and the database.
    pub weight: u64,
    /// Points it has and could have, weighed.
    points: (u64, u64),
    /// Columns something is known about (or that need nothing), of all.
    pub known: (usize, usize),
    /// What isn't known yet, the heaviest first.
    pub gaps: Vec<Need>,
}

/// How well a database is understood.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Understanding {
    /// 0 to 100, over every table not left out.
    pub percent: u8,
    pub tables: Vec<TableUnderstanding>,
}

impl Understanding {
    /// One table's.
    #[must_use]
    pub fn table(&self, name: &Name) -> Option<&TableUnderstanding> {
        self.tables.iter().find(|t| t.name == *name)
    }

    /// 0 to 100 over `names` (an area's tables).
    #[must_use]
    pub fn of(&self, names: &[Name]) -> u8 {
        let (has, could) = self
            .tables
            .iter()
            .filter(|t| names.contains(&t.name))
            .fold((0, 0), |(h, c), t| {
                (h + t.points.0 * t.weight, c + t.points.1 * t.weight)
            });
        percent(has, could)
    }
}

fn percent(has: u64, could: u64) -> u8 {
    if could == 0 {
        return 0;
    }
    u8::try_from(has * 100 / could).unwrap_or(100)
}

/// How often statements touch a table, as a weight: 1 when never, rising
/// slowly.
fn table_weight(uses: u32) -> u64 {
    1 + u64::from((uses + 1).ilog2())
}

/// The level of one need of `table`, from its facts, the ledger, and the
/// database's own facts (a time zone or money said for every table).
fn need_level(
    needed: &Needed,
    table: &Name,
    facts: Option<&Facts>,
    database: &DatabaseFacts,
    ledger: &Ledger,
) -> Level {
    let column = needed
        .column()
        .and_then(|name| facts?.columns.iter().find(|c| &*c.name == name));
    let at = |field: Field| ledger.level(table, &field.key());
    let whole = |field: &str| ledger.level(&Ledger::database(), field);
    match needed {
        Needed::Row => match facts.and_then(|f| f.row.as_ref()) {
            Some(_) => at(Field::Row),
            None => Level::Unknown,
        },
        Needed::Means(c) => match column.and_then(|c| c.means.as_ref()) {
            Some(_) => at(Field::Means(c.clone())),
            None => Level::Unknown,
        },
        Needed::Unit(c) => match (column.and_then(|c| c.unit), &database.money) {
            (Some(_), _) => at(Field::Unit(c.clone())),
            (None, Some(_)) => whole("money"),
            (None, None) => Level::Unknown,
        },
        Needed::Time(c) => match (column.and_then(|c| c.time.as_ref()), &database.time) {
            (Some(_), _) => at(Field::Time(c.clone())),
            (None, Some(_)) => whole("time"),
            (None, None) => Level::Unknown,
        },
        Needed::Codes(c) => column
            .filter(|column| !column.codes.is_empty())
            .and_then(|column| {
                column
                    .codes
                    .iter()
                    .map(|code| at(Field::Code(c.clone(), code.value.clone())))
                    .min()
            })
            .unwrap_or(Level::Unknown),
    }
}

/// How well every table is understood, and the database over those not
/// left out. `facts_of` gives a table's facts, if any are kept.
#[must_use]
pub fn understanding<'f>(
    catalog: &Catalog,
    facts_of: impl Fn(&Name) -> Option<&'f Facts>,
    database: &DatabaseFacts,
    ledger: &Ledger,
    left_out: &[&str],
) -> Understanding {
    let tables: Vec<TableUnderstanding> = catalog
        .tables()
        .iter()
        .map(|table| {
            let facts = facts_of(&table.name);
            let all = needs(table, facts);
            let mut gaps = Vec::new();
            let (has, could) = all.iter().fold((0, 0), |(h, c), need| {
                let level = need_level(&need.needed, &table.name, facts, database, ledger);
                if level < Level::Partly {
                    gaps.push(need.clone());
                }
                let weight = u64::from(need.weight);
                (
                    h + level.points() * weight,
                    c + Level::Well.points() * weight,
                )
            });
            gaps.sort_by_key(|g| std::cmp::Reverse(g.weight));
            let unknown_columns = gaps
                .iter()
                .filter(|g| {
                    g.needed.column().is_some()
                        && need_level(&g.needed, &table.name, facts, database, ledger)
                            == Level::Unknown
                })
                .count();
            let columns = table.columns.len();
            let percent = percent(has, could);
            TableUnderstanding {
                name: table.name.clone(),
                percent,
                level: Level::of_percent(percent),
                weight: table_weight(table.uses),
                points: (has, could),
                known: (columns.saturating_sub(unknown_columns), columns),
                gaps,
            }
        })
        .collect();
    let (has, could) = tables
        .iter()
        .filter(|t| !left_out.contains(&&*t.name.schema))
        .fold((0, 0), |(h, c), t| {
            (h + t.points.0 * t.weight, c + t.points.1 * t.weight)
        });
    Understanding {
        percent: percent(has, could),
        tables,
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::atlas::{Check, Mark, Source};
    use crate::facts::{Code, ColumnFacts, Line, Unit};
    use crate::{Column, Reference};

    fn invoices() -> Table {
        Table::new(
            Name::new("billing", "invoices"),
            vec![
                Column::new("id", "bigint"),
                Column::new("order_id", "bigint"),
                Column::new("amount_cents", "bigint"),
                Column::new("status", "smallint"),
                Column::new("issued_at", "timestamp with time zone"),
                Column::new("pdf_url", "text"),
            ],
        )
        .with_references(vec![Reference::new(
            &["order_id"],
            Name::new("public", "orders"),
            &["id"],
        )])
    }

    #[test]
    fn answers_need_a_row_units_zones_codes_and_meanings_but_not_keys() {
        let needed: Vec<(Needed, u32)> = needs(&invoices(), None)
            .into_iter()
            .map(|n| (n.needed, n.weight))
            .collect();
        assert_eq!(
            needed,
            vec![
                (Needed::Row, 2),
                (Needed::Unit("amount_cents".into()), 3),
                (Needed::Codes("status".into()), 3),
                (Needed::Time("issued_at".into()), 2),
                (Needed::Means("pdf_url".into()), 1),
            ]
        );
    }

    #[test]
    fn understanding_weighs_each_need_by_where_its_fact_came_from() {
        let catalog = Catalog::new(vec![invoices()]);
        let name = Name::new("billing", "invoices");
        let facts = Facts {
            row: Line::new("One invoice for one order").ok(),
            columns: vec![
                ColumnFacts {
                    unit: Some(Unit::Cents),
                    ..ColumnFacts::named("amount_cents")
                },
                ColumnFacts {
                    codes: vec![Code {
                        value: "1".into(),
                        means: Line::new("draft").unwrap(),
                    }],
                    ..ColumnFacts::named("status")
                },
            ],
            ..Facts::default()
        };
        let now = SystemTime::now();
        let mut ledger = Ledger::default();
        ledger.mark_fact(name.clone(), "row", Mark::new(Source::Told, now));
        ledger.mark_fact(
            name.clone(),
            "unit:amount_cents",
            Mark::new(Source::Drafted, now),
        );
        ledger.mark_fact(
            name.clone(),
            "code:status:1",
            Mark::new(Source::Inferred, now),
        );
        let seen = understanding(
            &catalog,
            |_| Some(&facts),
            &DatabaseFacts::default(),
            &ledger,
            &[],
        );
        let table = seen.table(&name).unwrap();
        // Row 2×3 + unit 3×2 + codes 3×1 = 15 of (2+3+3+2+1)×3 = 33.
        assert_eq!(table.percent, 45);
        assert_eq!(seen.percent, 45);
        assert_eq!(table.known, (4, 6), "issued_at and pdf_url unknown");
        assert_eq!(
            table
                .gaps
                .iter()
                .map(|g| g.needed.clone())
                .collect::<Vec<_>>(),
            vec![
                Needed::Codes("status".into()),
                Needed::Time("issued_at".into()),
                Needed::Means("pdf_url".into()),
            ],
            "a guess is still a gap, heaviest first"
        );

        // A check that passes makes the guess well understood.
        ledger.check_fact(
            name.clone(),
            "code:status:1",
            Check {
                environment: "staging".into(),
                at: now,
                ok: true,
                note: "seen".into(),
            },
        );
        let seen = understanding(
            &catalog,
            |_| Some(&facts),
            &DatabaseFacts::default(),
            &ledger,
            &[],
        );
        assert_eq!(seen.table(&name).unwrap().percent, 63);
        let left = understanding(
            &catalog,
            |_| Some(&facts),
            &DatabaseFacts::default(),
            &ledger,
            &["billing"],
        );
        assert_eq!(left.percent, 0, "a left-out schema doesn't count");
    }
}
