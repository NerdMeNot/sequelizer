//! SQL a person typed where a question could stand: whether it is SQL at
//! all, the query with its values left out, and what one added line keeps.

use sequelizer_context::Catalog;

use crate::Dialect;
use crate::blanks::{reads, with_blanks};
use crate::dialect::rules;
use crate::lex::TokenKind;
use crate::scope::Sig;

/// Whether `sig` is one of `words`, a keyword in any case.
fn one_of(sig: &Sig<'_>, words: &[&str]) -> bool {
    words.iter().any(|word| sig.is_kw(word))
}

/// Whether `text` is SQL and not a question that starts like it: "select
/// the best customers" reads no table the database has.
#[must_use]
pub fn is_sql(dialect: Dialect, text: &str, catalog: &Catalog, search_path: &[&str]) -> bool {
    let sigs = with_blanks(dialect, text);
    let kw = |index: usize, word: &str| sigs.get(index).is_some_and(|sig| sig.is_kw(word));
    let mark = |index: usize, mark: &str| sigs.get(index).is_some_and(|sig| sig.is(mark));
    let has = |word: &str| sigs.iter().any(|sig| sig.is_kw(word));
    let marked = |mark: &str| sigs.iter().any(|sig| sig.is(mark));
    if kw(0, "with") {
        return has("as") && has("select") && marked("(");
    }
    if kw(0, "select") {
        let Some(from) = sigs.iter().position(|sig| sig.is_kw("from")) else {
            // Without a table it is a sum or a call: `select 1 + 1`,
            // `select now()`.
            let first = sigs.get(1).map(|sig| sig.kind);
            return marked("(") || matches!(first, Some(TokenKind::Number | TokenKind::String));
        };
        // `generate_series(…)`: a call, its bracket against its name.
        let call = sigs.get(from + 1).zip(sigs.get(from + 2));
        let call =
            call.is_some_and(|(name, open)| open.is("(") && name.range.end == open.range.start);
        return mark(1, "*")
            || call
            || mark(from + 1, "(")
            || mark(from + 2, ".")
            || !reads(dialect, text, catalog, search_path).is_empty();
    }
    // `FROM orders`, where a statement may start so.
    if kw(0, "from") && rules(dialect).phrases.start.contains(&"from") {
        return mark(1, "(") || !reads(dialect, text, catalog, search_path).is_empty();
    }
    (kw(0, "insert") && kw(1, "into") && (has("values") || has("select")))
        || (kw(0, "delete") && kw(1, "from") && (sigs.len() == 3 || has("where") || marked(";")))
        || (kw(0, "update") && has("set") && marked("="))
        || (kw(0, "values") && mark(1, "("))
}

/// Whether `text` is plain words asking for something ("refunds per month
/// by reason"), and nothing a server could run or that was meant for one:
/// where in doubt it is SQL, which the server then speaks for.
#[must_use]
pub fn is_words(text: &str) -> bool {
    // What any engine here starts a statement with, but for `show`.
    const STARTS: [&str; 54] = [
        "abort",
        "alter",
        "analyze",
        "attach",
        "begin",
        "call",
        "checkpoint",
        "close",
        "cluster",
        "comment",
        "commit",
        "copy",
        "create",
        "deallocate",
        "declare",
        "delete",
        "describe",
        "detach",
        "discard",
        "do",
        "drop",
        "end",
        "execute",
        "explain",
        "export",
        "fetch",
        "from",
        "grant",
        "import",
        "insert",
        "install",
        "listen",
        "load",
        "lock",
        "merge",
        "move",
        "notify",
        "pivot",
        "pragma",
        "prepare",
        "reassign",
        "refresh",
        "reindex",
        "release",
        "reset",
        "revoke",
        "rollback",
        "savepoint",
        "select",
        "set",
        "summarize",
        "truncate",
        "update",
        "with",
    ];
    const ALSO: [&str; 7] = [
        "start", "table", "unlisten", "unpivot", "use", "vacuum", "values",
    ];
    // `SHOW transaction isolation level`, `SHOW tables from …`.
    const SHOWN: [&str; 8] = [
        "columns",
        "create",
        "databases",
        "schemas",
        "session",
        "tables",
        "time",
        "transaction",
    ];
    let plain =
        |c: char| c.is_alphanumeric() || c.is_whitespace() || ",.'’“”\"-–?!:%$£€&/<>_+".contains(c);
    if !text.chars().all(plain) || text.contains("::") || text.trim_start().starts_with("--") {
        return false;
    }
    let mut words = text.split_whitespace();
    let Some(first) = words.next().map(str::to_lowercase) else {
        return false;
    };
    let second = words.next().unwrap_or_default().to_lowercase();
    if words.next().is_none() {
        return false;
    }
    let starts = || STARTS.iter().chain(&ALSO);
    if first == "show" {
        return !SHOWN.contains(&&*second);
    }
    // `slect`, `updaet`: SQL with a slip in it.
    !starts().any(|word| *word == first || (word.len() > 4 && is_slip(&first, word)))
}

/// Whether `typed` is `word` with one letter more, less, or another, or
/// with its letters in another order.
fn is_slip(typed: &str, word: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (typed.chars().collect(), word.chars().collect());
    let same = |x: &mut dyn Iterator<Item = &char>, y: &mut dyn Iterator<Item = &char>| {
        x.zip(y).take_while(|(x, y)| x == y).count()
    };
    let start = same(&mut a.iter(), &mut b.iter());
    let end = same(&mut a.iter().rev(), &mut b.iter().rev());
    let longest = a.len().max(b.len());
    let one = a.len().abs_diff(b.len()) <= 1 && start + end + 1 >= longest;
    let sorted = |mut letters: Vec<char>| {
        letters.sort_unstable();
        letters
    };
    one || sorted(a) == sorted(b)
}

/// `sql` as it may be told to a model: each value written `:v1`, `:v2`…,
/// its comments left out. The numbers that say which column or how many
/// rows (`GROUP BY 1`, `LIMIT 10`) stay: they are the query's shape.
#[must_use]
pub fn without_values(dialect: Dialect, sql: &str) -> String {
    const SHAPE: [&str; 5] = ["group", "order", "limit", "offset", "fetch"];
    const CLAUSE: [&str; 9] = [
        "select", "from", "where", "having", "join", "on", "union", "when", "values",
    ];
    let mut told = String::with_capacity(sql.len());
    let mut shape = false;
    let mut values = 0_usize;
    let mut end = 0;
    for sig in with_blanks(dialect, sql) {
        // Between two tokens there is only room and comments.
        let between = sql.get(end..sig.range.start).unwrap_or_default();
        if between.trim().is_empty() {
            told.push_str(between);
        } else {
            told.push(if between.contains('\n') { '\n' } else { ' ' });
        }
        end = sig.range.end;
        if one_of(&sig, &SHAPE) {
            shape = true;
        } else if sig.is(")") || one_of(&sig, &CLAUSE) {
            shape = false;
        }
        let value = match sig.kind {
            TokenKind::String => true,
            TokenKind::Number => !shape,
            _ => false,
        };
        if value {
            values += 1;
            told.push_str(":v");
            told.push_str(&values.to_string());
        } else {
            told.push_str(sig.text);
        }
    }
    told
}

/// What one more condition does to a query's rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Narrowed {
    /// `AND reason = 'damaged'`: only the damaged ones.
    Only(Box<str>),
    /// `AND reason <> 'damaged'`: all but them.
    Without(Box<str>),
}

/// What `line`, added to a query, keeps: said only where it is one plain
/// comparison with a short word.
#[must_use]
pub fn narrowing(dialect: Dialect, line: &str) -> Option<Narrowed> {
    /// Longer than a word or two, a value says less than "a line".
    const SHORT: usize = 24;
    let sigs = with_blanks(dialect, line);
    let rest = match sigs.split_first() {
        Some((first, rest)) if one_of(first, &["and", "where"]) => rest,
        _ => return None,
    };
    let (value, rest) = rest.split_last()?;
    let (operator, column) = rest.split_last()?;
    let named = |sig: &Sig<'_>| {
        matches!(sig.kind, TokenKind::Identifier | TokenKind::Keyword) || sig.is(".")
    };
    if value.kind != TokenKind::String || column.is_empty() || !column.iter().all(named) {
        return None;
    }
    let word = value.text.strip_prefix('\'')?.strip_suffix('\'')?;
    let readable = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_');
    if word.trim().is_empty() || word.chars().count() > SHORT || !word.chars().all(readable) {
        return None;
    }
    if operator.is("=") {
        Some(Narrowed::Only(word.into()))
    } else if operator.is("<>") || operator.is("!=") {
        Some(Narrowed::Without(word.into()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sequelizer_context::{Name, Table};

    const PG: Dialect = Dialect::Postgres;

    fn shop() -> Catalog {
        Catalog::new(vec![Table::new(Name::new("sales", "refunds"), Vec::new())])
    }

    #[test]
    fn words_are_told_from_anything_meant_for_the_server() {
        for text in [
            "refunds per month by reason",
            "top 10 customers, last month's only",
            "show me the largest refunds",
            "how many orders are unpaid?",
            "List orders over £100",
            "customers who never came back\n",
        ] {
            assert!(is_words(text), "{text}");
        }
        for text in [
            "",
            "orders",
            "sales orders",
            "select the best customers",
            "slect id from orders",
            "SELCT id FROM orders",
            "selet id from orders",
            "vacuum full orders",
            "show transaction isolation level",
            "show time zone",
            "show tables from memory",
            "SHOW server_version",
            "refresh materialized view sales",
            "count(*) from orders",
            "a = b and c",
            "BEGIN; refunds per month",
            "-- refunds per month",
            "set search_path to sales",
            "reindex table orders",
        ] {
            assert!(!is_words(text), "{text}");
        }
    }

    #[test]
    fn a_question_that_starts_like_sql_is_still_a_question() {
        let sql = |text| is_sql(PG, text, &shop(), &["sales"]);
        for text in [
            "select count(*) from refunds",
            "SELECT * FROM sales.refunds LIMIT 5",
            "with r as (select * from sales.refunds) select count(*) from r",
            "select 1 + 1",
            "select now()",
            "select d, count(*) from generate_series(1, 9) as d group by 1",
            "update refunds set reason = 'x'",
            "delete from refunds",
        ] {
            assert!(sql(text), "{text}");
        }
        for text in [
            "",
            "select the best customers from Germany",
            "Select a few late orders",
            "select the best from us (and from abroad)",
            "with refunds as high as this, what changed?",
            "update me on refunds",
            "delete from my list the ones I sent",
            "why did refunds jump?",
            "values we hold dear",
        ] {
            assert!(!sql(text), "{text}");
        }
    }

    #[test]
    fn no_value_is_told_but_the_query_keeps_its_shape() {
        assert_eq!(
            without_values(
                PG,
                "SELECT date_trunc('week', r.at), count(*) -- for Ada\nFROM r\nWHERE r.reason = 'damaged' AND r.amount > 12.5\nGROUP BY 1 ORDER BY 1 LIMIT 10"
            ),
            "SELECT date_trunc(:v1, r.at), count(*)\nFROM r\nWHERE r.reason = :v2 AND r.amount > :v3\nGROUP BY 1 ORDER BY 1 LIMIT 10"
        );
        assert_eq!(
            without_values(PG, "SELECT (SELECT 1 LIMIT 2) + 7"),
            "SELECT (SELECT :v1 LIMIT 2) + :v2"
        );
        // A quote nobody closed is still a value.
        assert!(!without_values(PG, "SELECT 'secret").contains("secret"));
    }

    #[test]
    fn one_plain_condition_is_said_and_nothing_else() {
        let said = |line| narrowing(PG, line);
        assert_eq!(
            said("  AND r.reason = 'damaged'"),
            Some(Narrowed::Only("damaged".into()))
        );
        assert_eq!(
            said("WHERE country <> 'DE'"),
            Some(Narrowed::Without("DE".into()))
        );
        for line in [
            "",
            "AND",
            "ORDER BY 1",
            "AND amount > 10",
            "AND lower(reason) = 'damaged'",
            "AND reason = 'it''s broken'",
            "AND reason = ''",
            "AND reason = 'a value far too long to be said in a title'",
        ] {
            assert_eq!(said(line), None, "{line}");
        }
    }
}
