//! MySQL and MariaDB, through the public API.

use sequelizer_context::{Catalog, Column, Name, Reference, Table};
use sequelizer_engine::question::Step;
use sequelizer_sql::behind::Behind;
use sequelizer_sql::{
    Dialect, LineState, StringKind, TokenKind, changes_rows, complete, line_tokens, path_in,
    quote_name_in, statements, tokens, without_home,
};

const MY: Dialect = Dialect::MySql;

/// Helpers, test-only.
#[cfg(test)]
mod help {
    use super::*;

    /// (kind, text) of every token that is not whitespace.
    pub fn lexed(text: &str) -> Vec<(TokenKind, &str)> {
        tokens(MY, text)
            .filter(|t| t.kind != TokenKind::Whitespace)
            .map(|t| (t.kind, &text[t.range]))
            .collect()
    }

    pub fn shop() -> Catalog {
        let orders = Table::new(
            Name::new("main", "orders"),
            vec![
                Column::new("id", "bigint unsigned"),
                Column::new("customer_id", "bigint unsigned"),
                Column::new("status", "enum('paid','late')"),
            ],
        );
        let customers = Table::new(
            Name::new("main", "customers"),
            vec![Column::new("id", "bigint unsigned")],
        );
        Catalog::new(vec![
            orders.with_references(vec![Reference::new(
                &["customer_id"],
                Name::new("main", "customers"),
                &["id"],
            )]),
            customers,
        ])
    }

    /// The completions inserted at `|` in `text`.
    pub fn inserts(text: &str) -> Vec<String> {
        let at = text.find('|').expect("a cursor");
        let text = text.replace('|', "");
        complete(MY, &text, at, &shop(), &["main"], 50)
            .items
            .iter()
            .map(|item| item.insert.to_string())
            .collect()
    }

    pub fn pieces(sql: &str) -> Vec<&str> {
        statements(MY, sql).into_iter().map(|r| &sql[r]).collect()
    }
}
use help::*;

#[test]
fn both_quotes_hold_text_and_backslashes_escape() {
    for text in [
        "'it''s'",
        r"'it\'s; not over'",
        r#""a \" b""#,
        r#""it's""#,
        "x'4D'",
        "N'n'",
        r"'\\'",
    ] {
        assert_eq!(lexed(text), [(TokenKind::String, text)], "{text}");
    }
    assert_eq!(lexed("`a``b`"), [(TokenKind::QuotedIdentifier, "`a``b`")]);
    // One left open goes on along the next line, by the quote that opened it.
    let (_, open) = line_tokens(MY, "SELECT \"it's", &LineState::Normal);
    assert_eq!(
        open,
        LineState::String {
            quote: StringKind::Double
        }
    );
    let (list, closed) = line_tokens(MY, "' over\" , 1", &open);
    assert_eq!(list.first().map(|t| t.range.end), Some(7));
    assert_eq!(closed, LineState::Normal);
}

#[test]
fn a_comment_has_a_space_after_its_dashes_or_a_hash() {
    let kinds = |sql| lexed(sql).iter().map(|t| t.0).collect::<Vec<_>>();
    assert_eq!(lexed("# all of it; 'x").len(), 1);
    assert_eq!(kinds("-- a"), [TokenKind::Comment]);
    assert_eq!(kinds("--"), [TokenKind::Comment]);
    assert!(!kinds("5--3").contains(&TokenKind::Comment));
    assert!(!kinds("a->'$.b' <=> @x := @@sql_mode").contains(&TokenKind::Unknown));
    assert!(lexed("SELECT @@sql_mode").contains(&(TokenKind::Parameter, "@@sql_mode")));
}

#[test]
fn what_is_stored_keeps_its_own_statements() {
    let body = "CREATE PROCEDURE p() BEGIN \
        IF a THEN SELECT 1; ELSEIF b THEN SELECT 2; END IF; \
        WHILE x DO SET x = x - 1; END WHILE; \
        CASE a WHEN 1 THEN SELECT 1; END CASE; \
        BEGIN SELECT CASE WHEN a THEN 1 END; END; \
        END";
    let sql = format!("{body}; SELECT 1");
    assert_eq!(pieces(&sql), [body, "SELECT 1"]);
    // A transaction's `BEGIN` opens nothing.
    assert_eq!(pieces("BEGIN; UPDATE t SET a = 1; COMMIT").len(), 3);
    let one = "CREATE TRIGGER t BEFORE INSERT ON a FOR EACH ROW SET NEW.b = IF(1, 2, 3)";
    assert_eq!(pieces(&format!("{one}; SELECT if(a, b, c)")).len(), 2);
}

#[test]
fn a_replace_changes_rows_only_where_it_starts() {
    assert!(changes_rows(MY, "REPLACE INTO t VALUES (1)"));
    assert!(!changes_rows(MY, "SELECT replace(a, 'b', 'c') FROM t"));
    let with = "WITH a AS (SELECT replace(b, 'c', 'd') FROM t) SELECT * FROM a";
    assert!(!changes_rows(Dialect::Postgres, with));
}

#[test]
fn names_are_quoted_and_the_database_is_left_out() {
    assert_eq!(quote_name_in(MY, "Orders"), "Orders");
    for (name, written) in [
        ("order", "`order`"),
        ("rank", "`rank`"),
        ("rows", "`rows`"),
        // Reserved in one of the two is quoted for both.
        ("offset", "`offset`"),
        ("a`b", "`a``b`"),
        ("1st", "`1st`"),
    ] {
        assert_eq!(quote_name_in(MY, name), written);
    }
    assert_eq!(path_in(MY, &Name::new("main", "orders")), "orders");
    assert_eq!(path_in(MY, &Name::new("crm", "orders")), "crm.orders");
    let sqlite = path_in(Dialect::Sqlite, &Name::new("main", "orders"));
    assert_eq!(sqlite, "main.orders");
}

#[test]
fn completion_knows_its_tables_and_its_words() {
    assert!(inserts("SELECT * FROM |").contains(&"orders".to_owned()));
    let columns = inserts("SELECT | FROM orders");
    assert!(columns.contains(&"status".to_owned()), "{columns:?}");
    let functions = inserts("SELECT date_f| FROM orders");
    assert!(functions.iter().any(|f| f.starts_with("date_format")));
    assert_eq!(inserts("SELECT 1 # no |").len(), 0);
    assert!(inserts("SELECT \"ord|").is_empty(), "inside a text");
}

#[test]
fn a_time_cut_as_people_and_models_write_it_is_known() {
    for (cut, step) in [
        ("date(at)", Some(Step::Day)),
        ("DATE_FORMAT(o.at, '%Y-%m-01')", Some(Step::Month)),
        (
            "CAST(DATE_FORMAT(at, '%Y-%m-01') AS DATE)",
            Some(Step::Month),
        ),
        (
            "DATE_SUB(DATE(at), INTERVAL WEEKDAY(at) DAY)",
            Some(Step::Week),
        ),
        ("DATE(at) - INTERVAL WEEKDAY(at) DAY", Some(Step::Week)),
        ("makedate(year(at), 1)", Some(Step::Year)),
        // Another time's weekday cuts nothing.
        ("DATE_SUB(DATE(at), INTERVAL WEEKDAY(b) DAY)", None),
        ("month(at)", None),
    ] {
        let sql = format!("SELECT {cut} AS m, count(*) FROM orders o GROUP BY 1");
        let read = Behind::of(MY, &sql).unwrap();
        assert_eq!(read.step(0), step, "{cut}");
    }
    // Each it writes itself is read back.
    let sql = "SELECT date(at) AS d, count(*) AS n FROM orders GROUP BY 1";
    let read = Behind::of(MY, sql).unwrap();
    for step in [Step::Week, Step::Month, Step::Quarter, Step::Year] {
        let by = read.stepped(0, step, &[]).unwrap();
        assert_eq!(Behind::of(MY, &by).unwrap().step(0), Some(step), "{by}");
    }
}

#[test]
fn the_schema_only_sequelizer_names_is_taken_out() {
    let of = |sql| without_home(MY, sql).into_owned();
    assert_eq!(
        of("SELECT main.orders.id FROM main.orders JOIN `main`.`lines` l ON l.id = main.orders.id"),
        "SELECT orders.id FROM orders JOIN `lines` l ON l.id = orders.id"
    );
    for kept in [
        "SELECT main.id FROM orders main",
        "SELECT o.main FROM orders o WHERE note = 'main.orders' -- main.x",
        "SELECT id FROM shop.orders",
    ] {
        assert_eq!(of(kept), kept);
    }
    let sqlite = "SELECT id FROM main.orders";
    assert_eq!(without_home(Dialect::Sqlite, sqlite), sqlite);
}
