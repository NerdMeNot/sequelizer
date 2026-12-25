//! Names and values as `DuckDB` writes them.

/// An identifier, quoted always: a name that is a keyword today or in the
/// next version reads the same.
#[must_use]
pub fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// An identifier, quoted only where it must be, for SQL a person reads.
#[must_use]
pub fn plain_name(text: &str) -> String {
    let simple = text
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !WORDS.contains(&text);
    if simple { text.to_owned() } else { name(text) }
}

/// Names people give tables and columns that `DuckDB` reads as something
/// else when bare.
const WORDS: [&str; 34] = [
    "all",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "both",
    "case",
    "check",
    "column",
    "constraint",
    "default",
    "desc",
    "distinct",
    "end",
    "from",
    "group",
    "having",
    "in",
    "lateral",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "order",
    "qualify",
    "references",
    "select",
    "table",
    "user",
    "where",
];

/// `schema.table`, for SQL a person reads.
#[must_use]
pub fn plain_table(schema: &str, table: &str) -> String {
    format!("{}.{}", plain_name(schema), plain_name(table))
}

/// A string literal. `DuckDB` reads a backslash as itself, so only quotes
/// are doubled.
#[must_use]
pub fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The statement without what ends it.
pub(crate) fn body(sql: &str) -> &str {
    sql.trim_end().trim_end_matches(';').trim_end()
}

/// The first word of a statement in capitals, past spaces, comments and
/// brackets.
pub(crate) fn first_word(sql: &str) -> String {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        } else {
            break;
        }
    }
    rest.chars()
        .take_while(char::is_ascii_alphabetic)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_values_cannot_end_their_quotes() {
        assert_eq!(name("a\"b"), "\"a\"\"b\"");
        assert_eq!(literal("it's \\ fine"), "'it''s \\ fine'");
        assert_eq!(plain_table("sales", "order"), "sales.\"order\"");
        assert_eq!(plain_name("Orders"), "\"Orders\"");
        assert_eq!(plain_name("orders_2025"), "orders_2025");
    }

    #[test]
    fn the_first_word_is_found_past_comments_and_brackets() {
        assert_eq!(first_word("  -- hi\n /* a */ (select 1)"), "SELECT");
        assert_eq!(first_word("From t"), "FROM");
        assert_eq!(first_word("-- only a comment"), "");
        assert_eq!(body("select 1 ; \n"), "select 1");
    }
}
