# Turso

A database on [Turso](https://turso.tech), or on a libSQL server of one's own, is an engine of its
own (`Engine::Turso`), and what is in it is SQLite. `sequelizer-sqlite` knows SQLite: how tables, keys,
plans, rows and imports are read and written. It asks a `Source` for rows: `File` is one on this
Mac, `sequelizer-turso`'s `Server` one on a server.

## How it is asked

Over HTTP, by libSQL's own protocol (Hrana 3), with `reqwest`; no SDK. Answers come gzipped (approved 2026-12-26): from the cloud, 32,000 rows took 0.33 s and not 2.9. Two ways, and which one is used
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

The assistant's golden questions, asked on Turso (`scripts/eval/ask.py --turso`, 2026-12-26), come out
as on a SQLite file; conversations with a follow-up were tried on the cloud with a read-only token.

A saved connection's page says whether its token may change data. A read-only token is still the
better one to give.

## Not there

- No server runs `VACUUM` or `ATTACH` (the cloud may, on another plan); libSQL's own lacks `ANALYZE` and temporary tables too.
- Making databases, groups, branches and tokens is Turso's own website and command line.
- The version shown is the SQLite the server answers as.

## Turso's cloud is not the published server

Tried 2026-12-26 against both. The cloud answers as another program would:

- `PRAGMA schema_version` is refused; `pragma_schema_version` in a `SELECT` isn't. `ANALYZE` and
  temporary tables work there, `VACUUM` and changing `user_version` don't.
- An idle transaction is rolled back after 7 to 12 seconds, said once in an answer that is otherwise
  a good one, and then by 404 `stream not found`.
- A query can go on there after Sequelizer hangs up, and nothing ends it sooner. That holds nobody up,
  the AI's reads included, unless it was in a transaction that had changed something: then others wait
  to write, over a minute in what was measured. Stop says so.
- At times no transaction starts there for minutes, whoever asks, while single statements go through:
  seen with plain requests too, so it isn't Sequelizer's doing. What sets it off isn't known. A query
  of the AI's stopped at its time limit doesn't. The AI's reads, each in a transaction, then run out
  of time, and the server tests stall.
- A read-only token's changes are turned down in an answer that is otherwise a good one, and
  `query_only` says 0 all the same: only the token itself (`"a":"ro"`) tells that it reads.
- A token it can't read is a 400 (`JWT error`), an address nobody has a 502 (`no route configured`).

To run the crate's server tests there, name a database made for it alone, as each test empties it:
`SEQUELIZER_TURSO_URL` and `SEQUELIZER_TURSO_TOKEN`. A token never goes in the repository.
