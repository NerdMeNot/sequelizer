//! Where the database spends its time, as `performance_schema` counts it,
//! for Optimise. `MariaDB` starts with it off.

use sequelizer_engine::health::{Counter, Health, Statement, Statements, Totals};

use crate::lists::{number, text};
use crate::tidy::tidy;
use crate::{MySql, Result};

/// This database's statements, but for those about the server itself.
const OURS: &str = "FROM performance_schema.events_statements_summary_by_digest \
     WHERE SCHEMA_NAME = DATABASE() AND DIGEST IS NOT NULL \
     AND DIGEST_TEXT NOT LIKE '%`information\\_schema`%' \
     AND DIGEST_TEXT NOT LIKE '%`performance\\_schema`%' \
     AND DIGEST_TEXT NOT LIKE '%information\\_schema . %'";

/// The server counts in millionths of a microsecond.
const A_MS: &str = "1000000000";

/// Statements read, most time first.
const LISTED: usize = 1_000;

impl MySql {
    /// The statement statistics, or why there are none.
    pub fn health(&self) -> Result<Health> {
        let probe = self
            .side
            .rows("SELECT @@performance_schema, FLOOR(UNIX_TIMESTAMP())")?;
        let probe = probe.first();
        let at = probe.and_then(|row| number(row, 1)).unwrap_or(0);
        if probe.is_none_or(|row| text(row, 0) != "1") {
            return Ok(Health {
                at,
                statements: Statements::NotLoaded,
            });
        }
        let read = self.side.rows(&format!(
            "SELECT DIGEST, DIGEST_TEXT, COUNT_STAR, SUM_TIMER_WAIT / {A_MS}, \
             SUM_ROWS_SENT + SUM_ROWS_AFFECTED {OURS} ORDER BY SUM_TIMER_WAIT DESC LIMIT {LISTED}"
        ));
        let rows = match read {
            // Only an administrator can let this login see them.
            Err(error) if error.not_allowed() => {
                return Ok(Health {
                    at,
                    statements: Statements::NotCreated { may: false },
                });
            }
            read => read?,
        };
        let sums = self.side.rows(&format!(
            "SELECT COUNT(*), COALESCE(SUM(COUNT_STAR), 0), \
             COALESCE(SUM(SUM_TIMER_WAIT), 0) / {A_MS}, \
             (SELECT FLOOR(UNIX_TIMESTAMP(MIN(FIRST_SEEN))) \
              FROM performance_schema.events_statements_summary_by_digest \
              WHERE FIRST_SEEN > '1971-01-01'), \
             (SELECT IF(COUNT(*) >= @@performance_schema_digests_size, \
                        SUM(IF(DIGEST IS NULL, COUNT_STAR, 0)), 0) \
              FROM performance_schema.events_statements_summary_by_digest) {OURS}"
        ))?;
        let sums = sums.first();
        let statements = rows.iter().filter_map(|row| {
            Some(Statement {
                id: known_by(text(row, 0))?,
                // They are counted for all logins together.
                login: Box::default(),
                query: tidy(text(row, 1)).into(),
                calls: number(row, 2)?,
                total_ms: number(row, 3)?,
                rows: number(row, 4).unwrap_or(0),
            })
        });
        Ok(Health {
            at,
            statements: Statements::Ready(Box::new(Totals {
                reset: sums.and_then(|row| number(row, 3)),
                statements: statements.collect(),
                hidden: Counter::default(),
                all: Counter {
                    count: sums.and_then(|row| number(row, 0)).unwrap_or(0),
                    calls: sums.and_then(|row| number(row, 1)).unwrap_or(0),
                    total_ms: sums.and_then(|row| number(row, 2)).unwrap_or(0.0),
                },
                // Once its list is full, every new statement is counted in
                // one row; MariaDB has a few there before it is, too.
                missed: sums.and_then(|row| number(row, 4)).unwrap_or(0),
            })),
        })
    }
}

/// A digest's first half, as a number: enough to tell a database's
/// statements apart.
fn known_by(digest: &str) -> Option<i64> {
    let first = u64::from_str_radix(digest.get(..16)?, 16).ok()?;
    Some(i64::from_ne_bytes(first.to_ne_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_digest_is_a_number() {
        assert_eq!(known_by("00000000000000ff00000000"), Some(255));
        assert_eq!(known_by("ffffffffffffffff"), Some(-1));
        assert_eq!(known_by("xyz"), None);
    }
}
