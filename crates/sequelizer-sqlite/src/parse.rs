//! What only the text of a `CREATE TABLE` says: `SQLite` keeps it as it
//! was typed, and lists neither a table's checks, nor what a generated
//! column is worked out from, nor what a constraint is called.

use sequelizer_engine::{ConstraintKind, Dialect};
use sequelizer_sql::TokenKind;

/// One word, name or sign of a statement, and where it is.
#[derive(Debug, Clone, Copy)]
struct Bit<'a> {
    text: &'a str,
    start: usize,
    end: usize,
    /// It may be a keyword: never something quoted.
    bare: bool,
}

impl Bit<'_> {
    fn is(&self, word: &str) -> bool {
        self.bare && self.text.eq_ignore_ascii_case(word)
    }
}

fn bits(sql: &str) -> Vec<Bit<'_>> {
    sequelizer_sql::tokens(Dialect::Sqlite, sql)
        .filter(|token| !matches!(token.kind, TokenKind::Whitespace | TokenKind::Comment))
        .filter_map(|token| {
            Some(Bit {
                text: sql.get(token.range.clone())?,
                start: token.range.start,
                end: token.range.end,
                bare: !matches!(token.kind, TokenKind::QuotedIdentifier | TokenKind::String),
            })
        })
        .collect()
}

/// A name without its quotes, whichever kind they are.
fn unquoted(text: &str) -> String {
    let inner = |quote: char| {
        text.strip_prefix(quote)?
            .strip_suffix(quote)
            .map(|name| name.replace(&format!("{quote}{quote}"), &quote.to_string()))
    };
    ['"', '`', '\'']
        .into_iter()
        .find_map(inner)
        .or_else(|| Some(text.strip_prefix('[')?.strip_suffix(']')?.to_owned()))
        .unwrap_or_else(|| text.to_owned())
}

/// The bits inside the bracket that opens at `at`, and where the one that
/// closes it is.
fn inside<'b, 'a>(bits: &'b [Bit<'a>], at: usize) -> Option<(&'b [Bit<'a>], usize)> {
    if !bits.get(at)?.is("(") {
        return None;
    }
    let mut depth = 0_usize;
    let close = bits.iter().enumerate().skip(at).find_map(|(i, bit)| {
        if bit.is("(") {
            depth += 1;
        } else if bit.is(")") {
            depth -= 1;
        }
        (depth == 0).then_some(i)
    })?;
    Some((bits.get(at + 1..close)?, close))
}

/// The text the bits stand for, as it was typed.
fn typed<'a>(sql: &'a str, bits: &[Bit<'_>]) -> &'a str {
    match (bits.first(), bits.last()) {
        (Some(first), Some(last)) => sql.get(first.start..last.end).unwrap_or_default(),
        _ => "",
    }
}

/// `bits` cut at its commas, brackets left whole.
fn items<'b, 'a>(bits: &'b [Bit<'a>]) -> impl Iterator<Item = &'b [Bit<'a>]> {
    let mut depth = 0_i32;
    bits.split(move |bit| {
        if bit.is("(") {
            depth += 1;
        } else if bit.is(")") {
            depth -= 1;
        }
        depth == 0 && bit.is(",")
    })
}

/// A constraint as it was written.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Said {
    /// What it was called, where it was.
    pub name: Option<Box<str>>,
    pub kind: ConstraintKind,
    /// The columns it is on.
    pub columns: Vec<Box<str>>,
    pub text: Box<str>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Written {
    pub constraints: Vec<Said>,
    /// Each generated column and what it is worked out from.
    pub generated: Vec<(Box<str>, Box<str>)>,
}

fn kind_of(bit: &Bit<'_>) -> Option<ConstraintKind> {
    [
        ("primary", ConstraintKind::PrimaryKey),
        ("unique", ConstraintKind::Unique),
        ("check", ConstraintKind::Check),
        ("foreign", ConstraintKind::ForeignKey),
        ("references", ConstraintKind::ForeignKey),
    ]
    .into_iter()
    .find_map(|(word, kind)| bit.is(word).then_some(kind))
}

/// What the statement `sql` says of its table.
pub(crate) fn table(sql: &str) -> Written {
    let all = bits(sql);
    let opens = all.iter().position(|bit| bit.is("("));
    let Some((body, _)) = opens.and_then(|at| inside(&all, at)) else {
        return Written::default();
    };
    let mut written = Written::default();
    for item in items(body) {
        let Some(first) = item.first() else { continue };
        let is_own = first.is("constraint") || kind_of(first).is_some();
        let column = (!is_own).then(|| Box::<str>::from(unquoted(first.text)));
        read_item(sql, item, column.as_deref(), &mut written);
    }
    written
}

/// One of the table's columns, or a constraint of its own.
fn read_item(sql: &str, item: &[Bit<'_>], column: Option<&str>, written: &mut Written) {
    // A column's own name may be a word that means something.
    let mut at = usize::from(column.is_some());
    let mut name = None;
    while let Some(bit) = item.get(at) {
        if bit.is("(") {
            at = inside(item, at).map_or(item.len(), |(_, close)| close + 1);
            continue;
        }
        if bit.is("constraint") {
            name = item.get(at + 1).map(|bit| unquoted(bit.text).into());
            at += 2;
            continue;
        }
        if bit.is("as")
            && let (Some(column), Some((inner, close))) = (column, inside(item, at + 1))
        {
            written
                .generated
                .push((column.into(), typed(sql, inner).into()));
            at = close + 1;
            continue;
        }
        let Some(kind) = kind_of(bit) else {
            at += 1;
            continue;
        };
        let list = item
            .iter()
            .skip(at)
            .position(|bit| bit.is("("))
            .and_then(|skip| inside(item, at + skip));
        let columns = match (column, &list) {
            (Some(column), _) => vec![column.into()],
            (None, Some((inner, _))) if kind != ConstraintKind::Check => items(inner)
                .filter_map(|part| part.first())
                .map(|part| unquoted(part.text).into())
                .collect(),
            _ => Vec::new(),
        };
        let text = match (kind, &list) {
            (ConstraintKind::Check, Some((inner, _))) => format!("CHECK ({})", typed(sql, inner)),
            _ => String::new(),
        };
        // `UNIQUE` of a column has no list: what follows is read on its own.
        let has_list = column.is_none() || kind == ConstraintKind::Check;
        at = match (&list, has_list) {
            (Some((_, close)), true) => close + 1,
            _ => at + 1,
        };
        if column.is_none() && kind == ConstraintKind::ForeignKey {
            // `REFERENCES …` after it says the other end of the same key.
            at = item.len();
        }
        written.constraints.push(Said {
            name: name.take(),
            kind,
            columns,
            text: text.into(),
        });
    }
}

/// A view's query, from the statement that made it.
pub(crate) fn view(sql: &str) -> &str {
    let mut depth = 0_i32;
    let after = bits(sql).into_iter().find_map(|bit| {
        if bit.is("(") {
            depth += 1;
        } else if bit.is(")") {
            depth -= 1;
        }
        (depth == 0 && bit.is("as")).then_some(bit.end)
    });
    crate::sql::body(after.and_then(|at| sql.get(at..)).unwrap_or(sql)).trim_start()
}

/// When a trigger runs, from its statement: `AFTER`, `BEFORE` or
/// `INSTEAD OF`, and on what.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Fired {
    pub when: &'static str,
    pub event: &'static str,
    /// An update of these columns alone; of any when empty.
    pub of: Vec<Box<str>>,
}

pub(crate) fn trigger(sql: &str) -> Fired {
    let all = bits(sql);
    let on = all.iter().position(|bit| bit.is("on")).unwrap_or(all.len());
    let head = all.get(..on).unwrap_or_default();
    // From the end: the trigger's own name may be any of these words.
    let find = |words: [&'static str; 3]| {
        let at = |word: &str| head.iter().rposition(|bit| bit.is(word));
        words
            .into_iter()
            .filter_map(|word| Some((at(word)?, word)))
            .max()
    };
    let event = find(["INSERT", "UPDATE", "DELETE"]);
    let of = event.map_or(&[][..], |(at, _)| head.get(at + 2..).unwrap_or_default());
    Fired {
        when: match find(["BEFORE", "AFTER", "INSTEAD"]) {
            Some((_, "INSTEAD")) => "INSTEAD OF",
            Some((_, "AFTER")) => "AFTER",
            // What it is when nothing is said.
            _ => "BEFORE",
        },
        event: event.map_or("", |(_, word)| word),
        of: items(of)
            .filter_map(|part| part.first())
            .map(|bit| unquoted(bit.text).into())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tables_statement_says_its_checks_names_and_formulas() {
        let written = table(
            "CREATE TABLE \"a (b\" ( -- hi, (\n id INTEGER PRIMARY KEY AUTOINCREMENT, \
             \"check\" DECIMAL(10,2) NOT NULL CHECK (\"check\" >= 0 AND 'a,b' <> ')'), \
             b INT AS (id * 2) STORED, [c d] TEXT CONSTRAINT one UNIQUE REFERENCES o(id), \
             CONSTRAINT both UNIQUE (b, `c d`), CONSTRAINT p FOREIGN KEY (b) REFERENCES o (id), \
             CONSTRAINT small CHECK (b < 10)) STRICT",
        );
        let checks: Vec<_> = written
            .constraints
            .iter()
            .filter(|said| said.kind == ConstraintKind::Check)
            .map(|said| (said.name.as_deref(), &*said.text))
            .collect();
        assert_eq!(
            checks,
            [
                (None, "CHECK (\"check\" >= 0 AND 'a,b' <> ')')"),
                (Some("small"), "CHECK (b < 10)")
            ]
        );
        let named: Vec<_> = written
            .constraints
            .iter()
            .filter_map(|said| Some((said.name.as_deref()?, said.columns.join(","))))
            .collect();
        assert_eq!(
            named,
            [
                ("one", "c d".to_owned()),
                ("both", "b,c d".to_owned()),
                ("p", "b".to_owned()),
                ("small", String::new())
            ]
        );
        assert_eq!(written.generated, [("b".into(), "id * 2".into())]);
        assert_eq!(table("CREATE TABLE t AS SELECT 1"), Written::default());
        assert_eq!(table("CREATE TABLE t (a"), Written::default());
    }

    #[test]
    fn a_view_is_shown_as_its_query() {
        let sql = "CREATE VIEW \"as\" (a, b) AS\nSELECT 1 AS a, 2;";
        assert_eq!(view(sql), "SELECT 1 AS a, 2");
    }

    #[test]
    fn a_trigger_says_when_it_runs() {
        let fired = trigger(
            "CREATE TRIGGER \"update\" AFTER UPDATE OF a, \"b c\" ON t BEGIN DELETE FROM u; END",
        );
        assert_eq!((fired.when, fired.event), ("AFTER", "UPDATE"));
        assert_eq!(fired.of, ["a".into(), "b c".into()]);
        let fired = trigger("CREATE TRIGGER touch INSERT ON t BEGIN SELECT 1; END");
        assert_eq!((fired.when, fired.event), ("BEFORE", "INSERT"));
        assert_eq!(fired.of.len(), 0);
    }
}
