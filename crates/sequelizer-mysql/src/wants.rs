//! What a statement looks for in each table it reads: its conditions
//! taken apart into a column and what it is held against. Read from the
//! statement's own words, as neither server says it in its plan with the
//! constants left out. What isn't in a form known here is left out: a
//! condition not understood is never guessed at.

use std::ops::Range;

use sequelizer_engine::optimise::{Bound, Hidden, Side, Sorted};
use sequelizer_sql::TokenKind;

use crate::tidy::{parameter, pieces};

/// A table's columns: each its name, and whether an index can be made on
/// it as it is.
pub struct Known {
    pub name: Box<str>,
    pub columns: Vec<(Box<str>, bool)>,
}

impl Known {
    fn column(&self, called: &str) -> Option<&(Box<str>, bool)> {
        let same = |(name, _): &&(Box<str>, bool)| name.eq_ignore_ascii_case(called);
        self.columns.iter().find(same)
    }
}

/// What is asked of one table where it is named.
#[derive(Debug, Default)]
pub struct Want {
    pub alias: String,
    pub table: Box<str>,
    pub equals: Vec<Bound>,
    pub ranges: Vec<Bound>,
    pub hidden: Vec<Hidden>,
    pub order: Vec<Sorted>,
}

#[derive(Debug, Clone)]
struct Word<'s> {
    kind: TokenKind,
    text: &'s str,
    at: Range<usize>,
}

impl Word<'_> {
    fn is(&self, word: &str) -> bool {
        self.text.eq_ignore_ascii_case(word)
    }

    fn is_any(&self, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(word))
    }

    fn name(&self) -> Option<String> {
        match self.kind {
            TokenKind::QuotedIdentifier => {
                let inside = self.text.trim_start_matches('`').trim_end_matches('`');
                Some(inside.replace("``", "`"))
            }
            TokenKind::Identifier | TokenKind::Keyword if parameter(self.text).is_none() => {
                Some(self.text.to_owned())
            }
            _ => None,
        }
    }
}

/// Where a condition ends.
const ENDS: [&str; 18] = [
    "group",
    "having",
    "order",
    "limit",
    "window",
    "for",
    "where",
    "join",
    "inner",
    "left",
    "right",
    "cross",
    "natural",
    "straight_join",
    "on",
    "set",
    "procedure",
    "lock",
];

/// What each table named in `sql` is asked for.
pub fn wants(sql: &str, known: &[Known]) -> Vec<Want> {
    let words: Vec<Word<'_>> = pieces(sql)
        .into_iter()
        .filter(|(kind, _)| !matches!(kind, TokenKind::Whitespace | TokenKind::Comment))
        .filter_map(|(kind, at)| {
            Some(Word {
                kind,
                text: sql.get(at.start..at.end)?,
                at,
            })
        })
        .collect();
    let mut wants = Vec::new();
    for block in blocks(&words) {
        read(sql, &block, known, &mut wants);
    }
    wants
}

/// The words of each query in a statement, those of one inside another
/// left out of it.
fn blocks<'s>(words: &[Word<'s>]) -> Vec<Vec<Word<'s>>> {
    let mut done = Vec::new();
    // Each open query, and how many of its own brackets are.
    let mut open: Vec<(Vec<Word<'s>>, usize)> = vec![(Vec::new(), 0)];
    for (at, word) in words.iter().enumerate() {
        let next = words.get(at + 1);
        let begins = word.text == "(" && next.is_some_and(|w| w.is_any(&["select", "with"]));
        if begins {
            open.push((Vec::new(), 0));
            continue;
        }
        let Some((block, depth)) = open.last_mut() else {
            break;
        };
        match word.text {
            "(" => *depth += 1,
            ")" if *depth == 0 => {
                done.extend(open.pop().map(|(block, _)| block));
                if let Some((block, _)) = open.last_mut() {
                    // Something stood here that isn't a value or a column.
                    block.push(Word {
                        kind: TokenKind::Unknown,
                        text: "(…)",
                        at: word.at.clone(),
                    });
                }
                continue;
            }
            ")" => *depth -= 1,
            _ if *depth == 0 && word.is_any(&["union", "except", "intersect"]) => {
                done.push(std::mem::take(block));
                continue;
            }
            _ => {}
        }
        block.push(word.clone()); // a query keeps its own words
    }
    done.extend(open.into_iter().map(|(block, _)| block));
    done
}

/// The tables a query names: what each goes by, and which it is.
struct Named<'k>(Vec<(String, &'k Known)>);

/// What a side of a comparison is.
enum Is {
    /// A column of the query's own table, by its place among them.
    Column(usize, Box<str>),
    /// Something that is the same for every row of the query's tables.
    Value(Option<u32>),
    /// Worked out from one column.
    Inside(usize, Box<str>),
    Other,
}

impl Named<'_> {
    fn of<'k>(block: &[Word<'_>], known: &'k [Known]) -> Named<'k> {
        let mut named = Vec::new();
        let mut in_from = false;
        let mut depth = 0_usize;
        for (at, word) in block.iter().enumerate() {
            match word.text {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            let starts = word.is_any(&["from", "join", "straight_join", "update"]);
            if starts {
                in_from = true;
            } else if depth == 0 && word.is_any(&["where", "set", "group", "order", "on"]) {
                in_from = false;
            }
            if !(starts || (in_from && depth == 0 && word.text == ",")) {
                continue;
            }
            let mut at = at + 1;
            if block.get(at + 1).is_some_and(|dot| dot.text == ".") {
                at += 2;
            }
            let Some(name) = block.get(at).and_then(Word::name) else {
                continue;
            };
            let Some(table) = known.iter().find(|t| t.name.eq_ignore_ascii_case(&name)) else {
                continue;
            };
            let after = if block.get(at + 1).is_some_and(|w| w.is("as")) {
                at + 2
            } else {
                at + 1
            };
            let alias = block
                .get(after)
                .filter(|word| word.kind != TokenKind::Keyword && !word.is_any(&ENDS))
                .and_then(Word::name);
            named.push((alias.unwrap_or(name), table));
        }
        Named(named)
    }

    /// The column a path is of, and whether of one of these tables;
    /// `None` for something that isn't a column here.
    fn column(&self, path: &[String]) -> Option<(usize, Box<str>)> {
        let (column, before) = path.split_last()?;
        let mut tables = self.0.iter().enumerate().filter(|(_, (alias, _))| {
            before
                .last()
                .is_none_or(|table| table.eq_ignore_ascii_case(alias))
        });
        tables.find_map(|(at, (_, table))| {
            let (name, _) = table.column(column)?;
            Some((at, name.clone())) // what is found outlives the lists
        })
    }

    fn side(&self, sql: &str, words: &[Word<'_>]) -> Is {
        let words = bare(words);
        if let [one] = words
            && let Some(number) = parameter(one.text)
        {
            return Is::Value(Some(number));
        }
        // A query of its own there: nobody knows what comes of it.
        if words.is_empty() || words.iter().any(|word| word.kind == TokenKind::Unknown) {
            return Is::Other;
        }
        let paths = paths(words);
        let found: Vec<(usize, Box<str>)> = paths
            .iter()
            .filter_map(|(path, _)| self.column(path))
            .collect();
        match found.as_slice() {
            [] => Is::Value(None),
            [(at, column)] => {
                let is_all = paths
                    .first()
                    .is_some_and(|(_, range)| words.len() == range.len() && paths.len() == 1);
                if is_all {
                    Is::Column(*at, column.clone()) // what is found outlives the lists
                } else {
                    Is::Inside(*at, expression(sql, words, &paths))
                }
            }
            _ => Is::Other,
        }
    }
}

/// Each name in `words` with what it is of, and its place; a function's
/// isn't one.
fn paths(words: &[Word<'_>]) -> Vec<(Vec<String>, Range<usize>)> {
    let mut paths = Vec::new();
    let mut at = 0;
    while at < words.len() {
        let start = at;
        let mut path = Vec::new();
        while let Some(name) = words.get(at).and_then(Word::name) {
            path.push(name);
            at += 1;
            if words.get(at).is_none_or(|word| word.text != ".") {
                break;
            }
            at += 1;
        }
        let is_call = words.get(at).is_some_and(|word| word.text == "(");
        if !path.is_empty() && !is_call {
            paths.push((path, start..at));
        }
        at = at.max(start + 1);
    }
    paths
}

/// An expression as it is written, its columns without what they are of.
fn expression(sql: &str, words: &[Word<'_>], paths: &[(Vec<String>, Range<usize>)]) -> Box<str> {
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return Box::default();
    };
    let mut text = String::new();
    let mut from = first.at.start;
    for (path, places) in paths {
        if path.len() < 2 {
            continue;
        }
        let ends = [places.start, places.end - 1].map(|at| words.get(at));
        if let [Some(start), Some(name)] = ends {
            text.push_str(sql.get(from..start.at.start).unwrap_or_default());
            from = name.at.start;
        }
    }
    text.push_str(sql.get(from..last.at.end).unwrap_or_default());
    text.into()
}

/// Without the brackets around all of it.
fn bare<'w, 's>(mut words: &'w [Word<'s>]) -> &'w [Word<'s>] {
    while let [first, inside @ .., last] = words {
        let mut depth = 0_i32;
        let is_whole = inside.iter().all(|word| {
            match word.text {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
            depth >= 0
        });
        if first.text != "(" || last.text != ")" || !is_whole {
            break;
        }
        words = inside;
    }
    words
}

/// `words` split at each that `is` one, outside brackets.
fn split<'w, 's>(
    words: &'w [Word<'s>],
    mut is: impl FnMut(&Word<'s>) -> bool,
) -> Vec<&'w [Word<'s>]> {
    let mut depth = 0_usize;
    words
        .split(|word| {
            match word.text {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && is(word)
        })
        .collect()
}

/// Every condition that must hold of a query's rows.
fn conditions<'w, 's>(block: &'w [Word<'s>]) -> Vec<&'w [Word<'s>]> {
    let mut found = Vec::new();
    let mut depth = 0_usize;
    let mut started = None;
    for (at, word) in block.iter().enumerate() {
        match word.text {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > 0 {
            continue;
        }
        // `left(…)` is a function.
        let is_call = block.get(at + 1).is_some_and(|next| next.text == "(");
        if word.is_any(&ENDS) && !(is_call && word.is_any(&["left", "right"])) {
            if let Some(start) = started.take() {
                found.extend(block.get(start..at));
            }
            if word.is_any(&["where", "on"]) {
                started = Some(at + 1);
            }
        }
    }
    if let Some(start) = started {
        found.extend(block.get(start..));
    }
    let mut each = Vec::new();
    let mut left = found;
    while let Some(words) = left.pop() {
        let words = bare(words);
        let mut between = false;
        let parts = split(words, |word| {
            // The `and` of a `between` is its own.
            if word.is("between") {
                between = true;
            }
            let is_end = word.is_any(&["and", "&&"]);
            is_end && !std::mem::take(&mut between)
        });
        if parts.len() > 1 {
            left.extend(parts);
        } else if split(words, |word| word.is_any(&["or", "||", "xor"])).len() == 1 {
            each.push(words);
        }
    }
    each.reverse();
    each
}

/// A comparison's two sides, and which of them the first is held to.
type Compared<'w, 's> = (&'w [Word<'s>], Side, &'w [Word<'s>]);

fn compared<'w, 's>(words: &'w [Word<'s>]) -> Vec<Compared<'w, 's>> {
    let is = |word: &Word<'_>| word.is_any(&["not", "is", "like", "regexp", "rlike"]);
    if words.iter().any(is) {
        return Vec::new();
    }
    if let [column, range] = split(words, |word| word.is("between"))[..]
        && let [from, to] = split(range, |word| word.is("and"))[..]
    {
        return vec![(column, Side::From, from), (column, Side::To, to)];
    }
    if let [column, list] = split(words, |word| word.is("in"))[..] {
        // One value, as the statistics write any number of them.
        return vec![(column, Side::Equal, list)];
    }
    [
        ("=", Side::Equal),
        (">=", Side::From),
        ("<=", Side::To),
        (">", Side::From),
        ("<", Side::To),
    ]
    .into_iter()
    .find_map(
        |(operator, side)| match split(words, |w| w.text == operator)[..] {
            [left, right] => Some(vec![(left, side, right)]),
            _ => None,
        },
    )
    .unwrap_or_default()
}

const fn turned(side: Side) -> Side {
    match side {
        Side::Equal => Side::Equal,
        Side::From => Side::To,
        Side::To => Side::From,
    }
}

fn read(sql: &str, block: &[Word<'_>], known: &[Known], wants: &mut Vec<Want>) {
    let named = Named::of(block, known);
    let first = wants.len();
    wants.extend(named.0.iter().map(|(alias, table)| Want {
        alias: alias.clone(), // what is wanted outlives the words
        table: table.name.clone(),
        ..Want::default()
    }));
    let Some(own) = wants.get_mut(first..) else {
        return;
    };
    let compared = conditions(block).into_iter().flat_map(compared);
    for (left, side, right) in compared {
        let (ours, value, side) = match (named.side(sql, left), named.side(sql, right)) {
            (ours @ (Is::Column(..) | Is::Inside(..)), Is::Value(value)) => (ours, value, side),
            (Is::Value(value), ours @ (Is::Column(..) | Is::Inside(..))) => {
                (ours, value, turned(side))
            }
            _ => continue,
        };
        match ours {
            Is::Column(at, column) => {
                let can = named.0.get(at).and_then(|(_, table)| table.column(&column));
                // Text of any length has no index without a length.
                if !can.is_some_and(|(_, can)| *can) {
                    continue;
                }
                let Some(want) = own.get_mut(at) else {
                    continue;
                };
                let bounds = if side == Side::Equal {
                    &mut want.equals
                } else {
                    &mut want.ranges
                };
                bounds.push(Bound {
                    column,
                    parameter: value,
                    side,
                });
            }
            Is::Inside(at, expression) => {
                let Some(want) = own.get_mut(at) else {
                    continue;
                };
                let words = if matches!(named.side(sql, left), Is::Inside(..)) {
                    left
                } else {
                    right
                };
                let column = paths(words).iter().find_map(|(path, _)| named.column(path));
                if let Some((_, column)) = column {
                    want.hidden.push(Hidden {
                        column,
                        expression,
                        parameter: value.filter(|_| side == Side::Equal),
                    });
                }
            }
            Is::Value(_) | Is::Other => {}
        }
    }
    order(block, &named, own);
}

/// How the query wants its rows sorted, up to the first key an index
/// couldn't give.
fn order(block: &[Word<'_>], named: &Named<'_>, own: &mut [Want]) {
    let mut depth = 0_usize;
    let mut starts = None;
    for (at, word) in block.iter().enumerate() {
        match word.text {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > 0 {
            continue;
        }
        if word.is_any(&["group", "distinct"]) {
            return;
        }
        if word.is("order") {
            starts = Some(at + 2);
        }
    }
    let Some(keys) = starts.and_then(|at| block.get(at..)) else {
        return;
    };
    let keys = split(keys, |word| word.is("limit"));
    let keys = split(keys.first().copied().unwrap_or_default(), |word| {
        word.text == ","
    });
    let mut table = None;
    for key in keys {
        let descending = key.last().is_some_and(|word| word.is("desc"));
        let key = match key.split_last() {
            Some((last, before)) if last.is_any(&["asc", "desc"]) => before,
            _ => key,
        };
        let paths = paths(key);
        let [(path, places)] = &paths[..] else {
            return;
        };
        let Some((at, column)) = named.column(path).filter(|_| places.len() == key.len()) else {
            return;
        };
        if *table.get_or_insert(at) != at {
            return;
        }
        if let Some(want) = own.get_mut(at) {
            want.order.push(Sorted { column, descending });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(sql: &str) -> Vec<String> {
        let table = |name: &str, columns: &[&str]| Known {
            name: name.into(),
            columns: columns
                .iter()
                .map(|c| ((*c).into(), *c != "note"))
                .collect(),
        };
        let known = [
            table(
                "orders",
                &["id", "customer_id", "status", "total", "placed", "note"],
            ),
            table("customers", &["id", "email", "city"]),
        ];
        wants(sql, &known)
            .iter()
            .map(|want| {
                let bound = |b: &Bound| format!("{} {:?} {:?}", b.column, b.side, b.parameter);
                let mut all: Vec<String> = want.equals.iter().map(bound).collect();
                all.extend(want.ranges.iter().map(bound));
                all.extend(
                    want.hidden
                        .iter()
                        .map(|h| format!("{} in {} {:?}", h.column, h.expression, h.parameter)),
                );
                all.extend(
                    want.order
                        .iter()
                        .map(|o| format!("by {} {}", o.column, o.descending)),
                );
                format!("{}={}: {}", want.alias, want.table, all.join("; "))
            })
            .collect()
    }

    #[test]
    fn conditions_are_taken_apart() {
        assert_eq!(
            said(
                "SELECT * FROM orders WHERE status = $1 AND placed >= $2 AND placed < $3 \
                  ORDER BY placed DESC, id LIMIT $4"
            ),
            [
                "orders=orders: status Equal Some(1); placed From Some(2); placed To Some(3); \
              by placed true; by id false"
            ]
        );
        assert_eq!(
            said(
                "SELECT c.city FROM shop.orders AS o JOIN customers c ON c.id = o.customer_id \
                  WHERE (o.total BETWEEN $1 AND $2 AND o.id IN ($3)) AND $4 < c.city GROUP BY 1"
            ),
            [
                "o=orders: id Equal Some(3); total From Some(1); total To Some(2)",
                "c=customers: city From Some(4)"
            ]
        );
        assert_eq!(
            said(
                "SELECT 1 FROM orders o WHERE DATE(o.placed) = $1 AND lower(o.status) > $2 \
                  AND placed > NOW() - INTERVAL $3 DAY"
            ),
            [
                "o=orders: placed From None; placed in DATE(placed) Some(1); \
              status in lower(status) None"
            ]
        );
    }

    #[test]
    fn a_query_inside_another_is_asked_for_each_of_its_rows() {
        assert_eq!(
            said(
                "SELECT * FROM customers c WHERE city = $1 AND EXISTS (SELECT 1 FROM orders o \
                  WHERE o.customer_id = c.id AND o.status = $2)"
            ),
            [
                "o=orders: customer_id Equal None; status Equal Some(2)",
                "c=customers: city Equal Some(1)"
            ]
        );
        assert_eq!(
            said("UPDATE orders SET total = $1 WHERE customer_id = $2").len(),
            1
        );
    }

    #[test]
    fn what_is_not_understood_is_left_out() {
        for sql in [
            "SELECT * FROM orders WHERE status = $1 OR total = $2",
            "SELECT * FROM orders WHERE status <> $1",
            "SELECT * FROM orders WHERE note = $1",
            "SELECT * FROM orders WHERE status LIKE $1 AND total IS NULL",
            "SELECT * FROM orders WHERE total = (SELECT MAX(x) FROM y)",
            "SELECT * FROM orders WHERE total + id = $1",
            "SELECT * FROM orders WHERE NOT status = $1",
            "SELECT * FROM orders GROUP BY id ORDER BY total",
        ] {
            assert_eq!(said(sql), ["orders=orders: "], "{sql}");
        }
    }
}
