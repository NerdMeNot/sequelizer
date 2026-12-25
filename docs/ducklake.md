# DuckLake: what it is, and how Sequelizer would open one

Researched 2026-12-25, from documentation and source; no DuckDB was run.
**Not yet tried** marks what a spike has to prove first.

## What it is

A table format, not a server. The catalog (schemas, tables, columns, files,
snapshots) is rows in a SQL database; the data is Parquet files. In practice
DuckDB runs the SQL. So this is a DuckDB driver with a lake attached.

- DuckLake 1.1 needs DuckDB 2.0 or later. 2.0 is supported to at least
  October 2027; 2.1 (first half of 2027) drops Intel Macs.
- Catalog in a DuckDB file (one client), SQLite, or PostgreSQL 12+ (many).
  Files local, or in S3-compatible storage, GCS or Azure.

| It has | It hasn't |
|---|---|
| Snapshots with author and message; a table as of a version or a time | Primary, foreign, unique or check keys; indexes; sequences |
| The rows that changed between two snapshots | Roles: only the catalog's own grants and storage policies |
| Approximate row counts and sizes, cheap to read | Sessions, locks or statement statistics |
| Partitions, sorted tables, `CHECKPOINT` for upkeep | Common values or distinct counts |

So: no Monitor, no index findings, no editing rows by key. Optimise could
suggest merging small files and expiring snapshots. Meaning's checks need
real reads.

## Two stages

PostgreSQL for the catalog and S3 for the files is the likely setup for a
team, so it comes first, with local files beside it (easiest to test).

1. **Browse, with today's driver.** The catalog is ordinary PostgreSQL
   tables: schemas, tables, columns, approximate counts, sizes and snapshots
   can be listed with no DuckDB and no new dependency. No row is read.
2. **Query, with the helper below.** DuckDB reads the Parquet files straight
   from S3.

Opening one takes two sets of credentials, the PostgreSQL login and the S3
key, both kept in Sequelizer's own secrets.

## How the rows would be reached

A helper process of our own, fetched the first time a lake is opened, one per
connection, and a separate locked-down one for the AI. DuckDB in the app
itself is out: its library alone is 65.5 MB against a 50 MB budget, and a
crash in it would take the app down.

| Part (2.0.1, Apple silicon, measured) | On disk |
|---|---|
| libduckdb | 65.5 MB |
| `ducklake` | 43.2 MB |
| `postgres_scanner` | 46.3 MB |
| `httpfs` | 18.9 MB |
| All four | about 174 MB (about 53 MB to download) |

Rules for it:

- Attach with `CREATE_IF_NOT_EXISTS false`: the default would make a new lake
  from a mistyped address.
- Never upgrade a catalog: older clients could then be locked out.
- Temporary secrets only: DuckDB keeps persistent ones unencrypted in
  `~/.duckdb`.
- Extensions in the app's own folder, automatic install off.
- The AI attaches `READ_ONLY`, with external access off and the settings
  locked. Its scope and personal columns must be judged from the plan. Until
  that is proved, suggest only.

## Not yet tried

1. Whether a notarised helper can load the extensions. They are signed ad hoc,
   so library validation would be off, for the helper alone.
2. Whether shutting off external access still lets a lake on S3 with a
   PostgreSQL catalog be read.
3. The helper's idle memory and start-up time.
4. Paging back: the Rust client has no scrollable cursor.

## Done, with no dependency

- `Dialect::DuckDb`: the editor's lexer, splitter and completion, with the
  keywords of DuckDB 2.0.1's grammar.
- "DuckLake" among the engines marked soon.
- `Dialect::home_schema`: `public` or `main`, no longer assumed.
- `sequelizer_engine::result`: pages, cells and columns any driver can fill.

## Next, in order

1. Decisions: the download; `duckdb` and `arrow` in the helper; staying on
   2.0 for Intel Macs; plain DuckDB files as an engine too.
2. The spike above.
3. `Capabilities` for keys, indexes, snapshots and Optimise, read by the
   table's tabs and the rail.
4. A seam in `db.rs` in place of `sequelizer_pg::Server`, and PostgreSQL's own
   SQL moved out of the views (`shell/comments.rs`, `shell/explorer.rs`,
   `shell/meaning/{against,run}.rs`, `shell/monitor/window.rs`,
   `shell/assistant/ask/flow/{nothing,profile}.rs`, `grid/menu.rs`).
5. Saved connections without a host and port: a catalog, a data path and a
   storage secret. The store needs a migration for it.
6. Stage one, browsing. Then the helper and its driver, then boards for its own screens: Snapshots, what changed
   between two, files and partitions.

## Sources

- <https://ducklake.select/2026/10/21/ducklake-11/>, <https://ducklake.select/release_calendar>
- <https://ducklake.select/docs/stable/duckdb/usage/choosing_a_catalog_database>
- <https://ducklake.select/docs/stable/duckdb/usage/connecting>
- <https://ducklake.select/docs/stable/duckdb/unsupported_features>
- <https://ducklake.select/docs/stable/duckdb/guides/access_control>
- <https://duckdb.org/release_calendar>, <https://duckdb.org/2026/10/21/announcing-duckdb-200>
- <https://duckdb.org/docs/2.0/operations_manual/securing_duckdb/overview>
- <https://duckdb.org/docs/2.0/configuration/secrets_manager>
