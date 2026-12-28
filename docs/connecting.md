# Connecting

⌥⌘N starts a new connection from anywhere.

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

## When the server isn't reachable directly

Under **Reach it**, for PostgreSQL, MySQL and MariaDB:

| Way | What it needs |
|---|---|
| SSH bastion | A key file, ssh-agent or a password. One bastion can be reached through another |
| Proxy | A SOCKS 5 or HTTP proxy |
| Kubernetes | `kubectl` on your Mac. Sequelizer runs `port-forward` while the connection uses it |
| AWS SSM | The `aws` command and its Session Manager plugin, and an instance that reaches the database |
| Cloud SQL | `cloud-sql-proxy`, with `gcloud` signed in. For PostgreSQL and MySQL |

## Signing in

A password can be kept on this Mac, or asked for each time and never kept. PostgreSQL and MySQL servers in AWS,
Azure or Google Cloud can take your cloud sign-in in place of a password; MariaDB can on AWS. These cloud sign-ins
haven't been tried on real accounts yet, so please report what you find.

Sequelizer never searches for databases or passwords. It doesn't read `.env` or `.pgpass`, or scan ports.

## Environments

The same database often exists more than once: local, staging, production. Add each as an environment of one
database, and what you know about it (questions, dashboards, what columns mean) is shared between them.

- The name in the title bar switches between them.
- ⌃⌘↓ takes the SQL you are writing to the next environment. It isn't run until you say so.
- **Compare with…** in ⌘K shows a table or a query here beside another environment.

Settings › Environments names, colours and orders them, and says which are **Protected**. On a protected one,
changes to rows ask you to type a name first, and AI starts at suggesting only.

## When it won't connect

Sequelizer connects a step at a time (the bastion, the server, encryption, signing in) and shows the one that
failed, with what the server said.

| What you see | What to look at |
|---|---|
| The server can't be reached | The host and port, a VPN, or whether it needs one of the ways above |
| Encryption fails | Whether the server speaks TLS at all, or its certificate needs your company's authority |
| Signing in fails | The user and password, and whether that user may connect from where you are |

With the server down, you can still press **Open without connecting** on a saved connection, to read your questions,
dashboards, saved SQL and history. If a connection drops while you work, Sequelizer reconnects by itself and keeps
your tabs.
