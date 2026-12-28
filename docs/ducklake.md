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
| a DuckDB file (one program at a time) | Azure Blob Storage and Data Lake |
| | the web, to read; a folder |

| It has | It hasn't |
|---|---|
| Snapshots with an author and a message; a table as of any of them | Primary, foreign, unique or check keys; indexes; sequences |
| The rows that changed between two | Roles: only the catalog's grants and the storage's policies |
| Partitions, sorted tables, upkeep | Sessions, locks or statement statistics |

So Relations, Indexes, Grants, Optimise and Monitor aren't drawn for one
(`Capabilities`), and it has Lake, History and Files of its own. A catalog in
PostgreSQL is a server all the same, which everyone waits on: Lake › Catalog
says how it is doing, and opens it in Monitor on a connection of its own.

A commit crosses to the catalog's server last. Where the line goes just then,
DuckDB says "failed to commit" whether the server kept it or not, so
`Error::lost` is true and the app says it doesn't know. Turso's is
`Error::Unanswered`, also for a write not waited for any longer.

`DuckDB` writes a type in capitals (`BIGINT`) where PostgreSQL doesn't: compare
one with `Family::of` or in any case, never as PostgreSQL spells it.

The assistant's golden questions score the same on a lake as on PostgreSQL
(2026-12-26: 33 of 33 on both, one run each; earlier runs on a lake that day
31 to 33; `scripts/eval/ask.py --lake`).

## Signing in to a store

The same for a lake's files and for a DuckDB database (`connect/store.rs`,
`db/storage.rs`), kept as `StoreKeys`; its secret is with the passwords.

| Store | Ways in |
|---|---|
| S3, or its API elsewhere | access key (with a session token), a named AWS profile (keys, single sign-on, another program, a role), public |
| Cloudflare R2 | access key |
| Google Cloud | HMAC key, token |
| Azure | account key, connection string, service principal, `az login`, token, public |
| Web | a token, sent under one address only |

Under More options: a KMS key, requester pays, the bucket in the host's name,
a certificate that isn't checked, a role and its external ID.

- **AWS profiles are read by `aws-config`, not DuckDB's own extension**, which
  takes a role on with whatever credentials it finds, not the profile's.
- **What runs out is asked for again** five minutes before, on the next thing
  asked of the connection, the AI's session too.
- **A DuckDB file in a store is only read**: DuckDB can't write one there.

## Decided

- **In the app, not a helper process.** The person allowed up to 200 MB. The
  release app went from 28 to 88 MB; first frame and idle memory didn't move,
  as DuckDB starts only when a lake is opened.
- **Apple silicon only.** The person decided, 2026-12-28. DuckDB 2.1 drops
  Intel Macs too, so nothing holds us on 2.0 any more but trying the next one.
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
- For a store: a key of one's own to encrypt with (SSE-C), a CA of one's own,
  a proxy. Encrypted DuckDB files.
- Setting partitions and sorting from a page: SQL in Query for now.

## Not tried

- Amazon, R2, Google Cloud and Azure themselves: S3 was tried on SeaweedFS,
  AWS profiles and roles on made-up ones, the others only as far as DuckDB
  taking their details.

## Sources

- <https://ducklake.select/docs/stable/>, <https://ducklake.select/release_calendar>
- <https://duckdb.org/docs/2.0/operations_manual/securing_duckdb/overview>
- <https://duckdb.org/docs/2.0/configuration/secrets_manager>
