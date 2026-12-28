# Monitor, Optimise and Lake

These sections read the server's own statistics. None of them changes anything: when there is something to do, they open the
SQL in Query, and you run it.

## Monitor

For PostgreSQL, MySQL and MariaDB. It shows who is connected, what is running, who is waiting on whom, and how far
behind each replica is. It reads every ten seconds while you look at it.

![Monitor, on the demo server](../website/img/win-now.webp)

If a session holds the others up, press it to see what it is doing, and to get the SQL that ends it.

A dot on Monitor in the strip at the left means sessions have waited on a lock for over ten seconds, or the server is
nearly out of connections.

If your login can't see other people's sessions, Monitor says which grant would allow it.

## Optimise

For PostgreSQL, MySQL and MariaDB. It lists the changes that would save the server the most time: an index a query
needs, an index nothing uses, a condition that keeps an index from being used, a table that needs a vacuum.

![Optimise, with an index measured](../website/img/win-opt.webp)

**Try it** measures an index before you decide:

- on PostgreSQL, the index is built in a transaction, the query timed with and without it, and all of it rolled back.
  Writes to the table wait meanwhile;
- on MySQL and MariaDB, it is tried on a temporary copy, and the table isn't touched.

If the environment is protected, it is tried on the nearest one that isn't.

Optimise needs the server to keep statistics on its statements: `pg_stat_statements` on PostgreSQL, and
`performance_schema` on MySQL and MariaDB. Where they are off, it says how to turn them on.

## Lake

For DuckLake, in the place of both.

![Every change made to a lake](../website/img/win-lake.webp)

- **Changes** lists every change made to the lake. For each you can see the rows it touched, read the table as it was
  then, get the SQL that undoes it, or bring back a dropped table.
- **Upkeep** shows what the lake stores, what it keeps only for history, and the jobs worth doing, such as merging small
  files. Once old snapshots are let go of, the tables can't be read as they were then.
- **Catalog** says how the database that lists the lake is doing.
