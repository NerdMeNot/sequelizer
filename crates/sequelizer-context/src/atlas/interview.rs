//! "Teach me": a few questions a person can answer in a word, where
//! answers guess most. Each is worked out on this Mac from what isn't
//! known yet: a flag that looks like test data, the date among several
//! times, a join the names suggest, a fact whose check failed, a money
//! column's unit, a time without a zone; and, where only a person can
//! say, what a row is, what a column means or its codes mean (typed).
//!
//! An answer becomes facts marked told by the person; a No is kept as
//! asked, so the question isn't asked again.

use super::infer::infer;
use super::mark::{Ledger, Level};
use super::need::{Needed, Understanding};
use crate::facts::{Code, ColumnFacts, Facts, Field, Filter, Join, Line, Time, Unit, Zone};
use crate::{Catalog, Name, Table};

/// Questions asked at most at a time.
pub const AT_MOST: usize = 10;

/// What a question asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// Rows where this flag is true are test data, to leave out.
    TestFlag { column: Box<str> },
    /// This time is the row's date.
    Date { column: Box<str> },
    /// This column reaches that table's column.
    Join {
        column: Box<str>,
        to: Name,
        to_column: Box<str>,
    },
    /// A fact whose newest check failed: is it right anyway?
    Failed { field: Field, note: Box<str> },
    /// A money column counts cents (No: whole units).
    Cents { column: Box<str> },
    /// A time without a zone is kept in UTC.
    Utc { column: Box<str> },
    /// What one row is: typed.
    Row,
    /// What a column means: typed.
    Means { column: Box<str> },
    /// What a column's codes mean: typed, `1 draft, 2 sent`.
    Codes { column: Box<str> },
}

impl Asked {
    /// Whether Yes and No answer it; else it is typed.
    #[must_use]
    pub const fn yes_or_no(&self) -> bool {
        !matches!(self, Self::Row | Self::Means { .. } | Self::Codes { .. })
    }
}

/// One question about a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub table: Name,
    pub asked: Asked,
    /// As the person reads it.
    pub text: String,
    /// What led to it, in a line, when there is more to say.
    pub why: Option<String>,
}

impl Question {
    /// A stable key, kept once it was answered so it isn't asked again.
    #[must_use]
    pub fn key(&self) -> String {
        let what = match &self.asked {
            Asked::TestFlag { column } => format!("test:{column}"),
            Asked::Date { column } => format!("date:{column}"),
            Asked::Join {
                column,
                to,
                to_column,
            } => format!("join:{column}:{to}:{to_column}"),
            Asked::Failed { field, .. } => format!("failed:{}", field.key()),
            Asked::Cents { column } => format!("cents:{column}"),
            Asked::Utc { column } => format!("utc:{column}"),
            Asked::Row => "row".into(),
            Asked::Means { column } => format!("means:{column}"),
            Asked::Codes { column } => format!("codes:{column}"),
        };
        format!("asked:{what}")
    }
}

/// A person's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    Said(Box<str>),
}

/// What an answer changes: facts to add (each told by the person) and
/// facts to take away.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answered {
    pub add: Facts,
    pub remove: Vec<Field>,
}

const TEST_FLAGS: [&str; 6] = [
    "is_test",
    "test",
    "is_demo",
    "is_sandbox",
    "is_internal",
    "is_fake",
];

/// Times named like a row's date, in the order they are preferred.
const DATES: [&str; 6] = [
    "placed_at",
    "ordered_at",
    "booked_at",
    "issued_at",
    "occurred_at",
    "created_at",
];

/// The thing a table holds one of: `orders` is "order".
fn thing(table: &Name) -> String {
    let name = table.table.replace('_', " ");
    name.strip_suffix("ies")
        .map(|stem| format!("{stem}y"))
        .or_else(|| name.strip_suffix('s').map(str::to_owned))
        .unwrap_or(name)
}

/// A question about `table`, kept on it.
fn question(name: &Name, asked: Asked, text: String, why: Option<String>) -> Question {
    Question {
        table: name.clone(),
        asked,
        text,
        why,
    }
}

/// A question for each fact whose newest check failed.
fn failed(name: &Name, facts: &Facts, ledger: &Ledger) -> Vec<Question> {
    crate::facts::fields(facts)
        .into_iter()
        .filter_map(|(field, value)| {
            let checks = ledger.checks(name, &field.key());
            let failed = checks.iter().max_by_key(|c| c.at).filter(|c| !c.ok)?;
            Some(question(
                name,
                Asked::Failed {
                    field: field.clone(),
                    note: failed.note.clone(),
                },
                failed_text(&field, &value, name),
                Some(format!(
                    "Checked on {}: {}",
                    failed.environment, failed.note
                )),
            ))
        })
        .collect()
}

/// Test flags not left out yet, and which of several times is the row's
/// date.
fn flags_and_dates(table: &Table, facts: Option<&Facts>) -> Vec<Question> {
    let name = &table.name;
    let ask = |asked: Asked, text: String, why: Option<String>| question(name, asked, text, why);
    let column_facts =
        |column: &str| facts.and_then(|f| f.columns.iter().find(|c| &*c.name == column));
    let leaves_out =
        |column: &str| facts.is_some_and(|f| f.leave_out.iter().any(|l| l.keep.contains(column)));
    let mut out = Vec::new();
    for column in &table.columns {
        let lower = column.name.to_lowercase();
        if column.type_name.to_lowercase() == "boolean"
            && TEST_FLAGS.contains(&lower.as_str())
            && !leaves_out(&column.name)
        {
            out.push(ask(
                Asked::TestFlag {
                    column: column.name.clone(),
                },
                format!(
                    "Are rows with {} = true test {}s, to leave out?",
                    column.name,
                    thing(name)
                ),
                None,
            ));
        }
    }
    let times: Vec<&str> = table
        .columns
        .iter()
        .filter(|c| crate::facts::holds_time(&c.type_name))
        .map(|c| &*c.name)
        .collect();
    let dated = times
        .iter()
        .any(|t| column_facts(t).and_then(|c| c.means.as_ref()).is_some());
    if times.len() >= 2
        && !dated
        && let Some(date) = DATES.iter().find(|d| times.contains(d))
    {
        out.push(ask(
            Asked::Date {
                column: (*date).into(),
            },
            format!("Is {date} the {}'s date?", thing(name)),
            Some(format!(
                "It has {} times: {}",
                times.len(),
                times.join(", ")
            )),
        ));
    }
    out
}

/// The questions worth asking about one table, most useful first.
fn about(
    table: &Table,
    facts: Option<&Facts>,
    catalog: &Catalog,
    ledger: &Ledger,
    understanding: &Understanding,
) -> Vec<Question> {
    let name = &table.name;
    let column_facts =
        |column: &str| facts.and_then(|f| f.columns.iter().find(|c| &*c.name == column));
    let ask = |asked: Asked, text: String, why: Option<String>| question(name, asked, text, why);
    // Facts whose newest check failed come first: something is wrong.
    let mut out = facts.map_or_else(Vec::new, |facts| failed(name, facts, ledger));
    out.extend(flags_and_dates(table, facts));
    for join in infer(table, catalog, facts).joins {
        out.push(ask(
            Asked::Join {
                column: join.column.clone(),
                to: join.to.clone(),
                to_column: join.to_column.clone(),
            },
            format!(
                "Does {}.{} point at {}.{}?",
                name.table, join.column, join.to.table, join.to_column
            ),
            Some("No foreign key says so; the names suggest it".into()),
        ));
    }
    let gaps = understanding
        .table(name)
        .map_or(&[][..], |t| t.gaps.as_slice());
    for need in gaps {
        let level = |field: Field| ledger.level(name, &field.key());
        let question = match &need.needed {
            Needed::Row => Some(ask(
                Asked::Row,
                format!("What is one row of {}?", name.table),
                None,
            )),
            Needed::Unit(c) if column_facts(c).and_then(|f| f.unit).is_none() => Some(ask(
                Asked::Cents { column: c.clone() },
                format!("Is {}.{} in cents?", name.table, c),
                Some("No means whole units, with decimals".into()),
            )),
            Needed::Time(c)
                if !table
                    .columns
                    .iter()
                    .any(|col| col.name == *c && col.type_name.contains("with time zone")) =>
            {
                Some(ask(
                    Asked::Utc { column: c.clone() },
                    format!("Are the times in {}.{} kept in UTC?", name.table, c),
                    Some("Its type keeps no time zone".into()),
                ))
            }
            Needed::Codes(c) => Some(ask(
                Asked::Codes { column: c.clone() },
                format!("What do the codes in {}.{} mean?", name.table, c),
                Some("Type each code and what it means: 1 draft, 2 sent".into()),
            )),
            Needed::Means(c) if level(Field::Means(c.clone())) < Level::Partly => Some(ask(
                Asked::Means { column: c.clone() },
                format!("What does {}.{} hold?", name.table, c),
                None,
            )),
            _ => None,
        };
        out.extend(question);
    }
    out
}

/// A fact whose check failed, asked as the board asks it: "Is
/// payouts.fee in cents?"
fn failed_text(field: &Field, value: &str, table: &Name) -> String {
    let t = &table.table;
    match field {
        Field::Unit(c) => format!("Is {t}.{c} in {value}?"),
        Field::Code(c, v) => format!("Does {t}.{c} = {v} mean “{value}”?"),
        Field::Join(c, to, to_c) => format!("Does {t}.{c} point at {}.{to_c}?", to.table),
        Field::Means(c) => format!("Does {t}.{c} hold “{value}”?"),
        other => format!("Is it right: {} of {t}?", other.label()),
    }
}

/// At most [`AT_MOST`] questions about `tables`, the weakest tables
/// first, leaving out those answered before.
#[must_use]
pub fn questions<'f>(
    tables: &[Name],
    catalog: &Catalog,
    facts_of: impl Fn(&Name) -> Option<&'f Facts>,
    ledger: &Ledger,
    understanding: &Understanding,
) -> Vec<Question> {
    let mut ordered: Vec<&Table> = tables.iter().filter_map(|n| catalog.get(n)).collect();
    ordered.sort_by_key(|t| {
        let seen = understanding.table(&t.name);
        (
            seen.map_or(0, |s| s.percent),
            std::cmp::Reverse(seen.map_or(1, |s| s.weight)),
        )
    });
    let asked = |q: &Question| ledger.mark(&q.table, &q.key()).is_some();
    // A failed check first anywhere, then by table, a few from each so
    // one wide table doesn't take every question.
    let all: Vec<Vec<Question>> = ordered
        .iter()
        .map(|t| {
            about(t, facts_of(&t.name), catalog, ledger, understanding)
                .into_iter()
                .filter(|q| !asked(q))
                .collect()
        })
        .collect();
    let failed = all
        .iter()
        .flatten()
        .filter(|q| matches!(q.asked, Asked::Failed { .. }));
    let rest = (0..AT_MOST).flat_map(|round| {
        all.iter().filter_map(move |list| {
            list.iter()
                .filter(|q| !matches!(q.asked, Asked::Failed { .. }))
                .nth(round)
        })
    });
    failed.chain(rest).take(AT_MOST).cloned().collect()
}

/// Codes typed as `1 draft, 2 sent; 3 = paid`: a value, then what it
/// means, each pair split by a comma, semicolon or new line.
fn codes_said(said: &str) -> Vec<Code> {
    said.split([',', ';', '\n'])
        .filter_map(|part| {
            let part = part.trim();
            let (value, means) =
                part.split_once(|c: char| c.is_whitespace() || c == '=' || c == ':')?;
            let means = means.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '=' | ':' | '-' | '–')
            });
            Some(Code {
                value: value.trim().into(),
                means: Line::cut(means)?,
            })
        })
        .collect()
}

/// What `answer` to `question` changes. `None` when it changes nothing
/// (a No, or a typed answer with nothing in it): it is still kept as
/// asked.
#[must_use]
pub fn answer(question: &Question, answer: &Answer) -> Option<Answered> {
    let add = |facts: Facts| {
        Some(Answered {
            add: facts,
            remove: Vec::new(),
        })
    };
    let said = match answer {
        Answer::Said(text) if !text.trim().is_empty() => Some(text.trim()),
        _ => None,
    };
    let yes = *answer == Answer::Yes;
    match (&question.asked, said) {
        (Asked::TestFlag { column }, _) if yes => add(Facts {
            leave_out: vec![Filter {
                keep: format!("NOT {column}").into(),
                why: Line::new("Test rows").ok()?,
            }],
            ..Facts::default()
        }),
        (Asked::Date { column }, _) if yes => {
            let means = Line::cut(&format!("The {}'s date", thing(&question.table)))?;
            add(Facts {
                columns: vec![ColumnFacts {
                    means: Some(means),
                    ..ColumnFacts::named(column)
                }],
                ..Facts::default()
            })
        }
        (
            Asked::Join {
                column,
                to,
                to_column,
            },
            _,
        ) if yes => add(Facts {
            joins: vec![Join {
                column: column.clone(),
                to: to.clone(),
                to_column: to_column.clone(),
                note: None,
            }],
            ..Facts::default()
        }),
        // Right after all: kept as told, which a failed check no longer
        // outweighs until the next one.
        (Asked::Failed { .. }, _) if yes => add(Facts::default()),
        (Asked::Failed { field, .. }, _) if *answer == Answer::No => Some(Answered {
            add: Facts::default(),
            remove: vec![field.clone()],
        }),
        (Asked::Cents { column }, _) if yes => add(column_with_unit(column, Unit::Cents)),
        (Asked::Cents { column }, _) if *answer == Answer::No => {
            add(column_with_unit(column, Unit::Money))
        }
        (Asked::Utc { column }, _) if yes => add(column_in_zone(column, Zone::new("UTC")?)),
        (Asked::Utc { column }, Some(zone)) => add(column_in_zone(column, Zone::new(zone)?)),
        (Asked::Row, Some(text)) => add(Facts {
            row: Some(Line::cut(text)?),
            ..Facts::default()
        }),
        (
            Asked::Means { column }
            | Asked::Failed {
                field: Field::Means(column),
                ..
            },
            Some(text),
        ) => add(Facts {
            columns: vec![ColumnFacts {
                means: Some(Line::cut(text)?),
                ..ColumnFacts::named(column)
            }],
            ..Facts::default()
        }),
        (Asked::Codes { column }, Some(text)) => {
            let codes = codes_said(text);
            (!codes.is_empty()).then(|| Answered {
                add: Facts {
                    columns: vec![ColumnFacts {
                        codes,
                        ..ColumnFacts::named(column)
                    }],
                    ..Facts::default()
                },
                remove: Vec::new(),
            })
        }
        _ => None,
    }
}

fn column_in_zone(column: &str, stored: Zone) -> Facts {
    Facts {
        columns: vec![ColumnFacts {
            time: Some(Time {
                stored,
                reported: None,
            }),
            ..ColumnFacts::named(column)
        }],
        ..Facts::default()
    }
}

fn column_with_unit(column: &str, unit: Unit) -> Facts {
    Facts {
        columns: vec![ColumnFacts {
            unit: Some(unit),
            ..ColumnFacts::named(column)
        }],
        ..Facts::default()
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;
    use crate::atlas::{Check, Mark, Source, understanding};
    use crate::facts::DatabaseFacts;
    use crate::{Column, Reference};

    fn catalog() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("public", "orders"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("customer_id", "bigint"),
                    Column::new("status", "smallint"),
                    Column::new("total_cents", "bigint"),
                    Column::new("is_test", "boolean"),
                    Column::new("placed_at", "timestamp with time zone"),
                    Column::new("created_at", "timestamp with time zone"),
                ],
            ),
            Table::new(
                Name::new("public", "customers"),
                vec![Column::new("id", "bigint")],
            ),
            Table::new(
                Name::new("public", "order_events"),
                vec![
                    Column::new("id", "bigint"),
                    Column::new("order_id", "bigint"),
                ],
            )
            .with_references(vec![Reference::new(
                &["order_id"],
                Name::new("public", "orders"),
                &["id"],
            )]),
        ])
    }

    #[test]
    fn questions_come_from_what_isnt_known_weakest_first_and_not_twice() {
        let catalog = catalog();
        let orders = Name::new("public", "orders");
        let none = |_: &Name| -> Option<&Facts> { None };
        let ledger = Ledger::default();
        let seen = understanding(&catalog, none, &DatabaseFacts::default(), &ledger, &[]);
        let asked = questions(
            std::slice::from_ref(&orders),
            &catalog,
            none,
            &ledger,
            &seen,
        );
        let texts: Vec<&str> = asked.iter().map(|q| q.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "Are rows with is_test = true test orders, to leave out?",
                "Is placed_at the order's date?",
                "Does orders.customer_id point at customers.id?",
                "What do the codes in orders.status mean?",
                "Is orders.total_cents in cents?",
                "What is one row of orders?",
            ]
        );
        let mut ledger = Ledger::default();
        let first = asked.first().unwrap();
        ledger.mark_fact(
            orders.clone(),
            &first.key(),
            Mark::new(Source::Told, SystemTime::now()),
        );
        let again = questions(&[orders], &catalog, none, &ledger, &seen);
        assert_eq!(
            again.len(),
            asked.len() - 1,
            "answered once, not asked again"
        );
    }

    #[test]
    fn a_failed_check_is_asked_first_and_answers_become_facts() {
        let catalog = catalog();
        let orders = Name::new("public", "orders");
        let facts = answer(
            &Question {
                table: orders.clone(),
                asked: Asked::Cents {
                    column: "total_cents".into(),
                },
                text: String::new(),
                why: None,
            },
            &Answer::Yes,
        )
        .unwrap()
        .add;
        let mut ledger = Ledger::default();
        ledger.check_fact(
            orders.clone(),
            "unit:total_cents",
            Check {
                environment: "staging".into(),
                at: SystemTime::now(),
                ok: false,
                note: "values have decimals: range 1.5–9".into(),
            },
        );
        let seen = understanding(
            &catalog,
            |_| Some(&facts),
            &DatabaseFacts::default(),
            &ledger,
            &[],
        );
        let asked = questions(
            std::slice::from_ref(&orders),
            &catalog,
            |_| Some(&facts),
            &ledger,
            &seen,
        );
        let first = asked.first().unwrap();
        assert_eq!(first.text, "Is orders.total_cents in cents?");
        assert_eq!(
            first.why.as_deref(),
            Some("Checked on staging: values have decimals: range 1.5–9")
        );
        let no = answer(first, &Answer::No).unwrap();
        assert_eq!(no.remove, vec![Field::Unit("total_cents".into())]);

        let codes = Question {
            table: orders,
            asked: Asked::Codes {
                column: "status".into(),
            },
            text: String::new(),
            why: None,
        };
        let said = answer(
            &codes,
            &Answer::Said("1 draft, 2 = sent; 3: paid\n4 - void".into()),
        )
        .unwrap()
        .add;
        let listed: Vec<(String, String)> = said
            .columns
            .first()
            .unwrap()
            .codes
            .iter()
            .map(|c| (c.value.to_string(), c.means.to_string()))
            .collect();
        let pair = |v: &str, m: &str| (v.to_owned(), m.to_owned());
        assert_eq!(
            listed,
            vec![
                pair("1", "draft"),
                pair("2", "sent"),
                pair("3", "paid"),
                pair("4", "void")
            ]
        );
        assert_eq!(answer(&codes, &Answer::Said("  ".into())), None);
    }
}
