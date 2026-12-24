//! The database described as a whole: once its tables are written, the
//! model says in one answer what the database is, what each schema holds,
//! the words people use for its figures, and the few things only a person
//! would know, each a question with answers to press. What a person tells
//! the AI about the database comes back in the same shape.

use std::fmt::Write as _;

use super::read::{
    Fields, ReadError, entries, good_items, ident, line, lines, shortened, sql, term, text_of, top,
};
use super::yaml::Node;
use super::{ABOUT, ColumnFacts, DatabaseFacts, Facts, Field, Filter, Kind, LINE_CHARS, Line};
use super::{Term, Watch};
use crate::atlas::{merged, without};
use crate::{Catalog, Name, Table};

/// The most questions one description asks.
const ASKS: usize = 3;
/// The most answers a question offers, beside the person's own words.
const CHOICES: usize = 3;
/// The most tables named to the model, the most used first.
const TABLES: usize = 400;

/// What the model says of the whole database. Only what it said is set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Whole {
    pub about: Vec<Line>,
    pub schemas: Vec<(Box<str>, Line)>,
    pub terms: Vec<Term>,
    pub asks: Vec<Ask>,
    /// Tables whose own facts a person's words change.
    pub tables: Vec<Name>,
}

/// Something only a person would know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub table: Name,
    pub column: Option<Box<str>>,
    pub ask: Line,
    /// What led to it: "4 rows of 1.00, none ever paid".
    pub why: Option<Line>,
    /// The answers offered, the model's best guess first.
    pub choices: Vec<Choice>,
}

/// One answer to press, and what it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub say: Line,
    /// SQL true for the rows to keep, when it leaves rows out.
    pub keep: Option<Box<str>>,
    /// The column's meaning, when it says one.
    pub means: Option<Line>,
}

/// How a person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply<'a> {
    Chose(&'a Choice),
    /// In their own words.
    Said(&'a str),
}

impl Ask {
    /// What marks it as answered on its table, so it is asked once.
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}{}", Self::KEY, self.ask)
    }

    /// The start of every answered question's key.
    pub const KEY: &'static str = "asked:you:";

    /// `facts`, its table's, with the answer in them: rows left out, the
    /// column's meaning in place of the one there, or else the answer as
    /// something to know about the column.
    #[must_use]
    pub fn answered(&self, facts: &Facts, reply: Reply<'_>) -> Facts {
        let line = |said: &str| Line::cut(&format!("{} {said}", self.ask));
        let (keep, means, said) = match reply {
            Reply::Chose(choice) => (
                choice.keep.as_ref(),
                choice.means.as_ref(),
                choice.say.as_str(),
            ),
            Reply::Said(words) => (None, None, words),
        };
        match (keep, means, &self.column) {
            (Some(keep), ..) => {
                let add = Facts {
                    leave_out: Line::cut(said)
                        .map(|why| Filter {
                            keep: keep.clone(),
                            why,
                        })
                        .into_iter()
                        .collect(),
                    ..Facts::default()
                };
                merged(facts, &add)
            }
            (None, Some(means), Some(column)) => {
                let add = Facts {
                    columns: vec![ColumnFacts {
                        means: Some(means.clone()),
                        ..ColumnFacts::named(column)
                    }],
                    ..Facts::default()
                };
                merged(&without(facts, &Field::Means(column.clone())), &add)
            }
            _ => match line(said) {
                Some(line) => facts.with_watch(Watch {
                    kind: Kind::Other,
                    columns: self.column.iter().cloned().collect(),
                    line,
                }),
                None => facts.clone(),
            },
        }
    }
}

/// What the model is told to describe a whole database.
#[derive(Debug, Clone, Copy)]
pub struct WholeFrom<'a> {
    pub database: &'a str,
    /// Each table described, with its facts.
    pub tables: &'a [(&'a Table, &'a Facts)],
    pub current: &'a DatabaseFacts,
    /// What the data showed that nothing explains, a line each.
    pub unexplained: &'a [String],
    /// Questions answered before: not asked again.
    pub answered: &'a [&'a str],
    /// What a person said is wrong or missing: only what it changes comes
    /// back.
    pub note: Option<&'a str>,
}

const SHAPE: &str = "about:   # what the database is, one to three sentences\n\
  - \"A web shop. A customer places an order for one or more products.\"\n\
schemas:\n\
  schema_name: \"what it holds, in a line\"\n\
terms:   # up to five words people here are likely to use for a figure or a kind of row\n\
  - name: \"Revenue\"\n\
    also: [\"sales\"]\n\
    means: \"what it covers, in a line\"\n\
    sql: \"one SQL expression that computes it, columns written table.column\"\n\
questions:   # up to three things only a person who works here would know\n\
  - table: schema.table\n\
    column: column_name\n\
    ask: \"a short question\"\n\
    why: \"what in the tables led to it\"\n\
    answers:   # two or three, your best guess first\n\
      - say: \"the answer in a few words\"\n\
        keep: \"an SQL condition true for the rows to keep, only when the answer leaves rows out\"\n\
        means: \"the column's meaning, only when the answer says one\"\n";

/// The preamble that asks for the whole database's description, or for
/// what a person's words change in it.
#[must_use]
pub fn whole_preamble(from: &WholeFrom<'_>) -> String {
    let mut out = format!(
        "You record what a team knows about the database {}, for people and for an AI that \
         writes SQL against it, as facts in YAML. Answer with the YAML alone, in this shape, \
         leaving out every field you have nothing for:\n\n{SHAPE}",
        from.database
    );
    // Writing to a String can't fail.
    tell(&mut out, from).ok();
    out
}

fn tell(out: &mut String, from: &WholeFrom<'_>) -> std::fmt::Result {
    if from.note.is_some() {
        out.push_str("tables: [schema.table]   # the tables whose own facts it changes\n");
    }
    writeln!(
        out,
        "\nEvery text is one line of at most {LINE_CHARS} characters, in double quotes. Use only \
         the tables and columns below. Write plainly, for someone new here. Ask only what changes \
         an answer and can't be read from the tables; none is fine. Never copy a value that names \
         or identifies a person.\n\nTables:"
    )?;
    let mut tables = from.tables.to_vec();
    tables.sort_by_key(|(table, _)| std::cmp::Reverse(table.uses));
    for (table, facts) in tables.iter().take(TABLES) {
        let row = facts.row.as_ref().map_or("", Line::as_str);
        write!(out, "- {}", table.name)?;
        if let Some(rows) = table.row_estimate {
            write!(out, " (about {rows} rows)")?;
        }
        writeln!(out, ": {row}")?;
        for column in &facts.columns {
            let Some(means) = &column.means else {
                continue;
            };
            write!(out, "  - {}: {means}", column.name)?;
            if let Some(unit) = column.unit {
                write!(out, " [{}]", unit.key())?;
            }
            out.push('\n');
        }
    }
    if !from.unexplained.is_empty() {
        out.push_str("\nSeen in the data and not explained:\n");
        for line in from.unexplained {
            writeln!(out, "- {line}")?;
        }
    }
    if !from.answered.is_empty() {
        out.push_str("\nAlready answered, never ask again:\n");
        for line in from.answered {
            writeln!(out, "- {line}")?;
        }
    }
    if !from.current.is_empty() {
        writeln!(
            out,
            "\nKept today. Keep it and its wording unless it is wrong:\n{}",
            from.current.to_yaml()
        )?;
    }
    if let Some(note) = from.note {
        writeln!(
            out,
            "\nA person says: \"{}\"\nAnswer with only what that changes: name in `tables` each \
             table whose own facts it changes, and write `about`, `schemas` or `terms` only where \
             it changes them. Ask nothing.",
            note.trim()
        )?;
    }
    Ok(())
}

/// What the model answered, without what `catalog` doesn't have: a
/// question about a table or column that isn't there, a schema nobody
/// has. Lines that are too long are cut.
///
/// # Errors
/// Where it isn't YAML at all.
pub fn read_whole(text: &str, catalog: &Catalog) -> Result<Whole, ReadError> {
    let mut whole = Whole::default();
    let table = |name: &Name| catalog.get(name);
    for (key, value) in top(text)? {
        let at = &*key;
        let value = &shortened(at, value);
        match at {
            "about" => {
                whole.about = lines(at, value, LINE_CHARS).unwrap_or_default();
                whole.about.truncate(ABOUT);
            }
            "schemas" => {
                whole.schemas = entries(at, value)
                    .unwrap_or_default()
                    .iter()
                    .filter(|(name, _)| catalog.tables().iter().any(|t| t.name.schema == *name))
                    .filter_map(|(name, holds)| {
                        Some((name.clone(), line(at, holds, LINE_CHARS).ok()?))
                    })
                    .collect();
            }
            "terms" => whole.terms = good_items(at, value, term),
            "questions" => {
                whole.asks = good_items(at, value, ask)
                    .into_iter()
                    .filter(|ask| {
                        table(&ask.table).is_some_and(|t| {
                            ask.column
                                .as_ref()
                                .is_none_or(|c| t.columns.iter().any(|has| has.name == *c))
                        })
                    })
                    .take(ASKS)
                    .collect();
            }
            "tables" => {
                let named = match value {
                    Node::List(items) => items.as_slice(),
                    Node::Scalar(_) => std::slice::from_ref(value),
                    Node::Map(_) => &[],
                };
                whole.tables = named
                    .iter()
                    .filter_map(|item| table_name(at, item).ok())
                    .filter(|name| table(name).is_some())
                    .collect();
            }
            _ => {}
        }
    }
    Ok(whole)
}

/// `schema.table`.
fn table_name(at: &str, node: &Node) -> Result<Name, ReadError> {
    let text = text_of(at, node)?;
    let (schema, table) = text.split_once('.').unwrap_or(("", text));
    Ok(Name::new(&ident(at, schema)?, &ident(at, table)?))
}

fn ask(at: &str, given: &[(Box<str>, Node)]) -> Result<Ask, ReadError> {
    let fields = Fields::new(at, given, &["table", "column", "ask", "why", "answers"])?;
    let (t, table) = fields.need("table")?;
    let (a, asked) = fields.need("ask")?;
    let (c, answers) = fields.need("answers")?;
    let column = match fields.get("column") {
        Some((c, column)) => Some(ident(&c, text_of(&c, column)?)?),
        None => None,
    };
    let why = fields
        .get("why")
        .and_then(|(w, why)| line(&w, why, LINE_CHARS).ok());
    let mut choices = good_items(&c, answers, choice);
    choices.truncate(CHOICES);
    if choices.is_empty() {
        return Err(ReadError {
            at: c.into(),
            problem: "offers no answer".into(),
        });
    }
    Ok(Ask {
        table: table_name(&t, table)?,
        column,
        ask: line(&a, asked, LINE_CHARS)?,
        why,
        choices,
    })
}

fn choice(at: &str, given: &[(Box<str>, Node)]) -> Result<Choice, ReadError> {
    let fields = Fields::new(at, given, &["say", "keep", "means"])?;
    let (s, say) = fields.need("say")?;
    Ok(Choice {
        say: line(&s, say, LINE_CHARS)?,
        // An answer that leaves rows out by SQL that can't be read would
        // say one thing and do another: refused whole.
        keep: match fields.get("keep") {
            Some((k, keep)) => Some(sql(&k, keep)?),
            None => None,
        },
        means: fields
            .get("means")
            .and_then(|(m, means)| line(&m, means, LINE_CHARS).ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Column;

    fn catalog() -> Catalog {
        Catalog::new(vec![Table::new(
            Name::new("sales", "refunds"),
            vec![Column::new("id", "bigint"), Column::new("status", "int")],
        )])
    }

    const ANSWER: &str = "about:\n  - \"A web shop.\"\n\
schemas:\n  sales: \"Orders and what was sent back\"\n  gone: \"Nobody has it\"\n\
terms:\n  - name: \"Refund rate\"\n    also: [\"returns\"]\n    means: \"Refunds over orders\"\n    sql: \"count(refunds.id)\"\n  - name: \"No SQL\"\n    means: \"left out\"\n\
questions:\n  - table: sales.refunds\n    column: status\n    ask: \"Are refunds with status 9 real?\"\n    why: \"4 rows, none paid\"\n    answers:\n      - say: \"Tests, leave them out\"\n        keep: \"status <> 9\"\n      - say: \"Real, count them\"\n  - table: sales.refunds\n    column: nope\n    ask: \"About a column that isn't there?\"\n    answers:\n      - say: \"yes\"\n\
tables: [sales.refunds, sales.gone]\n";

    #[test]
    fn what_the_database_has_not_got_is_left_out_of_the_answer() {
        let whole = read_whole(ANSWER, &catalog()).unwrap();
        assert_eq!(whole.about.len(), 1);
        assert_eq!(whole.schemas.len(), 1);
        assert_eq!(whole.terms.len(), 1, "a word with no SQL is no use");
        assert_eq!(whole.asks.len(), 1);
        assert_eq!(whole.tables, [Name::new("sales", "refunds")]);
        assert!(read_whole("just some words\nand more", &catalog()).is_err());
    }

    #[test]
    fn an_answer_leaves_rows_out_says_a_meaning_or_is_kept_as_said() {
        let whole = read_whole(ANSWER, &catalog()).unwrap();
        let ask = whole.asks.first().unwrap();
        let tests = ask.choices.first().unwrap();
        let out = ask.answered(&Facts::default(), Reply::Chose(tests));
        assert_eq!(&*out.leave_out.first().unwrap().keep, "status <> 9");

        let real = ask.answered(&out, Reply::Chose(ask.choices.get(1).unwrap()));
        assert_eq!(real.leave_out.len(), 1, "what was there stays");
        let watch = real.watch.first().unwrap();
        assert_eq!(
            watch.line.as_str(),
            "Are refunds with status 9 real? Real, count them"
        );
        assert_eq!(watch.columns, [Box::from("status")]);

        let before = Facts {
            columns: vec![ColumnFacts {
                means: Line::cut("a guess"),
                ..ColumnFacts::named("status")
            }],
            ..Facts::default()
        };
        let means = Choice {
            say: Line::new("Where it is").unwrap(),
            keep: None,
            means: Line::cut("How far the refund is"),
        };
        let said = ask.answered(&before, Reply::Chose(&means));
        assert_eq!(
            said.column("status")
                .unwrap()
                .means
                .as_ref()
                .unwrap()
                .as_str(),
            "How far the refund is",
            "in place of the guess"
        );
        assert_eq!(
            ask.answered(&before, Reply::Said("ask Finance"))
                .watch
                .len(),
            1
        );
    }

    #[test]
    fn the_model_is_told_the_tables_what_puzzles_and_what_was_answered() {
        let catalog = catalog();
        let table = catalog.tables().first().unwrap();
        let facts = Facts {
            row: Line::cut("One refund"),
            ..Facts::default()
        };
        let from = WholeFrom {
            database: "orders",
            tables: &[(table, &facts)],
            current: &DatabaseFacts::default(),
            unexplained: &["sales.refunds.status holds 9".to_owned()],
            answered: &["Is revenue counted with tax?"],
            note: None,
        };
        let asked = whole_preamble(&from);
        for said in [
            "- sales.refunds: One refund",
            "- sales.refunds.status holds 9",
            "never ask again:\n- Is revenue counted with tax?",
        ] {
            assert!(asked.contains(said), "{said}");
        }
        assert!(!asked.contains("A person says") && !asked.contains("tables: ["));
        let told = whole_preamble(&WholeFrom {
            note: Some("status 9 is a test"),
            ..from
        });
        assert!(
            told.contains("A person says: \"status 9 is a test\"") && told.contains("tables: [")
        );
    }
}
