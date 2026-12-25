//! `DuckDB`, through the public API.

use sequelizer_context::{Catalog, Column, Name, Table};
use sequelizer_sql::{
    Dialect, LineState, TokenKind, complete, is_sql, quote_name_in, statements, tokens,
};

const DUCK: Dialect = Dialect::DuckDb;

/// Helpers, test-only.
#[cfg(test)]
mod help {
    use super::*;

    /// (kind, text) of every token that is not whitespace.
    pub fn lexed(text: &str) -> Vec<(TokenKind, &str)> {
        tokens(DUCK, text)
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, &text[t.range]))
            .collect()
    }

    pub fn lake() -> Catalog {
        Catalog::new(vec![Table::new(
            Name::new("main", "trips"),
            vec![
                Column::new("vendor", "VARCHAR"),
                Column::new("Fare", "DOUBLE"),
            ],
        )])
    }

    /// Labels completed at the `|` in `marked`.
    pub fn labels(marked: &str) -> Vec<String> {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        complete(DUCK, &text, offset, &lake(), &["main"], 80)
            .items
            .iter()
            .map(|c| c.label.to_string())
            .collect()
    }
}

use help::*;

#[test]
fn names_are_quoted_two_ways() {
    for name in ["\"a\"\"b\"", "`a``b`"] {
        assert_eq!(lexed(name), [(TokenKind::QuotedIdentifier, name)], "{name}");
    }
    // Any case matches, so only odd characters and keywords need quotes.
    assert_eq!(quote_name_in(DUCK, "Fare"), "Fare");
    assert_eq!(quote_name_in(DUCK, "pick up"), "\"pick up\"");
    assert_eq!(quote_name_in(DUCK, "qualify"), "\"qualify\"");
    assert_eq!(quote_name_in(DUCK, "snapshot"), "snapshot");
}

#[test]
fn a_dollar_is_a_string_or_a_parameter() {
    for text in ["$$it's$$", "$a$ $$ $a$", "e'\\''", "'a\\'"] {
        assert_eq!(lexed(text), [(TokenKind::String, text)], "{text}");
    }
    for text in ["$1", "$since", "?", "?1"] {
        assert_eq!(lexed(text), [(TokenKind::Parameter, text)], "{text}");
    }
    // A cast after one is a cast.
    let cast: Vec<TokenKind> = lexed("$since::DATE").iter().map(|t| t.0).collect();
    assert_eq!(cast[..2], [TokenKind::Parameter, TokenKind::Operator]);
    assert_eq!(lexed("$since(1)")[0], (TokenKind::Parameter, "$since"));
    let mut open = tokens(DUCK, "$a$ never closed");
    open.by_ref().for_each(drop);
    assert_eq!(open.state(), &LineState::DollarQuote { tag: "a".into() });
}

#[test]
fn structs_lists_and_snapshots_are_read_whole() {
    let odd = |sql: &str| lexed(sql).iter().any(|t| t.0 == TokenKind::Unknown);
    for sql in [
        "SELECT {'a': 1, b: [1, 2]}, MAP {'x': 1}, l[1:2], s.a.b",
        "SELECT * EXCLUDE (fare) REPLACE (fare / 100 AS fare) FROM trips",
        "FROM trips AT (VERSION => 3) SELECT count(*)",
        "SELECT list_transform(l, lambda x: x + 1), 1_000, a // b, a ^@ b",
        "/* one /* two */ still */ SELECT 1",
    ] {
        assert!(!odd(sql), "{sql}: {:?}", lexed(sql));
    }
}

#[test]
fn statements_are_split() {
    let sql = "ATTACH 'ducklake:a;b.ducklake' AS lake; USE lake; FROM trips;";
    assert_eq!(statements(DUCK, sql).len(), 3);
}

#[test]
fn completion_knows_what_is_its_own() {
    let start = labels("|");
    for word in ["FROM", "SUMMARIZE", "ATTACH"] {
        assert!(start.iter().any(|l| l == word), "{word}: {start:?}");
    }
    assert!(labels("SELECT * FROM |").contains(&"trips".to_owned()));
    let columns = labels("SELECT | FROM trips");
    assert!(columns.contains(&"vendor".to_owned()), "{columns:?}");
    // The table comes first, and its columns are known after it.
    let first = labels("FROM trips SELECT |");
    assert!(first.contains(&"vendor".to_owned()), "{first:?}");
    assert!(labels("FROM trips |").contains(&"SELECT".to_owned()));
}

#[test]
fn a_query_may_start_with_its_table() {
    let sql = |text| is_sql(DUCK, text, &lake(), &["main"]);
    assert!(sql("FROM trips"));
    assert!(sql("from trips select count(*)"));
    assert!(!sql("from which city do most trips start"));
    let pg = is_sql(Dialect::Postgres, "FROM trips", &lake(), &["main"]);
    assert!(!pg, "not in PostgreSQL");
}
