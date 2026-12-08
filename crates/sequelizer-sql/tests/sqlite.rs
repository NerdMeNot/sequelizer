//! SQLite, through the public API.

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_sql::{
    CompletionKind, Dialect, Highlight, LineState, TokenKind, complete, lex_line, line_tokens,
    quote_name_in, statements, tokens,
};

const LITE: Dialect = Dialect::Sqlite;

/// Helpers, test-only.
#[cfg(test)]
mod help {
    use super::*;

    /// (kind, text) of every token that is not whitespace.
    pub fn lexed(text: &str) -> Vec<(TokenKind, &str)> {
        tokens(LITE, text)
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, &text[t.range]))
            .collect()
    }

    pub fn shop() -> Catalog {
        Catalog::new(vec![
            Table::new(
                Name::new("main", "orders"),
                vec![
                    Column::new("id", "INTEGER"),
                    Column::new("customer_id", "INTEGER"),
                    Column::new("status", "TEXT"),
                ],
            )
            .with_references(vec![Reference::new(
                &["customer_id"],
                Name::new("main", "customers"),
                &["id"],
            )])
            .with_uses(50),
            Table::new(
                Name::new("main", "customers"),
                vec![Column::new("id", "INTEGER"), Column::new("Email", "TEXT")],
            ),
            Table::new(
                Name::new("main", "order_items"),
                vec![
                    Column::new("order_id", "INTEGER"),
                    Column::new("qty", "INTEGER"),
                ],
            )
            .with_references(vec![Reference::new(
                &["order_id"],
                Name::new("main", "orders"),
                &["id"],
            )]),
            Table::new(
                Name::new("main", "Audit Log"),
                vec![Column::new("at", "TEXT")],
            ),
            Table::new(Name::new("temp", "scratch"), vec![Column::new("x", "BLOB")]),
        ])
    }

    /// Labels completed at the `|` in `marked`.
    pub fn labels(marked: &str) -> Vec<String> {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        complete(LITE, &text, offset, &shop(), &["main"], 50)
            .items
            .iter()
            .map(|c| c.label.to_string())
            .collect()
    }
}

use help::*;

#[test]
fn every_quote_style_names_a_thing() {
    for name in ["\"a\"\"b\"", "`a``b`", "[a b]", "[a\"b]"] {
        assert_eq!(lexed(name), [(TokenKind::QuotedIdentifier, name)], "{name}");
    }
    // Brackets do not escape: the first `]` closes.
    assert_eq!(
        lexed("[a]]"),
        [
            (TokenKind::QuotedIdentifier, "[a]"),
            (TokenKind::Unknown, "]")
        ]
    );
}

#[test]
fn strings_and_blobs() {
    for s in ["'it''s'", "X'1F'", "x'00ff'"] {
        assert_eq!(lexed(s), [(TokenKind::String, s)], "{s}");
    }
    // No backslash escapes and no E'' strings in SQLite.
    assert_eq!(
        lexed("E'a\\'"),
        [(TokenKind::Identifier, "E"), (TokenKind::String, "'a\\'")]
    );
}

#[test]
fn every_parameter_form() {
    for p in [
        "?", "?12", ":name", "@name", "$name", "$a::b", "$a::b(c)", ":1",
    ] {
        assert_eq!(lexed(p), [(TokenKind::Parameter, p)], "{p}");
    }
    assert_eq!(
        lexed("$a(b c)"),
        [
            (TokenKind::Parameter, "$a"),
            (TokenKind::Punctuation, "("),
            (TokenKind::Identifier, "b"),
            (TokenKind::Identifier, "c"),
            (TokenKind::Punctuation, ")")
        ]
    );
    // `$$` is not a dollar quote (`$` is a name character, so it is a
    // parameter), and `::` is not a cast.
    assert_eq!(
        lexed("$$ x $$"),
        [
            (TokenKind::Parameter, "$$"),
            (TokenKind::Identifier, "x"),
            (TokenKind::Parameter, "$$")
        ]
    );
    assert_eq!(lexed("x::int")[1].0, TokenKind::Unknown);
}

#[test]
fn block_comments_do_not_nest() {
    assert_eq!(
        lexed("/* a /* b */ c */"),
        [
            (TokenKind::Comment, "/* a /* b */"),
            (TokenKind::Identifier, "c"),
            (TokenKind::Operator, "*"),
            (TokenKind::Operator, "/")
        ]
    );
    let mut open = tokens(LITE, "/* a /* b");
    open.by_ref().for_each(drop);
    assert_eq!(open.state(), &LineState::BlockComment { depth: 1 });
}

#[test]
fn fixed_operators_longest_first() {
    let ops: Vec<&str> = lexed("a->>'$.x' || b == c != d <> e << 2 >= f % g")
        .into_iter()
        .filter(|(k, _)| *k == TokenKind::Operator)
        .map(|(_, t)| t)
        .collect();
    assert_eq!(ops, ["->>", "||", "==", "!=", "<>", "<<", ">=", "%"]);
    assert_eq!(lexed("!x")[0], (TokenKind::Unknown, "!"));
}

#[test]
fn unclosed_brackets_and_backticks_carry_to_the_next_line() {
    let (_, state) = line_tokens(LITE, "SELECT [my", &LineState::Normal);
    assert_eq!(state, LineState::QuotedName { close: b']' });
    let (list, state) = line_tokens(LITE, "col] FROM t", &state);
    assert_eq!(state, LineState::Normal);
    assert_eq!(list[0].kind, TokenKind::QuotedIdentifier);
    let (_, state) = line_tokens(LITE, "`a", &LineState::Normal);
    assert_eq!(state, LineState::QuotedName { close: b'`' });
}

const SCRIPT: &str = "-- report\nSELECT [order\nid], `two\nlines`, \"q\n\" , 'str\ning', X'00\nff' /* not /* nested\n */ ,?1, :p\nFROM t; SELECT 1";

#[test]
fn lexing_line_by_line_matches_lexing_the_whole_text() {
    let mut whole = vec![None; SCRIPT.len()];
    for t in tokens(LITE, SCRIPT) {
        for slot in &mut whole[t.range] {
            *slot = Some(t.kind);
        }
    }
    let mut lines = vec![None; SCRIPT.len()];
    let mut state = LineState::Normal;
    let mut start = 0;
    for line in SCRIPT.split('\n') {
        let (list, next) = line_tokens(LITE, line, &state);
        for t in list {
            for slot in &mut lines[start + t.range.start..start + t.range.end] {
                *slot = Some(t.kind);
            }
        }
        state = next;
        start += line.len() + 1;
    }
    for (i, (a, b)) in whole.iter().zip(&lines).enumerate() {
        if SCRIPT.as_bytes()[i] != b'\n' {
            assert_eq!(a, b, "byte {i} ({:?})", &SCRIPT[i..]);
        }
    }
}

#[test]
fn types_and_functions_are_coloured() {
    let line = "CREATE TABLE t (id INTEGER, at date, d TEXT DEFAULT (date('now')), r REAL)";
    let (spans, _) = lex_line(LITE, line, &LineState::Normal);
    let colour = |word: &str| {
        let at = line.find(word).unwrap();
        spans.iter().find(|(r, _)| r.start == at).map(|(_, h)| *h)
    };
    assert_eq!(colour("INTEGER"), Some(Highlight::Type));
    assert_eq!(colour("TEXT"), Some(Highlight::Type));
    assert_eq!(colour("REAL"), Some(Highlight::Type));
    assert_eq!(colour("date("), Some(Highlight::Function));
    assert_eq!(colour("CREATE"), Some(Highlight::Keyword));
}

#[test]
fn trigger_bodies_stay_whole() {
    let script = "CREATE TRIGGER log AFTER INSERT ON orders BEGIN\n  UPDATE c SET n = n + 1;\n  INSERT INTO l VALUES (CASE WHEN 1 THEN 'a' END);\nEND;\nSELECT 1;";
    let found: Vec<&str> = statements(LITE, script)
        .into_iter()
        .map(|r| &script[r])
        .collect();
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].ends_with("END"));
    assert_eq!(found[1], "SELECT 1");
    // A transaction's BEGIN is not a body.
    assert_eq!(statements(LITE, "BEGIN; SELECT 1; COMMIT;").len(), 3);
}

#[test]
fn keywords_match_the_typed_case_and_the_dialect() {
    assert_eq!(labels("sel|").first().map(String::as_str), Some("select"));
    assert_eq!(labels("SEL|").first().map(String::as_str), Some("SELECT"));
    let start = labels("|");
    assert!(start.contains(&"PRAGMA".to_owned()));
    assert!(!start.contains(&"COPY".to_owned()), "PostgreSQL-only");
    assert_eq!(
        labels("SELECT * FROM t WHERE x gl|")
            .first()
            .map(String::as_str),
        Some("glob")
    );
    assert!(!labels("SELECT * FROM t WHERE x ilik|").contains(&"ilike".to_owned()));
}

#[test]
fn from_and_join_in_schema_main() {
    let tables = labels("SELECT * FROM ord|");
    assert_eq!(&tables[..2], ["orders", "order_items"]);
    assert!(labels("SELECT * FROM |").contains(&"temp.scratch".to_owned()));
    let offset = "SELECT * FROM orders o JOIN ".len();
    let found = complete(
        LITE,
        "SELECT * FROM orders o JOIN ",
        offset,
        &shop(),
        &["main"],
        50,
    );
    let top = &found.items[0];
    assert_eq!(top.kind, CompletionKind::Join);
    let joins: Vec<&str> = found
        .items
        .iter()
        .filter(|c| c.kind == CompletionKind::Join)
        .map(|c| &*c.insert)
        .collect();
    assert!(
        joins.contains(&"customers c ON c.id = o.customer_id"),
        "{joins:?}"
    );
    assert!(
        joins.contains(&"order_items oi ON oi.order_id = o.id"),
        "{joins:?}"
    );
}

#[test]
fn names_match_in_any_case_and_quote_only_when_needed() {
    assert_eq!(
        labels("SELECT o.| FROM ORDERS O"),
        ["customer_id", "id", "status"]
    );
    assert!(labels("SELECT | FROM [orders]").contains(&"status".to_owned()));
    let offset = "SELECT c.".len();
    let found = complete(
        LITE,
        "SELECT c. FROM customers c",
        offset,
        &shop(),
        &["main"],
        50,
    );
    let email = found.items.iter().find(|c| &*c.label == "Email").unwrap();
    assert_eq!(&*email.insert, "Email", "SQLite keeps case without quotes");
    assert_eq!(quote_name_in(LITE, "Audit Log"), "\"Audit Log\"");
    assert_eq!(quote_name_in(LITE, "order"), "\"order\"");
    assert!(labels("SELECT * FROM [Aud|").contains(&"Audit Log".to_owned()));
}
