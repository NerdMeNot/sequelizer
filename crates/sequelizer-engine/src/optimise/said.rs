//! The findings in words, for any screen that names them.

use super::{Bound, Finding, Hidden, NewIndex, Query, What};

/// `customer_id` as a person says it: "customer".
fn column_said(column: &str) -> String {
    let short = column
        .strip_suffix("_id")
        .or_else(|| column.strip_suffix("_at"))
        .filter(|short| !short.is_empty());
    short.unwrap_or(column).replace('_', " ")
}

fn listed(words: &[String]) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// A duration as one figure: "0.4 ms", "31 ms", "2.1 s", "46 min",
/// "1 h 26 min".
#[must_use]
pub fn time_said(ms: f64) -> String {
    let ms = ms.max(0.);
    if ms < 0.095 {
        "under 0.1 ms".to_owned()
    } else if ms < 9.95 {
        format!("{ms:.1} ms")
    } else if ms < 999.5 {
        format!("{ms:.0} ms")
    } else if ms < 9_950. {
        format!("{:.1} s", ms / 1_000.)
    } else if ms < 59_500. {
        format!("{:.0} s", ms / 1_000.)
    } else {
        let minutes = (ms / 60_000.).round();
        if minutes < 60. {
            return format!("{minutes:.0} min");
        }
        let hours = (minutes / 60.).floor();
        let rest = hours.mul_add(-60., minutes);
        if rest < 1. {
            format!("{hours:.0} h")
        } else {
            format!("{hours:.0} h {rest:.0} min")
        }
    }
}

/// The time the statistics cover: "7 days", "5 hours".
#[must_use]
pub fn span_said(secs: f64) -> String {
    let (count, one, many) = if secs >= 1.5 * super::DAY_SECS {
        (secs / super::DAY_SECS, "day", "days")
    } else {
        (secs / 3_600., "hour", "hours")
    };
    let count = count.round().max(1.);
    if count < 1.5 {
        format!("1 {one}")
    } else {
        format!("{count:.0} {many}")
    }
}

impl Query {
    /// What it is about, in a few words: "orders by customer".
    #[must_use]
    pub fn about(&self) -> String {
        let costliest = self.scans.iter().max_by(|a, b| a.cost.total_cmp(&b.cost));
        let Some(scan) = costliest else {
            return self
                .sql
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
        };
        let table = scan.table.replace('_', " ");
        let by: Option<&Bound> = scan.equals.first().or_else(|| scan.ranges.first());
        let hidden: Option<&Hidden> = scan.hidden.first();
        match by.map(|b| &b.column).or_else(|| hidden.map(|h| &h.column)) {
            Some(column) => format!("{table} by {}", column_said(column)),
            None => table,
        }
    }
}

impl NewIndex {
    fn by(&self) -> String {
        let named: Vec<String> = self
            .columns
            .iter()
            .take(self.equals.max(1))
            .map(|c| column_said(&c.column))
            .collect();
        listed(&named)
    }
}

impl Finding {
    /// The table as a person says it: "order items".
    #[must_use]
    pub fn table_said(&self) -> String {
        self.table.replace('_', " ")
    }

    /// What to do: "Index orders by customer".
    #[must_use]
    pub fn title(&self) -> String {
        let table = self.table_said();
        match &self.what {
            What::Index(index) => format!("Index {table} by {}", index.by()),
            What::Hidden { hidden, .. } => {
                format!(
                    "{} by {} can\u{2019}t use its index",
                    capital(&table),
                    column_said(&hidden.column)
                )
            }
            What::Drop { indexes, .. } if indexes.len() == 1 => {
                format!("Drop an index {table} never uses")
            }
            What::Drop { indexes, .. } => {
                format!("Drop {} indexes {table} never uses", indexes.len())
            }
            What::Vacuum { .. } => format!("Vacuum {table}"),
        }
    }

    /// Why, in one line.
    #[must_use]
    pub fn why(&self) -> String {
        match &self.what {
            What::Index(index) => {
                let more = match index.helped.len() {
                    0 | 1 => String::new(),
                    2 => " 1 more query gains too.".to_owned(),
                    n => format!(" {} more queries gain too.", n - 1),
                };
                format!("The whole table is read each time.{more}")
            }
            What::Hidden { hidden, .. } => format!(
                "{} hides {} from it",
                function_said(&hidden.expression),
                hidden.column
            ),
            What::Drop { days, .. } => format!(
                "Not read once in {}, and written on every change",
                span_said(days * super::DAY_SECS)
            ),
            What::Vacuum { share, .. } => format!("{share:.0}% of it is dead rows"),
        }
    }

    /// The same for someone who has a minute: what the server does now,
    /// and what would change.
    #[must_use]
    pub fn explained(&self) -> String {
        let table = self.table_said();
        match &self.what {
            What::Index(index) => {
                let then = index.columns.get(index.equals.max(1));
                let sorted = then.map_or_else(String::new, |c| {
                    let date = ["_at", "_on", "date"].iter().any(|e| c.column.ends_with(e));
                    match (date, c.descending) {
                        (true, true) => ", newest first,".to_owned(),
                        (true, false) => ", oldest first,".to_owned(),
                        (false, _) => format!(", then {},", column_said(&c.column)),
                    }
                });
                format!(
                    "The server reads every row of {table} to find a few of them. An index \
                     sorted by {}{sorted} takes it straight to those.",
                    index.by()
                )
            }
            What::Hidden { hidden, .. } => format!(
                "{} is worked out for every row of {table} before it is compared, so the index \
                 on {} can\u{2019}t be used. Comparing the column itself with a start and an \
                 end asks for the same rows.",
                hidden.expression, hidden.column
            ),
            What::Drop { .. } => format!(
                "Every change to {table} writes these as well, and nothing has read them. A \
                 replica counts its own reads: look there too if one answers queries."
            ),
            What::Vacuum { by_itself_at, .. } => {
                let by_itself = by_itself_at.map_or_else(String::new, |at| {
                    format!(" The server would start by itself at {at:.0}%.")
                });
                format!(
                    "Rows changed or deleted still take their place in {table}, and every read \
                     goes past them. A vacuum frees the space and blocks nobody.{by_itself}"
                )
            }
        }
    }
}

/// `to_char(placed_at, 'YYYY-MM'::text)` as `to_char(placed_at)`.
fn function_said(expression: &str) -> String {
    match expression.split_once(',') {
        Some((short, _)) if expression.ends_with(')') => format!("{short})"),
        _ => expression.to_owned(),
    }
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
