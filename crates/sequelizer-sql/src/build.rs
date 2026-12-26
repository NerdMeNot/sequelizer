//! The SQL of a question built by picking: written the way a person
//! would, so it reads well when it is opened in Query.

use sequelizer_engine::filter::{Family, Test};
use sequelizer_engine::question::{Against, Built, Col, Holds, Joined, Measure, Only, Sum};

use crate::blanks::numbered;
use crate::complete::is_left_out;
use crate::dialect::{Rules, rules};
use crate::{Dialect, quote_name_in};

/// `built` as SQL, with a `:name` for each value asked each time. `None`
/// where a condition has no way to be written in this dialect.
#[must_use]
pub fn write(dialect: Dialect, built: &Built) -> Option<String> {
    let names = names(built);
    let joined = !built.joins.is_empty();
    let column = |col: &Col| -> Option<String> {
        let name = quote_name_in(dialect, &col.name);
        Some(if joined {
            format!("{}.{name}", quote_name_in(dialect, names.get(col.table)?))
        } else {
            name.into_owned()
        })
    };
    let rules = rules(dialect);

    let each: Vec<(String, String)> = built
        .each
        .iter()
        .map(|each| {
            let column = column(&each.col)?;
            Some(match each.by {
                Some(step) => (
                    (rules.writes.start_of)(step, &column),
                    step.word().to_owned(),
                ),
                None => (column, each.col.name.to_string()),
            })
        })
        .collect::<Option<_>>()?;
    let rows = [Measure::rows()];
    let show = if built.show.is_empty() {
        &rows
    } else {
        built.show.as_slice()
    };
    let figures: Vec<(String, String)> = show
        .iter()
        .map(|measure| {
            let of = measure.col.as_ref().map(&column);
            let name = |word: &str| {
                let column = measure.col.as_ref().map_or("", |c| &c.name);
                format!("{word}{column}")
            };
            Some(match (measure.sum, of) {
                (Sum::Rows, _) => ("count(*)".to_owned(), built.table.to_string()),
                (Sum::Total, Some(of)) => (format!("sum({})", of?), name("")),
                (Sum::Average, Some(of)) => (format!("avg({})", of?), name("average_")),
                (Sum::Least, Some(of)) => (format!("min({})", of?), name("smallest_")),
                (Sum::Most, Some(of)) => (format!("max({})", of?), name("largest_")),
                (Sum::Different, Some(of)) => {
                    (format!("count(DISTINCT {})", of?), name("different_"))
                }
                (_, None) => return None,
            })
        })
        .collect::<Option<_>>()?;
    let output = apart(each.iter().chain(&figures).map(|(_, name)| name.as_str()));
    let shown: Vec<String> = each
        .iter()
        .chain(&figures)
        .zip(&output)
        .map(|((sql, _), name)| {
            let name = quote_name_in(dialect, name);
            // `country AS country` says nothing.
            if *sql == *name || sql.ends_with(&format!(".{name}")) {
                sql.clone() // read again by the next column's comparison
            } else {
                format!("{sql} AS {name}")
            }
        })
        .collect();

    let conditions = built
        .only
        .iter()
        .map(|only| condition(dialect, &column(&only.col)?, only))
        .collect::<Option<Vec<_>>>()?;
    let kept = built.keeps.iter().map(|keeps| aside(&keeps.sql));
    let (source, conditions) = if joined {
        (joins(dialect, built, &names)?, conditions)
    } else {
        // What is left out was written for this table alone, so it can
        // stand beside the rest only while no other table is there.
        let table = path(dialect, &built.schema, &built.table);
        (table, kept.chain(conditions).collect())
    };

    let shown = if built.lists_rows() {
        // The rows themselves, as the table has them.
        match names.first().filter(|_| joined) {
            Some(main) => format!("{}.*", quote_name_in(dialect, main)),
            None => "*".to_owned(),
        }
    } else {
        shown.join(",\n       ")
    };
    let mut sql = format!("SELECT {shown}\nFROM {source}");
    if !conditions.is_empty() {
        sql.push_str("\nWHERE ");
        sql.push_str(&conditions.join("\n  AND "));
    }
    Some(sql + &grouping(built))
}

/// By what the figures are told apart, and in which order.
fn grouping(built: &Built) -> String {
    let each = built.each.len();
    if each == 0 {
        return String::new();
    }
    let places: Vec<String> = (1..=each).map(|n| n.to_string()).collect();
    let places = places.join(", ");
    // Time runs forward; anything else starts with the most.
    if built.each.iter().any(|each| each.by.is_some()) {
        format!("\nGROUP BY {places}\nORDER BY {places}")
    } else {
        format!("\nGROUP BY {places}\nORDER BY {} DESC", each + 1)
    }
}

/// What the query calls each table: its name, numbered where two share it.
fn names(built: &Built) -> Vec<String> {
    apart(std::iter::once(&*built.table).chain(built.joins.iter().map(|j| &*j.table)))
}

/// The names with no two the same: the second `orders` is `orders_2`.
fn apart<'n>(names: impl Iterator<Item = &'n str>) -> Vec<String> {
    names.fold(Vec::new(), |mut known: Vec<String>, name| {
        let free = numbered(name, |tried| known.iter().any(|k| k == tried));
        known.push(free);
        known
    })
}

fn path(dialect: Dialect, schema: &str, table: &str) -> String {
    let table = quote_name_in(dialect, table);
    if schema.is_empty() || is_left_out(dialect, schema) {
        table.into_owned()
    } else {
        format!("{}.{table}", quote_name_in(dialect, schema))
    }
}

/// A condition written elsewhere, in brackets where it could reach past
/// its own end.
fn aside(sql: &str) -> String {
    let words = sql.to_ascii_lowercase();
    if words.split_whitespace().any(|w| w == "or") {
        format!("({sql})")
    } else {
        sql.to_owned()
    }
}

/// The table and those joined to it. Every row of the first stays, once:
/// a join follows a reference to the one row it points at.
fn joins(dialect: Dialect, built: &Built, names: &[String]) -> Option<String> {
    let whole = path(dialect, &built.schema, &built.table);
    let main = quote_name_in(dialect, names.first()?);
    let first = if built.keeps.is_empty() {
        whole
    } else {
        let kept: Vec<String> = built.keeps.iter().map(|k| aside(&k.sql)).collect();
        format!(
            "(SELECT * FROM {whole} WHERE {}) AS {main}",
            kept.join(" AND ")
        )
    };
    let lines =
        built
            .joins
            .iter()
            .zip(names.iter().skip(1))
            .map(|(join, name): (&Joined, &String)| {
                let called = quote_name_in(dialect, name);
                let alias = if **name == *join.table {
                    String::new()
                } else {
                    format!(" AS {called}")
                };
                let on: Vec<String> = join
                    .columns
                    .iter()
                    .zip(&join.target_columns)
                    .map(|(from, to)| {
                        format!(
                            "{called}.{} = {main}.{}",
                            quote_name_in(dialect, to),
                            quote_name_in(dialect, from)
                        )
                    })
                    .collect();
                format!(
                    "\nLEFT JOIN {}{alias} ON {}",
                    path(dialect, &join.schema, &join.table),
                    on.join(" AND ")
                )
            });
    Some(std::iter::once(first).chain(lines).collect())
}

/// `only` as SQL on `column` (written as the query names it).
#[must_use]
pub fn condition(dialect: Dialect, column: &str, only: &Only) -> Option<String> {
    let rules = rules(dialect);
    let value = |text: &str| value(rules, &only.col.type_name, text);
    Some(match &only.holds {
        Holds::Asked(Against::Is, name) => format!("{column} = :{name}"),
        Holds::Asked(Against::From, name) => format!("{column} >= :{name}"),
        Holds::Fixed(test) => match test {
            Test::Equals(v) => format!("{column} = {}", value(v)),
            // An empty one isn't it either: `<>` would lose those rows
            // without a word.
            Test::NotEquals(v) => (rules.writes.differs)(column, &value(v)),
            Test::Above(v) => format!("{column} > {}", value(v)),
            Test::Below(v) => format!("{column} < {}", value(v)),
            Test::AtLeast(v) => format!("{column} >= {}", value(v)),
            Test::AtMost(v) => format!("{column} <= {}", value(v)),
            Test::OneOf(values) if values.is_empty() => return None,
            Test::OneOf(values) => {
                let values: Vec<String> = values.iter().map(|v| value(v)).collect();
                format!("{column} IN ({})", values.join(", "))
            }
            Test::Contains(v) => (rules.writes.contains)(column, &(rules.writes.text)(v)),
            Test::IsNull => format!("{column} IS NULL"),
            Test::IsNotNull => format!("{column} IS NOT NULL"),
            Test::InLast { amount, unit } => {
                let long = format!("{amount} {}", unit.word(*amount));
                format!("{column} >= {}", (rules.writes.ago)(&long))
            }
            // Picked in a table's rows, never here.
            Test::PathEquals { .. } => return None,
        },
    })
}

/// A value as its column takes it: a number bare, the rest quoted.
fn value(rules: &Rules, type_name: &str, text: &str) -> String {
    let bare = Family::of(type_name) == Family::Number
        && !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        && text.parse::<f64>().is_ok();
    if bare {
        text.to_owned()
    } else {
        (rules.writes.text)(text)
    }
}

/// `only`, held on a table one step away: the rows of `handle` whose
/// reference reaches one that meets it.
#[must_use]
pub fn through(dialect: Dialect, handle: &str, join: &Joined, only: &Only) -> Option<String> {
    let handle = quote_name_in(dialect, handle);
    let listed = |names: &[Box<str>], before: &str| {
        let names: Vec<String> = names
            .iter()
            .map(|n| format!("{before}{}", quote_name_in(dialect, n)))
            .collect();
        if let [one] = names.as_slice() {
            one.clone() // the one name, out of its list
        } else {
            format!("({})", names.join(", "))
        }
    };
    let held = condition(dialect, &quote_name_in(dialect, &only.col.name), only)?;
    let reached = path(dialect, &join.schema, &join.table);
    Some(format!(
        "{} IN (SELECT {} FROM {reached} WHERE {held})",
        listed(&join.columns, &format!("{handle}.")),
        listed(&join.target_columns, "")
            .trim_start_matches('(')
            .trim_end_matches(')'),
    ))
}

#[cfg(test)]
mod tests {
    use sequelizer_engine::filter::Unit;
    use sequelizer_engine::question::{Each, Keeps, Step};

    use super::*;

    const PG: Dialect = Dialect::Postgres;

    fn col(table: usize, name: &str, type_name: &str) -> Col {
        Col {
            table,
            name: name.into(),
            type_name: type_name.into(),
        }
    }

    fn orders() -> Joined {
        Joined {
            columns: vec!["order_id".into()],
            schema: "sales".into(),
            table: "orders".into(),
            target_columns: vec!["id".into()],
        }
    }

    fn weekly() -> Built {
        Built {
            keeps: vec![Keeps {
                said: "status is not 9 test".into(),
                sql: "status <> 9".into(),
            }],
            only: vec![Only {
                col: col(0, "refunded_at", "timestamp with time zone"),
                holds: Holds::Asked(Against::From, "since".into()),
            }],
            each: vec![Each {
                col: col(0, "refunded_at", "timestamp with time zone"),
                by: Some(Step::Week),
            }],
            ..Built::from("sales", "refunds")
        }
    }

    #[test]
    fn a_value_left_out_leaves_the_empty_ones_in() {
        let only = Only {
            col: col(0, "reason", "text"),
            holds: Holds::Fixed(Test::NotEquals("late".into())),
        };
        assert_eq!(
            condition(PG, "reason", &only).unwrap(),
            "reason IS DISTINCT FROM 'late'"
        );
    }

    #[test]
    fn with_nothing_summed_up_the_rows_themselves_are_shown() {
        let col = Col {
            table: 0,
            name: "reason".into(),
            type_name: "text".into(),
        };
        let late = Built {
            show: Vec::new(),
            only: vec![Only {
                col: col.clone(),
                holds: Holds::Fixed(Test::Equals("late".into())),
            }],
            ..Built::from("sales", "refunds")
        };
        assert_eq!(
            write(Dialect::Postgres, &late).unwrap(),
            "SELECT *\nFROM sales.refunds\nWHERE reason = 'late'"
        );
        // Grouped, they are counted.
        let by_reason = Built {
            each: vec![Each { col, by: None }],
            ..late
        };
        assert!(
            write(Dialect::Postgres, &by_reason)
                .unwrap()
                .contains("count(*) AS refunds")
        );
    }

    #[test]
    fn a_count_by_week_reads_as_a_person_would_write_it() {
        assert_eq!(
            write(PG, &weekly()).as_deref(),
            Some(
                "SELECT date_trunc('week', refunded_at) AS week,\n       count(*) AS refunds\n\
                 FROM sales.refunds\n\
                 WHERE status <> 9\n  AND refunded_at >= :since\n\
                 GROUP BY 1\nORDER BY 1"
            )
        );
    }

    #[test]
    fn what_is_left_out_stays_with_its_own_table_once_another_is_joined() {
        let built = Built {
            joins: vec![orders()],
            only: Vec::new(),
            each: vec![Each {
                col: col(1, "country", "text"),
                by: None,
            }],
            show: vec![Measure {
                sum: Sum::Total,
                col: Some(col(0, "amount", "numeric")),
            }],
            ..weekly()
        };
        assert_eq!(
            write(PG, &built).as_deref(),
            Some(
                "SELECT orders.country,\n       sum(refunds.amount) AS amount\n\
                 FROM (SELECT * FROM sales.refunds WHERE status <> 9) AS refunds\n\
                 LEFT JOIN sales.orders ON orders.id = refunds.order_id\n\
                 GROUP BY 1\nORDER BY 2 DESC"
            )
        );
    }

    #[test]
    fn a_table_joined_to_itself_and_odd_names_are_told_apart() {
        let built = Built {
            joins: vec![Joined {
                columns: vec!["parentId".into()],
                schema: "s".into(),
                table: "Items".into(),
                target_columns: vec!["id".into()],
            }],
            ..Built::from("s", "Items")
        };
        assert_eq!(
            write(PG, &built).as_deref(),
            Some(
                "SELECT count(*) AS \"Items\"\nFROM s.\"Items\"\n\
                 LEFT JOIN s.\"Items\" AS \"Items_2\" ON \"Items_2\".id = \"Items\".\"parentId\""
            )
        );
    }

    #[test]
    fn values_are_literals_whatever_is_typed() {
        let only = |type_name: &str, test| Only {
            col: col(0, "x", type_name),
            holds: Holds::Fixed(test),
        };
        let said = |o: &Only| condition(PG, "x", o);
        assert_eq!(
            said(&only("text", Test::Equals("a' OR 1=1 --".into()))).as_deref(),
            Some("x = 'a'' OR 1=1 --'")
        );
        assert_eq!(
            said(&only("text", Test::Equals("\\' OR 1=1 --".into()))).as_deref(),
            Some("x = E'\\\\'' OR 1=1 --'")
        );
        assert_eq!(
            said(&only("bigint", Test::Above("12".into()))).as_deref(),
            Some("x > 12")
        );
        assert_eq!(
            said(&only("bigint", Test::AtLeast("12".into()))).as_deref(),
            Some("x >= 12")
        );
        assert_eq!(
            said(&only("bigint", Test::Above("1; DROP".into()))).as_deref(),
            Some("x > '1; DROP'")
        );
        let last = Test::InLast {
            amount: 1,
            unit: Unit::Week,
        };
        assert_eq!(
            said(&only("date", last)).as_deref(),
            Some("x >= now() - interval '1 week'")
        );
        assert_eq!(said(&only("text", Test::OneOf([].into()))), None);
    }

    #[test]
    fn a_step_away_is_held_through_the_reference() {
        let only = Only {
            col: col(1, "country", "text"),
            holds: Holds::Asked(Against::Is, "country".into()),
        };
        assert_eq!(
            through(PG, "r", &orders(), &only).as_deref(),
            Some("r.order_id IN (SELECT id FROM sales.orders WHERE country = :country)")
        );
    }

    #[test]
    fn no_measure_left_lists_the_rows_and_grouped_counts_them() {
        let built = Built {
            show: Vec::new(),
            ..Built::from("", "t")
        };
        assert_eq!(
            write(Dialect::Sqlite, &built).as_deref(),
            Some("SELECT *\nFROM t")
        );
        let grouped = Built {
            each: vec![Each {
                col: col(0, "kind", "text"),
                by: None,
            }],
            ..built
        };
        assert_eq!(
            write(Dialect::Sqlite, &grouped).as_deref(),
            Some("SELECT kind,\n       count(*) AS t\nFROM t\nGROUP BY 1\nORDER BY 2 DESC")
        );
    }
}
