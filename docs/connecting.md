# Connecting

⌥⌘N starts a new connection from anywhere.

Paste what you have: a URL, the `DATABASE_URL=…` line it is in, a `jdbc:` address, or the `psql` or `mysql` command you
use in a terminal. Settings in it meant for another program are left out. For PostgreSQL you can leave the database
empty: Sequelizer opens `postgres`, and lists the others there.

## Which databases

| Database | Versions | What you give it |
|---|---|---|
| PostgreSQL | 14 and newer | A URL, or host, port, user, password and database |
| MySQL | 8.0 and newer | The same |
| MariaDB | 10.6 and newer | The same. A `mysql://` URL works: Sequelizer sees which of the two answered |
| SQLite | | A file on your Mac |
| Turso | | The database's URL and a token. Your own libSQL server works too |
| DuckDB | | A file on your Mac, or one in a store or on the web, which can only be read |
| DuckLake | 1.1 | The lake's address, or its catalog (PostgreSQL, a DuckDB file or a SQLite file) and where its files are |

Files in a store may be in S3 or anything that speaks its API, Cloudflare R2, Google Cloud Storage or Azure.

## Encryption

For a server, choose **Required** to encrypt, or **Verify the server** to also check that it is who it says it is.
Use Verify wherever you can. If its certificate comes from an authority of your company's own, add that under
**Certificates…**; a client certificate goes there too.

You can change this whether you paste a URL or fill in the form. If encryption is what stops a connection, Sequelizer
says so and offers the next thing to try, such as **Connect without encryption** for a server on your own network that
has none. It never turns encryption off by itself.

## A DuckLake in a schema of its own

A lake listed in PostgreSQL has its tables in a schema, usually `public`. If yours is in another, type its name under
**Schema of the catalog**, or paste the whole `ATTACH` statement with its `METADATA_SCHEMA`. If you don't know it, just
connect: Sequelizer looks for the lake in that database and offers to open the one it finds.

## When the server isn't reachable directly

Under **Reach it**, for PostgreSQL, MySQL and MariaDB:

| Way | What it needs |
|---|---|
| SSH bastion | A key file, ssh-agent or a password. One bastion can be reached through another |
| Proxy | A SOCKS 5 or HTTP proxy |
| Kubernetes | `kubectl` on your Mac, and the service's name as the host. Pick the context and namespace from their lists, or type them. Sequelizer runs `port-forward` while the connection uses it |
| AWS SSM | The `aws` command and its Session Manager plugin, and an instance that reaches the database |
| Cloud SQL | `cloud-sql-proxy`, with `gcloud` signed in. For PostgreSQL and MySQL |

## Signing in

A password can be kept on this Mac, or asked for each time and never kept. PostgreSQL and MySQL servers in AWS,
Azure or Google Cloud can take your cloud sign-in in place of a password; MariaDB can on AWS. These cloud sign-ins
haven't been tried on real accounts yet, so please report what you find.

Sequelizer never searches for databases or passwords. It doesn't read `.env` or `.pgpass`, or scan ports.

To keep the same database's staging and production together, see [Environments](environments.md).

## When it won't connect

Sequelizer connects a step at a time (the bastion, the server, encryption, signing in) and shows the one that
failed, with what the server said. It tries once, so a wrong password is never sent twice.

![A connection that stopped at its first step, and why](../website/img/win-failed.webp)

| What you see | What to look at |
|---|---|
| It is another kind of server | Press **Connect to it as…**: it is MySQL, say, and PostgreSQL was picked |
| That database doesn't exist | Check its name, or press **Open postgres instead** and pick from the ones there |
| It said nothing | The port: another program may be on it |
| A program isn't installed | Install it with the command shown |
| The server can't be reached | The host and port, a VPN, or whether it needs one of the ways above |
| Encryption fails | Press what it offers, or add your company's authority under **Certificates…** |
| There's no lake there | Press the schema it found. If it found none, check the catalog's database |
| The store wants a key | Press **Fill in a key**: the lake's files are in a store that isn't open to everyone |
| Signing in fails | The user and password, and whether that user may connect from where you are |

With the server down, you can still press **Open without connecting** on a saved connection, to read your questions,
dashboards, saved SQL and history. If a connection drops while you work, or your
Mac was asleep, Sequelizer keeps trying until it is back, and keeps your tabs. Opening a table or running a query tries
at once. A query you run meanwhile runs by itself if the connection is back within half a minute; after that, run it
again. If a transaction was open, the server has ended it without saving, and nothing is run for you.
