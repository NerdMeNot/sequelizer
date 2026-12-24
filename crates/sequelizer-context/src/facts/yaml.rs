//! The YAML facts are kept, exported and drafted in: a strict subset,
//! written here and read here, with no dependency. Maps nest by two
//! spaces; lists of maps start each item with `- `; short lists are
//! `[a, b]`; text is double-quoted with `\"` and `\\` escapes. On reading,
//! plain and single-quoted scalars are taken too, since a person or a
//! model may write them, and `#` starts a comment outside quotes.

use std::fmt::Write as _;

use super::{
    Code, ColumnFacts, DatabaseFacts, Facts, Filter, Join, MARK, SchemaFacts, Term, TestData, Time,
    Watch,
};

/// The most of a text that is read, in bytes: far more than any table's
/// facts need.
pub const MAX_BYTES: usize = 64 * 1024;

/// A value in the subset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Scalar(Box<str>),
    List(Vec<Node>),
    Map(Vec<(Box<str>, Node)>),
}

/// Why a text couldn't be read as YAML, with the line (from 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub line: usize,
    pub problem: &'static str,
}

/// `text` as a value.
///
/// # Errors
/// Where and why it isn't the subset.
pub fn parse(text: &str) -> Result<Node, SyntaxError> {
    if text.len() > MAX_BYTES {
        return Err(SyntaxError {
            line: 1,
            problem: "it is longer than 64 KiB",
        });
    }
    let lines: Vec<Src<'_>> = text
        .lines()
        .enumerate()
        .filter_map(|(at, raw)| {
            let content = uncommented(raw).trim_end();
            let body = content.trim_start();
            (!body.is_empty() && body != "---").then(|| Src {
                number: at + 1,
                indent: content.len() - body.len(),
                body,
            })
        })
        .collect();
    if let Some(tab) = text.lines().position(|l| l.starts_with('\t')) {
        return Err(SyntaxError {
            line: tab + 1,
            problem: "indent with spaces, not tabs",
        });
    }
    let Some(first) = lines.first() else {
        return Ok(Node::Map(Vec::new()));
    };
    let mut at = 0;
    let node = block(&lines, &mut at, first.indent, 0)?;
    match lines.get(at) {
        Some(extra) => Err(SyntaxError {
            line: extra.number,
            problem: "this line is indented differently from the ones before it",
        }),
        None => Ok(node),
    }
}

struct Src<'a> {
    number: usize,
    indent: usize,
    body: &'a str,
}

/// The line without a comment: `#` at its start or after a space,
/// outside quotes.
fn uncommented(line: &str) -> &str {
    let mut quote = None;
    let mut before = ' ';
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '#' && before.is_whitespace() => return line.get(..at).unwrap_or(line),
            _ => {}
        }
        before = c;
    }
    line
}

const MAX_DEPTH: usize = 8;

fn block(
    lines: &[Src<'_>],
    at: &mut usize,
    indent: usize,
    depth: usize,
) -> Result<Node, SyntaxError> {
    let Some(first) = lines.get(*at) else {
        return Ok(Node::Scalar("".into()));
    };
    if depth > MAX_DEPTH {
        return Err(SyntaxError {
            line: first.number,
            problem: "it nests too deeply",
        });
    }
    if is_item(first.body) {
        sequence(lines, at, indent, depth)
    } else {
        map(lines, at, indent, depth, None)
    }
}

fn is_item(body: &str) -> bool {
    body == "-" || body.starts_with("- ")
}

/// A map at `indent`. `first` is a first entry already cut from a list
/// item's line (`- key: value`).
fn map(
    lines: &[Src<'_>],
    at: &mut usize,
    indent: usize,
    depth: usize,
    first: Option<(usize, &str)>,
) -> Result<Node, SyntaxError> {
    let mut entries: Vec<(Box<str>, Node)> = Vec::new();
    let mut pending = first;
    loop {
        let (number, body) = match pending.take() {
            Some(entry) => entry,
            None => match lines.get(*at) {
                Some(line) if line.indent == indent && !is_item(line.body) => {
                    *at += 1;
                    (line.number, line.body)
                }
                _ => break,
            },
        };
        let (key, rest) = split_key(body).ok_or(SyntaxError {
            line: number,
            problem: "expected `name: value`",
        })?;
        let key = scalar(key, number)?;
        if entries.iter().any(|(k, _)| *k == key) {
            return Err(SyntaxError {
                line: number,
                problem: "this name is given twice",
            });
        }
        let value = if rest.is_empty() {
            match lines.get(*at) {
                Some(next) if next.indent > indent => block(lines, at, next.indent, depth + 1)?,
                // A list may sit at its key's own indent.
                Some(next) if next.indent == indent && is_item(next.body) => {
                    sequence(lines, at, indent, depth + 1)?
                }
                _ => Node::Scalar("".into()),
            }
        } else {
            inline(rest, number)?
        };
        entries.push((key, value));
    }
    Ok(Node::Map(entries))
}

fn sequence(
    lines: &[Src<'_>],
    at: &mut usize,
    indent: usize,
    depth: usize,
) -> Result<Node, SyntaxError> {
    let mut items = Vec::new();
    while let Some(line) = lines.get(*at) {
        if line.indent != indent || !is_item(line.body) {
            break;
        }
        *at += 1;
        let rest = line.body.get(1..).unwrap_or_default().trim_start();
        let item = if rest.is_empty() {
            match lines.get(*at) {
                Some(next) if next.indent > indent => block(lines, at, next.indent, depth + 1)?,
                _ => Node::Scalar("".into()),
            }
        } else if split_key(rest).is_some() && !rest.starts_with(['"', '\'', '[']) {
            // `- key: value`: a map whose entries sit where `key` does.
            let inner = indent + (line.body.len() - rest.len());
            map(lines, at, inner, depth + 1, Some((line.number, rest)))?
        } else {
            inline(rest, line.number)?
        };
        items.push(item);
    }
    Ok(Node::List(items))
}

/// `key: rest` or `key:`, outside quotes.
fn split_key(body: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    for (at, c) in body.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            None if (c == '"' || c == '\'') && at == 0 => quote = Some(c),
            None if c == ':' => {
                let rest = body.get(at + 1..)?;
                if rest.is_empty() || rest.starts_with(' ') {
                    return Some((body.get(..at)?.trim(), rest.trim()));
                }
            }
            _ => {}
        }
    }
    None
}

/// A value on the same line as its key: a flow list or a scalar.
fn inline(text: &str, line: usize) -> Result<Node, SyntaxError> {
    if let Some(inner) = text.strip_prefix('[') {
        let inner = inner.strip_suffix(']').ok_or(SyntaxError {
            line,
            problem: "a `[` list isn't closed on its line",
        })?;
        let items = split_flow(inner, line)?;
        return items
            .into_iter()
            .map(|item| scalar(item, line).map(Node::Scalar))
            .collect::<Result<_, _>>()
            .map(Node::List);
    }
    if text.starts_with('{') {
        return Err(SyntaxError {
            line,
            problem: "write a map over several lines, not in `{ }`",
        });
    }
    scalar(text, line).map(Node::Scalar)
}

fn split_flow(inner: &str, line: usize) -> Result<Vec<&str>, SyntaxError> {
    let mut items = Vec::new();
    let mut quote = None;
    let mut start = 0;
    let mut escaped = false;
    for (at, c) in inner.char_indices() {
        match quote {
            Some('"') if escaped => escaped = false,
            Some('"') if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => {
                items.push(inner.get(start..at).unwrap_or_default().trim());
                start = at + 1;
            }
            None if c == '[' || c == '{' => {
                return Err(SyntaxError {
                    line,
                    problem: "a list in a `[ ]` list",
                });
            }
            _ => {}
        }
    }
    let last = inner.get(start..).unwrap_or_default().trim();
    if !last.is_empty() || !items.is_empty() {
        items.push(last);
    }
    Ok(items.into_iter().filter(|item| !item.is_empty()).collect())
}

/// A scalar's text: double-quoted (with `\"`, `\\`, `\n` and `\t`),
/// single-quoted (with `''`) or plain.
fn scalar(text: &str, line: usize) -> Result<Box<str>, SyntaxError> {
    let unclosed = SyntaxError {
        line,
        problem: "a quoted text isn't closed, or has more after it",
    };
    if let Some(inner) = text.strip_prefix('"') {
        let inner = inner.strip_suffix('"').ok_or_else(|| unclosed.clone())?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    _ => {
                        return Err(SyntaxError {
                            line,
                            problem: "an escape other than \\\" \\\\ \\n \\t",
                        });
                    }
                },
                '"' => return Err(unclosed),
                c => out.push(c),
            }
        }
        return Ok(out.into());
    }
    if let Some(inner) = text.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'').ok_or_else(|| unclosed.clone())?;
        if inner.replace("''", "").contains('\'') {
            return Err(unclosed);
        }
        return Ok(inner.replace("''", "'").into());
    }
    Ok(text.trim().into())
}

// ---- writing ----

/// `text` double-quoted.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A name, plain when it is a plain identifier, else quoted.
fn name(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && !matches!(text, "yes" | "no" | "true" | "false" | "null" | "~");
    if plain { text.to_owned() } else { quoted(text) }
}

fn names(list: &[Box<str>]) -> String {
    let inner: Vec<String> = list.iter().map(|n| name(n)).collect();
    format!("[{}]", inner.join(", "))
}

/// One table's facts as the store keeps them, starting with [`MARK`].
#[must_use]
pub fn write_table(facts: &Facts) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    write_table_into(&mut out, facts).ok();
    out
}

fn write_table_into(out: &mut String, facts: &Facts) -> std::fmt::Result {
    writeln!(out, "{MARK}")?;
    if let Some(row) = &facts.row {
        writeln!(out, "row: {}", quoted(row.as_str()))?;
    }
    if !facts.per.is_empty() {
        writeln!(out, "per: {}", names(&facts.per))?;
    }
    match &facts.deprecated {
        Some(Some(instead)) => writeln!(out, "deprecated: {}", quoted(instead.as_str()))?,
        Some(None) => writeln!(out, "deprecated: yes")?,
        None => {}
    }
    if !facts.leave_out.is_empty() {
        writeln!(out, "leave_out:")?;
        for Filter { keep, why } in &facts.leave_out {
            writeln!(
                out,
                "  - keep: {}\n    why: {}",
                quoted(keep),
                quoted(why.as_str())
            )?;
        }
    }
    let described: Vec<&ColumnFacts> = facts.columns.iter().filter(|c| !c.is_empty()).collect();
    if !described.is_empty() {
        writeln!(out, "columns:")?;
        for column in described {
            write_column(out, column)?;
        }
    }
    if !facts.watch.is_empty() {
        writeln!(out, "watch:")?;
        for Watch {
            kind,
            columns,
            line,
        } in &facts.watch
        {
            writeln!(out, "  - kind: {}", kind.key())?;
            if !columns.is_empty() {
                writeln!(out, "    columns: {}", names(columns))?;
            }
            writeln!(out, "    line: {}", quoted(line.as_str()))?;
        }
    }
    if !facts.joins.is_empty() {
        writeln!(out, "joins:")?;
        for Join {
            column,
            to,
            to_column,
            note,
        } in &facts.joins
        {
            writeln!(
                out,
                "  - column: {}\n    to: {}",
                name(column),
                name(&format!("{to}.{to_column}"))
            )?;
            if let Some(note) = note {
                writeln!(out, "    note: {}", quoted(note.as_str()))?;
            }
        }
    }
    Ok(())
}

fn write_column(out: &mut String, column: &ColumnFacts) -> std::fmt::Result {
    writeln!(out, "  {}:", name(&column.name))?;
    if let Some(means) = &column.means {
        writeln!(out, "    means: {}", quoted(means.as_str()))?;
    }
    if let Some(unit) = column.unit {
        writeln!(out, "    unit: {}", unit.key())?;
    }
    if let Some(currency) = column.currency {
        writeln!(out, "    currency: {currency}")?;
    }
    if let Some(time) = &column.time {
        write_time(out, "    ", time)?;
    }
    if !column.codes.is_empty() {
        writeln!(out, "    codes:")?;
        for Code { value, means } in &column.codes {
            writeln!(out, "      {}: {}", quoted(value), quoted(means.as_str()))?;
        }
    }
    if column.personal {
        writeln!(out, "    personal: yes")?;
    }
    if column.avoid {
        writeln!(out, "    avoid: yes")?;
    }
    if !column.also.is_empty() {
        writeln!(out, "    also_named: {}", names(&column.also))?;
    }
    Ok(())
}

fn write_time(out: &mut String, pad: &str, time: &Time) -> std::fmt::Result {
    writeln!(out, "{pad}time: {}", name(time.stored.as_str()))?;
    if let Some(reported) = &time.reported {
        writeln!(out, "{pad}reported: {}", name(reported.as_str()))?;
    }
    Ok(())
}

/// A schema's facts as the store keeps them, starting with [`MARK`].
#[must_use]
pub fn write_schema(facts: &SchemaFacts) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    write_schema_into(&mut out, facts).ok();
    out
}

fn write_schema_into(out: &mut String, facts: &SchemaFacts) -> std::fmt::Result {
    writeln!(out, "{MARK}")?;
    if let Some(holds) = &facts.holds {
        writeln!(out, "holds: {}", quoted(holds.as_str()))?;
    }
    if facts.leave_out {
        writeln!(out, "leave_out: yes")?;
    }
    if !facts.notes.is_empty() {
        writeln!(out, "notes:")?;
        for note in &facts.notes {
            writeln!(out, "  - {}", quoted(note.as_str()))?;
        }
    }
    Ok(())
}

/// The database's facts as the store keeps them, starting with [`MARK`].
#[must_use]
pub fn write_database(facts: &DatabaseFacts) -> String {
    let mut out = String::new();
    // Writing to a String can't fail.
    write_database_into(&mut out, facts).ok();
    out
}

fn write_database_into(out: &mut String, facts: &DatabaseFacts) -> std::fmt::Result {
    writeln!(out, "{MARK}")?;
    if !facts.about.is_empty() {
        writeln!(out, "about:")?;
        for line in &facts.about {
            writeln!(out, "  - {}", quoted(line.as_str()))?;
        }
    }
    if let Some(time) = &facts.time {
        write_time(out, "", time)?;
    }
    if let Some((unit, currency)) = facts.money {
        writeln!(out, "money: {}", unit.key())?;
        if let Some(currency) = currency {
            writeln!(out, "currency: {currency}")?;
        }
    }
    if let Some(month) = facts.year_starts.and_then(super::month_name) {
        writeln!(out, "year_starts: {month}")?;
    }
    if !facts.test_data.is_empty() {
        writeln!(out, "test_data:")?;
        for TestData { table, filter } in &facts.test_data {
            writeln!(
                out,
                "  - table: {}\n    keep: {}\n    why: {}",
                name(&table.to_string()),
                quoted(&filter.keep),
                quoted(filter.why.as_str())
            )?;
        }
    }
    if !facts.terms.is_empty() {
        writeln!(out, "terms:")?;
        for Term {
            name: term,
            also,
            sql,
            means,
        } in &facts.terms
        {
            writeln!(out, "  - name: {}", quoted(term.as_str()))?;
            if !also.is_empty() {
                writeln!(out, "    also:")?;
                for word in also {
                    writeln!(out, "      - {}", quoted(word.as_str()))?;
                }
            }
            writeln!(
                out,
                "    sql: {}\n    means: {}",
                quoted(sql),
                quoted(means.as_str())
            )?;
        }
    }
    if !facts.rules.is_empty() {
        writeln!(out, "rules:")?;
        for rule in &facts.rules {
            writeln!(out, "  - {}", quoted(rule.as_str()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Node {
        Node::Scalar(text.into())
    }

    #[test]
    fn reads_the_subset() {
        let text = "# sequelizer facts 1\nrow: \"One checkout: by a customer.\" # a comment\nper: [id, 'tenant id']\ncolumns:\n  status:\n    codes:\n      \"a\": \"it's # not a comment\"\nwatch:\n- kind: history\n  line: plain words, with a colon: here\n";
        let node = parse(text).unwrap();
        let Node::Map(entries) = node else { panic!() };
        assert_eq!(
            entries[0],
            ("row".into(), s("One checkout: by a customer."))
        );
        assert_eq!(
            entries[1],
            ("per".into(), Node::List(vec![s("id"), s("tenant id")]))
        );
        let Node::Map(columns) = &entries[2].1 else {
            panic!()
        };
        let Node::Map(status) = &columns[0].1 else {
            panic!()
        };
        assert_eq!(
            status[0].1,
            Node::Map(vec![("a".into(), s("it's # not a comment"))])
        );
        let Node::List(watch) = &entries[3].1 else {
            panic!()
        };
        assert_eq!(
            watch[0],
            Node::Map(vec![
                ("kind".into(), s("history")),
                ("line".into(), s("plain words, with a colon: here"))
            ])
        );
    }

    #[test]
    fn refuses_what_it_does_not_read() {
        for bad in [
            "row: \"open",
            "row: [a, b",
            "row: {a: 1}",
            "row: a\nrow: b",
            "\trow: a",
            "row: \"bad \\q escape\"",
            "a:\n    b: 1\n  c: 2",
            "just words",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} was read");
        }
        assert!(parse(&"a".repeat(MAX_BYTES + 1)).is_err());
    }

    #[test]
    fn quotes_what_needs_it() {
        assert_eq!(quoted("say \"hi\" \\ there"), r#""say \"hi\" \\ there""#);
        assert_eq!(name("order_id"), "order_id");
        assert_eq!(name("yes"), "\"yes\"");
        assert_eq!(name("Order Id"), "\"Order Id\"");
        assert_eq!(
            parse(&format!("a: {}", quoted("x \"y\" \\ z"))).unwrap(),
            Node::Map(vec![("a".into(), s("x \"y\" \\ z"))])
        );
    }
}
