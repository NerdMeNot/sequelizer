# MySQL and MariaDB

Two engines (`Engine::MySql` 8.0+, `Engine::MariaDb` 10.6+) and one driver, `sequelizer-mysql`.
Which of the two answers is read from the server's greeting, never taken from the address: a
`mysql://` address of a MariaDB server is saved as MariaDB. Tested on MySQL 8.0, 8.4 and 9, and on
MariaDB 10.6, 11.8 and 12 (`scripts/test-mysql.sh`).

## A connection is to one database

What they call a database is a schema by another name, and a login may see many. A connection shows
one, as every connection here does; the others are connections of their own. Inside the app its
schema is `main`, a word nobody sees: screens call a table by its name alone (`Dialect::called`), and
SQL is written without it (`sequelizer_sql::path_in`).

## Its own wire protocol

Written here rather than added as a crate, since a new dependency is the person's to decide. What a
driver crate would also have brought, and this one leaves out:

- Compression, and Kerberos, LDAP and PAM sign-ins.

## Signing in

`mysql_native_password`, `caching_sha2_password`, `sha256_password`, and MariaDB's `ed25519` and
`parsec`: each with encryption on or off. The last two, and `mysql_native_password`, prove the
password without sending it. MySQL 8's own way has to be sent it whenever the server doesn't
remember the login: with Encryption off it is sealed for the server's RSA key (`sign.rs`'s `sealed`),
so nobody listening can read it. That key is the server's word alone, so somebody able to stand in
for the server could still be given the password, as with Encryption set to Required, which takes any
certificate; Verify the server is what rules that out. `mysql_clear_password` is only ever answered
on a verified connection or a socket.

## How it is asked

Two connections: the person's, with their transaction, and one that only reads, for what Sequelizer
looks up itself. A query's rows wait on the server and are read no faster than somebody asks for
them, so a large result never sits in memory; anything else asked meanwhile ends it, and a page past
what is held runs the query again. Stop is `KILL QUERY` from another connection.

The protocol answers one statement at a time, so what a page needs of the server's lists is one
statement that puts them together (`lists.rs`): a page is still one or two round trips.

## Where they differ from PostgreSQL

- **A schema change ends the transaction** it is in. A table an import makes is therefore checked as
  a temporary one, and nothing that changes the schema is ever "tried and rolled back".
- **An index is tried on a copy** (Optimise's Try it): a temporary table with the same rows, for that
  session alone, of at most 5 million rows. The table itself isn't touched.
- **A change to a table that isn't InnoDB can't be undone**, so none is timed or tried.
- **Comments are part of a column's definition.** Putting what is known into the database writes each
  column's own definition again with the comment added, and nothing else changed. Views have none.
- **Nothing of VACUUM**, no kept views, no types, extensions or publications; MySQL and MariaDB have
  events, which are listed and have a page, and MariaDB has sequences.
- **Statement statistics are `performance_schema`'s**, which MariaDB starts with off. Optimise then
  says which line of the server's configuration turns it on.
- **Timed plans**: MySQL says what each step took; MariaDB doesn't say how many rows a whole block
  gave, nor anything of a temporary table, and the plan then leaves that out.
- Without `PROCESS` a login sees only its own sessions, and Monitor says which grant shows the rest.

## The AI

Neither server says what a query would reach before running it, as PostgreSQL's plan does. So the
AI's session is read-only on the server (it refuses any change by itself), and each query is judged
first from its words and the server's lists, refused wherever that leaves a doubt: one `SELECT`, only
functions known to work out a value, every table named inside the connection's scope (through a view,
what the view reads), no personal column where those aren't sent, a time limit and a row limit. The
head of `ai.rs` lists it all.

## What its AI answers

The golden questions (`scripts/eval/ask.py --mysql` and `--mariadb`: the 34 in `questions.tsv`, each
asked three times of the real app with Claude Sonnet 5.5, on MySQL 8.4 and MariaDB 11.8 holding the
same rows as PostgreSQL's demo; 2026-12-27): 34 of 34 steady on both, all 204 runs right, $3.17.
