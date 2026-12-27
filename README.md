<img src="crates/sequelizer/assets/brand/icon.svg" width="96" alt="">

# Sequelizer

A native database client, built with [GPUI](https://www.gpui.rs). The goal:
fast to start, light on memory, and honest about what every number means.
macOS first.

PostgreSQL (14 and newer) is the first engine; MySQL (8.0 and
newer), MariaDB (10.6 and newer), DuckLake, DuckDB and SQLite files, and Turso
open too. Snowflake, ClickHouse and others may follow, possibly engines that
are not SQL. Screens ask an engine what it can do (`sequelizer-engine`'s `Capabilities`),
never which engine it is, so a new engine is a driver, not a rewrite.

Everything a login may do is done as that login. Roles, grants, server
settings and vacuum have no screens of their own: they are SQL in Query, and
Converse can write it.

**Alpha.** It is still changing: use it on databases you can afford to have trouble with, and keep a
backup of anything that matters.

## Build and run

Needs Xcode (GPUI compiles its Metal shaders at build time). The toolchain is
pinned in `rust-toolchain.toml`; rustup installs it on first use.

```sh
scripts/duckdb.sh                  # once: builds the DuckDB that is linked in
cargo run -p sequelizer            # the app
cargo run --release -p sequelizer  # as shipped: fat LTO, stripped, panic=abort
scripts/bundle.sh                  # target/Sequelizer.app, with its icon, from a release build
```

## The checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check                   # optional: cargo install --locked cargo-deny
```

## AI

The assistant reaches models through `sequelizer-ai`, a thin gateway over
[rig](https://github.com/0xPlaygrounds/rig). Every provider rig's catalog
knows works: Anthropic, OpenAI, Gemini, Mistral, DeepSeek, Groq, xAI,
OpenRouter, Together, Azure OpenAI and more, plus local servers such as Ollama
and llama.cpp. Amazon Bedrock is behind a feature, because it brings the AWS
SDK:

```sh
cargo test -p sequelizer-ai --features bedrock
ANTHROPIC_API_KEY=... cargo run -p sequelizer-ai --example ask -- anthropic/claude-sonnet-5-5 "What is a BRIN index?"
```

## Layout

| Path | What |
|---|---|
| `crates/sequelizer` | The app: GPUI views. |
| `crates/sequelizer-engine` | Engines, supported versions, capabilities, AI access levels. |
| `crates/sequelizer-context` | The assistant's context: catalog facts, choosing tables for a question. |
| `crates/sequelizer-pg` | PostgreSQL: connecting, reading the catalog, the AI's read-only session. |
| `crates/sequelizer-mysql` | MySQL and MariaDB. |
| `crates/sequelizer-net` | Reaching a server: its address, TLS, an SSH bastion on the way. |
| `crates/sequelizer-lake` | DuckLake and DuckDB files. |
| `crates/sequelizer-sqlite` | SQLite files. |
| `crates/sequelizer-turso` | Turso and libSQL servers. |
| `crates/sequelizer-store` | Sequelizer's own SQLite file: history, audit log, table memory, cached catalogs. |
| `crates/sequelizer-editor` | The editor's text model: cursors, undo, input methods. |
| `crates/sequelizer-sql` | SQL lexing, statement splitting and completion. |
| `crates/sequelizer-ai` | The AI gateway. |
| `AGENTS.md` | The rules the code is held to, for people and coding assistants (`CLAUDE.md` imports it). |
| `docs/architecture.md` | Where things live, and the decisions behind them. |
| `docs/trying-the-app.md` | Running the app on test databases. |

## Your data, and removing the app

Sequelizer keeps everything on your Mac, in `~/Library/Application Support/Sequelizer`: your connections,
questions, dashboards and history, and the passwords and keys you gave it. Quit it before you copy that
folder. A new version copies the file (`sequelizer.db.before-upgrade`) before it changes it.

To remove Sequelizer, quit it and move it to the Bin. To remove what it kept as well, delete that folder
and `~/Library/Preferences/dev.sequelizer.app.plist`. That can't be undone.

What leaves your Mac, and when, is in [PRIVACY.md](PRIVACY.md).

## Contributing and reporting

Help › Report a Problem… starts a report in your browser, for you to read before you send it. Help › Check
for Updates… opens the releases: the app never looks by itself.


[CONTRIBUTING.md](CONTRIBUTING.md) says how to set up and what a change needs;
[SECURITY.md](SECURITY.md) how to report a weakness, privately.

## Licence

[Apache-2.0](LICENSE). It covers the code, not the name Sequelizer or its logo. The database logos belong
to their owners, and Sequelizer isn't affiliated with any of them. What it is built from keeps its own
licences: Settings › About lists every one.
