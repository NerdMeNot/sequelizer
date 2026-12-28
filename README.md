<img src="crates/sequelizer/assets/brand/icon.svg" width="96" alt="">

# Sequelizer

A native Mac app for looking around a database, querying it, charting it, and asking it things in your own words.

![A query in Sequelizer, its rows and a chart of them side by side](website/img/win-query.webp)

- **Seven databases:** PostgreSQL 14+, MySQL 8.0+, MariaDB 10.6+, SQLite, Turso, DuckDB and DuckLake.
- **Look around:** tables, their structure, how they join, and rows you edit like a spreadsheet. Nothing is
  written until you have read the SQL.
- **Query:** an editor that knows your tables, plans in plain words, and a chart beside the rows.
- **Keep answers:** save a query as a question, and put questions on dashboards.
- **See what is slow:** what the server is doing now, and the indexes and queries worth a look.
- **AI, if you want it:** off until you add a key or a model of your own. You set how far it may go for each
  database, and it never changes data without your approval.
- **Light:** no browser inside, no account, no analytics.

> **This is an alpha.** Few people have used it yet. Try it on databases you can afford to have trouble with,
> and keep a backup of anything that matters.

## Get it

You need a Mac with Apple silicon, on macOS 13 or newer. Downloads are on the
[releases page](https://github.com/NerdMeNot/sequelizer/releases): open the disk image and drag Sequelizer into
Applications. You can also [build it yourself](CONTRIBUTING.md).

Linux and Windows are coming soon.

## Using it

Not sure how to reach your database? [Pick what you have](https://sequelizer.pages.dev/connect.html), and get the steps for it.

| Guide | What it covers |
|---|---|
| [Getting started](docs/getting-started.md) | Your first connection, and finding your way round |
| [Connecting](docs/connecting.md) | Each database, SSH, proxies, clouds, and what to do when it won't connect |
| [Environments](docs/environments.md) | Local, staging and production of one database |
| [Exploring and editing](docs/exploring.md) | Tables, filters, changing rows, importing a CSV, diagrams |
| [Querying](docs/querying.md) | The editor, transactions, plans, saving and exporting |
| [Questions and dashboards](docs/questions-and-dashboards.md) | Answers worth keeping, charts, filters, and why a number changed |
| [AI](docs/ai.md) | Setting it up, asking, what it may do and what it is sent |
| [Meaning](docs/meaning.md) | Saying once what your tables and columns stand for |
| [Monitor, Optimise and Lake](docs/servers-and-lakes.md) | What is busy, what is slow, and a lake's history |
| [Keyboard shortcuts](docs/shortcuts.md) | The ones worth knowing |
| [Troubleshooting](docs/troubleshooting.md) | When something goes wrong |

## Your data, and removing the app

Sequelizer keeps everything on your Mac, in `~/Library/Application Support/Sequelizer`: your connections,
questions, dashboards and history, and the passwords and keys you gave it. The passwords are in a file only your
macOS account can read; it isn't encrypted.

- **To back it up**, quit Sequelizer and copy that folder.
- **To upgrade**, pick Sequelizer › Check for Updates…, or replace the app with the new one yourself. Either way
  what you have stays, and it copies its file (`sequelizer.db.before-upgrade`) before it changes it.
- **To remove it**, quit it and move it to the Bin. To remove what it kept as well, delete that folder and
  `~/Library/Preferences/dev.sequelizer.app.plist`. That can't be undone.

[PRIVACY.md](PRIVACY.md) says what leaves your Mac, and when.

## Help, and helping

Help › Report a Problem… starts a report in your browser, for you to read before you send it. To report a
weakness privately, see [SECURITY.md](SECURITY.md). To build Sequelizer or change it, see
[CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

[Apache-2.0](LICENSE). It covers the code, not the name Sequelizer or its logo. The database logos belong to
their owners, and Sequelizer isn't affiliated with any of them. What it is built from keeps its own licences:
Settings › About lists every one.
