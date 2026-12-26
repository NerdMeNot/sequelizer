//! The lake the assistant's golden questions are asked of
//! (`scripts/eval/ask.py --lake`): the demo database's own rows, so the
//! same golden SQL holds for both.
//!
//! ```sh
//! demo_lake make <file> <libpq words>   # a new lake, from that database
//! demo_lake rows <file>                 # runs the SQL on its input
//! ```
//!
//! `rows` answers as `psql -AtF '<tab>'` does, in UTC.
#![expect(
    clippy::print_stdout,
    reason = "what it is for is to print rows for a script"
)]

use std::io::Read as _;

use duckdb::Connection;
use sequelizer_lake::{literal, name};

type Failed = Box<dyn std::error::Error>;

fn main() -> Result<(), Failed> {
    let given: Vec<String> = std::env::args().skip(1).collect();
    match given.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["make", file, from] => make(file, from),
        ["rows", file] => {
            let mut sql = String::new();
            std::io::stdin().read_to_string(&mut sql)?;
            rows(file, &sql)
        }
        _ => Err("make <file> <libpq words>, or rows <file> with SQL on the input".into()),
    }
}

/// A lake at `file`, its files beside it, holding every table of the
/// PostgreSQL database `from` names. A lake's own schema is `main`, so
/// that is where `public` goes.
fn make(file: &str, from: &str) -> Result<(), Failed> {
    let duck = Connection::open_in_memory()?;
    duck.execute_batch(&format!(
        "ATTACH {} AS lake (DATA_PATH {});
         ATTACH {} AS server (TYPE postgres, READ_ONLY);",
        literal(&format!("ducklake:{file}")),
        literal(&format!("{file}.files/")),
        literal(from),
    ))?;
    for (schema, table, comment) in tables(&duck)? {
        let kept = if schema == "public" { "main" } else { &schema };
        let to = format!("lake.{}.{}", name(kept), name(&table));
        duck.execute_batch(&format!(
            "CREATE SCHEMA IF NOT EXISTS lake.{};
             CREATE TABLE {to} AS SELECT * FROM server.{}.{};",
            name(kept),
            name(&schema),
            name(&table),
        ))?;
        if let Some(comment) = comment {
            duck.execute_batch(&format!("COMMENT ON TABLE {to} IS {}", literal(&comment)))?;
        }
        for (column, comment) in comments(&duck, &schema, &table)? {
            duck.execute_batch(&format!(
                "COMMENT ON COLUMN {to}.{} IS {}",
                name(&column),
                literal(&comment)
            ))?;
        }
    }
    Ok(())
}

/// Each table's schema and name, and what its comment says.
fn tables(duck: &Connection) -> Result<Vec<(String, String, Option<String>)>, Failed> {
    let mut asked = duck.prepare(
        "SELECT * FROM postgres_query('server', $$
           SELECT n.nspname::text, c.relname::text, obj_description(c.oid, 'pg_class')
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE c.relkind = 'r' AND n.nspname !~ '^(pg_|information_schema)'
           ORDER BY 1, 2 $$)",
    )?;
    let found = asked.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// The columns of a table that have a comment, and what it says.
fn comments(duck: &Connection, schema: &str, table: &str) -> Result<Vec<(String, String)>, Failed> {
    let on_server = format!(
        "SELECT a.attname::text, col_description(a.attrelid, a.attnum) AS said
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
         JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = {} AND c.relname = {} AND a.attnum > 0 AND NOT a.attisdropped",
        literal(schema),
        literal(table),
    );
    let mut asked = duck.prepare(&format!(
        "SELECT * FROM postgres_query('server', {}) WHERE said IS NOT NULL",
        literal(&on_server)
    ))?;
    let found = asked.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// Runs `sql` on the lake at `file`, which it can't change.
fn rows(file: &str, sql: &str) -> Result<(), Failed> {
    let duck = Connection::open_in_memory()?;
    // Named as the app names it, after its file.
    let stem = file.rsplit('/').next().unwrap_or(file);
    let lake = stem.split('.').next().unwrap_or(stem);
    duck.execute_batch(&format!(
        "SET TimeZone = 'UTC'; ATTACH {} AS {} (READ_ONLY); USE {};",
        literal(&format!("ducklake:{file}")),
        name(lake),
        name(lake),
    ))?;
    let sql = sql.trim().trim_end_matches(';');
    // As text, whatever its type.
    let mut asked = duck.prepare(&format!(
        "SELECT CAST(COLUMNS(*) AS VARCHAR) FROM ({sql}\n) AS answer"
    ))?;
    let mut found = asked.query([])?;
    while let Some(row) = found.next()? {
        let width = row.as_ref().column_count();
        let cells = (0..width)
            .map(|at| Ok(row.get::<_, Option<String>>(at)?.unwrap_or_default()))
            .collect::<Result<Vec<_>, duckdb::Error>>()?;
        println!("{}", cells.join("\t"));
    }
    Ok(())
}
