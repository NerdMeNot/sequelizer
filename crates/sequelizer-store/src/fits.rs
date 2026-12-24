//! Whether what is known of a database fits each of its environments
//! (`sequelizer_context::fits`): the servers' own statistics on the
//! columns compared, read at most once a day, and what a person said of
//! each line that differs. Only on this Mac.

use std::collections::BTreeMap;
use std::time::SystemTime;

use rusqlite::params;
use sequelizer_context::Name;
use sequelizer_context::facts::{self, Facts};
use sequelizer_context::fits::{Choice, Choices, ColumnStat, Everywhere, Stats};

use crate::{Result, Scope, Store, seconds, time};

/// A choice as it is kept: its name, and what the line is instead.
fn written(choice: &Choice) -> (&'static str, String) {
    match choice {
        Choice::Asked => ("asked", String::new()),
        Choice::Same => ("same", String::new()),
        Choice::Later => ("later", String::new()),
        Choice::Here(instead) => ("here", instead.to_yaml()),
        Choice::NotPersonal => ("not-personal", String::new()),
    }
}

/// `None` for one this build doesn't know, or can't read: it is asked
/// again rather than guessed.
fn read(choice: &str, instead: &str) -> Option<Choice> {
    Some(match choice {
        "asked" => Choice::Asked,
        "same" => Choice::Same,
        "later" => Choice::Later,
        "not-personal" => Choice::NotPersonal,
        "here" if instead.trim().is_empty() => Choice::Here(Box::<Facts>::default()),
        "here" => Choice::Here(Box::new(facts::read_table(instead).ok()?)),
        _ => return None,
    })
}

impl Store {
    /// Keeps what `environment`'s server says of the columns compared, in
    /// place of all kept for it before.
    pub fn keep_column_stats(
        &mut self,
        scope: Scope<'_>,
        environment: i64,
        tables: &BTreeMap<Name, Stats>,
        at: SystemTime,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM column_stat WHERE connection = ?1 AND database = ?2 AND environment = ?3",
            params![scope.connection, scope.database, environment],
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO column_stat
                   (connection, database, environment, schema, tbl, col, type_name, was_read,
                    n_distinct, nulls, low, middle, high, decimals, common, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?;
            for (name, columns) in tables {
                for (column, stat) in columns {
                    // A share, a tab, the value: a line each.
                    let common: Vec<String> = stat
                        .common
                        .iter()
                        .map(|(value, share)| {
                            format!("{share}\t{}", value.replace(['\n', '\r'], " "))
                        })
                        .collect();
                    insert.execute(params![
                        scope.connection,
                        scope.database,
                        environment,
                        &*name.schema,
                        &*name.table,
                        &**column,
                        &*stat.type_name,
                        stat.read,
                        stat.distinct,
                        stat.nulls,
                        stat.low,
                        stat.middle,
                        stat.high,
                        stat.decimals,
                        common.join("\n"),
                        seconds(at),
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// What each environment's server said, and when each was read.
    pub fn column_stats(
        &self,
        scope: Scope<'_>,
    ) -> Result<(Everywhere, BTreeMap<i64, SystemTime>)> {
        let mut statement = self.db.prepare(
            "SELECT environment, schema, tbl, col, type_name, was_read, n_distinct, nulls,
                    low, middle, high, decimals, common, at
             FROM column_stat WHERE connection = ?1 AND database = ?2",
        )?;
        let rows = statement.query_map(params![scope.connection, scope.database], |r| {
            let common: String = r.get(12)?;
            let stat = ColumnStat {
                type_name: r.get::<_, String>(4)?.into(),
                read: r.get(5)?,
                distinct: r.get(6)?,
                nulls: r.get(7)?,
                low: r.get(8)?,
                middle: r.get(9)?,
                high: r.get(10)?,
                decimals: r.get(11)?,
                common: common
                    .lines()
                    .filter_map(|line| {
                        let (share, value) = line.split_once('\t')?;
                        Some((value.into(), share.parse().ok()?))
                    })
                    .collect(),
            };
            Ok((
                r.get::<_, i64>(0)?,
                Name::new(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?),
                Box::<str>::from(r.get::<_, String>(3)?),
                stat,
                r.get::<_, i64>(13)?,
            ))
        })?;
        let mut everywhere = Everywhere::new();
        let mut read = BTreeMap::new();
        for row in rows {
            let (environment, name, column, stat, at) = row?;
            read.insert(environment, time(at));
            everywhere
                .entry(environment)
                .or_default()
                .entry(name)
                .or_default()
                .insert(column, stat);
        }
        Ok((everywhere, read))
    }

    /// Keeps what a person said of one line of `table` on `environment`.
    pub fn choose_fit(
        &self,
        scope: Scope<'_>,
        environment: i64,
        table: &Name,
        line: &str,
        choice: &Choice,
    ) -> Result<()> {
        let (kind, instead) = written(choice);
        self.db.execute(
            "INSERT OR REPLACE INTO fit_choice
               (connection, database, environment, schema, tbl, line, choice, instead, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                scope.connection,
                scope.database,
                environment,
                &*table.schema,
                &*table.table,
                line,
                kind,
                instead,
                seconds(SystemTime::now()),
            ],
        )?;
        Ok(())
    }

    /// Lets go of what a person said of one line of `table` on
    /// `environment` alone.
    pub fn unchoose_fit(
        &self,
        scope: Scope<'_>,
        environment: i64,
        table: &Name,
        line: &str,
    ) -> Result<()> {
        self.db.execute(
            "DELETE FROM fit_choice WHERE connection = ?1 AND database = ?2 AND environment = ?3
               AND schema = ?4 AND tbl = ?5 AND line = ?6",
            params![
                scope.connection,
                scope.database,
                environment,
                &*table.schema,
                &*table.table,
                line,
            ],
        )?;
        Ok(())
    }

    /// What was said of `table`'s `lines` no longer holds, on any
    /// environment: they say something else now.
    pub fn forget_fits(&mut self, scope: Scope<'_>, table: &Name, lines: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        for line in lines {
            tx.execute(
                "DELETE FROM fit_choice WHERE connection = ?1 AND database = ?2 AND schema = ?3
                   AND tbl = ?4 AND line = ?5",
                params![
                    scope.connection,
                    scope.database,
                    &*table.schema,
                    &*table.table,
                    line
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What a person said of the lines that differ on `environment`.
    pub fn fit_choices(
        &self,
        scope: Scope<'_>,
        environment: i64,
    ) -> Result<BTreeMap<Name, Choices>> {
        let mut statement = self.db.prepare(
            "SELECT schema, tbl, line, choice, instead FROM fit_choice
             WHERE connection = ?1 AND database = ?2 AND environment = ?3",
        )?;
        let rows = statement.query_map(
            params![scope.connection, scope.database, environment],
            |r| {
                Ok((
                    Name::new(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?),
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )?;
        let mut all: BTreeMap<Name, Choices> = BTreeMap::new();
        for row in rows {
            let (name, line, choice, instead) = row?;
            if let Some(choice) = read(&choice, &instead) {
                all.entry(name).or_default().insert(line.into(), choice);
            }
        }
        Ok(all)
    }
}
