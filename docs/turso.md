# Turso

A database on [Turso](https://turso.tech), or on a libSQL server of one's own, is an engine of its
own (`Engine::Turso`), and what is in it is SQLite. `sequelizer-sqlite` knows SQLite: how tables, keys,
plans, rows and imports are read and written. It asks a `Source` for rows: `File` is one on this
Mac, `sequelizer-turso`'s `Server` one on a server.

## How it is asked

Over HTTP, by libSQL's own protocol (Hrana 3), with `reqwest`; no SDK. Two ways, and which one is used
matters:

- `/v3/pipeline` answers whole. It is many times quicker for many rows, a mistake in it leaves a
  transaction open, and a read-only token's refusal is said properly. An answer over about 10 MB is
  refused (`RESPONSE_TOO_LARGE`). Sequelizer's own reads go this way, and people's queries, 1,000 rows
  and then up to 32,000 at a time.
- `/v3/cursor` tells rows as they are found, for any size. It is used where an answer was too large
  and for taking a whole result out. A statement the server can't read, asked this way, ends the
  transaction it is in: it is described first.

A stream left open holds one of the server's few connections for about ten seconds, so each is closed
as soon as it is done with. The person's transaction is a stream of its own, and the server ends it when
nothing has been asked in it for some seconds: Sequelizer then says that it is over and nothing was kept.

## The AI

A read-only session can't be asked for with a token that may change data: `BEGIN READONLY` enforces
nothing. So each query passes three checks (the person agreed, 2026-12-26):

1. It is prepared on this Mac against the database's tables made empty in memory
   (`sequelizer-sqlite`'s `Judge`), and SQLite says what it reaches: tables, columns, functions.
2. The server is asked whether the statement only reads.
3. It runs in a transaction that first makes sure the tables are still those it was checked against, and
   that is always rolled back.

A saved connection's page says whether its token may change data. A read-only token is still the
better one to give.

## Not there

- The server lacks `VACUUM`, `ANALYZE`, `ATTACH` and temporary tables.
- Making databases, groups, branches and tokens is Turso's own website and command line.
- The version shown is the SQLite the server answers as.

Tried against the server in `scripts/test-turso.sh`, never yet against Turso's cloud.
