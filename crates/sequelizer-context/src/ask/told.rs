//! What a message in a conversation is, when it isn't a question: a
//! request to describe the database or a table, or something the person
//! says is so ("status 9 are tests, they shouldn't count"). Told on this
//! Mac, from the words alone. Describing takes a model call a table, so
//! only a message that asks for that and nothing else counts.

use crate::{Catalog, Name, Table};

/// What a message asks to have described.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Describe {
    Database,
    Table(Name),
}

/// Words that ask for a description.
const ASKS: &[&str] = &["describe", "document"];
/// Words that may stand around them without asking for anything else.
const AROUND: &[&str] = &[
    "please", "can", "could", "you", "for", "me", "us", "the", "this", "that", "my", "our", "a",
    "and", "of", "in", "it", "its", "to", "all", "every", "each", "whole", "entire", "full",
    "again", "now", "what", "is", "are", "means", "mean",
];
/// Words for the database or all that is in it.
const WHOLE: &[&str] = &["database", "db", "everything", "schemas", "tables"];
/// Words for what is in one table, or in all of them.
const INSIDE: &[&str] = &["columns", "column", "codes", "table"];

/// What `message` asks to have described, if it asks for that and nothing
/// else. The database is called any of `names`. A table's columns are
/// described; "describe orders" alone is an overview of its rows.
#[must_use]
pub fn asks_to_describe(message: &str, names: &[&str], catalog: &Catalog) -> Option<Describe> {
    let lower = message.to_lowercase();
    let said: Vec<&str> = split(&lower).collect();
    let opens = said
        .iter()
        .find(|word| !["please", "can", "could", "you"].contains(*word))?;
    if !ASKS.contains(opens) {
        return None;
    }
    let left: Vec<&str> = said
        .iter()
        .copied()
        .filter(|word| !ASKS.contains(word) && !AROUND.contains(word))
        .collect();
    let is_name = |word: &str| names.iter().any(|name| name.eq_ignore_ascii_case(word));
    let whole = left.iter().any(|word| WHOLE.contains(word));
    let plain = |word: &&str| WHOLE.contains(word) || INSIDE.contains(word);
    if whole && left.iter().all(|word| plain(word) || is_name(word)) {
        return Some(Describe::Database);
    }
    let mut others = left.iter().filter(|word| !plain(word));
    let called = others.next()?;
    let inside = said
        .iter()
        .any(|w| ["columns", "column", "codes"].contains(w));
    if whole || !inside || others.next().is_some() {
        return None;
    }
    let mut tables = catalog
        .tables()
        .iter()
        .filter(|table| is_called(table, called));
    let table = tables.next()?;
    tables
        .next()
        .is_none()
        .then(|| Describe::Table(table.name.clone()))
}

/// Phrases that say how the data is, for every answer after.
const SAYS: &[&str] = &[
    "shouldn't count",
    "should not count",
    "don't count",
    "do not count",
    "doesn't count",
    "does not count",
    "never count",
    "are tests",
    "is a test",
    "are test ",
    "aren't real",
    "are not real",
    "isn't real",
    "is not real",
    "in cents",
    "in pence",
    "means",
    "stands for",
    "stand for",
    "we call",
    "is no longer used",
    "isn't used",
    "is not used",
];
/// Words a question or a request opens with.
const OPENS: &[&str] = &[
    "how", "what", "what's", "which", "who", "whose", "when", "where", "why", "show", "list",
    "give", "find", "get", "count", "compare", "plot", "chart", "draw", "group", "split", "break",
    "is", "are", "do", "does", "did", "can", "could", "would", "should", "will", "explain",
    "write", "tell",
];
/// Words that ask for something wherever they stand.
const WANTS: &[&str] = &[
    "i need",
    "i want",
    "i'd like",
    "i would like",
    "i'm looking for",
    "please give",
    "please show",
    "please return",
    "please include",
    "tell me",
    "give me",
    "show me",
    "let me know",
];
/// Longer than this it is a story, not a fact.
const FACT: usize = 300;

/// Whether `message` says how the data is, rather than asking about it.
#[must_use]
pub fn tells(message: &str) -> bool {
    let lower = message.trim().to_lowercase().replace('’', "'");
    // A question may explain its own words: "… How many are positive?
    // Positive means above 0." One sentence that asks makes it one.
    let asks = |sentence: &str| {
        let first = split(sentence).find(|word| !["please", "now", "then", "and"].contains(word));
        first.is_some_and(|word| OPENS.contains(&word))
    };
    !lower.contains('?')
        && lower.chars().count() <= FACT
        && !lower.split(['.', ';', '\n']).any(asks)
        && !WANTS.iter().any(|wants| lower.contains(wants))
        && SAYS.iter().any(|says| lower.contains(says))
}

/// The table something the person said is about: the one they name, else
/// of those the answer before read (`before`, its SQL) the only one, or
/// the only one with a column they name.
#[must_use]
pub fn told_about<'c>(message: &str, before: &str, catalog: &'c Catalog) -> Option<&'c Table> {
    let (said, before) = (message.to_lowercase(), before.to_lowercase());
    let named = |text: &str| -> Vec<&'c Table> {
        catalog
            .tables()
            .iter()
            .filter(|table| split(text).any(|word| is_called(table, word)))
            .collect()
    };
    let mentioned = named(&said);
    if let [table] = mentioned[..] {
        return Some(table);
    }
    let read = if mentioned.is_empty() {
        named(&before)
    } else {
        mentioned
    };
    if let [table] = read[..] {
        return Some(table);
    }
    let mut with = read.into_iter().filter(|table| {
        split(&said).any(|word| {
            table
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(word))
        })
    });
    with.next().filter(|_| with.next().is_none())
}

/// The words of `text`: names whole, `schema.table` with its dot.
fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '\'')))
        .map(|word| word.trim_matches(['.', '\'']))
        .filter(|word| !word.is_empty())
}

/// Whether `word` names `table`, with its schema or without.
fn is_called(table: &Table, word: &str) -> bool {
    let name = &table.name;
    match word.split_once('.') {
        Some((schema, table)) => {
            name.schema.eq_ignore_ascii_case(schema) && name.table.eq_ignore_ascii_case(table)
        }
        None => name.table.eq_ignore_ascii_case(word),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Column;

    fn shop() -> Catalog {
        let table = |name: &str, columns: &[&str]| {
            let columns = columns.iter().map(|c| Column::new(c, "integer"));
            Table::new(Name::new("sales", name), columns.collect())
        };
        Catalog::new(vec![
            table("orders", &["id", "placed_at"]),
            table("refunds", &["id", "order_id", "status"]),
        ])
    }

    #[test]
    fn only_a_request_for_a_description_starts_one() {
        let shop = shop();
        let asks = |message: &str| asks_to_describe(message, &["orders", "Shop"], &shop);
        for whole in [
            "Describe the orders database and everything in it",
            "describe this database",
            "Please describe everything.",
            "Can you document all the tables?",
            "Describe the shop database again",
        ] {
            assert_eq!(asks(whole), Some(Describe::Database), "{whole}");
        }
        for table in [
            "Describe the columns of refunds",
            "document what each column in sales.refunds means",
        ] {
            let refunds = Describe::Table(Name::new("sales", "refunds"));
            assert_eq!(asks(table), Some(refunds), "{table}");
        }
        for other in [
            "Describe orders",
            "Describe the orders table",
            "Describe the database's slowest queries",
            "Describe everything in the last order",
            "What tables are in the database?",
            "Describe the columns of nowhere",
            "How would you describe this database?",
            "",
        ] {
            assert_eq!(asks(other), None, "{other}");
        }
    }

    #[test]
    fn a_statement_is_told_from_a_question() {
        for fact in [
            "Status 9 are tests, they shouldn't count",
            "Status 9 are tests, they shouldn’t count",
            "amount is in cents",
            "No, status 3 means sent back",
        ] {
            assert!(tells(fact), "{fact}");
        }
        for other in [
            "What does status 9 mean",
            "Show refunds that don't count",
            "Status 9 are tests, right?",
            "Now by month",
            "Leave out Germany",
            "",
            // Kept as a fact, and never answered.
            "I'd like to know how many patients have a positive RNP. A positive RNP means it is above 0.",
            "Positive means above 0. Count the positive ones.",
        ] {
            assert!(!tells(other), "{other}");
        }
    }

    #[test]
    fn what_is_said_finds_its_table() {
        let shop = shop();
        let about = |message, before| told_about(message, before, &shop).map(|t| &*t.name.table);
        let joined =
            "SELECT count(*) FROM sales.refunds r JOIN sales.orders o ON o.id = r.order_id";
        assert_eq!(about("Status 9 are tests", joined), Some("refunds"));
        assert_eq!(
            about("Orders before May don't count", joined),
            Some("orders")
        );
        assert_eq!(
            about("Those are tests", "SELECT 1 FROM sales.orders"),
            Some("orders")
        );
        assert_eq!(about("Those are tests", joined), None);
        assert_eq!(about("Those are tests", ""), None);
    }
}
