# DuckLake in Sequelizer

Built 2026-12-25 on DuckLake 1.1 and DuckDB 2.0.1.

## What a lake is

A table format, not a server. Its catalog (schemas, tables, files, snapshots)
is rows in a SQL database; its data is Parquet files. DuckDB runs the SQL, and
is linked into the app, so nothing is installed or downloaded.

| Catalog in | Files in |
|---|---|
| PostgreSQL (many people at once) | S3, or a server that speaks S3 |
| a SQLite file | Cloudflare R2, Google Cloud Storage |
| a DuckDB file (one program at a time) | a folder |

| It has | It hasn't |
|---|---|
| Snapshots with an author and a message; a table as of any of them | Primary, foreign, unique or check keys; indexes; sequences |
| The rows that changed between two | Roles: only the catalog's grants and the storage's policies |
| Partitions, sorted tables, upkeep | Sessions, locks or statement statistics |

So Relations, Indexes, Grants, Optimise and Monitor aren't drawn for one
(`Capabilities`), and it has Lake, History and Files of its own. A catalog in
PostgreSQL is a server all the same, which everyone waits on: Lake › Catalog
says how it is doing, and opens it in Monitor on a connection of its own.

`DuckDB` writes a type in capitals (`BIGINT`) where PostgreSQL doesn't: compare
one with `Family::of` or in any case, never as PostgreSQL spells it.

The assistant's golden questions score the same on a lake as on PostgreSQL
(2026-12-26: 33 of 33 on both, one run each; earlier runs on a lake that day
31 to 33; `scripts/eval/ask.py --lake`).

## Decided

- **In the app, not a helper process.** The person allowed up to 200 MB. The
  release app went from 28 to 88 MB; first frame and idle memory didn't move,
  as DuckDB starts only when a lake is opened.
- **DuckDB 2.0 until Intel Macs go.** 2.1 drops them.
- **Never make or upgrade a lake unasked.** A mistyped address would make a
  new one, and an upgraded catalog locks older clients out.
- **Keys are temporary secrets.** DuckDB would keep others unencrypted on disk.
- **One program at a time on a DuckDB file.** Windows share one DuckDB
  (`shared.rs`); another program is told apart in plain words.
- **The AI has a DuckDB of its own**, read-only, locked, with nothing in reach
  but the lake's files, each statement judged from its plan (`ai.rs`).
- **Rows are edited by `rowid`**, and only if nobody changed them since.

## Not built

- An SSH tunnel to a catalog in PostgreSQL.
- Azure storage.
- Plain DuckDB files. They are to be an engine of their own, apart from this
  one (the person decided, 2026-12-25).
- Setting partitions and sorting from a page: SQL in Query for now.

## Not tried

- R2 and Google Cloud against the real services (S3 was tried on SeaweedFS).
- An Intel Mac.

## Sources

- <https://ducklake.select/docs/stable/>, <https://ducklake.select/release_calendar>
- <https://duckdb.org/docs/2.0/operations_manual/securing_duckdb/overview>
- <https://duckdb.org/docs/2.0/configuration/secrets_manager>
