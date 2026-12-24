//! The lexer, through the public API.

use sequelizer_sql::{
    Dialect, Highlight, LineState, StringKind, TokenKind, lex_line, line_tokens, tokens,
};

const PG: Dialect = Dialect::Postgres;

/// Helpers, test-only.
#[cfg(test)]
mod help {
    use super::*;

    /// (kind, text) of every token that is not whitespace.
    pub fn lexed(text: &str) -> Vec<(TokenKind, &str)> {
        tokens(PG, text)
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, &text[t.range]))
            .collect()
    }

    pub fn kinds(text: &str) -> Vec<TokenKind> {
        lexed(text).into_iter().map(|(k, _)| k).collect()
    }

    /// Each byte's kind, lexing the whole text.
    pub fn whole(text: &str) -> Vec<Option<TokenKind>> {
        let mut out = vec![None; text.len()];
        for t in tokens(PG, text) {
            for slot in &mut out[t.range] {
                *slot = Some(t.kind);
            }
        }
        out
    }

    /// Each byte's kind, lexing line by line, carrying the state.
    pub fn by_line(text: &str) -> Vec<Option<TokenKind>> {
        let mut out = vec![Some(TokenKind::Whitespace); text.len()];
        let mut state = LineState::Normal;
        let mut start = 0;
        for line in text.split('\n') {
            let (list, next) = line_tokens(PG, line, &state);
            for t in list {
                for slot in &mut out[start + t.range.start..start + t.range.end] {
                    *slot = Some(t.kind);
                }
            }
            state = next;
            start += line.len() + 1;
        }
        out
    }
}

use help::*;

#[test]
fn every_byte_is_covered_once_in_order() {
    let text = "SELECT 'a''b', $q$x;y$q$ /* c /* n */ */ \"Q\"\"x\" é -- t\n1.5e3::int;";
    let mut at = 0;
    for token in tokens(PG, text) {
        assert_eq!(token.range.start, at);
        assert!(token.range.end > token.range.start);
        assert!(text.is_char_boundary(token.range.end));
        at = token.range.end;
    }
    assert_eq!(at, text.len());
}

#[test]
fn comments_line_and_nested_block() {
    assert_eq!(
        lexed("-- hi\nx"),
        [(TokenKind::Comment, "-- hi"), (TokenKind::Identifier, "x")]
    );
    assert_eq!(
        lexed("/* a /* b */ c */ x"),
        [
            (TokenKind::Comment, "/* a /* b */ c */"),
            (TokenKind::Identifier, "x")
        ]
    );
}

#[test]
fn strings_of_every_kind() {
    for s in [
        "'it''s'",
        "E'a\\'b'",
        "e'\\\\'",
        "B'1010'",
        "X'1F'",
        "N'x'",
        "U&'d\\0061t'",
    ] {
        assert_eq!(lexed(s), [(TokenKind::String, s)], "{s}");
    }
    assert_eq!(
        lexed("'a\\'z'"),
        [
            (TokenKind::String, "'a\\'"),
            (TokenKind::Identifier, "z"),
            (TokenKind::String, "'")
        ]
    );
}

#[test]
fn dollar_quotes_and_parameters() {
    assert_eq!(lexed("$$ a ' b $$"), [(TokenKind::String, "$$ a ' b $$")]);
    assert_eq!(
        lexed("$fn$ x $$ y $fn$"),
        [(TokenKind::String, "$fn$ x $$ y $fn$")]
    );
    assert_eq!(
        lexed("$1 + $12"),
        [
            (TokenKind::Parameter, "$1"),
            (TokenKind::Operator, "+"),
            (TokenKind::Parameter, "$12")
        ]
    );
    // `$` inside a name is part of the name, never a quote.
    assert_eq!(
        lexed("a$1 b$$"),
        [
            (TokenKind::Identifier, "a$1"),
            (TokenKind::Identifier, "b$$")
        ]
    );
}

#[test]
fn quoted_names() {
    assert_eq!(
        lexed("\"My \"\"Table\"\"\""),
        [(TokenKind::QuotedIdentifier, "\"My \"\"Table\"\"\"")]
    );
    assert_eq!(
        lexed("U&\"d\\0061t\""),
        [(TokenKind::QuotedIdentifier, "U&\"d\\0061t\"")]
    );
}

#[test]
fn numbers() {
    for n in [
        "42",
        "1.5",
        ".5",
        "1.",
        "1e10",
        "2.5E-3",
        "0x1F",
        "0o17",
        "0b101",
        "1_000_000",
    ] {
        assert_eq!(lexed(n), [(TokenKind::Number, n)], "{n}");
    }
    assert_eq!(
        kinds("1..2"),
        [TokenKind::Number, TokenKind::Punctuation, TokenKind::Number]
    );
}

#[test]
fn operators_follow_postgres_rules() {
    assert_eq!(
        lexed("a::int"),
        [
            (TokenKind::Identifier, "a"),
            (TokenKind::Operator, "::"),
            (TokenKind::Keyword, "int")
        ]
    );
    assert_eq!(
        lexed("a<>b"),
        [
            (TokenKind::Identifier, "a"),
            (TokenKind::Operator, "<>"),
            (TokenKind::Identifier, "b")
        ]
    );
    // `*-` cannot end in `-`: it is `*` then `-`.
    assert_eq!(
        lexed("a*-1"),
        [
            (TokenKind::Identifier, "a"),
            (TokenKind::Operator, "*"),
            (TokenKind::Operator, "-"),
            (TokenKind::Number, "1")
        ]
    );
    // `@-` holds `@`, so it may end in `-`.
    assert_eq!(lexed("a@-b")[1], (TokenKind::Operator, "@-"));
    assert_eq!(lexed("j->>'k'")[1], (TokenKind::Operator, "->>"));
    // A comment start ends an operator.
    assert_eq!(
        lexed("a+--c"),
        [
            (TokenKind::Identifier, "a"),
            (TokenKind::Operator, "+"),
            (TokenKind::Comment, "--c")
        ]
    );
}

#[test]
fn keywords_any_case_and_names() {
    assert_eq!(
        kinds("SeLeCt orders FROM"),
        [
            TokenKind::Keyword,
            TokenKind::Identifier,
            TokenKind::Keyword
        ]
    );
}

#[test]
fn unterminated_things_run_to_the_end_and_say_so() {
    let mut t = tokens(PG, "SELECT 'abc");
    assert_eq!(t.by_ref().last().map(|t| t.kind), Some(TokenKind::String));
    assert_eq!(
        t.state(),
        &LineState::String {
            quote: StringKind::Standard
        }
    );
    let mut t = tokens(PG, "/* a /* b */");
    t.by_ref().for_each(drop);
    assert_eq!(t.state(), &LineState::BlockComment { depth: 1 });
    let mut t = tokens(PG, "$x$ body");
    t.by_ref().for_each(drop);
    assert_eq!(t.state(), &LineState::DollarQuote { tag: "x".into() });
}

#[test]
fn never_panics_on_odd_input() {
    for text in [
        "$", "$a", "'", "\"", "E", "U&", "U&'", "0x", "1e", "1e+", "/*", "-", "é$é", "\u{0}", "::",
        ":", "\\",
    ] {
        let covered: usize = tokens(PG, text).map(|t| t.range.len()).sum();
        assert_eq!(covered, text.len(), "{text:?}");
    }
}

const TRICKY: &str = "-- report\nSELECT o.id, E'line\\\nnext', $body$\n  ; inside\n$body$ AS b,\n  /* outer /* inner\n */ still */ \"Quoted\n Name\" , 'two\nlines' ::text\nFROM orders o; SELECT 1";

#[test]
fn lexing_line_by_line_matches_lexing_the_whole_text() {
    let whole = whole(TRICKY);
    let lines = by_line(TRICKY);
    for (i, (a, b)) in whole.iter().zip(&lines).enumerate() {
        if TRICKY.as_bytes()[i] == b'\n' {
            continue;
        }
        assert_eq!(a, b, "byte {i} ({:?})", &TRICKY[i..]);
    }
}

#[test]
fn highlights_read_neighbours_on_the_line() {
    let (spans, state) = lex_line(
        PG,
        "SELECT count(*), x::date, name, varchar(20), left(s, 2) FROM t",
        &LineState::Normal,
    );
    assert_eq!(state, LineState::Normal);
    let line = "SELECT count(*), x::date, name, varchar(20), left(s, 2) FROM t";
    let colour = |word: &str| {
        let at = line.find(word).unwrap();
        spans.iter().find(|(r, _)| r.start == at).map(|(_, h)| *h)
    };
    assert_eq!(colour("SELECT"), Some(Highlight::Keyword));
    assert_eq!(colour("count"), Some(Highlight::Function));
    assert_eq!(colour("date"), Some(Highlight::Type));
    assert_eq!(colour("name"), Some(Highlight::Identifier));
    assert_eq!(colour("varchar"), Some(Highlight::Type));
    assert_eq!(colour("left"), Some(Highlight::Function));
}

#[test]
fn a_line_inside_a_comment_continues_and_closes() {
    let (spans, state) = lex_line(
        PG,
        "still comment */ SELECT",
        &LineState::BlockComment { depth: 1 },
    );
    assert_eq!(state, LineState::Normal);
    assert_eq!(spans.first().map(|s| s.1), Some(Highlight::Comment));
    assert_eq!(spans.last().map(|s| s.1), Some(Highlight::Keyword));
}

#[test]
fn a_table_being_named_is_no_call_and_primary_key_is_one_thing() {
    let coloured = |line: &str, word: &str| {
        let (spans, _) = lex_line(PG, line, &LineState::default());
        spans
            .into_iter()
            .find(|(range, _)| line.get(range.clone()) == Some(word))
            .map(|(_, colour)| colour)
    };
    let name = Some(Highlight::Identifier);
    assert_eq!(coloured("CREATE TABLE sales.orders (", "orders"), name);
    assert_eq!(
        coloured("create table if not exists orders (", "orders"),
        name
    );
    assert_eq!(coloured("INSERT INTO orders (id)", "orders"), name);
    assert_eq!(
        coloured("REFERENCES sales.customers(id)", "customers"),
        name
    );
    assert_eq!(
        coloured("SELECT sales.refund(1)", "refund"),
        Some(Highlight::Function)
    );
    assert_eq!(
        coloured("PRIMARY KEY (id)", "KEY"),
        Some(Highlight::Keyword)
    );
    assert_eq!(coloured("SELECT key FROM t", "key"), name);
}

/// A question's filter is coloured whole, a word like `status` too; a
/// slice and a cast are not filters.
#[test]
fn a_questions_filters_are_coloured_as_parameters() {
    let parameters = |line: &str| {
        let (spans, _) = lex_line(Dialect::Postgres, line, &LineState::Normal);
        let found = spans
            .into_iter()
            .filter(|(_, h)| *h == Highlight::Parameter);
        found
            .map(|(range, _)| line[range].to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        parameters("WHERE at >= :since AND status = :status"),
        [":", "since", ":", "status"]
    );
    let none: [&str; 0] = [];
    assert_eq!(parameters("SELECT tags[1:n], at::date, ':since'"), none);
}
