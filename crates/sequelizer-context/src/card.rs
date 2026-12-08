//! A table written out for a model: one header line, then its columns.
//!
//! ```text
//! public.orders  ~48.2M rows  -- One row per checkout
//!   id bigint, customer_id bigint -> public.customers(id), status text
//! ```

use std::fmt;

use crate::Table;

/// Writes a [`Table`] as a card. Formatting is done once per table chosen,
/// to measure it against the budget before it is kept.
#[derive(Debug, Clone, Copy)]
pub struct Card<'t>(pub &'t Table);

impl fmt::Display for Card<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = self.0;
        write!(f, "{}", table.name)?;
        if let Some(rows) = table.row_estimate {
            write!(f, "  ~{} rows", Rows(rows))?;
        }
        if let Some(comment) = &table.comment {
            write!(f, "  -- {comment}")?;
        }
        f.write_str("\n ")?;
        for (i, column) in table.columns.iter().enumerate() {
            let sep = if i == 0 { " " } else { ", " };
            write!(f, "{sep}{} {}", column.name, column.type_name)?;
            let single = table.references.iter().find(|r| {
                r.columns.len() == 1 && r.columns.first().is_some_and(|c| **c == *column.name)
            });
            if let Some(reference) = single {
                write!(
                    f,
                    " -> {}({})",
                    reference.target,
                    reference.target_columns.join(", ")
                )?;
            }
            if let Some(comment) = &column.comment {
                write!(f, " /* {comment} */")?;
            }
        }
        f.write_str("\n")?;
        for reference in table.references.iter().filter(|r| r.columns.len() > 1) {
            writeln!(
                f,
                "  ({}) -> {}({})",
                reference.columns.join(", "),
                reference.target,
                reference.target_columns.join(", ")
            )?;
        }
        Ok(())
    }
}

/// A row count in the short form people read: 950, 12k, 48.2M, 1.4B.
#[derive(Debug, Clone, Copy)]
struct Rows(u64);

impl fmt::Display for Rows {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.0;
        let short = |unit: u64, suffix: &str, f: &mut fmt::Formatter<'_>| {
            let tenths = n / (unit / 10);
            if tenths >= 1_000 {
                write!(f, "{}{suffix}", tenths / 10)
            } else {
                write!(f, "{}.{}{suffix}", tenths / 10, tenths % 10)
            }
        };
        match n {
            0..1_000 => write!(f, "{n}"),
            1_000..1_000_000 => write!(f, "{}k", n / 1_000),
            1_000_000..1_000_000_000 => short(1_000_000, "M", f),
            _ => short(1_000_000_000, "B", f),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Name, Reference};

    #[test]
    fn row_counts_read_like_people_say_them() {
        let cases = [
            (0, "0"),
            (950, "950"),
            (12_400, "12k"),
            (3_100_000, "3.1M"),
            (48_200_000, "48.2M"),
            (902_000_000, "902M"),
            (1_400_000_000, "1.4B"),
        ];
        for (n, text) in cases {
            assert_eq!(Rows(n).to_string(), text, "{n}");
        }
    }

    #[test]
    fn a_card_shows_keys_inline_and_comments() {
        let table = Table::new(
            Name::new("public", "orders"),
            vec![
                Column::new("id", "bigint"),
                Column::new("customer_id", "bigint"),
                Column::new("total", "numeric").with_comment("in cents"),
            ],
        )
        .with_comment("One row per checkout")
        .with_rows(48_200_000)
        .with_references(vec![Reference::new(
            &["customer_id"],
            Name::new("public", "customers"),
            &["id"],
        )]);
        assert_eq!(
            Card(&table).to_string(),
            "public.orders  ~48.2M rows  -- One row per checkout\n  id bigint, customer_id bigint -> public.customers(id), total numeric /* in cents */\n"
        );
    }
}
