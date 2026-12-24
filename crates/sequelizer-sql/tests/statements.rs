//! Splitting scripts into statements.

use sequelizer_sql::{Dialect, statement_at, statements};

const PG: Dialect = Dialect::Postgres;

fn texts(text: &str) -> Vec<&str> {
    statements(PG, text).into_iter().map(|r| &text[r]).collect()
}

#[test]
fn semicolons_inside_quotes_and_comments_do_not_split() {
    let script = "SELECT ';' ; SELECT $$a;b$$;\n-- not ; here\nSELECT \"x;y\" /* ; */ FROM t;";
    assert_eq!(
        texts(script),
        [
            "SELECT ';'",
            "SELECT $$a;b$$",
            "-- not ; here\nSELECT \"x;y\" /* ; */ FROM t"
        ]
    );
}

#[test]
fn empty_and_comment_only_pieces_are_dropped() {
    assert_eq!(texts(";;  ; -- only a comment\n; SELECT 1"), ["SELECT 1"]);
    assert_eq!(texts(""), Vec::<&str>::new());
}

#[test]
fn atomic_function_bodies_keep_their_semicolons() {
    let script = "CREATE FUNCTION f() RETURNS int LANGUAGE sql BEGIN ATOMIC SELECT 1; SELECT CASE WHEN true THEN 2 END; END; SELECT 3";
    let found = texts(script);
    assert_eq!(found.len(), 2);
    assert!(found[0].ends_with("END; END"));
    assert_eq!(found[1], "SELECT 3");
}

#[test]
fn the_statement_at_the_cursor() {
    let script = "SELECT 1;\n\nSELECT 2 FROM t;\n";
    let at = |offset| statement_at(PG, script, offset).map(|r| &script[r]);
    assert_eq!(at(0), Some("SELECT 1"));
    assert_eq!(at(8), Some("SELECT 1"), "just before the semicolon");
    assert_eq!(at(10), Some("SELECT 1"), "the blank line after it");
    assert_eq!(at(14), Some("SELECT 2 FROM t"));
    assert_eq!(
        at(script.len()),
        Some("SELECT 2 FROM t"),
        "after the last semicolon"
    );
    assert_eq!(statement_at(PG, "  ", 1), None);
}

#[test]
fn a_statement_that_changes_rows_is_told_from_one_that_reads() {
    use sequelizer_sql::{Dialect, changes_rows};
    for writes in [
        "UPDATE orders SET status = 'x'",
        "-- refund\ninsert into t values (1)",
        "/* gone */ DELETE FROM t",
        "WITH d AS (SELECT 1) UPDATE t SET a = 1",
        "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
    ] {
        assert!(changes_rows(Dialect::Postgres, writes), "{writes}");
    }
    for reads in [
        "SELECT 'update' FROM t",
        "select delete_me from t",
        "-- update\nSELECT 1",
        "DROP TABLE t",
        "",
    ] {
        assert!(!changes_rows(Dialect::Postgres, reads), "{reads}");
    }
}

#[test]
fn a_last_statement_without_a_semicolon_is_found_before_its_comments() {
    let pg = Dialect::Postgres;
    assert_eq!(sequelizer_sql::unterminated(pg, "SELECT 1"), Some(8));
    assert_eq!(sequelizer_sql::unterminated(pg, "SELECT 1;\n\n"), None);
    // The `;` goes before a trailing comment, not inside it.
    assert_eq!(
        sequelizer_sql::unterminated(pg, "SELECT 1 -- the first\n"),
        Some(8)
    );
    assert_eq!(
        sequelizer_sql::unterminated(pg, "SELECT 1; -- done\n"),
        None
    );
    assert_eq!(sequelizer_sql::unterminated(pg, "-- only a note\n"), None);
    assert_eq!(sequelizer_sql::unterminated(pg, ""), None);
}

#[test]
fn a_statement_that_changes_the_structure_is_told_from_the_rest() {
    use sequelizer_sql::{Dialect, changes_structure};
    for changes in [
        "CREATE TABLE t (id int)",
        "-- the new column\nalter table t add x int",
        "/* gone */ Drop view v",
        "COMMENT ON TABLE t IS 'One order'",
    ] {
        assert!(changes_structure(Dialect::Postgres, changes), "{changes}");
    }
    for leaves in [
        "SELECT 'create table'",
        "insert into t values (1)",
        "-- create table t",
        "",
    ] {
        assert!(!changes_structure(Dialect::Postgres, leaves), "{leaves}");
    }
}
