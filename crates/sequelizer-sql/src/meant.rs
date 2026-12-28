//! The table a statement most likely meant, where the server knows none by
//! the name it used: `ordrs` for `orders`, or one left without its schema.

use std::ops::Range;

use sequelizer_context::{Catalog, Table};

use crate::blanks::with_blanks;
use crate::complete::{path_in, quote_name_in};
use crate::scope::Sig;
use crate::{Dialect, TokenKind};

/// A name to put in place of another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meant {
    /// Where the wrong name is, its schema with it.
    pub range: Range<usize>,
    /// The right one, as `sql` must see it written.
    pub name: String,
}

/// The one table or view of `catalog` nearest to the name in `sql` that the
/// server's `message` says isn't there; `None` where none is near, or
/// several are as near.
#[must_use]
pub fn meant(
    dialect: Dialect,
    sql: &str,
    message: &str,
    catalog: &Catalog,
    search_path: &[&str],
) -> Option<Meant> {
    let message = message.to_lowercase();
    if !["not exist", "n't exist", "no such table", "unknown table"]
        .iter()
        .any(|words| message.contains(words))
    {
        return None;
    }
    let sigs = with_blanks(dialect, sql);
    let (schema, wrong) =
        (0..sigs.len())
            .filter_map(|at| table_at(&sigs, at))
            .find(|(schema, table)| {
                says(&message, &table.name.to_lowercase())
                    && !found(catalog, schema.map(|s| &*s.name), &table.name, search_path)
            })?;
    let typed = wrong.name.to_lowercase();
    // Three letters or fewer are near to too much.
    let most = match typed.chars().count() {
        0..=3 => 0,
        4..=5 => 1,
        _ => 2,
    };
    let near: Vec<(usize, &Table)> = catalog
        .readable()
        .map(|table| (apart(&typed, &table.name.table.to_lowercase()), table))
        .filter(|(apart, _)| *apart <= most)
        .collect();
    let least = near.iter().map(|(apart, _)| *apart).min()?;
    let mut nearest = near.iter().filter(|(apart, _)| *apart == least);
    let (Some((_, table)), None) = (nearest.next(), nearest.next()) else {
        return None;
    };
    let seen = search_path.contains(&&*table.name.schema);
    let name = if schema.is_none() && seen {
        quote_name_in(dialect, &table.name.table).into_owned()
    } else {
        path_in(dialect, &table.name)
    };
    let start = schema.map_or(wrong.range.start, |schema| schema.range.start);
    Some(Meant {
        range: start..wrong.range.end,
        name,
    })
}

/// The table named after the word at `at`, with its schema, where that
/// word is one a table comes after.
fn table_at<'s, 'a>(sigs: &'s [Sig<'a>], at: usize) -> Option<(Option<&'s Sig<'a>>, &'s Sig<'a>)> {
    let before = sigs.get(at)?;
    if !["from", "join", "into", "update", "table"]
        .iter()
        .any(|word| before.is_kw(word))
    {
        return None;
    }
    let is_name = |sig: &&Sig<'_>| {
        matches!(
            sig.kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
        )
    };
    let first = sigs.get(at + 1).filter(is_name)?;
    let dotted = sigs.get(at + 2).is_some_and(|sig| sig.text == ".");
    match sigs.get(at + 3).filter(is_name) {
        Some(table) if dotted => Some((Some(first), table)),
        _ => Some((None, first)),
    }
}

fn found(catalog: &Catalog, schema: Option<&str>, table: &str, search_path: &[&str]) -> bool {
    match schema {
        Some(schema) => catalog.exact(schema, table).is_some(),
        None => search_path
            .iter()
            .any(|schema| catalog.exact(schema, table).is_some()),
    }
}

/// Whether `message` has `name` as a word of its own.
fn says(message: &str, name: &str) -> bool {
    let within = |c: char| c.is_alphanumeric() || c == '_';
    message.match_indices(name).any(|(at, _)| {
        let before = message.get(..at).and_then(|text| text.chars().next_back());
        let after = message
            .get(at + name.len()..)
            .and_then(|text| text.chars().next());
        !before.is_some_and(within) && !after.is_some_and(within)
    })
}

/// How many letters to put in, take out, change or swap with the next to
/// make one of the other.
fn apart(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let first: Vec<usize> = (0..=b.len()).collect();
    let (last, ..) = a.chars().enumerate().fold(
        (first, Vec::new(), None),
        |(above, higher, before): (Vec<usize>, Vec<usize>, Option<char>), (i, letter)| {
            let mut row = Vec::with_capacity(above.len());
            row.push(i + 1);
            for (j, other) in b.iter().enumerate() {
                let of = |row: &[usize], at: usize| row.get(at).copied().unwrap_or(usize::MAX - 1);
                let changed = of(&above, j) + usize::from(letter != *other);
                let one = changed.min(of(&above, j + 1) + 1).min(of(&row, j) + 1);
                let earlier = j.checked_sub(1);
                let swapped = earlier
                    .filter(|at| b.get(*at) == Some(&letter) && before == Some(*other))
                    .map_or(usize::MAX, |at| of(&higher, at) + 1);
                row.push(one.min(swapped));
            }
            (row, above, Some(letter))
        },
    );
    last.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use sequelizer_context::Name;

    use super::*;

    fn catalog(names: &[(&str, &str)]) -> Catalog {
        Catalog::new(
            names
                .iter()
                .map(|(schema, table)| Table::new(Name::new(schema, table), Vec::new()))
                .collect(),
        )
    }

    /// `sql` put right, as the button would.
    fn right(sql: &str, message: &str) -> Option<String> {
        let shop = catalog(&[
            ("public", "orders"),
            ("public", "order_lines"),
            ("public", "customers"),
            ("public", "Mixed"),
            ("public", "log_a"),
            ("public", "log_b"),
            ("audit", "events"),
        ]);
        let meant = meant(Dialect::Postgres, sql, message, &shop, &["public"])?;
        let mut sql = sql.to_owned();
        sql.replace_range(meant.range, &meant.name);
        Some(sql)
    }

    #[test]
    fn the_nearest_table_is_offered() {
        for (sql, message, put_right) in [
            (
                "select * from ordrs where id = 1",
                r#"relation "ordrs" does not exist"#,
                "select * from orders where id = 1",
            ),
            // Two letters the wrong way round, in a server's other words.
            (
                "select * from orders o join cusotmers c on true",
                "Table 'shop.cusotmers' doesn't exist",
                "select * from orders o join customers c on true",
            ),
            (
                "update public.order_line set n = 1",
                "no such table: public.order_line",
                "update public.order_lines set n = 1",
            ),
            // There, but in a schema that must be said.
            (
                "select * from events",
                r#"relation "events" does not exist"#,
                "select * from audit.events",
            ),
            (
                "select * from mixed",
                r#"relation "mixed" does not exist"#,
                r#"select * from "Mixed""#,
            ),
        ] {
            assert_eq!(right(sql, message).as_deref(), Some(put_right), "{sql}");
        }
    }

    #[test]
    fn nothing_is_offered_on_a_guess() {
        for (sql, message) in [
            (
                "select * from invoices",
                r#"relation "invoices" does not exist"#,
            ),
            // Two as near as each other.
            ("select * from log_c", r#"relation "log_c" does not exist"#),
            // The table is there: it is the column that isn't.
            (
                "select ordrs from orders",
                r#"column "ordrs" does not exist"#,
            ),
            ("select * from ordrs", "syntax error at or near \"ordrs\""),
            ("", "does not exist"),
        ] {
            assert_eq!(right(sql, message), None, "{sql}");
        }
    }
}
