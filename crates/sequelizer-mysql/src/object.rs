//! One view, function, trigger, index, event or sequence, for its page.

use sequelizer_engine::{
    Calls, Dependency, EventDetails, FunctionDetails, IndexDetails, ObjectDetails, ObjectKind,
    SearchPath, SequenceInfo, TriggerDetails, ViewColumn, ViewDetails, Volatility,
};
use sequelizer_engine::{Dialect, Engine};
use sequelizer_sql::{TokenKind, tokens};

use crate::catalog::{FROM_PARAMETERS, PARAMETERS, SCHEDULE, signature};
use crate::keys::{INDEXES, TRIGGERS, listed, plain_type, trigger};
use crate::line::Row;
use crate::lists::{number, owned, text};
use crate::sql::{literal, name};
use crate::{MAIN, MySql, Result};

/// The tables and views a view's kept definition names: the server writes
/// each with its database, `` `shop`.`orders` ``. One of another database
/// keeps it.
pub fn reads(definition: &str, database: &str) -> Vec<Box<str>> {
    let quoted: Vec<(usize, usize, String)> = tokens(Dialect::MySql, definition)
        .filter(|token| token.kind == TokenKind::QuotedIdentifier)
        .filter_map(|token| {
            let said = definition.get(token.range.start + 1..token.range.end - 1)?;
            Some((token.range.start, token.range.end, said.replace("``", "`")))
        })
        .collect();
    let mut found: Vec<Box<str>> = Vec::new();
    let joined = |a: &(usize, usize, String), b: &(usize, usize, String)| {
        b.0 == a.1 + 1 && definition.as_bytes().get(a.1) == Some(&b'.')
    };
    for (at, pair) in quoted.windows(2).enumerate() {
        let [a, b] = pair else { continue };
        let before = at.checked_sub(1).and_then(|at| quoted.get(at));
        // `o`.`id` is a column; only a table is said after FROM, JOIN or a
        // comma, so whatever begins with a database is taken for one.
        if !joined(a, b) || before.is_some_and(|before| joined(before, a)) {
            continue;
        }
        let is_table = {
            let ahead = definition.get(..a.0).unwrap_or_default().trim_end();
            let ahead = ahead.trim_end_matches('(').trim_end();
            let last = ahead.rsplit([' ', '(', '\n']).next().unwrap_or_default();
            matches!(
                last.to_ascii_lowercase().as_str(),
                "from" | "join" | "straight_join" | ","
            ) || ahead.ends_with(',') && a.2.eq_ignore_ascii_case(database)
        };
        if !is_table {
            continue;
        }
        let said: Box<str> = if a.2.eq_ignore_ascii_case(database) {
            b.2.as_str().into()
        } else {
            format!("{}.{}", a.2, b.2).into()
        };
        if !found.contains(&said) {
            found.push(said);
        }
    }
    found
}

/// The query a `CREATE VIEW` was made with.
fn body_of(statement: &str) -> &str {
    let mut words = tokens(Dialect::MySql, statement).filter(|token| {
        token.kind == TokenKind::Keyword
            && statement
                .get(token.range.clone())
                .is_some_and(|word| word.eq_ignore_ascii_case("AS"))
    });
    words
        .next()
        .and_then(|word| statement.get(word.range.end..))
        .map_or(statement, str::trim_start)
}

/// A statement without who made it: `` DEFINER=`root`@`localhost` ``.
/// Another person's login need not have that name, and may not say it.
pub fn without_definer(statement: &str) -> String {
    let Some(start) = statement.find("DEFINER=") else {
        return statement.to_owned();
    };
    // It is the statement's own only before what is made is named.
    let is_early = statement
        .get(..start)
        .is_some_and(|before| before.len() < 80 && !before.contains('`'));
    let end = statement.get(start..).and_then(|rest| {
        let mut quoted = false;
        rest.char_indices()
            .find(|(_, c)| {
                quoted ^= *c == '`';
                *c == ' ' && !quoted
            })
            .map(|(at, _)| start + at + 1)
    });
    match end.filter(|_| is_early) {
        Some(end) => [statement.get(..start), statement.get(end..)]
            .into_iter()
            .flatten()
            .collect(),
        None => statement.to_owned(),
    }
}

/// A figure for each index: its table, its name, and what was counted.
pub type Figures = Vec<(Box<str>, Box<str>, u64)>;

impl MySql {
    /// `SHOW CREATE …`, whose statement is the first column that is one.
    pub(crate) fn made(&self, what: &str, called: &str) -> Result<Option<Box<str>>> {
        let rows = self.if_allowed(&format!("SHOW CREATE {what} {}", name(called)))?;
        Ok(rows.first().and_then(|row| {
            row.iter()
                .skip(1)
                .flatten()
                .find(|cell| cell.starts_with("CREATE"))
                // What was read is let go of.
                .cloned()
        }))
    }

    /// A view, function, trigger, index, event or sequence. `None` when it
    /// is gone.
    pub fn object(
        &self,
        _schema: &str,
        object: &str,
        kind: ObjectKind,
    ) -> Result<Option<ObjectDetails>> {
        match kind {
            ObjectKind::View => self.view(object),
            ObjectKind::Function => self.function(object),
            ObjectKind::Trigger => self.trigger(object),
            ObjectKind::Index => self.index(object),
            ObjectKind::Event => self.event(object),
            ObjectKind::Sequence => self.sequences(),
            _ => Ok(None),
        }
    }

    /// The views that read `table`.
    pub(crate) fn used_by(&self, table: &str) -> Result<Vec<Dependency>> {
        let whole = format!("{}.{}", name(&self.database), name(table));
        let rows = self.side.rows(&format!(
            "SELECT TABLE_NAME FROM information_schema.VIEWS WHERE TABLE_SCHEMA = DATABASE() \
             AND INSTR(VIEW_DEFINITION, {}) > 0 ORDER BY 1",
            literal(&whole)
        ))?;
        Ok(rows
            .iter()
            .map(|row| Dependency {
                kind: "view".into(),
                name: text(row, 0).into(),
                via: "".into(),
            })
            .collect())
    }

    fn view(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let rows = self.side.rows(&format!(
            "SELECT DEFINER, VIEW_DEFINITION FROM information_schema.VIEWS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = {}",
            literal(called)
        ))?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let kept = text(row, 1);
        // Said without its own database, where the login may see it so.
        let made = self.made("VIEW", called)?;
        let definition = made.as_deref().map_or(kept, body_of);
        Ok(Some(ObjectDetails::View(ViewDetails {
            owner: text(row, 0).into(),
            comment: None,
            definition: definition.into(),
            columns: self
                .columns(MAIN, called)?
                .into_iter()
                .map(|column| ViewColumn {
                    name: column.name,
                    type_name: column.type_name,
                    comment: None,
                })
                .collect(),
            reads: reads(kept, &self.database),
            used_by: self.used_by(called)?,
            runs_as_owner: None,
            exposes: Vec::new(),
        })))
    }

    fn function(&self, called: &str) -> Result<Option<ObjectDetails>> {
        // By its name and what it takes, as it is listed.
        let rows = self.side.rows(&format!(
            "SELECT ROUTINE_NAME, ROUTINE_TYPE, DTD_IDENTIFIER, IS_DETERMINISTIC, \
             SQL_DATA_ACCESS, SECURITY_TYPE, DEFINER, ROUTINE_COMMENT, ROUTINE_BODY \
             FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE() \
             AND (ROUTINE_NAME = {0} OR LEFT({0}, CHAR_LENGTH(ROUTINE_NAME) + 1) \
               = CONCAT(ROUTINE_NAME, '(')) \
             ORDER BY CHAR_LENGTH(ROUTINE_NAME) DESC, ROUTINE_TYPE",
            literal(called)
        ))?;
        let parameters = self.side.rows(&format!(
            "SELECT {} {FROM_PARAMETERS}",
            PARAMETERS.join(", ")
        ))?;
        let signed = |row: &Row| signature(text(row, 0), text(row, 1), &parameters);
        let Some(row) = rows
            .iter()
            .find(|row| signed(row) == called)
            .or_else(|| rows.first())
        else {
            return Ok(None);
        };
        let kind = text(row, 1);
        let body = match text(row, 8) {
            "" | "SQL" => "sql",
            other => other,
        };
        Ok(Some(ObjectDetails::Function(FunctionDetails {
            signature: signed(row).into(),
            kind: kind.to_lowercase().into(),
            language: body.into(),
            volatility: match (text(row, 3), text(row, 4)) {
                ("YES", _) => Volatility::Immutable,
                (_, "READS SQL DATA" | "NO SQL") => Volatility::Stable,
                _ => Volatility::Volatile,
            },
            security_definer: text(row, 5) == "DEFINER",
            returns: owned(row, 2)
                .filter(|_| kind == "FUNCTION")
                .map(|gives| plain_type(&gives)),
            owner: text(row, 6).into(),
            owner_superuser: false,
            comment: owned(row, 7).filter(|comment| !comment.is_empty()),
            source: self
                .made(kind, text(row, 0))?
                .map(|made| without_definer(&made).into()),
            public_execute: false,
            executable_by: None,
            search_path: SearchPath::Own,
            calls: Calls::Unknown,
        })))
    }

    fn trigger(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let rows = self.side.rows(&format!(
            "SELECT {} FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE() \
             AND CONCAT(TRIGGER_NAME, ' on ', EVENT_OBJECT_TABLE) = {}",
            TRIGGERS.join(", "),
            literal(called)
        ))?;
        Ok(rows.first().map(|row| {
            ObjectDetails::Trigger(TriggerDetails {
                trigger: trigger(row),
                on: text(row, 3).into(),
                on_kind: ObjectKind::Table,
                comment: None,
                runs: None,
            })
        }))
    }

    /// The columns [`listed`] reads, as this server has them.
    pub(crate) fn index_columns(&self) -> Vec<&'static str> {
        INDEXES
            .into_iter()
            .map(|column| match column {
                "EXPRESSION" if self.engine == Engine::MariaDb => "NULL",
                column => column,
            })
            .collect()
    }

    fn index(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let rows = self.side.rows(&format!(
            "SELECT {}, TABLE_NAME, INDEX_COMMENT FROM information_schema.STATISTICS \
             WHERE TABLE_SCHEMA = DATABASE() \
             AND CONCAT(INDEX_NAME, ' on ', TABLE_NAME) = {}",
            self.index_columns().join(", "),
            literal(called)
        ))?;
        let Some((on, comment)) = rows
            .first()
            .map(|row| (text(row, 9).into(), owned(row, 10)))
        else {
            return Ok(None);
        };
        let on: Box<str> = on;
        let Some(found) = listed(rows).pop() else {
            return Ok(None);
        };
        let mut index = found.index(&on);
        let sizes = self.index_sizes(Some(&on))?;
        let reads = self.index_reads(Some(&on))?;
        let of = |all: &[(Box<str>, Box<str>, u64)]| {
            let same = |(_, name, _): &&(Box<str>, Box<str>, u64)| *name == index.name;
            all.iter().find(same).map(|(_, _, figure)| *figure)
        };
        let (bytes, scans) = (of(&sizes).unwrap_or(0), of(&reads));
        index.bytes = bytes;
        index.scans = scans;
        Ok(Some(ObjectDetails::Index(IndexDetails {
            index,
            on,
            on_kind: ObjectKind::Table,
            comment: comment.filter(|comment| !comment.is_empty()),
        })))
    }

    /// Each index's table, name and size in bytes, of one table or all;
    /// nothing where the login may not look.
    pub(crate) fn index_sizes(&self, table: Option<&str>) -> Result<Figures> {
        let only = table.map_or_else(String::new, |t| format!(" AND table_name = {}", literal(t)));
        let rows = self.if_allowed(&format!(
            "SELECT table_name, index_name, SUM(stat_value) * @@innodb_page_size \
             FROM mysql.innodb_index_stats \
             WHERE database_name = DATABASE() AND stat_name = 'size'{only} \
             GROUP BY table_name, index_name"
        ))?;
        Ok(figures(&rows))
    }

    /// How often each was read since the server started, likewise.
    pub(crate) fn index_reads(&self, table: Option<&str>) -> Result<Figures> {
        let only = table.map_or_else(String::new, |t| {
            format!(" AND OBJECT_NAME = {}", literal(t))
        });
        let rows = self.if_allowed(&format!(
            "SELECT OBJECT_NAME, INDEX_NAME, COUNT_READ \
             FROM performance_schema.table_io_waits_summary_by_index_usage \
             WHERE OBJECT_SCHEMA = DATABASE() AND INDEX_NAME IS NOT NULL{only}"
        ))?;
        Ok(figures(&rows))
    }

    fn event(&self, called: &str) -> Result<Option<ObjectDetails>> {
        let rows = self.side.rows(&format!(
            "SELECT DEFINER, EVENT_COMMENT, {SCHEDULE}, STARTS, ENDS, STATUS, \
             @@GLOBAL.event_scheduler, LAST_EXECUTED FROM information_schema.EVENTS \
             WHERE EVENT_SCHEMA = DATABASE() AND EVENT_NAME = {}",
            literal(called)
        ))?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let from = owned(row, 3).map_or_else(String::new, |at| format!(", from {at}"));
        let until = owned(row, 4).map_or_else(String::new, |at| format!(", until {at}"));
        Ok(Some(ObjectDetails::Event(EventDetails {
            owner: text(row, 0).into(),
            comment: owned(row, 1).filter(|comment| !comment.is_empty()),
            schedule: format!("{}{from}{until}", text(row, 2)).into(),
            enabled: text(row, 5) == "ENABLED",
            scheduler: matches!(text(row, 6), "ON" | "1"),
            last_run: owned(row, 7),
            statement: self
                .made("EVENT", called)?
                .map_or_default(|made| without_definer(&made).into()),
        })))
    }

    fn sequences(&self) -> Result<Option<ObjectDetails>> {
        let named = self.side.rows(
            "SELECT TABLE_NAME FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'SEQUENCE' ORDER BY 1",
        )?;
        if named.is_empty() {
            return Ok(None);
        }
        let each: Vec<String> = named
            .iter()
            .map(|row| {
                format!(
                    "SELECT {}, next_not_cached_value, start_value, maximum_value, increment \
                     FROM {}",
                    literal(text(row, 0)),
                    name(text(row, 0))
                )
            })
            .collect();
        let rows = self.side.rows(&each.join(" UNION ALL "))?;
        let sequences = rows
            .iter()
            .map(|row| {
                let (next, start, increment) = (
                    number::<i64>(row, 1).unwrap_or(0),
                    number::<i64>(row, 2).unwrap_or(0),
                    number::<i64>(row, 4).unwrap_or(1),
                );
                SequenceInfo {
                    name: text(row, 0).into(),
                    column: None,
                    identity: false,
                    type_name: "bigint".into(),
                    // Those handed to a session at once count as given.
                    last_value: (next != start).then(|| next.saturating_sub(increment)),
                    limit: number(row, 3).unwrap_or(i64::MAX),
                    increment,
                }
            })
            .collect();
        Ok(Some(ObjectDetails::Sequences(sequences)))
    }
}

fn figures(rows: &[Row]) -> Vec<(Box<str>, Box<str>, u64)> {
    rows.iter()
        .filter_map(|row| Some((owned(row, 0)?, owned(row, 1)?, number(row, 2)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_view_reads_is_in_its_definition() {
        let of = |sql| {
            reads(sql, "shop")
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            of(
                "select `o`.`id` AS `id` from (`shop`.`orders` `o` join `shop`.`customers` `c` \
                on(`c`.`id` = `o`.`customer_id`)) where `o`.`id` in (select `crm`.`people`.`id` \
                from `crm`.`people`)"
            ),
            ["orders", "customers", "crm.people"]
        );
        assert_eq!(
            of("select `shop`.`id` AS `id` from `shop`.`t` `shop`"),
            ["t"]
        );
        assert_eq!(of("select 'from `shop`.`x`' AS `a`"), [""; 0]);
    }

    #[test]
    fn who_made_a_thing_is_left_out() {
        let made = "CREATE DEFINER=`a b`@`%` FUNCTION `f`() RETURNS int\nRETURN 'DEFINER=x y'";
        assert_eq!(
            without_definer(made),
            "CREATE FUNCTION `f`() RETURNS int\nRETURN 'DEFINER=x y'"
        );
        let none = "CREATE FUNCTION `f`() RETURNS int\nRETURN 'DEFINER=x y'";
        assert_eq!(without_definer(none), none);
        assert_eq!(
            body_of("CREATE ALGORITHM=UNDEFINED VIEW `as` AS select 1 AS `a`"),
            "select 1 AS `a`"
        );
    }
}
