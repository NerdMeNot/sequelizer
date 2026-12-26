//! What was picked for a built question, as the lines Sequelizer's file
//! keeps: a word for what the line is, then its parts, tabs between them.

use super::{Against, Built, Col, Each, Holds, Joined, Keeps, Measure, Only, Step, Sum};
use crate::filter::{Test, Unit};

/// `built` as text, read back by [`built_from`].
#[must_use]
pub fn built_text(built: &Built) -> String {
    let mut lines = vec![line(["from", &built.schema, &built.table])];
    lines.extend(built.joins.iter().map(|join| {
        let pairs = join.columns.iter().zip(&join.target_columns);
        line(
            ["join", &join.schema, &join.table]
                .into_iter()
                .chain(pairs.flat_map(|(from, to)| [&**from, &**to])),
        )
    }));
    lines.extend(
        built
            .keeps
            .iter()
            .map(|keeps| line(["keeps", &keeps.said, &keeps.sql])),
    );
    lines.extend(built.show.iter().map(|measure| {
        let head = ["show", measure.sum.key()].map(str::to_owned);
        line(
            head.into_iter()
                .chain(measure.col.iter().flat_map(col_parts)),
        )
    }));
    lines.extend(built.only.iter().map(|only| {
        let head = ["only".to_owned()].into_iter().chain(col_parts(&only.col));
        line(head.chain(holds_parts(&only.holds)))
    }));
    lines.extend(built.each.iter().map(|each| {
        let step = each.by.map(|step| step.word().to_owned());
        line(
            ["each".to_owned()]
                .into_iter()
                .chain(col_parts(&each.col))
                .chain(step),
        )
    }));
    lines.join("\n")
}

/// What [`built_text`] wrote; `None` for anything else, which then stays
/// a question in SQL.
#[must_use]
pub fn built_from(text: &str) -> Option<Built> {
    let lines: Vec<Vec<String>> = text
        .lines()
        .map(|line| line.split('\t').map(plain).collect())
        .collect();
    let (first, rest) = lines.split_first()?;
    let [from, schema, table] = first.as_slice() else {
        return None;
    };
    let start = Built {
        show: Vec::new(),
        ..Built::from(schema, table)
    };
    (from == "from").then_some(())?;
    rest.iter()
        .try_fold(start, |built, parts| with_line(built, parts))
}

fn with_line(mut built: Built, parts: &[String]) -> Option<Built> {
    let (what, rest) = parts.split_first()?;
    match (what.as_str(), rest) {
        ("join", [schema, table, pairs @ ..]) if pairs.len().is_multiple_of(2) => {
            let side = |skip| {
                pairs
                    .iter()
                    .skip(skip)
                    .step_by(2)
                    .map(|name| Box::from(name.as_str()))
                    .collect()
            };
            built.joins.push(Joined {
                columns: side(0),
                schema: schema.as_str().into(),
                table: table.as_str().into(),
                target_columns: side(1),
            });
        }
        ("keeps", [said, sql]) => built.keeps.push(Keeps {
            said: said.as_str().into(),
            sql: sql.as_str().into(),
        }),
        ("show", [sum, col @ ..]) => {
            let sum = Sum::of_key(sum)?;
            let col = match col {
                [] if sum == Sum::Rows => None,
                [table, name, kind] => Some(col_of(table, name, kind)?),
                _ => return None,
            };
            built.show.push(Measure { sum, col });
        }
        ("only", [table, name, kind, holds @ ..]) => built.only.push(Only {
            col: col_of(table, name, kind)?,
            holds: holds_of(holds)?,
        }),
        ("each", [table, name, kind]) => built.each.push(Each {
            col: col_of(table, name, kind)?,
            by: None,
        }),
        ("each", [table, name, kind, step]) => built.each.push(Each {
            col: col_of(table, name, kind)?,
            by: Some(Step::of_word(step)?),
        }),
        _ => return None,
    }
    // A column of a join that isn't there can't be read.
    let known = built.joins.len();
    let fits = |col: &Col| col.table <= known;
    let all = built.show.iter().filter_map(|m| m.col.as_ref());
    let all = all.chain(built.only.iter().map(|o| &o.col));
    let mut all = all.chain(built.each.iter().map(|e| &e.col));
    all.all(fits).then_some(built)
}

fn col_parts(col: &Col) -> [String; 3] {
    [
        col.table.to_string(),
        col.name.to_string(),
        col.type_name.to_string(),
    ]
}

fn col_of(table: &str, name: &str, type_name: &str) -> Option<Col> {
    Some(Col {
        table: table.parse().ok()?,
        name: name.into(),
        type_name: type_name.into(),
    })
}

fn holds_parts(holds: &Holds) -> Vec<String> {
    let one = |word: &str, value: &str| vec![word.to_owned(), value.to_owned()];
    match holds {
        Holds::Asked(Against::Is, name) => one("asked", name),
        Holds::Asked(Against::From, name) => one("asked-from", name),
        Holds::Fixed(test) => match test {
            Test::Equals(v) => one("is", v),
            Test::NotEquals(v) => one("not", v),
            Test::Contains(v) => one("contains", v),
            Test::Above(v) => one("above", v),
            Test::Below(v) => one("below", v),
            Test::AtLeast(v) => one("at-least", v),
            Test::AtMost(v) => one("at-most", v),
            Test::IsNull => vec!["null".to_owned()],
            Test::IsNotNull => vec!["not-null".to_owned()],
            Test::InLast { amount, unit } => {
                vec![
                    "last".to_owned(),
                    amount.to_string(),
                    unit.word(2).to_owned(),
                ]
            }
            Test::OneOf(values) => ["one-of".to_owned()]
                .into_iter()
                .chain(values.iter().map(ToString::to_string))
                .collect(),
            Test::PathEquals { path, value } => ["path".to_owned(), value.to_string()]
                .into_iter()
                .chain(path.iter().map(ToString::to_string))
                .collect(),
        },
    }
}

fn holds_of(parts: &[String]) -> Option<Holds> {
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    let boxed = |values: &[&str]| values.iter().map(|v| Box::from(*v)).collect();
    Some(match parts.as_slice() {
        ["asked", name] => Holds::Asked(Against::Is, (*name).into()),
        ["asked-from", name] => Holds::Asked(Against::From, (*name).into()),
        ["is", v] => Holds::Fixed(Test::Equals((*v).into())),
        ["not", v] => Holds::Fixed(Test::NotEquals((*v).into())),
        ["contains", v] => Holds::Fixed(Test::Contains((*v).into())),
        ["above", v] => Holds::Fixed(Test::Above((*v).into())),
        ["below", v] => Holds::Fixed(Test::Below((*v).into())),
        ["at-least", v] => Holds::Fixed(Test::AtLeast((*v).into())),
        ["at-most", v] => Holds::Fixed(Test::AtMost((*v).into())),
        ["null"] => Holds::Fixed(Test::IsNull),
        ["not-null"] => Holds::Fixed(Test::IsNotNull),
        ["last", amount, unit] => Holds::Fixed(Test::InLast {
            amount: amount.parse().ok()?,
            unit: Unit::ALL.into_iter().find(|u| u.word(2) == *unit)?,
        }),
        ["one-of", values @ ..] => Holds::Fixed(Test::OneOf(boxed(values))),
        ["path", value, path @ ..] => Holds::Fixed(Test::PathEquals {
            path: boxed(path),
            value: (*value).into(),
        }),
        _ => return None,
    })
}

/// A line of the parts, each with its tabs and line breaks written out.
fn line<T: AsRef<str>>(parts: impl IntoIterator<Item = T>) -> String {
    let written: Vec<String> = parts
        .into_iter()
        .map(|part| {
            part.as_ref()
                .replace('\\', "\\\\")
                .replace('\t', "\\t")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
        })
        .collect();
    written.join("\t")
}

fn plain(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    let mut chars = part.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some(other) => other,
                None => '\\',
            },
            c => c,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(table: usize, name: &str) -> Col {
        Col {
            table,
            name: name.into(),
            type_name: "text".into(),
        }
    }

    #[test]
    fn what_was_picked_reads_back_as_it_was_whatever_is_in_it() {
        let tests = [
            Test::Equals("a\tb\\n\nc".into()),
            Test::NotEquals("".into()),
            Test::OneOf(["x".into(), "y z".into()].into()),
            Test::Contains("%".into()),
            Test::Above("1".into()),
            Test::Below("2".into()),
            Test::AtLeast("3".into()),
            Test::AtMost("4".into()),
            Test::IsNull,
            Test::IsNotNull,
            Test::InLast {
                amount: 3,
                unit: Unit::Week,
            },
            Test::PathEquals {
                path: ["device".into(), "0".into()].into(),
                value: "ios".into(),
            },
        ];
        let built = Built {
            joins: vec![Joined {
                columns: vec!["order_id".into()],
                schema: "sales".into(),
                table: "orders".into(),
                target_columns: vec!["id".into()],
            }],
            keeps: vec![Keeps {
                said: "status is not 9 test".into(),
                sql: "status <> 9".into(),
            }],
            show: vec![
                Measure::rows(),
                Measure {
                    sum: Sum::Total,
                    col: Some(col(0, "amount")),
                },
            ],
            only: tests
                .into_iter()
                .map(Holds::Fixed)
                .chain([
                    Holds::Asked(Against::From, "since".into()),
                    Holds::Asked(Against::Is, "reason".into()),
                ])
                .map(|holds| Only {
                    col: col(1, "country"),
                    holds,
                })
                .collect(),
            each: vec![
                Each {
                    col: col(0, "refunded_at"),
                    by: Some(Step::Week),
                },
                Each {
                    col: col(1, "country"),
                    by: None,
                },
            ],
            ..Built::from("sales", "refunds")
        };
        assert_eq!(built_from(&built_text(&built)), Some(built));
    }

    #[test]
    fn text_it_did_not_write_is_not_read() {
        for text in [
            "",
            "join\ta\tb",
            "from\ta",
            "from\ta\tb\nshow\tnonsense",
            "from\ta\tb\nshow\ttotal",
            "from\ta\tb\neach\t1\tx\ttext",
            "from\ta\tb\neach\tx\tx\ttext",
            "from\ta\tb\nonly\t0\tx\ttext\tlast\tmany\tdays",
        ] {
            assert_eq!(built_from(text), None, "{text:?}");
        }
    }
}
